// The login item (index.ts app:get/set-auto-start and its launch re-point)
// and the launch sweeps, against the fake registry and a temp app folder.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::sys::System;
use crate::test_util::log_text;
use serde_json::json;
use std::fs;
use std::path::Path;

fn run_entry(t: &TestCore) -> Option<String> {
    t.sys.reg_get_string(Hive::CurrentUser, RUN_KEY, APP_USER_MODEL_ID)
}

fn set_run_entry(t: &TestCore, v: &str) {
    t.sys.reg_set_string(Hive::CurrentUser, RUN_KEY, APP_USER_MODEL_ID, v).unwrap();
}

fn approved(t: &TestCore) -> Option<String> {
    t.sys.reg_get_string(Hive::CurrentUser, APPROVED_KEY, APP_USER_MODEL_ID)
}

/// Task Manager → Startup → Disable (a binary value; the fake keeps strings).
fn disable_in_task_manager(t: &TestCore) {
    t.sys.reg_set_string(Hive::CurrentUser, APPROVED_KEY, APP_USER_MODEL_ID, "03 00 00 00").unwrap();
}

fn quoted(t: &TestCore) -> String {
    format!("\"{}\"", exe(t))
}

#[test]
fn turning_auto_start_on_and_off() {
    let t = test_core();
    assert!(!auto_start_enabled(&t));
    disable_in_task_manager(&t);

    set_auto_start(&t, true).unwrap();
    // The bare path, as Electron wrote it: 1.x reads the entry back the same.
    assert_eq!(run_entry(&t), Some(exe(&t)));
    assert_eq!(approved(&t), None, "turned on in HZMM: Task Manager's Disabled goes");
    assert!(auto_start_enabled(&t));
    assert_eq!(t.config.get_raw("autoStart"), Some(json!(true)));

    disable_in_task_manager(&t);
    set_auto_start(&t, false).unwrap();
    assert_eq!((run_entry(&t), approved(&t)), (None, None));
    assert!(!auto_start_enabled(&t));
    assert_eq!(t.config.get_raw("autoStart"), Some(json!(false)));
}

#[test]
fn the_entry_1x_wrote_counts_as_on() {
    let t = test_core();
    // Electron wrote the bare path.
    set_run_entry(&t, &exe(&t));
    assert!(auto_start_enabled(&t));
    set_run_entry(&t, &exe(&t).to_uppercase());
    assert!(auto_start_enabled(&t));
    set_run_entry(&t, &quoted(&t));
    assert!(auto_start_enabled(&t));
    set_run_entry(&t, "\"D:\\Elsewhere\\HZMM Manager.exe\"");
    assert!(!auto_start_enabled(&t));
    // Like Electron's openAtLogin, a Disabled from Task Manager is not read.
    set_run_entry(&t, &exe(&t));
    disable_in_task_manager(&t);
    assert!(auto_start_enabled(&t));
}

#[test]
fn a_failed_registry_write_still_keeps_the_choice() {
    let t = test_core();
    *t.sys.reg_write_error.lock().unwrap() = Some("Access is denied.".into());
    set_auto_start(&t, true).unwrap();
    assert_eq!(t.config.get_raw("autoStart"), Some(json!(true)));
    assert!(log_text(&t).contains("Auto-start: turning it on failed: Access is denied."));
}

#[test]
fn a_launch_points_the_login_item_at_where_the_exe_is_now() {
    let moved_from = "D:\\Old place\\HZMM Manager.exe";

    // On: re-pointed, and a Disabled from Task Manager goes, as at every 1.x
    // launch (setLoginItemSettings({ openAtLogin: true })).
    let t = test_core();
    t.config.set("autoStart", json!(true)).unwrap();
    set_run_entry(&t, moved_from);
    disable_in_task_manager(&t);
    repoint_auto_start(&t);
    assert_eq!(run_entry(&t), Some(exe(&t)));
    assert_eq!(approved(&t), None);

    // Off: not touched.
    let t = test_core();
    t.config.set("autoStart", json!(false)).unwrap();
    set_run_entry(&t, moved_from);
    disable_in_task_manager(&t);
    repoint_auto_start(&t);
    assert_eq!(run_entry(&t).as_deref(), Some(moved_from));
    assert_eq!(approved(&t).as_deref(), Some("03 00 00 00"));

    // Never chosen (configs before the choice was stored): on while the
    // entry names this exe, so it is written again, bare, and a Disabled
    // goes; nothing is stored...
    for in_quotes in [false, true] {
        let t = test_core();
        set_run_entry(&t, &if in_quotes { quoted(&t) } else { exe(&t) });
        disable_in_task_manager(&t);
        repoint_auto_start(&t);
        assert_eq!(run_entry(&t), Some(exe(&t)));
        assert_eq!(approved(&t), None);
        assert_eq!(t.config.get_raw("autoStart"), None);
    }
    // ...and another exe's entry is left alone.
    let t = test_core();
    set_run_entry(&t, moved_from);
    disable_in_task_manager(&t);
    repoint_auto_start(&t);
    assert_eq!(run_entry(&t).as_deref(), Some(moved_from));
    assert_eq!(approved(&t).as_deref(), Some("03 00 00 00"));
    // Nothing there: nothing written.
    let t = test_core();
    repoint_auto_start(&t);
    assert_eq!(run_entry(&t), None);
}

#[test]
fn a_launch_clears_what_crashes_and_updates_left() {
    let t = test_core();
    let exe_path = exe(&t);
    let app_dir = crate::node_path::dirname(&exe_path);
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(&exe_path, "HZMM").unwrap();
    let old = format!("{exe_path}.0123456789abcdef.hzmm-old");
    fs::write(&old, "previous version").unwrap();
    let config = t.config_dir_str();
    let partial = crate::pjoin!(&config, "temp", "dl_1_2_3");
    fs::create_dir_all(&partial).unwrap();
    fs::write(crate::pjoin!(&partial, "part.zip"), "half").unwrap();
    fs::write(crate::pjoin!(&config, "update-failed.txt"), "1.7.9").unwrap();
    let rollback = crate::pjoin!(&config, "install-rollback", "1700000000000");
    fs::create_dir_all(&rollback).unwrap();
    t.config.set("nxmHandlerEnabled", json!(true)).unwrap();
    t.config.set("autoStart", json!(true)).unwrap();

    on_launch(&t);

    assert!(Path::new(&exe_path).exists());
    assert!(!Path::new(&old).exists());
    assert!(!Path::new(&crate::pjoin!(&config, "temp")).exists());
    assert!(!Path::new(&crate::pjoin!(&config, "update-failed.txt")).exists());
    // A fresh rollback folder may hold a mod's only copy: kept, and logged.
    assert!(Path::new(&rollback).exists());
    assert!(log_text(&t).contains("Leftover install-rollback dir may hold recoverable mod files"));
    assert_eq!(run_entry(&t), Some(exe(&t)));
    assert!(crate::nxm::status(&t).is_default);
}

#[test]
fn only_a_copy_in_the_temp_folder_runs_from_temp() {
    let mut t = test_core();
    let root = t.root_str();
    let mut runs_at = |folder: &str| {
        let folder = crate::node_path::join2(&root, folder);
        fs::create_dir_all(&folder).unwrap();
        let exe = crate::node_path::join2(&folder, "HZMM Manager.exe");
        fs::write(&exe, "HZMM").unwrap();
        t.core.dirs.exe_path = exe.into();
        runs_from_temp(&t)
    };
    assert!(!runs_at("app"));
    assert!(!runs_at("home\\Desktop"));
    assert!(!runs_at("temporary"));
    // As Explorer, WinRAR and 7-Zip unpack a program opened inside a zip.
    assert!(runs_at("temp\\Temp1_HZMM Manager v2.0.2.zip"));
    assert!(runs_at("temp\\Rar$EXa7012.4581"));
    assert!(runs_at("TEMP\\7zO0C4D1B2A"));

    // TEMP by another way to the same folder (a short name, a junction).
    let link = crate::node_path::join2(&root, "linked");
    crate::test_util::make_junction(&link, &crate::node_path::join2(&root, "temp"));
    t.core.dirs.temp_dir = link.into();
    assert!(runs_from_temp(&t));

    // TEMP unset: Windows names the profile folder, with the Desktop in it.
    t.core.dirs.temp_dir = t.dirs.home_dir.clone();
    t.core.dirs.exe_path = t.dirs.home_dir.join("Desktop").join("HZMM Manager.exe");
    assert!(!runs_from_temp(&t));
}
