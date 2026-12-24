//! tests/renderer/fix-parser.test.js

use super::*;
use serde_json::json;

/// parseConfigFile(text, { syntax: syntaxForFile(name) }).
fn parse_named(text: &str, name: &str) -> Vec<Entry> {
    parse_config_file(text, ParseOptions { syntax: syntax_for_file(name), strict: None })
}

fn cfg(text: &str) -> Vec<Entry> {
    parse_named(text, "config.lua")
}

fn txt(text: &str) -> Vec<Entry> {
    parse_named(text, "config.txt")
}

fn append(entries: &[Entry], key: &str, value: &str, opts: &AppendOptions) -> Option<Vec<Entry>> {
    append_keyval(entries, key, value, opts)
}

// --- leading-operator continuation lines ------------------------------------

#[test]
fn a_dot_dot_continuation_is_one_readonly_field() {
    let text = "local Config = {\n    Motd = \"Welcome, \"\n        .. \"have fun!\",\n    MaxZombies = 50,\n}\nreturn Config\n";
    let entries = cfg(text);
    let motd = kv(&entries, "Motd");
    assert!(motd.readonly && motd.multiline);
    assert_eq!(motd.value, "\"Welcome, \"\n        .. \"have fun!\"");
    assert!(!kv(&entries, "MaxZombies").readonly);
    assert_eq!(serialize_config(&entries), text);
}

#[test]
fn an_arithmetic_continuation_joins_past_comment_lines() {
    let entries = cfg("SpawnDelay = 60\n    -- five minutes\n    * 5\nLootMultiplier = 2\n");
    assert!(kv(&entries, "SpawnDelay").readonly);
    assert_eq!(entries[kv_index(&entries, "SpawnDelay")].raw, "SpawnDelay = 60\n    -- five minutes\n    * 5");
    assert_eq!(kv(&entries, "LootMultiplier").value, "2");
}

#[test]
fn never_inserts_between_a_field_and_its_continuation() {
    let out = append(&cfg("LootMultiplier = 2\nSpawnDelay = 60\n    * 5\n"), "Extra", "3", &AppendOptions::default()).unwrap();
    assert_eq!(serialize_config(&out), "LootMultiplier = 2\nSpawnDelay = 60\n    * 5\nExtra = 3\n");
}

#[test]
fn a_continued_field_is_never_removed() {
    let entries = cfg("A = 1\nB = 2\n    .. \"x\"\n");
    assert_eq!(remove_keyval_at(&entries, kv_index(&entries, "B")), None);
}

#[test]
fn no_join_after_a_separator_or_before_a_comment() {
    let entries = cfg("return {\n    A = 1,\n    -5,\n    B = 2,\n}\n");
    assert!(!kv(&entries, "A").readonly);
    assert_eq!(kv(&entries, "A").value, "1");
    assert!(!kv(&cfg("return {\n    A = 1\n    -- note\n}\n"), "A").readonly);
}

// --- auto-detected INI with a brace inside a value ----------------------------

#[test]
fn stays_ini_after_a_brace_is_saved_into_a_value() {
    let mut entries = txt("[Server]\nName = My Server\nEnabled = true\n\n[Chat]\nColor = red\nEnabled = false\n");
    let i = kv_index(&entries, "Name");
    set_value(&mut entries, i, "{Clan} Server");
    let re = txt(&serialize_config(&entries));
    assert!(build_section_key_index(&re).has_structured_sections);
    assert_eq!(value_at(&re, idx_of(&re, "Enabled", "Server")), Some("true"));
    assert_eq!(value_at(&re, idx_of(&re, "Enabled", "Chat")), Some("false"));
}

#[test]
fn a_shipped_template_value_reads_as_ini() {
    let entries = txt("[Chat]\nJoinMsg = {player} joined\nEnabled = true\n\n[Loot]\nEnabled = false\n");
    assert_eq!(kv(&entries, "JoinMsg").format, Syntax::Ini);
    assert_eq!(idx_of(&entries, "Enabled", "Chat"), Some(2));
    assert_eq!(idx_of(&entries, "Enabled", "Loot"), Some(5));
}

#[test]
fn a_real_lua_table_still_sniffs_as_lua() {
    assert_eq!(kv(&txt("Config = {\n    A = 1\n}\n"), "A").format, Syntax::Lua);
    assert_eq!(kv(&txt("Config = { A = 1 }\n"), "Config").format, Syntax::Lua);
    assert_eq!(kv(&txt("--[[\n[Notes]\n]]\nreturn {\n    A = 1,\n}\n"), "A").format, Syntax::Lua);
}

#[test]
fn a_word_line_in_a_long_comment_keeps_a_lua_file_lua() {
    let text = "--[[\nMyMod settings\n[Usage]\nEdit values below.\n]]\nName = \"Bob\"\nWeapons = {\"Pistol\", \"Rifle\"}\nMaxZombies = 50\n";
    let mut entries = txt(text);
    assert_eq!(kv(&entries, "Name").format, Syntax::Lua);
    assert_eq!(idx_of(&entries, "MaxZombies", "General"), Some(7));
    let i = kv_index(&entries, "Name");
    set_value(&mut entries, i, "say \"hi\"");
    let saved = serialize_config(&entries);
    assert!(saved.contains("Name = \"say \\\"hi\\\"\""), "{saved}");
    assert_lua_parses(&saved);
    assert_eq!(kv(&txt("--[==[\n[Readme]\n]==]\nWeapons = {\"a\", \"b\"}\n"), "Weapons").format, Syntax::Lua);
}

#[test]
fn a_headerless_ini_file_with_braces_stays_ini() {
    for value in ["{Clan} Bob", "{player} joined {server}", "{x"] {
        let mut entries = parse_named(&format!("Name = {value} ; the name\nMotd = hello\n"), "settings.txt");
        assert_eq!(kv(&entries, "Name").format, Syntax::Ini, "{value}");
        assert!(!kv(&entries, "Name").readonly, "{value}");
        let i = kv_index(&entries, "Motd");
        set_value(&mut entries, i, "hello all");
        assert!(serialize_config(&entries).contains("Motd = hello all\n"), "{value}");
    }
}

#[test]
fn headerless_one_line_table_fields_still_sniff_as_lua() {
    for line in ["Weapons = {\"Pistol\", \"Rifle\"}", "Tags = {}", "T = {{1}, {2}}, -- pairs", "S = {\"a}\", \"b\"};", "X = {\"a -- b\"}"] {
        let entries = parse_named(&format!("{line}\nMotd = hello\n"), "settings.txt");
        assert_eq!(kv(&entries, "Motd").format, Syntax::Lua, "{line}");
    }
}

// --- leading-operator lookahead in sniffed hybrid files ----------------------

#[test]
fn decoration_lines_are_not_continuations() {
    for deco in ["*** Loot ***", "==========", "<Loot>"] {
        let text = format!("-- c\nMaxZombies = 50\n{deco}\nLootRate = 2\n");
        let entries = txt(&text);
        let k = kv(&entries, "MaxZombies");
        assert!(!k.readonly, "{deco}");
        assert_eq!(k.value, "50", "{deco}");
        assert_eq!(kv(&entries, "LootRate").value, "2", "{deco}");
        assert_eq!(serialize_config(&entries), text, "{deco}");
    }
}

#[test]
fn a_continuation_ending_with_an_operand_still_joins() {
    let entries = txt("-- c\nMotd = \"a\"\n    .. \"b\"\nMaxZombies = 50\n");
    assert!(kv(&entries, "Motd").readonly);
    assert_eq!(kv(&entries, "MaxZombies").value, "50");
}

// --- section / key index with Object.prototype names --------------------------

#[test]
fn prototype_names_are_ordinary_keys() {
    for text in ["return {\n    constructor = 1,\n    MaxHealth = 5,\n}\n", "return {\n    toString = true,\n}\n"] {
        build_section_key_index(&cfg(text));
    }
    let entries = cfg("return {\n    constructor = 1,\n}\n");
    assert_eq!(idx_of(&entries, "constructor", ""), Some(1));
    let ini_entries = parse_named("[General]\nconstructor=1\n", "config.ini");
    assert!(!ini_entries.is_empty());
    build_section_key_index(&ini_entries);

    let index = build_section_key_index(&cfg("return {\n    A = 1,\n}\n"));
    assert_eq!(resolve_entry_idx(&index, "constructor", "A"), Some(1));
    assert_eq!(resolve_entry_idx(&index, "", "toString"), None);
    assert_eq!(resolve_entry_idx(&index, "toString", "valueOf"), None);
    // A hand-built index.
    let mut bucket = KeyBucket::new();
    bucket.insert("A".into(), Some(0));
    let mut hand = SectionKeyIndex::default();
    hand.key_index_map.insert(String::new(), bucket);
    assert_eq!(resolve_entry_idx(&hand, "", "constructor"), None);
}

#[test]
fn a_proto_banner_is_an_ordinary_section() {
    let entries = cfg("return {\n    -- ====[ __proto__ ]====\n    optional = 1,\n    readonly = 2,\n}\n");
    let index = build_section_key_index(&entries);
    assert_eq!(resolve_entry_idx(&index, "__proto__", "optional"), Some(2));
    let s = schema(json!({ "sections": { "Main": { "keys": { "optional": { "type": "int" } } } } }));
    assert_eq!(build_entry_key_def_map(&entries, Some(&s))[&2].key_name, "optional");
}

// --- array items ----------------------------------------------------------------

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn semicolon_separated_items() {
    assert_eq!(parse_lua_array("{\"Pistol\"; \"Rifle\"}"), Some(strings(&["Pistol", "Rifle"])));
    assert_eq!(parse_lua_array("{\"a;b\"; 1}"), Some(strings(&["a;b", "1"])));
    let mut items = parse_lua_array("{\"Pistol\"; \"Rifle\"}").unwrap();
    items.push("Shotgun".into());
    assert_eq!(serialize_lua_strings(&items, None), "{\"Pistol\", \"Rifle\", \"Shotgun\"}");
}

#[test]
fn items_with_unsupported_escapes_are_flagged() {
    for lit in ["\"\\65lice\"", "\"\\x41\"", "\"caf\\u{E9}\"", "\"a\\z   b\"", "\"\\228\\184\\173\""] {
        let items = parse_lua_array_items(&format!("{{{lit}, \"b\"}}")).unwrap();
        assert!(items[0].unsupported, "{lit}");
    }
    assert_eq!(
        parse_lua_array_items("{\"a\\\"b\\n\", \"c\\\\\"}"),
        Some(vec![
            LuaArrayItem { text: "a\"b\n".into(), bare: false, unsupported: false },
            LuaArrayItem { text: "c\\".into(), bare: false, unsupported: false },
        ])
    );
}

#[test]
fn an_array_with_such_an_item_is_readonly() {
    let text = "local Config = {\n  L = {\"\\x41\", \"b\"},\n  M = {\"\\65\", \"Fire\"},\n  T = {\"caf\\u{E9}\", \"Rifle\"},\n  Ok = {\"a\", \"b\\n\"},\n}\nreturn Config\n";
    let mut entries = cfg(text);
    for key in ["L", "M", "T"] {
        assert!(kv(&entries, key).readonly, "{key}");
    }
    assert!(!kv(&entries, "Ok").readonly);
    for key in ["L", "M", "T"] {
        entries = edit(&entries, key, "{\"x\"}");
    }
    assert_eq!(serialize_config(&entries), text);
}

// --- leading field separators next to an insert / removal --------------------

const LEAD_SEMI: &str = "local Config = {\n    -- ====[ General ]====\n    A = 1\n    -- ====[ Combat ]====\n    ;B = 2\n}\nreturn Config\n";
const LEAD_COMMA: &str = "local Config = {\n    -- ====[ General ]====\n    A = 1,\n    B = 2\n    -- ====[ Combat ]====\n    , C = 3\n}\nreturn Config\n";

#[test]
fn inserting_before_a_line_that_leads_with_a_separator_still_parses() {
    for (name, text) in [("`;B = 2`", LEAD_SEMI), ("`, C = 3`", LEAD_COMMA)] {
        assert_lua_parses(text);
        let entries = cfg(text);
        let section = resolve_section_name(&build_section_key_index(&entries), "General", &["A"]);
        let o = AppendOptions { section_hint: Some(section.clone()), section_id: Some("General".into()), ..Default::default() };
        let out = append(&entries, "NewKey", "5", &o).unwrap_or_else(|| panic!("{name}: refused"));
        let saved = serialize_config(&out);
        assert_lua_parses(&saved);
        assert!(saved.contains("    NewKey = 5\n    -- ====[ Combat ]===="), "{name}: {saved}");
        // A second insert after it keeps the file valid too.
        let out2 = append(&cfg(&saved), "Other", "6", &o).unwrap_or_else(|| panic!("{name}: second refused"));
        assert_lua_parses(&serialize_config(&out2));
    }
}

#[test]
fn the_field_before_a_leading_semicolon_line_is_never_removed() {
    let entries = cfg(LEAD_SEMI);
    assert_eq!(remove_keyval_at(&entries, kv_index(&entries, "A")), None);
}

#[test]
fn removals_that_leave_a_valid_table_go_through() {
    let entries = cfg(LEAD_COMMA);
    let out = remove_keyval_at(&entries, kv_index(&entries, "A")).expect("removed");
    assert_lua_parses(&serialize_config(&out));
}

// --- optional key under a banner with no fields yet ---------------------------

fn file_with(banner: &str) -> String {
    format!(
        "local Config = {{\n    -- ====[ GENERAL ]====\n    A = 1,\n\n    -- ====[ {banner} ]====\n    -- (all optional)\n\n    -- ====[ MISC ]====\n    M = 1,\n}}\nreturn Config\n"
    )
}

#[test]
fn inserts_under_a_banner_that_has_no_fields_yet() {
    for banner in ["EXTRA FEATURES", "Extra Features Settings", "ExtraFeatures"] {
        let mut entries = cfg(&file_with(banner));
        for key in ["X1", "X2"] {
            let section = resolve_section_name(&build_section_key_index(&entries), "ExtraFeatures", &["X1", "X2"]);
            assert_eq!(section, banner);
            let o = AppendOptions { section_hint: Some(section), section_id: Some("ExtraFeatures".into()), ..Default::default() };
            let out = append(&entries, key, "0", &o).unwrap_or_else(|| panic!("{banner}: {key} refused"));
            entries = cfg(&serialize_config(&out));
        }
        let saved = serialize_config(&entries);
        assert!(saved.contains(&format!("-- ====[ {banner} ]====\n    X1 = 0,\n    X2 = 0,\n    -- (all optional)\n")), "{saved}");
        assert!(saved.contains("M = 1,\n}"), "{saved}");
    }
}

#[test]
fn an_ambiguous_prefix_across_two_banners_resolves_to_nothing() {
    let entries = cfg("return {\n    -- ====[ Loot Settings ]====\n    A = 1,\n    -- ====[ Loot Tables ]====\n}\n");
    assert_eq!(resolve_section_name(&build_section_key_index(&entries), "Loot", &["X"]), "Loot");
}
