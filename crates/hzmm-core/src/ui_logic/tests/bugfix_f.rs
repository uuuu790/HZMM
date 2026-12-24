//! tests/renderer/bugfix-F-config-engine.test.js — cluster F (config
//! engine), gids 64–68.

use super::*;
use serde_json::json;

const BOM: &str = "\u{FEFF}";

fn desc<'a>(entries: &'a [Entry], key: &str) -> Option<&'a str> {
    kv(entries, key).inline_desc.as_deref()
}

fn append_extra(entries: &[Entry]) -> Option<Vec<Entry>> {
    append_keyval(entries, "Extra", "1", &AppendOptions::default())
}

// --- gid 64: inline descriptions keep a numeric range -----------------------

#[test]
fn gid64_lua_a_range_comment_is_not_cut_a_numbering_prefix_still_is() {
    let entries = lua(
        &[
            "local Config = {",
            "    Volume = 50, -- 0-100",
            "    Players = 4, -- 1 - 16 players",
            "    Delay = 30, -- 10-60 seconds recommended",
            "    Mode = 1, -- 1 - Easy",
            "}",
            "return Config",
            "",
        ]
        .join("\n"),
    );
    assert_eq!(desc(&entries, "Volume"), Some("0-100"));
    assert_eq!(desc(&entries, "Players"), Some("1 - 16 players"));
    assert_eq!(desc(&entries, "Delay"), Some("10-60 seconds recommended"));
    assert_eq!(desc(&entries, "Mode"), Some("Easy"));
}

#[test]
fn gid64_ini_the_same_rules_apply_to_semicolon_comments() {
    let entries = ini("[G]\nFov = 90 ; 60 - 120 degrees\nVolume = 5 ; 0-100\nMode = 2 ; 2 - Hard\n");
    assert_eq!(desc(&entries, "Fov"), Some("60 - 120 degrees"));
    assert_eq!(desc(&entries, "Volume"), Some("0-100"));
    assert_eq!(desc(&entries, "Mode"), Some("Hard"));
}

// --- gid 65: INI insert next to a line carrying a UTF-8 BOM -----------------

fn append_ini(text: &str, section_hint: Option<&str>) -> String {
    let o = AppendOptions { format: Some(Syntax::Ini), section_hint: section_hint.map(String::from), ..Default::default() };
    serialize_config(&append_keyval(&ini(text), "Brightness", "7", &o).expect("appended"))
}

#[test]
fn gid65_copies_the_spacing_of_a_bom_line_not_the_bom() {
    assert_eq!(append_ini(&format!("{BOM}Volume = 5\n"), None), format!("{BOM}Volume = 5\nBrightness = 7\n"));
    assert_eq!(append_ini(&format!("{BOM}Volume=5\n"), None), format!("{BOM}Volume=5\nBrightness=7\n"));
}

#[test]
fn gid65_inserts_into_an_empty_banner_or_real_section_after_a_bom_line() {
    assert_eq!(
        append_ini(&format!("{BOM}Volume = 5\n; ====[ Video ]====\n"), Some("Video")),
        format!("{BOM}Volume = 5\n; ====[ Video ]====\nBrightness = 7\n")
    );
    assert_eq!(append_ini(&format!("{BOM}Volume = 5\n[Video]\n"), Some("Video")), format!("{BOM}Volume = 5\n[Video]\nBrightness = 7\n"));
}

// --- gid 66: a `; return` inside a function body is not the chunk's return --

#[test]
fn gid66_a_one_line_helper_function_is_not_a_returning_chunk() {
    let entries = lua("local function pct(x) x = x / 100; return x end\nDamage = 50\n");
    assert!(!entries[0].return_stmt);
    assert!(!entries[0].returns_value);
    let saved = serialize_config(&append_extra(&entries).expect("appended"));
    assert_eq!(saved, "local function pct(x) x = x / 100; return x end\nDamage = 50\nExtra = 1\n");
    assert_lua_parses(&saved);
}

#[test]
fn gid66_a_multi_line_function_field_ending_in_return() {
    let text = "Fn = function(x)\n  x = x / 100; return x end\nDamage = 50\n";
    let entries = lua(text);
    assert!(!entries[kv_index(&entries, "Fn")].returns_value);
    let out = append_extra(&entries).expect("appended");
    assert_eq!(serialize_config(&out), format!("{text}Extra = 1\n"));
}

#[test]
fn gid66_still_sees_a_chunk_level_return_and_what_it_returns() {
    let named = lua("local C = {}; return C\n");
    assert!(named[0].return_stmt);
    assert!(named[0].returns_value);

    let f = lua("Damage = 50\nreturn function() return 1 end\n");
    assert!(f[1].return_stmt);
    assert!(f[1].returns_value);
    assert_eq!(append_extra(&f), None);

    let after = lua("local function f() return 1 end; return f\nDamage = 50\n");
    assert!(after[0].returns_value);
}

#[test]
fn gid66_the_end_closing_an_if_block_is_not_a_returned_value() {
    let entries = lua("if DEBUG then Damage = 1; return end\nA = 1\n");
    assert!(entries[0].return_stmt);
    assert!(!entries[0].returns_value);
    let out = append_extra(&entries).expect("appended");
    assert_lua_parses(&serialize_config(&out));
}

// --- gid 67: a concatenation in a list is code, not one string --------------

fn item(text: &str, bare: bool) -> LuaArrayItem {
    LuaArrayItem { text: text.to_string(), bare, unsupported: false }
}

#[test]
fn gid67_parse_lua_array_items_keeps_a_concatenation_bare() {
    assert_eq!(
        parse_lua_array_items("{\"Sir \" .. \"Bob\", \"Alice\"}"),
        Some(vec![item("\"Sir \" .. \"Bob\"", true), item("Alice", false)])
    );
    assert_eq!(parse_lua_array_items("{'a' .. tostring(1) .. 'b'}"), Some(vec![item("'a' .. tostring(1) .. 'b'", true)]));
    // A single literal is still a quoted item.
    assert_eq!(parse_lua_array_items("{\"a\\\"b\", 'c'}"), Some(vec![item("a\"b", false), item("c", false)]));
}

#[test]
fn gid67_editing_another_item_keeps_the_concatenation_verbatim() {
    let text = "local Config = {\n    Names = {\"Sir \" .. \"Bob\", \"Alice\"},\n}\nreturn Config\n";
    let entries = lua(text);
    let s = schema(json!({ "sections": { "S": { "keys": { "Names": { "type": "list" } } } } }));
    let map = build_entry_key_def_map(&entries, Some(&s));
    let names = kv(&entries, "Names");
    assert!(!names.readonly);
    // What StringListInput does when item 1 changes.
    let items = parse_lua_array(&names.value).expect("an array");
    let edited = edit(&entries, "Names", &serialize_lua_strings(&[items[0].clone(), "Carol".to_string()], None));
    let saved = serialize_config(&prepare_entries_for_save(&edited, Some(&map)));
    assert_eq!(saved, text.replace("\"Alice\"", "\"Carol\""));
    assert_lua_parses(&saved);
}

// --- gid 68: typeless keys compare by their inferred type -------------------

#[test]
fn gid68_value_equals_default_takes_the_rows_type_for_a_missing_or_unknown_schema_type() {
    let eq = |value: &str, def: Value, ty: SchemaType| value_equals_default(value, &key_def(def), Some(ty));
    assert!(eq("{'a', 'b'}", json!({ "default": ["a", "b"] }), SchemaType::List));
    assert!(eq("25.0", json!({ "default": 25 }), SchemaType::Float));
    assert!(eq("1.50", json!({ "type": "number", "default": 1.5 }), SchemaType::Float));
    assert!(!eq("25.5", json!({ "default": 25 }), SchemaType::Float));
    // A known schema type still decides.
    assert!(!eq("25.0", json!({ "type": "string", "default": 25 }), SchemaType::Float));
}

#[test]
fn gid68_a_typeless_file_at_its_defaults_is_at_defaults_and_reset_leaves_it_alone() {
    let text = "local Config = {\n    Speed = 25.0,\n    Tags = {'a', 'b'},\n    Ratio = 1.50,\n}\nreturn Config\n";
    let entries = lua(text);
    let s = schema(one(json!({ "Speed": { "default": 25 }, "Tags": { "default": ["a", "b"] }, "Ratio": { "default": 1.5 } })));
    let map = build_entry_key_def_map(&entries, Some(&s));
    assert!(entries_at_defaults(&entries, Some(&map)));
    assert_eq!(serialize_config(&reset_entries_to_defaults(&entries, Some(&map))), text);
}

#[test]
fn gid68_a_typeless_value_off_its_default_is_still_reset() {
    let entries = lua("local Config = {\n    Speed = 30.0,\n}\nreturn Config\n");
    let map = build_entry_key_def_map(&entries, Some(&schema(one(json!({ "Speed": { "default": 25 } })))));
    assert!(!entries_at_defaults(&entries, Some(&map)));
    assert_eq!(
        serialize_config(&reset_entries_to_defaults(&entries, Some(&map))),
        "local Config = {\n    Speed = 25,\n}\nreturn Config\n"
    );
}
