//! Port of ipc/game.ts: the game folder (found, set by hand), launching the
//! game, whether it runs, and putting back the mods an older build's vanilla
//! launch switched off.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::lenient::{js_number, truthy};
use crate::logger::Logger;
use crate::mods_registry::{is_ue4ss_mod_enabled, set_ue4ss_mod_enabled, sync_ue4ss_mod_registry};
use crate::node_path as np;
use crate::path_safety::assert_safe_segment;
use crate::types::GameVersionInfo;
use crate::{mods_scan, process, steam};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// Where an older build left the mods its vanilla launch switched off.
const VANILLA_RESTORE_KEY: &str = "vanillaLaunchRestore";
/// While the game is not running, a pending set is only put back after this
/// long: a slow Steam start must not get its mods handed back mid-startup.
/// The game exiting puts it back at once.
const VANILLA_RESTORE_GRACE_MS: f64 = 2.0 * 60.0 * 1000.0;
/// How often the window's game-running check runs while it can be seen.
pub const RUNNING_POLL_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct State {
    vanilla_restore_in_flight: AtomicBool,
}

// --- the game folder ---------------------------------------------------------------

/// `game:detect-path`: the stored folder while it is there, else the one in a
/// Steam library (then stored).
pub fn detect_path(core: &Core) -> Result<Option<String>> {
    if let Some(cached) = core.game_path() {
        if Path::new(&cached).exists() {
            return Ok(Some(cached));
        }
    }
    let Some(detected) = steam::detect_game_path(core) else {
        return Ok(None);
    };
    core.config.set("gamePath", json!(detected))?;
    core.log.info(format!("Game path detected: {detected}"));
    Ok(Some(detected))
}

/// What `game:set-path` made of the folder it was given.
#[derive(Debug, Clone, PartialEq)]
pub enum SetPath {
    Valid,
    /// `path-not-found`
    PathNotFound,
    /// `not-game-folder`
    NotGameFolder,
    /// `select-subfolder`: one level off; the game folder is this one.
    SelectSubfolder(String),
}

/// `game:set-path`. The game's folder is known by the game's content in it
/// ([`steam::is_game_folder`]). "It has an exe" used to be enough, which
/// nearly any folder passes: with a downloads folder set as the game, mods
/// were installed into it (and reported as installed) and Launch started
/// whatever exe sat there.
pub fn set_path(core: &Core, game_path: &str) -> Result<SetPath> {
    if game_path.is_empty() {
        return Ok(SetPath::PathNotFound);
    }
    // No UNC / network paths (\\host\share, //host/share): the game folder is
    // where every install extracts to and where Launch starts the exe from.
    let b = game_path.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/') {
        return Ok(SetPath::NotGameFolder);
    }
    if !Path::new(game_path).exists() {
        return Ok(SetPath::PathNotFound);
    }
    if !steam::is_game_folder(game_path) {
        // One level off is a common slip: the folder above the game
        // (steamapps/common) or one inside it (the inner HumanitZ folder,
        // Paks, ~mods). The window is pointed at the game folder itself.
        let sub = np::join2(game_path, "HumanitZ");
        if steam::is_game_folder(&sub) {
            return Ok(SetPath::SelectSubfolder(sub));
        }
        let mut above = np::dirname(&np::resolve1(game_path));
        for _ in 0..6 {
            if steam::is_game_folder(&above) {
                return Ok(SetPath::SelectSubfolder(above));
            }
            let next = np::dirname(&above);
            if next == above {
                break;
            }
            above = next;
        }
        return Ok(SetPath::NotGameFolder);
    }
    core.config.set("gamePath", json!(game_path))?;
    core.log.info(format!("Game path set manually: {game_path}"));
    Ok(SetPath::Valid)
}

/// `game:get-paks-path`.
pub fn paks_path(core: &Core) -> Option<String> {
    steam::paks_path(&core.game_path()?)
}

/// `game:get-version-cached`.
pub fn version_cached(core: &Core) -> Option<GameVersionInfo> {
    steam::game_version_cached(core)
}

/// `game:get-version`.
pub fn version(core: &Core) -> Option<GameVersionInfo> {
    steam::game_version(core, &core.game_path()?)
}

/// `game:is-running`.
pub fn is_running(core: &Core) -> bool {
    process::is_game_running(core)
}

// --- launching ---------------------------------------------------------------------

/// `game:launch`.
pub fn launch(core: &Core) -> Result<bool> {
    let game_path = core.game_path().ok_or_else(|| Error::msg("Game path not set"))?;
    launch_game(core, &game_path)
}

/// A Steam copy starts through Steam: HumanitZ has no steam_appid.txt, so its
/// exe started directly bypasses Steam, the Steam API can't come up with the
/// right app id and hosting a multiplayer game fails ("Could not bind local
/// address"). Any other copy: its exe, directly, and a failure to start it is
/// an error rather than a pretend success. Ok(false): the exe needs
/// administrator rights, and the player said no when Windows asked for them.
fn launch_game(core: &Core, game_path: &str) -> Result<bool> {
    if steam::is_steam_game(core, game_path) {
        core.sys.open_external(&format!("steam://rungameid/{}", steam::HUMANITZ_APP_ID))?;
        core.log.info("Game launched via Steam");
        return Ok(true);
    }
    let exe = steam::game_exe(game_path).ok_or_else(|| Error::msg("Game executable not found"))?;
    let started = match core.sys.spawn_detached(&exe, &[], Some(game_path)) {
        // EACCES: the exe is set to run as administrator. A program without
        // those rights can't start it, a double click on it can: Windows asks.
        Err(err) if err.code == Some("EACCES") => {
            core.log.info(format!("The game needs administrator rights, so Windows asks for them ({})", err.message));
            core.sys.start_from_shell(&exe, game_path)
        }
        other => other.map(|()| true),
    };
    match &started {
        Ok(true) => core.log.info(format!("Game launched (direct fallback): {exe}")),
        Ok(false) => core.log.info("Game not launched: the administrator rights were refused"),
        Err(err) => core.log.error(format!("Game launch (direct fallback) failed: {}", err.message)),
    }
    started
}

// --- vanilla launch: a set an older build left pending ------------------------------
//
// Vanilla launch (every mod switched off, the game started clean, the mods
// switched back on once it exits) is gone: nothing here switches mods off or
// writes the pending set any more. What stays is the way back: an older build
// may have left its list of switched-off mods in the settings file, and those
// mods still have to come back on.

/// Re-enable the listed mods on disk, each entry on its own (no hybrid
/// cascade: the build that wrote the list put both halves of a pair on it).
/// `entries` is read back from the settings file, so each one is re-checked;
/// a mod that fails is logged and skipped, so one locked file can't stop the
/// rest. Returns how many came back.
pub fn restore_mods_on_disk(log: &Logger, paks_paths: &[String], ue4ss_mods_path: Option<&str>, entries: &Value) -> usize {
    let mut restored = 0;
    for entry in entries.as_array().into_iter().flatten() {
        let Some(filename) = entry.get("filename").and_then(Value::as_str) else {
            continue;
        };
        if assert_safe_segment("filename", filename).is_err() {
            continue;
        }
        let back = (|| -> Result<bool> {
            match entry.get("type").and_then(Value::as_str) {
                Some("PAK") => {
                    for pp in paks_paths {
                        let from = np::join2(pp, &format!("{filename}.disabled"));
                        if Path::new(&from).exists() {
                            fsx::rename(&from, &np::join2(pp, filename))?;
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
                Some("UE4SS") => {
                    let Some(mods) = ue4ss_mods_path else {
                        return Ok(false);
                    };
                    if !Path::new(&np::join2(mods, filename)).exists() {
                        return Ok(false);
                    }
                    // A mod that was on through the registry alone goes back on
                    // there, without a marker it never had.
                    let registry_only = entry.get("marker") == Some(&Value::Bool(false));
                    if registry_only {
                        sync_ue4ss_mod_registry(mods, filename, true, log);
                    }
                    // The registry could not be written (read-only, open
                    // elsewhere): the marker brings the mod back on all the same.
                    if !registry_only || !is_ue4ss_mod_enabled(mods, filename, None) {
                        set_ue4ss_mod_enabled(mods, filename, true, log)?;
                    }
                    Ok(true)
                }
                _ => Ok(false),
            }
        })();
        match back {
            Ok(true) => restored += 1,
            Ok(false) => {}
            Err(err) => log.warn(format!("Vanilla restore: could not re-enable {filename}: {}", err.message)),
        }
    }
    restored
}

/// The pending set, when there is one with entries.
fn pending_vanilla_set(core: &Core) -> Option<Value> {
    let pending = core.config.get_raw(VANILLA_RESTORE_KEY)?;
    let has_entries = pending.get("entries").and_then(Value::as_array).is_some_and(|e| !e.is_empty());
    (truthy(&pending) && has_entries).then_some(pending)
}

/// Whether an older build's vanilla launch left mods waiting to come back on.
pub fn vanilla_restore_pending(core: &Core) -> bool {
    pending_vanilla_set(core).is_some()
}

/// Puts a pending set back: at once when the game has just exited (`force`),
/// otherwise once the grace period is over (a launch that failed, or HZMM
/// restarted while the set was pending).
fn maybe_restore_vanilla(core: &Core, force: bool) {
    let in_flight = &core.state.game.vanilla_restore_in_flight;
    if in_flight.load(Ordering::SeqCst) {
        return;
    }
    let Some(pending) = pending_vanilla_set(core) else {
        return;
    };
    let at = pending.get("at").filter(|v| truthy(v)).map_or(0.0, js_number);
    if !force && fsx::now_ms() as f64 - at < VANILLA_RESTORE_GRACE_MS {
        return;
    }
    let Some(game_path) = core.game_path() else {
        return;
    };
    if in_flight.swap(true, Ordering::SeqCst) {
        return;
    }
    let done = core.with_mod_write(|| -> Result<usize> {
        let paks = steam::all_paks_paths(&game_path);
        let ue4ss = steam::ue4ss_mods_path(&game_path);
        let restored = restore_mods_on_disk(&core.log, &paks, ue4ss.as_deref(), &pending["entries"]);
        core.config.set(VANILLA_RESTORE_KEY, Value::Null)?;
        mods_scan::invalidate_cache(core);
        Ok(restored)
    });
    match done {
        Ok(restored) => {
            core.log.info(format!("Vanilla launch: restored {restored} mods"));
            core.emit(CoreEvent::VanillaRestored { restored });
            core.emit(CoreEvent::ModsUpdated);
        }
        Err(err) => core.log.warn(format!("Vanilla restore failed: {}", err.message)),
    }
    in_flight.store(false, Ordering::SeqCst);
}

// --- whether the game runs, for the window ------------------------------------------

/// The timer checks only while someone can see the answer: the window shown
/// and not minimized. In the tray or on the taskbar it skips, unless a
/// vanilla-launch set waits for the game to exit.
pub fn should_poll_game_running(visible: bool, minimized: bool, vanilla_restore_pending: bool) -> bool {
    vanilla_restore_pending || (visible && !minimized)
}

/// Game-running detection for one window (TS startGameRunningPolling). The
/// window's owner runs [`RunningPoller::tick`] every
/// [`RUNNING_POLL_INTERVAL`] and calls [`RunningPoller::check`] once at
/// start. A window rebuilt from the tray gets a new poller. Pushes
/// `game:running` only when the answer changes, and re-asserts it when the
/// window is shown again, so reopening from the tray is never stale.
#[derive(Default)]
pub struct RunningPoller {
    last: Mutex<Option<bool>>,
}

impl RunningPoller {
    /// One check (TS pushRunning). Once the game is not running, a pending
    /// vanilla-launch set is put back: at once on the running → exited
    /// change, otherwise after the grace period. That runs even when nothing
    /// changed, so a steady "not running" keeps trying until the grace is over.
    pub fn check(&self, core: &Core) {
        let running = process::is_game_running(core);
        let was = {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            let was = *last;
            if was != Some(running) {
                *last = Some(running);
                core.emit(CoreEvent::GameRunning(running));
            }
            was
        };
        if !running {
            maybe_restore_vanilla(core, was == Some(true));
        }
    }

    /// The timer: checks only while [`should_poll_game_running`] says so.
    pub fn tick(&self, core: &Core, visible: bool, minimized: bool) {
        if should_poll_game_running(visible, minimized, vanilla_restore_pending(core)) {
            self.check(core);
        }
    }

    /// The window was shown again: the last known answer at once, then a
    /// fresh check (the timer skipped while the window was away).
    pub fn window_shown(&self, core: &Core) {
        let last = *self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(running) = last {
            core.emit(CoreEvent::GameRunning(running));
        }
        self.check(core);
    }

    /// Restored from the taskbar: check now, not at the next tick.
    pub fn window_restored(&self, core: &Core) {
        self.check(core);
    }
}

#[cfg(test)]
#[path = "game_tests.rs"]
mod tests;
