// Ported from tests/ipc/mods-update-state.test.js.

use super::*;

struct Env {
    _tmp: tempfile::TempDir,
    root: String,
    paks: Vec<String>,
    ue4ss: String,
    log: Logger,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().into_owned();
    let paks = vec![np::join2(&root, "PaksA"), np::join2(&root, "PaksB")];
    let ue4ss = np::join2(&root, "Mods");
    for d in paks.iter().chain([&ue4ss]) {
        fs::create_dir_all(d).unwrap();
    }
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let log = Logger::new(&tmp.path().join("logs"));
    Env { _tmp: tmp, root, paks, ue4ss, log }
}

impl Env {
    fn locs(&self) -> PakLocations<'_> {
        PakLocations { paks_paths: &self.paks, ue4ss_mods_path: Some(&self.ue4ss) }
    }
    fn a(&self, f: &str) -> String {
        np::join2(&self.paks[0], f)
    }
    fn b(&self, f: &str) -> String {
        np::join2(&self.paks[1], f)
    }
    fn u(&self, rel: &str) -> String {
        np::join2(&self.ue4ss, rel)
    }
    fn ue4ss_mod(&self, name: &str, enabled: bool, files: &[(&str, &str)]) {
        let dir = self.u(name);
        fs::create_dir_all(&dir).unwrap();
        if enabled {
            fs::write(np::join2(&dir, "enabled.txt"), "").unwrap();
        }
        for (rel, content) in files {
            let full = np::join2(&dir, rel);
            fs::create_dir_all(np::dirname(&full)).unwrap();
            fs::write(full, content).unwrap();
        }
    }
    fn capture(&self, lms: &[LocalModRef]) -> Vec<ModStateEntry> {
        capture_mod_state(&self.log, &self.locs(), lms)
    }
    fn restore(&self, state: &[ModStateEntry]) -> RestoreSummary {
        restore_mod_state(&self.log, &self.locs(), state, None)
    }
    fn registry(&self, text: &str) {
        fs::write(self.u("mods.txt"), text).unwrap();
    }
    fn read_registry(&self) -> String {
        fs::read_to_string(self.u("mods.txt")).unwrap()
    }
}

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}
fn pak(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Pak }
}
fn lua(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Ue4ss }
}
fn pak_state(name: &str, core: &str, enabled: bool) -> ModStateEntry {
    ModStateEntry::Pak { name: name.into(), core_name: core.into(), enabled }
}
fn lua_state(name: &str, enabled: bool, configs: &[(&str, &str)]) -> ModStateEntry {
    ModStateEntry::Ue4ss {
        name: name.into(),
        enabled,
        configs: configs.iter().map(|(k, v)| (k.to_string(), SavedConfig { content: v.as_bytes().to_vec(), modified: None })).collect(),
    }
}
fn summary(enabled: usize, configs: usize, order: usize) -> RestoreSummary {
    RestoreSummary { enabled_restored: enabled, configs_restored: configs, order_restored: order }
}

// --- captureModState --------------------------------------------------------

#[test]
fn captures_paks_in_any_folder_and_form() {
    let e = env();
    fs::write(e.b("CoolMod_P.pak"), "x").unwrap();
    assert_eq!(e.capture(&[pak("CoolMod")]), vec![pak_state("CoolMod", "CoolMod", true)]);
    let e = env();
    fs::write(e.a("CoolMod.pak.disabled"), "x").unwrap();
    assert_eq!(e.capture(&[pak("CoolMod")]), vec![pak_state("CoolMod", "CoolMod", false)]);
    let e = env();
    fs::write(e.a("z1_CoolMod_P.pak"), "x").unwrap();
    assert_eq!(e.capture(&[pak("z1_CoolMod")]), vec![pak_state("z1_CoolMod", "CoolMod", true)]);
}

#[test]
fn captures_ue4ss_flag_and_configs_but_not_meta_files_or_code() {
    let e = env();
    e.ue4ss_mod(
        "CoolLua",
        true,
        &[
            ("main.lua", "print(\"code\")"),
            ("config.lua", "return { user = true }"),
            ("Scripts\\settings.json", "{\"a\":1}"),
            ("_hzmm_link.json", "{\"pakFiles\":[\"CoolMod_P.pak\"]}"),
            ("hzmm.config.json", "{\"schema\":true}"),
            ("modManifest.json", "{\"manifest\":true}"),
        ],
    );
    let state = e.capture(&[lua("CoolLua")]);
    assert_eq!(state.len(), 1);
    let ModStateEntry::Ue4ss { enabled, configs, .. } = &state[0] else { panic!() };
    assert!(enabled);
    let mut keys: Vec<&String> = configs.keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["Scripts/settings.json", "config.lua"]);
}

#[test]
fn skips_missing_mods_and_unsafe_names() {
    let e = env();
    assert!(e.capture(&[pak("Ghost"), lua("../evil"), pak("x/y")]).is_empty());
}

// --- restoreModState ----------------------------------------------------------

#[test]
fn pak_on_off_is_put_back_both_ways_and_left_when_it_matches() {
    let e = env();
    fs::write(e.a("CoolMod_P.pak"), "new").unwrap();
    assert_eq!(e.restore(&[pak_state("CoolMod", "", false)]), summary(1, 0, 0));
    assert!(!exists(&e.a("CoolMod_P.pak")));
    assert!(exists(&e.a("CoolMod_P.pak.disabled")));

    let e = env();
    fs::write(e.b("CoolMod.pak.disabled"), "new").unwrap();
    assert_eq!(e.restore(&[pak_state("CoolMod", "", true)]), summary(1, 0, 0));
    assert!(exists(&e.b("CoolMod.pak")));

    let e = env();
    fs::write(e.a("CoolMod_P.pak"), "new").unwrap();
    assert_eq!(e.restore(&[pak_state("CoolMod", "", true)]), summary(0, 0, 0));
    assert!(exists(&e.a("CoolMod_P.pak")));
}

#[test]
fn ue4ss_on_off_is_put_back_with_the_registry() {
    let e = env();
    e.ue4ss_mod("CoolLua", true, &[]);
    e.registry("CoolLua : 1\n");
    assert_eq!(e.restore(&[lua_state("CoolLua", false, &[])]), summary(1, 0, 0));
    assert!(!exists(&e.u("CoolLua\\enabled.txt")));
    assert!(e.read_registry().contains("CoolLua : 0"));

    let e = env();
    e.ue4ss_mod("CoolLua", false, &[]);
    assert_eq!(e.restore(&[lua_state("CoolLua", true, &[])]), summary(1, 0, 0));
    assert!(exists(&e.u("CoolLua\\enabled.txt")));
}

#[test]
fn configs_are_written_back_over_the_new_defaults() {
    let e = env();
    e.ue4ss_mod("CoolLua", true, &[("config.lua", "return { user = false }"), ("Scripts\\settings.json", "{\"a\":0}")]);
    let s = e.restore(&[lua_state(
        "CoolLua",
        true,
        &[("config.lua", "return { user = true }"), ("Scripts/settings.json", "{\"a\":1}")],
    )]);
    assert_eq!(s.configs_restored, 2);
    assert_eq!(fs::read_to_string(e.u("CoolLua\\config.lua")).unwrap(), "return { user = true }");
    assert_eq!(fs::read_to_string(e.u("CoolLua\\Scripts\\settings.json")).unwrap(), "{\"a\":1}");
}

#[test]
fn a_config_that_cannot_be_written_back_is_logged_as_node_s_calls_failed() {
    let e = env();
    // A file where the config's folder goes; a folder where its temp file goes.
    e.ue4ss_mod("CoolLua", true, &[("Scripts", "a file"), ("config.lua.tmp/inside.txt", "x")]);
    let s = e.restore(&[lua_state("CoolLua", true, &[("Scripts/settings.json", "{}"), ("config.lua", "return {}")])]);
    assert_eq!(s.configs_restored, 0);
    let log = fs::read_to_string(e.log.file_path()).unwrap();
    let scripts = e.u("CoolLua\\Scripts");
    let mkdir = format!("config write failed for CoolLua/Scripts/settings.json: EEXIST: file already exists, mkdir '{scripts}'");
    assert!(log.contains(&mkdir), "{log}");
    let tmp = e.u("CoolLua\\config.lua.tmp");
    let open = format!("config write failed for CoolLua/config.lua: EISDIR: illegal operation on a directory, open '{tmp}'");
    assert!(log.contains(&open), "{log}");
}

#[test]
fn traversal_in_config_paths_is_blocked() {
    let e = env();
    e.ue4ss_mod("CoolLua", true, &[]);
    let s = e.restore(&[lua_state("CoolLua", true, &[("../Other/evil.ini", "pwned"), ("..\\..\\evil2.ini", "pwned")])]);
    assert_eq!(s.configs_restored, 0);
    assert!(!exists(&e.u("Other\\evil.ini")));
    assert!(!exists(&np::join2(&e.root, "evil2.ini")));
}

#[test]
fn a_dropped_load_order_prefix_comes_back_before_on_off() {
    let e = env();
    fs::write(e.a("CoolMod_P.pak"), "new").unwrap();
    let calls = std::cell::RefCell::new(Vec::new());
    let dir = e.paks[0].clone();
    let rename = |from: &str, to: &str| -> crate::Result<()> {
        calls.borrow_mut().push((from.to_string(), to.to_string()));
        fs::rename(np::join2(&dir, from), np::join2(&dir, to))?;
        Ok(())
    };
    let s = restore_mod_state(&e.log, &e.locs(), &[pak_state("z1_CoolMod", "CoolMod", false)], Some(&rename));
    assert_eq!(*calls.borrow(), vec![("CoolMod_P.pak".to_string(), "z1_CoolMod_P.pak".to_string())]);
    assert_eq!(s, summary(1, 0, 1));
    assert!(exists(&e.a("z1_CoolMod_P.pak.disabled")));
    assert!(!exists(&e.a("CoolMod_P.pak")));
}

#[test]
fn a_prefix_rename_whose_settings_cannot_be_saved_still_gets_its_on_off() {
    // The file is renamed but saving the moved settings fails: logged and not
    // counted, and on/off still lands on the renamed pak.
    let t = crate::ctx::testing::test_core();
    let e = env();
    fs::write(e.a("CoolMod_P.pak"), "new").unwrap();
    t.config.set("modCustomNames", serde_json::json!({ "CoolMod_P.pak": "Mine" })).unwrap();
    let locs = e.locs();
    let rename = |from: &str, to: &str| crate::mods_order::rename_pak_everywhere(&t, &locs, from, to).map(|_| ());
    let s = {
        // config.json can't be written (a full disk).
        let _g = fsx::fault::set(|op, _, to| {
            if op == fsx::fault::Op::Rename && to.is_some_and(|p| np::basename(p) == "config.json") {
                fsx::fault::os(112)
            } else {
                None
            }
        });
        restore_mod_state(&e.log, &locs, &[pak_state("z1_CoolMod", "CoolMod", false)], Some(&rename))
    };
    assert_eq!(s, summary(1, 0, 0));
    assert!(exists(&e.a("z1_CoolMod_P.pak.disabled")));
    let log = fs::read_to_string(e.log.file_path()).unwrap();
    assert!(log.contains("restoreModState: load-order rename failed for z1_CoolMod: ENOSPC"), "{log}");
}

#[test]
fn entries_renamed_away_are_skipped_without_failing_the_rest() {
    let e = env();
    fs::write(e.a("NewName_P.pak"), "new").unwrap();
    let s = e.restore(&[pak_state("OldName", "", false), lua_state("GoneMod", false, &[("config.ini", "x")])]);
    assert_eq!(s, summary(0, 0, 0));
    assert!(exists(&e.a("NewName_P.pak")));
}

#[test]
fn a_disabled_hybrid_pair_and_its_config_survive_an_update() {
    let e = env();
    e.ue4ss_mod("HybridMod", false, &[("config.lua", "config = \"USER\"")]);
    fs::write(e.a("HybridMod_P.pak.disabled"), "old").unwrap();
    let state = e.capture(&[lua("HybridMod"), pak("HybridMod")]);
    assert_eq!(state.len(), 2);
    fs::remove_dir_all(e.u("HybridMod")).unwrap();
    fs::remove_file(e.a("HybridMod_P.pak.disabled")).unwrap();
    e.ue4ss_mod("HybridMod", true, &[("config.lua", "config = \"DEFAULT\"")]);
    fs::write(e.a("HybridMod_P.pak"), "new").unwrap();
    assert_eq!(e.restore(&state), summary(2, 1, 0));
    assert!(exists(&e.a("HybridMod_P.pak.disabled")));
    assert!(!exists(&e.u("HybridMod\\enabled.txt")));
    assert_eq!(fs::read_to_string(e.u("HybridMod\\config.lua")).unwrap(), "config = \"USER\"");
}

#[test]
fn a_config_with_a_bom_comes_back_byte_for_byte() {
    let e = env();
    e.ue4ss_mod("Bom", true, &[("config.ini", "\u{feff}a=1")]);
    let state = e.capture(&[lua("Bom")]);
    fs::write(e.u("Bom\\config.ini"), "a=0").unwrap();
    e.restore(&state);
    assert_eq!(fs::read(e.u("Bom\\config.ini")).unwrap(), "\u{feff}a=1".as_bytes());
}

// --- a mod enabled in the registry alone, across an update ------------------

#[test]
fn registry_only_mods_are_captured_by_their_line() {
    let e = env();
    e.ue4ss_mod("HandMade", false, &[]);
    e.registry("HandMade : 1\nKeybinds : 1\n");
    assert!(matches!(e.capture(&[lua("HandMade")])[0], ModStateEntry::Ue4ss { enabled: true, .. }));
    e.registry("HandMade : 0\nKeybinds : 1\n");
    assert!(matches!(e.capture(&[lua("HandMade")])[0], ModStateEntry::Ue4ss { enabled: false, .. }));
}

#[test]
fn a_registry_only_mod_stays_on_with_or_without_a_shipped_marker() {
    let e = env();
    e.ue4ss_mod("HandMade", false, &[]);
    e.registry("HandMade : 1\nKeybinds : 1\n");
    let state = e.capture(&[lua("HandMade")]);
    fs::write(e.u("HandMade\\enabled.txt"), "").unwrap();
    assert_eq!(e.restore(&state).enabled_restored, 0);
    assert!(exists(&e.u("HandMade\\enabled.txt")));
    assert!(e.read_registry().contains("HandMade : 1"));

    let e = env();
    e.ue4ss_mod("HandMade", false, &[]);
    e.registry("HandMade : 1\nKeybinds : 1\n");
    let state = e.capture(&[lua("HandMade")]);
    assert_eq!(e.restore(&state).enabled_restored, 0);
    assert!(!exists(&e.u("HandMade\\enabled.txt")));
    assert_eq!(e.read_registry(), "HandMade : 1\nKeybinds : 1\n");
}

#[test]
fn a_mod_switched_off_is_off_again_and_one_on_stays_on() {
    let e = env();
    e.ue4ss_mod("Off", false, &[]);
    e.registry("Off : 0\nKeybinds : 1\n");
    let state = e.capture(&[lua("Off")]);
    fs::write(e.u("Off\\enabled.txt"), "").unwrap();
    assert_eq!(e.restore(&state).enabled_restored, 1);
    assert!(!exists(&e.u("Off\\enabled.txt")));
    assert!(e.read_registry().contains("Off : 0"));

    let e = env();
    e.ue4ss_mod("Marked", true, &[]);
    let state = e.capture(&[lua("Marked")]);
    fs::remove_file(e.u("Marked\\enabled.txt")).unwrap();
    assert_eq!(e.restore(&state).enabled_restored, 1);
    assert!(exists(&e.u("Marked\\enabled.txt")));
}

// --- bugfix-C-nexus.test.js gid 36: mods.txt / mods.json across an update -----

/// What the installer does: rotate the folder away, land the new one, register `: 1`.
fn reinstall_cool_lua(e: &Env, ships_enabled_txt: bool) {
    let _ = fs::remove_dir_all(e.u("CoolLua"));
    fs::create_dir_all(e.u("CoolLua\\Scripts")).unwrap();
    fs::write(e.u("CoolLua\\Scripts\\main.lua"), "new").unwrap();
    if ships_enabled_txt {
        fs::write(e.u("CoolLua\\enabled.txt"), "").unwrap();
    }
    crate::mods_registry::sync_ue4ss_mod_registry(&e.ue4ss, "CoolLua", true, &e.log);
}

#[test]
fn gid36_a_mod_switched_off_in_the_registry_stays_off_after_an_update() {
    let e = env();
    fs::create_dir_all(e.u("CoolLua\\Scripts")).unwrap();
    e.registry("CoolLua : 0\n; Built-in keybinds, do not move up!\nKeybinds : 1\n");
    fs::write(e.u("mods.json"), r#"[{"mod_name":"CoolLua","mod_enabled":false}]"#).unwrap();
    let captured = e.capture(&[lua("CoolLua")]);
    assert!(matches!(captured[0], ModStateEntry::Ue4ss { enabled: false, .. }));

    reinstall_cool_lua(&e, false);
    assert!(e.read_registry().contains("CoolLua : 1"));

    assert_eq!(e.restore(&captured).enabled_restored, 1);
    assert!(e.read_registry().contains("CoolLua : 0"));
    let mods_json: serde_json::Value = serde_json::from_str(&fs::read_to_string(e.u("mods.json")).unwrap()).unwrap();
    assert_eq!(mods_json, serde_json::json!([{ "mod_name": "CoolLua", "mod_enabled": false }]));
    assert!(!exists(&e.u("CoolLua\\enabled.txt")));
}

#[test]
fn gid36_a_mod_on_only_through_mods_txt_stays_on_after_an_update() {
    let e = env();
    fs::create_dir_all(e.u("CoolLua\\Scripts")).unwrap();
    e.registry("CoolLua : 1\n");
    let captured = e.capture(&[lua("CoolLua")]);
    assert!(matches!(captured[0], ModStateEntry::Ue4ss { enabled: true, .. }));
    reinstall_cool_lua(&e, true);
    assert_eq!(e.restore(&captured).enabled_restored, 0);
    assert!(e.read_registry().contains("CoolLua : 1"));
    assert!(exists(&e.u("CoolLua\\enabled.txt")));
}