//! tests/renderer/config-parser.test.js
//!
//! Round-trip is the parser's primary contract: a file goes in, the editor
//! mutates only `value`, then serialize must reproduce the original text
//! byte for byte for any line that wasn't edited.

use super::*;

#[test]
fn round_trip_preserves_a_lua_config_exactly() {
    let text = [
        "local Config = {",
        "  -- [Combat]",
        "  Enabled = true,",
        "  MaxHealth = 100,",
        "  DamageMul = 1.5,",
        "  Name = \"Steve\",",
        "",
        "  -- [Advanced]",
        "  TickRate = 60,",
        "}",
        "return Config",
    ]
    .join("\n");
    assert_eq!(serialize_config(&parse(&text)), text);
}

#[test]
fn round_trip_preserves_an_ini_config_exactly() {
    let text = [
        "; Game settings",
        "[General]",
        "MaxHealth = 100",
        "Difficulty = \"Normal\"",
        "",
        "[Audio]",
        "MasterVolume = 0.8",
    ]
    .join("\n");
    assert_eq!(serialize_config(&parse(&text)), text);
}

#[test]
fn round_trip_preserves_blank_lines_decoration_and_indent() {
    let text = ["-- ====================", "-- [Section]", "-- ====================", "", "    DeepIndent = 1,", "", ""]
        .join("\n");
    assert_eq!(serialize_config(&parse(&text)), text);
}

#[test]
fn round_trip_after_editing_one_value() {
    let entries = parse("Foo = 1,\nBar = 2,");
    assert_eq!(serialize_config(&edit(&entries, "Foo", "99")), "Foo = 99,\nBar = 2,");
}

#[test]
fn value_types_via_guess_value_type() {
    let entries = parse("B = true\nI = 42\nF = 1.5\nS = \"hi\"");
    let k = kvs(&entries);
    assert_eq!(guess_value_type(&k[0].value), SchemaType::Bool);
    assert_eq!(guess_value_type(&k[1].value), SchemaType::Int);
    assert_eq!(guess_value_type(&k[2].value), SchemaType::Float);
    // 'hi' (quotes stripped) is still a string to the guesser.
    assert_eq!(guess_value_type(&k[3].value), SchemaType::String);
}

#[test]
fn strips_single_and_double_quotes() {
    let entries = parse("A = \"double\"\nB = 'single'");
    let k = kvs(&entries);
    assert_eq!((k[0].value.as_str(), k[0].is_quoted), ("double", true));
    assert_eq!((k[1].value.as_str(), k[1].is_quoted), ("single", true));
}

#[test]
fn keeps_the_inline_description_through_an_edit() {
    let entries = parse("X = 5,  -- damage in points");
    assert_eq!(kv(&entries, "X").inline_desc.as_deref(), Some("damage in points"));
    assert!(serialize_config(&edit(&entries, "X", "10")).contains("-- damage in points"));
}

#[test]
fn section_headers() {
    let entries = parse("-- [Combat]\nFoo = 1");
    assert_eq!(entries.iter().find_map(Entry::section_name), Some("Combat"));
    let entries = parse("[Audio]\nVolume = 0.5");
    assert_eq!(entries.iter().find_map(Entry::section_name), Some("Audio"));
}

#[test]
fn the_empty_file_is_one_blank_entry() {
    assert_eq!(parse(""), vec![Entry { kind: Kind::Blank, raw: String::new(), ..Default::default() }]);
}

#[test]
fn guess_value_type_table() {
    for (val, expected) in [
        ("true", SchemaType::Bool),
        ("false", SchemaType::Bool),
        ("0", SchemaType::Int),
        ("42", SchemaType::Int),
        ("-7", SchemaType::Int),
        ("1.5", SchemaType::Float),
        ("-0.001", SchemaType::Float),
        ("hello", SchemaType::String),
        ("", SchemaType::String),
        ("{\"a\"}", SchemaType::String), // arrays are strings to the guesser
    ] {
        assert_eq!(guess_value_type(val), expected, "{val}");
    }
}

#[test]
fn value_needs_quote_table() {
    for (ty, expected) in [
        ("bool", false),
        ("int", false),
        ("float", false),
        ("string", true),
        ("text", true),
        ("color", true),
        ("keybind", true),
        ("multi-select", false), // arrays serialize themselves
        ("list", false),
    ] {
        assert_eq!(value_needs_quote(Some(ty), None), expected, "{ty}");
    }
}

fn strings(items: &[&str]) -> Option<Vec<String>> {
    Some(items.iter().map(|s| s.to_string()).collect())
}

#[test]
fn parse_lua_array_cases() {
    assert_eq!(parse_lua_array(r#"{"a", "b", "c"}"#), strings(&["a", "b", "c"]));
    assert_eq!(parse_lua_array("{}"), strings(&[]));
    assert_eq!(parse_lua_array("hello"), None);
    assert_eq!(parse_lua_array(r#""a", "b""#), None);
    // Quote-aware split.
    assert_eq!(parse_lua_array(r#"{"a, b", "c"}"#), strings(&["a, b", "c"]));
    assert_eq!(parse_lua_array(r#"{"say \"hi\"", "ok"}"#), strings(&["say \"hi\"", "ok"]));
    assert_eq!(parse_lua_array("{'a', 'b'}"), strings(&["a", "b"]));
}

fn ser(items: &[&str]) -> String {
    let items: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    serialize_lua_strings(&items, None)
}

#[test]
fn serialize_lua_array_cases() {
    assert_eq!(ser(&["a", "b", "c"]), r#"{"a", "b", "c"}"#);
    assert_eq!(ser(&[]), "{}");
    assert_eq!(ser(&["say \"hi\""]), r#"{"say \"hi\""}"#);
    for arr in [&["Pistol", "Rifle", "Bow"][..], &["hello, world", "say \"hi\""][..]] {
        assert_eq!(parse_lua_array(&ser(arr)), strings(arr));
    }
}

#[test]
fn append_after_the_last_keyval_without_a_hint() {
    let entries = parse("A = 1,\nB = 2,");
    let out = append_keyval(&entries, "C", "3", &AppendOptions { format: Some(Syntax::Lua), ..Default::default() }).unwrap();
    assert_eq!(keys(&out), ["A", "B", "C"]);
}

#[test]
fn append_inside_the_matching_section() {
    let entries = parse("-- [Combat]\nDamage = 10,\n-- [Audio]\nVolume = 0.5,");
    let out = append_keyval(&entries, "Health", "100", &hint("Combat")).unwrap();
    assert_eq!(keys(&out), ["Damage", "Health", "Volume"]);
}

#[test]
fn append_falls_back_to_the_end_for_an_unknown_section() {
    let entries = parse("A = 1,\nB = 2,");
    let out = append_keyval(&entries, "C", "3", &hint("NoSuchSection")).unwrap();
    assert_eq!(keys(&out), ["A", "B", "C"]);
}

#[test]
fn append_inherits_the_indent() {
    let entries = parse("local Config = {\n  Foo = 1,\n}");
    let out = append_keyval(&entries, "Bar", "2", &AppendOptions::default()).unwrap();
    assert!(out[kv_index(&out, "Bar")].raw.starts_with("  "));
}

#[test]
fn append_quotes_when_asked() {
    let entries = parse("A = 1,");
    let out = append_keyval(&entries, "Name", "Steve", &opts(true)).unwrap();
    assert!(out[kv_index(&out, "Name")].raw.contains("\"Steve\""));
}

#[test]
fn remove_keyval_at_removes_the_line() {
    let entries = parse("A = 1\nB = 2\nC = 3");
    assert_eq!(keys(&remove_keyval_at(&entries, 1).unwrap()), ["A", "C"]);
}

#[test]
fn remove_keyval_at_removes_every_line_of_a_repeated_key() {
    // Lua's last-wins: removing only one `A = …` would bring the other back.
    let entries = parse("A = 1\nA = 2\nB = 3");
    assert_eq!(keys(&remove_keyval_at(&entries, 0).unwrap()), ["B"]);
}

#[test]
fn remove_keyval_at_refuses_a_bad_index() {
    let entries = parse("-- header\nA = 1");
    assert_eq!(remove_keyval_at(&entries, 99), None);
    assert_eq!(remove_keyval_at(&entries, 0), None); // index 0 is the comment
}

// Regression #2 (save corruption): a value with a trailing comma AND an
// inline comment.
#[test]
fn quoted_value_with_comma_and_comment() {
    let entries = parse("  Name = \"AK47\", -- gun");
    let k = kv(&entries, "Name");
    assert_eq!((k.value.as_str(), k.is_quoted, k.had_comma), ("AK47", true, true));
    assert_eq!(serialize_config(&entries), "  Name = \"AK47\", -- gun");
    // Before the fix this wrote `Name = M16 -- gun` (a Lua syntax error).
    assert_eq!(serialize_config(&edit(&entries, "Name", "M16")), "  Name = \"M16\", -- gun");
}

#[test]
fn numeric_value_with_comma_and_comment() {
    let entries = parse("  Damage = 10, -- base");
    let k = kv(&entries, "Damage");
    assert_eq!((k.value.as_str(), k.had_comma), ("10", true));
    assert_eq!(guess_value_type(&k.value), SchemaType::Int);
    assert_eq!(serialize_config(&edit(&entries, "Damage", "25")), "  Damage = 25, -- base");
}

#[test]
fn comma_only_and_comment_only_round_trip() {
    for text in ["  TickRate = 60,", "  Mode = fast -- speed"] {
        assert_eq!(serialize_config(&parse(text)), text);
    }
}

#[test]
fn dashes_inside_a_quoted_string_are_not_a_comment() {
    let entries = parse("  Desc = \"TODO -- fix\",");
    let k = kv(&entries, "Desc");
    assert_eq!((k.value.as_str(), k.is_quoted, k.had_comma), ("TODO -- fix", true, true));
}

// Regression (Nexus report 2026-07-20, "config window shows nothing"): keys
// under DECORATIVE comment banners whose names differ from the schema's
// section ids must still resolve; real INI [Section]s keep strict scoping.
const LUA_WITH_BANNERS: &str = "--[[ ============================================================
  VehicleStorageMod config
  ============================================================ ]]
local Config = {

--[[ ====[ UPGRADE STORAGE EXTRA CAPACITY ]==== ]]
Lv1Extra = 5,
Lv2Extra = 10,

-- ====[ VEHICLE STORAGE ]====
Mode = \"All\",
Slots = 80,
}
return Config";

#[test]
fn banners_are_decorative_ini_sections_are_real() {
    let entries = parse(LUA_WITH_BANNERS);
    let sections: Vec<&Kind> = entries.iter().map(|e| &e.kind).filter(|k| matches!(k, Kind::Section { .. })).collect();
    assert_eq!(
        sections,
        [
            &Kind::Section { name: "UPGRADE STORAGE EXTRA CAPACITY".into(), decorative: true },
            &Kind::Section { name: "VEHICLE STORAGE".into(), decorative: true },
        ]
    );
    let ini = parse("[Combat]\nenabled=true");
    assert!(ini[0].is_real_section());
}

#[test]
fn resolves_keys_across_banners_named_unlike_the_schema() {
    let entries = parse(LUA_WITH_BANNERS);
    let index = build_section_key_index(&entries);
    assert!(!index.has_structured_sections);
    for (section_id, key) in
        [("UpgradeStorage", "Lv1Extra"), ("UpgradeStorage", "Lv2Extra"), ("VehicleStorage", "Mode"), ("VehicleStorage", "Slots")]
    {
        let idx = resolve_entry_idx(&index, section_id, key).unwrap_or_else(|| panic!("{section_id}.{key}"));
        assert_eq!(entries[idx].keyval().unwrap().key, key);
    }
}

#[test]
fn exact_banner_match() {
    let entries = parse("-- [Combat]\nDamage = 10,\n-- [Movement]\nSpeed = 2,");
    let index = build_section_key_index(&entries);
    assert_eq!(value_at(&entries, resolve_entry_idx(&index, "Combat", "Damage")), Some("10"));
}

#[test]
fn real_ini_sections_never_leak_across_scopes() {
    let entries = parse("[DamageNumbers]\nenabled = true\n[IncomingDamage]\nenabled = false");
    let index = build_section_key_index(&entries);
    assert!(index.has_structured_sections);
    assert_eq!(value_at(&entries, resolve_entry_idx(&index, "DamageNumbers", "enabled")), Some("true"));
    assert_eq!(value_at(&entries, resolve_entry_idx(&index, "IncomingDamage", "enabled")), Some("false"));
    assert_eq!(resolve_entry_idx(&index, "HitMarker", "enabled"), None);
}

#[test]
fn sectionless_config_resolves_from_the_flat_bucket() {
    let entries = parse("Radius = 25,\nShowRing = true,");
    let index = build_section_key_index(&entries);
    assert!(!index.has_structured_sections);
    assert_eq!(value_at(&entries, resolve_entry_idx(&index, "GeneratorRadius", "Radius")), Some("25"));
}

// Regression: reads and writes must agree — resolution happens once
// (resolve_entry_idx / resolve_section_name) and both sides use its answer.
const BANNER_TABLE: &str = "local Config = {
-- ====[ UPGRADE STORAGE EXTRA CAPACITY ]====
Lv1Extra = 5,
-- ====[ VEHICLE STORAGE ]====
Slots = 80,
}";

#[test]
fn removes_the_key_the_row_resolved_to() {
    let entries = parse(BANNER_TABLE);
    let idx = idx_of(&entries, "Lv1Extra", "UpgradeStorage").unwrap();
    assert_eq!(keys(&remove_keyval_at(&entries, idx).unwrap()), ["Slots"]);
}

#[test]
fn appends_inside_the_banner_the_schema_section_maps_to() {
    let entries = parse(BANNER_TABLE);
    let index = build_section_key_index(&entries);
    let section = resolve_section_name(&index, "UpgradeStorage", &["Lv1Extra", "Lv2Extra"]);
    assert_eq!(section, "UPGRADE STORAGE EXTRA CAPACITY");
    let out = append_keyval(&entries, "Lv2Extra", "10", &hint(&section)).unwrap();
    let text = serialize_config(&out);
    let lines: Vec<&str> = text.split('\n').collect();
    let at = |l: &str| lines.iter().position(|x| *x == l).unwrap();
    assert_eq!(at("Lv2Extra = 10,"), at("Lv1Extra = 5,") + 1);
}

#[test]
fn section_names_prefer_exact_and_never_cross_ini_scopes() {
    let index = build_section_key_index(&parse("[DamageNumbers]\nenabled = true\n[IncomingDamage]\nshown = false"));
    assert_eq!(resolve_section_name(&index, "DamageNumbers", &["enabled"]), "DamageNumbers");
    assert_eq!(resolve_section_name(&index, "HitMarker", &["enabled"]), "HitMarker");
}

#[test]
fn section_name_falls_back_to_the_schema_id() {
    let index = build_section_key_index(&parse(BANNER_TABLE));
    assert_eq!(resolve_section_name(&index, "Unmatched", &["NothingHere"]), "Unmatched");
}

// Regression: a key repeated under two banners bound both rows to the first
// line; banner names now match case/punctuation-insensitively and the flat
// fallback only takes a key that exists once.
const WEAPONS: &str = "-- ====[ AK47 RIFLE ]====
Damage = 30,
Recoil = 1.2,
-- ====[ M4 CARBINE ]====
Damage = 25,
Ammo = 30,";

#[test]
fn duplicate_keys_bind_to_their_own_banner() {
    let entries = parse(WEAPONS);
    let index = build_section_key_index(&entries);
    let at = |section: &str, key: &str| value_at(&entries, resolve_entry_idx(&index, section, key));
    assert_eq!(at("Ak47Rifle", "Damage"), Some("30"));
    assert_eq!(at("M4Carbine", "Damage"), Some("25"));
    // A banner that expands the schema id (prefix), when unambiguous.
    assert_eq!(at("AK47", "Damage"), Some("30"));
    assert_eq!(resolve_section_name(&index, "M4", &["Damage"]), "M4 CARBINE");
    // Unresolvable + repeated → hidden, never the wrong line.
    assert_eq!(resolve_entry_idx(&index, "Weapon1", "Damage"), None);
    assert_eq!(resolve_entry_idx(&index, "Weapon2", "Damage"), None);
    assert_eq!(at("Weapon1", "Ammo"), Some("30"));
    // An ambiguous sibling key doesn't steer an append; a unique one does.
    assert_eq!(resolve_section_name(&index, "Weapon1", &["Damage"]), "Weapon1");
    assert_eq!(resolve_section_name(&index, "Weapon1", &["Damage", "Recoil"]), "AK47 RIFLE");
}

// Bug #11: CRLF and quote style.
#[test]
fn crlf_and_quote_style_survive() {
    let text = "Damage = 100\r\n-- note\r\nName = \"AK47\"\r\n";
    assert_eq!(serialize_config(&parse(text)), text);
    let entries = parse("Name = \"AK47\"\r\nDamage = 100\r\n");
    assert_eq!(serialize_config(&edit(&entries, "Name", "M4")), "Name = \"M4\"\r\nDamage = 100\r\n");
    let text = "Name = 'AK47',\n";
    assert_eq!(serialize_config(&parse(text)), text);
    assert_eq!(serialize_config(&edit(&parse(text), "Name", "M4")), "Name = 'M4',\n");
    assert_eq!(serialize_config(&parse("Damage=100\n")), "Damage=100\n");
}

// Bug #7: remove_keyval with a section hint on a flat file.
#[test]
fn remove_keyval_with_a_hint() {
    let out = remove_keyval(&parse("Cheats = true,\n"), "Cheats", Some("General"));
    assert!(!keys(&out).contains(&"Cheats"));
    let out = remove_keyval(&parse("-- [A]\nShared = 1\n-- [B]\nShared = 2\n"), "Shared", Some("B"));
    let left: Vec<&Keyval> = kvs(&out).into_iter().filter(|k| k.key == "Shared").collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].value, "1");
}
