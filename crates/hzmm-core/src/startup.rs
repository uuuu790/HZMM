//! main/index.ts, the parts below the window: what runs once at launch
//! before the window opens, and the login item (Settings → start with
//! Windows). The window, tray, single-instance lock and the startup failure
//! dialogs are the app's.

use crate::app_update;
use crate::ctx::Core;
use crate::error::Result;
use crate::mods_download;
use crate::mods_install;
use crate::nxm;
use crate::path_safety::is_real_path_within;
use crate::sys::Hive;
use serde_json::Value;

/// Electron named its login item after the app's user model id; 2.x keeps
/// the name so it finds (and replaces) the entry 1.x wrote.
pub const APP_USER_MODEL_ID: &str = "com.hzmm.mod-manager";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/// Task Manager's Startup tab records "Disabled" here.
const APPROVED_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

fn exe(core: &Core) -> String {
    core.dirs.exe_path.to_string_lossy().into_owned()
}

/// The entry Electron wrote (and 2.x writes) is the bare path; the path in
/// another case, or in quotes, starts this exe all the same.
fn names_this_exe(core: &Core, entry: &str) -> bool {
    let exe = exe(core);
    entry.eq_ignore_ascii_case(&exe) || entry.eq_ignore_ascii_case(&format!("\"{exe}\""))
}

/// `app:get-auto-start`: the login item starts this exe. As Electron's
/// openAtLogin, a "Disabled" from Task Manager is not looked at.
pub fn auto_start_enabled(core: &Core) -> bool {
    core.sys.reg_get_string(Hive::CurrentUser, RUN_KEY, APP_USER_MODEL_ID).is_some_and(|v| names_this_exe(core, &v))
}

/// What Electron's app.setLoginItemSettings({ openAtLogin, path }) did on
/// Windows: on writes the Run entry, the bare path, and clears a "Disabled"
/// from Task Manager; off removes both.
fn set_login_item(core: &Core, on: bool) -> Result<()> {
    let approved = core.sys.reg_delete_value(Hive::CurrentUser, APPROVED_KEY, APP_USER_MODEL_ID);
    let written = if on {
        core.sys.reg_set_string(Hive::CurrentUser, RUN_KEY, APP_USER_MODEL_ID, &exe(core))
    } else {
        core.sys.reg_delete_value(Hive::CurrentUser, RUN_KEY, APP_USER_MODEL_ID)
    };
    written.and(approved)
}

/// `app:set-auto-start`. The choice is stored as well, so a launch can
/// re-point the entry when the exe moved.
pub fn set_auto_start(core: &Core, on: bool) -> Result<()> {
    if let Err(e) = set_login_item(core, on) {
        core.log.warn(format!("Auto-start: turning it {} failed: {}", if on { "on" } else { "off" }, e.message));
    }
    core.config.set("autoStart", Value::Bool(on))
}

/// The login item follows a portable exe that moved: every launch turns it
/// on again as 1.x did, which also clears a "Disabled" from Task Manager.
/// Configs from before the choice was stored count as on while the entry
/// names this exe.
fn repoint_auto_start(core: &Core) {
    let on = match core.config.get_raw("autoStart") {
        Some(Value::Bool(b)) => b,
        None | Some(Value::Null) => auto_start_enabled(core),
        Some(_) => false,
    };
    if on {
        if let Err(e) = set_login_item(core, true) {
            core.log.warn(format!("Auto-start: re-pointing it failed: {}", e.message));
        }
    }
}

/// This exe lies in the Temp folder: HZMM was opened right inside its zip,
/// which Windows unpacks there first. An update then replaces only that copy,
/// and the next start from the zip is the old version again. A Temp folder
/// that holds the player's own folder is not one: with TEMP unset, Windows
/// gives the profile folder for it.
pub fn runs_from_temp(core: &Core) -> bool {
    let temp = core.dirs.temp_dir.to_string_lossy();
    is_real_path_within(&temp, &exe(core)) && !is_real_path_within(&temp, &core.dirs.home_dir.to_string_lossy())
}

/// What index.ts did at app-ready before opening the window, in its order:
/// the previous version's update leftovers, the login item and the nxm
/// registration re-pointed at this exe, and the temp / rollback folders a
/// crash left. The app then starts github_release::prefetch_latest_release
/// in the background (the UE4SS card reads it once the window is up).
pub fn on_launch(core: &Core) {
    app_update::cleanup_leftovers(core);
    repoint_auto_start(core);
    nxm::ensure_registration(core);
    mods_download::cleanup_stale_download_temp(core);
    mods_install::cleanup_stale_rollback(core);
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
