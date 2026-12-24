//! ipc/mods-scan.ts — listing the installed mods (UE4SS folders + paks).

use crate::constants::BUILTIN_MODS;
use crate::ctx::Core;
use crate::fsx;
use crate::mods_order::strip_order_prefix;
use crate::mods_registry::read_ue4ss_enabled_names;
use crate::node_path as np;
use crate::pak::is_base_game_pak;
use crate::path_safety::assert_safe_segment;
use crate::steam;
use crate::types::{ModType, ScannedMod, Ue4ssSubtype};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

#[derive(Default)]
struct ModCache {
    pak_dir_mtimes: HashMap<String, Option<f64>>,
    ue4ss_dir_mtime: Option<f64>,
    mods: Vec<ScannedMod>,
    valid: bool,
    /// Bumped by every invalidate_cache. Scans run beside the writes (on
    /// other threads), so a scan stores its list only when no change was
    /// reported while it ran.
    generation: u64,
}

#[derive(Default)]
pub struct State {
    cache: Mutex<ModCache>,
}

/// What a scan's list is cached under, taken before the scan: the cache
/// generation and the folder mtimes. A change made while the scan runs then
/// either bumps the generation (update_cache_state keeps nothing) or leaves
/// mtimes that no longer match (the next is_cache_valid fails).
pub struct CacheStamp {
    generation: u64,
    pak_dir_mtimes: HashMap<String, Option<f64>>,
    ue4ss_dir_mtime: Option<f64>,
}

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

fn has_first_level_dll(mod_dir: &str) -> Option<bool> {
    fsx::read_dir_names(mod_dir).ok().map(|names| names.iter().any(|f| f.ends_with(".dll")))
}

/// A folder is a UE4SS mod by its entry point: Scripts/main.lua, main.lua,
/// dlls/main.dll, or (odd packaging) any first-level .dll.
pub fn is_ue4ss_mod(mod_dir: &str) -> bool {
    if exists(&crate::pjoin!(mod_dir, "Scripts", "main.lua"))
        || exists(&np::join2(mod_dir, "main.lua"))
        || exists(&crate::pjoin!(mod_dir, "dlls", "main.dll"))
    {
        return true;
    }
    has_first_level_dll(mod_dir).unwrap_or(false)
}

/// Lua wins when both a Lua entry and a DLL are there.
pub fn classify_ue4ss_mod(mod_dir: &str) -> Ue4ssSubtype {
    if exists(&crate::pjoin!(mod_dir, "Scripts", "main.lua")) || exists(&np::join2(mod_dir, "main.lua")) {
        return Ue4ssSubtype::Lua;
    }
    if exists(&crate::pjoin!(mod_dir, "dlls", "main.dll")) || has_first_level_dll(mod_dir).unwrap_or(false) {
        return Ue4ssSubtype::Cpp;
    }
    Ue4ssSubtype::Lua
}

/// The game's own paks in the Paks root (pakchunk0-..., global.utoc).
pub fn is_game_pak(filename: &str) -> bool {
    let lower = filename.to_lowercase();
    lower.starts_with("pakchunk") || lower.starts_with("global")
}

static PAK_FAMILY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|ucas|utoc)$").unwrap());

fn strip_disabled_ci(name: &str) -> String {
    if name.len() >= 9 && name.is_char_boundary(name.len() - 9) && name[name.len() - 9..].eq_ignore_ascii_case(".disabled") {
        name[..name.len() - 9].to_string()
    } else {
        name.to_string()
    }
}

/// The paks a UE4SS mod's _hzmm_link.json pairs it with: flat, checked names
/// of pak-family files that are not the game's, in enabled form.
pub fn read_linked_paks(mod_dir: &str) -> Vec<String> {
    read_linked_paks_or_none(mod_dir).unwrap_or_default()
}

/// The same, with None for a link file that exists but can't be read or
/// parsed (where a pak is about to be deleted, that may be another mod's claim).
pub fn read_linked_paks_or_none(mod_dir: &str) -> Option<Vec<String>> {
    let link = np::join2(mod_dir, "_hzmm_link.json");
    let text = match fsx::read_text(&link) {
        Ok(t) => t,
        Err(e) => {
            let code = crate::error::Error::from(e).code;
            return if matches!(code, Some("ENOENT") | Some("ENOTDIR")) { Some(Vec::new()) } else { None };
        }
    };
    let data: Value = serde_json::from_str(&text).ok()?;
    // A link of `null` has no pakFiles to read (JS throws there): unreadable.
    if data.is_null() {
        return None;
    }
    let listed = data.get("pakFiles").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut names = Vec::new();
    for entry in listed {
        let Some(s) = entry.as_str() else { continue };
        let name = strip_disabled_ci(s);
        if !PAK_FAMILY.is_match(&name) || is_game_pak(&name) {
            continue;
        }
        if assert_safe_segment("linkedPak", &name).is_err() {
            continue;
        }
        names.push(name);
    }
    Some(names)
}

/// Whether the last scan's result is still what is on disk (folder mtimes).
pub fn is_cache_valid(core: &Core) -> bool {
    let cache = core.state.scan.cache.lock().unwrap_or_else(|e| e.into_inner());
    if !cache.valid {
        return false;
    }
    let Some(game) = core.game_path() else {
        return false;
    };
    for p in steam::all_paks_paths(&game) {
        if cache.pak_dir_mtimes.get(&p).copied() != Some(fsx::mtime_ms(&p)) {
            return false;
        }
    }
    if let Some(mods) = steam::ue4ss_mods_path(&game) {
        if fsx::mtime_ms(&mods) != cache.ue4ss_dir_mtime {
            return false;
        }
    }
    true
}

/// The stamp to cache a scan under; take it before scanning. None without a
/// game path (nothing is cached then).
pub fn cache_stamp(core: &Core) -> Option<CacheStamp> {
    // The generation first: a change reported after this point keeps the
    // scan's list out of the cache.
    let generation = core.state.scan.cache.lock().unwrap_or_else(|e| e.into_inner()).generation;
    let game = core.game_path()?;
    let pak_dir_mtimes = steam::all_paks_paths(&game)
        .into_iter()
        .map(|p| {
            let m = fsx::mtime_ms(&p);
            (p, m)
        })
        .collect();
    let ue4ss_dir_mtime = steam::ue4ss_mods_path(&game).and_then(|p| fsx::mtime_ms(&p));
    Some(CacheStamp { generation, pak_dir_mtimes, ue4ss_dir_mtime })
}

/// Cache a scan's list under the stamp taken before it ran, unless a change
/// was reported meanwhile (invalidate_cache): that list may predate it.
pub fn update_cache_state(core: &Core, stamp: CacheStamp, mods: Vec<ScannedMod>) {
    let mut cache = core.state.scan.cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.generation != stamp.generation {
        return;
    }
    *cache = ModCache {
        pak_dir_mtimes: stamp.pak_dir_mtimes,
        ue4ss_dir_mtime: stamp.ue4ss_dir_mtime,
        mods,
        valid: true,
        generation: stamp.generation,
    };
}

pub fn invalidate_cache(core: &Core) {
    let mut cache = core.state.scan.cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.valid = false;
    cache.generation = cache.generation.wrapping_add(1);
}

pub fn cached_mods(core: &Core) -> Vec<ScannedMod> {
    core.state.scan.cache.lock().unwrap_or_else(|e| e.into_inner()).mods.clone()
}

fn mtime_iso(meta: &std::fs::Metadata) -> String {
    meta.modified().map(fsx::iso_string).unwrap_or_else(|_| fsx::iso_string(std::time::UNIX_EPOCH))
}

fn title_of(name: &str) -> String {
    name.replace('_', " ").replace('-', " ")
}

static PAK_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak$").unwrap());
static PAK_DISABLED_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak\.disabled$").unwrap());
static P_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_P$").unwrap());

/// Scan, also telling whether a folder could not be read (a partial list
/// must not be used to decide that mods were removed). The flag belongs to
/// this scan: other scans run at the same time on other threads.
pub fn scan_mods_ex(core: &Core) -> (Vec<ScannedMod>, bool) {
    let Some(game) = core.game_path() else {
        return (Vec::new(), false);
    };
    let mut partial = false;
    let mut mods = Vec::new();
    let mut seen_paks: HashSet<String> = HashSet::new();
    // pak base name → the UE4SS mod linked to it; paks linked to more than one
    // mod (a pack) name no single mod.
    let mut hybrid_pak_map: HashMap<String, String> = HashMap::new();
    let mut shared_paks: HashSet<String> = HashSet::new();

    if let Some(mods_path) = steam::ue4ss_mods_path(&game).filter(|p| exists(p)) {
        let dirs = match fsx::read_dir_names(&mods_path) {
            Ok(d) => d,
            Err(e) => {
                partial = true;
                core.log.warn(&format!("Failed to read UE4SS Mods dir: {}", crate::error::Error::from(e).message));
                Vec::new()
            }
        };
        let registry = read_ue4ss_enabled_names(&mods_path);
        for dir in dirs {
            if BUILTIN_MODS.contains(&dir.as_str()) || dir.starts_with('.') {
                continue;
            }
            let mod_dir = np::join2(&mods_path, &dir);
            let Ok(meta) = std::fs::metadata(&mod_dir) else { continue };
            if !meta.is_dir() || !is_ue4ss_mod(&mod_dir) {
                continue;
            }
            let enabled = exists(&np::join2(&mod_dir, "enabled.txt")) || registry.contains(&dir);
            let link = np::join2(&mod_dir, "_hzmm_link.json");
            let mut linked: Option<Vec<String>> = None;
            if exists(&link) {
                linked = (|| -> Option<Vec<String>> {
                    let data: Value = serde_json::from_str(&fsx::read_text(&link).ok()?).ok()?;
                    let list = match data.get("pakFiles") {
                        None | Some(Value::Null) | Some(Value::Bool(false)) => Vec::new(),
                        Some(Value::String(s)) if s.is_empty() => Vec::new(),
                        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Vec::new(),
                        Some(Value::Array(a)) => a.clone(),
                        Some(_) => return None,
                    };
                    let mut out = Vec::new();
                    for p in list {
                        let s = p.as_str()?.to_string();
                        let pak = s.replacen(".disabled", "", 1);
                        if hybrid_pak_map.get(&pak).is_some_and(|d| *d != dir) {
                            shared_paks.insert(pak.clone());
                        }
                        hybrid_pak_map.insert(pak, dir.clone());
                        out.push(s);
                    }
                    Some(out)
                })();
            }
            let hybrid = linked.as_ref().map(|l| !l.is_empty());
            mods.push(ScannedMod {
                id: format!("ue4ss:{dir}"),
                filename: dir.clone(),
                title: title_of(&dir),
                enabled,
                size: 0,
                modified: mtime_iso(&meta),
                kind: ModType::Ue4ss,
                subtype: Some(classify_ue4ss_mod(&mod_dir)),
                hybrid,
                linked_paks: if hybrid == Some(true) { linked } else { None },
                linked_ue4ss: None,
                path: mod_dir,
                custom_name: None,
            });
        }
    }

    for paks_path in steam::all_paks_paths(&game) {
        let files = match fsx::read_dir_names(&paks_path) {
            Ok(f) => f,
            Err(e) => {
                partial = true;
                core.log.warn(&format!(
                    "Failed to scan PAK directory {paks_path}: {}",
                    crate::error::Error::from(e).message
                ));
                continue;
            }
        };
        for file in files {
            let file_path = np::join2(&paks_path, &file);
            let Ok(meta) = std::fs::metadata(&file_path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let is_pak = PAK_EXT.is_match(&file);
            let is_disabled = PAK_DISABLED_EXT.is_match(&file);
            if is_base_game_pak(&file, &paks_path) {
                continue;
            }
            if !(is_pak || is_disabled) {
                continue;
            }
            let base = file.replacen(".disabled", "", 1);
            if !seen_paks.insert(base.clone()) {
                continue;
            }
            let linked_ue4ss = hybrid_pak_map.get(&base).cloned();
            let sole = if shared_paks.contains(&base) { None } else { linked_ue4ss.clone() };
            let stripped = strip_order_prefix(&base);
            let no_ext = PAK_EXT.replace(&stripped, "");
            let title = title_of(&P_SUFFIX.replace(&no_ext, ""));
            mods.push(ScannedMod {
                id: base,
                filename: file,
                title,
                enabled: is_pak,
                size: meta.len(),
                modified: mtime_iso(&meta),
                kind: ModType::Pak,
                subtype: None,
                hybrid: Some(linked_ue4ss.is_some()),
                linked_paks: None,
                linked_ue4ss: sole,
                path: file_path,
                custom_name: None,
            });
        }
    }
    (mods, partial)
}

pub fn scan_mods(core: &Core) -> Vec<ScannedMod> {
    scan_mods_ex(core).0
}

#[cfg(test)]
pub(crate) mod test_game {
    use crate::ctx::testing::TestCore;
    use std::fs;

    /// A fake game folder: HumanitZ.exe-less layout with Paks + ~mods and a
    /// UE4SS Mods folder; gamePath set in the test config.
    pub struct Game {
        pub paks: String,
        pub mods_dir: String,
        pub ue4ss_mods: String,
    }

    pub fn make(t: &TestCore) -> Game {
        let root = crate::pjoin!(t.root_str(), "HumanitZ Game");
        let paks = crate::pjoin!(root, "HumanitZ", "Content", "Paks");
        let mods_dir = crate::pjoin!(paks, "~mods");
        let ue4ss_mods = crate::pjoin!(root, "HumanitZ", "Binaries", "Win64", "ue4ss", "Mods");
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&ue4ss_mods).unwrap();
        fs::write(crate::pjoin!(root, "HumanitZ", "Binaries", "Win64", "HumanitZ-Win64-Shipping.exe"), "").unwrap();
        fs::write(crate::pjoin!(root, "HumanitZ", "Binaries", "Win64", "ue4ss", "UE4SS.dll"), "").unwrap();
        t.config.set("gamePath", serde_json::Value::String(root.clone())).unwrap();
        Game { paks, mods_dir, ue4ss_mods }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use std::fs;

    #[test]
    fn scans_ue4ss_and_pak_mods() {
        let t = test_core();
        let g = test_game::make(&t);
        let lua = np::join2(&g.ue4ss_mods, "Cool_Mod");
        fs::create_dir_all(crate::pjoin!(lua, "Scripts")).unwrap();
        fs::write(crate::pjoin!(lua, "Scripts", "main.lua"), "").unwrap();
        fs::write(crate::pjoin!(lua, "_hzmm_link.json"), r#"{"pakFiles":["z1_Cool_P.pak.disabled"]}"#).unwrap();
        let cpp = np::join2(&g.ue4ss_mods, "Dmg");
        fs::create_dir_all(crate::pjoin!(cpp, "dlls")).unwrap();
        fs::write(crate::pjoin!(cpp, "dlls", "main.dll"), "").unwrap();
        fs::write(np::join2(&g.ue4ss_mods, "mods.txt"), "Dmg : 1\n").unwrap();
        fs::create_dir_all(np::join2(&g.ue4ss_mods, "BPModLoaderMod")).unwrap();
        fs::create_dir_all(np::join2(&g.ue4ss_mods, "NotAMod")).unwrap();
        fs::write(np::join2(&g.mods_dir, "z1_Cool_P.pak.disabled"), "xx").unwrap();
        fs::write(np::join2(&g.mods_dir, "Other-Thing_P.PAK"), "x").unwrap();
        fs::write(np::join2(&g.mods_dir, "notes.txt"), "x").unwrap();
        fs::write(np::join2(&g.paks, "pakchunk0-WindowsNoEditor.pak"), "x").unwrap();

        let (mods, partial) = scan_mods_ex(&t);
        assert!(!partial);
        let by_id: HashMap<&str, &ScannedMod> = mods.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(by_id.len(), 4, "{:?}", by_id.keys().collect::<Vec<_>>());
        let cool = by_id["ue4ss:Cool_Mod"];
        assert_eq!(cool.title, "Cool Mod");
        assert!(!cool.enabled);
        assert_eq!(cool.hybrid, Some(true));
        assert_eq!(cool.linked_paks.as_deref(), Some(&["z1_Cool_P.pak.disabled".to_string()][..]));
        let dmg = by_id["ue4ss:Dmg"];
        assert!(dmg.enabled);
        assert_eq!(dmg.subtype, Some(Ue4ssSubtype::Cpp));
        let pak = by_id["z1_Cool_P.pak"];
        assert_eq!(pak.title, "Cool");
        assert!(!pak.enabled);
        assert_eq!(pak.linked_ue4ss.as_deref(), Some("Cool_Mod"));
        assert_eq!(pak.size, 2);
        let other = by_id["Other-Thing_P.PAK"];
        assert!(other.enabled);
        assert_eq!(other.title, "Other Thing_P.PAK".replace(".PAK", "").replace("_P", ""));
        assert!(pak.modified.ends_with('Z'));

        update_cache_state(&t, cache_stamp(&t).unwrap(), mods.clone());
        assert!(is_cache_valid(&t));
        fs::write(np::join2(&g.mods_dir, "New_P.pak"), "x").unwrap();
        assert!(!is_cache_valid(&t));
    }

    #[test]
    fn a_list_scanned_across_a_change_is_not_cached() {
        let t = test_core();
        let g = test_game::make(&t);
        let lua = np::join2(&g.ue4ss_mods, "Cool");
        fs::create_dir_all(crate::pjoin!(lua, "Scripts")).unwrap();
        fs::write(crate::pjoin!(lua, "Scripts", "main.lua"), "").unwrap();
        fs::write(np::join2(&lua, "enabled.txt"), "").unwrap();

        // Stamped and scanned while the mod is on…
        let stamp = cache_stamp(&t).unwrap();
        let mods = scan_mods(&t);
        assert!(mods[0].enabled);
        // …then a switch lands (no mods.txt: no watched folder changes) and
        // reports itself before the scan gets to store its list.
        fs::remove_file(np::join2(&lua, "enabled.txt")).unwrap();
        invalidate_cache(&t);
        update_cache_state(&t, stamp, mods);
        assert!(!is_cache_valid(&t));

        // A pak folder made by hand while a scan runs (nothing reports it):
        // the folders were stamped before the scan, so it doesn't match.
        let stamp = cache_stamp(&t).unwrap();
        fs::create_dir_all(np::join2(&g.paks, "LogicMods")).unwrap();
        update_cache_state(&t, stamp, Vec::new());
        assert!(!is_cache_valid(&t));

        // With nothing in between the list is kept.
        let stamp = cache_stamp(&t).unwrap();
        update_cache_state(&t, stamp, scan_mods(&t));
        assert!(is_cache_valid(&t));
        assert_eq!(cached_mods(&t).iter().map(|m| m.enabled).collect::<Vec<_>>(), vec![false]);
    }

    #[test]
    fn linked_paks_are_checked() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        assert_eq!(read_linked_paks_or_none(&dir), Some(vec![]));
        fs::write(np::join2(&dir, "_hzmm_link.json"), "{bad").unwrap();
        assert_eq!(read_linked_paks_or_none(&dir), None);
        // `null` can't be read either; any other value lists nothing.
        fs::write(np::join2(&dir, "_hzmm_link.json"), "null").unwrap();
        assert_eq!(read_linked_paks_or_none(&dir), None);
        for other in ["5", "\"x\"", "true", "[]", "{}"] {
            fs::write(np::join2(&dir, "_hzmm_link.json"), other).unwrap();
            assert_eq!(read_linked_paks_or_none(&dir), Some(vec![]), "{other}");
        }
        fs::write(
            np::join2(&dir, "_hzmm_link.json"),
            r#"{"pakFiles":["A_P.pak.disabled","pakchunk0-Windows.pak","..\\x.pak","B.txt",5,"C.utoc"]}"#,
        )
        .unwrap();
        assert_eq!(read_linked_paks(&dir), vec!["A_P.pak".to_string(), "C.utoc".to_string()]);
    }
}
