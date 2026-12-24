//! ipc/mods-registry.ts — UE4SS's mods.txt / mods.json: which mods it loads.

use crate::error::{Error, Result};
use crate::fsx;
use crate::js;
use crate::logger::Logger;
use crate::node_path as np;
use indexmap::IndexMap;
use regex::{NoExpand, Regex};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

fn write_registry(path: &str, content: &str) -> Result<()> {
    fsx::atomic_write(path, content.as_bytes())
}

static KEYBINDS_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?imR)^;.*keybinds.*$").unwrap());

/// Set a mod's line in mods.txt and its entry in mods.json (both only where
/// the file exists). Best-effort: failures are logged.
pub fn sync_ue4ss_mod_registry(mods_path: &str, mod_name: &str, enabled: bool, log: &Logger) {
    let txt = np::join2(mods_path, "mods.txt");
    if Path::new(&txt).exists() {
        let r = (|| -> Result<()> {
            let mut content = fsx::read_text(&txt)?;
            // Every line of this mod, indented ones too, in any case: to
            // Windows (and UE4SS) `mymod` and `MyMod` are the same folder.
            let re = Regex::new(&format!(r"(?mi)^[ \t]*({})[ \t]*:[ \t]*[0-9]+", regex::escape(mod_name))).unwrap();
            let new_line = format!("{mod_name} : {}", if enabled { '1' } else { '0' });
            if re.is_match(&content) {
                content = re.replace_all(&content, NoExpand(&new_line)).into_owned();
            } else if enabled {
                // Only an enabled mod is added: disabled entries are clutter.
                if let Some(m) = KEYBINDS_COMMENT.find(&content) {
                    let found = m.as_str().to_string();
                    content = content.replacen(&found, &format!("{new_line}\n{found}"), 1);
                } else {
                    content = format!("{}\n{new_line}\n", js::trim_end(&content));
                }
            }
            write_registry(&txt, &content)
        })();
        if let Err(e) = r {
            log.warn(&format!("Failed to sync mods.txt: {}", e.message));
        }
    }

    let json = np::join2(mods_path, "mods.json");
    if Path::new(&json).exists() {
        let r = (|| -> Result<()> {
            let mut mods = fsx::read_json(&json)?;
            let Some(list) = mods.as_array_mut() else {
                log.warn("mods.json is not an array, skipping sync");
                return Ok(());
            };
            let lower = mod_name.to_lowercase();
            let mut found = false;
            for entry in list.iter_mut() {
                let matches = entry.get("mod_name").and_then(Value::as_str).is_some_and(|n| n.to_lowercase() == lower);
                if matches {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("mod_enabled".into(), Value::Bool(enabled));
                        found = true;
                    }
                }
            }
            if !found && enabled {
                list.push(serde_json::json!({ "mod_name": mod_name, "mod_enabled": true }));
            }
            write_registry(&json, &fsx::json_string(&mods, 4))
        })();
        if let Err(e) = r {
            log.warn(&format!("Failed to sync mods.json: {}", e.message));
        }
    }
}

/// Remove a mod's line from mods.txt and its entries from mods.json.
pub fn remove_from_ue4ss_mod_registry(mods_path: &str, mod_name: &str, log: &Logger) {
    let txt = np::join2(mods_path, "mods.txt");
    if Path::new(&txt).exists() {
        let r = (|| -> Result<()> {
            let content = fsx::read_text(&txt)?;
            // Trailing CR + LF too, so a CRLF file keeps no orphan \r.
            let re = Regex::new(&format!(r"(?m)^{}\s*:\s*[0-9]+[ \t]*\r?\n?", regex::escape(mod_name))).unwrap();
            let content = re.replacen(&content, 1, "").into_owned();
            write_registry(&txt, &content)
        })();
        if let Err(e) = r {
            log.warn(&format!("Failed to remove from mods.txt: {}", e.message));
        }
    }

    let json = np::join2(mods_path, "mods.json");
    if Path::new(&json).exists() {
        let r = (|| -> Result<()> {
            let mods = fsx::read_json(&json)?;
            let Some(list) = mods.as_array() else {
                log.warn("mods.json is not an array, skipping remove");
                return Ok(());
            };
            if list.iter().any(Value::is_null) {
                return Err(Error::msg("Cannot read properties of null (reading 'mod_name')"));
            }
            let filtered: Vec<Value> = list
                .iter()
                .filter(|m| m.get("mod_name").and_then(Value::as_str) != Some(mod_name))
                .cloned()
                .collect();
            write_registry(&json, &fsx::json_string(&filtered, 4))
        })();
        if let Err(e) = r {
            log.warn(&format!("Failed to remove from mods.json: {}", e.message));
        }
    }
}

static TXT_ENABLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^:;]+?)\s*:\s*1(?-u:\b)").unwrap());

/// Names the registry marks enabled (mods.json, then mods.txt). A mod can be
/// enabled there without an enabled.txt marker (enabled outside HZMM, or
/// shipped that way), so the scan reads both.
pub fn read_ue4ss_enabled_names(mods_path: &str) -> HashSet<String> {
    let mut enabled = HashSet::new();
    let json = np::join2(mods_path, "mods.json");
    if Path::new(&json).exists() {
        if let Ok(Value::Array(mods)) = fsx::read_json(&json) {
            for m in mods {
                if let (Some(name), Some(true)) =
                    (m.get("mod_name").and_then(Value::as_str), m.get("mod_enabled").and_then(Value::as_bool))
                {
                    enabled.insert(name.to_string());
                }
            }
        }
    }
    let txt = np::join2(mods_path, "mods.txt");
    if Path::new(&txt).exists() {
        if let Ok(content) = fsx::read_text(&txt) {
            for line in content.split('\n') {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if let Some(c) = TXT_ENABLED.captures(line) {
                    enabled.insert(js::trim(&c[1]).to_string());
                }
            }
        }
    }
    enabled
}

/// Whether UE4SS loads a mod: its enabled.txt marker, or the registry.
pub fn is_ue4ss_mod_enabled(mods_path: &str, mod_name: &str, registry: Option<&HashSet<String>>) -> bool {
    if Path::new(&crate::pjoin!(mods_path, mod_name, "enabled.txt")).exists() {
        return true;
    }
    match registry {
        Some(r) => r.contains(mod_name),
        None => read_ue4ss_enabled_names(mods_path).contains(mod_name),
    }
}

/// Switch a UE4SS mod on or off for good: the marker AND the registry.
/// Fails when the registry could not be changed and still says otherwise.
pub fn set_ue4ss_mod_enabled(mods_path: &str, mod_name: &str, enabled: bool, log: &Logger) -> Result<()> {
    let marker = crate::pjoin!(mods_path, mod_name, "enabled.txt");
    if enabled {
        if !Path::new(&marker).exists() {
            fsx::write_bytes(&marker, b"")?;
        }
    } else if Path::new(&marker).exists() {
        // As Node's unlink: a read-only marker goes too.
        fsx::unlink(&marker)?;
    }
    sync_ue4ss_mod_registry(mods_path, mod_name, enabled, log);
    if is_ue4ss_mod_enabled(mods_path, mod_name, None) != enabled {
        return Err(Error::msg(format!(
            "Could not switch {mod_name} {}: mods.txt / mods.json in the UE4SS Mods folder could not be changed (read-only, or open in another program?)",
            if enabled { "on" } else { "off" }
        )));
    }
    Ok(())
}

static TXT_ENTRY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?R)^\s*([^:;\r\n]+?)\s*:\s*([0-9]+)(?-u:\b)(.*)$").unwrap());
static KEYBINDS_COMMENT_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*;.*keybinds").unwrap());
static KEYBINDS_ENTRY_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*keybinds\s*:").unwrap());

fn split_lines(s: &str) -> Vec<String> {
    s.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect::<Vec<_>>()
}

/// Merge the player's mods.txt into a UE4SS release's stock one: the stock
/// lines and order stay (UE4SS wants Keybinds last), a name both list takes
/// the player's value, the player's other entries go in before Keybinds.
pub fn merge_mods_txt(player: &str, stock: &str) -> String {
    let eol = if stock.contains("\r\n") { "\r\n" } else { "\n" };
    struct Entry {
        line: String,
        value: String,
        rest: String,
    }
    let mut player_entries: IndexMap<String, Entry> = IndexMap::new();
    for line in split_lines(player) {
        let Some(m) = TXT_ENTRY.captures(&line) else {
            continue;
        };
        let key = m[1].to_lowercase();
        let replace = match player_entries.get(&key) {
            None => true,
            Some(prev) => prev.value != "1" && &m[2] == "1",
        };
        if replace {
            let e = Entry { line: line.clone(), value: m[2].to_string(), rest: m[3].to_string() };
            player_entries.insert(key, e);
        }
    }
    let mut in_stock = HashSet::new();
    let mut lines: Vec<String> = split_lines(stock)
        .into_iter()
        .map(|line| {
            let Some(m) = TXT_ENTRY.captures(&line) else {
                return line;
            };
            let key = m[1].to_lowercase();
            in_stock.insert(key.clone());
            match player_entries.get(&key) {
                Some(mine) => {
                    let rest = if mine.rest.is_empty() { &m[3] } else { mine.rest.as_str() };
                    format!("{} : {}{}", &m[1], mine.value, rest)
                }
                None => line.clone(),
            }
        })
        .collect();
    let extra: Vec<String> =
        player_entries.iter().filter(|(k, _)| !in_stock.contains(*k)).map(|(_, e)| e.line.clone()).collect();
    if extra.is_empty() {
        return lines.join(eol);
    }
    let at = lines
        .iter()
        .position(|l| KEYBINDS_COMMENT_LINE.is_match(l))
        .or_else(|| lines.iter().position(|l| KEYBINDS_ENTRY_LINE.is_match(l)))
        .unwrap_or_else(|| {
            let mut at = lines.len();
            while at > 0 && js::trim(&lines[at - 1]).is_empty() {
                at -= 1;
            }
            at
        });
    lines.splice(at..at, extra);
    lines.join(eol)
}

fn entry_name(e: &Value) -> Option<&str> {
    e.as_object()?.get("mod_name")?.as_str()
}

/// The same for mods.json; unreadable input leaves the other side as is.
pub fn merge_mods_json(player: &str, stock: &str) -> String {
    let Ok(theirs) = serde_json::from_str::<Value>(stock) else {
        return player.to_string();
    };
    let Ok(mine) = serde_json::from_str::<Value>(player) else {
        return stock.to_string();
    };
    let Value::Array(theirs) = theirs else {
        return player.to_string();
    };
    let Value::Array(mine) = mine else {
        return stock.to_string();
    };
    let mut mine_by_name: IndexMap<String, Value> = IndexMap::new();
    for e in &mine {
        if let Some(n) = entry_name(e) {
            mine_by_name.entry(n.to_lowercase()).or_insert_with(|| e.clone());
        }
    }
    let mut in_stock = HashSet::new();
    let mut out: Vec<Value> = theirs
        .into_iter()
        .map(|e| {
            let Some(name) = entry_name(&e).map(str::to_lowercase) else {
                return e;
            };
            in_stock.insert(name.clone());
            match mine_by_name.get(&name).and_then(|m| m.get("mod_enabled")).and_then(Value::as_bool) {
                Some(on) => {
                    let mut e = e;
                    if let Some(o) = e.as_object_mut() {
                        o.insert("mod_enabled".into(), Value::Bool(on));
                    }
                    e
                }
                None => e,
            }
        })
        .collect();
    let extra: Vec<Value> =
        mine_by_name.iter().filter(|(k, _)| !in_stock.contains(*k)).map(|(_, e)| e.clone()).collect();
    if !extra.is_empty() {
        let at = out
            .iter()
            .position(|e| entry_name(e).is_some_and(|n| n.to_lowercase() == "keybinds"))
            .unwrap_or(out.len());
        out.splice(at..at, extra);
    }
    fsx::json_string(&out, 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, String, Logger) {
        let d = tempfile::tempdir().unwrap();
        let mods = d.path().join("Mods");
        fs::create_dir_all(mods.join("Cool")).unwrap();
        let log = Logger::new(&d.path().join("cfg"));
        (d, mods.to_string_lossy().into_owned(), log)
    }

    #[test]
    fn sync_updates_every_form_of_the_line() {
        let (_d, mods, log) = setup();
        let txt = np::join2(&mods, "mods.txt");
        fs::write(&txt, "CheatManagerEnablerMod : 1\r\n  cool : 1\r\n; Built-in keybinds, do not move up!\r\nKeybinds : 1\r\n").unwrap();
        sync_ue4ss_mod_registry(&mods, "Cool", false, &log);
        assert_eq!(
            fs::read_to_string(&txt).unwrap(),
            "CheatManagerEnablerMod : 1\r\nCool : 0\r\n; Built-in keybinds, do not move up!\r\nKeybinds : 1\r\n"
        );
        sync_ue4ss_mod_registry(&mods, "New$1", true, &log);
        assert!(fs::read_to_string(&txt).unwrap().contains("Cool : 0\r\nNew$1 : 1\n; Built-in keybinds"));
        fs::write(&txt, "A : 1\n\n").unwrap();
        sync_ue4ss_mod_registry(&mods, "B", true, &log);
        assert_eq!(fs::read_to_string(&txt).unwrap(), "A : 1\nB : 1\n");
    }

    #[test]
    fn json_registry_round_trip() {
        let (_d, mods, log) = setup();
        let json = np::join2(&mods, "mods.json");
        fs::write(&json, r#"[{"mod_name":"cool","mod_enabled":true,"x":1},{"mod_name":"Keybinds","mod_enabled":true}]"#).unwrap();
        sync_ue4ss_mod_registry(&mods, "Cool", false, &log);
        let v: Value = serde_json::from_str(&fs::read_to_string(&json).unwrap()).unwrap();
        assert_eq!(v[0], serde_json::json!({ "mod_name": "cool", "mod_enabled": false, "x": 1 }));
        assert!(fs::read_to_string(&json).unwrap().starts_with("[\n    {\n        \"mod_name\""));
        sync_ue4ss_mod_registry(&mods, "Other", true, &log);
        remove_from_ue4ss_mod_registry(&mods, "Other", &log);
        let v: Value = serde_json::from_str(&fs::read_to_string(&json).unwrap()).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
    }

    #[test]
    fn enabled_names_and_switching() {
        let (_d, mods, log) = setup();
        fs::write(np::join2(&mods, "mods.txt"), "; comment : 1\nCool : 1 ; on\nOff : 0\nTen : 10\n").unwrap();
        let names = read_ue4ss_enabled_names(&mods);
        assert!(names.contains("Cool") && !names.contains("Off") && !names.contains("Ten"));
        assert!(is_ue4ss_mod_enabled(&mods, "Cool", None));
        set_ue4ss_mod_enabled(&mods, "Cool", false, &log).unwrap();
        assert!(!is_ue4ss_mod_enabled(&mods, "Cool", None));
        set_ue4ss_mod_enabled(&mods, "Cool", true, &log).unwrap();
        assert!(Path::new(&crate::pjoin!(mods, "Cool", "enabled.txt")).exists());
    }

    #[test]
    fn the_marker_is_written_and_removed_like_node_does() {
        use crate::fsx::fault::{self, Op};
        let (_d, mods, log) = setup();
        let marker = crate::pjoin!(mods, "Cool", "enabled.txt");
        // A read-only marker (an archive can carry one) is removed too.
        fs::write(&marker, "").unwrap();
        let mut perms = fs::metadata(&marker).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&marker, perms).unwrap();
        set_ue4ss_mod_enabled(&mods, "Cool", false, &log).unwrap();
        assert!(!Path::new(&marker).exists());

        // A failure names the call and the file, as Node's errors did.
        {
            let _g = fault::set(|op, p, _| {
                if op == Op::Write && p.ends_with("enabled.txt") {
                    fault::os(5)
                } else {
                    None
                }
            });
            let err = set_ue4ss_mod_enabled(&mods, "Cool", true, &log).unwrap_err();
            assert_eq!(err.message, format!("EPERM: operation not permitted, open '{marker}'"));
        }
        set_ue4ss_mod_enabled(&mods, "Cool", true, &log).unwrap();
        {
            let _g = fault::set(|op, p, _| {
                if op == Op::Unlink && p.ends_with("enabled.txt") {
                    fault::os(32)
                } else {
                    None
                }
            });
            let err = set_ue4ss_mod_enabled(&mods, "Cool", false, &log).unwrap_err();
            assert_eq!(err.message, format!("EBUSY: resource busy or locked, unlink '{marker}'"));
        }
        assert!(Path::new(&marker).exists());
    }

    #[test]
    fn merges_stock_registry() {
        let stock = "CheatManagerEnablerMod : 1\r\nBPModLoaderMod : 1\r\n\r\n; Built-in keybinds, do not move up!\r\nKeybinds : 1\r\n";
        let player = "BPModLoaderMod : 0 ; mine\nCool : 1\ncool : 0\nKeybinds : 1\n";
        assert_eq!(
            merge_mods_txt(player, stock),
            "CheatManagerEnablerMod : 1\r\nBPModLoaderMod : 0 ; mine\r\n\r\nCool : 1\r\n; Built-in keybinds, do not move up!\r\nKeybinds : 1\r\n"
        );
        assert_eq!(merge_mods_txt("", "A : 1\n"), "A : 1\n");
        assert_eq!(merge_mods_txt("X : 1", "A : 1\n\n"), "A : 1\nX : 1\n\n");

        let stock = r#"[{"mod_name":"A","mod_enabled":true},{"mod_name":"Keybinds","mod_enabled":true}]"#;
        let player = r#"[{"mod_name":"a","mod_enabled":false},{"mod_name":"Mine","mod_enabled":true}]"#;
        let v: Value = serde_json::from_str(&merge_mods_json(player, stock)).unwrap();
        assert_eq!(
            v,
            serde_json::json!([
                { "mod_name": "A", "mod_enabled": false },
                { "mod_name": "Mine", "mod_enabled": true },
                { "mod_name": "Keybinds", "mod_enabled": true }
            ])
        );
        assert_eq!(merge_mods_json("not json", stock), stock);
        assert_eq!(merge_mods_json(player, "{}"), player);
    }
}
