//! hooks/useBackupHandlers.js: save backups (the world picker, back up,
//! restore, delete).

use crate::bridge::call;
use crate::hooks::confirm::{show_confirm, ConfirmVariant};
use crate::hooks::game::IS_GAME_RUNNING;
use crate::hooks::toast::{add_toast, add_toast_with, ToastKind};
use crate::state::{report_toast_options, t};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::saves::WorldInfo;
use hzmm_core::types::BackupInfo;

pub static BACKUPS: GlobalSignal<Vec<BackupInfo>> = Signal::global(Vec::new);
pub static BACKUP_LOADING: GlobalSignal<bool> = Signal::global(|| false);
pub static WORLD_SELECT_OPEN: GlobalSignal<bool> = Signal::global(|| false);
pub static WORLD_SELECT_LOADING: GlobalSignal<bool> = Signal::global(|| false);
pub static AVAILABLE_WORLDS: GlobalSignal<Vec<WorldInfo>> = Signal::global(Vec::new);

/// A failed backup or restore: what failed and why, with "Report this problem".
fn failure_toast(what: &str, reason: &str) {
    let text = if !what.is_empty() && !reason.is_empty() {
        format!("{what}: {reason}")
    } else if what.is_empty() {
        reason.to_string()
    } else {
        what.to_string()
    };
    add_toast_with(text.clone(), ToastKind::Error, report_toast_options(text));
}

async fn reload_list() {
    *BACKUPS.write() = call(hzmm_core::saves::list_backups).await;
}

/// Something outside this module made or pruned backups (the auto-backup
/// before a profile apply): the list reads again.
pub fn notify_backups_changed() {
    spawn_forever(reload_list());
}

/// Back up: the world picker, with the worlds on disk.
pub fn handle_backup() {
    *WORLD_SELECT_LOADING.write() = true;
    *WORLD_SELECT_OPEN.write() = true;
    spawn_forever(async {
        *AVAILABLE_WORLDS.write() = call(hzmm_core::saves::list_worlds).await;
        *WORLD_SELECT_LOADING.write() = false;
    });
}

pub fn handle_confirm_backup(world_names: Vec<String>) {
    *WORLD_SELECT_OPEN.write() = false;
    if world_names.is_empty() {
        return;
    }
    *BACKUP_LOADING.write() = true;
    spawn_forever(async move {
        let t = t();
        match call(move |c| hzmm_core::saves::backup(c, &world_names)).await {
            Ok(_) => {
                add_toast(t.toastBackupSuccess, ToastKind::Success);
                reload_list().await;
            }
            Err(e) => failure_toast(t.toastBackupFailed, &e.message),
        }
        *BACKUP_LOADING.write() = false;
    });
}

pub fn handle_restore_backup(backup_path: String) {
    let t = t();
    // A world the game has loaded is saved again from its memory, over what a
    // restore put there.
    let (title, desc) = if *IS_GAME_RUNNING.peek() {
        (t.gameRunningWarning, format!("{}\n\n{}", t.restoreGameRunningDesc, t.confirmRestoreDesc))
    } else {
        (t.confirmRestoreTitle, t.confirmRestoreDesc.to_string())
    };
    show_confirm(
        title,
        desc,
        move || {
            let path = backup_path.clone();
            spawn_forever(async move {
                let t = crate::state::t();
                match call(move |c| hzmm_core::saves::restore_backup(c, &path)).await {
                    Ok(_) => add_toast(t.toastRestoreSuccess, ToastKind::Success),
                    // The core's own sentences say what happened to the saves.
                    Err(e) => failure_toast(if e.message.is_empty() { "Restore failed" } else { "" }, &e.message),
                }
                // Either way the list changed: a restore backs the current saves
                // up first, and a restore that then fails names that backup.
                reload_list().await;
            });
        },
        ConfirmVariant::Danger,
    );
}

pub fn handle_delete_backup(backup_path: String) {
    let t = t();
    show_confirm(
        t.confirmDeleteBackupTitle,
        t.confirmDeleteBackupDesc,
        move || {
            let path = backup_path.clone();
            spawn_forever(async move {
                let t = crate::state::t();
                // false: core refused (path gone or outside the backups folder);
                // Err: EBUSY / EPERM while Explorer or antivirus holds the folder.
                let (ok, reason) = match call(move |c| hzmm_core::saves::delete_backup(c, &path)).await {
                    Ok(done) => (done, String::new()),
                    Err(e) => (false, e.message),
                };
                reload_list().await;
                if ok {
                    add_toast(t.toastBackupDeleted, ToastKind::Success);
                } else if reason.is_empty() {
                    add_toast(t.toastBackupDeleteFailed, ToastKind::Error);
                } else {
                    add_toast(format!("{}: {reason}", t.toastBackupDeleteFailed), ToastKind::Error);
                }
            });
        },
        ConfirmVariant::Danger,
    );
}

pub async fn init_backups() {
    reload_list().await;
}
