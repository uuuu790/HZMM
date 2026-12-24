//! Tests of mods.rs, ported from tests/ipc/mods-hybrid-link, mods-toggle-registry,
//! bugfix-B1-mods-ops and mods-nested-paks. Real folders laid out like a game
//! with UE4SS throughout.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::fault::{self, Op};
use crate::mods_order::{migrate_hybrid_links, migrate_pak_filename_stores, rename_pak_everywhere, PakLocations};
use crate::mods_readme::get_readme;
use crate::mods_scan::{is_game_pak, scan_mods, test_game};
use crate::node_path as np;
use serde_json::json;
use std::cell::Cell;
use std::fs;
use std::rc::Rc;

const GAME_PAK: &str = "pakchunk0-WindowsNoEditor.pak";

struct Env {
    t: TestCore,
    paks: String,
    mods_dir: String,
    ue4ss: String,
}

impl Env {
    fn new() -> Env {
        let t = test_core();
        let g = test_game::make(&t);
        Env { t, paks: g.paks, mods_dir: g.mods_dir, ue4ss: g.ue4ss_mods }
    }
    fn put(&self, file: &str, content: &str) -> String {
        fs::create_dir_all(np::dirname(file)).unwrap();
        fs::write(file, content).unwrap();
        file.to_string()
    }
    /// A file under the ~mods folder.
    fn pak(&self, name: &str) -> String {
        self.put(&np::join2(&self.mods_dir, name), "PAK")
    }
    /// A file under Content/Paks ('/'-separated rel).
    fn in_paks(&self, rel: &str) -> String {
        self.put(&np::join(&[self.paks.clone(), rel.to_string()]), "PAK")
    }
    fn lua_mod(&self, name: &str, marker: bool, link: Option<Value>) -> String {
        let dir = np::join2(&self.ue4ss, name);
        self.put(&crate::pjoin!(dir, "Scripts", "main.lua"), &format!("-- {name}"));
        if marker {
            self.put(&np::join2(&dir, "enabled.txt"), "");
        }
        if let Some(link) = link {
            self.put(&np::join2(&dir, "_hzmm_link.json"), &json!({ "pakFiles": link }).to_string());
        }
        dir
    }
    fn registry(&self, content: &str) {
        self.put(&np::join2(&self.ue4ss, "mods.txt"), content);
    }
    fn registry_txt(&self) -> String {
        fs::read_to_string(np::join2(&self.ue4ss, "mods.txt")).unwrap()
    }
    fn ls(dir: &str) -> Vec<String> {
        let mut names = fsx::read_dir_names(dir).unwrap();
        names.sort();
        names
    }
    fn mod_paks(&self) -> Vec<String> {
        Env::ls(&self.mods_dir)
    }
    fn installed(&self) -> Vec<String> {
        Env::ls(&self.ue4ss).into_iter().filter(|n| Path::new(&np::join2(&self.ue4ss, n)).is_dir()).collect()
    }
    fn has_marker(&self, name: &str) -> bool {
        Path::new(&crate::pjoin!(self.ue4ss, name, "enabled.txt")).exists()
    }
    fn row(&self, filename: &str) -> Option<ScannedMod> {
        scan_mods(&self.t).into_iter().find(|m| m.filename == filename)
    }
    fn shown(&self, filename: &str) -> Option<bool> {
        self.row(filename).map(|m| m.enabled)
    }
    fn readmes(&self) -> String {
        let d = np::join2(&self.t.config_dir_str(), "readmes");
        fs::create_dir_all(&d).unwrap();
        d
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

// --- mods-hybrid-link ---------------------------------------------------------

fn pack_env() -> Env {
    let e = Env::new();
    e.registry("Keybinds : 1\n");
    e.put(&np::join2(&e.paks, GAME_PAK), "THE GAME");
    e.put(&np::join2(&e.mods_dir, "PackUI_P.pak"), "UI");
    e.put(&np::join2(&e.mods_dir, "PackData_P.pak"), "DATA");
    e.lua_mod("PackCore", true, Some(json!(["PackUI_P.pak", "PackData_P.pak"])));
    e.lua_mod("PackExtras", true, Some(json!(["PackUI_P.pak", "PackData_P.pak"])));
    e
}

#[test]
fn removing_one_mod_of_a_pack_keeps_the_paks_the_other_needs() {
    let e = pack_env();
    remove(&e.t, "PackExtras").unwrap();
    assert_eq!(e.installed(), s(&["PackCore"]));
    assert_eq!(e.mod_paks(), s(&["PackData_P.pak", "PackUI_P.pak"]));
    assert_eq!(fs::read_to_string(np::join2(&e.mods_dir, "PackUI_P.pak")).unwrap(), "UI");

    remove(&e.t, "PackCore").unwrap();
    assert_eq!(e.installed(), Vec::<String>::new());
    assert_eq!(e.mod_paks(), Vec::<String>::new());
}

#[test]
fn pack_names_compare_without_case_and_the_own_link_is_ignored() {
    let e = pack_env();
    e.put(&crate::pjoin!(e.ue4ss, "PackCore", "_hzmm_link.json"), r#"{"pakFiles":["PACKUI_p.PAK"]}"#);
    remove(&e.t, "packextras").unwrap();
    assert_eq!(e.mod_paks(), s(&["PackUI_P.pak"]));
}

#[test]
fn an_unreadable_link_of_another_mod_keeps_every_linked_pak() {
    let e = pack_env();
    e.put(&crate::pjoin!(e.ue4ss, "PackCore", "_hzmm_link.json"), r#"{ "pakFiles": ["PackUI_P"#);
    remove(&e.t, "PackExtras").unwrap();
    assert_eq!(e.installed(), s(&["PackCore"]));
    assert_eq!(e.mod_paks(), s(&["PackData_P.pak", "PackUI_P.pak"]));

    // A link file holding `null` counts as one that can't be read.
    let e = pack_env();
    e.put(&crate::pjoin!(e.ue4ss, "PackCore", "_hzmm_link.json"), "null");
    remove(&e.t, "PackExtras").unwrap();
    assert_eq!(e.installed(), s(&["PackCore"]));
    assert_eq!(e.mod_paks(), s(&["PackData_P.pak", "PackUI_P.pak"]));
    let log = crate::test_util::log_text(&e.t);
    assert!(log.contains("Hybrid PAK kept (the link file of PackCore could not be read): PackUI_P.pak"), "{log}");
}

#[test]
fn a_pak_several_mods_share_names_none_and_removing_it_removes_none() {
    let e = pack_env();
    let shared = e.row("PackUI_P.pak").unwrap();
    assert_eq!(shared.hybrid, Some(true));
    assert_eq!(shared.linked_ue4ss, None);

    remove(&e.t, "PackUI_P.pak").unwrap();
    assert_eq!(e.installed(), s(&["PackCore", "PackExtras"]));
    assert_eq!(e.mod_paks(), s(&["PackData_P.pak"]));

    // A pak with one linked mod names it and takes it along.
    e.put(&np::join2(&e.mods_dir, "Solo_P.pak"), "SOLO");
    e.lua_mod("SoloLua", true, Some(json!(["Solo_P.pak"])));
    assert_eq!(e.row("Solo_P.pak").unwrap().linked_ue4ss.as_deref(), Some("SoloLua"));
    remove(&e.t, "Solo_P.pak").unwrap();
    assert_eq!(e.installed(), s(&["PackCore", "PackExtras"]));
    assert_eq!(e.mod_paks(), s(&["PackData_P.pak"]));
}

#[test]
fn a_single_hybrid_takes_its_pak_along() {
    let e = Env::new();
    e.registry("Keybinds : 1\n");
    e.put(&np::join2(&e.mods_dir, "Solo_P.pak"), "SOLO");
    e.put(&np::join2(&e.mods_dir, "Other_P.pak.disabled"), "OTHER");
    e.put(&np::join2(&e.mods_dir, "Unrelated_P.pak"), "UNRELATED");
    e.lua_mod("Solo", true, Some(json!(["Solo_P.pak"])));
    e.lua_mod("Other", true, Some(json!(["Other_P.pak"])));
    remove(&e.t, "Solo").unwrap();
    remove(&e.t, "Other").unwrap();
    assert_eq!(e.mod_paks(), s(&["Unrelated_P.pak"]));

    let e = Env::new();
    e.registry("Keybinds : 1\n");
    e.pak("Solo_P.pak");
    e.lua_mod("Solo", true, Some(json!(["Solo_P.pak"])));
    toggle(&e.t, "Solo").unwrap();
    assert_eq!(e.mod_paks(), s(&["Solo_P.pak.disabled"]));
    assert!(!e.has_marker("Solo"));
    toggle(&e.t, "Solo").unwrap();
    assert_eq!(e.mod_paks(), s(&["Solo_P.pak"]));
}

fn planted_env() -> Env {
    let e = Env::new();
    e.registry("Keybinds : 1\n");
    e.put(&np::join2(&e.paks, GAME_PAK), "THE GAME");
    e.put(&np::join2(&e.mods_dir, "Mine_P.pak"), "MINE");
    e.put(&np::join2(&e.mods_dir, "notes.txt"), "notes");
    e.put(&np::join2(&e.paks, "global.utoc"), "GAME TOC");
    let planted = json!([
        GAME_PAK,
        format!("{GAME_PAK}.disabled"),
        "global.utoc",
        format!("../Paks/{GAME_PAK}"),
        "notes.txt",
        "Tool.exe",
        42,
        null,
        "Mine_P.pak"
    ]);
    e.lua_mod("Planted", true, Some(planted));
    e
}

#[test]
fn a_shipped_link_file_cannot_reach_the_games_paks() {
    let e = planted_env();
    remove(&e.t, "Planted").unwrap();
    assert_eq!(fs::read_to_string(np::join2(&e.paks, GAME_PAK)).unwrap(), "THE GAME");
    assert!(Path::new(&np::join2(&e.paks, "global.utoc")).exists());
    assert_eq!(e.mod_paks(), s(&["notes.txt"]));

    let e = planted_env();
    toggle(&e.t, "Planted").unwrap();
    assert!(Path::new(&np::join2(&e.paks, GAME_PAK)).exists());
    assert!(!Path::new(&np::join2(&e.paks, &format!("{GAME_PAK}.disabled"))).exists());
    assert!(Path::new(&np::join2(&e.paks, "global.utoc")).exists());
    assert_eq!(e.mod_paks(), s(&["Mine_P.pak.disabled", "notes.txt"]));

    assert_eq!(read_linked_paks(&np::join2(&e.ue4ss, "Planted")), s(&["Mine_P.pak"]));
    e.lua_mod("Family", false, Some(json!(["A_P.pak", "A_P.ucas", "A_P.utoc", "A_P.PAK.disabled"])));
    assert_eq!(read_linked_paks(&np::join2(&e.ue4ss, "Family")), s(&["A_P.pak", "A_P.ucas", "A_P.utoc", "A_P.PAK"]));
    e.lua_mod("NoLink", false, None);
    assert!(read_linked_paks(&np::join2(&e.ue4ss, "NoLink")).is_empty());
    e.put(&crate::pjoin!(e.ue4ss, "Broken", "_hzmm_link.json"), "{ not json");
    assert!(read_linked_paks(&np::join2(&e.ue4ss, "Broken")).is_empty());
    assert!(read_linked_paks(&np::join2(&e.ue4ss, "mods.txt")).is_empty());

    for name in [GAME_PAK, "pakchunk1-WindowsNoEditor.utoc", "PAKCHUNK0.pak", "global.ucas", "Global.utoc"] {
        assert!(is_game_pak(name), "{name}");
    }
    for name in ["Cool_P.pak", "z1_Cool_P.pak", "MyPakchunk_P.pak"] {
        assert!(!is_game_pak(name), "{name}");
    }
}

// --- mods-toggle-registry -----------------------------------------------------------

#[test]
fn a_mod_enabled_in_the_registry_alone_switches_in_one_click() {
    let e = Env::new();
    e.lua_mod("HandMade", false, None);
    e.registry("HandMade : 1\n\n; Built-in keybinds, do not move up!\nKeybinds : 1\n");
    assert_eq!(e.shown("HandMade"), Some(true));

    let r = toggle(&e.t, "HandMade").unwrap();
    assert!(!r.enabled);
    assert!(!e.has_marker("HandMade"));
    assert!(e.registry_txt().contains("HandMade : 0"));
    assert_eq!(e.shown("HandMade"), Some(false));

    let r = toggle(&e.t, "HandMade").unwrap();
    assert!(r.enabled);
    assert!(e.registry_txt().contains("HandMade : 1"));
    assert_eq!(e.shown("HandMade"), Some(true));

    // mods.json counts the same.
    let e = Env::new();
    e.lua_mod("HandMade", false, None);
    e.put(&np::join2(&e.ue4ss, "mods.json"), r#"[{"mod_name":"HandMade","mod_enabled":true}]"#);
    assert!(!toggle(&e.t, "HandMade").unwrap().enabled);
    assert_eq!(fsx::read_json(np::join2(&e.ue4ss, "mods.json")).unwrap(), json!([{ "mod_name": "HandMade", "mod_enabled": false }]));
}

#[test]
fn every_line_and_entry_of_the_mod_is_switched() {
    let e = Env::new();
    e.lua_mod("HandMade", false, None);
    e.registry("  HandMade : 1\nKeybinds : 1\n");
    assert_eq!(e.shown("HandMade"), Some(true));
    assert!(!toggle(&e.t, "HandMade").unwrap().enabled);
    assert_eq!(e.registry_txt(), "HandMade : 0\nKeybinds : 1\n");
    assert_eq!(e.shown("HandMade"), Some(false));

    e.registry("handmade : 1\nHandMade : 1\nHandMadeToo : 1\n");
    assert!(!toggle(&e.t, "HandMade").unwrap().enabled);
    assert_eq!(e.registry_txt(), "HandMade : 0\nHandMade : 0\nHandMadeToo : 1\n");

    fs::remove_file(np::join2(&e.ue4ss, "mods.txt")).unwrap();
    e.put(
        &np::join2(&e.ue4ss, "mods.json"),
        &json!([
            { "mod_name": "HandMade", "mod_enabled": true },
            { "mod_name": "handmade", "mod_enabled": true },
            { "mod_name": "Other", "mod_enabled": true }
        ])
        .to_string(),
    );
    assert!(!toggle(&e.t, "HandMade").unwrap().enabled);
    let json = fsx::read_json(np::join2(&e.ue4ss, "mods.json")).unwrap();
    let flags: Vec<bool> = json.as_array().unwrap().iter().map(|m| m["mod_enabled"].as_bool().unwrap()).collect();
    assert_eq!(flags, vec![false, false, true]);
}

fn fail_registry_renames() -> fault::Guard {
    fault::set(|op, _from, to| {
        if op == Op::Rename && to.is_some_and(|t| np::basename(t) == "mods.txt") {
            fault::os(5)
        } else {
            None
        }
    })
}

#[test]
fn a_registry_that_cannot_be_written_fails_the_switch_and_says_so() {
    let e = Env::new();
    e.lua_mod("HandMade", false, None);
    e.registry("HandMade : 1\n");
    {
        let _g = fail_registry_renames();
        let err = toggle(&e.t, "HandMade").unwrap_err();
        assert!(err.message.contains("Could not switch HandMade off"), "{}", err.message);
    }
    assert_eq!(e.registry_txt(), "HandMade : 1\n");
    assert_eq!(e.shown("HandMade"), Some(true));
    assert!(Env::ls(&e.ue4ss).iter().all(|n| !n.ends_with(".tmp")));
    // Once the file can be written the same click works.
    assert!(!toggle(&e.t, "HandMade").unwrap().enabled);

    // On always takes (the marker), also when the registry can't be written.
    e.registry("HandMade : 0\n");
    {
        let _g = fail_registry_renames();
        set_ue4ss_mod_enabled(&e.ue4ss, "HandMade", true, &e.t.log).unwrap();
    }
    assert!(is_ue4ss_mod_enabled(&e.ue4ss, "HandMade", None));
    assert!(e.has_marker("HandMade"));
}

#[test]
fn a_mod_with_a_marker_switches_as_before() {
    let e = Env::new();
    e.lua_mod("Marked", true, None);
    e.registry("Keybinds : 1\n");
    assert!(!toggle(&e.t, "Marked").unwrap().enabled);
    assert!(!e.has_marker("Marked"));
    assert!(toggle(&e.t, "Marked").unwrap().enabled);
    assert!(e.has_marker("Marked"));
    assert!(e.registry_txt().contains("Marked : 1"));

    e.lua_mod("Both", true, None);
    e.registry("Both : 1\nKeybinds : 1\n");
    assert!(!toggle(&e.t, "Both").unwrap().enabled);
    assert!(!e.has_marker("Both"));
    assert!(e.registry_txt().contains("Both : 0"));
}

#[test]
fn a_hybrid_pak_switch_carries_a_registry_enabled_half_along() {
    let e = Env::new();
    e.lua_mod("HybridLua", false, Some(json!(["Hybrid_P.pak"])));
    e.registry("HybridLua : 1\nKeybinds : 1\n");
    e.pak("Hybrid_P.pak");
    toggle(&e.t, "Hybrid_P.pak").unwrap();
    assert!(e.registry_txt().contains("HybridLua : 0"));
    assert!(!is_ue4ss_mod_enabled(&e.ue4ss, "HybridLua", None));
    assert_eq!(e.shown("HybridLua"), Some(false));
    toggle(&e.t, "Hybrid_P.pak.disabled").unwrap();
    assert!(is_ue4ss_mod_enabled(&e.ue4ss, "HybridLua", None));
}

#[test]
fn enabled_by_marker_or_registry() {
    let e = Env::new();
    e.lua_mod("A", true, None);
    e.lua_mod("B", false, None);
    e.lua_mod("C", false, None);
    e.registry("B : 1\nC : 0\n");
    assert!(is_ue4ss_mod_enabled(&e.ue4ss, "A", None));
    assert!(is_ue4ss_mod_enabled(&e.ue4ss, "B", None));
    assert!(!is_ue4ss_mod_enabled(&e.ue4ss, "C", None));
    assert!(!is_ue4ss_mod_enabled(&e.ue4ss, "B", Some(&HashSet::new())));
    set_ue4ss_mod_enabled(&e.ue4ss, "B", false, &e.t.log).unwrap();
    set_ue4ss_mod_enabled(&e.ue4ss, "A", false, &e.t.log).unwrap();
    assert!(!is_ue4ss_mod_enabled(&e.ue4ss, "A", None));
    assert!(!is_ue4ss_mod_enabled(&e.ue4ss, "B", None));
    // Switching off never adds an entry the registry did not list.
    assert_eq!(e.registry_txt(), "B : 0\nC : 0\n");
}

// --- bugfix-B1-mods-ops -----------------------------------------------------------

#[test]
fn make_pak_win_tells_the_ui_even_when_the_rename_fails() {
    let e = Env::new();
    e.pak("Alpha_P.pak");
    e.pak("z1_Alpha_P.pak");
    e.t.take_events();
    let err = make_pak_win(&e.t, "Alpha_P.pak", &s(&["Beta_P.pak"])).unwrap_err();
    assert!(err.message.contains("already exists"), "{}", err.message);
    assert!(e.t.take_events().contains(&CoreEvent::ModsUpdated));
    assert!(make_pak_win(&e.t, "Alpha_P.pak", &[]).unwrap_err().message.contains("No competitors"));
    assert!(make_pak_win(&e.t, "Nope_P.pak", &s(&["Beta_P.pak"])).unwrap_err().message.contains("PAK file not found"));
}

/// config.json can't be written (a full disk).
fn fail_config_saves() -> fault::Guard {
    fault::set(|op, _from, to| {
        if op == Op::Rename && to.is_some_and(|t| np::basename(t) == "config.json") {
            fault::os(112)
        } else {
            None
        }
    })
}

#[test]
fn make_pak_win_fails_when_the_moved_settings_cannot_be_saved() {
    let e = Env::new();
    e.pak("Alpha_P.pak");
    e.pak("Beta_P.pak");
    e.t.config.set("modCustomNames", json!({ "Alpha_P.pak": "Mine" })).unwrap();
    e.t.take_events();
    {
        let _g = fail_config_saves();
        let err = make_pak_win(&e.t, "Alpha_P.pak", &s(&["Beta_P.pak"])).unwrap_err();
        assert!(err.is_code("ENOSPC"), "{}", err.message);
    }
    // The file was renamed, and the Library is told.
    assert_eq!(e.mod_paks(), s(&["Beta_P.pak", "z1_Alpha_P.pak"]));
    assert!(e.t.take_events().contains(&CoreEvent::ModsUpdated));
    // Moved in memory, for the next save that works.
    assert_eq!(e.t.config.get_raw("modCustomNames"), Some(json!({ "z1_Alpha_P.pak": "Mine" })));

    // Nothing names the pak: nothing to save, and the rename succeeds.
    let e = Env::new();
    e.pak("Alpha_P.pak");
    e.pak("Beta_P.pak");
    let _g = fail_config_saves();
    let r = make_pak_win(&e.t, "Alpha_P.pak", &s(&["Beta_P.pak"])).unwrap();
    assert_eq!(r, MakeWinResult { filename: "z1_Alpha_P.pak".into(), renamed: true });
}

#[test]
fn a_link_file_cannot_switch_or_remove_base_game_paks() {
    let setup = || {
        let e = Env::new();
        e.put(&np::join2(&e.paks, GAME_PAK), "x");
        e.put(&np::join2(&e.paks, "global.utoc"), "x");
        e.pak("Mine_P.pak");
        e.lua_mod("Innocent", true, Some(json!([GAME_PAK, "global.utoc", "notes.txt", "Mine_P.pak"])));
        e.pak("notes.txt");
        e
    };
    let e = setup();
    toggle(&e.t, "Innocent").unwrap();
    assert_eq!(Env::ls(&e.paks), s(&["global.utoc", GAME_PAK, "~mods"]));
    assert_eq!(e.mod_paks(), s(&["Mine_P.pak.disabled", "notes.txt"]));

    let e = setup();
    remove(&e.t, "Innocent").unwrap();
    assert_eq!(Env::ls(&e.paks), s(&["global.utoc", GAME_PAK, "~mods"]));
    assert_eq!(e.mod_paks(), s(&["notes.txt"]));
}

#[test]
fn a_pak_readme_survives_a_load_order_rename() {
    let e = Env::new();
    let readmes = e.readmes();
    e.pak("Foo_P.pak");
    fs::write(np::join2(&readmes, "Foo.txt"), "# Foo\nhello").unwrap();
    let content = |name: &str| get_readme(&e.t, name, None).unwrap().map(|r| r.content);
    assert_eq!(content("Foo_P.pak").as_deref(), Some("# Foo\nhello"));

    let r = make_pak_win(&e.t, "Foo_P.pak", &s(&["Gamma_P.pak"])).unwrap();
    assert_eq!(r, MakeWinResult { filename: "z1_Foo_P.pak".into(), renamed: true });
    assert_eq!(content("z1_Foo_P.pak").as_deref(), Some("# Foo\nhello"));
    assert_eq!(content("z1_Foo_P.pak.disabled").as_deref(), Some("# Foo\nhello"));
    remove(&e.t, "z1_Foo_P.pak").unwrap();
    assert!(!Path::new(&np::join2(&readmes, "Foo.txt")).exists());

    // The 3-digit reorder prefix too; an exact-name readme first.
    fs::write(np::join2(&readmes, "Foo.txt"), "hi").unwrap();
    assert_eq!(content("010_Foo_P.pak").as_deref(), Some("hi"));
    fs::write(np::join2(&readmes, "z1_Foo.txt"), "exact").unwrap();
    assert_eq!(content("z1_Foo_P.pak").as_deref(), Some("exact"));
    fs::remove_file(np::join2(&readmes, "z1_Foo.txt")).unwrap();

    // Kept while another form of the mod is still installed.
    e.pak("z1_Foo_P.pak");
    e.pak("Foo_P.pak.disabled");
    fs::write(np::join2(&readmes, "Foo.txt"), "keep").unwrap();
    remove(&e.t, "z1_Foo_P.pak").unwrap();
    assert!(Path::new(&np::join2(&readmes, "Foo.txt")).exists());
}

#[test]
fn ue4ss_readmes_come_from_the_mod_folder_language_first() {
    let e = Env::new();
    let dir = e.lua_mod("Doc", true, None);
    fs::write(np::join2(&dir, "README.md"), "\u{feff}english").unwrap();
    fs::write(np::join2(&dir, "README.zh-TW.md"), "中文").unwrap();
    let r = get_readme(&e.t, "Doc", Some("zh-TW")).unwrap().unwrap();
    assert_eq!((r.filename.as_str(), r.content.as_str()), ("README.zh-TW.md", "中文"));
    let r = get_readme(&e.t, "Doc", None).unwrap().unwrap();
    assert_eq!((r.filename.as_str(), r.content.as_str()), ("README.md", "english"));
    assert_eq!(get_readme(&e.t, "Doc", Some("../x")).unwrap(), None);
    // A removed folder falls back to the copy saved at install time.
    fs::write(np::join2(&e.readmes(), "Gone.txt"), "saved").unwrap();
    assert_eq!(get_readme(&e.t, "Gone", None).unwrap().unwrap().content, "saved");
    assert_eq!(get_readme(&e.t, "Nothing", None).unwrap(), None);
    assert!(get_readme(&e.t, "..", None).is_err());
}

#[test]
fn a_partial_scan_is_not_cached() {
    let e = Env::new();
    e.pak("Cool_P.pak");
    let failed = Rc::new(Cell::new(false));
    let target = e.mods_dir.to_lowercase();
    let f = failed.clone();
    let _g = fault::set(move |op, a, _| {
        if op == Op::ReadDir && !f.get() && a.to_lowercase() == target {
            f.set(true);
            fault::os(4)
        } else {
            None
        }
    });
    assert!(list_mods(&e.t).is_empty());
    assert!(failed.get());
    assert_eq!(list_mods(&e.t).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["Cool_P.pak"]);
}

#[test]
fn a_switch_landing_while_the_list_is_scanned_shows_in_the_next_list() {
    // Writes don't wait for a list (they run on other threads). Here a UE4SS
    // mod is switched off after the scan read it; without mods.txt no folder
    // the cache watches changes, only the switch's invalidate says so.
    let e = Rc::new(Env::new());
    e.lua_mod("Cool", true, None);
    e.pak("Other_P.pak");
    let marker = crate::pjoin!(e.ue4ss, "Cool", "enabled.txt");
    let paks_dir = e.mods_dir.to_lowercase();
    let fired = Rc::new(Cell::new(false));
    let (env, f) = (e.clone(), fired.clone());
    let _g = fault::set(move |op, a, _| {
        // The paks are listed after the UE4SS folder.
        if op == Op::ReadDir && !f.get() && a.to_lowercase() == paks_dir {
            f.set(true);
            fs::remove_file(&marker).unwrap();
            crate::mods_scan::invalidate_cache(&env.t);
        }
        None
    });
    let cool = |list: Vec<ScannedMod>| list.into_iter().find(|m| m.filename == "Cool").map(|m| m.enabled);
    assert_eq!(cool(list_mods(&e.t)), Some(true));
    assert!(fired.get());
    assert_eq!(cool(list_mods(&e.t)), Some(false));
}

#[test]
fn preview_flags_every_pak_the_install_will_replace() {
    let e = Env::new();
    e.pak("z1_Cool_P.pak");
    e.pak("sharp_p.pak");
    let src = np::join2(&e.t.root_str(), "downloads");
    let files: Vec<String> =
        ["Cool_P.pak", "sharp_p.pak", "Fresh_P.pak"].iter().map(|n| e.put(&np::join2(&src, n), "x")).collect();
    let results = preview(&e.t, &files).unwrap();
    assert_eq!(results.iter().map(|r| r.mods[0].existing).collect::<Vec<_>>(), vec![Some(true), Some(true), None]);
    assert_eq!(results[0].kind, "pak-only");
    assert_eq!(results[2].mods[0].name, "Fresh");

    assert!(preview(&e.t, &s(&["relative.zip"])).unwrap_err().message.starts_with("Invalid file path"));
    let exe = e.put(&np::join2(&src, "x.exe"), "x");
    assert!(preview(&e.t, &[exe]).unwrap_err().message.starts_with("Unsupported file type"));
    // Not an archive at all: reported per file, the rest still previewed.
    let junk = e.put(&np::join2(&src, "junk.zip"), "not a zip");
    let r = preview(&e.t, &[junk, files[2].clone()]).unwrap();
    assert_eq!(r[0].error.as_deref(), Some("junk.zip is not a valid zip/rar/7z archive"));
    assert_eq!(r[1].mods[0].name, "Fresh");
}

#[test]
fn iostore_containers_move_and_go_with_their_pak() {
    let e = Env::new();
    for n in ["Alpha_P.pak", "Alpha_P.ucas", "Alpha_P.utoc", "Beta_P.pak"] {
        e.pak(n);
    }
    make_pak_win(&e.t, "Alpha_P.pak", &s(&["Beta_P.pak"])).unwrap();
    assert_eq!(e.mod_paks(), s(&["Beta_P.pak", "z1_Alpha_P.pak", "z1_Alpha_P.ucas", "z1_Alpha_P.utoc"]));
    remove(&e.t, "z1_Alpha_P.pak").unwrap();
    assert_eq!(e.mod_paks(), s(&["Beta_P.pak"]));

    let e = Env::new();
    for n in ["Alpha_P.pak.disabled", "Alpha_P.ucas.disabled", "Alpha_P.utoc", "Other_P.ucas"] {
        e.pak(n);
    }
    remove(&e.t, "Alpha_P.pak.disabled").unwrap();
    assert_eq!(e.mod_paks(), s(&["Other_P.ucas"]));

    // Refused before anything moves when a sibling's new name is taken.
    let e = Env::new();
    for n in ["Alpha_P.pak", "Alpha_P.ucas", "z1_Alpha_P.ucas"] {
        e.pak(n);
    }
    let only = [e.mods_dir.clone()];
    let loc = PakLocations { paks_paths: &only, ue4ss_mods_path: None };
    let err = rename_pak_everywhere(&e.t, &loc, "Alpha_P.pak", "z1_Alpha_P.pak").unwrap_err();
    assert!(err.message.contains("z1_Alpha_P.ucas"), "{}", err.message);
    assert_eq!(e.mod_paks(), s(&["Alpha_P.pak", "Alpha_P.ucas", "z1_Alpha_P.ucas"]));

    // A sibling rename that fails puts the pak and the earlier siblings back.
    let e = Env::new();
    for n in ["Alpha_P.pak", "Alpha_P.ucas", "Alpha_P.utoc"] {
        e.pak(n);
    }
    let only = [e.mods_dir.clone()];
    let loc = PakLocations { paks_paths: &only, ue4ss_mods_path: None };
    {
        let _g = fault::set(|op, from, _| if op == Op::Rename && from.ends_with("Alpha_P.utoc") { fault::os(32) } else { None });
        let err = rename_pak_everywhere(&e.t, &loc, "Alpha_P.pak", "z1_Alpha_P.pak").unwrap_err();
        assert!(err.message.contains("EBUSY"), "{}", err.message);
    }
    assert_eq!(e.mod_paks(), s(&["Alpha_P.pak", "Alpha_P.ucas", "Alpha_P.utoc"]));

    // Hybrid links follow the siblings too.
    let dir = e.lua_mod("Hyb", false, Some(json!(["Alpha_P.pak", "Alpha_P.ucas", "Alpha_P.utoc.disabled", "Alpha.ucas"])));
    migrate_hybrid_links(&e.t, &e.ue4ss, "Alpha_P.pak", "z1_Alpha_P.pak");
    let link = fsx::read_json(np::join2(&dir, "_hzmm_link.json")).unwrap();
    assert_eq!(link["pakFiles"], json!(["z1_Alpha_P.pak", "z1_Alpha_P.ucas", "z1_Alpha_P.utoc", "Alpha.ucas"]));
}

#[test]
fn a_pak_row_of_a_multi_pak_hybrid_drives_all_of_it() {
    let setup = || {
        let e = Env::new();
        e.lua_mod("Hyb", true, Some(json!(["HybA_P.pak", "HybB_P.pak"])));
        e.pak("HybA_P.pak");
        e.pak("HybB_P.pak");
        e
    };
    let e = setup();
    toggle(&e.t, "HybA_P.pak").unwrap();
    assert_eq!(e.mod_paks(), s(&["HybA_P.pak.disabled", "HybB_P.pak.disabled"]));
    assert!(!e.has_marker("Hyb"));
    toggle(&e.t, "HybA_P.pak.disabled").unwrap();
    assert_eq!(e.mod_paks(), s(&["HybA_P.pak", "HybB_P.pak"]));
    assert!(e.has_marker("Hyb"));

    let e = setup();
    remove(&e.t, "HybA_P.pak").unwrap();
    assert_eq!(e.mod_paks(), Vec::<String>::new());
    assert!(!Path::new(&np::join2(&e.ue4ss, "Hyb")).exists());
}

#[test]
fn an_uppercase_pak_is_listed_switched_and_removed() {
    let e = Env::new();
    e.pak("Loud_P.PAK");
    let row = e.row("Loud_P.PAK").unwrap();
    assert_eq!((row.kind, row.enabled, row.title.as_str()), (crate::types::ModType::Pak, true, "Loud"));
    let r = toggle(&e.t, "Loud_P.PAK").unwrap();
    assert_eq!(r, ToggleResult {
        id: "Loud_P.PAK".into(),
        filename: "Loud_P.PAK.disabled".into(),
        enabled: false,
        path: np::join2(&e.mods_dir, "Loud_P.PAK.disabled"),
    });
    assert_eq!(e.mod_paks(), s(&["Loud_P.PAK.disabled"]));
    assert_eq!(scan_mods(&e.t).iter().find(|m| m.id == "Loud_P.PAK").map(|m| m.enabled), Some(false));
    toggle(&e.t, "Loud_P.PAK.disabled").unwrap();
    assert_eq!(e.mod_paks(), s(&["Loud_P.PAK"]));
    remove(&e.t, "Loud_P.PAK").unwrap();
    assert_eq!(e.mod_paks(), Vec::<String>::new());
}

// --- mods-nested-paks --------------------------------------------------------------

#[test]
fn paks_in_subfolders_are_listed_switched_and_removed() {
    let e = Env::new();
    e.put(&np::join2(&e.paks, GAME_PAK), "BASE");
    e.in_paks("~mods/Top_P.pak");
    let nested = e.in_paks("mods/Nested_P.pak");
    e.in_paks("~mods/SomeMod/Wrapped_P.pak.disabled");
    let mods = scan_mods(&e.t);
    let mut names: Vec<&str> = mods.iter().map(|m| m.filename.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["Nested_P.pak", "Top_P.pak", "Wrapped_P.pak.disabled"]);
    let row = mods.iter().find(|m| m.filename == "Nested_P.pak").unwrap();
    assert_eq!((row.path.as_str(), row.enabled), (nested.as_str(), true));
    assert!(!mods.iter().find(|m| m.filename == "Wrapped_P.pak.disabled").unwrap().enabled);

    assert!(!toggle(&e.t, "Nested_P.pak").unwrap().enabled);
    assert!(Path::new(&format!("{nested}.disabled")).exists());
    assert!(!Path::new(&nested).exists());
    assert!(toggle(&e.t, "Nested_P.pak.disabled").unwrap().enabled);
    assert!(Path::new(&nested).exists());
    remove(&e.t, "Nested_P.pak").unwrap();
    assert!(!Path::new(&nested).exists());
    assert!(!scan_mods(&e.t).iter().any(|m| m.filename.starts_with("Nested_P")));
}

#[test]
fn make_it_win_measures_the_whole_path() {
    let e = Env::new();
    e.in_paks("~mods/A_P.pak");
    let nested = e.in_paks("mods/B_P.pak");
    let err = make_pak_win(&e.t, "B_P.pak", &s(&["A_P.pak"])).unwrap_err();
    assert!(err.message.to_lowercase().contains("folder"), "{}", err.message);
    assert!(Path::new(&nested).exists());

    let e = Env::new();
    e.in_paks("Alpha_P.pak");
    e.in_paks("mods/Beta_P.pak");
    let r = make_pak_win(&e.t, "Alpha_P.pak", &s(&["Beta_P.pak"])).unwrap();
    assert_eq!(r, MakeWinResult { filename: "z1_Alpha_P.pak".into(), renamed: true });
    assert!(Path::new(&np::join2(&e.paks, "z1_Alpha_P.pak")).exists());
    assert!(Path::new(&crate::pjoin!(e.paks, "mods", "Beta_P.pak")).exists());

    // Already winning: nothing renamed.
    let r = make_pak_win(&e.t, "z1_Alpha_P.pak", &s(&["Beta_P.pak"])).unwrap();
    assert_eq!(r, MakeWinResult { filename: "z1_Alpha_P.pak".into(), renamed: false });
}

// --- custom names -------------------------------------------------------------------

#[test]
fn custom_names_ride_along_with_the_list() {
    let e = Env::new();
    e.pak("Cool_P.pak");
    set_custom_name(&e.t, "Cool_P.pak", Some("  My Cool  ")).unwrap();
    let rows = list_mods(&e.t);
    assert_eq!(rows[0].custom_name.as_deref(), Some("My Cool"));
    // The cached list is not changed by it.
    set_custom_name(&e.t, "Cool_P.pak", Some("   ")).unwrap();
    assert_eq!(list_mods(&e.t)[0].custom_name, None);
    assert_eq!(e.t.config.get_raw("modCustomNames"), Some(json!({})));

    set_custom_name(&e.t, "Cool_P.pak", Some(&"x".repeat(300))).unwrap();
    assert_eq!(list_mods(&e.t)[0].custom_name.as_ref().map(|n| n.len()), Some(200));
    assert_eq!(set_custom_name(&e.t, "", Some("x")).unwrap_err().message, "Invalid mod ID");
    assert_eq!(set_custom_name(&e.t, &"a".repeat(261), Some("x")).unwrap_err().message, "Mod ID too long");
}

#[test]
fn names_saved_while_a_rename_moves_others_are_all_kept() {
    // The Library saves names on its own thread while an update or a
    // load-order rename moves other mods' names: neither undoes the other.
    let t = test_core();
    let n = 30;
    let paks: Map<String, Value> = (0..n).map(|i| (format!("P{i}_P.pak"), json!(format!("Pak {i}")))).collect();
    t.config.set("modCustomNames", Value::Object(paks)).unwrap();
    let core: &Core = &t;
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for i in 0..n {
                migrate_pak_filename_stores(core, None, &format!("P{i}_P.pak"), &format!("z1_P{i}_P.pak")).unwrap();
            }
        });
        scope.spawn(move || {
            for i in 0..n {
                set_custom_name(core, &format!("ue4ss:Lua{i}"), Some(&format!("Lua {i}"))).unwrap();
            }
        });
    });
    let saved = t.config.get("modCustomNames");
    assert_eq!(saved.as_object().map(Map::len), Some(2 * n));
    for i in 0..n {
        assert_eq!(saved[format!("z1_P{i}_P.pak")], json!(format!("Pak {i}")));
        assert_eq!(saved[format!("ue4ss:Lua{i}")], json!(format!("Lua {i}")));
    }
}

#[test]
fn errors_name_what_is_missing() {
    let e = Env::new();
    assert_eq!(toggle(&e.t, "Missing_P.pak").unwrap_err().message, "File not found: Missing_P.pak");
    assert_eq!(toggle(&e.t, "MissingMod").unwrap_err().message, "Mod folder not found: MissingMod");
    assert_eq!(remove(&e.t, "Missing_P.pak").unwrap_err().message, "PAK file not found: Missing_P.pak");
    assert!(toggle(&e.t, "../x").is_err());
    e.t.config.set("gamePath", Value::String(String::new())).unwrap();
    assert_eq!(toggle(&e.t, "X_P.pak").unwrap_err().message, "Game path not set");
    assert_eq!(remove(&e.t, "X").unwrap_err().message, "Game path not set");
}

#[test]
fn removing_a_ue4ss_mod_takes_its_registry_entry() {
    let e = Env::new();
    e.lua_mod("Gone", true, None);
    e.registry("Gone : 1\nKeybinds : 1\n");
    e.t.take_events();
    assert!(remove(&e.t, "Gone").unwrap());
    assert_eq!(e.registry_txt(), "Keybinds : 1\n");
    assert!(e.installed().is_empty());
    assert_eq!(e.t.take_events(), vec![CoreEvent::ModsUpdated]);
}
