//! hooks/useUpdateChecker.js: newer versions of the installed Nexus mods
//! (keyless V2 check, throttled and cached in core), the Library's update
//! buttons and "update all".

use crate::bridge::{call, call_untracked};
use crate::hooks::guard::guard_game_running;
use crate::hooks::mods::{refresh_mods, NEXUS_API_KEY};
use crate::hooks::nxm::NXM_ENABLED;
use crate::hooks::toast::{add_toast, add_toast_with, ToastAction, ToastKind, ToastOptions};
use crate::state::{nexus_key_toast_options, show_error_toast, t};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::nexus::Validation;
use hzmm_core::types::UpdateCheckResult;
use std::cell::Cell;
use std::collections::HashMap;

pub static RESULTS: GlobalSignal<Vec<UpdateCheckResult>> = Signal::global(Vec::new);
pub static CHECKING: GlobalSignal<bool> = Signal::global(|| false);
/// The mod being updated now (one at a time).
pub static UPDATING_MOD_ID: GlobalSignal<Option<i64>> = Signal::global(|| None);
pub static UPDATE_ALL_BUSY: GlobalSignal<bool> = Signal::global(|| false);
/// Download percent of the mod being updated; None while unknown.
pub static MOD_UPDATE_PROGRESS: GlobalSignal<Option<i32>> = Signal::global(|| None);
/// (current, total) while "update all" runs: the toolbar's "2/5".
pub static UPDATE_ALL_PROGRESS: GlobalSignal<Option<(usize, usize)>> = Signal::global(|| None);

/// update-map key → the outdated verdict, for the Library's rows.
pub static UPDATE_MAP: GlobalMemo<HashMap<String, UpdateCheckResult>> = Memo::global(|| {
    let mut map = HashMap::new();
    for r in RESULTS.read().iter().filter(|r| r.outdated) {
        for filename in &r.affected_filenames {
            map.insert(update_map_key(filename), r.clone());
        }
    }
    map
});

/// The key's account is known to have no Premium: Nexus gives it no download
/// links through the API, only on its site.
static FREE_ACCOUNT: GlobalSignal<bool> = Signal::global(|| false);

/// Distinct outdated mods: the sidebar badge.
pub static UPDATE_COUNT: GlobalMemo<usize> = Memo::global(|| RESULTS.read().iter().filter(|r| r.outdated).count());

thread_local! {
    /// One system notification per session.
    static NOTIFIED: Cell<bool> = const { Cell::new(false) };
    /// One mod update at a time: the progress channel is shared, so a second
    /// update would clear the first one's busy state.
    static UPDATE_BUSY: Cell<bool> = const { Cell::new(false) };
}

/// The lookup key: the verdict's filenames are the on-disk names at check time
/// and come back from a 6 h cache, so a later toggle (Foo.pak.disabled) or
/// load-order rename (z1_Foo.pak, 010_Foo.pak) must still find the entry.
pub fn update_map_key(filename: &str) -> String {
    let lower = filename.to_lowercase();
    let name = lower.strip_suffix(".disabled").unwrap_or(&lower);
    strip_order_prefix(name).to_string()
}

/// `^(z+\d{1,2}|\d{3})_`.
fn strip_order_prefix(name: &str) -> &str {
    let bytes = name.as_bytes();
    let z = bytes.iter().take_while(|b| **b == b'z').count();
    let end = if z > 0 {
        let digits = bytes[z..].iter().take_while(|b| b.is_ascii_digit()).count();
        if (1..=2).contains(&digits) { Some(z + digits) } else { None }
    } else {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 3 { Some(3) } else { None }
    };
    match end {
        Some(end) if bytes.get(end) == Some(&b'_') => &name[end + 1..],
        _ => name,
    }
}

/// Download progress pushes: only the mod update's (the same channel also
/// carries the Nexus tab's installs and nxm downloads). Unknown size (-1)
/// shows the indeterminate label.
pub fn on_download_progress(percent: i32) {
    if UPDATING_MOD_ID.peek().is_some() {
        *MOD_UPDATE_PROGRESS.write() = (percent >= 0).then_some(percent);
    }
}

/// Whether HZMM can download updates itself, as far as is known: with a key,
/// unless its account is a free one. If not, the update buttons open Nexus.
/// Read during render, it re-renders the component when that changes.
pub fn can_download() -> bool {
    !NEXUS_API_KEY.read().is_empty() && !*FREE_ACCOUNT.read()
}

/// Another key: its account isn't known yet.
pub fn on_key_changed() {
    if *FREE_ACCOUNT.peek() {
        *FREE_ACCOUNT.write() = false;
    }
}

/// Asks Nexus about the key's account (core keeps the answer for five
/// minutes) and sets the update buttons by it; without an answer they stay as
/// they are.
async fn check_account() -> Validation {
    // Only asks Nexus: quitting doesn't wait for it.
    let account = call_untracked(hzmm_core::nexus::validate).await;
    let free = match account {
        Validation::NotPremium { .. } => true,
        Validation::Network { .. } => return account,
        _ => false,
    };
    if *FREE_ACCOUNT.peek() != free {
        *FREE_ACCOUNT.write() = free;
    }
    account
}

/// Before a download: whether Nexus refuses it to the key's account. The
/// toast says why and leads on: to the update on Nexus's site (`info`, when
/// it is about one mod), or to the key in Settings.
async fn account_refused(info: Option<UpdateCheckResult>) -> bool {
    let account = check_account().await;
    let t = t();
    let (why, options) = match (account, info) {
        (Validation::NotPremium { .. }, Some(info)) => {
            (t.nexusPremiumRequired, ToastOptions::long_with(ToastAction::new(t.viewOnNexus, move || open_update_page(&info))))
        }
        (Validation::NotPremium { .. }, None) => (t.nexusPremiumRequired, ToastOptions::default()),
        (Validation::Invalid { .. }, _) => (t.nexusApiKeyInvalid, nexus_key_toast_options()),
        _ => return false,
    };
    add_toast_with(format!("{}: {why}", t.updateModFailed), ToastKind::Error, options);
    true
}

/// Where Nexus's site has the update. With its "Mod Manager Download" links
/// coming to HZMM that is the new file's own download, whose link updates the
/// mod here; else the mod's page.
fn update_page(info: &UpdateCheckResult, one_click: bool) -> String {
    let page = format!("https://www.nexusmods.com/humanitz/mods/{}", info.mod_id);
    match info.latest_file_id.flatten() {
        Some(file_id) if one_click && file_id > 0 => format!("{page}?tab=files&file_id={file_id}&nmm=1"),
        _ => page,
    }
}

fn open_update_page(info: &UpdateCheckResult) {
    // Such a link needs a key to install (free accounts' too).
    let one_click = *NXM_ENABLED.peek() && !NEXUS_API_KEY.peek().is_empty();
    crate::shell::open_external(update_page(info, one_click));
}

/// The file that was offered as the update of `mod_id` is in place: the
/// verdict is settled. False when there was no such offer.
fn settle(results: &mut [UpdateCheckResult], mod_id: i64, file_id: i64) -> bool {
    let mut settled = false;
    for r in results.iter_mut().filter(|r| r.outdated && r.mod_id == mod_id && r.latest_file_id.flatten() == Some(file_id)) {
        r.outdated = false;
        settled = true;
    }
    settled
}

/// A file of a mod landed: its row stops offering it at once. The check that
/// follows takes seconds, in which the button would fetch the same file again.
pub fn on_file_landed(mod_id: i64, file_id: i64) {
    let mut results = RESULTS.peek().clone();
    if settle(&mut results, mod_id, file_id) {
        *RESULTS.write() = results;
    }
}

fn set_updating(mod_id: Option<i64>) {
    if *UPDATING_MOD_ID.peek() != mod_id {
        *UPDATING_MOD_ID.write() = mod_id;
        *MOD_UPDATE_PROGRESS.write() = None;
    }
}

/// Checks the installed Nexus mods for newer versions. At start-up not forced
/// (core answers from its 6 h cache when it can); forced after a rescan, a
/// link to Nexus, a rollback or an update.
pub async fn run_check(force: bool) {
    *CHECKING.write() = true;
    // Offline or API down: the last results stay, quietly. Quitting doesn't
    // wait for the network: what the check writes is each written whole or
    // not at all, and the next check does it again.
    if let Ok(payload) = call_untracked(move |c| hzmm_core::nexus::check_updates(c, force)).await {
        let outdated = payload.results.iter().filter(|r| r.outdated).count();
        let now = chrono::Utc::now().timestamp_millis();
        *RESULTS.write() = payload.results;
        if outdated > 0 {
            // What the update buttons can do, for a key's account.
            spawn_forever(async {
                check_account().await;
            });
        }
        if announces(force, payload.checked_at, now, outdated, NOTIFIED.with(Cell::get)) {
            NOTIFIED.with(|n| n.set(true));
            let t = t();
            crate::shell::notify(t.updatesAvailable, &t.updateNotifyBody.replacen("{n}", &outdated.to_string(), 1));
        }
    }
    *CHECKING.write() = false;
}

/// Whether a check's answer gets the system notification: only the start-up
/// kind (not forced) and only a fresh network check (not the 6 h cache's
/// replay, which would announce the same verdict at every start), with
/// updates; once a session.
fn announces(force: bool, checked_at: i64, now: i64, outdated: usize, notified: bool) -> bool {
    let fresh = checked_at > 0 && now - checked_at < 120_000;
    !force && fresh && outdated > 0 && !notified
}

fn update_file(info: &UpdateCheckResult) -> impl std::future::Future<Output = Result<(), String>> {
    let mod_id = info.mod_id;
    let file_id = info.latest_file_id.flatten();
    let version = info.latest_version.clone().flatten().filter(|v| !v.is_empty());
    async move {
        let Some(file_id) = file_id.filter(|id| *id > 0) else { return Err("Invalid file id".to_string()) };
        call(move |c| hzmm_core::nexus::update_file(c, mod_id, file_id, version.as_deref()))
            .await
            .map(|_| on_file_landed(mod_id, file_id))
            .map_err(|e| e.message)
    }
}

/// A row's update button. Without an API key, or with a free account's, the
/// download link can't be had: Nexus opens instead.
pub fn handle_update_mod(info: UpdateCheckResult) {
    if *UPDATE_ALL_BUSY.peek() {
        return;
    }
    if !can_download() {
        open_update_page(&info);
        return;
    }
    if UPDATE_BUSY.with(Cell::get) {
        return;
    }
    guard_game_running(move |_| {
        // Checked again: this may run after the game-running question.
        if UPDATE_BUSY.with(Cell::get) {
            return;
        }
        UPDATE_BUSY.with(|b| b.set(true));
        set_updating(Some(info.mod_id));
        let info = info.clone();
        spawn_forever(async move {
            if !account_refused(Some(info.clone())).await {
                let t = t();
                match update_file(&info).await {
                    Ok(()) => {
                        add_toast(t.updateModSuccess, ToastKind::Success);
                        refresh_mods(false).await;
                        run_check(true).await;
                    }
                    Err(message) => show_error_toast(t.updateModFailed, &message),
                }
            }
            UPDATE_BUSY.with(|b| b.set(false));
            set_updating(None);
        });
    });
}

/// One at a time, so progress stays readable and Nexus isn't hammered.
/// Failures are counted, not fatal.
async fn update_all(targets: Vec<UpdateCheckResult>) {
    if UPDATE_BUSY.with(Cell::get) {
        return;
    }
    UPDATE_BUSY.with(|b| b.set(true));
    *UPDATE_ALL_BUSY.write() = true;
    if account_refused(None).await {
        UPDATE_BUSY.with(|b| b.set(false));
        *UPDATE_ALL_BUSY.write() = false;
        return;
    }
    let (mut ok, mut failed) = (0, 0);
    let total = targets.len();
    for (i, info) in targets.iter().enumerate() {
        set_updating(Some(info.mod_id));
        *UPDATE_ALL_PROGRESS.write() = Some((i + 1, total));
        match update_file(info).await {
            Ok(()) => ok += 1,
            Err(_) => failed += 1,
        }
    }
    UPDATE_BUSY.with(|b| b.set(false));
    set_updating(None);
    *UPDATE_ALL_BUSY.write() = false;
    *UPDATE_ALL_PROGRESS.write() = None;
    let t = t();
    let failures = if failed > 0 { format!(" / {failed} ✕") } else { String::new() };
    add_toast(format!("{}: {ok} ✓{failures}", t.updateAllDone), if failed > 0 { ToastKind::Warning } else { ToastKind::Success });
    refresh_mods(false).await;
    run_check(true).await;
}

/// One question for the whole batch while the game runs, not one per mod.
pub fn handle_update_all() {
    if *UPDATE_ALL_BUSY.peek() || UPDATE_BUSY.with(Cell::get) || !can_download() {
        return;
    }
    let targets: Vec<UpdateCheckResult> =
        RESULTS.peek().iter().filter(|r| r.outdated && r.latest_file_id.flatten().is_some_and(|id| id != 0)).cloned().collect();
    if targets.is_empty() {
        return;
    }
    guard_game_running(move |_| {
        spawn_forever(update_all(targets.clone()));
    });
}

#[cfg(test)]
mod tests {
    use super::{announces, settle, update_map_key, update_page};
    use hzmm_core::types::UpdateCheckResult;

    fn offer(mod_id: i64, file_id: i64) -> UpdateCheckResult {
        UpdateCheckResult { mod_id, outdated: true, latest_file_id: Some(Some(file_id)), ..Default::default() }
    }

    #[test]
    fn a_landed_file_settles_only_the_offer_of_that_file() {
        // Two files of one page, and another mod.
        let mut results = vec![offer(200, 645), offer(200, 640), offer(143, 645)];
        assert!(settle(&mut results, 200, 645));
        assert_eq!(results.iter().map(|r| r.outdated).collect::<Vec<_>>(), [false, true, true]);
        // Settled already; another file than the one offered (an older one).
        assert!(!settle(&mut results, 200, 645));
        assert!(!settle(&mut results, 143, 600));
        assert_eq!(results.iter().filter(|r| r.outdated).count(), 2);
    }

    #[test]
    fn the_update_page_is_the_files_download_when_its_link_comes_back() {
        let page = "https://www.nexusmods.com/humanitz/mods/200";
        assert_eq!(update_page(&offer(200, 645), true), format!("{page}?tab=files&file_id=645&nmm=1"));
        assert_eq!(update_page(&offer(200, 645), false), page);
        // Which file it is isn't known.
        assert_eq!(update_page(&UpdateCheckResult { mod_id: 200, outdated: true, ..Default::default() }, true), page);
    }

    #[test]
    fn only_a_fresh_start_up_check_with_updates_announces_once() {
        let now = 1_800_000_000_000;
        // At start-up, Nexus just asked: two mods have updates.
        assert!(announces(false, now - 3_000, now, 2, false));
        // The 6 h cache's answer, or one without a time.
        assert!(!announces(false, now - 3 * 3_600_000, now, 2, false));
        assert!(!announces(false, 0, now, 2, false));
        // A rescan (forced), nothing outdated, or already announced.
        assert!(!announces(true, now - 3_000, now, 2, false));
        assert!(!announces(false, now - 3_000, now, 0, false));
        assert!(!announces(false, now - 3_000, now, 2, true));
    }

    #[test]
    fn keys_ignore_disabled_and_order_prefixes() {
        assert_eq!(update_map_key("Foo.pak"), "foo.pak");
        assert_eq!(update_map_key("Foo.pak.disabled"), "foo.pak");
        assert_eq!(update_map_key("z1_Foo.pak"), "foo.pak");
        assert_eq!(update_map_key("zz12_Foo.pak.DISABLED"), "foo.pak");
        assert_eq!(update_map_key("010_Foo.pak"), "foo.pak");
        assert_eq!(update_map_key("z123_Foo.pak"), "z123_foo.pak");
        assert_eq!(update_map_key("10_Foo.pak"), "10_foo.pak");
        assert_eq!(update_map_key("z_Foo.pak"), "z_foo.pak");
    }
}
