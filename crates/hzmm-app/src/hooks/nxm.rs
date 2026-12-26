//! hooks/useNxm.js: the nxm:// handler's Settings switch, and toasts for the
//! installs that arrive from the browser ("Mod Manager Download"). The install
//! runs in core; this only reflects it, and asks the player when a link
//! arrives while the game runs. That question is queued: it never takes over
//! a dialog already on screen.

use crate::bridge::call;
use crate::hooks::confirm::{queue_confirm, ConfirmVariant};
use crate::hooks::mods::refresh_mods;
use crate::hooks::toast::{add_toast, add_toast_with, ToastKind};
use crate::state::{nexus_key_toast_options, show_error_toast, t};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::nxm::GameRunningQuestion;
use indexmap::IndexSet;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

pub static NXM_ENABLED: GlobalSignal<bool> = Signal::global(|| false);

/// How many answered questions are remembered.
const ANSWERED_KEPT: usize = 200;

thread_local! {
    /// Questions shown or waiting, by request id: kept until answered.
    static OPEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// The last answered ones. Core sends a question again when its link is
    /// clicked again, and hands the unanswered ones over at start: neither may
    /// raise a second dialog for one link, nor bring back one just answered.
    static ANSWERED: RefCell<IndexSet<String>> = RefCell::new(IndexSet::new());
}

fn ask_game_running(q: GameRunningQuestion) {
    let id = q.request_id.clone();
    let seen = OPEN.with(|o| o.borrow().contains(&id)) || ANSWERED.with(|a| a.borrow().contains(&id));
    if id.is_empty() || seen {
        return;
    }
    OPEN.with(|o| o.borrow_mut().insert(id.clone()));
    let answer = Rc::new(move |proceed: bool| {
        OPEN.with(|o| o.borrow_mut().remove(&id));
        ANSWERED.with(|a| {
            let mut answered = a.borrow_mut();
            answered.insert(id.clone());
            if answered.len() > ANSWERED_KEPT {
                answered.shift_remove_index(0);
            }
        });
        let request = id.clone();
        // Core times the question out on its own if this never arrives.
        spawn_forever(async move {
            call(move |c| hzmm_core::nxm::answer_game_running(c, &request, proceed)).await;
        });
    });
    let t = t();
    // Names the download (mod and file), so the question can't pass for another.
    let desc = t.nxmGameRunningDesc.replacen("{modId}", &q.mod_id.to_string(), 1).replacen("{fileId}", &q.file_id.to_string(), 1);
    let yes = answer.clone();
    queue_confirm(t.gameRunningWarning, desc, move || yes(true), ConfirmVariant::Warning, Some(Rc::new(move || answer(false))));
}

pub fn on_install_started() {
    add_toast(t().nxmInstallStarted, ToastKind::Info);
}

/// `updated`: the link hit an installed mod and went through the update
/// path (state kept, previous version archived).
pub fn on_install_done(mod_id: i64, file_id: i64, updated: bool) {
    let t = t();
    crate::hooks::update_checker::on_file_landed(mod_id, file_id);
    add_toast(if updated { t.updateModSuccess } else { t.nxmInstallDone }, ToastKind::Success);
    spawn_forever(async move {
        refresh_mods(false).await;
        // Checked again: the stored verdict would bring the badge back at
        // the next start.
        if updated {
            crate::hooks::update_checker::run_check(true).await;
        }
    });
}

pub fn on_install_failed(error: String) {
    let t = t();
    if error == "NEXUS_API_KEY_REQUIRED" {
        // Nothing to report: the next step is the key in Settings, so the
        // toast's button goes there.
        add_toast_with(format!("{}: {}", t.nxmInstallFailed, t.nxmNeedApiKey), ToastKind::Error, nexus_key_toast_options());
    } else {
        show_error_toast(t.nxmInstallFailed, &error);
    }
}

pub fn on_wrong_game() {
    add_toast(t().nxmWrongGame, ToastKind::Warning);
}

pub fn on_confirm_game_running(request_id: String, mod_id: i64, file_id: i64) {
    ask_game_running(GameRunningQuestion { request_id, mod_id, file_id });
}

pub fn handle_set_nxm_enabled(enabled: bool) {
    spawn_forever(async move {
        let t = t();
        match call(move |c| hzmm_core::nxm::set_enabled(c, enabled)).await {
            Ok(status) => {
                *NXM_ENABLED.write() = status.enabled;
                if enabled && status.error.is_some() {
                    add_toast(t.nxmRegisterFailed, ToastKind::Error);
                }
            }
            Err(_) => add_toast(t.nxmRegisterFailed, ToastKind::Error),
        }
    });
}

/// Start-up: the switch, and the questions core asked before the window
/// listened.
pub async fn init_nxm() {
    let (status, pending) = call(|c| (hzmm_core::nxm::status(c), hzmm_core::nxm::pending_game_running(c))).await;
    *NXM_ENABLED.write() = status.enabled;
    for q in pending {
        ask_game_running(q);
    }
}
