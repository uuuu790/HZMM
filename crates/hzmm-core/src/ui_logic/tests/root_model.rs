//! tests/renderer/config-root-model.test.js
//!
//! Root-table model: a Lua config is read through ONE root table — `return
//! {`, `return Name` + its `local Name = {` / `Name = {`, or the only
//! chunk-level table — or as plain globals. Only that table's first-level
//! fields bind; other tables and globals pass through untouched. Saving
//! (edits, emptied lists, optional keys switched off / on, the footer reset)
//! must never change which model a file is read with. (The TS suite also ran
//! the outputs through a `lua` binary when one was on PATH; here they are
//! checked to parse.)

use super::*;
use serde_json::json;

fn main_idx(entries: &[Entry], key: &str) -> Option<usize> {
    idx_of(entries, key, "Main")
}

#[test]
fn a_return_table_beside_a_global() {
    let text = "CONFIG_VERSION = 2\n\nreturn {\n  Enabled = true,\n  Speed = 5,\n}\n";
    let entries = lua(text);
    assert_eq!(model(&entries), "return:return");
    assert_eq!(keys(&entries), ["Enabled", "Speed"]);
    assert_eq!(main_idx(&entries, "CONFIG_VERSION"), None);
    assert_eq!(serialize_config(&entries), text);
}

#[test]
fn b_return_name_binds_only_that_table() {
    let text = [
        "ModVersion = \"1.0\"",
        "local Defaults = {",
        "    Speed = 1,",
        "    MaxHealth = 50,",
        "}",
        "local Config = {",
        "    MaxHealth = 100,",
        "}",
        "Debug = false",
        "local Helpers = {",
        "    X = 2,",
        "}",
        "return Config",
        "",
    ]
    .join("\n");
    let entries = lua(&text);
    assert_eq!(model(&entries), "named:Config");
    let pairs: Vec<(&str, &str)> = kvs(&entries).iter().map(|k| (k.key.as_str(), k.value.as_str())).collect();
    assert_eq!(pairs, [("MaxHealth", "100")]);
    for key in ["ModVersion", "Speed", "Debug", "X"] {
        assert_eq!(main_idx(&entries, key), None, "{key}");
    }
    assert_eq!(serialize_config(&entries), text);
}

#[test]
fn b_the_returned_table_wins_whatever_its_form() {
    assert_eq!(model(&lua("Config = {\n  A = 1,\n}\nreturn Config")), "named:Config");
    let attrib = lua("local C <const> = {\n  A = 1,\n}\nreturn C\n");
    assert_eq!(model(&attrib), "named:C");
    assert_eq!(keys(&attrib), ["A"]);
}

#[test]
fn c_a_lone_table_with_fields_is_the_root() {
    let entries = lua("-- settings\nConfig = {\n  A = 1,\n  B = \"x\",\n}\n");
    assert_eq!(model(&entries), "sole:Config");
    assert_eq!(keys(&entries), ["A", "B"]);
}

fn key_ro(entries: &[Entry]) -> Vec<(&str, bool)> {
    kvs(entries).iter().map(|k| (k.key.as_str(), k.readonly)).collect()
}

#[test]
fn d_otherwise_plain_globals() {
    let with_global = lua("Enabled = true\nWeapons = {\n    Pistol = 5,\n}\n");
    assert_eq!(model(&with_global), "globals:null");
    assert_eq!(key_ro(&with_global), [("Enabled", false), ("Weapons", true)]);
    let list = lua("Items = {\n  \"a\",\n  \"b\",\n}\n");
    assert_eq!(model(&list), "globals:null");
    assert_eq!(key_ro(&list), [("Items", true)]);
    let plain = lua("Debug = false\nBlacklist = {}\nreturn nil\n");
    assert_eq!(model(&plain), "globals:null");
    // One-line tables are ordinary editable values.
    let rows: Vec<(&str, &str, bool)> = kvs(&plain).iter().map(|k| (k.key.as_str(), k.value.as_str(), k.readonly)).collect();
    assert_eq!(rows, [("Debug", "false", false), ("Blacklist", "{}", false)]);
}

#[test]
fn a_one_line_non_empty_root_refuses_every_insert() {
    for text in ["local Config = { MaxHealth = 100 }\nreturn Config\n", "return { MaxHealth = 100 }\n"] {
        let entries = lua(text);
        assert!(kvs(&entries).is_empty(), "{text}");
        assert!(entries.iter().any(|e| e.root_one_line), "{text}");
        assert_eq!(append_keyval(&entries, "Bonus", "3", &AppendOptions::default()), None, "{text}");
    }
}

#[test]
fn a_one_line_empty_root_is_expanded() {
    let entries = lua("local Config = {} -- all optional\nreturn Config\n");
    let out = append_keyval(&entries, "Mul", "1.5", &AppendOptions::default()).expect("inserted");
    let text = serialize_config(&out);
    assert_eq!(text, "local Config = {\n    Mul = 1.5,\n} -- all optional\nreturn Config\n");
    assert_eq!(model(&lua(&text)), "named:Config");
    assert_lua_parses(&text);
}

fn optional_schema() -> Value {
    json!({ "sections": { "Main": { "keys": {
        "MaxHealth": { "type": "int" },
        "Speed": { "type": "int" },
        "Extra": { "type": "int", "optional": true, "default": 7 },
    } } } })
}

#[test]
fn optional_keys_land_in_the_root_table() {
    for (name, text) in [
        ("global before the table", "ModVersion = \"1.0\"\nlocal Config = {\n    Speed = 1,\n}\nreturn Config\n"),
        ("global after the table", "local Config = {\n    MaxHealth = 100,\n}\nDebug = false\nreturn Config\n"),
        ("helper table after the root", "local Config = {\n    Speed = 1,\n}\nlocal Helpers = {\n    X = 2,\n}\nreturn Config\n"),
        ("return table + global", "CONFIG_VERSION = 2\n\nreturn {\n  Speed = 5,\n}\n"),
    ] {
        let mut ed = Editor::new(text, optional_schema());
        let m = model(&ed.entries);
        assert!(ed.toggle("Extra"), "{name}");
        let out = ed.save();
        assert_lua_parses(&out);
        assert_eq!(model(&ed.entries), m, "{name}");
        assert_eq!(ed.value("Extra"), Some("7"), "{name}");
        // The neighbouring tables / globals are untouched.
        let out_lines: Vec<&str> = out.split('\n').collect();
        for line in text.split('\n') {
            assert!(out_lines.contains(&line), "{name}: lost {line:?}");
        }
    }
}

#[test]
fn same_key_in_a_helper_table_and_the_root() {
    let text = "local Defaults = {\n    Speed = 1,\n}\nlocal Config = {\n    Speed = 2,\n}\nreturn Config\n";
    let mut ed = Editor::new(text, json!({ "sections": { "Main": { "keys": {
        "Speed": { "type": "int", "optional": true, "default": 9 },
    } } } }));
    assert_eq!(ed.value("Speed"), Some("2"));
    assert!(ed.toggle("Speed"));
    assert_eq!(ed.save(), "local Defaults = {\n    Speed = 1,\n}\nlocal Config = {\n}\nreturn Config\n");
    assert!(ed.toggle("Speed"));
    assert_eq!(ed.save(), "local Defaults = {\n    Speed = 1,\n}\nlocal Config = {\n    Speed = 9,\n}\nreturn Config\n");
    // Pressing it again can't add a shadow line: the key is present now.
    assert!(ed.idx("Speed").is_some());
}

fn base() -> Vec<Entry> {
    lua("local Config = {\n  A = 1,\n}\nreturn Config\n")
}

#[test]
fn refuses_keys_it_cannot_write_plainly() {
    let entries = base();
    for key in ["end", "a b", "1x", "x-y", "", "return"] {
        assert_eq!(append_keyval(&entries, key, "1", &AppendOptions::default()), None, "{key:?}");
    }
    let ini_entries = ini("[S]\nA = 1\n");
    let o = AppendOptions { format: Some(Syntax::Ini), section_hint: Some("S".into()), ..Default::default() };
    for key in ["a b", "a=b", "a;b", "[x]", "--x"] {
        assert_eq!(append_keyval(&ini_entries, key, "1", &o), None, "{key:?}");
    }
}

#[test]
fn refuses_a_key_the_table_already_has() {
    assert_eq!(append_keyval(&base(), "A", "2", &AppendOptions::default()), None);
    let hidden = lua("Ratio = 3; Hotkey = 3\n");
    let first = kvs(&hidden)[0];
    assert_eq!((first.key.as_str(), first.readonly, first.assigns.clone()), ("Ratio", true, vec!["Hotkey".to_string()]));
    assert_eq!(append_keyval(&hidden, "Hotkey", "1", &AppendOptions::default()), None);
}

#[test]
fn refuses_a_root_without_a_closing_line() {
    let entries = lua("local Config = {\n  A = 1,\nreturn Config\n");
    assert_eq!(append_keyval(&entries, "B", "2", &AppendOptions::default()), None);
}

#[test]
fn self_check_refuses_values_that_read_back_differently() {
    let entries = base();
    // `B = 1 --,` would comment its own comma out; `B = a = 1,` is two statements.
    assert_eq!(append_keyval(&entries, "B", "1 --", &opts(false)), None);
    assert_eq!(append_keyval(&entries, "B", "a = 1", &opts(false)), None);
    // …while a quoted value with the same text is fine.
    let ok = append_keyval(&entries, "B", "1 --", &opts(true)).expect("inserted");
    assert_eq!(serialize_config(&ok), "local Config = {\n  A = 1,\n  B = \"1 --\",\n}\nreturn Config\n");
}

#[test]
fn self_check_refuses_stale_markers() {
    // The closing marker moved to `return Config`: the insert would land after `}`.
    let stale: Vec<Entry> = base()
        .into_iter()
        .filter(|e| !e.is_keyval())
        .map(|mut e| {
            if e.root_close {
                e.root_close = false;
            } else if e.return_stmt {
                e.root_close = true;
            }
            e
        })
        .collect();
    assert_eq!(append_keyval(&stale, "B", "2", &AppendOptions::default()), None);
}

#[test]
fn checks_the_schema_section_id_too() {
    let entries = lua("return {\n  -- ====[ AUDIO ]====\n  Volume = 5,\n  -- ====[ VIDEO ]====\n  Fov = 90,\n}\n");
    let o = AppendOptions { section_hint: Some("AUDIO".into()), section_id: Some("Audio".into()), ..Default::default() };
    let out = append_keyval(&entries, "Mute", "false", &o).expect("inserted");
    assert!(serialize_config(&out).contains("  Volume = 5,\n  Mute = false,\n  -- ====[ VIDEO ]===="));
}

fn cycle_schema() -> Value {
    json!({ "sections": { "Main": { "keys": {
        "Speed": { "type": "int", "default": 1 },
        "Blacklist": { "type": "list" },
        "Opt": { "type": "bool", "optional": true },
        "Extra": { "type": "int", "optional": true, "default": 7 },
    } } } })
}

#[test]
fn saving_never_changes_how_a_file_is_read() {
    let shapes = [
        ("return table", "return {\n    Speed = 5,\n    Blacklist = {\"zombie\"},\n    Opt = true,\n}\n"),
        (
            "local + return",
            "-- header\nlocal Config = {\n    Speed = 5,\n    Blacklist = {\"zombie\"},\n    Opt = true,\n}\nreturn Config\n",
        ),
        ("global + return", "Config = {\n    Speed = 5,\n    Blacklist = {\"zombie\"},\n    Opt = true,\n}\nreturn Config\n"),
        ("lone global table", "Config = {\n    Speed = 5,\n    Blacklist = {\"zombie\"},\n    Opt = true,\n}\n"),
        ("plain globals", "Speed = 5\nBlacklist = {\"zombie\"}\nOpt = true\n"),
        ("globals + return nil", "-- globals\nSpeed = 5\nBlacklist = {\"zombie\"}\nOpt = true\nreturn nil\n"),
        ("CRLF return table", "return {\r\n    Speed = 5,\r\n    Blacklist = {\"zombie\"},\r\n    Opt = true,\r\n}"),
    ];
    for (name, text) in shapes {
        let mut ed = Editor::new(text, cycle_schema());
        let m0 = model(&ed.entries);
        let steps: [(&str, fn(&mut Editor)); 6] = [
            ("edit a scalar", |ed| ed.set("Speed", "6")),
            ("empty a list", |ed| ed.set("Blacklist", "{}")),
            ("switch an optional key off", |ed| assert!(ed.toggle("Opt"))),
            ("switch another optional key on", |ed| assert!(ed.toggle("Extra"))),
            ("switch the first one back on", |ed| assert!(ed.toggle("Opt"))),
            ("footer reset", |ed| ed.reset()),
        ];
        for (label, step) in steps {
            step(&mut ed);
            let out = ed.save();
            assert_eq!(model(&ed.entries), m0, "{name} / {label}: {out:?}");
            assert_lua_parses(&out);
            // Every schema key still binds (Opt / Extra only while present).
            assert!(ed.idx("Speed").is_some(), "{name} / {label}");
            assert!(ed.idx("Blacklist").is_some(), "{name} / {label}");
        }
        // After the reset: Speed at its default, Opt (no default) removed, Extra at its default.
        assert_eq!(ed.value("Speed"), Some("1"), "{name}");
        assert_eq!(ed.idx("Opt"), None, "{name}");
        assert_eq!(ed.value("Extra"), Some("7"), "{name}");
        assert_eq!(ed.value("Blacklist"), Some("{}"), "{name}");
    }
}

#[test]
fn break_f1a_emptying_the_only_list_keeps_a_globals_file() {
    let mut ed = Editor::new(
        "Blacklist = {\"zombie\"}\n",
        json!({ "sections": { "General": { "keys": {
            "Blacklist": { "type": "list" },
            "DebugMode": { "type": "bool", "optional": true, "default": false },
        } } } }),
    );
    ed.set_in("Blacklist", "{}", "General");
    assert_eq!(ed.save(), "Blacklist = {}\n");
    assert_eq!(model(&ed.entries), "globals:null");
    assert!(ed.idx_in("Blacklist", "General").is_some());
    assert!(ed.toggle_in("DebugMode", "General"));
    assert_eq!(ed.save(), "Blacklist = {}\nDebugMode = false\n");
}

#[test]
fn break_f1b_a_removal_that_would_make_a_table_file_is_refused() {
    let text = "Enabled = true\nWeapons = {\n    Pistol = 5,\n}\n";
    let entries = lua(text);
    // Without Enabled the file would read as the table `Weapons`.
    assert_eq!(remove_keyval_at(&entries, main_idx(&entries, "Enabled").unwrap()), None);
    let s = schema(json!({ "sections": { "Main": { "keys": { "Enabled": { "type": "bool", "optional": true } } } } }));
    let reset = reset_entries_to_defaults(&entries, Some(&build_entry_key_def_map(&entries, Some(&s))));
    assert_eq!(serialize_config(&reset), text);
}

#[test]
fn footer_reset_keeps_the_last_optional_key_when_all_at_once_is_refused() {
    let entries = lua("A = 1\nT = {\n    X = 1,\n}\nB = 2\n");
    let s = schema(json!({ "sections": { "Main": { "keys": {
        "A": { "type": "int", "optional": true },
        "B": { "type": "int", "optional": true },
    } } } }));
    let out = serialize_config(&reset_entries_to_defaults(&entries, Some(&build_entry_key_def_map(&entries, Some(&s)))));
    assert_eq!(out, "T = {\n    X = 1,\n}\nB = 2\n");
    assert_eq!(model(&lua(&out)), "globals:null");
}

#[test]
fn a_lone_table_keeps_its_last_field_a_named_one_may_lose_it() {
    let entries = lua("Config = {\n    Opt = 1,\n}\n");
    assert_eq!(model(&entries), "sole:Config");
    assert_eq!(remove_keyval_at(&entries, main_idx(&entries, "Opt").unwrap()), None);
    // `return Config` still names an emptied table.
    let named = lua("local Config = {\n    Opt = 1,\n}\nreturn Config\n");
    let out = remove_keyval_at(&named, main_idx(&named, "Opt").unwrap()).expect("removed");
    assert_eq!(serialize_config(&out), "local Config = {\n}\nreturn Config\n");
    assert_eq!(model(&lua(&serialize_config(&out))), "named:Config");
}

#[test]
fn ini_files_keep_their_section_scoping() {
    let mut ed = Editor::with_file(
        "[Main]\nSpeed = 5\nOpt = true\n\n[Other]\nOpt = false\n",
        json!({ "sections": { "Main": { "keys": {
            "Speed": { "type": "int", "default": 1 },
            "Opt": { "type": "bool", "optional": true },
        } } } }),
        "settings.ini",
    );
    assert!(ed.toggle("Opt"));
    assert_eq!(ed.save(), "[Main]\nSpeed = 5\n\n[Other]\nOpt = false\n");
    assert!(ed.toggle("Opt"));
    assert_eq!(ed.save(), "[Main]\nSpeed = 5\nOpt = false\n\n[Other]\nOpt = false\n");
    assert_eq!(model(&ed.entries), "ini:null");
}
