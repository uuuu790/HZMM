// Ported from tests/ipc/game-path.test.js, game-running-poll.test.js,
// game-vanilla.test.js and the game:set-path cases of bugfix-E-game-env.test.js,
// plus launching, path detection and the poller putting a pending set back.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::clock;
use crate::fsx::fault::{self, Op};
use crate::sys::{Hive, System};
use crate::test_util::log_text;
use std::fs;

fn put(file: &str, content: &str) {
    fs::create_dir_all(np::dirname(file)).unwrap();
    fs::write(file, content).unwrap();
}

fn names_in(dir: &str) -> Vec<String> {
    let mut v = fsx::read_dir_names(dir).unwrap();
    v.sort();
    v
}

/// A Steam library with the game in it, as it is on disk.
struct Lib {
    t: TestCore,
    root: String,
    common: String,
    game: String,
}

fn lib() -> Lib {
    let t = test_core();
    let root = t.root_str();
    let common = crate::pjoin!(root, "SteamLibrary", "steamapps", "common");
    let game = np::join2(&common, "HumanitZ");
    put(&np::join2(&game, "HumanitZ.exe"), "x");
    put(&crate::pjoin!(game, "HumanitZ", "Binaries", "Win64", "HumanitZ-Win64-Shipping.exe"), "x");
    put(&crate::pjoin!(game, "HumanitZ", "Content", "Paks", "pakchunk0-WindowsNoEditor.pak"), "x");
    Lib { t, root, common, game }
}

/// Steam itself at `<root>\SteamLibrary`, as HKCU's SteamPath says.
fn steam_is_installed(l: &Lib) {
    l.t.sys
        .reg_set_string(Hive::CurrentUser, "SOFTWARE\\Valve\\Steam", "SteamPath", &np::join2(&l.root, "SteamLibrary"))
        .unwrap();
}

// --- game:set-path -----------------------------------------------------------------

#[test]
fn accepts_the_game_folder() {
    let l = lib();
    assert_eq!(set_path(&l.t, &l.game).unwrap(), SetPath::Valid);
    assert_eq!(l.t.game_path(), Some(l.game.clone()));
}

#[test]
fn refuses_a_folder_that_merely_has_an_exe_in_it() {
    let l = lib();
    let downloads = np::join2(&l.root, "Downloads");
    put(&np::join2(&downloads, "HZMM Manager.exe"), "x");
    put(&np::join2(&downloads, "SomeInstaller.exe"), "x");
    assert_eq!(set_path(&l.t, &downloads).unwrap(), SetPath::NotGameFolder);
    assert_eq!(l.t.config.get_raw("gamePath"), None);
    // Nothing was made in it either.
    assert_eq!(names_in(&downloads), vec!["HZMM Manager.exe", "SomeInstaller.exe"]);
}

#[test]
fn refuses_another_games_folder() {
    let l = lib();
    let other = np::join2(&l.common, "OtherGame");
    put(&np::join2(&other, "OtherGame.exe"), "x");
    put(&crate::pjoin!(other, "OtherGame", "Content", "Paks", "a.pak"), "x");
    assert_eq!(set_path(&l.t, &other).unwrap(), SetPath::NotGameFolder);
}

#[test]
fn points_at_the_game_folder_when_the_one_above_it_was_chosen() {
    let l = lib();
    assert_eq!(set_path(&l.t, &l.common).unwrap(), SetPath::SelectSubfolder(l.game.clone()));
    assert_eq!(l.t.config.get_raw("gamePath"), None);
}

#[test]
fn points_at_the_game_folder_when_a_folder_inside_it_was_chosen() {
    let l = lib();
    for parts in [&["HumanitZ"][..], &["HumanitZ", "Content", "Paks"], &["HumanitZ", "Binaries", "Win64"]] {
        let inside = parts.iter().fold(l.game.clone(), |p, s| np::join2(&p, s));
        assert_eq!(set_path(&l.t, &inside).unwrap(), SetPath::SelectSubfolder(l.game.clone()), "{inside}");
    }
    assert_eq!(l.t.config.get_raw("gamePath"), None);
}

#[test]
fn still_refuses_what_it_always_refused() {
    let l = lib();
    assert_eq!(set_path(&l.t, "").unwrap(), SetPath::PathNotFound);
    assert_eq!(set_path(&l.t, &np::join2(&l.root, "nope")).unwrap(), SetPath::PathNotFound);
    assert_eq!(set_path(&l.t, "\\\\server\\share\\HumanitZ").unwrap(), SetPath::NotGameFolder);
    assert_eq!(set_path(&l.t, "//server/share/HumanitZ").unwrap(), SetPath::NotGameFolder);
    assert_eq!(l.t.config.get_raw("gamePath"), None);
}

#[test]
fn a_game_folder_is_known_by_the_games_content_folder() {
    let l = lib();
    assert!(steam::is_game_folder(&l.game));
    assert!(!steam::is_game_folder(&l.common));
    assert!(!steam::is_game_folder(&np::join2(&l.game, "HumanitZ")));
    assert!(!steam::is_game_folder(&np::join2(&l.root, "nope")));
    // A file named like the folder is not it.
    let fake = np::join2(&l.root, "fake");
    put(&crate::pjoin!(fake, "HumanitZ", "Content"), "x");
    assert!(!steam::is_game_folder(&fake));
}

#[test]
fn the_paks_folder_is_made_only_inside_a_game_folder() {
    let l = lib();
    // A game folder whose Paks folder is missing: made, as before.
    let bare = np::join2(&l.root, "bare");
    fs::create_dir_all(crate::pjoin!(bare, "HumanitZ", "Content")).unwrap();
    assert_eq!(steam::paks_path(&bare), Some(crate::pjoin!(bare, "HumanitZ", "Content", "Paks")));

    let downloads = np::join2(&l.root, "Downloads");
    put(&np::join2(&downloads, "Tool.exe"), "x");
    assert_eq!(steam::paks_path(&downloads), None);
    assert_eq!(names_in(&downloads), vec!["Tool.exe"]);
    // ...and through game:get-paks-path.
    l.t.config.set("gamePath", json!(downloads)).unwrap();
    assert_eq!(paks_path(&l.t), None);
    l.t.config.set("gamePath", json!(l.game)).unwrap();
    assert_eq!(paks_path(&l.t), Some(crate::pjoin!(l.game, "HumanitZ", "Content", "Paks")));
}

#[test]
fn an_install_with_a_wrong_folder_stored_from_before_fails_and_says_so() {
    let l = lib();
    let downloads = np::join2(&l.root, "Downloads");
    put(&np::join2(&downloads, "Tool.exe"), "x");
    let pak = np::join2(&l.root, "Cool_P.pak");
    put(&pak, "PAK");
    l.t.config.set("gamePath", json!(downloads)).unwrap();
    let err = crate::mods_install::install_mods(&l.t, &[pak]).unwrap_err();
    assert!(err.message.contains("GAME_FOLDER_INVALID"), "{}", err.message);
    assert_eq!(names_in(&downloads), vec!["Tool.exe"]);
}

// --- game:detect-path --------------------------------------------------------------

#[test]
fn a_stored_folder_that_is_there_is_kept() {
    let l = lib();
    l.t.config.set("gamePath", json!(l.game)).unwrap();
    assert_eq!(detect_path(&l.t).unwrap(), Some(l.game.clone()));
}

#[test]
fn the_game_in_a_steam_library_is_found_and_stored() {
    let l = lib();
    l.t.config.set("gamePath", json!(np::join2(&l.root, "moved away"))).unwrap();
    steam_is_installed(&l);
    assert_eq!(detect_path(&l.t).unwrap(), Some(l.game.clone()));
    assert_eq!(l.t.game_path(), Some(l.game.clone()));
    assert!(log_text(&l.t).contains(&format!("Game path detected: {}", l.game)));
}

// --- game:get-version --------------------------------------------------------------

#[test]
fn a_last_updated_past_what_a_date_holds_reads_as_no_date() {
    let l = lib();
    steam_is_installed(&l);
    l.t.config.set("gamePath", json!(l.game)).unwrap();
    let manifest = crate::pjoin!(l.root, "SteamLibrary", "steamapps", "appmanifest_1766060.acf");
    // The first value that overflows seconds × 1000 in an i64, then one
    // past i64 itself; Steam News is not reachable here.
    for updated in ["9223372036854776", "92233720368547758070"] {
        put(&manifest, &format!("\"buildid\"\t\t\"123\"\n\"LastUpdated\"\t\t\"{updated}\""));
        match version(&l.t).unwrap() {
            GameVersionInfo::Steam { build_id, last_updated, .. } => {
                assert_eq!(build_id.as_deref(), Some("123"));
                assert_eq!(last_updated.as_deref(), Some(""), "{updated}");
            }
            other => panic!("{other:?}"),
        }
    }
}

// --- game:launch -------------------------------------------------------------------

#[test]
fn launch_needs_a_game_folder() {
    let l = lib();
    assert_eq!(launch(&l.t).unwrap_err().message, "Game path not set");
}

#[test]
fn a_steam_copy_is_started_through_steam() {
    let l = lib();
    steam_is_installed(&l);
    l.t.config.set("gamePath", json!(l.game)).unwrap();
    assert!(launch(&l.t).unwrap());
    assert_eq!(*l.t.sys.opened_external.lock().unwrap(), vec!["steam://rungameid/1766060".to_string()]);
    assert!(l.t.sys.spawned.lock().unwrap().is_empty());
    assert!(log_text(&l.t).contains("Game launched via Steam"));
}

#[test]
fn another_copy_is_started_from_its_exe() {
    let l = lib();
    let copy = np::join2(&l.root, "HumanitZ copy");
    put(&np::join2(&copy, "CrashReportClient.exe"), "x");
    put(&np::join2(&copy, "HumanitZ.exe"), "x");
    fs::create_dir_all(crate::pjoin!(copy, "HumanitZ", "Content")).unwrap();
    l.t.config.set("gamePath", json!(copy)).unwrap();
    assert!(launch(&l.t).unwrap());
    let exe = np::join2(&copy, "HumanitZ.exe");
    assert_eq!(*l.t.sys.spawned.lock().unwrap(), vec![(exe.clone(), Vec::<String>::new())]);
    assert!(l.t.sys.opened_external.lock().unwrap().is_empty());
    assert!(log_text(&l.t).contains(&format!("Game launched (direct fallback): {exe}")));

    fs::remove_file(&exe).unwrap();
    fs::remove_file(np::join2(&copy, "CrashReportClient.exe")).unwrap();
    assert_eq!(launch(&l.t).unwrap_err().message, "Game executable not found");
}

/// A copy outside Steam's libraries, set as the game: (its folder, its exe).
fn other_copy(l: &Lib) -> (String, String) {
    let copy = np::join2(&l.root, "HumanitZ copy");
    let exe = np::join2(&copy, "HumanitZ.exe");
    put(&exe, "x");
    fs::create_dir_all(crate::pjoin!(copy, "HumanitZ", "Content")).unwrap();
    l.t.config.set("gamePath", json!(copy)).unwrap();
    (copy, exe)
}

#[test]
fn a_copy_that_needs_administrator_rights_is_started_by_asking_windows() {
    let l = lib();
    let (copy, exe) = other_copy(&l);
    *l.t.sys.needs_admin.lock().unwrap() = true;
    assert!(launch(&l.t).unwrap());
    assert!(l.t.sys.spawned.lock().unwrap().is_empty());
    assert_eq!(*l.t.sys.shell_started.lock().unwrap(), vec![(exe.clone(), copy)]);
    assert!(log_text(&l.t).contains(&format!("Game launched (direct fallback): {exe}")));

    // The player says no: not started, and no error.
    *l.t.sys.admin_refused.lock().unwrap() = true;
    assert!(!launch(&l.t).unwrap());
    assert!(log_text(&l.t).contains("Game not launched: the administrator rights were refused"));

    // Windows doesn't start it either.
    *l.t.sys.shell_error.lock().unwrap() = Some(2);
    assert_eq!(launch(&l.t).unwrap_err().message, format!("spawn {exe} ENOENT"));
    assert!(log_text(&l.t).contains(&format!("Game launch (direct fallback) failed: spawn {exe} ENOENT")));
}

#[test]
fn a_copy_that_fails_to_start_for_another_reason_asks_nothing() {
    let l = lib();
    other_copy(&l);
    *l.t.sys.spawn_error.lock().unwrap() = Some("spawn EFTYPE".into());
    assert_eq!(launch(&l.t).unwrap_err().message, "spawn EFTYPE");
    assert!(l.t.sys.shell_started.lock().unwrap().is_empty());
}

// --- the game-running poller ------------------------------------------------------

fn asked(t: &TestCore) -> usize {
    t.state.game_running.asked.load(Ordering::SeqCst)
}

fn running_pushes(t: &TestCore) -> Vec<bool> {
    t.take_events()
        .into_iter()
        .filter_map(|e| match e {
            CoreEvent::GameRunning(r) => Some(r),
            _ => None,
        })
        .collect()
}

fn game_starts(t: &TestCore) {
    t.sys.running.lock().unwrap().push("HumanitZ-Win64-Shipping.exe".into());
}

fn game_exits(t: &TestCore) {
    t.sys.running.lock().unwrap().clear();
}

#[test]
fn polls_only_while_the_window_is_seen_or_a_vanilla_restore_waits() {
    assert!(should_poll_game_running(true, false, false));
    assert!(!should_poll_game_running(false, false, false));
    assert!(!should_poll_game_running(true, true, false));
    assert!(should_poll_game_running(false, false, true));
}

#[test]
fn checks_at_start_and_at_every_tick_while_the_window_is_shown() {
    let t = test_core();
    let p = RunningPoller::default();
    p.check(&t);
    assert_eq!(asked(&t), 1);
    assert_eq!(running_pushes(&t), vec![false]);
    for _ in 0..3 {
        p.tick(&t, true, false);
    }
    assert_eq!(asked(&t), 4);
    // Nothing changed, so nothing more was pushed.
    assert!(running_pushes(&t).is_empty());
}

#[test]
fn in_the_tray_it_stops_checking_and_shown_again_it_checks_at_once() {
    let t = test_core();
    let p = RunningPoller::default();
    p.check(&t);
    game_starts(&t); // the game started while HZMM sat in the tray
    for _ in 0..12 {
        p.tick(&t, false, false);
    }
    assert_eq!(asked(&t), 1);
    p.window_shown(&t);
    assert_eq!(asked(&t), 2);
    // The last known state is re-asserted first, then the fresh answer.
    assert_eq!(running_pushes(&t), vec![false, false, true]);
}

#[test]
fn minimized_it_stops_checking_and_restored_it_checks_at_once() {
    let t = test_core();
    let p = RunningPoller::default();
    p.check(&t);
    for _ in 0..6 {
        p.tick(&t, true, true);
    }
    assert_eq!(asked(&t), 1);
    p.window_restored(&t);
    assert_eq!(asked(&t), 2);
    p.tick(&t, true, false);
    assert_eq!(asked(&t), 3);
}

#[test]
fn keeps_checking_in_the_tray_while_a_vanilla_launch_set_waits() {
    let t = test_core();
    t.config
        .set(VANILLA_RESTORE_KEY, json!({ "entries": [{ "type": "PAK", "filename": "A_P.pak" }], "at": fsx::now_ms() }))
        .unwrap();
    let p = RunningPoller::default();
    p.check(&t);
    for _ in 0..2 {
        p.tick(&t, false, false);
    }
    assert_eq!(asked(&t), 3);
}

/// A game whose ~mods holds a pak an older build's vanilla launch switched
/// off, with that build's pending set stored at `at`.
fn pending_game(at: i64) -> (Lib, String) {
    let l = lib();
    let mods = crate::pjoin!(l.game, "HumanitZ", "Content", "Paks", "~mods");
    put(&np::join2(&mods, "CoolMod_P.pak.disabled"), "PAK");
    l.t.config.set("gamePath", json!(l.game)).unwrap();
    l.t.config.set(VANILLA_RESTORE_KEY, json!({ "entries": [{ "type": "PAK", "filename": "CoolMod_P.pak" }], "at": at })).unwrap();
    (l, mods)
}

fn ms_of(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso).unwrap().timestamp_millis()
}

#[test]
fn the_game_exiting_puts_a_pending_set_back_at_once() {
    let _c = clock::pin("2026-12-15T10:00:00Z");
    let (l, mods) = pending_game(ms_of("2026-12-15T10:00:00Z"));
    let p = RunningPoller::default();
    game_starts(&l.t);
    p.check(&l.t);
    assert!(Path::new(&np::join2(&mods, "CoolMod_P.pak.disabled")).exists());
    game_exits(&l.t);
    p.check(&l.t);
    assert!(Path::new(&np::join2(&mods, "CoolMod_P.pak")).exists());
    assert!(!Path::new(&np::join2(&mods, "CoolMod_P.pak.disabled")).exists());
    assert_eq!(l.t.config.get_raw(VANILLA_RESTORE_KEY), Some(Value::Null));
    assert!(!vanilla_restore_pending(&l.t));
    assert_eq!(
        l.t.take_events(),
        vec![CoreEvent::GameRunning(true), CoreEvent::GameRunning(false), CoreEvent::VanillaRestored { restored: 1 }, CoreEvent::ModsUpdated]
    );
    assert!(log_text(&l.t).contains("Vanilla launch: restored 1 mods"));
}

#[test]
fn while_the_game_is_not_running_a_pending_set_waits_out_the_grace_period() {
    let (l, mods) = pending_game(ms_of("2026-12-15T10:00:00Z"));
    let p = RunningPoller::default();
    {
        let _c = clock::pin("2026-12-15T10:01:59Z");
        p.check(&l.t);
    }
    assert!(Path::new(&np::join2(&mods, "CoolMod_P.pak.disabled")).exists());
    assert!(vanilla_restore_pending(&l.t));
    {
        let _c = clock::pin("2026-12-15T10:02:01Z");
        p.check(&l.t);
    }
    assert!(Path::new(&np::join2(&mods, "CoolMod_P.pak")).exists());
    assert!(!vanilla_restore_pending(&l.t));
}

#[test]
fn a_set_with_no_time_or_one_from_before_is_put_back_at_the_first_check() {
    let (l, mods) = pending_game(0);
    RunningPoller::default().check(&l.t);
    assert!(Path::new(&np::join2(&mods, "CoolMod_P.pak")).exists());
}

// --- restore_mods_on_disk ----------------------------------------------------------

struct Disk {
    t: TestCore,
    paks_a: String,
    paks_b: String,
    ue4ss: String,
}

fn disk() -> Disk {
    let t = test_core();
    let root = t.root_str();
    let (paks_a, paks_b, ue4ss) = (np::join2(&root, "PaksA"), np::join2(&root, "PaksB"), np::join2(&root, "Mods"));
    for d in [&paks_a, &paks_b, &ue4ss] {
        fs::create_dir_all(d).unwrap();
    }
    Disk { t, paks_a, paks_b, ue4ss }
}

impl Disk {
    fn restore(&self, entries: Value) -> usize {
        restore_mods_on_disk(&self.t.log, &[self.paks_a.clone(), self.paks_b.clone()], Some(&self.ue4ss), &entries)
    }
    fn make_ue4ss_mod(&self, name: &str, enabled: bool) {
        let dir = np::join2(&self.ue4ss, name);
        fs::create_dir_all(&dir).unwrap();
        if enabled {
            fs::write(np::join2(&dir, "enabled.txt"), "").unwrap();
        }
    }
    fn at(&self, rel: &str) -> String {
        np::join2(&self.ue4ss, rel)
    }
    fn registry(&self) -> String {
        fs::read_to_string(self.at("mods.txt")).unwrap()
    }
}

#[test]
fn switches_a_stored_set_back_on_the_pak_the_marker_and_the_registry_entry() {
    let d = disk();
    // As the switch-off left them: the pak renamed to .disabled, the UE4SS mod
    // without its marker and off in the registry.
    fs::write(np::join2(&d.paks_a, "CoolMod_P.pak.disabled"), "x").unwrap();
    d.make_ue4ss_mod("CoolLua", false);
    fs::write(d.at("mods.txt"), "CoolLua : 0\n").unwrap();

    let restored = d.restore(json!([{ "type": "PAK", "filename": "CoolMod_P.pak" }, { "type": "UE4SS", "filename": "CoolLua" }]));

    assert_eq!(restored, 2);
    assert!(Path::new(&np::join2(&d.paks_a, "CoolMod_P.pak")).exists());
    assert!(!Path::new(&np::join2(&d.paks_a, "CoolMod_P.pak.disabled")).exists());
    assert!(Path::new(&d.at("CoolLua/enabled.txt")).exists());
    assert!(d.registry().contains("CoolLua : 1"));
}

#[test]
fn tolerates_entries_whose_files_vanished() {
    let d = disk();
    d.make_ue4ss_mod("StillHere", false);
    let restored = d.restore(json!([
        { "type": "PAK", "filename": "Gone.pak" },
        { "type": "UE4SS", "filename": "AlsoGone" },
        { "type": "UE4SS", "filename": "StillHere" },
    ]));
    assert_eq!(restored, 1);
    assert!(Path::new(&d.at("StillHere/enabled.txt")).exists());
}

#[test]
fn entries_read_back_from_the_settings_file_are_checked_one_by_one() {
    let d = disk();
    fs::write(np::join2(&d.paks_b, "Fine_P.pak.disabled"), "x").unwrap();
    let restored = d.restore(json!([
        null, 7, { "type": "PAK" }, { "type": "PAK", "filename": 12 }, { "type": "PAK", "filename": "..\\..\\x.pak" },
        { "type": "LUA", "filename": "Fine_P.pak" }, { "type": "PAK", "filename": "Fine_P.pak" },
    ]));
    assert_eq!(restored, 1);
    assert!(Path::new(&np::join2(&d.paks_b, "Fine_P.pak")).exists());
    assert_eq!(d.restore(json!({ "entries": [] })), 0);
}

#[test]
fn a_mod_on_through_the_registry_alone_goes_back_on_there_without_a_marker() {
    let d = disk();
    // As the switch-off left them: no markers, both mods off in the registry.
    d.make_ue4ss_mod("HandMade", false);
    d.make_ue4ss_mod("Marked", false);
    d.make_ue4ss_mod("AlreadyOff", false);
    fs::write(d.at("mods.txt"), "HandMade : 0\nMarked : 0\nAlreadyOff : 0\nKeybinds : 1\n").unwrap();

    let restored = d.restore(json!([{ "type": "UE4SS", "filename": "HandMade", "marker": false }, { "type": "UE4SS", "filename": "Marked" }]));

    assert_eq!(restored, 2);
    assert_eq!(d.registry(), "HandMade : 1\nMarked : 1\nAlreadyOff : 0\nKeybinds : 1\n");
    assert!(!Path::new(&d.at("HandMade/enabled.txt")).exists());
    assert!(Path::new(&d.at("Marked/enabled.txt")).exists());
}

#[test]
fn when_the_registry_cannot_be_written_the_marker_brings_the_mod_back_on() {
    let d = disk();
    d.make_ue4ss_mod("HandMade", false);
    fs::write(d.at("mods.txt"), "HandMade : 0\n").unwrap();
    let g = fault::set(|op, _, to| (op == Op::Rename && to.is_some_and(|t| t.ends_with("\\mods.txt"))).then(|| fault::os(5)).flatten());
    let restored = d.restore(json!([{ "type": "UE4SS", "filename": "HandMade", "marker": false }]));
    drop(g);
    assert_eq!(restored, 1);
    // Still "HandMade : 0" in the file, so without the marker it would have stayed off.
    assert_eq!(d.registry(), "HandMade : 0\n");
    assert!(Path::new(&d.at("HandMade/enabled.txt")).exists());
}

#[test]
fn a_mod_on_through_mods_json_alone_goes_back_on_there_too() {
    let d = disk();
    d.make_ue4ss_mod("HandMade", false);
    let json_file = d.at("mods.json");
    fs::write(&json_file, json!([{ "mod_name": "HandMade", "mod_enabled": false }, { "mod_name": "Keybinds", "mod_enabled": true }]).to_string()).unwrap();
    d.restore(json!([{ "type": "UE4SS", "filename": "HandMade", "marker": false }]));
    let list: Value = serde_json::from_str(&fs::read_to_string(&json_file).unwrap()).unwrap();
    assert_eq!(list[0], json!({ "mod_name": "HandMade", "mod_enabled": true }));
}

#[test]
fn a_mod_that_cannot_be_put_back_is_logged_and_the_rest_still_are() {
    let d = disk();
    fs::write(np::join2(&d.paks_a, "Locked_P.pak.disabled"), "x").unwrap();
    fs::write(np::join2(&d.paks_a, "Free_P.pak.disabled"), "x").unwrap();
    let g = fault::set(|op, from, _| (op == Op::Rename && from.ends_with("Locked_P.pak.disabled")).then(|| fault::os(32)).flatten());
    let restored = d.restore(json!([{ "type": "PAK", "filename": "Locked_P.pak" }, { "type": "PAK", "filename": "Free_P.pak" }]));
    drop(g);
    assert_eq!(restored, 1);
    assert!(Path::new(&np::join2(&d.paks_a, "Free_P.pak")).exists());
    assert!(log_text(&d.t).contains("Vanilla restore: could not re-enable Locked_P.pak: EBUSY"));
}
