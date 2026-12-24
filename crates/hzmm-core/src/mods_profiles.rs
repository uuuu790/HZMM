//! ipc/mods-profiles.ts — a profile's snapshot of the mods' settings files,
//! and putting one back. A profile can be imported from a file somebody else
//! made, so restoring may only ever put text into a settings file of an
//! installed mod: never a script, never UE4SS's own mods, never outside the
//! mod's folder.

use crate::constants::{BUILTIN_MODS, CONFIG_EXTENSIONS};
use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::fsx;
use crate::lua_syntax::{lua_data_error, lua_holds_code};
use crate::mods_config::{is_config_file_name, resolve_mod_config_path, scan_config_dir, SNAPSHOT_EXCLUDE_FILES};
use crate::mods_scan::invalidate_cache;
use crate::node_path as np;
use crate::path_safety::{assert_safe_segment, is_real_path_within};
use crate::steam;
use crate::types::ConfigSnapshot;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashMap;

fn is_lua_name(name: &str) -> bool {
    name.len() >= 4 && name.is_char_boundary(name.len() - 4) && name[name.len() - 4..].eq_ignore_ascii_case(".lua")
}

/// The schema and the manifest: they belong to the installed version of the mod.
fn belongs_to_the_version(relative_path: &str) -> bool {
    SNAPSHOT_EXCLUDE_FILES.contains(&np::basename(&relative_path.replace('\\', "/")).to_lowercase().as_str())
}

/// Why one file of a snapshot is not written back, or None when it is fine.
fn why_not_restored(relative_path: &str, content: &Value) -> Option<String> {
    let Some(text) = content.as_str() else {
        return Some("its content is not text".into());
    };
    let name = np::basename(&relative_path.replace('\\', "/"));
    if !is_config_file_name(&name) {
        return Some("it is not a settings file".into());
    }
    if belongs_to_the_version(relative_path) {
        return Some("it belongs to the installed version of the mod, not to a profile".into());
    }
    // A .lua settings file is run by its mod: only one that holds nothing
    // but values goes in.
    if is_lua_name(&name) {
        if let Some(problem) = lua_data_error(text) {
            return Some(format!("as a Lua settings file it may only hold values ({problem})"));
        }
    }
    None
}

/// Whether the Lua file at `file` holds code. A file that is not there holds
/// none; one that can't be read is taken to (it is left alone).
fn holds_lua_code(file: &str) -> bool {
    match fsx::read_text(file) {
        Ok(text) => lua_holds_code(&text),
        Err(e) => Error::from(e).code != Some("ENOENT"),
    }
}

/// profiles:snapshot-configs — every settings file of every installed UE4SS
/// mod (not HZMM's markers, not the files the mod version owns).
pub fn snapshot_configs(core: &Core) -> Result<ConfigSnapshot> {
    let mut snapshot = ConfigSnapshot::new();
    let Some(game) = core.game_path() else {
        return Ok(snapshot);
    };
    let Some(mods_path) = steam::ue4ss_mods_path(&game) else {
        return Ok(snapshot);
    };
    for dir in fsx::read_dir_names(&mods_path)? {
        if BUILTIN_MODS.contains(&dir.as_str()) {
            continue;
        }
        let mod_dir = np::join2(&mods_path, &dir);
        if !fsx::stat(&mod_dir)?.is_dir() {
            continue;
        }
        let mut configs: IndexMap<String, String> = IndexMap::new();
        scan_config_dir(&mod_dir, "", CONFIG_EXTENSIONS, SNAPSHOT_EXCLUDE_FILES, &mut |rel, full, _| {
            // A profile holds text: one in another encoding would come back damaged.
            match fsx::read_bytes(full).map(String::from_utf8) {
                Ok(Ok(text)) => {
                    configs.insert(rel.to_string(), text);
                }
                Ok(Err(_)) => core.log.warn(format!("Profile: {dir}/{rel} is not UTF-8 text, so its settings are not kept in the profile")),
                Err(_) => {}
            }
        })?;
        if !configs.is_empty() {
            snapshot.insert(dir, configs);
        }
    }
    Ok(snapshot)
}

/// profiles:restore-configs — a saved profile's snapshot, or whatever an
/// imported profile put in its place. Every mod name, path and content is
/// checked before anything is written; what does not pass is left out and
/// logged, the rest goes in. Returns how many settings are not as the profile
/// has them, for the player to be told of.
pub fn restore_configs(core: &Core, snapshot: &Value) -> Result<usize> {
    let Some(snapshot) = snapshot.as_object().filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    let game = core.game_path().ok_or_else(|| Error::msg("Game path not set"))?;
    let Some(mods_path) = steam::ue4ss_mods_path(&game) else {
        return Ok(0); // none of its script mods is here
    };

    let mut written = 0usize;
    let mut left_out = 0usize;
    // Of those, what never was the player's to set.
    let mut not_settings = 0usize;
    let mut leave_out = |what: &str, why: &str| {
        left_out += 1;
        core.log.warn(&format!("Profile restore: {what} left out — {why}"));
    };

    // Names are looked up among the real folder names, case-insensitive like
    // Windows.
    let installed: HashMap<String, String> = fsx::read_dir_names(&mods_path)
        .unwrap_or_default()
        .into_iter()
        .map(|n| (n.to_lowercase(), n))
        .collect();

    for (mod_name, configs) in snapshot {
        if mod_name.is_empty() {
            continue;
        }
        if let Err(e) = assert_safe_segment("modName", mod_name) {
            leave_out(mod_name, &e.message);
            continue;
        }
        let lower = mod_name.to_lowercase();
        if BUILTIN_MODS.iter().any(|b| b.to_lowercase() == lower) {
            leave_out(mod_name, "it is one of UE4SS's own mods");
            not_settings += 1;
            continue;
        }
        let Some(real_name) = installed.get(&lower) else {
            continue; // not installed here
        };
        let mod_dir = np::join2(&mods_path, real_name);
        if !std::fs::metadata(&mod_dir).map(|m| m.is_dir()).unwrap_or(false) {
            continue;
        }
        let entries: Vec<(String, &Value)> = match configs {
            Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v)).collect(),
            Value::Array(a) => a.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
            _ => continue,
        };

        for (rel, content) in entries {
            let what = format!("{mod_name}/{rel}");
            // Plain names only.
            let resolved = (|| -> Result<String> {
                for segment in rel.split(['\\', '/']) {
                    assert_safe_segment("relativePath", segment)?;
                }
                resolve_mod_config_path(&mods_path, real_name, &rel)
            })();
            let resolved = match resolved {
                Ok(r) => r,
                Err(e) => {
                    leave_out(&what, &e.message);
                    continue;
                }
            };
            let text = content.as_str().unwrap_or_default();
            let now = fsx::read_bytes(&resolved).ok();
            if content.is_string() && now.as_ref().is_some_and(|now| String::from_utf8_lossy(now) == text) {
                continue; // as the profile has it already
            }
            if let Some(why) = why_not_restored(&rel, content) {
                leave_out(&what, &why);
                if belongs_to_the_version(&rel) {
                    not_settings += 1;
                }
                continue;
            }
            if now.is_some_and(|now| std::str::from_utf8(&now).is_err()) {
                leave_out(&what, "the file is not UTF-8 text, which is all a profile can hold");
                continue;
            }
            // A folder junction inside the mod folder would carry the write elsewhere.
            if !is_real_path_within(&mod_dir, &resolved) {
                leave_out(&what, "it leads outside the mod folder");
                continue;
            }
            // A Lua file named like a settings file that holds code (a helper
            // the mod calls) is part of the mod's program.
            if is_lua_name(&resolved) && holds_lua_code(&resolved) {
                leave_out(&what, "the file it would replace holds code, not settings");
                continue;
            }
            let tmp = format!("{resolved}.tmp");
            let r = (|| -> Result<()> {
                fsx::mkdir_p(&np::dirname(&resolved))?;
                fsx::write_synced(&tmp, text.as_bytes())?;
                fsx::rename(&tmp, &resolved)?;
                Ok(())
            })();
            match r {
                Ok(()) => written += 1,
                Err(e) => {
                    // One file that can't be written must not keep the rest
                    // out. Only a file goes: a folder of the mod that happens
                    // to bear the temp file's name stays, with all it holds.
                    let _ = fsx::rm(&tmp);
                    leave_out(&what, &e.message);
                }
            }
        }
    }

    invalidate_cache(core);
    if left_out > 0 {
        core.log.warn(&format!("Profile restore: {written} settings files written, {left_out} left out"));
    }
    Ok(left_out - not_settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::{test_core, TestCore};
    use crate::mods_scan::test_game;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    const MAIN_LUA: &str = "print(\"the mod itself\")\n";
    const DATA_LUA: &str = "local Config = {\n  Radius = 500,\n  Enabled = true,\n  Key = Key.F5,\n}\nreturn Config\n";

    struct Env {
        t: TestCore,
        mods: String,
    }

    impl Env {
        fn new() -> Env {
            let t = test_core();
            let g = test_game::make(&t);
            let e = Env { t, mods: g.ue4ss_mods };
            e.put("Cool/Scripts/main.lua", MAIN_LUA);
            e.put("Cool/enabled.txt", "");
            e.put("Cool/config.lua", DATA_LUA);
            e.put("Cool/settings.ini", "[General]\nSpeed=1\n");
            e.put("Cool/data/options.json", "{\"a\":1}");
            e.put("Cool/notes.txt", "read me");
            e.put("shared/UEHelpers/UEHelpers.lua", "return {}\n");
            e.put("shared/UEHelpers/config.lua", "return { stock = true }\n");
            e
        }
        fn path(&self, rel: &str) -> String {
            np::join2(&self.mods, rel)
        }
        fn put(&self, rel: &str, content: &str) {
            let p = self.path(rel);
            fs::create_dir_all(np::dirname(&p)).unwrap();
            fs::write(p, content).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.path(rel)).unwrap()
        }
        fn exists(&self, rel: &str) -> bool {
            Path::new(&self.path(rel)).exists()
        }
        fn warnings(&self) -> Vec<String> {
            self.t.log.read_recent(500).into_iter().filter(|l| l.contains("[WARN]")).collect()
        }
        fn restore(&self, v: Value) -> usize {
            restore_configs(&self.t, &v).unwrap()
        }
    }

    #[test]
    fn a_profile_taken_here_goes_back() {
        let e = Env::new();
        let snap = snapshot_configs(&e.t).unwrap();
        assert_eq!(snap.keys().collect::<Vec<_>>(), vec!["Cool"]);
        let mut files: Vec<&String> = snap["Cool"].keys().collect();
        files.sort();
        assert_eq!(files, vec!["config.lua", "data/options.json", "settings.ini"]);
        e.put("Cool/config.lua", "return { Radius = 1 }\n");
        e.put("Cool/settings.ini", "[General]\nSpeed=9\n");
        e.put("Cool/data/options.json", "{\"a\":2}");
        assert_eq!(e.restore(serde_json::to_value(&snap).unwrap()), 0);
        assert_eq!(e.read("Cool/config.lua"), DATA_LUA);
        assert_eq!(e.read("Cool/settings.ini"), "[General]\nSpeed=1\n");
        assert_eq!(e.read("Cool/data/options.json"), "{\"a\":1}");
        assert_eq!(e.warnings(), Vec::<String>::new());

        e.put("Other/Scripts/main.lua", MAIN_LUA);
        e.put("Other/Scripts/lib/config.lua", "return {}\n");
        e.put("Other/my_config.txt", "x=1");
        e.put("Other/layout.xml", "<a/>");
        let snap = snapshot_configs(&e.t).unwrap();
        for files in snap.values() {
            for rel in files.keys() {
                assert!(is_config_file_name(&np::basename(rel)), "{rel}");
            }
        }
        let mut other: Vec<&String> = snap["Other"].keys().collect();
        other.sort();
        assert_eq!(other, vec!["Scripts/lib/config.lua", "layout.xml", "my_config.txt"]);

        assert_eq!(e.restore(json!({ "Gone": { "config.ini": "x=1" }, "Cool": { "settings.ini": "restored" } })), 0);
        assert!(!e.exists("Gone"));
        assert_eq!(e.read("Cool/settings.ini"), "restored");
        assert_eq!(e.restore(json!(null)), 0);
    }

    #[test]
    fn the_player_is_told_of_settings_that_did_not_come_back() {
        let e = Env::new();
        let locked = e.path("Cool/settings.ini");
        let read_only = |on: bool| {
            let mut p = fs::metadata(&locked).unwrap().permissions();
            p.set_readonly(on);
            fs::set_permissions(&locked, p).unwrap();
        };
        read_only(true);
        // As it is already: nothing to tell.
        assert_eq!(e.restore(json!({ "Cool": { "settings.ini": "[General]\nSpeed=1\n" } })), 0);
        let missed = e.restore(json!({ "Cool": { "settings.ini": "[General]\nSpeed=9\n", "data/options.json": "{}" } }));
        read_only(false);
        assert_eq!(missed, 1);
        assert_eq!(e.read("Cool/settings.ini"), "[General]\nSpeed=1\n");
        assert_eq!(e.read("Cool/data/options.json"), "{}");
        // What never was the player's to set is only logged.
        assert_eq!(e.restore(json!({ "shared": { "UEHelpers/config.lua": "return {}" }, "Cool": { "hzmm.config.json": "{}" } })), 0);
        assert_eq!(e.restore(json!({ "Cool": { "config.lua": "os.exit()" } })), 1);
        // No script mods here at all.
        fs::remove_dir_all(&e.mods).unwrap();
        assert_eq!(e.restore(json!({ "Cool": { "settings.ini": "x" } })), 0);
    }

    #[test]
    fn settings_in_another_encoding_stay_as_they_are() {
        let e = Env::new();
        let gbk = b"; \xc9\xe8\xd6\xc3\r\nSpeed=1\r\n";
        fs::write(e.path("Cool/old.ini"), gbk).unwrap();
        let snap = snapshot_configs(&e.t).unwrap();
        assert!(!snap["Cool"].contains_key("old.ini"), "a profile can't hold it");
        assert!(snap["Cool"].contains_key("settings.ini"));
        // A profile 1.x made has it with the bytes lost.
        let lossy = String::from_utf8_lossy(gbk).into_owned();
        assert_eq!(e.restore(json!({ "Cool": { "old.ini": lossy } })), 0);
        assert_eq!(e.restore(json!({ "Cool": { "old.ini": lossy.replace("Speed=1", "Speed=2") } })), 1);
        assert_eq!(fs::read(e.path("Cool/old.ini")).unwrap(), gbk);
    }

    #[test]
    fn never_writes_what_a_mod_runs() {
        let e = Env::new();
        let planted = "os.execute(\"calc\")";
        e.restore(json!({ "Cool": {
            "Scripts/main.lua": planted, "main.lua": planted, "Scripts/helper.lua": planted,
            "dlls/main.dll": planted, "enabled.txt": planted,
            "_hzmm_link.json": "{\"pakFiles\":[\"pakchunk0-WindowsNoEditor.pak\"]}",
            "notes.txt": planted, "run.bat": planted, "settings.ini": "kept going",
        }}));
        assert_eq!(e.read("Cool/Scripts/main.lua"), MAIN_LUA);
        assert_eq!(e.read("Cool/enabled.txt"), "");
        assert_eq!(e.read("Cool/notes.txt"), "read me");
        for rel in ["Cool/main.lua", "Cool/Scripts/helper.lua", "Cool/dlls/main.dll", "Cool/_hzmm_link.json", "Cool/run.bat"] {
            assert!(!e.exists(rel), "{rel}");
        }
        assert_eq!(e.read("Cool/settings.ini"), "kept going");
        assert!(e.warnings().iter().filter(|w| w.contains("left out")).count() >= 8);
    }

    #[test]
    fn lua_settings_hold_values_only() {
        for text in [
            "os.execute(\"calc\")\nreturn {}\n",
            "return { Radius = tonumber(\"5\") }\n",
            "local Config = { run = function() end }\nreturn Config\n",
            "local t = {}\nfor i = 1, 3 do t[i] = i end\nreturn t\n",
            "package.path = \"\\\\\\\\host\\\\share\\\\?.lua\"\nreturn {}\n",
            "local p = package\np.path = \"x\"\nreturn {}\n",
            "_G.package.path = \"x\"\nreturn {}\n",
            "require = 1\nreturn {}\n",
            "Key.F5 = 0\nreturn {}\n",
            "ModifierKey[\"CONTROL\"] = 0\nreturn {}\n",
            "Key.F5.code = 0\nreturn {}\n",
            "this is } not lua",
        ] {
            let e = Env::new();
            e.restore(json!({ "Cool": { "config.lua": text, "settings.ini": "still written" } }));
            assert_eq!(e.read("Cool/config.lua"), DATA_LUA, "{text}");
            assert_eq!(e.read("Cool/settings.ini"), "still written");
            assert!(
                e.warnings().iter().any(|w| w.contains("Cool/config.lua") && w.contains("may only hold values")),
                "{text}: {:?}",
                e.warnings()
            );
        }
        for text in [
            "return {\n  Radius = 750,\n  Names = { \"a\", \"b\" },\n  [\"odd key\"] = -1.5,\n}\n",
            "local Config = {}\nConfig.Radius = 750\nConfig.Keys = { Open = Key.F5, Mod = ModifierKey.CONTROL }\nreturn Config\n",
            "Radius = 750\nEnabled = not false\nLabel = \"a\" .. \"b\"\n",
        ] {
            let e = Env::new();
            e.restore(json!({ "Cool": { "config.lua": text } }));
            assert_eq!(e.read("Cool/config.lua"), text);
            assert_eq!(e.warnings(), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn never_replaces_lua_that_holds_code() {
        let e = Env::new();
        let helper = "local M = {}\nfunction M.migrate(old) return old end\nreturn M\n";
        e.put("Cool/config_migrate.lua", helper);
        e.restore(json!({ "Cool": {
            "config_migrate.lua": "return { migrated = true }\n",
            "config.lua": "return { Radius = 9 }\n",
            "config_new.lua": "return { fresh = 1 }\n",
        }}));
        assert_eq!(e.read("Cool/config_migrate.lua"), helper);
        assert!(e.warnings().iter().any(|w| w.contains("Cool/config_migrate.lua") && w.contains("holds code")));
        assert_eq!(e.read("Cool/config.lua"), "return { Radius = 9 }\n");
        assert_eq!(e.read("Cool/config_new.lua"), "return { fresh = 1 }\n");

        // A broken settings file, or one naming a global of its mod, is still replaced.
        let e = Env::new();
        e.put("Cool/config.lua", "return { Radius = \n");
        e.put("Cool/keys_config.lua", "return { Mode = CoolModes.Fast, Open = Key.F5 }\n");
        e.restore(json!({ "Cool": { "config.lua": "return { Radius = 9 }\n", "keys_config.lua": "return { Open = Key.F6 }\n" } }));
        assert_eq!(e.read("Cool/config.lua"), "return { Radius = 9 }\n");
        assert_eq!(e.read("Cool/keys_config.lua"), "return { Open = Key.F6 }\n");
        assert_eq!(e.warnings(), Vec::<String>::new());
    }

    #[test]
    fn stays_out_of_ue4ss_mods_and_other_folders() {
        let e = Env::new();
        e.restore(json!({
            "shared": { "UEHelpers/config.lua": "return { planted = true }\n" },
            "SHARED": { "UEHelpers/config.lua": "return { planted = true }\n" },
            "Keybinds": { "config.ini": "x=1" },
        }));
        assert_eq!(e.read("shared/UEHelpers/config.lua"), "return { stock = true }\n");
        assert!(!e.exists("Keybinds"));

        e.put("Victim/Scripts/main.lua", MAIN_LUA);
        e.put("Victim/config.ini", "mine");
        e.restore(json!({
            "Cool": {
                "../Victim/config.ini": "crossed",
                "..\\Victim\\config.ini": "crossed",
                "../../config.ini": "crossed",
                "C:/Windows/Temp/hzmm-config.ini": "crossed",
            },
            "../Mods/Victim": { "config.ini": "crossed" },
            "Cool/../Victim": { "config.ini": "crossed" },
        }));
        assert_eq!(e.read("Victim/config.ini"), "mine");
        assert!(!Path::new(&np::join2(&np::dirname(&e.mods), "config.ini")).exists());
    }

    #[test]
    fn does_not_follow_a_junction_out() {
        let e = Env::new();
        let outside = np::join2(&e.t.root_str(), "outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(np::join2(&outside, "config.ini"), "the player's own file").unwrap();
        let link = e.path("Cool/linked");
        crate::test_util::make_junction(&link, &outside);

        e.restore(json!({ "Cool": { "linked/config.ini": "crossed", "linked/new.ini": "crossed", "settings.ini": "fine" } }));
        assert_eq!(fs::read_to_string(np::join2(&outside, "config.ini")).unwrap(), "the player's own file");
        assert!(!Path::new(&np::join2(&outside, "new.ini")).exists());
        assert_eq!(e.read("Cool/settings.ini"), "fine");
        assert!(e.warnings().iter().any(|w| w.contains("leads outside the mod folder")));
        fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn content_that_is_not_text_or_cannot_be_written() {
        let e = Env::new();
        e.restore(json!({
            "Cool": { "settings.ini": {}, "data/options.json": 42, "extra.cfg": "written" },
            "Broken": null,
            "Listy": ["a"],
        }));
        assert_eq!(e.read("Cool/settings.ini"), "[General]\nSpeed=1\n");
        assert_eq!(e.read("Cool/data/options.json"), "{\"a\":1}");
        assert_eq!(e.read("Cool/extra.cfg"), "written");
        assert_eq!(e.warnings().iter().filter(|w| w.contains("its content is not text")).count(), 2);

        let e = Env::new();
        fs::create_dir_all(e.path("Cool/blocked.ini")).unwrap();
        assert_eq!(e.restore(json!({ "Cool": { "blocked.ini": "x", "settings.ini": "after it" } })), 1);
        assert_eq!(e.read("Cool/settings.ini"), "after it");
        assert!(fs::metadata(e.path("Cool/blocked.ini")).unwrap().is_dir());
        assert!(!e.exists("Cool/blocked.ini.tmp"));
        assert!(e.warnings().iter().any(|w| w.contains("Cool/blocked.ini")));
    }

    #[test]
    fn a_folder_named_like_the_temp_file_is_left_as_it_is() {
        let e = Env::new();
        e.put("Cool/settings.ini.tmp/notes.txt", "the mod's own");
        let folder = e.path("Cool/settings.ini.tmp");
        let mut perms = fs::metadata(&folder).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&folder, perms).unwrap();

        assert_eq!(e.restore(json!({ "Cool": { "settings.ini": "not written", "extra.cfg": "written" } })), 1);
        // The temp file can't be written where the folder is: that file is
        // left out, the folder keeps what it holds and its attributes.
        assert_eq!(e.read("Cool/settings.ini"), "[General]\nSpeed=1\n");
        assert_eq!(e.read("Cool/settings.ini.tmp/notes.txt"), "the mod's own");
        let mut perms = fs::metadata(&folder).unwrap().permissions();
        assert!(perms.readonly());
        assert_eq!(e.read("Cool/extra.cfg"), "written");
        // The reason is Node's: the code, its text, the call and the path.
        let warnings = e.warnings();
        let why = format!("Cool/settings.ini left out — EISDIR: illegal operation on a directory, open '{folder}'");
        assert!(warnings.iter().any(|w| w.ends_with(&why)), "{warnings:?}");

        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&folder, perms).unwrap();
    }

    #[test]
    fn what_counts_as_a_settings_file() {
        for name in ["config.lua", "MyConfig.LUA", "settings.ini", "a.cfg", "a.conf", "a.json", "a.toml", "a.yaml", "a.yml", "a.xml", "config.txt", "hzmm.config.json"] {
            assert!(is_config_file_name(name), "{name}");
        }
        for name in ["main.lua", "helper.lua", "notes.txt", "enabled.txt", "Enabled.TXT", "_hzmm_link.json", "main.dll", "run.bat", "config", "config.lua.exe", "a.pak"] {
            assert!(!is_config_file_name(name), "{name}");
        }
    }
}
