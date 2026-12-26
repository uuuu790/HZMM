//! hooks/useModHandlers.jsx: the installed-mod list and everything done to it
//! from the Home and Mods tabs (toggle, remove, install with preview, batch,
//! rename).

use crate::bridge::call;
use crate::components::Icon;
use crate::hooks::confirm::{show_confirm, ConfirmBody, ConfirmVariant};
use crate::hooks::nexus_sources::claim_archives;
use crate::hooks::toast::{add_toast, ToastKind};
use crate::icons;
use crate::state::{friendly_error_text, persist_setting, show_error_toast, t, SKIP_INSTALL_PREVIEW};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use hzmm_core::mods_install::whole_paks;
use hzmm_core::types::{ModType, PreviewResult, ScannedMod};
use indexmap::IndexSet;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

pub static MODULES: GlobalSignal<Vec<ScannedMod>> = Signal::global(Vec::new);
/// Keys (id, else filename) of the mods the last install added: highlighted
/// for two seconds.
pub static NEWLY_INSTALLED: GlobalSignal<HashSet<String>> = Signal::global(HashSet::new);
pub static ACTIVE_MODULE_ID: GlobalSignal<Option<String>> = Signal::global(|| None);
pub static SEARCH_QUERY: GlobalSignal<String> = Signal::global(String::new);
/// 'all' | 'PAK' | 'UE4SS' | … as the Mods tab's filter chips name them.
pub static FILTER_TYPE: GlobalSignal<String> = Signal::global(|| "all".to_string());
pub static SORT_BY: GlobalSignal<String> = Signal::global(|| "name".to_string());
pub static BATCH_MODE: GlobalSignal<bool> = Signal::global(|| false);
/// Selected filenames, in the order they were picked.
pub static SELECTED_MODS: GlobalSignal<IndexSet<String>> = Signal::global(IndexSet::new);
pub static SHOW_PREVIEW: GlobalSignal<bool> = Signal::global(|| false);
pub static PREVIEW_DATA: GlobalSignal<Vec<PreviewResult>> = Signal::global(Vec::new);
pub static PREVIEW_LOADING: GlobalSignal<bool> = Signal::global(|| false);
pub static PENDING_INSTALL_PATHS: GlobalSignal<Vec<String>> = Signal::global(Vec::new);
pub static NEXUS_API_KEY: GlobalSignal<String> = Signal::global(String::new);
pub static IS_DRAGGING: GlobalSignal<bool> = Signal::global(|| false);

thread_local! {
    static PREV_MOD_KEYS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static LIST_ORDER: RefCell<ListOrder> = RefCell::new(ListOrder::default());
    static HIGHLIGHT_TIMER: RefCell<Option<Task>> = const { RefCell::new(None) };
    /// Bumped by every preview request and by cancel_preview, so an earlier,
    /// slower analysis can't overwrite the preview of the archive now pending.
    static PREVIEW_REQ: Cell<u64> = const { Cell::new(0) };
    /// A batch takes a moment per mod: a second click on its button must not
    /// run another beside it (each would switch back what the other switched).
    static BATCH_RUNNING: Cell<bool> = const { Cell::new(false) };
}

/// A mod's stable key: its id, else its filename.
pub fn mod_key(m: &ScannedMod) -> &str {
    if m.id.is_empty() {
        &m.filename
    } else {
        &m.id
    }
}

fn is_game_running() -> bool {
    *crate::hooks::game::IS_GAME_RUNNING.peek()
}

/// Called after every change the player makes to the mods by hand: the active
/// profile no longer describes what is installed.
fn notify_manual_change() {
    crate::hooks::profiles::clear_active_profile();
}

/// Replaces the list. The selection is keyed by filename, but toggling a pak
/// renames it (Foo.pak <-> Foo.pak.disabled) and removals drop mods: each
/// selected name follows the same mod's current filename (by id), and the ones
/// that are gone drop out, so a batch action never acts on a stale name.
pub fn commit_modules(mods: Vec<ScannedMod>) {
    let previous = std::mem::replace(&mut *MODULES.write(), mods);
    reconcile_selection(&previous);
    // The stored profiles are read again on every list change: the Nexus
    // update flow can migrate their file names without saying so.
    crate::hooks::profiles::load_profiles();
}

fn reconcile_selection(previous: &[ScannedMod]) {
    let selected = SELECTED_MODS.peek().clone();
    if selected.is_empty() {
        return;
    }
    let modules = MODULES.peek();
    let present: HashSet<&str> = modules.iter().map(|m| m.filename.as_str()).collect();
    let current_by_id: HashMap<&str, &str> = modules.iter().map(|m| (mod_key(m), m.filename.as_str())).collect();
    let mut next = IndexSet::new();
    for filename in &selected {
        if present.contains(filename.as_str()) {
            next.insert(filename.clone());
            continue;
        }
        let old = previous.iter().find(|m| &m.filename == filename);
        let key = match old {
            Some(m) => mod_key(m).to_string(),
            None => strip_disabled(filename).to_string(),
        };
        if let Some(renamed) = current_by_id.get(key.as_str()) {
            next.insert(renamed.to_string());
        }
    }
    drop(modules);
    if next != selected {
        *SELECTED_MODS.write() = next;
    }
}

fn strip_disabled(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".disabled") {
        &name[..name.len() - ".disabled".len()]
    } else {
        name
    }
}

/// The list requests (refresh_mods, init_mods), numbered in the order they
/// are made. Their scans run in parallel and can come back in any order: a
/// list older than the one shown is dropped, so the request made last
/// decides what is shown.
#[derive(Default)]
struct ListOrder {
    issued: u64,
    shown: u64,
    /// The requests that asked for new mods to be highlighted and whose list
    /// isn't shown yet.
    track_pending: BTreeSet<u64>,
}

impl ListOrder {
    /// The number of a new request.
    fn issue(&mut self, track_new: bool) -> u64 {
        self.issued += 1;
        if track_new {
            self.track_pending.insert(self.issued);
        }
        self.issued
    }

    /// The list of request `req` is back: None when a newer request's list
    /// is shown already (drop it), else whether to highlight the new mods
    /// in it (this request, or an older one whose list it supersedes, asked
    /// for that).
    fn arrive(&mut self, req: u64) -> Option<bool> {
        if req <= self.shown {
            return None;
        }
        self.shown = req;
        let track = self.track_pending.range(..=req).next().is_some();
        self.track_pending.retain(|&q| q > req);
        Some(track)
    }
}

/// Shows the list of request `req` unless a newer one is shown already
/// (false then: the list is dropped), highlighting the mods that weren't in
/// the last list shown when asked to.
fn show_list(req: u64, mods: Vec<ScannedMod>) -> bool {
    let Some(track) = LIST_ORDER.with(|order| order.borrow_mut().arrive(req)) else {
        return false;
    };
    let keys: HashSet<String> = mods.iter().map(|m| mod_key(m).to_string()).collect();
    if track {
        let new: HashSet<String> = PREV_MOD_KEYS.with(|prev| {
            let prev = prev.borrow();
            if prev.is_empty() {
                HashSet::new()
            } else {
                keys.iter().filter(|k| !prev.contains(*k)).cloned().collect()
            }
        });
        if !new.is_empty() {
            *NEWLY_INSTALLED.write() = new;
            if let Some(old) = HIGHLIGHT_TIMER.with(|t| t.borrow_mut().take()) {
                old.cancel();
            }
            let task = spawn_forever(async {
                tokio::time::sleep(Duration::from_millis(2000)).await;
                HIGHLIGHT_TIMER.with(|t| t.borrow_mut().take());
                NEWLY_INSTALLED.write().clear();
            });
            HIGHLIGHT_TIMER.with(|t| *t.borrow_mut() = Some(task));
        }
    }
    PREV_MOD_KEYS.with(|prev| *prev.borrow_mut() = keys);
    commit_modules(mods);
    true
}

/// mods:scan into the list; with `track_new`, the mods that weren't there
/// before are highlighted. Conflicts are re-scanned behind it. A list that
/// comes back after a newer request's list is dropped, conflicts and all:
/// the request made last decides what is shown.
pub async fn refresh_mods(track_new: bool) {
    let req = LIST_ORDER.with(|order| order.borrow_mut().issue(track_new));
    let mods = call(hzmm_core::mods::list_mods).await;
    if !show_list(req, mods) {
        return;
    }
    spawn_forever(async {
        if let Ok(conflicts) = call(hzmm_core::conflicts::scan).await {
            *crate::hooks::game::CONFLICTS.write() = Some(conflicts);
        }
    });
}

pub fn handle_module_click(mod_id: String) {
    let mut active = ACTIVE_MODULE_ID.write();
    *active = if active.as_deref() == Some(mod_id.as_str()) { None } else { Some(mod_id) };
}

pub fn handle_toggle_enable(filename: String) {
    let run = move || {
        let filename = filename.clone();
        spawn_forever(async move {
            let t = t();
            match call(move |c| hzmm_core::mods::toggle(c, &filename)).await {
                Ok(result) => {
                    refresh_mods(false).await;
                    notify_manual_change();
                    add_toast(if result.enabled { t.toastEnabled } else { t.toastDisabled }, ToastKind::Success);
                }
                Err(e) => add_toast(format!("{}: {}", t.toastToggleFailed, friendly_error_text(&e.message)), ToastKind::Error),
            }
        });
    };
    if is_game_running() {
        let t = t();
        show_confirm(t.gameRunningWarning, t.gameRunningWarningDesc, run, ConfirmVariant::Warning);
    } else {
        run();
    }
}

#[derive(Clone)]
struct LinkedItem {
    name: String,
    is_pak: bool,
}

pub fn handle_uninstall_local_mod(filename: String) {
    let t = t();
    let do_remove = {
        let filename = filename.clone();
        move || {
            let filename = filename.clone();
            spawn_forever(async move {
                let t = crate::state::t();
                let target = filename.clone();
                if let Err(e) = call(move |c| hzmm_core::mods::remove(c, &target)).await {
                    add_toast(format!("{}: {}", t.toastUninstallFailed, friendly_error_text(&e.message)), ToastKind::Error);
                    // Rescan either way: a hybrid removal can fail after its linked pak is gone.
                    refresh_mods(false).await;
                    return;
                }
                refresh_mods(false).await;
                if ACTIVE_MODULE_ID.peek().as_deref() == Some(filename.as_str()) {
                    *ACTIVE_MODULE_ID.write() = None;
                }
                notify_manual_change();
                add_toast(t.toastUninstalled, ToastKind::Warning);
            });
        }
    };

    // Removing a hybrid's pak row takes the UE4SS folder AND every other pak it
    // links (core's mods::remove), so list them all.
    let linked: Vec<LinkedItem> = {
        let modules = MODULES.peek();
        let bare = |f: &str| strip_disabled(f).to_lowercase();
        match modules.iter().find(|m| m.filename == filename) {
            Some(m) if m.hybrid == Some(true) && m.linked_paks.is_some() => {
                m.linked_paks.iter().flatten().map(|name| LinkedItem { name: name.clone(), is_pak: true }).collect()
            }
            Some(m) if m.hybrid == Some(true) && m.linked_ue4ss.is_some() => {
                let ue4ss = m.linked_ue4ss.clone().unwrap_or_default();
                let row = modules.iter().find(|r| r.kind == ModType::Ue4ss && r.filename == ue4ss);
                let siblings = row
                    .and_then(|r| r.linked_paks.clone())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| bare(p) != bare(&filename))
                    .map(|name| LinkedItem { name, is_pak: true });
                std::iter::once(LinkedItem { name: ue4ss, is_pak: false }).chain(siblings).collect()
            }
            _ => Vec::new(),
        }
    };

    let game_running = is_game_running();
    if linked.is_empty() {
        if game_running {
            show_confirm(t.gameRunningWarning, format!("{}\n\n{}", t.gameRunningWarningDesc, t.confirmUninstallDesc), do_remove, ConfirmVariant::Danger);
        } else {
            show_confirm(t.confirmUninstallTitle, t.confirmUninstallDesc, do_remove, ConfirmVariant::Danger);
        }
        return;
    }
    let body = ConfirmBody::Custom(Rc::new(move || {
        let t = crate::state::t();
        let list = rsx! {
            div {
                p { "{t.confirmUninstallDesc}" }
                p { class: "mt-3 text-xs font-bold text-orange-500", "{t.hybridDeleteWarning}:" }
                for item in linked.iter() {
                    div { key: "{item.name}", class: "flex items-center justify-center gap-2 mt-1.5",
                        if item.is_pak {
                            Icon { icon: icons::PACKAGE, class: "w-4 h-4 text-indigo-500 shrink-0" }
                        } else {
                            Icon { icon: icons::PUZZLE, class: "w-4 h-4 text-emerald-500 shrink-0" }
                        }
                        span { class: "text-sm font-mono font-semibold text-slate-700 dark:text-slate-200", "{item.name}" }
                    }
                }
            }
        };
        if game_running {
            rsx! {
                div {
                    p { class: "font-bold mb-2 whitespace-pre-line", "{t.gameRunningWarningDesc}" }
                    {list}
                }
            }
        } else {
            list
        }
    }));
    if game_running {
        show_confirm(t.gameRunningWarning, body, do_remove, ConfirmVariant::Danger);
    } else {
        show_confirm(t.confirmUninstallTitle, body, do_remove, ConfirmVariant::Danger);
    }
}

async fn do_install_preview(paths: Vec<String>) {
    let req = PREVIEW_REQ.with(|r| {
        r.set(r.get() + 1);
        r.get()
    });
    *PENDING_INSTALL_PATHS.write() = paths.clone();
    *PREVIEW_LOADING.write() = true;
    *SHOW_PREVIEW.write() = true;
    let result = call(move |c| hzmm_core::mods::preview(c, &paths)).await;
    if req != PREVIEW_REQ.with(Cell::get) {
        return;
    }
    match result {
        Ok(previews) => *PREVIEW_DATA.write() = previews,
        Err(e) => {
            PREVIEW_DATA.write().clear();
            show_error_toast(t().toastInstallFailed, &e.message);
        }
    }
    *PREVIEW_LOADING.write() = false;
}

pub fn cancel_preview() {
    PREVIEW_REQ.with(|r| r.set(r.get() + 1));
    *SHOW_PREVIEW.write() = false;
    PREVIEW_DATA.write().clear();
    PENDING_INSTALL_PATHS.write().clear();
    *PREVIEW_LOADING.write() = false;
}

/// mods:install, then the list with the new mods highlighted.
async fn install(paths: Vec<String>) {
    match call(move |c| hzmm_core::mods_install::install_mods(c, &paths)).await {
        Ok(imported) => {
            refresh_mods(true).await;
            notify_manual_change();
            add_toast(t().toastInstalled, ToastKind::Success);
            claim_archives(imported).await;
        }
        Err(e) => show_error_toast(t().toastInstallFailed, &e.message),
    }
}

/// Installs, through the preview dialog unless the player turned it off;
/// asks first while the game runs.
pub fn handle_install_with_preview(paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    // Chosen when asked, as the React build did: the setting at the moment
    // of the drop or import.
    let skip = *SKIP_INSTALL_PREVIEW.peek();
    let run = move || {
        let paths = paths.clone();
        spawn_forever(async move {
            if skip {
                install(paths).await;
            } else {
                do_install_preview(paths).await;
            }
        });
    };
    if is_game_running() {
        let t = t();
        show_confirm(t.gameRunningWarning, t.gameRunningWarningDesc, run, ConfirmVariant::Warning);
    } else {
        run();
    }
}

/// The preview dialog's Install button. The preview closes before the install
/// runs: a reset after it would wipe the preview of an archive dropped or
/// imported meanwhile.
pub fn handle_confirm_install() {
    let paths = PENDING_INSTALL_PATHS.peek().clone();
    if paths.is_empty() {
        return;
    }
    cancel_preview();
    spawn_forever(install(paths));
}

/// Files dropped on the Home tab's drop zone (paths from the window's drop
/// handler): the mod archives among them.
pub fn handle_drop(paths: Vec<String>) {
    *IS_DRAGGING.write() = false;
    let paths: Vec<String> = whole_paks(paths)
        .into_iter()
        .filter(|p| {
            let lower = p.to_lowercase();
            [".zip", ".rar", ".7z", ".pak"].iter().any(|ext| lower.ends_with(ext))
        })
        .collect();
    if !paths.is_empty() {
        handle_install_with_preview(paths);
    }
}

pub fn handle_import_files() {
    spawn_forever(async {
        let files = whole_paks(crate::dialogs::select_mod_files().await);
        if !files.is_empty() {
            handle_install_with_preview(files);
        }
    });
}

pub fn handle_set_nexus_api_key(key: String) {
    *NEXUS_API_KEY.write() = key.clone();
    persist_setting("nexusApiKey", Value::String(key));
    crate::hooks::update_checker::on_key_changed();
}

/// The selection resolved to stable mod keys, in selection order.
fn selected_keys() -> Vec<String> {
    let modules = MODULES.peek();
    let mut keys = Vec::new();
    for filename in SELECTED_MODS.peek().iter() {
        if let Some(m) = modules.iter().find(|m| &m.filename == filename) {
            let key = mod_key(m).to_string();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// The list as it is on disk now (core's scan cannot fail, so the JS's
/// fall-back-to-the-old-list never applies).
async fn rescan() -> Vec<ScannedMod> {
    call(hzmm_core::mods::list_mods).await
}

/// False while a batch runs.
fn take_batch() -> bool {
    !BATCH_RUNNING.with(|b| b.replace(true))
}

fn finish_batch() {
    BATCH_RUNNING.with(|b| b.set(false));
    notify_manual_change();
    SELECTED_MODS.write().clear();
    *BATCH_MODE.write() = false;
}

pub fn handle_batch_toggle(enable: bool) {
    if SELECTED_MODS.peek().is_empty() {
        return;
    }
    let run = move || {
        if !take_batch() {
            return;
        }
        spawn_forever(async move {
            // Resolve the selection to stable ids first, then reconcile against a
            // scan re-read after each toggle: a selected hybrid pair cross-toggles
            // in core, so the stale list by filename would flip one half back.
            let keys = selected_keys();
            let mut live = rescan().await;
            let mut failed = 0;
            for key in keys {
                let Some(m) = live.iter().find(|m| mod_key(m) == key) else { continue };
                if m.enabled == enable {
                    continue;
                }
                let filename = m.filename.clone();
                // One locked file (common while the game runs) must not abort
                // the whole batch and leave it silently half-applied.
                if call(move |c| hzmm_core::mods::toggle(c, &filename)).await.is_err() {
                    failed += 1;
                }
                live = rescan().await;
            }
            refresh_mods(false).await;
            finish_batch();
            let t = t();
            if failed > 0 {
                add_toast(format!("{} ({failed})", t.toastBatchFailed), ToastKind::Error);
            } else {
                add_toast(if enable { t.toastEnabled } else { t.toastDisabled }, ToastKind::Success);
            }
        });
    };
    if is_game_running() {
        let t = t();
        show_confirm(t.gameRunningWarning, t.gameRunningWarningDesc, run, ConfirmVariant::Warning);
    } else {
        run();
    }
}

pub fn handle_batch_remove() {
    if SELECTED_MODS.peek().is_empty() {
        return;
    }
    let run = || {
        if !take_batch() {
            return;
        }
        spawn_forever(async {
            // Same reconciliation as the batch toggle: removing one half of a
            // hybrid pair also removes the other in core.
            let keys = selected_keys();
            let mut live = rescan().await;
            let mut failed = 0;
            for key in keys {
                let Some(m) = live.iter().find(|m| mod_key(m) == key) else { continue };
                let filename = m.filename.clone();
                if call(move |c| hzmm_core::mods::remove(c, &filename)).await.is_err() {
                    failed += 1;
                }
                live = rescan().await;
            }
            refresh_mods(false).await;
            finish_batch();
            let t = t();
            if failed > 0 {
                add_toast(format!("{} ({failed})", t.toastBatchFailed), ToastKind::Error);
            } else {
                add_toast(t.toastUninstalled, ToastKind::Warning);
            }
        });
    };
    let t = t();
    if is_game_running() {
        show_confirm(t.gameRunningWarning, t.gameRunningWarningDesc, run, ConfirmVariant::Danger);
    } else {
        show_confirm(t.confirmBatchDeleteTitle, t.confirmBatchDeleteDesc, run, ConfirmVariant::Danger);
    }
}

/// A custom display name; empty resets it.
pub fn handle_rename_mod(mod_id: String, custom_name: String) {
    spawn_forever(async move {
        let name = custom_name.clone();
        let set = call(move |c| {
            hzmm_core::mods::set_custom_name(c, &mod_id, if name.is_empty() { None } else { Some(name.as_str()) })
        })
        .await;
        if set.is_err() {
            return;
        }
        refresh_mods(false).await;
        let t = t();
        add_toast(if custom_name.is_empty() { t.toastNameReset } else { t.toastRenamed }, ToastKind::Success);
    });
}

pub fn handle_toggle_select(filename: String) {
    let mut selected = SELECTED_MODS.write();
    if !selected.shift_remove(&filename) {
        selected.insert(filename);
    }
}

/// Start-up: the list and the saved Nexus key.
pub async fn init_mods() {
    let req = LIST_ORDER.with(|order| order.borrow_mut().issue(false));
    let mods = call(hzmm_core::mods::list_mods).await;
    show_list(req, mods);
    let key = call(|c| hzmm_core::settings::get(c, "nexusApiKey", Value::String(String::new()))).await;
    if let Some(key) = key.as_str().filter(|k| !k.is_empty()) {
        *NEXUS_API_KEY.write() = key.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::ListOrder;

    #[test]
    fn a_list_older_than_the_one_shown_is_dropped() {
        let mut order = ListOrder::default();
        let (first, second) = (order.issue(false), order.issue(false));
        // The later scan comes back first: shown; the earlier one then isn't.
        assert_eq!(order.arrive(second), Some(false));
        assert_eq!(order.arrive(first), None);
        // In order, both are shown.
        let (third, fourth) = (order.issue(false), order.issue(false));
        assert_eq!(order.arrive(third), Some(false));
        assert_eq!(order.arrive(fourth), Some(false));
    }

    #[test]
    fn a_newer_list_shown_first_highlights_for_the_request_it_supersedes() {
        let mut order = ListOrder::default();
        let installed = order.issue(true);
        let toggled = order.issue(false);
        assert_eq!(order.arrive(toggled), Some(true));
        assert_eq!(order.arrive(installed), None);
        // The highlight was handed on once: the next list doesn't repeat it.
        let next = order.issue(false);
        assert_eq!(order.arrive(next), Some(false));
        // A highlight asked for by a newer request stays with that request.
        let (older, newer) = (order.issue(false), order.issue(true));
        assert_eq!(order.arrive(older), Some(false));
        assert_eq!(order.arrive(newer), Some(true));
    }
}
