//! ipc/mods-config.ts — a UE4SS mod's settings files: the author's schema
//! (hzmm.config.json), the list of config files, read / save, and the
//! schema's jump-to-file button. The naming rules here are shared with the
//! profile config snapshots (mods_profiles).

use crate::constants::CONFIG_EXTENSIONS;
use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::fsx;
use crate::lua_syntax::assert_lua_config_saveable;
use crate::node_path as np;
use crate::path_safety::{assert_safe_segment, openable_path, resolve_within};
use crate::steam;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

/// The file a renderer-supplied (mod folder, relative path) pair names, kept
/// inside THAT mod's folder: neither part may climb out, not even into a
/// sibling mod ("../OtherMod/Scripts/main.lua").
pub fn resolve_mod_config_path(mods_root: &str, mod_filename: &str, relative_path: &str) -> Result<String> {
    if mods_root.is_empty() {
        return Err(Error::msg("Invalid mods root"));
    }
    if mod_filename.is_empty() {
        return Err(Error::msg("Invalid mod filename"));
    }
    if relative_path.is_empty() {
        return Err(Error::msg("Invalid relative path"));
    }
    assert_safe_segment("modFilename", mod_filename)?;
    let mod_dir = np::join2(mods_root, mod_filename);
    let resolved = resolve_within(&mod_dir, &[relative_path])?;
    // "." / "Scripts/.." name the folder itself, not a file in it.
    if resolved == np::resolve1(&mod_dir) {
        return Err(Error::msg("Invalid relative path"));
    }
    Ok(resolved)
}

/// Files a profile config snapshot never captures or writes back: HZMM's own
/// state files, plus the files the installed mod version owns. Lowercase.
pub const SNAPSHOT_EXCLUDE_FILES: &[&str] = &["enabled.txt", "_hzmm_link.json", "hzmm.config.json", "modmanifest.json"];

/// HZMM's own markers in a mod folder, never a mod's settings.
pub const NON_CONFIG_FILES: &[&str] = &["enabled.txt", "_hzmm_link.json"];

/// A settings extension, not an excluded name, and for .lua / .txt (mostly
/// scripts and notes) "config" in the name.
fn matches_config_rule(name: &str, exts: &[&str], exclude: &[&str]) -> bool {
    let lower = name.to_lowercase();
    let ext = np::extname(&lower);
    if !exts.contains(&ext.as_str()) || exclude.contains(&lower.as_str()) {
        return false;
    }
    (ext != ".lua" && ext != ".txt") || lower.contains("config")
}

/// Whether a profile snapshot would capture `relative_path`. The restore side
/// checks it so an imported profile can't write mod code or HZMM's files.
pub fn is_snapshot_config_file(relative_path: &str) -> bool {
    if relative_path.is_empty() {
        return false;
    }
    let name = relative_path.rsplit(['\\', '/']).next().unwrap_or_default();
    matches_config_rule(name, CONFIG_EXTENSIONS, SNAPSHOT_EXCLUDE_FILES)
}

/// Whether a file of this name is one of a mod's settings files (the rule
/// the config file list uses).
pub fn is_config_file_name(name: &str) -> bool {
    matches_config_rule(name, CONFIG_EXTENSIONS, NON_CONFIG_FILES)
}

/// Walk `dir` for config files; `collector` gets each one's '/'-separated
/// relative path, full path and metadata. Folders are listed and entries
/// stat'ed by their `\\?\` forms, as Node's readdirSync and statSync did: an
/// entry whose name ends in a dot or a space is that entry, where its plain
/// path leads to another one or to none (which would fail the whole scan).
pub fn scan_config_dir(
    dir: &str,
    relative_base: &str,
    exts: &[&str],
    exclude: &[&str],
    collector: &mut dyn FnMut(&str, &str, &std::fs::Metadata),
) -> Result<()> {
    for entry in fsx::read_dir_names_namespaced(dir)? {
        let full = np::join2(dir, &entry);
        let rel = if relative_base.is_empty() { entry.clone() } else { np::join2(relative_base, &entry) };
        let meta = fsx::stat_namespaced(&full)?;
        if meta.is_dir() {
            scan_config_dir(&full, &rel, exts, exclude, collector)?;
        } else if meta.is_file() && matches_config_rule(&entry, exts, exclude) {
            collector(&rel.replace('\\', "/"), &full, &meta);
        }
    }
    Ok(())
}

fn is_pak_filename(name: &str) -> bool {
    name.ends_with(".pak") || name.ends_with(".pak.disabled")
}

/// `fs.existsSync`: Node asks Windows about the namespaced path (`\\?\C:\…`),
/// so trailing dots and spaces are part of the name it looks for
/// ("notes.ini." is not notes.ini), where a Win32 path has them dropped.
fn exists_sync(path: &str) -> bool {
    Path::new(&np::to_namespaced_path(path)).exists()
}

/// mods:get-config-schema — the mod's parsed hzmm.config.json; None for a
/// pak, a mod without one, or one that can't be read (the editor then falls
/// back to the comment-driven form).
pub fn get_config_schema(core: &Core, mod_filename: &str) -> Result<Option<Value>> {
    assert_safe_segment("modFilename", mod_filename)?;
    let Some(game) = core.game_path() else {
        return Ok(None);
    };
    if is_pak_filename(mod_filename) {
        return Ok(None);
    }
    let Some(mods_path) = steam::ue4ss_mods_path(&game) else {
        return Ok(None);
    };
    let schema = crate::pjoin!(mods_path, mod_filename, "hzmm.config.json");
    if !exists_sync(&schema) {
        return Ok(None);
    }
    match fsx::read_json(&schema) {
        Ok(Value::Null) => Ok(None),
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            core.log.warn(&format!("Failed to parse hzmm.config.json for {mod_filename}: {}", e.message));
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFile {
    pub name: String,
    pub relative_path: String,
    pub size: u64,
}

/// mods:get-config-files — the settings files in a UE4SS mod's folder.
pub fn get_config_files(core: &Core, mod_filename: &str) -> Result<Vec<ConfigFile>> {
    assert_safe_segment("modFilename", mod_filename)?;
    let Some(game) = core.game_path() else {
        return Ok(Vec::new());
    };
    if is_pak_filename(mod_filename) {
        return Ok(Vec::new());
    }
    let Some(mods_path) = steam::ue4ss_mods_path(&game) else {
        return Ok(Vec::new());
    };
    let mod_dir = np::join2(&mods_path, mod_filename);
    if !exists_sync(&mod_dir) {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    scan_config_dir(&mod_dir, "", CONFIG_EXTENSIONS, NON_CONFIG_FILES, &mut |rel, full, meta| {
        files.push(ConfigFile { name: np::basename(full), relative_path: rel.to_string(), size: meta.len() });
    })?;
    Ok(files)
}

fn config_target(core: &Core, mod_filename: &str, relative_path: &str) -> Result<String> {
    assert_safe_segment("modFilename", mod_filename)?;
    let game = core.game_path().ok_or_else(|| Error::msg("Game path not set"))?;
    let mods_path = steam::ue4ss_mods_path(&game).ok_or_else(|| Error::msg("UE4SS Mods folder not found"))?;
    resolve_mod_config_path(&mods_path, mod_filename, relative_path)
}

/// mods:read-config. The file is read by its `\\?\` form, as Node's
/// readFileSync read it: a name that ends in a dot or a space is that file.
/// Text for the editor alone: bytes that are no UTF-8 are kept in it
/// ([`fsx::editable_text`]) for [`save_config`] to write back.
pub fn read_config(core: &Core, mod_filename: &str, relative_path: &str) -> Result<String> {
    let resolved = config_target(core, mod_filename, relative_path)?;
    if !exists_sync(&resolved) {
        return Err(Error::msg("File not found"));
    }
    let bytes = fsx::read_bytes_namespaced(&resolved)?;
    if bytes.starts_with(b"\xFF\xFE") || bytes.starts_with(b"\xFE\xFF") {
        return Err(Error::msg("The file is UTF-16 text, which can't be edited here"));
    }
    Ok(fsx::editable_text(&bytes))
}

/// mods:save-config — the editor's text, written whole (tmp + rename, so a
/// crash mid-write never leaves the player's config cut short), by the
/// `\\?\` forms of the paths as Node wrote it: a name that ends in a dot or
/// a space is that file, not the one without them. A .lua file that would
/// no longer load is refused before anything is written.
pub fn save_config(core: &Core, mod_filename: &str, relative_path: &str, content: &str) -> Result<bool> {
    let resolved = config_target(core, mod_filename, relative_path)?;
    assert_lua_config_saveable(&resolved, relative_path, content)?;
    let keeps_bytes = fsx::read_bytes_namespaced(&resolved).is_ok_and(|now| std::str::from_utf8(&now).is_err());
    let bytes = if keeps_bytes { fsx::editable_bytes(content) } else { content.as_bytes().to_vec() };
    fsx::atomic_write_namespaced(&resolved, &bytes)?;
    Ok(true)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OpenSchemaResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
}

fn refused(reason: &'static str) -> OpenSchemaResult {
    OpenSchemaResult { ok: false, reason: Some(reason), resolved: None }
}

/// mods:open-schema-path — the schema's `{ path, relativeTo: game|mod,
/// action: open|reveal }`, resolved here and kept inside its base (the game
/// folder or the mod's). Only a folder or a text file (`openable_path`, by
/// its real name) is ever opened, at its real path; anything else is revealed.
pub fn open_schema_path(core: &Core, mod_filename: Option<&str>, spec: &Value) -> OpenSchemaResult {
    if !(spec.is_object() || spec.is_array()) {
        return refused("invalid-spec");
    }
    let Some(rel) = spec.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) else {
        return refused("invalid-path");
    };
    let Some(game) = core.game_path() else {
        return refused("no-game-path");
    };
    let relative_to_mod = spec.get("relativeTo").and_then(Value::as_str) == Some("mod");
    let reveal = spec.get("action").and_then(Value::as_str) == Some("reveal");
    let base = if relative_to_mod {
        let Some(m) = mod_filename.filter(|m| assert_safe_segment("modFilename", m).is_ok()) else {
            return refused("invalid-mod");
        };
        let Some(mods_path) = steam::ue4ss_mods_path(&game) else {
            return refused("no-ue4ss-mods");
        };
        np::join2(&mods_path, m)
    } else {
        game
    };
    let Ok(resolved) = resolve_within(&base, &[rel]) else {
        return refused("traversal-blocked");
    };
    if !exists_sync(&resolved) {
        return OpenSchemaResult { ok: false, reason: Some("not-found"), resolved: Some(resolved) };
    }
    let to_open = if reveal { None } else { openable_path(&resolved) };
    match to_open {
        Some(real) => {
            if let Err(e) = core.sys.open_path(&real) {
                core.log.warn(&format!("openPath warning: {}", e.message));
            }
        }
        None => core.sys.show_item_in_folder(&resolved),
    }
    OpenSchemaResult { ok: true, reason: None, resolved: Some(resolved) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::mods_scan::test_game;
    use serde_json::json;
    use std::fs;

    fn seed(dir: &str, files: &[(&str, &str)]) {
        for (rel, content) in files {
            let full = np::join2(dir, rel);
            fs::create_dir_all(np::dirname(&full)).unwrap();
            fs::write(&full, content).unwrap();
        }
    }

    fn collect(dir: &str) -> Vec<(String, String, u64)> {
        let mut out = Vec::new();
        scan_config_dir(dir, "", CONFIG_EXTENSIONS, NON_CONFIG_FILES, &mut |rel, full, meta| {
            out.push((rel.to_string(), np::basename(full), meta.len()));
        })
        .unwrap();
        out.sort();
        out
    }

    fn names(dir: &str) -> Vec<String> {
        collect(dir).into_iter().map(|(_, n, _)| n).collect()
    }

    #[test]
    fn a_file_in_another_encoding_keeps_its_bytes() {
        let t = test_core();
        let g = test_game::make(&t);
        let dir = np::join2(&g.ue4ss_mods, "Cfg");
        fs::create_dir_all(&dir).unwrap();
        // GBK and Big5 text (their second bytes may look like ASCII), a lone
        // Latin-1 letter, and real UTF-8 beside them.
        let old = b"; \xc9\xe8\xd6\xc3 \xb3\\ \xe9 \xe4\xb8\xad\r\nSpeed=1\r\n";
        fs::write(np::join2(&dir, "old.ini"), old).unwrap();
        let text = read_config(&t, "Cfg", "old.ini").unwrap();
        assert!(text.ends_with(" \u{4e2d}\r\nSpeed=1\r\n"));
        save_config(&t, "Cfg", "old.ini", &text).unwrap();
        assert_eq!(fs::read(np::join2(&dir, "old.ini")).unwrap(), old);
        save_config(&t, "Cfg", "old.ini", &text.replace("Speed=1", "Speed=\u{4e2d}")).unwrap();
        let edited = [&old[..old.len() - 3], "\u{4e2d}\r\n".as_bytes()].concat();
        assert_eq!(fs::read(np::join2(&dir, "old.ini")).unwrap(), edited);
        // In a UTF-8 file every character is itself, whatever it is.
        fs::write(np::join2(&dir, "new.ini"), "icon=\u{f7e9}").unwrap();
        save_config(&t, "Cfg", "new.ini", "icon=\u{f7e9}!").unwrap();
        assert_eq!(fs::read_to_string(np::join2(&dir, "new.ini")).unwrap(), "icon=\u{f7e9}!");
        // UTF-16 can't be edited this way: the editor leaves the file out.
        fs::write(np::join2(&dir, "wide.ini"), b"\xFF\xFEa\0=\x001\0").unwrap();
        assert!(read_config(&t, "Cfg", "wide.ini").is_err());
    }

    #[test]
    fn scan_config_dir_rules() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        assert!(collect(&dir).is_empty());
        seed(&dir, &[("settings.ini", "a=1"), ("sub/dir/options.json", "{}")]);
        assert_eq!(
            collect(&dir),
            vec![("settings.ini".into(), "settings.ini".into(), 3), ("sub/dir/options.json".into(), "options.json".into(), 2)]
        );

        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        seed(
            &dir,
            &[
                ("config.lua", "-- yes"),
                ("main.lua", "-- no"),
                ("config.txt", ""),
                ("README.txt", ""),
                ("enabled.txt", ""),
                ("_hzmm_link.json", "{}"),
                ("real-config.json", "{}"),
                ("README.md", ""),
                ("icon.png", ""),
                ("a/b/deep.ini", ""),
            ],
        );
        assert_eq!(names(&dir), vec!["deep.ini", "config.lua", "config.txt", "real-config.json"]);

        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        let all = ["a.ini", "b.cfg", "c.conf", "d.json", "e.toml", "f.yaml", "g.yml", "h.xml"];
        seed(&dir, &all.iter().map(|n| (*n, "")).collect::<Vec<_>>());
        assert_eq!(names(&dir), all.to_vec());
    }

    /// Makes each file through its `\\?\` path: the only way to a name that
    /// ends in a dot or a space (1.x's Node fs made such names that way).
    #[cfg(windows)]
    fn seed_namespaced(dir: &str, files: &[(&str, &str)]) {
        for (rel, content) in files {
            let full = np::to_namespaced_path(&np::join2(dir, rel));
            fs::create_dir_all(np::dirname(&full)).unwrap();
            fs::write(&full, content).unwrap();
        }
    }

    /// As Node's readdirSync and statSync, the scan takes each entry as
    /// itself: a file whose name ends in a dot or a space is no settings
    /// file (its extension is "." or ends in the space) and is passed over,
    /// and a folder whose name ends in a dot is listed as that folder.
    #[cfg(windows)]
    #[test]
    fn names_that_end_in_a_dot_or_a_space_are_scanned_as_themselves() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        seed(&dir, &[("settings.ini", "a=1")]);
        seed_namespaced(&dir, &[("config.ini.", "dotted"), ("notes.ini ", "spaced"), ("Scripts./config.lua", "return {}")]);
        assert_eq!(
            collect(&dir),
            vec![("Scripts./config.lua".into(), "config.lua".into(), 9), ("settings.ini".into(), "settings.ini".into(), 3)]
        );
    }

    /// The config editor reads and writes a file whose name ends in a dot or
    /// a space as that file, never the one without them, as 1.x's Node fs
    /// did; an error names the path as given, not its `\\?\` form.
    #[cfg(windows)]
    #[test]
    fn config_files_whose_names_end_in_a_dot_or_a_space_are_themselves() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = test_core();
        let g = test_game::make(&t);
        let mod_dir = np::join2(&g.ue4ss_mods, "Cfg");
        let at = |rel: &str| np::join2(&mod_dir, rel);
        let read = |rel: &str| fs::read_to_string(np::to_namespaced_path(&at(rel))).unwrap();
        let names = |rel: &str| {
            let mut names = fsx::read_dir_names_namespaced(&at(rel)).unwrap();
            names.sort();
            names
        };
        seed(&mod_dir, &[("config.ini", "plain"), ("Scripts/config.lua", "return { other = true }")]);
        seed_namespaced(&mod_dir, &[("config.ini.", "dotted"), ("Scripts./config.lua", "return {}")]);

        let mut files: Vec<(String, String, u64)> =
            get_config_files(&t, "Cfg").unwrap().into_iter().map(|f| (f.relative_path, f.name, f.size)).collect();
        files.sort();
        assert_eq!(
            files,
            vec![
                ("Scripts./config.lua".into(), "config.lua".into(), 9),
                ("Scripts/config.lua".into(), "config.lua".into(), 23),
                ("config.ini".into(), "config.ini".into(), 5),
            ]
        );

        assert_eq!(read_config(&t, "Cfg", "config.ini.").unwrap(), "dotted");
        assert_eq!(read_config(&t, "Cfg", "config.ini").unwrap(), "plain");
        assert_eq!(read_config(&t, "Cfg", "Scripts./config.lua").unwrap(), "return {}");

        assert!(save_config(&t, "Cfg", "config.ini.", "saved").unwrap());
        assert!(save_config(&t, "Cfg", "Scripts./config.lua", "return { saved = true }").unwrap());
        assert!(save_config(&t, "Cfg", "notes.ini ", "spaced").unwrap());
        assert_eq!(read("config.ini."), "saved");
        assert_eq!(read("Scripts./config.lua"), "return { saved = true }");
        assert_eq!(read("notes.ini "), "spaced");
        // The names without the dot or the space are left as they were, and no tmp stays.
        assert_eq!(read("config.ini"), "plain");
        assert_eq!(read("Scripts/config.lua"), "return { other = true }");
        assert_eq!(names(""), ["Scripts", "Scripts.", "config.ini", "config.ini.", "notes.ini "]);
        assert_eq!(names("Scripts."), ["config.lua"]);
        assert_eq!(names("Scripts"), ["config.lua"]);

        // A file another program holds: the read fails naming the path as given.
        let dotted = at("config.ini.");
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(np::to_namespaced_path(&dotted)).unwrap();
        let e = read_config(&t, "Cfg", "config.ini.").unwrap_err();
        assert_eq!((e.code, e.message), (Some("EBUSY"), format!("EBUSY: resource busy or locked, open '{dotted}'")));
        drop(held);
        // A save into a folder that is not there, and one whose rename fails.
        let e = save_config(&t, "Cfg", "Gone./config.ini", "x").unwrap_err();
        assert_eq!(e.message, format!("ENOENT: no such file or directory, open '{}.tmp'", at("Gone./config.ini")));
        let _busy = fsx::fault::set(|op, _, _| (op == fsx::fault::Op::Rename).then(|| fsx::fault::os(32)).flatten());
        let e = save_config(&t, "Cfg", "config.ini.", "lost").unwrap_err();
        assert_eq!(e.message, format!("EBUSY: resource busy or locked, rename '{dotted}.tmp' -> '{dotted}'"));
        assert_eq!(read("config.ini."), "saved");
        assert_eq!(names(""), ["Scripts", "Scripts.", "config.ini", "config.ini.", "notes.ini "]);
    }

    #[cfg(windows)]
    #[test]
    fn an_entry_that_leads_nowhere_fails_the_scan_as_node_s_stat_did() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        let link = np::join2(&dir, "linked");
        crate::test_util::make_junction(&link, &np::join2(&dir, "gone"));
        let e = scan_config_dir(&dir, "", CONFIG_EXTENSIONS, NON_CONFIG_FILES, &mut |_, _, _| {}).unwrap_err();
        assert_eq!((e.code, e.message), (Some("ENOENT"), format!("ENOENT: no such file or directory, stat '{link}'")));
    }

    #[test]
    fn snapshot_and_config_names() {
        assert!(is_snapshot_config_file("Scripts/config.lua"));
        assert!(is_snapshot_config_file("settings.ini"));
        assert!(!is_snapshot_config_file("Scripts\\main.lua"));
        assert!(!is_snapshot_config_file("hzmm.config.json"));
        assert!(!is_snapshot_config_file("ModManifest.json"));
        assert!(!is_snapshot_config_file(""));
        assert!(is_config_file_name("hzmm.config.json"));
        assert!(!is_config_file_name("Enabled.txt"));
    }

    const ROOT: &str = "C:\\Game\\HumanitZ\\HumanitZ\\Binaries\\Win64\\Mods";

    #[test]
    fn resolve_mod_config_path_rules() {
        assert_eq!(resolve_mod_config_path(ROOT, "MyMod", "config.ini").unwrap(), format!("{ROOT}\\MyMod\\config.ini"));
        assert_eq!(
            resolve_mod_config_path(ROOT, "MyMod", "Scripts/settings.json").unwrap(),
            format!("{ROOT}\\MyMod\\Scripts\\settings.json")
        );
        assert_eq!(
            resolve_mod_config_path(ROOT, "MyMod", "Scripts/../Config/mod.ini").unwrap(),
            format!("{ROOT}\\MyMod\\Config\\mod.ini")
        );
        assert_eq!(resolve_mod_config_path(ROOT, "my.mod.v1", "config.ini").unwrap(), format!("{ROOT}\\my.mod.v1\\config.ini"));
        let blocked = regex::Regex::new(r"(?i)traversal|invalid|separator|reserved").unwrap();
        for (m, r) in [
            ("../../../../../../Windows/System32", "config.ini"),
            ("..\\..\\..\\Windows\\System32", "hosts"),
            ("MyMod", "../../../../etc/passwd"),
            ("..", "..\\..\\Windows\\win.ini"),
            ("ModA", "../ModB/Scripts/main.lua"),
            ("MyMod", "."),
            ("MyMod", "Scripts/.."),
        ] {
            let e = resolve_mod_config_path(ROOT, m, r).unwrap_err();
            assert!(blocked.is_match(&e.message), "{m} {r}: {}", e.message);
        }
        assert!(resolve_mod_config_path(ROOT, "", "config.ini").is_err());
        assert!(resolve_mod_config_path(ROOT, "MyMod", "").is_err());
        assert!(resolve_mod_config_path("", "MyMod", "config.ini").is_err());
    }

    const VALID: &str = "local Config = {\n  Speed = 1.5,\n  Name = \"x\",\n}\nreturn Config\n";
    const UNESCAPED_QUOTE: &str = "local Config = {\n  Msg = \"He said \"hi\"\",\n}\nreturn Config\n";

    fn tmp_files(dir: &str) -> Vec<String> {
        walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn save_config_checks_lua() {
        let t = test_core();
        let g = test_game::make(&t);
        let mod_dir = np::join2(&g.ue4ss_mods, "TestMod");
        let read = |rel: &str| fs::read_to_string(np::join2(&mod_dir, rel)).unwrap();
        seed(&mod_dir, &[("config.lua", VALID)]);

        let next = VALID.replace("1.5", "2");
        assert!(save_config(&t, "TestMod", "config.lua", &next).unwrap());
        assert_eq!(read("config.lua"), next);
        assert!(tmp_files(&mod_dir).is_empty());
        assert_eq!(read_config(&t, "TestMod", "config.lua").unwrap(), next);

        let lua_err = regex::Regex::new(r"^Lua syntax error in config\.lua: \[[0-9]+:[0-9]+\] ").unwrap();
        for bad in ["local Config = {\n  X = ,\n}\nreturn Config\n", "local Config = {\n  A = 1,\n\nreturn Config\n", UNESCAPED_QUOTE] {
            seed(&mod_dir, &[("config.lua", VALID)]);
            let e = save_config(&t, "TestMod", "config.lua", bad).unwrap_err();
            assert!(lua_err.is_match(&e.message), "{}", e.message);
            assert_eq!(read("config.lua"), VALID);
            assert!(tmp_files(&mod_dir).is_empty());
        }

        // A file that does not exist yet is checked too.
        let e = save_config(&t, "TestMod", "new_config.lua", "X = ,").unwrap_err();
        assert!(e.message.starts_with("Lua syntax error in new_config.lua:"), "{}", e.message);
        assert!(!Path::new(&np::join2(&mod_dir, "new_config.lua")).exists());

        // The path as the editor gave it, and .lua in any case.
        seed(&mod_dir, &[("Scripts/lib/Config.LUA", VALID)]);
        let e = save_config(&t, "TestMod", "Scripts/lib/Config.LUA", "X = ,").unwrap_err();
        assert!(e.message.starts_with("Lua syntax error in Scripts/lib/Config.LUA: "), "{}", e.message);
        assert_eq!(read("Scripts/lib/Config.LUA"), VALID);

        // Lua 5.4 syntax UE4SS accepts saves.
        let lua54 = "local MAX <const> = 10\nlocal Config = { Max = MAX }\nreturn Config\n";
        seed(&mod_dir, &[("config.lua", lua54)]);
        assert!(save_config(&t, "TestMod", "config.lua", &lua54.replace("10", "20")).unwrap());

        // Other formats are never checked.
        for (rel, content) in [("settings.ini", "[General]\nX = ,\n"), ("config.txt", "X = {"), ("options.cfg", "A = \"He said \"hi there\"\"")] {
            assert!(save_config(&t, "TestMod", rel, content).unwrap());
            assert_eq!(read(rel), content);
        }

        assert_eq!(read_config(&t, "TestMod", "missing.ini").unwrap_err().message, "File not found");
        assert!(save_config(&t, "TestMod", "../Other/config.ini", "x").is_err());
    }

    #[test]
    fn schema_and_files() {
        let t = test_core();
        let g = test_game::make(&t);
        let mod_dir = np::join2(&g.ue4ss_mods, "Cfg");
        seed(&mod_dir, &[("hzmm.config.json", r#"{"fields":[1]}"#), ("Scripts/config.lua", "return {}"), ("Scripts/main.lua", ""), ("enabled.txt", "")]);
        assert_eq!(get_config_schema(&t, "Cfg").unwrap(), Some(json!({ "fields": [1] })));
        assert_eq!(get_config_schema(&t, "Cfg_P.pak").unwrap(), None);
        assert_eq!(get_config_schema(&t, "Missing").unwrap(), None);
        assert!(get_config_schema(&t, "../x").is_err());
        let files = get_config_files(&t, "Cfg").unwrap();
        let mut rels: Vec<&str> = files.iter().map(|f| f.relative_path.as_str()).collect();
        rels.sort();
        assert_eq!(rels, vec!["Scripts/config.lua", "hzmm.config.json"]);
        seed(&mod_dir, &[("hzmm.config.json", "{broken")]);
        assert_eq!(get_config_schema(&t, "Cfg").unwrap(), None);
    }

    #[test]
    fn open_schema_path_stays_inside() {
        let t = test_core();
        let g = test_game::make(&t);
        let game = t.game_path().unwrap();
        seed(&np::join2(&g.ue4ss_mods, "Cfg"), &[("notes.ini", ""), ("tool.exe", "")]);
        seed(&game, &[("HumanitZ/Saved/Config/Game.ini", "")]);

        assert_eq!(open_schema_path(&t, None, &json!(null)).reason, Some("invalid-spec"));
        assert_eq!(open_schema_path(&t, None, &json!([])).reason, Some("invalid-path"));
        assert_eq!(open_schema_path(&t, None, &json!({ "path": "../../x" })).reason, Some("traversal-blocked"));
        assert_eq!(open_schema_path(&t, Some("../x"), &json!({ "path": "a", "relativeTo": "mod" })).reason, Some("invalid-mod"));
        let missing = open_schema_path(&t, None, &json!({ "path": "nope.ini" }));
        assert_eq!((missing.ok, missing.reason), (false, Some("not-found")));

        let opened = open_schema_path(&t, None, &json!({ "path": "HumanitZ/Saved/Config/Game.ini" }));
        assert!(opened.ok);
        assert_eq!(t.sys.opened_paths.lock().unwrap().len(), 1);
        let shown = open_schema_path(&t, Some("Cfg"), &json!({ "path": "tool.exe", "relativeTo": "mod", "action": "open" }));
        assert!(shown.ok);
        assert_eq!(t.sys.opened_paths.lock().unwrap().len(), 1, "an exe is never opened");
        assert_eq!(t.sys.shown.lock().unwrap().len(), 1);
        open_schema_path(&t, Some("Cfg"), &json!({ "path": "notes.ini", "relativeTo": "mod", "action": "reveal" }));
        assert_eq!(t.sys.shown.lock().unwrap().len(), 2);
    }

    /// "open" opens only folders and text or config files, by their real
    /// name; anything else is only revealed.
    #[test]
    fn open_schema_path_opens_only_folders_and_text_files() {
        let t = test_core();
        let g = test_game::make(&t);
        let mod_dir = np::join2(&g.ue4ss_mods, "Cfg");
        seed(
            &mod_dir,
            &[
                (".bat", ""),
                ("sample.cmd", ""),
                ("sample.pyw", ""),
                ("README", ""),
                ("notes.ini", ""),
                ("Logs/run.log", ""),
                ("Scripts/config.lua", ""),
            ],
        );
        let open = |path: &str| {
            let r = open_schema_path(&t, Some("Cfg"), &json!({ "path": path, "relativeTo": "mod", "action": "open" }));
            assert!(r.ok, "{path}: {:?}", r.reason);
        };
        let revealed = [".bat", "sample.pyw", "sample.cmd::$DATA", "README"];
        for path in revealed {
            open(path);
        }
        assert_eq!(*t.sys.opened_paths.lock().unwrap(), Vec::<String>::new());
        assert_eq!(t.sys.shown.lock().unwrap().len(), revealed.len());

        // What opens is the real path.
        let real_dir = openable_path(&mod_dir).unwrap();
        for path in ["notes.ini", "Logs", "Logs/run.log", "Scripts/config.lua"] {
            open(path);
        }
        assert_eq!(
            *t.sys.opened_paths.lock().unwrap(),
            vec![
                np::join2(&real_dir, "notes.ini"),
                np::join2(&real_dir, "Logs"),
                crate::pjoin!(&real_dir, "Logs", "run.log"),
                crate::pjoin!(&real_dir, "Scripts", "config.lua"),
            ]
        );
        assert_eq!(t.sys.shown.lock().unwrap().len(), revealed.len());
    }

    /// As fs.existsSync, a trailing dot or space is part of the name looked
    /// for: no file has it, so nothing opens or shows and the player gets
    /// "File not found".
    #[test]
    fn open_schema_path_keeps_trailing_dots_and_spaces() {
        let t = test_core();
        let g = test_game::make(&t);
        let mod_dir = np::join2(&g.ue4ss_mods, "Cfg");
        seed(&mod_dir, &[("sample.cmd", ""), ("notes.ini", ""), ("Logs/run.log", "")]);
        for path in ["sample.cmd.", "sample.cmd ", "sample.cmd. .", "notes.ini.", "notes.ini ", "Logs.", "Logs /run.log"] {
            for action in ["open", "reveal"] {
                let r = open_schema_path(&t, Some("Cfg"), &json!({ "path": path, "relativeTo": "mod", "action": action }));
                assert_eq!((r.ok, r.reason), (false, Some("not-found")), "{path}");
                assert_eq!(r.resolved, Some(np::join2(&mod_dir, path)), "{path}");
            }
        }
        assert!(t.sys.opened_paths.lock().unwrap().is_empty());
        assert!(t.sys.shown.lock().unwrap().is_empty());
        assert!(open_schema_path(&t, Some("Cfg"), &json!({ "path": "notes.ini", "relativeTo": "mod" })).ok);
    }

    /// The config editor's reads find a file as 1.x did: a trailing dot is
    /// part of the name.
    #[test]
    fn read_config_keeps_trailing_dots() {
        let t = test_core();
        let g = test_game::make(&t);
        seed(&np::join2(&g.ue4ss_mods, "Cfg"), &[("config.ini", "a=1")]);
        assert_eq!(read_config(&t, "Cfg", "config.ini").unwrap(), "a=1");
        assert_eq!(read_config(&t, "Cfg", "config.ini.").unwrap_err().message, "File not found");
        assert_eq!(read_config(&t, "Cfg", "config.ini ").unwrap_err().message, "File not found");
    }
}
