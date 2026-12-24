//! services/steam-detector.ts — where Steam and the game are, the game's Paks
//! and UE4SS folders, and the game version.

use crate::ctx::Core;
use crate::net::{self, RequestOptions};
use crate::node_path as np;
use crate::sys::Hive;
use crate::types::GameVersionInfo;
use regex::Regex;
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

pub const HUMANITZ_APP_ID: &str = "1766060";
const HUMANITZ_FOLDER_NAME: &str = "HumanitZ";

#[derive(Default)]
pub struct State {
    /// None = not probed yet; Some(None) = probed, Steam not found.
    steam_path: Mutex<Option<Option<String>>>,
}

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

fn read_registry_dir(core: &Core, hive: Hive, key: &str, value: &str) -> Option<String> {
    let raw = core.sys.reg_get_string(hive, key, value)?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let candidate = np::normalize(raw);
    exists(&candidate).then_some(candidate)
}

pub fn steam_path(core: &Core) -> Option<String> {
    let mut cache = core.state.steam.steam_path.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = cache.as_ref() {
        return c.clone();
    }
    let reg = [
        (Hive::LocalMachine, "SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath"),
        (Hive::LocalMachine, "SOFTWARE\\Valve\\Steam", "InstallPath"),
        (Hive::CurrentUser, "SOFTWARE\\Valve\\Steam", "SteamPath"),
    ];
    for (hive, key, value) in reg {
        if let Some(found) = read_registry_dir(core, hive, key, value) {
            *cache = Some(Some(found.clone()));
            return Some(found);
        }
    }
    for p in [
        "C:\\Program Files (x86)\\Steam",
        "C:\\Program Files\\Steam",
        "D:\\Steam",
        "D:\\Program Files (x86)\\Steam",
    ] {
        if exists(p) {
            *cache = Some(Some(p.to_string()));
            return Some(p.to_string());
        }
    }
    *cache = Some(None);
    None
}

static VDF_PATH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""path"\s+"([^"]+)""#).unwrap());

pub fn parse_library_folders(steam_path: &str) -> Vec<String> {
    let vdf = crate::pjoin!(steam_path, "steamapps", "libraryfolders.vdf");
    let Ok(bytes) = fs::read(&vdf) else {
        return vec![steam_path.to_string()];
    };
    let content = String::from_utf8_lossy(&bytes);
    let mut paths = vec![steam_path.to_string()];
    for m in VDF_PATH_RE.captures_iter(&content) {
        let p = m[1].replace("\\\\", "\\");
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    paths
}

fn dir_has_exe(dir: &str) -> bool {
    fs::read_dir(dir)
        .map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".exe")))
        .unwrap_or(false)
}

pub fn detect_game_path(core: &Core) -> Option<String> {
    let steam = steam_path(core)?;
    for lib in parse_library_folders(&steam) {
        let game = crate::pjoin!(&lib, "steamapps", "common", HUMANITZ_FOLDER_NAME);
        if exists(&game) && dir_has_exe(&game) {
            return Some(game);
        }
    }
    None
}

/// Whether `game_path` sits under a Steam library's steamapps/common.
pub fn is_steam_game(core: &Core, game_path: &str) -> bool {
    let Some(steam) = steam_path(core) else {
        return false;
    };
    if game_path.is_empty() {
        return false;
    }
    let norm = np::resolve1(game_path).to_lowercase();
    for lib in parse_library_folders(&steam) {
        let common = np::resolve1(&crate::pjoin!(&lib, "steamapps", "common")).to_lowercase();
        if norm == common || norm.starts_with(&format!("{common}\\")) {
            return true;
        }
    }
    false
}

/// A HumanitZ install holds `<folder>/HumanitZ/Content`.
pub fn is_game_folder(game_path: &str) -> bool {
    Path::new(&crate::pjoin!(game_path, "HumanitZ", "Content")).is_dir()
}

/// Where installs put paks: ~mods first, then the Paks root; created (as
/// HumanitZ/Content/Paks) only in a real game folder.
pub fn paks_path(game_path: &str) -> Option<String> {
    let candidates = [
        crate::pjoin!(game_path, "HumanitZ", "Content", "Paks", "~mods"),
        crate::pjoin!(game_path, "HumanitZ", "Content", "Paks"),
        crate::pjoin!(game_path, "Content", "Paks", "~mods"),
        crate::pjoin!(game_path, "Content", "Paks"),
    ];
    for p in candidates {
        if exists(&p) {
            return Some(p);
        }
    }
    if is_game_folder(game_path) {
        let default = crate::pjoin!(game_path, "HumanitZ", "Content", "Paks");
        if fs::create_dir_all(&default).is_ok() {
            return Some(default);
        }
    }
    None
}

const PAKS_SUBDIR_MAX_DEPTH: usize = 4;
const PAKS_SUBDIR_MAX_DIRS: usize = 256;

fn list_subdirs(root: &str) -> Vec<String> {
    fn walk(dir: &str, depth: usize, out: &mut Vec<String>) {
        if depth > PAKS_SUBDIR_MAX_DEPTH {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        // file_type() does not follow links: a junction is not a directory
        // here, so a link loop can't recurse.
        let mut names: Vec<String> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        names.sort_by(|a, b| js_cmp(a, b));
        for name in names {
            if out.len() >= PAKS_SUBDIR_MAX_DIRS {
                return;
            }
            let full = np::join2(dir, &name);
            out.push(full.clone());
            walk(&full, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(root, 1, &mut out);
    out
}

/// JS default `Array.prototype.sort` order: by UTF-16 code units.
pub fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaksDir {
    pub dir: String,
    /// Relative to Content/Paks, '/'-separated; '' for the Paks root.
    pub rel: String,
}

/// Every folder that can hold pak mods: ~mods, the Paks root, then the rest.
pub fn list_paks_dirs(game_path: &str) -> Vec<PaksDir> {
    let roots = [
        crate::pjoin!(game_path, "HumanitZ", "Content", "Paks"),
        crate::pjoin!(game_path, "Content", "Paks"),
    ];
    let mut result: Vec<PaksDir> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |dir: String, rel: String, result: &mut Vec<PaksDir>| {
        let key = np::resolve1(&dir).to_lowercase();
        if seen.insert(key) {
            result.push(PaksDir { dir, rel });
        }
    };
    for root in roots {
        if !exists(&root) {
            continue;
        }
        let tilde = np::join2(&root, "~mods");
        if exists(&tilde) {
            add(tilde, "~mods".into(), &mut result);
        }
        add(root.clone(), String::new(), &mut result);
        for sub in list_subdirs(&root) {
            let rel = np::relative(&root, &sub).split('\\').collect::<Vec<_>>().join("/");
            add(sub, rel, &mut result);
        }
    }
    result
}

pub fn all_paks_paths(game_path: &str) -> Vec<String> {
    list_paks_dirs(game_path).into_iter().map(|d| d.dir).collect()
}

/// The game's main exe in its folder (not crash reporter / uninstaller /
/// prerequisites), in directory order like readdirSync (NTFS name order,
/// which read_dir gives too).
pub fn game_exe(game_path: &str) -> Option<String> {
    if game_path.is_empty() || !exists(game_path) {
        return None;
    }
    let names: Vec<String> = fs::read_dir(game_path)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names
        .into_iter()
        .find(|f| {
            let l = f.to_lowercase();
            f.ends_with(".exe")
                && !l.contains("crash")
                && !l.contains("unins")
                && !l.contains("ue4prereq")
                && !l.contains("redist")
        })
        .map(|f| np::join2(game_path, &f))
}

/// The folder holding UE4SS.dll: Win64/ue4ss, or Win64 in the flat layout.
pub fn ue4ss_core_dir(game_path: &str) -> Option<String> {
    let win64 = crate::pjoin!(game_path, "HumanitZ", "Binaries", "Win64");
    for dir in [np::join2(&win64, "ue4ss"), win64.clone()] {
        if exists(&np::join2(&dir, "UE4SS.dll")) {
            return Some(dir);
        }
    }
    None
}

/// The Mods folder UE4SS reads (beside UE4SS.dll), or where mods were left
/// when the dll is gone.
pub fn ue4ss_mods_path(game_path: &str) -> Option<String> {
    if let Some(core_dir) = ue4ss_core_dir(game_path) {
        let mods = np::join2(&core_dir, "Mods");
        return exists(&mods).then_some(mods);
    }
    let win64 = crate::pjoin!(game_path, "HumanitZ", "Binaries", "Win64");
    for p in [
        crate::pjoin!(&win64, "ue4ss", "Mods"),
        crate::pjoin!(game_path, "ue4ss", "Mods"),
        np::join2(game_path, "Mods"),
    ] {
        if exists(&p) {
            return Some(p);
        }
    }
    None
}

static NEWS_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([0-9]+\.[0-9]+(?:\.[0-9A-Za-z_]+)?)\s*(Update|Patch|Hotfix)").unwrap());

fn fetch_game_version_from_steam_news(core: &Core) -> Option<String> {
    let url = format!(
        "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid={HUMANITZ_APP_ID}&count=20&maxlength=0"
    );
    let opts = RequestOptions {
        timeout: Duration::from_millis(3000),
        timeout_message: "Steam News timed out",
        ..Default::default()
    };
    let res = net::request(core.net.as_ref(), &url, &opts).ok()?;
    if !(200..300).contains(&res.status) {
        return None;
    }
    let data: serde_json::Value = serde_json::from_slice(&res.body).ok()?;
    let items = data.pointer("/appnews/newsitems")?.as_array()?;
    for item in items {
        let title = match item.get("title") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Null) | None => String::new(),
            Some(v) => v.to_string(),
        };
        if let Some(c) = NEWS_VERSION_RE.captures(&title) {
            return Some(c[1].to_string());
        }
    }
    None
}

pub fn game_version_cached(core: &Core) -> Option<GameVersionInfo> {
    core.config.get_as::<GameVersionInfo>("cachedGameVersion")
}

static BUILD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""buildid"\s+"([0-9]+)""#).unwrap());
static UPDATED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""LastUpdated"\s+"([0-9]+)""#).unwrap());

/// The latest time a JS Date holds, in ms.
const JS_DATE_MAX_MS: f64 = 8.64e15;

/// appmanifest's LastUpdated (seconds, a run of digits) as
/// `new Date(parseInt(s) * 1000).toLocaleDateString()`: any length of digits
/// is a number there, and a time past what a Date holds is an invalid date,
/// given as "" like any other time short_date cannot place.
fn manifest_date(digits: &str) -> String {
    let ms = digits.parse::<f64>().unwrap_or(f64::NAN) * 1000.0;
    if ms <= JS_DATE_MAX_MS {
        crate::locale_fmt::short_date(ms as i64)
    } else {
        String::new()
    }
}

pub fn game_version(core: &Core, game_path: &str) -> Option<GameVersionInfo> {
    if game_path.is_empty() {
        return None;
    }
    let mut build_id: Option<String> = None;
    let mut last_updated: Option<String> = None;
    if let Some(steam) = steam_path(core) {
        for lib in parse_library_folders(&steam) {
            let manifest = crate::pjoin!(&lib, "steamapps", &format!("appmanifest_{HUMANITZ_APP_ID}.acf"));
            if exists(&manifest) {
                let content = fs::read(&manifest).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                if let Some(b) = BUILD_RE.captures(&content) {
                    build_id = Some(b[1].to_string());
                    last_updated = UPDATED_RE.captures(&content).map(|u| manifest_date(&u[1]));
                }
                break;
            }
        }
    }

    let fetched = fetch_game_version_from_steam_news(core);
    if fetched.is_some() || build_id.is_some() {
        let prev_name = match game_version_cached(core) {
            Some(GameVersionInfo::Steam { version_name, build_id: prev_build, .. })
                if prev_build.is_some() && prev_build == build_id =>
            {
                version_name
            }
            _ => None,
        };
        let result = GameVersionInfo::Steam { version_name: fetched.or(prev_name), build_id, last_updated };
        let _ = core.config.set_as("cachedGameVersion", &result);
        return Some(result);
    }

    if let Some(exe) = game_exe(game_path) {
        if let Some(v) = core.sys.file_version(&exe) {
            if !v.is_empty() {
                let result = GameVersionInfo::File { file_version: v };
                let _ = core.config.set_as("cachedGameVersion", &result);
                return Some(result);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::net::fake::Reply;
    use crate::sys::System;

    fn mk(p: &str) {
        fs::create_dir_all(p).unwrap();
    }

    #[test]
    fn paks_dirs_order_and_rel() {
        let t = test_core();
        let g = np::join2(&t.root_str(), "game");
        let paks = crate::pjoin!(&g, "HumanitZ", "Content", "Paks");
        mk(&np::join2(&paks, "~mods"));
        mk(&crate::pjoin!(&paks, "LogicMods", "deep"));
        mk(&np::join2(&paks, ".hidden"));
        let dirs = list_paks_dirs(&g);
        let rels: Vec<&str> = dirs.iter().map(|d| d.rel.as_str()).collect();
        assert_eq!(rels, vec!["~mods", "", "LogicMods", "LogicMods/deep"]);
        assert_eq!(paks_path(&g).unwrap(), np::join2(&paks, "~mods"));
    }

    /// The game under a Cyrillic folder, subfolders with letters whose
    /// lower case is longer or shorter: each rel is still the subfolder's
    /// own path under Paks, as Node's relative gave it.
    #[test]
    fn paks_dirs_rel_with_letters_that_change_length_in_lower_case() {
        let t = test_core();
        let g = crate::pjoin!(&t.root_str(), "Игры", "HumanitZ");
        let paks = crate::pjoin!(&g, "HumanitZ", "Content", "Paks");
        mk(&crate::pjoin!(&paks, "İx", "Ⱥẞ"));
        mk(&np::join2(&paks, "ẞ\u{212A}"));
        let rels: Vec<String> = list_paks_dirs(&g).into_iter().map(|d| d.rel).collect();
        assert_eq!(rels, vec!["", "İx", "İx/Ⱥẞ", "ẞ\u{212A}"]);
    }

    #[test]
    fn manifest_dates_past_what_a_date_holds_read_as_empty() {
        assert!(!manifest_date("1700000000").is_empty());
        for huge in ["8640000000001", "9223372036854776", "9223372036854775807", "99999999999999999999999"] {
            assert_eq!(manifest_date(huge), "", "{huge}");
        }
    }

    #[test]
    fn paks_path_creates_only_in_a_game_folder() {
        let t = test_core();
        let not_game = np::join2(&t.root_str(), "downloads");
        mk(&not_game);
        assert_eq!(paks_path(&not_game), None);
        let g = np::join2(&t.root_str(), "game");
        mk(&crate::pjoin!(&g, "HumanitZ", "Content"));
        assert_eq!(paks_path(&g).unwrap(), crate::pjoin!(&g, "HumanitZ", "Content", "Paks"));
        assert!(Path::new(&crate::pjoin!(&g, "HumanitZ", "Content", "Paks")).is_dir());
    }

    #[test]
    fn ue4ss_paths() {
        let t = test_core();
        let g = np::join2(&t.root_str(), "game");
        let win64 = crate::pjoin!(&g, "HumanitZ", "Binaries", "Win64");
        mk(&crate::pjoin!(&win64, "ue4ss", "Mods"));
        assert_eq!(ue4ss_core_dir(&g), None);
        assert_eq!(ue4ss_mods_path(&g).unwrap(), crate::pjoin!(&win64, "ue4ss", "Mods"));
        fs::write(crate::pjoin!(&win64, "ue4ss", "UE4SS.dll"), "x").unwrap();
        assert_eq!(ue4ss_core_dir(&g).unwrap(), np::join2(&win64, "ue4ss"));
    }

    #[test]
    fn game_exe_skips_helpers() {
        let t = test_core();
        let g = np::join2(&t.root_str(), "game");
        mk(&g);
        for f in ["CrashReportClient.exe", "HumanitZ.exe", "unins000.exe"] {
            fs::write(np::join2(&g, f), "").unwrap();
        }
        assert_eq!(game_exe(&g).unwrap(), np::join2(&g, "HumanitZ.exe"));
    }

    #[test]
    fn version_keeps_cached_name_for_same_build() {
        let t = test_core();
        let steam = np::join2(&t.root_str(), "steam");
        mk(&np::join2(&steam, "steamapps"));
        fs::write(
            crate::pjoin!(&steam, "steamapps", "appmanifest_1766060.acf"),
            "\"buildid\"\t\t\"123\"\n\"LastUpdated\"\t\t\"1700000000\"",
        )
        .unwrap();
        t.sys.reg_set_string(Hive::CurrentUser, "SOFTWARE\\Valve\\Steam", "SteamPath", &steam).unwrap();
        t.config
            .set("cachedGameVersion", serde_json::json!({"versionName": "1.02.A", "buildId": "123", "lastUpdated": null}))
            .unwrap();
        t.net.push(Reply::ok(500, ""));
        match game_version(&t, &np::join2(&t.root_str(), "game")).unwrap() {
            GameVersionInfo::Steam { version_name, build_id, last_updated } => {
                assert_eq!(version_name.as_deref(), Some("1.02.A"));
                assert_eq!(build_id.as_deref(), Some("123"));
                assert!(last_updated.is_some());
            }
            other => panic!("{other:?}"),
        }
        t.net.push(Reply::ok(200, r#"{"appnews":{"newsitems":[{"title":"HumanitZ 1.03.B Hotfix"}]}}"#));
        match game_version(&t, "x").unwrap() {
            GameVersionInfo::Steam { version_name, .. } => assert_eq!(version_name.as_deref(), Some("1.03.B")),
            other => panic!("{other:?}"),
        }
    }
}
