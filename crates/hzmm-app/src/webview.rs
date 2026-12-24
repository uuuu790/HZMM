//! WebView2 as the window's page: its browser settings that wry leaves on,
//! its failures for the log, links it would open in a window of its own, and
//! what follows when the page is gone.
//!
//! Chromium's browser process was Electron's main process: when it crashed,
//! 1.x was gone, and the player started it again. WebView2's is a process
//! of its own, so HZMM goes on without its page: an empty window with no
//! caption buttons, while Dioxus waits for the dead page and runs no task
//! any more, quitting included. HZMM therefore ends then and starts again
//! ([`page_lost`]).

use crate::bridge::call;
use dioxus::desktop::tao::window::Window;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// RivaTuner Statistics Server (it comes with MSI Afterburner) loads its
/// hooks into every program that uses Direct3D, WebView2's processes
/// included, and there they can crash them: on 2026-12-23 it wrote into a
/// dxgi.dll the browser process had just unloaded (access violation in
/// RTSSHooks64.dll, seconds after the start). It leaves Chrome and Edge
/// alone by profiles of its own, and any program that says so by this name:
/// 0 in the environment, or a DWORD 0 the exe exports.
const RTSS_OPT_OUT: &str = "RTSSHooksCompatibility";

/// The export, for HZMM's own process (build.rs puts it in the exe's table).
#[no_mangle]
#[used]
#[allow(non_upper_case_globals)]
pub static RTSSHooksCompatibility: u32 = 0;

/// The environment, for WebView2's processes: they inherit it from HZMM.
/// Before the window is made.
pub fn keep_rtss_out() {
    if std::env::var_os(RTSS_OPT_OUT).is_none() {
        std::env::set_var(RTSS_OPT_OUT, "0");
        *SET_HERE.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }
}

/// WebView2 runs, and starts its further processes itself: the variable goes
/// again, or the game HZMM starts would lose RivaTuner's display.
fn let_rtss_in_again() {
    if std::mem::take(&mut *SET_HERE.lock().unwrap_or_else(|e| e.into_inner())) {
        std::env::remove_var(RTSS_OPT_OUT);
    }
}

static SET_HERE: Mutex<bool> = Mutex::new(false);

/// What WebView2 is started with; a test run (rust/try-app.ps1) adds its own
/// `extra` switches, such as the DevTools port.
///
/// Text and icons come out as Electron drew them:
/// - Edge takes the contrast and gamma of text from Windows' ClearType
///   settings for the display, which on many PCs are only an empty registry
///   key: DirectWrite's defaults then, and light text on dark is thinner and
///   dimmer than in 1.x. Electron kept Chromium's own: full contrast and the
///   sRGB curve (0).
/// - Edge draws with Skia's Graphite, which smooths curves and slanted lines
///   with fewer shades than the renderer Electron has (Ganesh).
pub fn browser_switches(extra: Option<&str>) -> String {
    // The first three, and the autoplay switch, are wry's own defaults, which
    // any given switches replace.
    let mut off = vec!["msWebOOUI", "msPdfOOUI", "msSmartScreenProtection", "SkiaGraphite"];
    let mut switches = String::from("--autoplay-policy=no-user-gesture-required --text-contrast=1 --text-gamma=0");
    for switch in extra.unwrap_or_default().split_whitespace() {
        // Chromium takes only the last such list.
        match switch.strip_prefix("--disable-features=") {
            Some(more) => off.extend(more.split(',').filter(|f| !off.contains(f)).collect::<Vec<_>>()),
            None => switches.push_str(&format!(" {switch}")),
        }
    }
    format!("--disable-features={} {switches}", off.join(","))
}

/// Once, when the window's page is up (the App's first render).
#[cfg(windows)]
pub fn set_up() {
    use dioxus::desktop::wry::WebViewExtWindows;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2ProcessFailedEventArgs2, ICoreWebView2Settings4, COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_REASON,
    };
    use webview2_com::ProcessFailedEventHandler;
    use windows::core::Interface;

    let_rtss_in_again();
    let ctx = dioxus::desktop::window();
    let webview = ctx.webview.webview();
    let warn = |what: &str, e: windows::core::Error| crate::bridge::core().log.warn(format!("WebView2: {what}: {e}"));

    // Edge's autofill (it offers what was typed into a field before), which
    // Electron doesn't have. wry turns off the status bar, the browser's
    // keys, pinch zoom and swiping to another page.
    if let Err(e) = unsafe { webview.Settings() }
        .and_then(|s| s.cast::<ICoreWebView2Settings4>())
        .and_then(|s| unsafe { s.SetIsGeneralAutofillEnabled(false) })
    {
        warn("its autofill stays on", e);
    }

    // Electron's render-process-gone, for the log: wry doesn't pass
    // WebView2's ProcessFailed on.
    let window = ctx.clone();
    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        unsafe { args.ProcessFailedKind(&mut kind)? };
        let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
        let mut exit_code = 0i32;
        if let Ok(args2) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
            unsafe {
                let _ = args2.Reason(&mut reason);
                let _ = args2.ExitCode(&mut exit_code);
            }
        }
        let what = format!("WebView2 process failed: {} ({}, exit code {exit_code})", failed_kind(kind.0), failed_reason(reason.0));
        crate::bridge::core().log.error(&what);
        if takes_the_page(kind.0) {
            page_lost(&window.window, what);
        }
        Ok(())
    }));
    let mut token = 0i64;
    if let Err(e) = unsafe { webview.add_ProcessFailed(&handler, &mut token) } {
        warn("no process-failed events", e);
    }

    // Electron's did-fail-load. A navigation the app refused itself (the
    // page never leaves) is no failure.
    let handler = webview2_com::NavigationCompletedEventHandler::create(Box::new(|_, args| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_WEB_ERROR_STATUS, COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED};
        let Some(args) = args else { return Ok(()) };
        let mut ok = windows::core::BOOL::default();
        unsafe { args.IsSuccess(&mut ok)? };
        if !ok.as_bool() {
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            unsafe { args.WebErrorStatus(&mut status)? };
            if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                crate::bridge::core().log.error(format!("Failed to load the page: WebView2 error status {}", status.0));
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    if let Err(e) = unsafe { webview.add_NavigationCompleted(&handler, &mut token) } {
        warn("no navigation events", e);
    }

    // Electron's setWindowOpenHandler: never a second window (wry refuses
    // them as well). A web page asked for one opens in the browser through
    // shell:open-external's checks; anything else opens nothing. The page
    // script turns link presses into the app's own opening first, so this
    // only meets what it missed (window.open, the debug build's context menu).
    let handler = webview2_com::NewWindowRequestedEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe { args.SetHandled(true)? };
        let mut uri = windows::core::PWSTR::null();
        unsafe { args.Uri(&mut uri)? };
        let uri = webview2_com::take_pwstr(uri);
        if let Some(url) = crate::shell::new_window_target(&uri) {
            open_external_from_webview(url.to_string());
        }
        Ok(())
    }));
    let mut token = 0i64;
    if let Err(e) = unsafe { webview.add_NewWindowRequested(&handler, &mut token) } {
        warn("no new-window events", e);
    }
}

#[cfg(not(windows))]
pub fn set_up() {
    let_rtss_in_again();
}

/// As `shell::open_external`, from WebView2's own events: they come outside
/// any Dioxus task, but inside the tokio runtime the window runs in.
#[cfg(windows)]
fn open_external_from_webview(url: String) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn(async move {
                call(move |c| hzmm_core::settings::open_external(c, &url)).await;
            });
        }
        Err(_) => crate::bridge::core().log.warn("A link the page asked to open in a new window could not be opened"),
    }
}

/// COREWEBVIEW2_PROCESS_FAILED_KIND
#[cfg(windows)]
fn failed_kind(kind: i32) -> &'static str {
    match kind {
        0 => "browser process exited",
        1 => "page process exited",
        2 => "page process unresponsive",
        3 => "frame process exited",
        4 => "utility process exited",
        5 => "sandbox helper exited",
        6 => "GPU process exited",
        7 => "plugin process exited",
        8 => "plugin broker exited",
        _ => "other process exited",
    }
}

/// The browser process takes the whole WebView2 with it, the page process
/// the page. The others are started again by the browser process.
#[cfg(windows)]
fn takes_the_page(kind: i32) -> bool {
    matches!(kind, 0 | 1)
}

/// COREWEBVIEW2_PROCESS_FAILED_REASON
#[cfg(windows)]
fn failed_reason(reason: i32) -> &'static str {
    match reason {
        0 => "unexpected",
        1 => "unresponsive",
        2 => "terminated",
        3 => "crashed",
        4 => "launch failed",
        5 => "out of memory",
        6 => "profile deleted",
        _ => "unknown reason",
    }
}

// --- The page is gone --------------------------------------------------------

/// The launch that follows a lost page: how many came in a row, this one
/// included.
pub const PAGE_LOST_FLAG: &str = "--hzmm-page-lost";
/// A page lost right after the start again and again: HZMM says so instead
/// of starting once more.
const MAX_IN_A_ROW: u32 = 3;
/// A page that lived this long was no failed start: the count begins again.
const STEADY: Duration = Duration::from_secs(60);

static LAUNCHED: LazyLock<Instant> = LazyLock::new(Instant::now);
/// The nxm links under way, for the launch after a lost page to take up.
static LINKS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// First thing in main: what `STEADY` counts from.
pub fn mark_launch() {
    LazyLock::force(&LAUNCHED);
}

/// An nxm link's install begins; `link_done` when it is over.
pub fn link_under_way(url: &str) {
    LINKS.lock().unwrap_or_else(|e| e.into_inner()).push(url.to_string());
}

pub fn link_done(url: &str) {
    let mut links = LINKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = links.iter().position(|l| l == url) {
        links.remove(i);
    }
}

/// What follows once the core work under way is done.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// HZMM starts again: the how manieth time in a row.
    StartAgain(u32),
    /// It keeps happening: the error box, then the end.
    Say,
    /// Nobody looks at the window (in the tray, minimized), or the Windows
    /// session ends: only the end. A window that comes up by itself would
    /// cover a game; the next launch, an nxm link's included, starts as
    /// usual.
    End,
}

fn next(for_nobody: bool, in_a_row: u32) -> Next {
    match in_a_row {
        _ if for_nobody => Next::End,
        n if n < MAX_IN_A_ROW => Next::StartAgain(n + 1),
        _ => Next::Say,
    }
}

/// How many launches in a row lost their page before this one lost its own.
fn lost_before(args: &[String], up: Duration) -> u32 {
    if up >= STEADY {
        return 0;
    }
    args.iter().position(|a| a == PAGE_LOST_FLAG).and_then(|i| args.get(i + 1)?.parse().ok()).unwrap_or(0)
}

/// The arguments of the launch that follows (without the wait for this
/// process, `app::relaunch_args`): the count, and an nxm link this one
/// didn't get to finish.
fn start_again_args(in_a_row: u32, link: Option<String>) -> Vec<String> {
    [PAGE_LOST_FLAG.to_string(), in_a_row.to_string()].into_iter().chain(link).collect()
}

/// The page is gone for good (`what` says how). On the window's thread, but
/// outside Dioxus, whose tasks may never run again: a thread of its own lets
/// the core work under way end, as quitting does, and ends the process.
#[cfg_attr(not(windows), allow(dead_code))]
fn page_lost(window: &Window, what: String) {
    let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let away = !crate::shell::try_hidden() && (window.is_minimized() || (crate::shell::started() && !window.is_visible()));
    let next = next(away || crate::shell::session_is_ending(), lost_before(&args, LAUNCHED.elapsed()));
    let link = LINKS.lock().unwrap_or_else(|e| e.into_inner()).last().cloned();
    crate::shell::end_without_page(window, move || {
        let core = crate::bridge::core();
        match next {
            Next::StartAgain(n) => {
                let exe = core.dirs.exe_path.to_string_lossy().into_owned();
                let folder = core.dirs.exe_path.parent().map(|p| p.to_string_lossy().into_owned());
                let launch: Vec<String> = [exe.clone()].into_iter().chain(start_again_args(n, link)).collect();
                match core.sys.spawn_detached(&exe, &crate::app::relaunch_args(std::process::id(), &launch), folder.as_deref()) {
                    Ok(()) => core.log.info(format!("HZMM lost its page and starts again ({n} of at most {MAX_IN_A_ROW} times in a row)")),
                    Err(e) => {
                        core.log.error(format!("HZMM lost its page and could not start again: {}", e.message));
                        say(&what);
                    }
                }
            }
            Next::Say => {
                core.log.error("HZMM keeps losing its page: it doesn't start again by itself");
                say(&what);
            }
            Next::End => core.log.info("HZMM lost its page with its window away or the Windows session ending: it closes"),
        }
    });
}

/// The crash box: what failed, and where the log is.
fn say(what: &str) {
    let core = crate::bridge::core();
    let text = hzmm_core::main_text::main_text(&hzmm_core::locale::current_locale(core));
    let log = core.log.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    crate::native_box::error(text.crashed, &format!("{what}\n\n{log}"), text.close_button);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_test_runs_switches_join_hzmms_own() {
        let own = "--autoplay-policy=no-user-gesture-required --text-contrast=1 --text-gamma=0";
        assert_eq!(browser_switches(None), format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,SkiaGraphite {own}"));
        assert_eq!(
            browser_switches(Some("--disable-features=msWebOOUI,CalculateNativeWinOcclusion  --remote-debugging-port=9222")),
            format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,SkiaGraphite,CalculateNativeWinOcclusion {own} --remote-debugging-port=9222")
        );
    }

    #[test]
    fn a_lost_page_starts_hzmm_again_but_not_for_ever() {
        assert_eq!(next(false, 0), Next::StartAgain(1));
        assert_eq!(next(false, 2), Next::StartAgain(3));
        assert_eq!(next(false, 3), Next::Say);
        // In the tray, minimized or as the session ends: no window comes up
        // by itself.
        assert_eq!(next(true, 0), Next::End);
        assert_eq!(next(true, 3), Next::End);
    }

    #[test]
    fn the_count_goes_from_launch_to_launch() {
        let soon = Duration::from_secs(5);
        assert_eq!(lost_before(&args(&["HZMM.exe"]), soon), 0);
        let link = "nxm://humanitz/mods/1/files/2?key=k&expires=1";
        let mut launch = args(&["HZMM.exe"]);
        launch.extend(start_again_args(2, Some(link.into())));
        let started: Vec<String> = args(&["HZMM.exe"]).into_iter().chain(crate::app::relaunch_args(4242, &launch)).collect();
        assert_eq!(lost_before(&started, soon), 2);
        // It ran well for a while: a new count.
        assert_eq!(lost_before(&started, STEADY), 0);
        assert_eq!(hzmm_core::app_update::updated_from(&started), Some(4242));
        assert_eq!(hzmm_core::nxm::find_nxm_url_in_args(&started).as_deref(), Some(link));
        // Cut off or not a number.
        assert_eq!(lost_before(&args(&["HZMM.exe", PAGE_LOST_FLAG]), soon), 0);
        assert_eq!(lost_before(&args(&["HZMM.exe", PAGE_LOST_FLAG, "x"]), soon), 0);
    }

    #[test]
    fn a_link_under_way_is_known_until_it_is_done() {
        let (a, b) = ("nxm://humanitz/mods/1/files/2", "nxm://humanitz/mods/3/files/4");
        link_under_way(a);
        link_under_way(b);
        link_done(b);
        link_done("nxm://humanitz/mods/5/files/6");
        assert_eq!(*LINKS.lock().unwrap(), [a]);
        link_done(a);
        assert!(LINKS.lock().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn only_the_browser_and_page_processes_take_the_page() {
        assert_eq!((0..10).filter(|k| takes_the_page(*k)).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn rivatuner_is_kept_out_only_while_webview2_starts() {
        std::env::remove_var(RTSS_OPT_OUT);
        keep_rtss_out();
        assert_eq!(std::env::var(RTSS_OPT_OUT).as_deref(), Ok("0"));
        let_rtss_in_again();
        assert_eq!(std::env::var_os(RTSS_OPT_OUT), None);
        // Set by the player: left as it is.
        std::env::set_var(RTSS_OPT_OUT, "1");
        keep_rtss_out();
        let_rtss_in_again();
        assert_eq!(std::env::var(RTSS_OPT_OUT).as_deref(), Ok("1"));
        std::env::remove_var(RTSS_OPT_OUT);
    }
}
