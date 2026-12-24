//! ipc/app-update.ts — HZMM's own update, from the check to the new version
//! running.
//!
//! The TS handed the swap to a batch file that waited for the app to quit.
//! Here the running exe is renamed aside (Windows allows that for a running
//! program, not overwriting it) and the verified new one takes its name, so
//! every failure is known, and undone, while the app is still open. The
//! exe's path is never left empty while something can fill it: the current
//! version renamed home, else the new one renamed in, else a copy of the
//! current one (a new version that has just failed to start comes last);
//! when the current version can't be put back, the player is told where it
//! is. The new version is started with [`UPDATED_FROM_FLAG`] and this
//! process id, waits for this one to exit, and clears the old file away at
//! its startup.

use crate::app_updater::{check_for_update, compute_file_hash, download_update, update_dest_path, verified_update};
use crate::ctx::Core;
use crate::error::{io_code, Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::node_path as np;
use crate::types::UpdateCheckInfo;
use regex::Regex;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// The new version is started with this and the previous one's process id.
pub const UPDATED_FROM_FLAG: &str = "--hzmm-updated-from";
/// After a good install: just long enough for its answer to reach the window.
pub const QUIT_DELAY: Duration = Duration::from_millis(200);
/// How long a new version waits for the previous one to exit.
pub const PREVIOUS_EXIT_WAIT: Duration = Duration::from_secs(30);
/// Staged copies and the old updater's files are cleared once this old; an
/// attempt still under way never is.
const LEFTOVER_AGE: Duration = Duration::from_secs(10 * 60);
/// A file just written or renamed may be held a while (antivirus scanning
/// it): each rename of the swap is tried once a second, 11 times, as 1.x's
/// updater.bat tried its move.
const SWAP_ATTEMPTS: u32 = 11;
const SWAP_RETRY_DELAY: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 1000 });

#[derive(Default)]
pub struct State {
    /// Double-click protection; a good install keeps it set (the app quits).
    install_in_flight: AtomicBool,
    /// The answer of an install that could not put the current version back:
    /// given again, with nothing tried, while things stay as it left them.
    left_aside: Mutex<Option<LeftAside>>,
}

/// An install that could not put the current version back at the exe's path.
struct LeftAside {
    /// Its answer, which ends with where the current version is.
    message: String,
    /// Where the current version is.
    old: String,
    /// The new version, which did not start, is at the exe's path; else
    /// nothing is.
    new_in_place: bool,
}

impl LeftAside {
    /// The exe's path is still empty, or the current version still aside
    /// with the new one in its place (another swap would put the new version
    /// where the current one is expected).
    fn stands(&self, exe: &str) -> bool {
        if self.new_in_place {
            fsx::exists(&self.old)
        } else {
            !fsx::exists(exe)
        }
    }
}

/// `app-update:check`; a failure comes back in `error`, never as an Err.
pub fn check(core: &Core) -> UpdateCheckInfo {
    check_for_update(core).unwrap_or_else(|e| {
        core.log.error(format!("Update check failed: {}", e.message));
        UpdateCheckInfo { current_version: core.app_version.clone(), error: Some(e.message), ..Default::default() }
    })
}

/// `app-update:download`. The release is looked up again here: what the
/// window shows of it is never trusted for the download. Progress goes out
/// as AppUpdateProgress.
pub fn download(core: &Core) -> Result<String> {
    let run = || -> Result<String> {
        let release = check_for_update(core)?;
        let url = release.download_url.filter(|_| release.has_update).ok_or_else(|| Error::msg("No update available"))?;
        let progress = |p: i32| core.emit(CoreEvent::AppUpdateProgress(p));
        download_update(core, &url, release.expected_hash.as_deref(), Some(&progress))
    };
    run().inspect_err(|e| core.log.error(format!("Update download failed: {}", e.message)))
}

fn rename_retrying(from: &str, to: &str) -> Result<()> {
    let mut attempt = 1;
    loop {
        match fsx::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < SWAP_ATTEMPTS && matches!(io_code(&e), Some("EBUSY" | "EPERM" | "EACCES")) => {
                attempt += 1;
                std::thread::sleep(SWAP_RETRY_DELAY);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// What fills the exe's path again after a swap that did not go through.
#[derive(Debug, PartialEq, Clone, Copy)]
enum PutBack {
    /// The current version, renamed home.
    Current,
    /// The new version, renamed in after all.
    New,
    /// A copy of the current version; its file waits aside for the startup
    /// cleanup.
    CurrentCopy,
}

/// After the new version could not take the exe's name: it has not been
/// tried yet, so it may still take it before a copy is made.
const AFTER_SWAP_FAILED: [PutBack; 3] = [PutBack::Current, PutBack::New, PutBack::CurrentCopy];
/// After the new version failed to start: it goes back in only when the
/// current one can't, not even as a copy.
const AFTER_START_FAILED: [PutBack; 3] = [PutBack::Current, PutBack::CurrentCopy, PutBack::New];

/// Fills the exe's path again, deleting neither version on the way: each way
/// in `order` is tried until one works. None when the path stays empty.
fn put_back(core: &Core, exe: &str, old: &str, staged: &str, order: &[PutBack]) -> Option<PutBack> {
    for &way in order {
        let tried = match way {
            PutBack::Current => rename_retrying(old, exe),
            PutBack::New => rename_retrying(staged, exe),
            PutBack::CurrentCopy => fsx::copy(old, exe).map_err(|e| {
                // A copy that broke off halfway would only stand in the way.
                let _ = fs::remove_file(exe);
                Error::from(e)
            }),
        };
        match tried {
            Ok(()) => {
                if way == PutBack::CurrentCopy {
                    core.log.info(format!("Update: a copy of the current version is back at {exe}"));
                }
                return Some(way);
            }
            Err(e) => core.log.error(match way {
                PutBack::Current => format!("Update: could not put the current version back from {old}: {}", e.message),
                PutBack::New => format!("Update: could not put the new version in from {staged}: {}", e.message),
                PutBack::CurrentCopy => format!("Update: could not copy the current version back: {}", e.message),
            }),
        }
    }
    None
}

/// The current version could not be put back. The message ends with where it
/// now is, in quotes (a Windows path holds none), for the window's sentence;
/// another install gives it again while things stay as they are.
fn left_aside(core: &Core, old: &str, message: String, new_in_place: bool) -> Error {
    let left = LeftAside { message: message.clone(), old: old.to_string(), new_in_place };
    *core.state.update_install.left_aside.lock().unwrap_or_else(|e| e.into_inner()) = Some(left);
    Error::msg(message)
}

/// No version could be put back: the exe's path is empty.
fn left_empty(core: &Core, old: &str, what: &str) -> Error {
    let message = format!("UPDATE_RESTORE_FAILED: {what}, and the current version could not be put back; it is now \"{old}\"");
    left_aside(core, old, message, false)
}

/// The new version, which did not start, stays at the exe's path.
fn left_new_in_place(core: &Core, old: &str, what: &str) -> Error {
    let message = format!(
        "UPDATE_START_FAILED_IN_PLACE: {what}; the new version stays in place, and the current version is now \"{old}\""
    );
    left_aside(core, old, message, true)
}

/// `app-update:install`: puts the verified download in place of the running
/// exe and starts it. Ok means this app should quit now (after QUIT_DELAY);
/// on Err the exe is as it was and the player can try again, unless the
/// error is UPDATE_RESTORE_FAILED or UPDATE_START_FAILED_IN_PLACE: it says
/// where the current version is, and another try gives it again until the
/// player has dealt with that.
pub fn install(core: &Core) -> Result<()> {
    let state = &core.state.update_install;
    if state.install_in_flight.swap(true, Ordering::SeqCst) {
        return Err(Error::msg("Update install already in progress"));
    }
    install_verified(core).inspect_err(|e| {
        state.install_in_flight.store(false, Ordering::SeqCst);
        // The window only shows the error; this keeps it in hzmm.log for a report.
        core.log.error(format!("Update install failed: {}", e.message));
    })
}

fn install_verified(core: &Core) -> Result<()> {
    let exe = core.dirs.exe_path.to_string_lossy().into_owned();
    {
        let mut told = core.state.update_install.left_aside.lock().unwrap_or_else(|e| e.into_inner());
        // Until the player has dealt with where the last try left the
        // current version, nothing is tried.
        if let Some(left) = told.as_ref().filter(|left| left.stands(&exe)) {
            return Err(Error::msg(left.message.clone()));
        }
        *told = None;
    }
    let new_exe = update_dest_path(core);
    if !fsx::exists(&new_exe) {
        return Err(Error::msg("Update file not found. Please download first."));
    }
    // download and install are separate calls and the download sits in a
    // folder the player can write to: check it is still what was verified.
    let verified = verified_update(core);
    let actual = compute_file_hash(&new_exe)?;
    let Some(verified) = verified.filter(|v| v.path == new_exe && v.hash == actual) else {
        let _ = fs::remove_file(&new_exe);
        return Err(Error::msg("Update file failed re-verification. Please download the update again."));
    };

    let id = hex::encode(rand::random::<[u8; 8]>());
    let staged = format!("{exe}.{id}.hzmm-new");
    let old = format!("{exe}.{id}.hzmm-old");

    // The new version goes beside the exe first, while nothing is moved yet: a
    // folder that takes no new file shows here. It is this copy that becomes
    // the exe, so it has to be the bytes that were verified. Stamped with now
    // so the startup cleanup sees how old it really is.
    let placed = fsx::copy(&new_exe, &staged).map_err(Error::from).and_then(|()| {
        let _ = filetime::set_file_mtime(&staged, filetime::FileTime::now());
        if compute_file_hash(&staged)? == verified.hash {
            Ok(())
        } else {
            Err(Error::msg("the copy does not match the verified download"))
        }
    });
    if let Err(e) = placed {
        let _ = fs::remove_file(&staged);
        return Err(Error::msg(format!(
            "UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: {}",
            e.message
        )));
    }

    if let Err(e) = rename_retrying(&exe, &old) {
        let _ = fs::remove_file(&staged);
        return Err(Error::msg(format!("UPDATE_EXE_NOT_WRITABLE: Cannot move the current executable aside: {}", e.message)));
    }
    if let Err(e) = rename_retrying(&staged, &exe) {
        let failed = format!("Could not put the new version in place: {}", e.message);
        match put_back(core, &exe, &old, &staged, &AFTER_SWAP_FAILED) {
            // The swap went through after all: on to starting it.
            Some(PutBack::New) => core.log.info("Update: the new version took the executable's name on a later try"),
            Some(_) => {
                let _ = fs::remove_file(&staged);
                return Err(Error::msg(format!("UPDATE_COPY_FAILED: {failed}")));
            }
            None => return Err(left_empty(core, &old, &failed)),
        }
    }

    let args = [UPDATED_FROM_FLAG.to_string(), std::process::id().to_string()];
    if let Err(e) = core.sys.spawn_detached(&exe, &args, Some(&np::dirname(&exe))) {
        let failed = format!("Failed to start the new version: {}", e.message);
        // Back as it was: the new version to its staged name, the current one home.
        if let Err(aside) = rename_retrying(&exe, &staged) {
            core.log.error(format!("Update: could not move the new version aside again: {}", aside.message));
            if fsx::exists(&exe) {
                // It stays in place, the current version beside it, as after
                // a good install.
                return Err(left_new_in_place(core, &old, &failed));
            }
            // Gone (security software took it away, say): the current
            // version goes back in its place.
        }
        return match put_back(core, &exe, &old, &staged, &AFTER_START_FAILED) {
            Some(PutBack::New) => Err(left_new_in_place(core, &old, &failed)),
            Some(_) => {
                let _ = fs::remove_file(&staged);
                Err(Error::msg(format!("UPDATE_START_FAILED: {failed}")))
            }
            None => Err(left_empty(core, &old, &failed)),
        };
    }
    let _ = fs::remove_file(&new_exe);
    core.log.info(format!("Update installed: {exe} (the previous version goes once it has exited: {old})"));
    core.log.info("Started the new version; quitting");
    Ok(())
}

/// The previous version's process id when this one was started by its
/// update (it waits for that process to exit before taking over).
pub fn updated_from(args: &[String]) -> Option<u32> {
    let i = args.iter().position(|a| a == UPDATED_FROM_FLAG)?;
    args.get(i + 1)?.parse().ok()
}

static ATTEMPT_FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^updater-[0-9a-f]{16}\.(bat|go|ready)$").unwrap());

fn remove_file_even_read_only(path: &str) {
    if fs::remove_file(path).is_err() {
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            if fs::set_permissions(path, perms).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// `{exe name}.{16 hex}.{suffix}`, lowercased.
fn is_attempt_copy(name: &str, exe_name: &str, suffix: &str) -> bool {
    name.strip_prefix(exe_name)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_suffix(suffix))
        .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// At startup: what earlier updates left behind. The previous version's file
/// goes as soon as nothing runs it; staged copies and the files of the 1.x
/// updater (updater.bat) once they are 10 minutes old. Never fails.
pub fn cleanup_leftovers(core: &Core) {
    let cutoff = fsx::now().checked_sub(LEFTOVER_AGE);
    let old_enough = |path: &str| -> bool {
        match (fs::metadata(path).and_then(|m| m.modified()), cutoff) {
            (Ok(modified), Some(cutoff)) => modified < cutoff,
            _ => false,
        }
    };
    let sweep = |dir: &str, take: &dyn Fn(&str, &str) -> bool| {
        let Ok(names) = fsx::read_dir_names(dir) else {
            return;
        };
        for name in names {
            let path = np::join2(dir, &name);
            if take(&name.to_lowercase(), &path) {
                remove_file_even_read_only(&path);
            }
        }
    };
    let work_dir = core.config_dir_str();
    // The 1.x updater's attempt files and the fixed-name batch before them;
    // its failure record concerns a version this one replaced.
    sweep(&work_dir, &|n, path| {
        n == "update-failed.txt" || ((ATTEMPT_FILE_RE.is_match(n) || n == "updater.bat") && old_enough(path))
    });
    let exe = core.dirs.exe_path.to_string_lossy().into_owned();
    let exe_name = np::basename(&exe).to_lowercase();
    sweep(&np::dirname(&exe), &|n, path| {
        is_attempt_copy(n, &exe_name, ".hzmm-old") || (is_attempt_copy(n, &exe_name, ".hzmm-new") && old_enough(path))
    });
}

#[cfg(test)]
#[path = "app_update_tests.rs"]
mod tests;
