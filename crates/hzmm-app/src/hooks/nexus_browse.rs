//! NexusTab.jsx BrowseUI's state that its dialogs read too (a mod's details
//! and the version picker are drawn over everything, outside the tab's
//! page), and its install flows.
//!
//! React dropped this state with the tab. Here it is reset when the tab
//! mounts and when it goes. An install started on an earlier visit still
//! finishes and shows its toast, but no longer writes this state (`visit`
//! tells the visits apart), as React's setState on an unmounted tab did
//! nothing.

use crate::bridge::{call, call_untracked};
use crate::hooks::guard::guard_game_running;
use crate::hooks::toast::{add_toast, ToastKind};
use crate::state::{show_error_toast, t};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use hzmm_core::nexus::{self, FetchError};
use hzmm_core::types::{NexusInstallReceipt, NexusModFile, V2ModCard};
use hzmm_core::ui_logic::format::known_percent;
use hzmm_core::ui_logic::nexus_view::date_ms;
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// How long a card says "Installed" after its quick install.
const JUST_INSTALLED_MS: u64 = 1600;

/// What validate said about the account.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Account {
    pub premium: bool,
    /// No API key at all (browsing works, installing doesn't).
    pub no_key: bool,
    pub name: Option<String>,
}

/// The version picker: a mod with more than one Main file.
#[derive(Clone, PartialEq, Debug)]
pub struct FilePicker {
    pub card: V2ModCard,
    /// Its Main files, newest first.
    pub files: Vec<NexusModFile>,
    /// The game-running question was answered before the files were looked
    /// up: installing from the picker doesn't ask again.
    pub asked_while_running: bool,
}

pub static ACCOUNT: GlobalSignal<Account> = Signal::global(Account::default);
/// The mod whose details are open.
pub static SELECTED: GlobalSignal<Option<V2ModCard>> = Signal::global(|| None);
pub static FILE_PICKER: GlobalSignal<Option<FilePicker>> = Signal::global(|| None);
/// The picker's file being installed.
pub static PICKER_INSTALLING: GlobalSignal<Option<i64>> = Signal::global(|| None);
/// The mod a card's quick install is working on.
pub static INSTALLING_MOD: GlobalSignal<Option<i64>> = Signal::global(|| None);
/// That download's percentage; None while unknown.
pub static PROGRESS: GlobalSignal<Option<f64>> = Signal::global(|| None);
/// The mod whose quick install just succeeded: its card flashes "Installed".
pub static JUST_INSTALLED: GlobalSignal<Option<i64>> = Signal::global(|| None);
/// The Nexus receipts: mods installed from here or linked from the Library.
pub static INSTALLED: GlobalSignal<Vec<NexusInstallReceipt>> = Signal::global(Vec::new);

thread_local! {
    static VISIT: Cell<u64> = const { Cell::new(0) };
    /// The browse page is up (not the validation spinner or an error).
    static BROWSING: Cell<bool> = const { Cell::new(false) };
    static FLASH_TIMER: RefCell<Option<Task>> = const { RefCell::new(None) };
}

/// The current visit of the tab.
pub fn visit() -> u64 {
    VISIT.with(Cell::get)
}

fn current(v: u64) -> bool {
    visit() == v
}

/// The tab mounted or went: a new visit, with nothing of the last one.
pub fn reset() {
    VISIT.with(|v| v.set(v.get() + 1));
    BROWSING.with(|b| b.set(false));
    if let Some(timer) = FLASH_TIMER.with(|t| t.borrow_mut().take()) {
        timer.cancel();
    }
    *ACCOUNT.write() = Account::default();
    *SELECTED.write() = None;
    *FILE_PICKER.write() = None;
    *PICKER_INSTALLING.write() = None;
    *INSTALLING_MOD.write() = None;
    *PROGRESS.write() = None;
    *JUST_INSTALLED.write() = None;
    INSTALLED.write().clear();
}

/// The browse page is up: its installed list is read now and after every
/// change to the mods.
pub fn start_browsing() {
    BROWSING.with(|b| b.set(true));
    refresh_installed(visit());
}

/// `mods:updated`: a mod removed in the Library loses its Installed badge.
pub fn on_mods_updated() {
    if BROWSING.with(Cell::get) {
        refresh_installed(visit());
    }
}

/// The receipts again, for visit `v` (a failed read keeps the list).
fn refresh_installed(v: u64) {
    spawn_forever(async move {
        if let Ok(list) = call(nexus::get_installed_mods).await {
            if current(v) {
                *INSTALLED.write() = list;
            }
        }
    });
}

/// The reason a page shows under "network error" (the IPC's `reason`).
pub fn fetch_reason(e: &FetchError) -> &'static str {
    match e {
        FetchError::InvalidId => "invalid-id",
        FetchError::Network(_) => "network",
    }
}

/// The message an install failure toast carries (the IPC's error, else its reason).
fn fetch_message(e: &FetchError) -> String {
    match e {
        FetchError::Network(message) if !message.is_empty() => message.clone(),
        other => fetch_reason(other).to_string(),
    }
}

/// Download progress (the channel is shared with nxm:// downloads and
/// updates): shown only while a card's quick install runs.
pub fn on_download_progress(percent: i32) {
    if INSTALLING_MOD.peek().is_none() {
        return;
    }
    let next = known_percent(percent as f64);
    if *PROGRESS.peek() != next {
        *PROGRESS.write() = next;
    }
}

/// A new installing mod also clears the last one's percentage.
fn set_installing(v: u64, mod_id: Option<i64>) {
    if current(v) && *INSTALLING_MOD.peek() != mod_id {
        *INSTALLING_MOD.write() = mod_id;
        *PROGRESS.write() = None;
    }
}

fn flash_installed(v: u64, mod_id: i64) {
    if !current(v) {
        return;
    }
    *JUST_INSTALLED.write() = Some(mod_id);
    if let Some(old) = FLASH_TIMER.with(|t| t.borrow_mut().take()) {
        old.cancel();
    }
    let timer = spawn_forever(async move {
        tokio::time::sleep(Duration::from_millis(JUST_INSTALLED_MS)).await;
        FLASH_TIMER.with(|t| t.borrow_mut().take());
        if current(v) {
            *JUST_INSTALLED.write() = None;
        }
    });
    FLASH_TIMER.with(|t| *t.borrow_mut() = Some(timer));
}

fn installed_toast(name: &str) {
    add_toast(format!("{}: {name}", t().nexusInstalledToast), ToastKind::Success);
}

/// Whether installing may start: a key, and Premium (the toast says which
/// is missing).
fn may_install() -> bool {
    let texts = t();
    let account = ACCOUNT.peek().clone();
    if account.no_key {
        add_toast(texts.nexusNoKeyInstall, ToastKind::Error);
        return false;
    }
    if !account.premium {
        add_toast(texts.nexusPremiumRequired, ToastKind::Error);
        return false;
    }
    true
}

/// A card's install button: the latest Main file, or the version picker
/// when the mod has several.
pub fn quick_install(card: V2ModCard) {
    if INSTALLING_MOD.peek().is_some() || !may_install() {
        return;
    }
    let v = visit();
    guard_game_running(move |asked| look_up_files(card.clone(), asked, v));
}

fn look_up_files(card: V2ModCard, asked: bool, v: u64) {
    let mod_id = card.mod_id;
    set_installing(v, Some(mod_id));
    spawn_forever(async move {
        // Only asks Nexus (the answer is cached in memory): quitting doesn't
        // wait for it.
        let mut main_files: Vec<NexusModFile> = match call_untracked(move |c| nexus::get_mod_files(c, mod_id)).await {
            Ok(files) => files.into_iter().filter(|f| f.category_id == 1).collect(),
            Err(e) => {
                show_error_toast(t().nexusInstallFailedToast, &fetch_message(&e));
                set_installing(v, None);
                return;
            }
        };
        if main_files.len() > 1 {
            // Newest first: the likely "latest" on top.
            main_files.sort_by(|a, b| date_ms(&b.uploaded_timestamp).total_cmp(&date_ms(&a.uploaded_timestamp)));
            set_installing(v, None);
            if current(v) {
                *FILE_PICKER.write() = Some(FilePicker { card, files: main_files, asked_while_running: asked });
            }
            return;
        }
        // None or one: the backend picks (any file when there is no Main).
        if asked {
            install_latest(card, v).await;
        } else {
            // The lookup took a moment: a game started meanwhile is asked
            // about now.
            set_installing(v, None);
            guard_game_running(move |_| {
                spawn_forever(install_latest(card.clone(), v));
            });
        }
    });
}

async fn install_latest(card: V2ModCard, v: u64) {
    let mod_id = card.mod_id;
    set_installing(v, Some(mod_id));
    match call(move |c| nexus::install_mod(c, mod_id)).await {
        Ok(_) => {
            flash_installed(v, mod_id);
            installed_toast(&card.name);
            refresh_installed(v);
        }
        Err(e) => show_error_toast(t().nexusInstallFailedToast, &e.message),
    }
    set_installing(v, None);
}

/// The version picker's choice.
pub fn install_picked(file: NexusModFile) {
    let Some(picker) = FILE_PICKER.peek().clone() else { return };
    if PICKER_INSTALLING.peek().is_some() || !may_install() {
        return;
    }
    let v = visit();
    let asked = picker.asked_while_running;
    let run = move || {
        let card = picker.card.clone();
        let (mod_id, file_id) = (card.mod_id, file.file_id);
        if current(v) {
            *PICKER_INSTALLING.write() = Some(file_id);
        }
        spawn_forever(async move {
            match call(move |c| nexus::install_file(c, mod_id, file_id, None, false)).await {
                Ok(_) => {
                    flash_installed(v, mod_id);
                    installed_toast(&card.name);
                    refresh_installed(v);
                    if current(v) {
                        *FILE_PICKER.write() = None;
                    }
                }
                Err(e) => show_error_toast(t().nexusInstallFailedToast, &e.message),
            }
            if current(v) {
                *PICKER_INSTALLING.write() = None;
                *PROGRESS.write() = None;
            }
        });
    };
    if asked {
        run();
    } else {
        guard_game_running(move |_| run());
    }
}

/// Closes the picker, unless it is installing.
pub fn close_picker() {
    if PICKER_INSTALLING.peek().is_none() {
        *FILE_PICKER.write() = None;
    }
}

/// The details dialog's own install of one file; `done` runs after it, in
/// any case. Needs Premium (no separate no-key message there).
pub fn install_file_from_details(mod_id: i64, file: NexusModFile, start: impl Fn() + 'static, done: impl Fn() + Clone + 'static) {
    if !ACCOUNT.peek().premium {
        add_toast(t().nexusPremiumRequired, ToastKind::Error);
        return;
    }
    let v = visit();
    guard_game_running(move |_| {
        start();
        let (file, done) = (file.clone(), done.clone());
        spawn_forever(async move {
            let file_id = file.file_id;
            match call(move |c| nexus::install_file(c, mod_id, file_id, None, false)).await {
                Ok(_) => {
                    installed_toast(&file.name);
                    refresh_installed(v);
                }
                Err(e) => show_error_toast(t().nexusInstallFailedToast, &e.message),
            }
            done();
        });
    });
}
