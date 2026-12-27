//! hooks/useAppInit.js: the game (path, version, running, launch), UE4SS,
//! the conflict and log dialogs, and the rescan.

use crate::bridge::{call, call_untracked};
use crate::hooks::confirm::{show_confirm, ConfirmVariant};
use crate::hooks::mods::refresh_mods;
use crate::hooks::toast::{add_toast, add_toast_with, ToastKind};
use crate::i18n::Texts;
use crate::state::{friendly_error_text, report_toast_options, t};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use hzmm_core::game::SetPath;
use hzmm_core::types::{GameVersionInfo, PakConflict, Ue4ssState, Ue4ssStatus};
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// launchState: idle → launching → confirmed → idle (the running flag takes
/// over from there).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LaunchState {
    Idle,
    Launching,
    Confirmed,
}

/// The UE4SS card's state: core's answer, plus the two the card sets itself
/// while an install or update runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ue4ssUi {
    Uninstalled,
    Installed,
    Update,
    Repair,
    Installing,
    Updating,
}

impl From<Ue4ssState> for Ue4ssUi {
    fn from(s: Ue4ssState) -> Ue4ssUi {
        match s {
            Ue4ssState::Uninstalled => Ue4ssUi::Uninstalled,
            Ue4ssState::Installed => Ue4ssUi::Installed,
            Ue4ssState::Update => Ue4ssUi::Update,
            Ue4ssState::Repair => Ue4ssUi::Repair,
        }
    }
}

impl Ue4ssUi {
    pub fn busy(self) -> bool {
        matches!(self, Ue4ssUi::Installing | Ue4ssUi::Updating)
    }
}

pub static GAME_PATH: GlobalSignal<Option<String>> = Signal::global(|| None);
pub static GAME_VERSION: GlobalSignal<Option<GameVersionInfo>> = Signal::global(|| None);
pub static IS_GAME_RUNNING: GlobalSignal<bool> = Signal::global(|| false);
pub static LAUNCH_STATE: GlobalSignal<LaunchState> = Signal::global(|| LaunchState::Idle);
pub static DETECTING: GlobalSignal<bool> = Signal::global(|| false);
pub static UE4SS_STATUS: GlobalSignal<Ue4ssUi> = Signal::global(|| Ue4ssUi::Uninstalled);
pub static UE4SS_PROGRESS: GlobalSignal<i32> = Signal::global(|| 0);
pub static UE4SS_VERSION: GlobalSignal<Option<String>> = Signal::global(|| None);
pub static CONFLICT_MODAL_OPEN: GlobalSignal<bool> = Signal::global(|| false);
pub static CONFLICTS: GlobalSignal<Option<Vec<PakConflict>>> = Signal::global(|| None);
pub static CONFLICT_SCANNING: GlobalSignal<bool> = Signal::global(|| false);
pub static LOG_MODAL_OPEN: GlobalSignal<bool> = Signal::global(|| false);
pub static LOG_LINES: GlobalSignal<Option<Vec<String>>> = Signal::global(|| None);
pub static LOG_LOADING: GlobalSignal<bool> = Signal::global(|| false);
pub static RESCANNING: GlobalSignal<bool> = Signal::global(|| false);
/// The pak "Make it win" is renaming, so the dialog disables just that row.
pub static MAKING_WIN: GlobalSignal<Option<String>> = Signal::global(|| None);

thread_local! {
    /// Bumped whenever the player's action or a repair notice sets the UE4SS
    /// status: the start-up comparison with GitHub, answered later, must not
    /// undo it.
    static UE4SS_ACTIONS: Cell<u64> = const { Cell::new(0) };
    /// The 30 s fallback that returns the launch button to idle when the game
    /// never shows up (Steam's launch dialog cancelled).
    static LAUNCH_TIMEOUT: RefCell<Option<Task>> = const { RefCell::new(None) };
    static CONFIRMED_TIMER: RefCell<Option<Task>> = const { RefCell::new(None) };
}

/// isProcessing.
pub fn is_processing() -> bool {
    UE4SS_STATUS.read().busy()
}

fn bump_ue4ss_actions() {
    UE4SS_ACTIONS.with(|a| a.set(a.get() + 1));
}

fn clear_launch_timeout() {
    if let Some(task) = LAUNCH_TIMEOUT.with(|t| t.borrow_mut().take()) {
        task.cancel();
    }
}

fn set_launch_state(state: LaunchState) {
    if *LAUNCH_STATE.peek() == state {
        return;
    }
    *LAUNCH_STATE.write() = state;
    if let Some(task) = CONFIRMED_TIMER.with(|t| t.borrow_mut().take()) {
        task.cancel();
    }
    if state == LaunchState::Confirmed {
        // The brief "confirmed" check mark goes back to idle on its own.
        let task = spawn_forever(async {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            CONFIRMED_TIMER.with(|t| t.borrow_mut().take());
            set_launch_state(LaunchState::Idle);
        });
        CONFIRMED_TIMER.with(|t| *t.borrow_mut() = Some(task));
    }
}

/// A launch under way is confirmed whenever the game runs (the TS effect
/// keyed on both): when the game shows up, and when it already ran as the
/// launch began.
fn launch_confirmed(running: bool, launch: LaunchState) -> bool {
    running && launch == LaunchState::Launching
}

fn confirm_launch_if_running() {
    if launch_confirmed(*IS_GAME_RUNNING.peek(), *LAUNCH_STATE.peek()) {
        // Launch confirmed: the fallback can't force idle later.
        clear_launch_timeout();
        set_launch_state(LaunchState::Confirmed);
    }
}

/// game:running pushes (and the first answer).
pub fn on_game_running(running: bool) {
    *IS_GAME_RUNNING.write() = running;
    confirm_launch_if_running();
}

/// ue4ss:progress pushes.
pub fn on_ue4ss_progress(progress: i32) {
    *UE4SS_PROGRESS.write() = progress;
}

/// game:vanilla-restored: a pending set from an older build's vanilla launch
/// (crash recovery) was handed back; the player should see why mods
/// reappeared.
pub fn on_vanilla_restored() {
    add_toast(t().vanillaRestored, ToastKind::Success);
    spawn_forever(refresh_mods(false));
}

/// ue4ss:needs-repair: an install found UE4SS's Mods folder gone and
/// recreated it empty; the card offers a repair.
pub fn on_ue4ss_needs_repair() {
    bump_ue4ss_actions();
    if !UE4SS_STATUS.peek().busy() {
        *UE4SS_STATUS.write() = Ue4ssUi::Repair;
    }
    add_toast(t().toastUe4ssNeedsRepair, ToastKind::Warning);
}

fn apply_ue4ss_status(status: &Ue4ssStatus) {
    *UE4SS_STATUS.write() = status.status.into();
    *UE4SS_VERSION.write() = status.version.clone();
}

/// UE4SS status and the game version both come from the game path: asked
/// again whenever it changes.
pub async fn refresh_game_info() {
    spawn_forever(async {
        if let Some(v) = call(hzmm_core::game::version).await {
            *GAME_VERSION.write() = Some(v);
        }
    });
    // Reads the game folder and asks GitHub, writing nothing: quitting
    // doesn't wait for it.
    let status = call_untracked(hzmm_core::ue4ss::status).await;
    // An install / update in progress keeps its state; its handler sets the result.
    if !UE4SS_STATUS.peek().busy() {
        *UE4SS_STATUS.write() = status.status.into();
    }
    *UE4SS_VERSION.write() = status.version;
}

pub fn handle_detect_path() {
    if *DETECTING.peek() {
        return;
    }
    *DETECTING.write() = true;
    spawn_forever(async {
        let (detected, _) = tokio::join!(call(hzmm_core::game::detect_path), tokio::time::sleep(Duration::from_millis(800)));
        if let Ok(path) = detected {
            let found = path.is_some();
            *GAME_PATH.write() = path;
            if found {
                tokio::join!(refresh_mods(false), refresh_game_info());
            }
        }
        *DETECTING.write() = false;
    });
}

pub fn handle_browse_path() {
    spawn_forever(async {
        let Some(folder) = crate::dialogs::select_folder().await else { return };
        let chosen = folder.clone();
        let Ok(result) = call(move |c| hzmm_core::game::set_path(c, &chosen)).await else { return };
        let t = t();
        match result {
            SetPath::Valid => {
                *GAME_PATH.write() = Some(folder);
                tokio::join!(refresh_mods(false), refresh_game_info());
            }
            SetPath::SelectSubfolder(suggestion) => {
                // They picked the folder above the game's: use the game's.
                let fixed = suggestion.clone();
                if let Ok(SetPath::Valid) = call(move |c| hzmm_core::game::set_path(c, &fixed)).await {
                    *GAME_PATH.write() = Some(suggestion);
                    tokio::join!(refresh_mods(false), refresh_game_info());
                    add_toast(t.pathAutoCorrected, ToastKind::Info);
                }
            }
            SetPath::PathNotFound | SetPath::NotGameFolder => add_toast(t.pathInvalid, ToastKind::Error),
        }
    });
}

async fn launch_now() {
    set_launch_state(LaunchState::Launching);
    // launch() returns as soon as Steam has the request, long before the game
    // shows up: the fallback is cleared when the launch is confirmed, or here
    // when it failed outright.
    clear_launch_timeout();
    let task = spawn_forever(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        LAUNCH_TIMEOUT.with(|t| t.borrow_mut().take());
        set_launch_state(LaunchState::Idle);
    });
    LAUNCH_TIMEOUT.with(|t| *t.borrow_mut() = Some(task));
    // The game may already run (started from Steam while the conflict
    // question was open): no running push comes then, as the answer didn't
    // change, so the launch is confirmed here. Steam still gets the request.
    confirm_launch_if_running();
    let launched = call(hzmm_core::game::launch).await;
    if matches!(launched, Ok(true)) {
        return;
    }
    set_launch_state(LaunchState::Idle);
    clear_launch_timeout();
    // Ok(false): the player just said no to Windows' administrator question.
    if let Err(e) = launched {
        let t = t();
        let raw = e.message;
        add_toast(
            if raw.contains("Game path not set") { t.toastEngineFailedNoPath.to_string() } else { format!("{}: {raw}", t.toastLaunchFailed) },
            ToastKind::Error,
        );
    }
}

/// Conflicts ask before launching instead of refusing: the scan reports every
/// shared resource whatever the load order, so a conflict settled with "Make
/// it win" never leaves the list.
pub fn handle_launch() {
    if *IS_GAME_RUNNING.peek() || *LAUNCH_STATE.peek() != LaunchState::Idle {
        return;
    }
    let count = CONFLICTS.peek().as_ref().map_or(0, Vec::len);
    if count > 0 {
        let t = t();
        show_confirm(
            t.conflictDetected,
            t.launchConflictConfirm.replacen("{n}", &count.to_string(), 1),
            || {
                spawn_forever(launch_now());
            },
            ConfirmVariant::Warning,
        );
        return;
    }
    spawn_forever(launch_now());
}

/// A failure that reads as the network's: GitHub or its download not
/// reached, or cut off. 1.x matched Chromium's net:: codes for those; the
/// transport here says "error sending request: …" for no answer (name
/// lookup, connection, TLS, a proxy, which adds " (through a proxy)"),
/// "request or response body error: …" for an answer cut off, and "HTTPS
/// could not be set up: …" when it can't make requests at all.
fn is_network_error(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    [
        "stalled",
        "download failed",
        "download blocked",
        "timed out",
        "rate limit",
        "net::",
        "enotfound",
        "econn",
        "error sending request",
        "request or response body error",
        "https could not be set up",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

/// What a failed UE4SS install shows: the toast, what its "Report this
/// problem" sends, and whether the local-zip hint follows it.
#[derive(Debug, PartialEq)]
struct Ue4ssFailure {
    message: String,
    report: String,
    network_hint: bool,
}

/// `from_zip`: the local-zip install, which downloads nothing (so no
/// network hint) and can be handed a zip that isn't UE4SS.
fn ue4ss_failure(t: &Texts, friendly: impl Fn(&str) -> String, raw: &str, from_zip: bool) -> Ue4ssFailure {
    let no_path = raw.contains("GAME_PATH_NOT_FOUND");
    let bad_zip = from_zip && raw.contains("INVALID_UE4SS_ZIP");
    let message = if no_path {
        t.toastEngineFailedNoPath.to_string()
    } else if bad_zip {
        t.toastEngineInvalidZip.to_string()
    } else {
        format!("{}: {}", t.toastEngineFailed, friendly(raw))
    };
    let report = if no_path || bad_zip { message.clone() } else { format!("{}: {raw}", t.toastEngineFailed) };
    // Network-shaped failures point at the local-zip fallback.
    Ue4ssFailure { message, report, network_hint: !from_zip && is_network_error(raw) }
}

/// A failed install's toasts, shown at once. The card's real status is
/// asked for after them (`apply_status_after_failure`): on a network where
/// GitHub doesn't answer, that takes the request's whole time limit.
fn show_ue4ss_failure(raw: &str, from_zip: bool) {
    let t = t();
    let failure = ue4ss_failure(t, friendly_error_text, raw, from_zip);
    add_toast_with(failure.message, ToastKind::Error, report_toast_options(failure.report));
    if failure.network_hint {
        add_toast(t.toastEngineNetworkHint, ToastKind::Error);
    }
}

/// After a failed install, the real status: an update that fails at the
/// download leaves the existing install intact, so not "Not Installed".
/// The card stays busy until it is known.
async fn apply_status_after_failure() {
    // Reads the game folder and asks GitHub, writing nothing: quitting
    // doesn't wait for it.
    let status = call_untracked(hzmm_core::ue4ss::status).await;
    *UE4SS_STATUS.write() = status.status.into();
    if status.version.is_some() {
        *UE4SS_VERSION.write() = status.version;
    }
}

/// The UE4SS card's Install / Update / Repair button.
pub fn handle_ue4ss_action() {
    let t = t();
    if GAME_PATH.peek().is_none() {
        add_toast(t.toastEngineFailedNoPath, ToastKind::Error);
        return;
    }
    let install = *UE4SS_STATUS.peek() == Ue4ssUi::Uninstalled;
    bump_ue4ss_actions();
    *UE4SS_STATUS.write() = if install { Ue4ssUi::Installing } else { Ue4ssUi::Updating };
    *UE4SS_PROGRESS.write() = 0;
    spawn_forever(async move {
        let t = crate::state::t();
        match call(hzmm_core::ue4ss::install).await {
            Ok(version) => {
                *UE4SS_STATUS.write() = Ue4ssUi::Installed;
                if !version.is_empty() {
                    *UE4SS_VERSION.write() = Some(version);
                }
                add_toast(t.toastEngineDone, ToastKind::Success);
            }
            Err(e) => {
                show_ue4ss_failure(&e.message, false);
                apply_status_after_failure().await;
            }
        }
    });
}

/// Local-zip fallback: a UE4SS release zip the player downloaded themselves
/// (networks where the app can't reach GitHub's CDN).
pub fn handle_ue4ss_manual_install() {
    let t = t();
    if GAME_PATH.peek().is_none() {
        add_toast(t.toastEngineFailedNoPath, ToastKind::Error);
        return;
    }
    let prev = *UE4SS_STATUS.peek();
    bump_ue4ss_actions();
    *UE4SS_STATUS.write() = Ue4ssUi::Installing;
    *UE4SS_PROGRESS.write() = 100; // no download phase: extract only
    spawn_forever(async move {
        let t = crate::state::t();
        let result: Result<Option<String>, String> = async {
            if call(hzmm_core::ue4ss::binaries_path).await.is_none() {
                return Err("GAME_PATH_NOT_FOUND".to_string());
            }
            let Some(zip) = crate::dialogs::select_ue4ss_zip().await else { return Ok(None) };
            call(move |c| hzmm_core::ue4ss::install_from_file(c, &zip)).await.map(Some).map_err(|e| e.message)
        }
        .await;
        match result {
            Ok(None) => *UE4SS_STATUS.write() = prev,
            Ok(Some(version)) => {
                *UE4SS_STATUS.write() = Ue4ssUi::Installed;
                *UE4SS_VERSION.write() = Some(if version.is_empty() { "manual".to_string() } else { version });
                add_toast(t.toastEngineDone, ToastKind::Success);
            }
            Err(raw) => {
                show_ue4ss_failure(&raw, true);
                apply_status_after_failure().await;
            }
        }
    });
}

pub fn handle_conflict_scan() {
    *CONFLICT_MODAL_OPEN.write() = true;
    *CONFLICT_SCANNING.write() = true;
    spawn_forever(async {
        let result = call(hzmm_core::conflicts::scan).await;
        *CONFLICTS.write() = Some(result.unwrap_or_default());
        *CONFLICT_SCANNING.write() = false;
    });
}

/// Make a pak win its conflict group (a load-order rename), then scan again
/// so the dialog shows the new winner.
pub fn handle_make_win(filename: String, competitors: Vec<String>) {
    if MAKING_WIN.peek().is_some() {
        return;
    }
    *MAKING_WIN.write() = Some(filename.clone());
    spawn_forever(async move {
        let t = t();
        match call(move |c| hzmm_core::mods::make_pak_win(c, &filename, &competitors)).await {
            Ok(_) => {
                add_toast(t.conflictMakeWinDone, ToastKind::Success);
                refresh_mods(false).await;
                if let Ok(conflicts) = call(hzmm_core::conflicts::scan).await {
                    *CONFLICTS.write() = Some(conflicts);
                }
            }
            Err(e) => add_toast(format!("{}: {}", t.conflictMakeWinFailed, friendly_error_text(&e.message)), ToastKind::Error),
        }
        *MAKING_WIN.write() = None;
    });
}

pub fn handle_open_logs() {
    *LOG_MODAL_OPEN.write() = true;
    *LOG_LOADING.write() = true;
    spawn_forever(async {
        let lines = call(|c| c.log.read_recent(100)).await;
        *LOG_LINES.write() = Some(lines);
        *LOG_LOADING.write() = false;
    });
}

pub fn handle_open_log_file() {
    spawn_forever(async {
        call(|c| {
            if let Ok(path) = c.log.path() {
                hzmm_core::settings::open_path(c, &path.to_string_lossy());
            }
        })
        .await;
    });
}

pub async fn handle_rescan() {
    if *RESCANNING.peek() {
        return;
    }
    *RESCANNING.write() = true;
    let rescan = async {
        call(hzmm_core::mods::invalidate).await;
        refresh_mods(false).await;
    };
    tokio::join!(rescan, tokio::time::sleep(Duration::from_millis(800)));
    *RESCANNING.write() = false;
}

/// Start-up: the game path, the cached version, the mods and UE4SS as the
/// disk has them; GitHub's latest release and Steam's version land later.
pub async fn init_game() {
    let path = call(hzmm_core::game::detect_path).await.ok().flatten();
    let found = path.is_some();
    *GAME_PATH.write() = path;
    if let Some(cached) = call(hzmm_core::game::version_cached).await {
        *GAME_VERSION.write() = Some(cached);
    }
    let actions_before = UE4SS_ACTIONS.with(Cell::get);
    let mods = async {
        if found {
            refresh_mods(false).await;
        }
    };
    let local = async { apply_ue4ss_status(&call(hzmm_core::ue4ss::local_status).await) };
    tokio::join!(mods, local);
    spawn_forever(async move {
        // Reads the game folder and asks GitHub, writing nothing: quitting
        // doesn't wait for it.
        let status = call_untracked(hzmm_core::ue4ss::status).await;
        // A player's action since start-up wins over this late answer.
        if UE4SS_ACTIONS.with(Cell::get) == actions_before {
            apply_ue4ss_status(&status);
        }
    });
    // Steam's version is slow: in the background.
    spawn_forever(async {
        if let Some(v) = call(hzmm_core::game::version).await {
            *GAME_VERSION.write() = Some(v);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_under_way_is_confirmed_while_the_game_runs() {
        assert!(launch_confirmed(true, LaunchState::Launching));
        assert!(!launch_confirmed(false, LaunchState::Launching));
        // Nothing to confirm: no launch, or one confirmed already.
        assert!(!launch_confirmed(true, LaunchState::Idle));
        assert!(!launch_confirmed(true, LaunchState::Confirmed));
    }

    #[test]
    fn ue4ss_failure_toasts() {
        let t = crate::i18n::texts("en");
        let friendly = |raw: &str| format!("<{raw}>");
        let failed = |raw: &str| format!("{}: {raw}", t.toastEngineFailed);

        // A download that stalls: the readable error, the raw one for the
        // report, and the local-zip hint.
        assert_eq!(
            ue4ss_failure(t, friendly, "Download stalled", false),
            Ue4ssFailure { message: failed("<Download stalled>"), report: failed("Download stalled"), network_hint: true }
        );
        // The local zip downloads nothing: no hint.
        assert!(!ue4ss_failure(t, friendly, "Download stalled", true).network_hint);
        assert!(!ue4ss_failure(t, friendly, "Access is denied", false).network_hint);
        // The transport's own failures (GitHub's API call, or the zip's
        // body cut off): no answer, through a proxy, cut off, no HTTPS.
        for raw in [
            "error sending request: No such host is known. (os error 11001)",
            "error sending request: invalid peer certificate: UnknownIssuer",
            "error sending request: tunnel error: unsuccessful (through a proxy)",
            "request or response body error: An existing connection was forcibly closed by the remote host. (os error 10054)",
            "HTTPS could not be set up: setting up TLS failed",
        ] {
            assert!(ue4ss_failure(t, friendly, raw, false).network_hint, "{raw}");
        }
        // GitHub answered: no hint.
        assert!(!ue4ss_failure(t, friendly, "GitHub API error: HTTP 404", false).network_hint);

        // Coded failures say what to do, and report just that.
        for from_zip in [false, true] {
            let no_path = ue4ss_failure(t, friendly, "GAME_PATH_NOT_FOUND", from_zip);
            assert_eq!(no_path.message, t.toastEngineFailedNoPath);
            assert_eq!(no_path.report, no_path.message);
        }
        let bad_zip = ue4ss_failure(t, friendly, "INVALID_UE4SS_ZIP", true);
        assert_eq!(bad_zip.message, t.toastEngineInvalidZip);
        assert_eq!(bad_zip.report, bad_zip.message);
        // Only the local-zip install is handed a zip.
        assert_eq!(ue4ss_failure(t, friendly, "INVALID_UE4SS_ZIP", false).message, failed("<INVALID_UE4SS_ZIP>"));
    }
}
