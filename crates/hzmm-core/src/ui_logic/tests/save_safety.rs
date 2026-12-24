//! tests/renderer/config-save-safety.test.js
//!
//! Round-2 data-safety rules: values the editor can't rewrite safely are
//! readonly (R2 R3 R4), inserts keep the table valid (R5), INI values
//! round-trip (R6), numbers are recognised (R7), untyped values keep their
//! kind (R9), arrays keep numbers (R10) and removing a key removes every line
//! of it (R11). (The TS suite also ran outputs through a `lua` binary when
//! one was on PATH; here they are checked to parse.)

use super::*;
use serde_json::json;

fn s_idx(entries: &[Entry], key: &str) -> Option<usize> {
    idx_of(entries, key, "S")
}

fn key_ro(entries: &[Entry]) -> Vec<(&str, bool)> {
    kvs(entries).iter().map(|k| (k.key.as_str(), k.readonly)).collect()
}

fn append(entries: &[Entry], key: &str, value: &str) -> Vec<Entry> {
    append_keyval(entries, key, value, &AppendOptions::default()).unwrap_or_else(|| panic!("append {key} refused"))
}

fn ini_opts(section: &str) -> AppendOptions {
    AppendOptions { format: Some(Syntax::Ini), section_hint: Some(section.into()), ..Default::default() }
}

// --- R2 block comments next to a value -------------------------------------

const R2: &str = "local Config = {\n    MaxSlots = 20, --[[ Number of slots.\n        Range 1-100 ]]\n}\nreturn Config\n";

#[test]
fn r2_a_comment_running_onto_later_lines_is_part_of_one_readonly_entry() {
    let entries = lua(R2);
    let k = kv(&entries, "MaxSlots");
    assert_eq!((k.value.as_str(), k.readonly, k.multiline), ("20", true, true));
    assert_eq!(entries[kv_index(&entries, "MaxSlots")].raw, "    MaxSlots = 20, --[[ Number of slots.\n        Range 1-100 ]]");
    assert_eq!(serialize_config(&edit(&entries, "MaxSlots", "30")), R2);
}

#[test]
fn r2_inserts_land_after_the_comment_end_and_the_field_is_never_half_removed() {
    let entries = lua(R2);
    let out = serialize_config(&append(&entries, "Extra", "7"));
    assert_eq!(out, "local Config = {\n    MaxSlots = 20, --[[ Number of slots.\n        Range 1-100 ]]\n    Extra = 7,\n}\nreturn Config\n");
    assert_lua_parses(&out);
    assert_eq!(remove_keyval_at(&entries, s_idx(&entries, "MaxSlots").unwrap()), None);
}

#[test]
fn r2_a_comma_goes_before_a_multi_line_comment() {
    let out = serialize_config(&append(&lua("return {\n  A = 1 --[[ one\n  two ]]\n}\n"), "B", "2"));
    assert_eq!(out, "return {\n  A = 1, --[[ one\n  two ]]\n  B = 2,\n}\n");
    assert_lua_parses(&out);
}

#[test]
fn r2_code_after_a_closed_block_comment_is_readonly() {
    let t = "local Config = {\n    Damage = 5 --[[ base ]] + 3,\n    Before = --[[ c ]] 4,\n    Next = 1,\n}\nreturn Config\n";
    let entries = lua(t);
    let rows: Vec<(&str, bool, bool)> = kvs(&entries).iter().map(|k| (k.key.as_str(), k.readonly, k.multiline)).collect();
    assert_eq!(rows, [("Damage", true, false), ("Before", true, false), ("Next", false, false)]);
    assert_eq!(serialize_config(&edit(&edit(&entries, "Damage", "7"), "Before", "9")), t);
}

#[test]
fn r2_comments_that_only_follow_the_value_stay_editable() {
    let entries = lua("return {\n  A = 1, --[[ x ]] --[==[ y ]==]\n  B = 2 -- z\n}");
    assert!(kvs(&entries).iter().all(|k| !k.readonly));
}

// --- R3 strings continued with `\` or `\z` ---------------------------------

#[test]
fn r3_a_z_continuation_is_one_readonly_entry() {
    let t = "local Config = {\n    Motd = \"Welcome to \\z\n            the server\",\n    Speed = 1,\n}\nreturn Config\n";
    let entries = lua(t);
    let k = kv(&entries, "Motd");
    assert!(k.readonly && k.multiline);
    assert_eq!(kv(&entries, "Speed").value, "1");
    assert_eq!(serialize_config(&edit(&entries, "Motd", "Hi")), t);
}

#[test]
fn r3_a_backslash_newline_continuation_line_is_never_a_field() {
    let t = "local Config = {\n    Motd = \"Line one\\\nSpeed = 2 --\",\n    Name = \"x\",\n}\nreturn Config\n";
    let entries = lua(t);
    assert_eq!(key_ro(&entries), [("Motd", true), ("Name", false)]);
    assert_eq!(s_idx(&entries, "Speed"), None);
}

#[test]
fn r3_in_globals_too_and_the_string_never_leaks() {
    assert_eq!(key_ro(&lua("A = \"x\\\n  B = 1\"\nC = 2\n")), [("A", true), ("C", false)]);
}

// --- R4 two statements on one line / long strings with quotes --------------

#[test]
fn r4_second_statements_make_a_line_readonly() {
    for (text, key, assigns) in [
        ("Width = 1920 Height = 1080\n", "Width", vec!["Height"]),
        ("X = 1 if A then B = 2 end\n", "X", vec!["B"]),
        ("Debug = 0; Speed = 4\n", "Debug", vec!["Speed"]),
        ("local Config = {\n  Motd = [[say \"hi]], Speed = 2,\n}\nreturn Config\n", "Motd", vec!["Speed"]),
        ("return {\n  A = [==[a]]b]==], B = 1,\n}", "A", vec!["B"]),
    ] {
        let entries = lua(text);
        let k = kv(&entries, key);
        assert!(k.readonly, "{text:?}");
        assert_eq!(k.assigns, assigns, "{text:?}");
        assert_eq!(serialize_config(&edit(&entries, key, "9")), text);
    }
}

#[test]
fn r4_comparisons_calls_tables_and_strings_are_not_second_statements() {
    let t = "return {\n  A = a == b,\n  B = x ~= y,\n  C = f(a, b),\n  D = { x = 1, y = 2 },\n  E = \"a = b, c\",\n  F = [[x = 1]],\n  G = 1 <= 2,\n  H = t[1],\n}";
    let expected: Vec<(&str, bool)> = ["A", "B", "C", "D", "E", "F", "G", "H"].iter().map(|k| (*k, false)).collect();
    assert_eq!(key_ro(&lua(t)), expected);
}

#[test]
fn r4_the_hidden_key_cannot_be_removed_or_inserted() {
    let entries = lua("Width = 800 Height = 600\n");
    assert_eq!(remove_keyval_at(&entries, 0), None);
    assert_eq!(append_keyval(&entries, "Height", "1", &AppendOptions::default()), None);
}

// --- R5 the line before an insert always gets its separator ----------------

#[test]
fn r5_the_line_before_an_insert_gets_its_separator() {
    for (name, text, expected) in [
        (
            "positional item (break-F8)",
            "local Config = {\n    \"item\"\n}\nreturn Config\n",
            "local Config = {\n    \"item\",\n    Extra = 7,\n}\nreturn Config\n",
        ),
        ("[\"k\"] = v", "return {\n  [\"weird key\"] = 1\n}\n", "return {\n  [\"weird key\"] = 1,\n  Extra = 7,\n}\n"),
        ("comment after the item", "return {\n  \"a\" -- first\n}\n", "return {\n  \"a\", -- first\n  Extra = 7,\n}\n"),
        ("nested table close", "return {\n  {\n    1,\n  }\n}\n", "return {\n  {\n    1,\n  },\n  Extra = 7,\n}\n"),
        ("`;` separator is kept", "return {\n  \"a\";\n}\n", "return {\n  \"a\";\n  Extra = 7,\n}\n"),
        ("opener with an item on it", "return { \"a\"\n}\n", "return { \"a\",\n    Extra = 7,\n}\n"),
    ] {
        let out = serialize_config(&append(&lua(text), "Extra", "7"));
        assert_eq!(out, expected, "{name}");
        assert_lua_parses(&out);
    }
}

// --- R6 INI values ----------------------------------------------------------

#[test]
fn r6_an_emptied_value_is_written_per_the_lines_own_prefix() {
    let text = "[Server]\nPassword=secret\nMotd = Welcome ; shown on join\nTag = x # note\nQuoted = \"abc\"\n";
    let mut entries = ini(text);
    for key in ["Password", "Motd", "Tag", "Quoted"] {
        entries = edit(&entries, key, "");
    }
    let s = one(json!({
        "Password": { "type": "text" }, "Motd": { "type": "text" }, "Tag": { "type": "text" }, "Quoted": { "type": "text" },
    }));
    let out = save_with(&entries, Some(s));
    // A `;` comment stays; a `#` one would read back as the value, so it goes.
    assert_eq!(out, "[Server]\nPassword=\nMotd = ; shown on join\nTag =\nQuoted = \"\"\n");
    assert_eq!(kvs(&ini(&out)).iter().map(|k| k.value.as_str()).collect::<Vec<_>>(), ["", "", "", ""]);
    // …and a later edit writes the comment back after the value.
    let again = serialize_config(&edit(&ini(&out), "Motd", "Hi"));
    assert_eq!(again, "[Server]\nPassword=\nMotd = Hi ; shown on join\nTag =\nQuoted = \"\"\n");
}

#[test]
fn r6_never_strips_or_adds_a_trailing_comma() {
    let entries = ini("[General]\nItems = a,b,\n");
    assert_eq!(kv(&entries, "Items").value, "a,b,");
    assert_eq!(serialize_config(&edit(&entries, "Items", "c")), "[General]\nItems = c\n");
    assert_eq!(serialize_config(&edit(&entries, "Items", "c,d,")), "[General]\nItems = c,d,\n");
}

#[test]
fn r6_comments_are_found_from_the_value_on() {
    let entries = ini("[Colors]\nMain = #FF0000 ; primary color\nTitle = Bob's Server ; shown in the lobby\nEmpty = ; nothing\nHash=#1\n");
    let rows: Vec<(&str, &str, &str)> =
        kvs(&entries).iter().map(|k| (k.key.as_str(), k.value.as_str(), k.trailing.as_str())).collect();
    assert_eq!(
        rows,
        [
            ("Main", "#FF0000", " ; primary color"),
            ("Title", "Bob's Server", " ; shown in the lobby"),
            ("Empty", "", "; nothing"),
            ("Hash", "#1", ""),
        ]
    );
    let out = serialize_config(&edit(&edit(&entries, "Main", "#123456"), "Title", "Alice's"));
    assert_eq!(out, "[Colors]\nMain = #123456 ; primary color\nTitle = Alice's ; shown in the lobby\nEmpty = ; nothing\nHash=#1\n");
}

#[test]
fn r6_values_a_comment_would_cut_are_quoted() {
    for (typed, line) in [
        ("Welcome ; have fun", "Motd = \"Welcome ; have fun\""),
        ("a # b", "Motd = \"a # b\""),
        ("x -- y", "Motd = \"x -- y\""),
        (";start", "Motd = \";start\""),
        ("say \"hi\" ; now", "Motd = 'say \"hi\" ; now'"),
        ("\"quoted\"", "Motd = '\"quoted\"'"),
        ("plain; text#1", "Motd = plain; text#1"),
    ] {
        let out = serialize_config(&edit(&ini("[G]\nMotd = hi\n"), "Motd", typed));
        assert_eq!(out, format!("[G]\n{line}\n"), "{typed}");
        assert_eq!(kv(&ini(&out), "Motd").value, typed);
    }
    // The line's own trailing comment counts (a lone `'`).
    let out = serialize_config(&edit(&ini("[G]\nMotd = hi # note\n"), "Motd", "'"));
    assert_eq!(out, "[G]\nMotd = \"'\" # note\n");
    assert_eq!(kv(&ini(&out), "Motd").value, "'");
}

#[test]
fn r6_a_line_break_is_written_as_a_space() {
    let entries = edit(&ini("[G]\nMotd = hi ; note\r\nNext = 1\r\n"), "Motd", "line\nbreak");
    let out = save_with(&entries, Some(one(json!({ "Motd": { "type": "text" } }))));
    assert_eq!(out, "[G]\nMotd = line break ; note\r\nNext = 1\r\n");
    assert_eq!(serialize_config(&entries), out);
}

#[test]
fn r6_keys_with_dashes_and_dots_bind_and_toggle() {
    let entries = ini("[General]\nwindow-width = 800\nAudio.Volume = 5\n");
    assert_eq!(keys(&entries), ["window-width", "Audio.Volume"]);
    let idx = idx_of(&entries, "window-width", "General").unwrap();
    let off = remove_keyval_at(&entries, idx).unwrap();
    assert_eq!(serialize_config(&off), "[General]\nAudio.Volume = 5\n");
    let on = append_keyval(&off, "window-width", "1024", &ini_opts("General")).unwrap();
    assert_eq!(serialize_config(&on), "[General]\nAudio.Volume = 5\nwindow-width = 1024\n");
    assert_eq!(append_keyval(&on, "window-width", "1", &ini_opts("General")), None);
}

#[test]
fn r6_an_optional_key_without_a_default_is_seeded_empty() {
    let entries = ini("[Server]\nPort=7777\n");
    let out = serialize_config(&append_keyval(&entries, "Motd", &typed_default_seed(Some("text"), None), &ini_opts("Server")).unwrap());
    assert_eq!(out, "[Server]\nPort=7777\nMotd=\n");
    assert_eq!(kv(&ini(&out), "Motd").value, "");
    // A new value with a comment marker is quoted so it reads back.
    let quoted = serialize_config(&append_keyval(&entries, "Motd", "a ; b", &ini_opts("Server")).unwrap());
    assert_eq!(quoted, "[Server]\nPort=7777\nMotd=\"a ; b\"\n");
}

// --- R7 guess_value_type agrees with is_valid_number -----------------------

#[test]
fn r7_guess_value_type_agrees_with_is_valid_number() {
    use SchemaType::{Bool, Float, Int, String as Str};
    for (v, ty) in [
        ("1", Int),
        ("-0", Int),
        ("007", Int),
        (".5", Float),
        ("3.", Float),
        ("1e3", Float),
        ("-2.5E-3", Float),
        ("1.0", Float),
        ("0x10", Str),
        ("1e", Str),
        ("", Str),
        ("true", Bool),
    ] {
        assert_eq!(guess_value_type(v), ty, "{v:?}");
        if matches!(ty, Int | Float) {
            assert!(is_valid_number(v, "float"), "{v:?}");
        }
    }
}

#[test]
fn r7_comment_mode_keeps_a_saved_point_five_a_number() {
    let entries = lua("local Config = {\n    SlotCount = 10,\n}\nreturn Config\n");
    let entries = lua(&save_with(&edit(&entries, "SlotCount", ".5"), None));
    assert_eq!(kv(&entries, "SlotCount").value, ".5");
    assert_eq!(save_with(&edit(&entries, "SlotCount", "1,5"), None), "local Config = {\n    SlotCount = .5,\n}\nreturn Config\n");
}

// --- R9 untyped / unknown types keep the value's kind -----------------------

const R9: &str = "local Config = {\n    Speed = 5,\n    Ratio = 1.5,\n    Mode = nil,\n    Items = {\"a\"},\n    Tag = fast,\n    Name = \"x\",\n}\nreturn Config\n";

fn r9_schema() -> Option<Value> {
    Some(one(json!({
        "Speed": { "default": 5 },
        "Ratio": { "type": "number", "min": 0, "max": 2 },
        "Mode": { "default": "Hard" },
        "Items": {},
        "Tag": { "type": "slider" },
        "Name": {},
    })))
}

#[test]
fn r9_an_inferred_number_is_validated() {
    for bad in ["1,5", "fast", "", "0x10"] {
        assert_eq!(save_with(&edit(&edit(&lua(R9), "Speed", bad), "Ratio", bad), r9_schema()), R9, "{bad:?}");
    }
    let ok = save_with(&edit(&edit(&lua(R9), "Speed", "7"), "Ratio", "9"), r9_schema());
    assert!(ok.contains("    Speed = 7,\n    Ratio = 2,\n"), "{ok}");
}

#[test]
fn r9_a_bare_value_no_longer_a_literal_is_quoted() {
    let out = save_with(&edit(&edit(&edit(&lua(R9), "Mode", "Hard"), "Tag", "very fast"), "Name", "y"), r9_schema());
    for line in ["    Mode = \"Hard\",\n", "    Tag = \"very fast\",\n", "    Name = \"y\",\n"] {
        assert!(out.contains(line), "{line:?} in {out}");
    }
    assert_lua_parses(&out);
    // Numbers / bools typed into a bare text field stay literals.
    assert!(save_with(&edit(&lua(R9), "Tag", "true"), r9_schema()).contains("    Tag = true,\n"));
}

#[test]
fn r9_a_table_replaced_by_a_table_stays_a_table() {
    let out = save_with(&edit(&lua(R9), "Items", "{\"a\", \"b\"}"), r9_schema());
    assert!(out.contains("    Items = {\"a\", \"b\"},\n"), "{out}");
}

#[test]
fn r9_clearing_a_bare_value_keeps_the_line() {
    assert_eq!(save_with(&edit(&lua(R9), "Tag", "  "), r9_schema()), R9);
}

#[test]
fn r9_comment_mode_quoted_numbers_are_text_bare_ones_are_validated() {
    let t = "local Config = {\n  Password = \"1234\",\n  Port = 7777,\n}\nreturn Config\n";
    let out = save_with(&edit(&edit(&lua(t), "Password", "hunter2"), "Port", "abc"), None);
    assert_eq!(out, "local Config = {\n  Password = \"hunter2\",\n  Port = 7777,\n}\nreturn Config\n");
}

#[test]
fn r9_comment_mode_free_text_is_quoted_lua_names_and_tables_stay_bare() {
    let t = "local Config = {\n  Mode = Normal,\n  Hotkey = Key.F6,\n  List = {1},\n}\nreturn Config\n";
    let entries = edit(&edit(&edit(&lua(t), "Mode", "Very Hard"), "Hotkey", "Key.F7"), "List", "{1, 2}");
    let out = save_with(&entries, None);
    assert_eq!(out, "local Config = {\n  Mode = \"Very Hard\",\n  Hotkey = Key.F7,\n  List = {1, 2},\n}\nreturn Config\n");
    assert_lua_parses(&out);
    assert!(save_with(&edit(&lua(t), "Mode", "end"), None).contains("  Mode = \"end\","));
}

// --- R10 numbers in list / multi-select values stay numbers -----------------

const R10: &str = "local Config = {\n    Slots = {1, 2},\n    Ids = {10, 20, 30},\n    Names = {\"a\"},\n    Other = true,\n}\nreturn Config\n";

fn r10_schema() -> Option<Value> {
    Some(one(json!({
        "Slots": { "type": "multi-select", "options": [1, 2, 3] },
        "Ids": { "type": "list" },
        "Names": { "type": "multi-select", "options": ["a", "b"] },
        "Other": { "type": "bool" },
    })))
}

fn quoted_list(items: &[&str]) -> String {
    let items: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    serialize_lua_strings(&items, None)
}

#[test]
fn r10_checked_numeric_options_are_written_bare() {
    // What the multi-select widget stores: strings.
    let out = save_with(&edit(&lua(R10), "Slots", &quoted_list(&["1", "2", "3"])), r10_schema());
    assert!(out.contains("    Slots = {1, 2, 3},\n"), "{out}");
}

#[test]
fn r10_an_unrelated_edit_keeps_the_numbers() {
    let out = save_with(&edit(&lua(R10), "Other", "false"), r10_schema());
    assert!(out.contains("    Slots = {1, 2},\n"), "{out}");
}

#[test]
fn r10_unchanged_bare_items_stay_bare_new_ones_are_strings() {
    let out = save_with(&edit(&lua(R10), "Ids", &quoted_list(&["20", "30", "x"])), r10_schema());
    assert!(out.contains("    Ids = {20, 30, \"x\"},\n"), "{out}");
    let out = save_with(&edit(&lua(R10), "Names", &quoted_list(&["a", "b"])), r10_schema());
    assert!(out.contains("    Names = {\"a\", \"b\"},\n"), "{out}");
}

#[test]
fn r10_numeric_array_defaults() {
    let def = key_def(json!({ "type": "multi-select", "options": [1, 2, 3], "default": [1, 2] }));
    assert_eq!(default_to_value_str(Some(&def)).as_deref(), Some("{1, 2}"));
    assert!(value_equals_default("{1, 2}", &def, None));
    assert!(value_equals_default("{\"1\", \"2\"}", &def, None));
    assert!(value_equals_default("{1,2}", &def, None));
    assert!(!value_equals_default("{2, 1}", &def, None));
    assert_eq!(parse_lua_array("{1, \"2\"}"), Some(vec!["1".to_string(), "2".to_string()]));
    assert_eq!(
        parse_lua_array_items("{1, \"2\"}"),
        Some(vec![
            LuaArrayItem { text: "1".into(), bare: true, unsupported: false },
            LuaArrayItem { text: "2".into(), bare: false, unsupported: false },
        ])
    );
}

// --- R11 removing a key removes every line of it in the same table ---------

#[test]
fn r11_both_duplicate_lines_go() {
    let entries = lua("local Config = {\n    Speed = 1,\n    Speed = 2,\n}\nreturn Config\n");
    let out = serialize_config(&remove_keyval_at(&entries, s_idx(&entries, "Speed").unwrap()).unwrap());
    assert_eq!(out, "local Config = {\n}\nreturn Config\n");
}

#[test]
fn r11_the_footer_reset_removes_every_line_too() {
    let entries = lua("return {\n  -- ====[ AK47 ]====\n  Damage = 30,\n  -- ====[ M4 ]====\n  Damage = 25,\n  Keep = 1,\n}\n");
    let s = schema(json!({ "sections": {
        "M4": { "keys": { "Damage": { "type": "int", "optional": true } } },
        "S": { "keys": { "Keep": { "type": "int", "default": 1 } } },
    } }));
    let map = build_entry_key_def_map(&entries, Some(&s));
    assert!(!entries_at_defaults(&entries, Some(&map)));
    let out = serialize_config(&reset_entries_to_defaults(&entries, Some(&map)));
    assert_eq!(out, "return {\n  -- ====[ AK47 ]====\n  -- ====[ M4 ]====\n  Keep = 1,\n}\n");
}

#[test]
fn r11_ini_only_the_same_section() {
    let entries = ini("[A]\nX = 1\nX = 2\n[B]\nX = 3\n");
    let out = remove_keyval_at(&entries, idx_of(&entries, "X", "A").unwrap()).unwrap();
    assert_eq!(serialize_config(&out), "[A]\n[B]\nX = 3\n");
}

#[test]
fn r11_refused_when_one_of_the_lines_is_readonly() {
    let entries = lua("return {\n  Speed = {\n    1,\n  },\n  Speed = 2,\n}\n");
    assert_eq!(remove_keyval_at(&entries, s_idx(&entries, "Speed").unwrap()), None);
}

// --- clamping -----------------------------------------------------------------

#[test]
fn clamping_never_lands_outside_the_range() {
    let t = "return {\n  Eps = 0.5,\n  Count = 1,\n}\n";
    let s = || Some(one(json!({ "Eps": { "type": "float", "min": 0.00001, "max": 1 }, "Count": { "type": "int", "min": 0.5, "max": 3.5 } })));
    let low = save_with(&edit(&edit(&lua(t), "Eps", "0"), "Count", "0"), s());
    assert_eq!(low, "return {\n  Eps = 0.00001,\n  Count = 1,\n}\n");
    let high = save_with(&edit(&lua(t), "Count", "9"), s());
    assert_eq!(high, "return {\n  Eps = 0.5,\n  Count = 3,\n}\n");
}

// --- final-verification fixes ---------------------------------------------

#[test]
fn never_inserts_after_a_return_sharing_its_line() {
    let lua_opts = AppendOptions { format: Some(Syntax::Lua), ..Default::default() };
    // The file returns its (one-line) table — a new global would never reach
    // the mod, and a line after `return` doesn't load: refused.
    assert_eq!(append_keyval(&lua("local Config <const> = {}; return Config\n"), "Bonus", "3", &lua_opts), None);
    assert_eq!(append_keyval(&lua("A = 1; return A\n"), "Bonus", "3", &lua_opts), None);
    // `return nil` returns nothing: the global goes BEFORE the return.
    let out = serialize_config(&append_keyval(&lua("Debug = false\nreturn nil\n"), "Bonus", "3", &lua_opts).unwrap());
    assert_eq!(out, "Debug = false\nBonus = 3\nreturn nil\n");
    assert_lua_parses(&out);
}

#[test]
fn a_strict_lua_file_reads_a_leading_semicolon_as_code() {
    let out = serialize_config(&append(&lua("local Config = {\n  A = 1\n  ;B = 2\n}\nreturn Config\n"), "Extra", "7"));
    assert_lua_parses(&out);
    assert_eq!(kv(&lua(&out), "Extra").value, "7");
}

#[test]
fn a_sniffed_hybrid_file_keeps_semicolon_lines_as_comments() {
    let text = "return {\n; set to true if you want the HUD\n  Hud = true,\n}\n";
    let entries = parse(text);
    assert_eq!(kv(&entries, "Hud").value, "true");
    let added = append(&entries, "Extra", "7");
    assert_eq!(serialize_config(&added), "return {\n; set to true if you want the HUD\n  Hud = true,\n  Extra = 7,\n}\n");
}

#[test]
fn ini_a_banner_next_to_real_sections_is_a_comment() {
    let entries = ini("[General]\n; [Audio]\nVolume = 5\n[Audio]\nVolume = 3\n");
    assert_eq!(value_at(&entries, idx_of(&entries, "Volume", "Audio")), Some("3"));
}

#[test]
fn ini_a_section_header_may_carry_a_comment() {
    let text = "[Video] ; display\nWidth = 800\n";
    let entries = ini(text);
    assert_eq!(value_at(&entries, idx_of(&entries, "Width", "Video")), Some("800"));
    assert_eq!(serialize_config(&entries), text);
}

#[test]
fn numbers_must_be_finite() {
    assert!(!is_valid_number("1e999", "float"));
    assert!(!is_valid_number("-1e999", "float"));
    assert!(is_valid_number("1e308", "float"));
}
