//! hooks/useUpdateHandlers.js: HZMM's own update (check, download, install).
//!
//! useUpdateFailureNotice has no counterpart: the 1.x updater.bat could fail
//! after the app quit and restart the old version with a note; core's install
//! swaps the exe while the app is still open, so a failure comes back here as
//! the install's error.

use crate::bridge::{call, call_untracked};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::types::UpdateCheckInfo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    Available,
    Latest,
    Downloading,
    Ready,
}

pub static APP_VERSION: GlobalSignal<String> = Signal::global(String::new);
pub static UPDATE_STATE: GlobalSignal<UpdateState> = Signal::global(|| UpdateState::Idle);
pub static UPDATE_INFO: GlobalSignal<Option<UpdateCheckInfo>> = Signal::global(|| None);
pub static UPDATE_PROGRESS: GlobalSignal<i32> = Signal::global(|| 0);
/// The full-window "Updating…" overlay.
pub static IS_UPDATING: GlobalSignal<bool> = Signal::global(|| false);
pub static UPDATE_ERROR: GlobalSignal<Option<String>> = Signal::global(|| None);

pub fn handle_check_update() {
    *UPDATE_ERROR.write() = None;
    *UPDATE_STATE.write() = UpdateState::Checking;
    spawn_forever(async {
        // Only asks GitHub: quitting doesn't wait for it.
        let result = call_untracked(hzmm_core::app_update::check).await;
        // A failed check (offline, rate limit) is not "up to date": back to
        // idle so the Check button is offered again.
        if let Some(error) = result.error.clone() {
            *UPDATE_ERROR.write() = Some(error);
            *UPDATE_STATE.write() = UpdateState::Idle;
        } else if result.has_update {
            *UPDATE_INFO.write() = Some(result);
            *UPDATE_STATE.write() = UpdateState::Available;
        } else {
            *UPDATE_STATE.write() = UpdateState::Latest;
        }
    });
}

/// app-update:progress pushes (only sent while downloading).
pub fn on_progress(percent: i32) {
    *UPDATE_PROGRESS.write() = percent;
}

pub fn handle_download_update() {
    *UPDATE_ERROR.write() = None;
    *UPDATE_STATE.write() = UpdateState::Downloading;
    *UPDATE_PROGRESS.write() = 0;
    spawn_forever(async {
        // Quitting doesn't wait for it, and it stops at the closed gate: a
        // download cut short is never installed (install checks the file
        // again).
        match call_untracked(hzmm_core::app_update::download).await {
            Ok(_) => *UPDATE_STATE.write() = UpdateState::Ready,
            Err(e) => {
                *UPDATE_ERROR.write() = Some(if e.message.is_empty() { "Update download failed".into() } else { e.message });
                *UPDATE_STATE.write() = UpdateState::Available;
            }
        }
    });
}

/// Puts the new version in place and starts it; this one then quits. On a
/// failure the current version is at the exe's path as before and the
/// player can try again, unless the error is UPDATE_RESTORE_FAILED or
/// UPDATE_START_FAILED_IN_PLACE: its message says where the current version
/// is now, and another try gives the same message until the player has dealt
/// with that.
pub fn handle_install_update() {
    *UPDATE_ERROR.write() = None;
    *IS_UPDATING.write() = true;
    spawn_forever(async {
        match call(hzmm_core::app_update::install).await {
            Ok(()) => {
                tokio::time::sleep(hzmm_core::app_update::QUIT_DELAY).await;
                crate::shell::quit();
            }
            Err(e) => {
                let message = if e.message.is_empty() { "Update install failed".to_string() } else { e.message };
                // A download that went missing (quarantined by antivirus) or
                // failed re-verification can never install: offer Download again.
                let lower = message.to_lowercase();
                let needs_download = lower.contains("update file not found") || lower.contains("re-verification");
                *IS_UPDATING.write() = false;
                *UPDATE_STATE.write() =
                    if needs_download && UPDATE_INFO.peek().is_some() { UpdateState::Available } else { UpdateState::Ready };
                *UPDATE_ERROR.write() = Some(message);
            }
        }
    });
}

/// app-update:install-failed pushes.
pub fn on_install_failed(message: String) {
    *IS_UPDATING.write() = false;
    *UPDATE_STATE.write() = UpdateState::Ready;
    *UPDATE_ERROR.write() = Some(if message.is_empty() { "Update install failed".into() } else { message });
}

pub async fn init_version() {
    *APP_VERSION.write() = crate::bridge::core().app_version.clone();
}
