//! tests/renderer/config-editor-safety.test.js
//!
//! Data-safety regressions for the config editor (spec 1.4, P1–P12): every
//! write path must leave a config the mod can still load, and must only
//! touch the line a schema row actually shows. Outputs are checked to parse.

use super::*;
use serde_json::json;

fn append(entries: &[Entry], key: &str, value: &str) -> Vec<Entry> {
    append_keyval(entries, key, value, &AppendOptions::default()).unwrap_or_else(|| panic!("append {key} refused"))
}

fn save_schema(entries: &[Entry], schema_json: Value) -> String {
    save_with(entries, Some(schema_json))
}

// --- syntax selection (P1) --------------------------------------------------

#[test]
fn p1_file_extensions_pick_the_syntax() {
    assert_eq!(syntax_for_file("config.lua"), Some(Syntax::Lua));
    assert_eq!(syntax_for_file("Scripts/Config.LUA"), Some(Syntax::Lua));
    assert_eq!(syntax_for_file("settings.ini"), Some(Syntax::Ini));
    assert_eq!(syntax_for_file("mod.cfg"), Some(Syntax::Ini));
    assert_eq!(syntax_for_file("options.txt"), None); // sniffed
}

#[test]
fn p1_ini_takes_values_literally() {
    let entries = ini("Path = \"C:\\Games\\\" ; install dir\n");
    let k = kv(&entries, "Path");
    assert_eq!(k.value, "C:\\Games\\");
    assert_eq!(k.trailing, " ; install dir");
}

// --- Lua string escaping (P5) -----------------------------------------------

const P5: &str = "local Config = {\n  Title = \"C:\\\\Logs\",   -- log dir\n  Owner = 'Bob',\n}\nreturn Config\n";

#[test]
fn p5_quoted_values_are_unescaped_on_read() {
    let entries = lua(P5);
    assert_eq!(kv(&entries, "Title").value, "C:\\Logs");
    assert_eq!(serialize_config(&entries), P5);
}

#[test]
fn p5_quotes_backslashes_and_newlines_are_escaped_on_write() {
    let typed = "Bob's \"Best\" \\ Server\nline2";
    let entries = edit(&edit(&lua(P5), "Title", typed), "Owner", "O'Brien");
    let out = serialize_config(&entries);
    assert!(out.contains("  Title = \"Bob's \\\"Best\\\" \\\\ Server\\nline2\",   -- log dir"), "{out}");
    assert!(out.contains("  Owner = 'O\\'Brien',"), "{out}");
    assert_lua_parses(&out);
    // Reads back as exactly what was typed.
    assert_eq!(kv(&lua(&out), "Title").value, typed);
}

#[test]
fn p5_ini_values_are_never_escaped() {
    let entries = edit(&ini("[A]\nPath = \"x\"\n"), "Path", "C:\\Games");
    assert_eq!(serialize_config(&entries), "[A]\nPath = \"C:\\Games\"\n");
}

#[test]
fn p5_an_escape_the_editor_cannot_reencode_is_readonly() {
    let entries = lua("Sep = \"\\x2C\",\n");
    assert!(kv(&entries, "Sep").readonly);
    assert_eq!(serialize_config(&edit(&entries, "Sep", "changed")), "Sep = \"\\x2C\",\n");
}

#[test]
fn p5_a_one_line_long_string_is_rewritten_quoted() {
    let entries = lua("local C = {\n  Motd = [[Welcome -- enjoy]],\n}\nreturn C");
    assert_eq!(kv(&entries, "Motd").value, "Welcome -- enjoy");
    let out = serialize_config(&edit(&entries, "Motd", "Welcome back -- enjoy"));
    assert!(out.contains("  Motd = \"Welcome back -- enjoy\","), "{out}");
    assert_lua_parses(&out);
}

// --- edited lines keep their formatting (P6) --------------------------------

#[test]
fn p6_spacing_comma_comment_and_crlf_survive_an_edit() {
    let entries = lua("    TrailSpacing   =  2000,        -- UU\r\nDamage=100\r\n");
    let out = serialize_config(&edit(&edit(&entries, "TrailSpacing", "2500"), "Damage", "150"));
    assert_eq!(out, "    TrailSpacing   =  2500,        -- UU\r\nDamage=150\r\n");
}

#[test]
fn p6_ini_inline_comments_are_split_off_and_kept() {
    let entries = ini("[General]\nVolume=5 ; master\nEnabled=true # on\n");
    assert_eq!(kv(&entries, "Enabled").value, "true");
    assert_eq!(kv(&entries, "Volume").inline_desc.as_deref(), Some("master"));
    assert_eq!(serialize_config(&edit(&entries, "Enabled", "false")), "[General]\nVolume=5 ; master\nEnabled=false # on\n");
}

// --- schema-typed quoting (P7) ----------------------------------------------

fn options(v: Value) -> Vec<Value> {
    v.as_array().cloned().unwrap()
}

#[test]
fn p7_select_quoting_follows_its_options() {
    let q = |o: Value| value_needs_quote(Some("select"), Some(&options(o)));
    assert!(q(json!([{ "value": "Easy" }, { "value": "Hard" }])));
    assert!(!q(json!([{ "value": 1 }, { "value": 2 }])));
    assert!(!q(json!([{ "value": true }, { "value": false }])));
    assert!(q(json!([{ "value": 1 }, { "value": "x" }])));
    assert!(value_needs_quote(Some("select"), None));
}

#[test]
fn p7_unknown_types_keep_the_existing_quoting() {
    assert!(key_def_needs_quote(Some(&key_def(json!({ "type": "slider" }))), true));
    assert!(!key_def_needs_quote(Some(&key_def(json!({ "type": "slider" }))), false));
    assert!(!key_def_needs_quote(Some(&key_def(json!({}))), false));
    assert!(key_def_needs_quote(Some(&key_def(json!({ "type": "keybind" }))), false));
    assert!(!key_def_needs_quote(Some(&key_def(json!({ "type": "int" }))), true));
}

#[test]
fn p7_an_edited_line_is_quoted_by_its_schema_type() {
    let entries = lua("local C = {\n  Hotkey = F6,\n  MaxHealth = \"100\",\n}\nreturn C\n");
    let edited = edit(&edit(&entries, "Hotkey", "Ctrl+F7"), "MaxHealth", "150");
    let out = save_schema(&edited, json!({ "sections": { "Main": { "keys": { "Hotkey": { "type": "keybind" }, "MaxHealth": { "type": "int" } } } } }));
    assert!(out.contains("  Hotkey = \"Ctrl+F7\","), "{out}");
    assert!(out.contains("  MaxHealth = 150,"), "{out}");
    assert_lua_parses(&out);
}

/// What the schema row + editor do on an optional toggle-on.
fn select_case(def_json: Value) -> String {
    let def = key_def(def_json);
    let seed = match def.get("default") {
        Some(d) => crate::js::value_to_string(d),
        None => typed_default_seed(def.ty(), def.options()),
    };
    let entries = lua("local Config = {\n  Enabled = true,\n}\nreturn Config\n");
    let out = serialize_config(&append_keyval(&entries, "Difficulty", &seed, &opts(key_def_needs_quote(Some(&def), false))).unwrap());
    assert_lua_parses(&out);
    out
}

#[test]
fn p7_optional_selects() {
    let with_default = select_case(json!({ "type": "select", "optional": true, "default": "Hard", "options": [{ "value": "Easy" }, { "value": "Hard" }] }));
    assert!(with_default.contains("  Difficulty = \"Hard\","), "{with_default}");
    // Without a default: its first option, never `Key = ,`.
    let first = select_case(json!({ "type": "select", "optional": true, "options": [{ "value": "Easy" }, { "value": "Hard" }] }));
    assert!(first.contains("  Difficulty = \"Easy\","), "{first}");
    let numeric = select_case(json!({ "type": "select", "optional": true, "options": [{ "value": 1 }, { "value": 2 }] }));
    assert!(numeric.contains("  Difficulty = 1,"), "{numeric}");
}

// --- numeric safety (P8) ------------------------------------------------------

const P8: &str = "local C = {\n  Ratio = 1.5,\n  Count = 10,\n}\nreturn C\n";

fn p8_keys() -> Value {
    json!({ "Ratio": { "type": "float", "min": 0, "max": 10 }, "Count": { "type": "int", "default": 3 } })
}

#[test]
fn p8_numbers_are_validated_strictly() {
    for ok in ["0", "-7", "1.5", "2.", ".5", "1e3", "-2.5E-3"] {
        assert!(is_valid_number(ok, "float"), "{ok:?}");
    }
    for bad in ["", " 1", "1,5", "ten", "10 -- m", "0x10", "1e"] {
        assert!(!is_valid_number(bad, "float"), "{bad:?}");
    }
    assert!(is_valid_number("12", "int"));
    assert!(!is_valid_number("12.5", "int"));
}

#[test]
fn p8_an_invalid_number_reverts_to_the_original() {
    for bad in ["", "ten", "1,5", "10 -- m"] {
        let edited = edit(&edit(&lua(P8), "Ratio", bad), "Count", bad);
        assert_eq!(save_with(&edited, Some(one(p8_keys()))), P8, "input {bad:?}");
    }
}

#[test]
fn p8_a_new_entry_with_an_invalid_number_takes_the_schema_default() {
    let entries = append_keyval(&lua(P8), "Extra", "", &AppendOptions::default()).unwrap();
    let mut keys_json = p8_keys();
    keys_json["Extra"] = json!({ "type": "int", "default": 4 });
    let s = schema(one(keys_json));
    let prepared = prepare_entries_for_save(&entries, Some(&build_entry_key_def_map(&entries, Some(&s))));
    assert_eq!(kv(&prepared, "Extra").value, "4");
    assert!(serialize_config(&prepared).contains("  Extra = 4,"));
}

#[test]
fn p8_clamps_an_edited_value_but_never_an_untouched_line() {
    let edited = edit(&lua("local C = {\n  Players = 20000,\n  Ratio = 1.5,\n}\nreturn C\n"), "Ratio", "42");
    let out = save_with(&edited, Some(one(json!({ "Players": { "type": "int", "max": 9999 }, "Ratio": { "type": "float", "min": 0, "max": 10 } }))));
    assert_eq!(out, "local C = {\n  Players = 20000,\n  Ratio = 10,\n}\nreturn C\n");
}

#[test]
fn p8_comment_mode_validates_originally_numeric_keys() {
    let edited = edit(&edit(&lua(P8), "Ratio", ""), "Count", "12");
    assert_eq!(save_with(&edited, None), P8.replace("Count = 10", "Count = 12"));
}

#[test]
fn p8_the_serializer_never_writes_an_unquoted_empty_value() {
    assert_eq!(serialize_config(&edit(&lua("Mode = fast,\n"), "Mode", "  ")), "Mode = fast,\n");
}

// --- root-level binding (P2 / P3) -------------------------------------------

#[test]
fn p2_never_binds_a_key_inside_a_sub_table() {
    let text = "local Config = {\n  Damage = 1.0,\n  Overrides = {\n    Damage = 250.0,\n  },\n}\nreturn Config";
    let entries = lua(text);
    assert_eq!(keys(&entries), ["Damage", "Overrides"]);
    assert_eq!(value_at(&entries, idx_of(&entries, "Damage", "General")), Some("1.0"));
    let k = kv(&entries, "Overrides");
    assert!(k.readonly && k.multiline);
}

#[test]
fn p2_per_weapon_sub_tables_are_never_bound() {
    let text = "return {\n  Weapons = {\n    Pistol = { Damage = 10 },\n    Rifle = {\n      Damage = 30,\n    },\n  },\n}";
    let entries = lua(text);
    let index = build_section_key_index(&entries);
    assert_eq!(resolve_entry_idx(&index, "Pistol", "Damage"), None);
    assert_eq!(resolve_entry_idx(&index, "Rifle", "Damage"), None);
    // Only the root table's own fields: Weapons, multi-line, so readonly.
    let rows: Vec<(&str, bool)> = kvs(&entries).iter().map(|k| (k.key.as_str(), k.readonly)).collect();
    assert_eq!(rows, [("Weapons", true)]);
    assert_eq!(resolve_entry_idx(&index, "Pistol", "Pistol"), None);
}

#[test]
fn p2_sibling_sub_tables_and_other_tables_are_never_bound() {
    let text = [
        "local Config = {",
        "  Weapons = {",
        "    Pistol = {",
        "      Damage = 10,",
        "      Damage = 12,",
        "    },",
        "    Rifle = {",
        "      Damage = 30,",
        "      Ammo = 5,",
        "    },",
        "  },",
        "}",
        "return Config",
    ]
    .join("\n");
    let entries = lua(&text);
    let index = build_section_key_index(&entries);
    for (section, key) in [("Pistol", "Damage"), ("Rifle", "Damage"), ("Rifle", "Ammo")] {
        assert_eq!(resolve_entry_idx(&index, section, key), None, "{section}.{key}");
    }
    // Only the RETURNED table's field is an entry.
    let two = lua("local A = {\n  X = 1,\n}\nlocal B = {\n  X = 2,\n}\nreturn A");
    let pairs: Vec<(&str, &str)> = kvs(&two).iter().map(|k| (k.key.as_str(), k.value.as_str())).collect();
    assert_eq!(pairs, [("X", "1")]);
    assert_eq!(value_at(&two, idx_of(&two, "X", "S")), Some("1"));
    // A repeat inside ONE table keeps Lua's last-wins binding.
    let one_table = lua("return {\n  A = 1,\n  A = 2,\n}");
    assert_eq!(value_at(&one_table, idx_of(&one_table, "A", "S")), Some("2"));
}

#[test]
fn p2_assignments_inside_functions_are_ignored_a_function_value_is_readonly() {
    let text = [
        "local Config = {",
        "  Base = 5,",
        "  Scale = function(x)",
        "    Damage = x * 2",
        "    if x > 1 then Base = 3 end",
        "    return Damage",
        "  end,",
        "  Inline = function(x) return x end,",
        "  Damage = 7,",
        "}",
        "function helper()",
        "  Base = 99",
        "end",
        "return Config",
    ]
    .join("\n");
    let entries = lua(&text);
    assert_eq!(keys(&entries), ["Base", "Scale", "Inline", "Damage"]);
    let scale = kv(&entries, "Scale");
    assert!(scale.readonly && scale.multiline);
    assert!(kv(&entries, "Inline").readonly);
    let index = build_section_key_index(&entries);
    assert_eq!(value_at(&entries, resolve_entry_idx(&index, "X", "Damage")), Some("7"));
    assert_eq!(value_at(&entries, resolve_entry_idx(&index, "X", "Base")), Some("5"));
    assert_eq!(serialize_config(&entries), text);
}

#[test]
fn p2_keys_inside_block_comments_are_ignored() {
    let entries = lua("local C = {\n  --[==[\n  MaxHealth = 999,\n  ]==]\n  MaxHealth = 100,\n}\nreturn C");
    assert_eq!(kvs(&entries).iter().map(|k| k.value.as_str()).collect::<Vec<_>>(), ["100"]);
}

#[test]
fn p2_braces_in_strings_and_comments_are_not_depth() {
    let entries = lua("local C = {\n  Open = \"{\",  -- a } brace\n  Next = 2,\n}\nreturn C");
    let pairs: Vec<(&str, &str)> = kvs(&entries).iter().map(|k| (k.key.as_str(), k.value.as_str())).collect();
    assert_eq!(pairs, [("Open", "{"), ("Next", "2")]);
}

#[test]
fn p2_a_trailing_block_comment_spanning_lines_is_one_readonly_entry() {
    let text = "local C = {\n  Speed = 1.0, --[[ multiplier,\n  still a comment ]]\n  Next = 2,\n}\nreturn C";
    let entries = lua(text);
    let k = kv(&entries, "Speed");
    assert_eq!((k.value.as_str(), k.had_comma, k.readonly, k.multiline), ("1.0", true, true, true));
    assert_eq!(entries[kv_index(&entries, "Speed")].raw, "  Speed = 1.0, --[[ multiplier,\n  still a comment ]]");
    assert_eq!(kv(&entries, "Next").value, "2");
    assert_eq!(serialize_config(&edit(&entries, "Speed", "2.0")), text);
}

#[test]
fn p2_return_table_global_table_and_plain_globals() {
    for text in ["return {\n  A = 1,\n}", "Config = {\n  A = 1,\n}\nreturn Config", "A = 1\nB = \"x\"\nreturn nil"] {
        let entries = lua(text);
        assert_eq!(kv(&entries, "A").value, "1", "{text}");
        assert!(!keys(&entries).contains(&"Config"), "{text}");
    }
}

// --- readonly entries (P4) ----------------------------------------------------

const P4: &str = "local Config = {\n  AllowedWeapons = {\n    \"Pistol\",\n    \"Rifle\",\n  },\n  Width = 800, Height = 600,\n  Speed = 1,\n}\nreturn Config";

fn p4_schema() -> Value {
    json!({ "sections": { "Main": { "keys": {
        "AllowedWeapons": { "type": "multi-select", "default": ["Shotgun"], "options": [{ "value": "Pistol" }, { "value": "Shotgun" }] },
        "Width": { "type": "int", "default": 1024 },
        "Speed": { "type": "int", "default": 1 },
    } } } })
}

#[test]
fn p4_a_multi_line_array_is_one_readonly_entry() {
    let entries = lua(P4);
    let arr = kv(&entries, "AllowedWeapons");
    assert!(arr.multiline && arr.readonly);
    assert_eq!(entries[kv_index(&entries, "AllowedWeapons")].raw, "  AllowedWeapons = {\n    \"Pistol\",\n    \"Rifle\",\n  },");
    assert_eq!(arr.value, "{\n    \"Pistol\",\n    \"Rifle\",\n  }");
}

#[test]
fn p4_two_assignments_on_a_line_are_readonly_and_hide_the_second_key() {
    let entries = lua(P4);
    assert!(kv(&entries, "Width").readonly);
    assert_eq!(idx_of(&entries, "Height", "Main"), None);
    // Any second item on the line (here a positional one) would be dropped by a rewrite.
    let positional = lua("return {\n  A = 1, 2,\n  B = \"x, y\", C = 3;\n  D = f(1, 2),\n}");
    let rows: Vec<(&str, bool)> = kvs(&positional).iter().map(|k| (k.key.as_str(), k.readonly)).collect();
    assert_eq!(rows, [("A", true), ("B", true), ("D", false)]);
}

#[test]
fn p4_edits_save_and_reset_leave_readonly_entries_byte_identical() {
    let entries = edit(&edit(&lua(P4), "AllowedWeapons", "{\"Shotgun\"}"), "Width", "1024");
    assert_eq!(save_schema(&entries, p4_schema()), P4);
    let fresh = lua(P4);
    let map = build_entry_key_def_map(&fresh, Some(&schema(p4_schema())));
    assert_eq!(serialize_config(&reset_entries_to_defaults(&fresh, Some(&map))), P4);
    // Readonly rows don't count against "all at defaults" (Speed is at default).
    assert!(entries_at_defaults(&fresh, Some(&map)));
}

// --- append_keyval — optional toggle-on (P9) --------------------------------

#[test]
fn p9_a_comma_less_last_field_gets_its_comma_before_its_comment() {
    let text = "local Config = {\n  Enabled = true,\n  Speed = 1.5 -- last key, no comma\n}\nreturn Config\n";
    let out = serialize_config(&append(&lua(text), "Bonus", "5"));
    assert_eq!(out, "local Config = {\n  Enabled = true,\n  Speed = 1.5, -- last key, no comma\n  Bonus = 5,\n}\nreturn Config\n");
    assert_lua_parses(&out);
}

#[test]
fn p9_a_comma_less_readonly_multi_line_field_gets_its_comma() {
    let out = serialize_config(&append(&lua("return {\n  A = 1,\n  List = {\n    \"x\",\n  } -- items\n}"), "B", "2"));
    assert_eq!(out, "return {\n  A = 1,\n  List = {\n    \"x\",\n  }, -- items\n  B = 2,\n}");
    assert_lua_parses(&out);
}

#[test]
fn p9_lands_in_the_root_never_in_a_trailing_sub_table() {
    let text = "local Config = {\n  DamageMul = 1.5,\n  Weapons = {\n    Rifle = { Damage = 30 },\n  },\n}\nreturn Config";
    let out = serialize_config(&append(&lua(text), "LootMul", "2.0"));
    assert_lua_parses(&out);
    assert!(out.contains("  },\n  LootMul = 2.0,\n}"), "{out}");
}

#[test]
fn p9_expands_a_one_line_empty_root() {
    for (text, expected) in [
        ("local Config = {}\nreturn Config\n", "local Config = {\n    Mul = 1.5,\n}\nreturn Config\n"),
        ("return {}", "return {\n    Mul = 1.5,\n}"),
        ("Config = {} -- all optional\nreturn Config\n", "Config = {\n    Mul = 1.5,\n} -- all optional\nreturn Config\n"),
    ] {
        let entries = lua(text);
        assert!(kvs(&entries).is_empty(), "{text:?}");
        let out = serialize_config(&append(&entries, "Mul", "1.5"));
        assert_eq!(out, expected);
        assert_lua_parses(&out);
        // Re-parsed, the new key is a normal bindable root field.
        assert_eq!(kv(&lua(&out), "Mul").value, "1.5");
    }
}

#[test]
fn p9_globals_no_comma_before_the_return() {
    let out = serialize_config(&append(&lua("Debug = false\nLanguage = \"auto\"\nreturn nil\n"), "Extra", "3"));
    assert_eq!(out, "Debug = false\nLanguage = \"auto\"\nExtra = 3\nreturn nil\n");
    assert_eq!(serialize_config(&append(&lua("Debug = false\n"), "Extra", "3")), "Debug = false\nExtra = 3\n");
}

#[test]
fn p9_ini_inside_the_section_copying_a_siblings_spacing() {
    let entries = ini("[General]\nVolume=5 ; master\n\n[Debug]\nlogDamage = false\n");
    let general = serialize_config(&append_keyval(&entries, "Mute", "false", &hint("General")).unwrap());
    assert_eq!(general, "[General]\nVolume=5 ; master\nMute=false\n\n[Debug]\nlogDamage = false\n");
    let debug = serialize_config(&append_keyval(&entries, "Verbose", "false", &hint("Debug")).unwrap());
    assert_eq!(debug, "[General]\nVolume=5 ; master\n\n[Debug]\nlogDamage = false\nVerbose = false\n");
    let created = serialize_config(&append_keyval(&entries, "Rate", "2", &hint("Extra")).unwrap());
    assert_eq!(created, "[General]\nVolume=5 ; master\n\n[Debug]\nlogDamage = false\n\n[Extra]\nRate = 2\n");
    // The created section is where resolve_entry_idx (strict INI scoping) looks.
    let reparsed = ini(&created);
    assert_eq!(value_at(&reparsed, idx_of(&reparsed, "Rate", "Extra")), Some("2"));
}

#[test]
fn p9_crlf_files_get_crlf_lines() {
    let out = serialize_config(&append(&lua("return {\r\n\tEnabled = true\r\n}"), "Bonus", "5"));
    assert_eq!(out, "return {\r\n\tEnabled = true,\r\n\tBonus = 5,\r\n}");
    let g = serialize_config(&append(&lua("A = 1\r\nB = 2"), "C", "3"));
    assert_eq!(g, "A = 1\r\nB = 2\r\nC = 3");
    let expanded = serialize_config(&append(&lua("local C = {}\r\nreturn C\r\n"), "X", "1"));
    assert_eq!(expanded, "local C = {\r\n    X = 1,\r\n}\r\nreturn C\r\n");
}

#[test]
fn p9_places_a_key_in_its_decorative_section_block() {
    let text = "local Config = {\n-- ====[ AUDIO ]====\nVolume = 5\n-- ====[ VIDEO ]====\nFov = 90,\n}\nreturn Config";
    let entries = lua(text);
    let section = resolve_section_name(&build_section_key_index(&entries), "Audio", &["Volume"]);
    let out = serialize_config(&append_keyval(&entries, "Mute", "false", &hint(&section)).unwrap());
    assert_eq!(out, "local Config = {\n-- ====[ AUDIO ]====\nVolume = 5,\nMute = false,\n-- ====[ VIDEO ]====\nFov = 90,\n}\nreturn Config");
    assert_lua_parses(&out);
}

// --- entry ↔ schema binding for save / reset / defaults (P10) ---------------

// The schema lists M4 before AK47 and the banners don't equal the ids: the
// old lookup fell back to "first section with that key" and used M4's range
// and default for AK47's line.
const P10: &str = "local Config = {\n-- ====[ AK47 RIFLE ]====\nDamage = 10,\n-- ====[ M4 CARBINE ]====\nDamage = 30,\nNested = { Damage = 250 },\n}\nreturn Config";

fn p10_schema() -> Value {
    json!({ "sections": {
        "M4": { "keys": { "Damage": { "type": "int", "min": 20, "max": 40, "default": 30 } } },
        "AK47": { "keys": { "Damage": { "type": "int", "min": 1, "max": 9, "default": 5 }, "Unbound": { "type": "int", "default": 1 } } },
    } })
}

#[test]
fn p10_each_entry_maps_to_the_row_that_renders_it() {
    let entries = lua(P10);
    let index = build_section_key_index(&entries);
    let s = schema(p10_schema());
    let map = build_entry_key_def_map(&entries, Some(&s));
    for (section_id, section) in &s.sections {
        for (key_name, def) in &section.keys {
            let Some(idx) = resolve_entry_idx(&index, section_id, key_name) else { continue };
            assert_eq!(
                map[&idx],
                EntryKeyDef { section_id: section_id.clone(), key_name: key_name.clone(), key_def: def.clone() }
            );
        }
    }
    assert_eq!(map.len(), 2);
    assert_eq!(map[&resolve_entry_idx(&index, "AK47", "Damage").unwrap()].key_def.max(), Some(9.0));
}

#[test]
fn p10_save_never_clamps_an_untouched_line_with_another_sections_range() {
    assert_eq!(save_schema(&lua(P10), p10_schema()), P10);
}

#[test]
fn p10_reset_writes_each_sections_own_default() {
    let entries = lua(P10);
    let map = build_entry_key_def_map(&entries, Some(&schema(p10_schema())));
    assert_eq!(serialize_config(&reset_entries_to_defaults(&entries, Some(&map))), P10.replace("Damage = 10,", "Damage = 5,"));
}

#[test]
fn p10_int_and_float_defaults_compare_numerically() {
    let eq = |value: &str, def: Value| value_equals_default(value, &key_def(def), None);
    assert!(eq("25", json!({ "type": "float", "default": 25 })));
    assert!(eq("25.00", json!({ "type": "float", "default": 25 })));
    assert!(eq("1e1", json!({ "type": "int", "default": 10 })));
    assert!(!eq("24.9", json!({ "type": "float", "default": 25 })));
    assert!(eq("Hard", json!({ "type": "select", "default": "Hard" })));
    assert!(!eq("x", json!({ "type": "text" })));

    let entries = lua("return {\n  Spartan = 25,\n}");
    let map = build_entry_key_def_map(&entries, Some(&schema(one(json!({ "Spartan": { "type": "float", "default": 25 } })))));
    assert!(entries_at_defaults(&entries, Some(&map)));
    // Already numerically at default → reset keeps the file's own text.
    assert_eq!(reset_entries_to_defaults(&entries, Some(&map)), entries);
}

#[test]
fn p10_an_optional_key_without_a_default_is_removed_by_reset() {
    let entries = lua("return {\n  A = 1,\n  Opt = 2,\n}");
    let s = schema(one(json!({ "A": { "type": "int", "default": 1 }, "Opt": { "type": "int", "optional": true } })));
    let map = build_entry_key_def_map(&entries, Some(&s));
    assert!(!entries_at_defaults(&entries, Some(&map)));
    assert_eq!(serialize_config(&reset_entries_to_defaults(&entries, Some(&map))), "return {\n  A = 1,\n}");
}

// --- schema tolerance (P11) ---------------------------------------------------

#[test]
fn p11_normalizes_plain_options_missing_keys_and_null_definitions() {
    let s = schema(json!({
        "configFile": "config.lua",
        "sections": {
            "A": { "label": "A", "keys": {
                "Mode": { "type": "select", "options": ["Easy", "Hard"] },
                "Level": { "type": "select", "options": [1, 2] },
                "Bad": null,
                "Worse": "x",
            } },
            "B": { "label": "no keys" },
            "C": null,
        },
    }));
    assert_eq!(s.fields.get("configFile"), Some(&json!("config.lua")));
    let a = &s.sections["A"];
    assert_eq!(a.keys["Mode"].options(), Some(&options(json!([{ "value": "Easy" }, { "value": "Hard" }]))));
    assert_eq!(a.keys["Level"].options(), Some(&options(json!([{ "value": 1 }, { "value": 2 }]))));
    assert_eq!(a.keys.keys().map(String::as_str).collect::<Vec<_>>(), ["Mode", "Level"]);
    assert!(s.sections["B"].keys.is_empty());
    assert!(!s.sections.contains_key("C"));
    // Normalized numeric options drive bare quoting.
    assert!(!key_def_needs_quote(Some(&a.keys["Level"]), true));
    assert!(key_def_needs_quote(Some(&a.keys["Mode"]), false));
}

#[test]
fn p11_keeps_well_formed_option_objects() {
    let opts_json = json!([{ "value": "Easy", "label": "E" }]);
    let s = schema(json!({ "sections": { "A": { "keys": { "M": { "type": "select", "options": opts_json.clone() } } } } }));
    assert_eq!(s.sections["A"].keys["M"].options(), Some(&options(opts_json)));
}

// --- real-world shapes round-trip untouched ---------------------------------

#[test]
fn real_world_shapes_round_trip() {
    for (name, text) in [
        ("globals (BetterTradeUIv2)", "-- comment\n\nDebug = false\nLanguage = \"auto\"\n"),
        (
            "return table with aligned comments (GPS)",
            "return {\n    -- Navigation\n    TrailSpacing = 2000,        -- Distance (UU, ~20m)\n    Key = \"H\",          -- Ctrl+H\n}\n",
        ),
        ("CRLF, no final newline (SkillCustomizer)", "-- header\r\n\r\nreturn {\r\n    -- Melee\r\n    Melee_Skill_Spartan = 25.0,\r\n\r\n}"),
        (
            "banner comments (PWR)",
            "local Config = {\n\n--[[ ====[ GENERATOR RADIUS ]==== ]]\n\nMode = \"Multiplier\",\nMultiplierValue = 3.0,\n\n}\nreturn Config\n",
        ),
    ] {
        let entries = lua(text);
        assert_eq!(serialize_config(&entries), text, "{name}");
        assert!(kvs(&entries).iter().all(|k| !k.readonly), "{name}");
    }
}
