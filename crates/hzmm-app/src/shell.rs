//! What Electron's main process did for the window: showing it from the tray
//! or a second launch, quitting, the end of the Windows session, the
//! game-running check, the caption buttons and the window keys, the system
//! notification, links opened in the browser.

use crate::bridge::call;
use dioxus::core::spawn_forever;
use dioxus::desktop::tao::event::WindowEvent;
use dioxus::desktop::WindowCloseBehaviour;
use dioxus::signals::ReadableExt;
use hzmm_core::game::RunningPoller;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The exe's icon resource (build.rs: winresource names it 1).
pub const EXE_ICON_ID: u16 = 1;

/// First thing in main: a DLL asked for by its bare name is Windows' own,
/// never a file of that name beside the exe, which often runs from the
/// Downloads folder. (build.rs: the same for the DLLs the exe is linked to.)
pub fn load_only_windows_dlls() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Test runs (rust/try-app.ps1, debug builds): the window never shows and
/// nothing goes on the taskbar.
pub fn try_hidden() -> bool {
    cfg!(debug_assertions) && std::env::var_os("HZMM_TRY_HIDDEN_WINDOW").is_some()
}

static STARTED: AtomicBool = AtomicBool::new(false);

/// The interface replaced the splash: a failure from here on is a crash,
/// not a failed start.
pub fn mark_started() {
    STARTED.store(true, Ordering::SeqCst);
}

pub fn started() -> bool {
    STARTED.load(Ordering::SeqCst)
}

/// The window's icons from the exe: the small one (title, Alt+Tab) and the
/// taskbar's, each at the size Windows draws it.
#[cfg(windows)]
pub fn window_icons() -> (Option<dioxus::desktop::tao::window::Icon>, Option<dioxus::desktop::tao::window::Icon>) {
    use dioxus::desktop::tao::dpi::PhysicalSize;
    use dioxus::desktop::tao::platform::windows::IconExtWindows;
    use dioxus::desktop::tao::window::Icon;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON};
    let load = |w: i32, h: i32| {
        let size = (w > 0 && h > 0).then(|| PhysicalSize::new(w as u32, h as u32));
        Icon::from_resource(EXE_ICON_ID, size).ok()
    };
    unsafe { (load(GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)), load(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON))) }
}

// --- The window comes and goes ---------------------------------------------

static POLLER: OnceLock<Arc<RunningPoller>> = OnceLock::new();

/// Whether the game runs, checked for this window (TS startGameRunningPolling).
pub fn poller() -> Arc<RunningPoller> {
    POLLER.get_or_init(|| Arc::new(RunningPoller::default())).clone()
}

thread_local! {
    static WAS_MINIMIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Back from the tray or for a second launch: restored if minimized, shown,
/// in front. Shown again, it asks at once whether the game runs (the timer
/// skips while the window is away).
pub fn show_window() {
    let ctx = dioxus::desktop::window();
    let w = &ctx.window;
    // Quitting: the window is gone for good, even while core work ends.
    if try_hidden() || quitting() {
        return;
    }
    let was_hidden = !w.is_visible();
    if w.is_minimized() {
        w.set_minimized(false);
    }
    if was_hidden {
        w.set_visible(true);
    }
    w.set_focus();
    if was_hidden {
        let poller = poller();
        spawn_forever(async move {
            call(move |c| poller.window_shown(c)).await;
        });
    }
}

/// The window's own events (from the App's wry handler): its place for the
/// next launch, and the game check when it comes back from the taskbar.
pub fn on_window_event(event: &WindowEvent) {
    match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
            let ctx = dioxus::desktop::window();
            crate::window_state::track(&ctx.window);
            let minimized = ctx.window.is_minimized();
            if WAS_MINIMIZED.with(|m| m.replace(minimized)) && !minimized {
                let poller = poller();
                spawn_forever(async move {
                    call(move |c| poller.window_restored(c)).await;
                });
            }
        }
        // To another display, or its scale changed in Windows' settings.
        WindowEvent::ScaleFactorChanged { scale_factor, .. } => *crate::state::DISPLAY_SCALE.write() = *scale_factor,
        // Alt+F4 and the like (the caption's close button comes through
        // close_window). Dioxus then hides the window (its close behaviour
        // stays WindowHides until the app ends); when closing doesn't stop
        // at the tray, the app quits.
        WindowEvent::CloseRequested => {
            crate::window_state::save();
            if !closes_to_tray() {
                quit();
            }
        }
        _ => {}
    }
}

// --- Quitting and the end of the Windows session -----------------------------

/// How long quitting, or the end of the Windows session, waits for the core
/// work under way; then the process ends regardless.
pub const WORK_WAIT: Duration = Duration::from_secs(60);

static QUITTING: AtomicBool = AtomicBool::new(false);

/// The app is quitting: its window and tray icon are gone, the process only
/// waits for the core work under way.
pub fn quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

/// Quits the app: the tray's Quit, a close that doesn't stop at the tray,
/// the restart after an update. The window and the tray icon go at once, no
/// new core work starts, and the downloads under way stop with nothing they
/// fetched installed (bridge.rs): the window goes before the gate closes, so
/// a stopped download fails on no window that can be seen. The process ends
/// once the work under way is done (at most WORK_WAIT). 1.x's main thread
/// finished the handler it was in before it quit, so a restore or a mod
/// switch is never cut halfway.
pub fn quit() {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    leave_the_screen(&dioxus::desktop::window().window);
    let (done, finished) = tokio::sync::oneshot::channel();
    // A thread of its own: with a page that hangs, no Dioxus task runs any
    // more, and a process left behind with no window would keep the lock
    // that every later launch asks for.
    let thread = std::thread::Builder::new().name("hzmm-quit".into()).spawn(move || {
        finish_all_work();
        let _ = done.send(());
        std::thread::sleep(CLOSE_WAIT);
        crate::bridge::core().log.warn("The window didn't close: HZMM ends without it");
        std::process::exit(0);
    });
    if let Err(e) = thread {
        crate::bridge::core().log.warn(format!("Quitting without waiting for the core work under way: {e}"));
    }
    spawn_forever(async {
        let _ = finished.await;
        let window = dioxus::desktop::window();
        window.set_close_behavior(WindowCloseBehaviour::WindowCloses);
        window.close();
    });
}

/// How long the window gets to close once the core work is done.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// As `quit`, when the page is gone (webview.rs) and no Dioxus task may run
/// any more: `then` runs once the core work under way is done, and the
/// process ends. On the window's thread. A quit under way goes on instead.
pub fn end_without_page(window: &dioxus::desktop::tao::window::Window, then: impl FnOnce() + Send + 'static) {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    leave_the_screen(window);
    let thread = std::thread::Builder::new().name("hzmm-page-lost".into()).spawn(move || {
        finish_all_work();
        then();
        std::process::exit(0);
    });
    if let Err(e) = thread {
        crate::bridge::core().log.error(format!("HZMM ends at once: {e}"));
        std::process::exit(1);
    }
}

/// The window and the tray icon go, and no new core work starts. The window
/// first: a download the closed gate stops then fails on no window that can
/// be seen.
fn leave_the_screen(window: &dioxus::desktop::tao::window::Window) {
    crate::window_state::save();
    window.set_visible(false);
    crate::bridge::close_gate();
    crate::tray::hide();
}

/// Waits for the core work under way, at most `WORK_WAIT`.
fn finish_all_work() {
    if !finish_work(WORK_WAIT) {
        crate::bridge::core().log.warn(format!("Quitting with core work still under way after {} s", WORK_WAIT.as_secs()));
    }
}

/// Quitting, and the end of the Windows session: waits (at most `timeout`)
/// for the core work under way to end; false when some is still going. A
/// question an nxm link waits on (the game is running) is answered "don't
/// install": nobody is left to answer it, and the link would wait for it
/// until it timed out.
fn finish_work(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(core) = crate::bridge::try_core() {
            for q in hzmm_core::nxm::pending_game_running(core) {
                core.log.info(format!("nxm: mod {} file {} not installed: HZMM is closing before its game-running question was answered", q.mod_id, q.file_id));
                hzmm_core::nxm::answer_game_running(core, &q.request_id, false);
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if crate::bridge::wait_idle(left.min(Duration::from_millis(250))) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
    }
}

/// Logging off, restarting, shutting down, and Windows' Restart Manager
/// closing HZMM (for an installer or an update that needs it closed).
/// Windows first asks every top-level window whether the session may end
/// (WM_QUERYENDSESSION), and Microsoft has programs answer at once and
/// leave their cleanup to WM_ENDSESSION. HZMM says yes and stops nothing,
/// so a session end called off at that point (another program says no, or
/// the player) costs nothing, a download under way included, as in 1.x.
/// With core work under way it also sets the reason Windows' shutdown
/// screen shows for it: Microsoft's way for a program to have more than a
/// few seconds at WM_ENDSESSION, also with no window shown (in the tray, or
/// quitting). WM_ENDSESSION with FALSE (called off) clears it; with TRUE
/// HZMM closes, for good (`session_ends`): should the end still be called
/// off after that (Windows' screen offers it while a program is busy), no
/// word of it comes.
///
/// tao's own window for its thread's events hears of the session's end too,
/// in an order Windows decides, and ends tao's event loop at WM_ENDSESSION
/// with TRUE (any event after that panics in tao): it is watched as HZMM's
/// window is, so HZMM closes at whichever of the two hears of it first, and
/// tao never does.
#[cfg(windows)]
pub fn watch_session_end() {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    watch_session_end_of(windows::Win32::Foundation::HWND(dioxus::desktop::window().window.hwnd() as *mut std::ffi::c_void));
    #[cfg(debug_assertions)]
    start_try_slow_core_call();
}

#[cfg(not(windows))]
pub fn watch_session_end() {}

/// HZMM's `window`, and tao's event window on this thread (the window's),
/// go through `session_end_proc` first.
#[cfg(windows)]
fn watch_session_end_of(window: windows::Win32::Foundation::HWND) {
    let warn = |message: &str| {
        if let Some(core) = crate::bridge::try_core() {
            core.log.warn(message);
        }
    };
    if !watch_for_session_end(window, window) {
        warn("The end of the Windows session can't be watched: it may cut core work short");
        return;
    }
    let mut watched = false;
    for tao in tao_event_windows() {
        watched |= watch_for_session_end(tao, window);
    }
    if !watched {
        warn("tao's event window can't be watched for the end of the Windows session: should it hear of it first, HZMM may crash then");
    }
}

/// tao's windows for the events of this thread: one, its event loop's.
#[cfg(windows)]
fn tao_event_windows() -> Vec<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
    let mut found: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(find_tao_event_window), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    found
}

/// Test runs (debug builds; rust/try-window.ps1's session-end check): with
/// HZMM_TRY_SLOW_CORE_CALL_MS set, a core call that takes that long starts
/// with the window, for the end of the session to wait for.
#[cfg(all(windows, debug_assertions))]
fn start_try_slow_core_call() {
    let Some(ms) = std::env::var("HZMM_TRY_SLOW_CORE_CALL_MS").ok().and_then(|v| v.parse::<u64>().ok()) else { return };
    spawn_forever(async move {
        call(move |core| {
            core.log.info(format!("Test run: a core call that takes {ms} ms starts"));
            std::thread::sleep(Duration::from_millis(ms));
            core.log.info("Test run: the slow core call ends");
        })
        .await;
    });
}

/// The subclass's id, on HZMM's window beside tao's own (0 and 1), and on
/// tao's event window.
#[cfg(windows)]
const SESSION_END_SUBCLASS: usize = 0x485A_4D4D;

/// The class of tao's window for the events of its thread (tao 0.34,
/// event_loop.rs).
#[cfg(windows)]
const TAO_EVENT_WINDOW_CLASS: &str = "Tao Thread Event Target";

/// HZMM's reason for holding up the end of the session is set on its window.
#[cfg(windows)]
static SESSION_END_REASON_SET: AtomicBool = AtomicBool::new(false);

/// Windows asked whether the session may end, and nobody has called it off.
#[cfg(windows)]
static SESSION_END_ASKED: AtomicBool = AtomicBool::new(false);

/// The session ends (WM_ENDSESSION with TRUE came): HZMM is closing.
#[cfg(windows)]
static SESSION_ENDS: AtomicBool = AtomicBool::new(false);

/// Whether the Windows session is about to end. WebView2's processes may be
/// told, and gone, before HZMM is.
#[cfg(windows)]
pub fn session_is_ending() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
    SESSION_END_ASKED.load(Ordering::SeqCst) || unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0
}

#[cfg(not(windows))]
pub fn session_is_ending() -> bool {
    false
}

/// `hwnd` (HZMM's window, or tao's event window) goes through
/// `session_end_proc` first, which acts for HZMM's `window`.
#[cfg(windows)]
fn watch_for_session_end(hwnd: windows::Win32::Foundation::HWND, window: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::Shell::SetWindowSubclass;
    unsafe { SetWindowSubclass(hwnd, Some(session_end_proc), SESSION_END_SUBCLASS, window.0 as usize) }.as_bool()
}

/// EnumThreadWindows: tao's event windows among the thread's own go into
/// the `Vec<HWND>` at `found`.
#[cfg(windows)]
unsafe extern "system" fn find_tao_event_window(
    hwnd: windows::Win32::Foundation::HWND,
    found: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut class = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut class) };
    if is_tao_event_window_class(&class[..usize::try_from(len).unwrap_or(0)]) {
        unsafe { &mut *(found.0 as *mut Vec<windows::Win32::Foundation::HWND>) }.push(hwnd);
    }
    windows::Win32::Foundation::TRUE
}

/// Whether a window's class name, as GetClassNameW gives it, is tao's
/// event window's.
#[cfg(windows)]
fn is_tao_event_window_class(class: &[u16]) -> bool {
    class.iter().copied().eq(TAO_EVENT_WINDOW_CLASS.encode_utf16())
}

/// The session-end messages of HZMM's window and of tao's event window;
/// `data` is HZMM's window.
#[cfg(windows)]
unsafe extern "system" fn session_end_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use windows::Win32::Foundation::{HWND, LRESULT};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_ENDSESSION, WM_NCDESTROY, WM_QUERYENDSESSION};
    let window = HWND(data as *mut std::ffi::c_void);
    match msg {
        // Yes, at once (watch_session_end).
        WM_QUERYENDSESSION => {
            SESSION_END_ASKED.store(true, Ordering::SeqCst);
            let _ = catch_unwind(AssertUnwindSafe(|| session_end_asked(window)));
            return LRESULT(1);
        }
        // Called off: nothing had stopped.
        WM_ENDSESSION if wparam.0 == 0 => {
            SESSION_END_ASKED.store(false, Ordering::SeqCst);
            let _ = catch_unwind(AssertUnwindSafe(|| session_end_called_off(window)));
        }
        // The session ends: HZMM closes, at whichever window hears of it
        // first. At the other (its message may come in while the first is
        // handled) it goes no further, tao's own handling included.
        WM_ENDSESSION => {
            if !SESSION_ENDS.swap(true, Ordering::SeqCst) {
                let _ = catch_unwind(AssertUnwindSafe(|| session_ends(window, lparam)));
                std::process::exit(0);
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(session_end_proc), SESSION_END_SUBCLASS) };
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// WM_QUERYENDSESSION: with core work under way, HZMM's reason is set at
/// once, so that Windows gives that work its time at WM_ENDSESSION, also
/// with no window shown (without one there it gives a program a few
/// seconds).
#[cfg(windows)]
fn session_end_asked(window: windows::Win32::Foundation::HWND) {
    if SESSION_END_REASON_SET.load(Ordering::SeqCst) || !work_to_finish() {
        return;
    }
    if set_session_end_reason(window) {
        if let Some(core) = crate::bridge::try_core() {
            core.log.info("Windows asks whether the session may end: yes, with core work under way, HZMM's reason set for Windows' screen");
        }
    }
}

/// WM_ENDSESSION with FALSE: the end of the session was called off before
/// anything had stopped, and HZMM goes on; its reason goes.
#[cfg(windows)]
fn session_end_called_off(window: windows::Win32::Foundation::HWND) {
    if clear_session_end_reason(window) {
        if let Some(core) = crate::bridge::try_core() {
            core.log.info("The end of the Windows session was called off: HZMM goes on");
        }
    }
}

/// WM_ENDSESSION with TRUE, on the window's thread, once: the session ends,
/// or Restart Manager closes HZMM (the message's `lparam` tells which).
/// HZMM closes, its process ended by the caller once this returns: the
/// window's place is written, no new core work starts, the downloads under
/// way stop with nothing they fetched installed (bridge.rs), and the rest
/// of the work under way is finished (at most WORK_WAIT) with HZMM's reason
/// set, since the session may end any time once Windows has its answer.
/// With HZMM's reason set at WM_QUERYENDSESSION, Windows treats HZMM as a
/// program with a visible window, whatever it shows, and waits while its
/// screen shows the reason: the window and the tray icon go at once, as
/// when quitting (before the gate closes), so a player who calls the end
/// off on that screen finds nothing of HZMM left on the desktop that
/// doesn't answer (this thread waits here) until the work is done. Without
/// that reason Windows gives a program that shows no window 5 s here
/// (Microsoft's "Application Shutdown Changes in Windows Vista"): the window
/// stays as it is meanwhile, and the tray icon goes last.
#[cfg(windows)]
fn session_ends(window: windows::Win32::Foundation::HWND, lparam: windows::Win32::Foundation::LPARAM) {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    let reason_set_when_asked = SESSION_END_REASON_SET.load(Ordering::SeqCst);
    crate::window_state::save();
    if reason_set_when_asked {
        // Outside Dioxus here: the window itself, as tao hides it.
        let _ = unsafe { ShowWindow(window, SW_HIDE) };
        crate::tray::hide();
    }
    crate::bridge::close_gate();
    let core = crate::bridge::try_core();
    let cause = session_end_cause(lparam);
    if work_to_finish() {
        set_session_end_reason(window);
        if let Some(core) = core {
            core.log.info(format!("{cause}: HZMM closes once the core work under way is finished"));
        }
    }
    if !finish_work(WORK_WAIT) {
        if let Some(core) = core {
            core.log.warn(format!("{cause}: HZMM closes with core work still under way after {} s", WORK_WAIT.as_secs()));
        }
    }
    clear_session_end_reason(window);
    if !reason_set_when_asked {
        crate::tray::hide();
    }
    if let Some(core) = core {
        core.log.info(format!("{cause}: HZMM closes"));
    }
}

/// What ends the session, for the log, from WM_ENDSESSION's lParam (its
/// flags are the low 32 bits).
#[cfg(windows)]
fn session_end_cause(lparam: windows::Win32::Foundation::LPARAM) -> &'static str {
    use windows::Win32::UI::WindowsAndMessaging::{ENDSESSION_CLOSEAPP, ENDSESSION_LOGOFF};
    let flags = lparam.0 as u32;
    if flags & ENDSESSION_CLOSEAPP != 0 {
        "Windows' Restart Manager asks HZMM to close"
    } else if flags & ENDSESSION_LOGOFF != 0 {
        "The Windows session ends (logging off)"
    } else {
        "The Windows session ends (shutting down or restarting)"
    }
}

/// Whether core work is under way that the end of the session waits for:
/// an nxm link waiting on its game-running question holds a call, but is
/// answered at once then.
#[cfg(windows)]
fn work_to_finish() -> bool {
    let questions = crate::bridge::try_core().map_or(0, |core| hzmm_core::nxm::pending_game_running(core).len());
    crate::bridge::running() > questions
}

/// Sets HZMM's reason for holding up the end of the session, in the UI's
/// language, on its window (from the window's thread, as Windows requires),
/// for Windows' shutdown screen; once. Whether it is set.
#[cfg(windows)]
fn set_session_end_reason(window: windows::Win32::Foundation::HWND) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::System::Shutdown::ShutdownBlockReasonCreate;
    if SESSION_END_REASON_SET.load(Ordering::SeqCst) {
        return true;
    }
    let core = crate::bridge::try_core();
    let lang = core.map_or_else(|| "en".to_string(), |c| hzmm_core::locale::current_locale(c));
    let reason = HSTRING::from(crate::i18n::texts(&lang).sessionEndBusy);
    match unsafe { ShutdownBlockReasonCreate(window, &reason) } {
        Ok(()) => {
            SESSION_END_REASON_SET.store(true, Ordering::SeqCst);
            true
        }
        Err(e) => {
            if let Some(core) = core {
                core.log.warn(format!("HZMM's reason for Windows' shutdown screen can't be set: {e}"));
            }
            false
        }
    }
}

/// Clears HZMM's reason; whether it was set.
#[cfg(windows)]
fn clear_session_end_reason(window: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::System::Shutdown::ShutdownBlockReasonDestroy;
    let was_set = SESSION_END_REASON_SET.swap(false, Ordering::SeqCst);
    if was_set {
        let _ = unsafe { ShutdownBlockReasonDestroy(window) };
    }
    was_set
}

// --- The caption buttons (Electron's titleBarOverlay) and window keys --------

/// The minimize button, and Ctrl+M.
pub fn minimize_window() {
    if try_hidden() {
        return;
    }
    dioxus::desktop::window().window.set_minimized(true);
}

/// The maximize / restore button, when the page has its mouse (where a run
/// lays a window over it, that window takes the mouse and maximizes or
/// restores the window itself: snap_overlay.rs). In full screen it leaves
/// full screen instead: the window is back as it was before.
pub fn toggle_maximize_window() {
    if try_hidden() {
        return;
    }
    let ctx = dioxus::desktop::window();
    if ctx.window.fullscreen().is_some() {
        set_full_screen(false);
    } else {
        ctx.toggle_maximized();
    }
}

/// F11 (Electron's togglefullscreen): the window covers its whole display,
/// taskbar included; again, and it is back as it was.
pub fn toggle_full_screen() {
    set_full_screen(dioxus::desktop::window().window.fullscreen().is_none());
}

/// In or out of full screen on the display the window is on. Leaving puts
/// back the place, size and maximized state it had.
pub fn set_full_screen(full: bool) {
    use dioxus::desktop::tao::window::Fullscreen;
    if try_hidden() {
        return;
    }
    let ctx = dioxus::desktop::window();
    if full {
        hold_still_in_full_screen(&ctx.window);
    }
    FULL_SCREEN.store(full, Ordering::SeqCst);
    ctx.window.set_fullscreen(full.then_some(Fullscreen::Borderless(None)));
}

/// The window is in full screen (for its message handler, outside Dioxus).
static FULL_SCREEN: AtomicBool = AtomicBool::new(false);

/// In full screen the window holds still, as Electron's did (its frameless
/// window was all page there): the page's title-bar areas and resize edges
/// would move it, size it, or maximize it on a double click. Set up the
/// first time it goes full screen.
#[cfg(windows)]
fn hold_still_in_full_screen(window: &dioxus::desktop::tao::window::Window) {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::SetWindowSubclass;
    static WATCHED: AtomicBool = AtomicBool::new(false);
    if WATCHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let hwnd = HWND(window.hwnd() as *mut std::ffi::c_void);
    if !unsafe { SetWindowSubclass(hwnd, Some(full_screen_proc), FULL_SCREEN_SUBCLASS, 0) }.as_bool() {
        crate::bridge::core().log.warn("Full screen can't hold the window still: its title bar may move it");
    }
}

#[cfg(not(windows))]
fn hold_still_in_full_screen(_window: &dioxus::desktop::tao::window::Window) {}

/// The subclass's id beside tao's own and the session end's.
#[cfg(windows)]
const FULL_SCREEN_SUBCLASS: usize = 0x485A_4D46;

/// Moving, sizing, maximizing and restoring all come to the window as system
/// commands; in full screen (not minimized) they do nothing.
#[cfg(windows)]
unsafe extern "system" fn full_screen_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SC_MAXIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE, WM_NCDESTROY, WM_SYSCOMMAND};
    if msg == WM_SYSCOMMAND && FULL_SCREEN.load(Ordering::SeqCst) && !unsafe { IsIconic(hwnd) }.as_bool() {
        // The low four bits are the system's own.
        if matches!((wparam.0 & 0xFFF0) as u32, SC_MOVE | SC_SIZE | SC_MAXIMIZE | SC_RESTORE) {
            return LRESULT(0);
        }
    }
    if msg == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(full_screen_proc), FULL_SCREEN_SUBCLASS) };
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// The window's menu (WebView2 shows it for a right click on the title bar)
/// offers what can be done now, the usual thing in bold: Electron's window
/// saw to that each time it opened (Chromium's HWNDMessageHandler::
/// OnInitMenu), WebView2 shows it with everything enabled. And only Alt+Space
/// opens it by key (see `opens_no_menu`).
#[cfg(windows)]
pub fn keep_system_menu_right(window: &dioxus::desktop::tao::window::Window) {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::SetWindowSubclass;
    let hwnd = HWND(window.hwnd() as *mut std::ffi::c_void);
    if !unsafe { SetWindowSubclass(hwnd, Some(system_menu_proc), SYSTEM_MENU_SUBCLASS, 0) }.as_bool() {
        crate::bridge::core().log.warn("The title bar's menu can't be kept up to date");
    }
}

#[cfg(not(windows))]
pub fn keep_system_menu_right(_window: &dioxus::desktop::tao::window::Window) {}

/// The subclass's id beside the others on HZMM's window.
#[cfg(windows)]
const SYSTEM_MENU_SUBCLASS: usize = 0x485A_4D53;

#[cfg(windows)]
unsafe extern "system" fn system_menu_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnableMenuItem, GetSystemMenu, IsIconic, IsZoomed, SetMenuDefaultItem, MF_BYCOMMAND, MF_ENABLED, MF_GRAYED, WM_INITMENU, WM_NCDESTROY,
        WM_SYSCOMMAND,
    };
    if msg == WM_SYSCOMMAND && opens_no_menu(wparam.0, lparam.0) {
        return windows::Win32::Foundation::LRESULT(0);
    }
    if msg == WM_INITMENU {
        let menu = unsafe { GetSystemMenu(hwnd, false) };
        if menu.0 as usize == wparam.0 {
            let (minimized, maximized) = unsafe { (IsIconic(hwnd).as_bool(), IsZoomed(hwnd).as_bool()) };
            let (items, usual) = system_menu_items(FULL_SCREEN.load(Ordering::SeqCst), minimized, maximized);
            for (item, enabled) in items {
                let state = if enabled { MF_ENABLED } else { MF_GRAYED };
                let _ = unsafe { EnableMenuItem(menu, item, MF_BYCOMMAND | state) };
            }
            let _ = unsafe { SetMenuDefaultItem(menu, usual, 0) };
        }
    }
    if msg == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(system_menu_proc), SYSTEM_MENU_SUBCLASS) };
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Alt on its own, F10, or Alt with a letter: they ask for a menu bar's menu.
/// HZMM has no menu bar, but Windows would wait in its menu mode for the next
/// key or click all the same, and the page stands still meanwhile. Electron
/// kept Alt and F10 from Windows too.
#[cfg(windows)]
fn opens_no_menu(command: usize, key: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::SC_KEYMENU;
    (command & 0xFFF0) as u32 == SC_KEYMENU && key != b' ' as isize
}

/// The items of the window's menu, each with whether it can be used now, and
/// the one shown in bold.
#[cfg(windows)]
fn system_menu_items(full_screen: bool, minimized: bool, maximized: bool) -> ([(u32, bool); 5], u32) {
    use windows::Win32::UI::WindowsAndMessaging::{SC_MAXIMIZE, SC_MINIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE};
    let normal = !full_screen && !minimized && !maximized;
    (
        [
            (SC_RESTORE, minimized || maximized),
            (SC_MOVE, normal),
            (SC_SIZE, normal),
            (SC_MINIMIZE, !minimized),
            (SC_MAXIMIZE, !full_screen && !maximized),
        ],
        if maximized { SC_RESTORE } else { SC_MAXIMIZE },
    )
}

/// The close button, and Ctrl+W: to the tray or quit, as the setting says
/// (Electron's close handler read minimizeToTray each time).
pub fn close_window() {
    if closes_to_tray() {
        crate::window_state::save();
        dioxus::desktop::window().window.set_visible(false);
    } else {
        quit();
    }
}

/// Closing the window leaves HZMM in the tray: the player's setting, but not
/// for a copy in the Temp folder. Its notice (app.rs) says to close it and
/// open HZMM from the desktop; from the tray it would answer that launch.
fn closes_to_tray() -> bool {
    *crate::state::MINIMIZE_TO_TRAY.peek() && !*crate::state::IN_TEMP.peek()
}

/// A left-button press on one of the page's resize edges (layout.rs), which
/// stand in for the top of Electron's frameless window, where Windows itself
/// resized it: the system's resize starts as from a native edge (tao posts
/// WM_NCLBUTTONDOWN with the edge's hit-test code). The press that makes a
/// double click with the one before it on the top edge starts no resize:
/// WM_NCLBUTTONDBLCLK with HTTOP at the cursor is posted instead, as a double
/// click on a native top edge comes, and left to DefWindowProc. Not tried on
/// a real window yet: whether that maximizes the window vertically, as Snap
/// does on a native top edge; whether 1.x's frameless window did so; and
/// whether a quick double click's second press reaches the page at all once
/// the first press's resize has begun.
pub fn press_resize_edge(direction: dioxus::desktop::tao::window::ResizeDirection) {
    let ctx = dioxus::desktop::window();
    #[cfg(windows)]
    if let Some(at) = top_edge_double_click(direction) {
        double_click_top_edge(&ctx.window, at);
        return;
    }
    let _ = ctx.drag_resize_window(direction);
}

/// A press on a resize edge: when, where on the screen (physical pixels),
/// and on which edge.
#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
struct EdgePress {
    at: Instant,
    x: i32,
    y: i32,
    direction: dioxus::desktop::tao::window::ResizeDirection,
}

#[cfg(windows)]
thread_local! {
    /// The last press on a resize edge that didn't make a double click.
    static LAST_EDGE_PRESS: std::cell::Cell<Option<EdgePress>> = const { std::cell::Cell::new(None) };
}

/// Whether `press` makes a double click on the top edge with the press
/// `before` it, as Windows counts one on a window's frame: on the same edge,
/// within `time` of it, and inside the `size` rectangle centred on it.
#[cfg(windows)]
fn makes_double_click(before: Option<EdgePress>, press: EdgePress, time: Duration, size: (i32, i32)) -> bool {
    use dioxus::desktop::tao::window::ResizeDirection;
    before.is_some_and(|before| {
        press.direction == ResizeDirection::North
            && before.direction == press.direction
            && press.at.saturating_duration_since(before.at) <= time
            && (press.x - before.x).abs() <= size.0 / 2
            && (press.y - before.y).abs() <= size.1 / 2
    })
}

/// Where on the screen the press now on the edge `direction` makes a double
/// click on the top edge; None for any other press, which is kept for the
/// next. The press after a double click starts again. The time and the
/// cursor's place are read when the press reaches this handler (WebView2
/// passes it to the app first), not at the press itself, so this follows
/// Windows' own double-click test only approximately.
#[cfg(windows)]
fn top_edge_double_click(direction: dioxus::desktop::tao::window::ResizeDirection) -> Option<(i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_CXDOUBLECLK, SM_CYDOUBLECLK};
    let before = LAST_EDGE_PRESS.take();
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) }.ok()?;
    let press = EdgePress { at: Instant::now(), x: at.x, y: at.y, direction };
    // The system's own double-click time and rectangle.
    let time = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
    let size = unsafe { (GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK)) };
    if makes_double_click(before, press, time, size) {
        return Some((press.x, press.y));
    }
    LAST_EDGE_PRESS.set(Some(press));
    None
}

/// A double click at `x, y` on the window's own top edge, handed to Windows
/// as one on a native top edge would come. The page's press ends here, as
/// for tao's resize: the rest of it is Windows'.
#[cfg(windows)]
fn double_click_top_edge(window: &dioxus::desktop::tao::window::Window, (x, y): (i32, i32)) {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, HTTOP, WM_NCLBUTTONDBLCLK};
    let hwnd = HWND(window.hwnd() as *mut std::ffi::c_void);
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(Some(hwnd), WM_NCLBUTTONDBLCLK, WPARAM(HTTOP as usize), LPARAM(point_lparam(x, y)));
    }
}

/// A point on the screen as a mouse message carries it (MAKELPARAM): x in
/// the low word, y in the high one, each a signed 16-bit number.
#[cfg(windows)]
fn point_lparam(x: i32, y: i32) -> isize {
    ((u32::from(y as i16 as u16) << 16) | u32::from(x as i16 as u16)) as isize
}

/// ui:fit-window: grows the window just enough for content `needed` window
/// units wide, clamped to the screen's work area. Grow-only, never while
/// maximized or full screen; nudged back in when it now passes the right
/// edge.
pub fn fit_window(needed: f64) {
    let ctx = dioxus::desktop::window();
    let w = &ctx.window;
    if !needed.is_finite() || w.is_maximized() || w.fullscreen().is_some() {
        return;
    }
    let scale = w.scale_factor();
    let inner = w.inner_size();
    let Some((work_left, work_right)) = work_area_x(w) else { return };
    let work_width = (work_right - work_left).max(0) as f64;
    let target = (needed * scale).ceil().max(inner.width as f64).min(work_width);
    if target <= inner.width as f64 + scale {
        return;
    }
    let target = target as u32;
    w.set_inner_size(dioxus::desktop::tao::dpi::PhysicalSize::new(target, inner.height));
    // Measured on the page, as Electron's frameless window (all page) was:
    // tao's window rectangle also has the invisible resize border.
    if let (Ok(outer), Ok(page)) = (w.outer_position(), w.inner_position()) {
        if let Some(x) = nudged_x(page.x, target as i32, page.x - outer.x, work_left, work_right) {
            w.set_outer_position(dioxus::desktop::tao::dpi::PhysicalPosition::new(x, outer.y));
        }
    }
}

/// Where the window's rectangle goes when the page (its left edge at
/// `page_left`, `width` wide) now passes the work area's right edge: the page
/// pushed left until it ends there, never past the work area's left edge.
/// `border`, the invisible resize border left of the page, may then lie off
/// the work area (as Windows places it). None: the page ends inside.
fn nudged_x(page_left: i32, width: i32, border: i32, work_left: i32, work_right: i32) -> Option<i32> {
    (page_left + width > work_right).then(|| work_left.max(work_right - width) - border)
}

/// The left and right edges of the work area (screen minus taskbar) the
/// window is on, in physical pixels.
#[cfg(windows)]
fn work_area_x(w: &dioxus::desktop::tao::window::Window) -> Option<(i32, i32)> {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    let hwnd = HWND(w.hwnd() as *mut std::ffi::c_void);
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool().then_some((info.rcWork.left, info.rcWork.right))
    }
}

#[cfg(not(windows))]
fn work_area_x(w: &dioxus::desktop::tao::window::Window) -> Option<(i32, i32)> {
    let m = w.current_monitor()?;
    Some((m.position().x, m.position().x + m.size().width as i32))
}

/// shell:open-external: http(s) and plain mailto links, in the default browser.
pub fn open_external(url: String) {
    spawn_forever(async move {
        call(move |c| hzmm_core::settings::open_external(c, &url)).await;
    });
}

// --- Links in the page ---------------------------------------------------------

/// The app's own pages as WebView2 names them: Dioxus's page and the files of
/// the hzmm: protocol (page.rs).
const PAGE_HOSTS: [&str; 2] = ["dioxus.index.html", "hzmm.localhost"];

/// A press on a link in the page's HTML (hzmm.js linkBridge).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkPress {
    /// The href as written.
    pub href: String,
    /// The href resolved as 1.x's page resolved it, against a file: URL (the
    /// page's own parser does it); empty when it is no URL at all.
    #[serde(default)]
    pub url: String,
    /// A middle click; else a click (the left button, or Enter on the link).
    #[serde(default)]
    pub middle: bool,
    /// On an image map's area rather than a link.
    #[serde(default)]
    pub area: bool,
    /// The click asked for a new window: Ctrl or Shift held, or a target
    /// naming another window.
    #[serde(default)]
    pub new_window: bool,
}

/// A press on a link: what 1.x opened for it opens, through
/// shell:open-external's checks (http(s), or a plain mailto), its failures
/// logged.
pub fn open_link(press: &LinkPress) {
    if let Some(url) = link_target(press) {
        open_external(url.to_string());
    }
}

/// What a press on a link opens, as in 1.x. A click on a link reached the
/// README's and the Nexus description's own handlers, which passed a web or
/// mail link on as written, whatever keys were held. A middle click, or a
/// click on an image map's area that asked for a new window, became a request
/// for a new window (new_window_target) for the link as 1.x's page, a file:
/// URL, resolved it (`url`): a web page only for an href naming http(s)
/// itself. Any other press opened nothing.
fn link_target(press: &LinkPress) -> Option<&str> {
    if press.middle || press.area {
        return if press.middle || press.new_window { new_window_target(&press.url) } else { None };
    }
    let href = press.href.as_str();
    ["http:", "https:", "mailto:"]
        .iter()
        .any(|scheme| href.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme)))
        .then_some(href)
}

/// What a request for a new window opens (Electron's setWindowOpenHandler): a
/// web page, in the browser. The app's own pages (where a relative link leads;
/// in 1.x it led to a file: URL) and anything else open nothing.
pub fn new_window_target(url: &str) -> Option<&str> {
    hzmm_core::settings::web_url_host(url).is_some_and(|host| !PAGE_HOSTS.contains(&host.as_str())).then_some(url)
}

/// Opens a folder or file with its Windows default (shell.openPath).
pub fn open_path(path: String) {
    spawn_forever(async move {
        call(move |c| hzmm_core::settings::open_path(c, &path)).await;
    });
}

/// navigator.clipboard.writeText: plain text onto the Windows clipboard.
/// False when it can't be had (another program holding it).
#[cfg(windows)]
pub fn copy_text(text: &str) -> bool {
    #[cfg(debug_assertions)]
    if try_hidden() {
        crate::try_run::note("copyText", serde_json::json!(text));
        return true;
    }
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // Owned by the window: SetClipboardData fails for a clipboard opened
    // without one.
    let hwnd = HWND(dioxus::desktop::window().window.hwnd() as *mut std::ffi::c_void);
    unsafe {
        // A clipboard manager may hold it for a moment.
        let mut opened = false;
        for _ in 0..3 {
            if OpenClipboard(Some(hwnd)).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !opened {
            return false;
        }
        let copied = (|| {
            if EmptyClipboard().is_err() {
                return false;
            }
            let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else { return false };
            let ptr = GlobalLock(mem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(mem));
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(mem);
            // Accepted, the memory is the clipboard's.
            if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_err() {
                let _ = GlobalFree(Some(mem));
                return false;
            }
            true
        })();
        let _ = CloseClipboard();
        copied
    }
}

#[cfg(not(windows))]
pub fn copy_text(_text: &str) -> bool {
    false
}
/// A silent Windows notification (the renderer's `new Notification(...)`).
pub fn notify(title: &str, body: &str) {
    #[cfg(debug_assertions)]
    if try_hidden() {
        crate::try_run::note("notify", serde_json::json!([title, body]));
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        {
            let core = crate::bridge::core();
            crate::identity::register(core);
            if let Err(e) = toast(&title, &body) {
                core.log.warn(format!("Notification failed: {e}"));
            }
        }
    });
}

#[cfg(windows)]
fn toast(title: &str, body: &str) -> windows::core::Result<()> {
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    let xml = format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
        xml_escape(title),
        xml_escape(body)
    );
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let notification = ToastNotification::CreateToastNotification(&doc)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(hzmm_core::startup::APP_USER_MODEL_ID))?.Show(&notification)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::{link_target, new_window_target, nudged_x, LinkPress};
    use hzmm_core::settings::is_openable_external;

    fn click(href: &str) -> LinkPress {
        LinkPress { href: href.into(), ..Default::default() }
    }

    /// A middle click on `href`, which the page script resolved to `url` as
    /// on 1.x's page (a file: URL).
    fn middle(href: &str, url: &str) -> LinkPress {
        LinkPress { href: href.into(), url: url.into(), middle: true, ..Default::default() }
    }

    #[cfg(windows)]
    #[test]
    fn the_window_menu_offers_what_can_be_done_now() {
        use windows::Win32::UI::WindowsAndMessaging::{SC_MAXIMIZE, SC_MINIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE};
        let offered = |full_screen, minimized, maximized| {
            let (items, usual) = super::system_menu_items(full_screen, minimized, maximized);
            (items.into_iter().filter(|(_, enabled)| *enabled).map(|(item, _)| item).collect::<Vec<_>>(), usual)
        };
        assert_eq!(offered(false, false, false), (vec![SC_MOVE, SC_SIZE, SC_MINIMIZE, SC_MAXIMIZE], SC_MAXIMIZE));
        assert_eq!(offered(false, false, true), (vec![SC_RESTORE, SC_MINIMIZE], SC_RESTORE));
        assert_eq!(offered(false, true, false), (vec![SC_RESTORE, SC_MAXIMIZE], SC_MAXIMIZE));
        // Full screen holds still.
        assert_eq!(offered(true, false, false), (vec![SC_MINIMIZE], SC_MAXIMIZE));
    }

    #[cfg(windows)]
    #[test]
    fn of_the_menu_keys_only_alt_space_reaches_windows() {
        use windows::Win32::UI::WindowsAndMessaging::{SC_CLOSE, SC_KEYMENU};
        let menu = SC_KEYMENU as usize;
        assert!(super::opens_no_menu(menu, 0), "Alt on its own, F10");
        assert!(super::opens_no_menu(menu | 3, 0), "the low bits are Windows' own");
        assert!(super::opens_no_menu(menu, b'f' as isize));
        assert!(!super::opens_no_menu(menu, b' ' as isize));
        assert!(!super::opens_no_menu(SC_CLOSE as usize, 0));
    }

    #[test]
    fn a_click_passes_web_and_mail_links_on_as_written() {
        for href in ["https://www.nexusmods.com/humanitz/mods/82", "HTTP://example.com", "mailto:a@b.com"] {
            assert_eq!(link_target(&click(href)), Some(href));
        }
        // Whatever keys are held.
        let ctrl = LinkPress { new_window: true, ..click("https://example.com") };
        assert_eq!(link_target(&ctrl), Some("https://example.com"));
        for href in ["#install", "docs/readme.md", "//example.com/x", " https://example.com", "file:///C:/Windows/notepad.exe", "ftp://example.com", "tel:123", "é"] {
            assert_eq!(link_target(&click(href)), None, "{href}");
        }
    }

    #[test]
    fn a_mail_link_opens_only_when_plain() {
        // What reaches the system in the end: the press, then shell:open-external's checks.
        let opens = |href: &str| link_target(&click(href)).is_some_and(is_openable_external);
        assert!(opens("mailto:a@b.c?subject=x"));
        assert!(opens("https://example.com"));
        assert!(!opens("mailto:a@b.c?attach=C:\\x"));
        assert!(!opens("mailto:a@b.c#x"));
        assert!(!opens("mailto:a/b@c.com"));
    }

    #[test]
    fn a_middle_click_opens_web_pages_only() {
        assert_eq!(link_target(&middle("https://example.com", "https://example.com/")), Some("https://example.com/"));
        // Read as a browser reads an href.
        assert_eq!(link_target(&middle(" HTTP://example.com/a ", "http://example.com/a")), Some("http://example.com/a"));
        assert_eq!(link_target(&middle("ht\ttps://exam\nple.com", "https://example.com/")), Some("https://example.com/"));
        // Its own scheme without the slashes is a web page on a file: page.
        for href in ["http:example.com/x", "http:/example.com/x", "http:\\example.com\\x"] {
            assert_eq!(link_target(&middle(href, "http://example.com/x")), Some("http://example.com/x"), "{href:?}");
        }
        assert_eq!(link_target(&middle("mailto:a@b.com", "mailto:a@b.com")), None);
        // No URL at all.
        assert_eq!(link_target(&middle("http://exa mple.com", "")), None);
    }

    #[test]
    fn a_middle_click_on_a_relative_link_opens_nothing() {
        // On 1.x's page, a file: URL, these led to file: URLs, which never
        // opened ("//host/x" included, a web page on an http page).
        for (href, url) in [
            ("docs/readme.md", "file:///docs/readme.md"),
            ("#top", "file:///index.html#top"),
            ("//example.com/x", "file://example.com/x"),
            ("/\\example.com/x", "file://example.com/x"),
            ("\\\\example.com/x", "file://example.com/x"),
        ] {
            assert_eq!(link_target(&middle(href, url)), None, "{href:?}");
        }
        let area = LinkPress { href: "//example.com/x".into(), url: "file://example.com/x".into(), area: true, new_window: true, ..Default::default() };
        assert_eq!(link_target(&area), None);
    }

    #[test]
    fn an_image_map_area_opens_only_when_it_asks_for_a_new_window() {
        let area = |new_window: bool| LinkPress {
            href: "https://example.com".into(),
            url: "https://example.com/".into(),
            area: true,
            new_window,
            ..Default::default()
        };
        assert_eq!(link_target(&area(false)), None);
        assert_eq!(link_target(&area(true)), Some("https://example.com/"));
        // A middle click on one, as on a link.
        assert_eq!(link_target(&LinkPress { middle: true, ..area(false) }), Some("https://example.com/"));
    }

    #[test]
    fn a_new_window_request_opens_web_pages_but_never_the_app_own() {
        assert_eq!(new_window_target("https://www.nexusmods.com/"), Some("https://www.nexusmods.com/"));
        assert_eq!(new_window_target("http://example.com:8080/a?b#c"), Some("http://example.com:8080/a?b#c"));
        assert_eq!(new_window_target("http://dioxus.index.html/"), None);
        assert_eq!(new_window_target("http://hzmm.localhost/icon.png"), None);
        assert_eq!(new_window_target("about:blank"), None);
        assert_eq!(new_window_target("file:///C:/Windows/notepad.exe"), None);
    }

    #[test]
    fn link_presses_come_from_the_page_script_as_json() {
        let p: LinkPress = serde_json::from_value(serde_json::json!({
            "href": "https://a.b", "url": "https://a.b/", "middle": false, "area": true, "newWindow": true
        }))
        .unwrap();
        assert!(p.area && p.new_window && !p.middle);
        assert_eq!(p.url, "https://a.b/");
        // Only the href is needed.
        let bare: LinkPress = serde_json::from_value(serde_json::json!({ "href": "mailto:a@b.com" })).unwrap();
        assert_eq!(link_target(&bare), Some("mailto:a@b.com"));
    }

    #[test]
    fn escapes_xml() {
        assert_eq!(super::xml_escape(r#"<a & "b">'"#), "&lt;a &amp; &quot;b&quot;&gt;&apos;");
    }

    #[cfg(windows)]
    #[test]
    fn a_second_press_on_the_top_edge_soon_and_close_by_makes_a_double_click() {
        use super::{makes_double_click, EdgePress};
        use dioxus::desktop::tao::window::ResizeDirection;
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let press = |ms: u64, x: i32, y: i32, direction: ResizeDirection| EdgePress { at: start + Duration::from_millis(ms), x, y, direction };
        let top = |ms: u64, x: i32, y: i32| press(ms, x, y, ResizeDirection::North);
        let double = |before: Option<EdgePress>, now: EdgePress| makes_double_click(before, now, Duration::from_millis(500), (4, 4));
        // The first press: a resize.
        assert!(!double(None, top(0, 100, 3)));
        assert!(double(Some(top(0, 100, 3)), top(300, 101, 2)));
        assert!(double(Some(top(0, 100, 3)), top(500, 102, 5)));
        // Too late, too far, or on another part of the edge.
        assert!(!double(Some(top(0, 100, 3)), top(501, 100, 3)));
        assert!(!double(Some(top(0, 100, 3)), top(100, 103, 3)));
        assert!(!double(Some(top(0, 100, 3)), top(100, 100, 6)));
        assert!(!double(Some(press(0, 8, 3, ResizeDirection::NorthWest)), top(100, 8, 3)));
        // The corner keeps resizing on every press.
        assert!(!double(Some(press(0, 8, 3, ResizeDirection::NorthWest)), press(100, 8, 3, ResizeDirection::NorthWest)));
    }

    #[cfg(windows)]
    #[test]
    fn a_screen_point_goes_into_a_mouse_message_as_two_signed_words() {
        use super::point_lparam;
        assert_eq!(point_lparam(10, 20), (20 << 16) | 10);
        // A display left of or above the main one.
        let lparam = point_lparam(-5, -1920);
        assert_eq!((lparam & 0xFFFF) as u16 as i16, -5);
        assert_eq!(((lparam >> 16) & 0xFFFF) as u16 as i16, -1920);
        assert!(lparam >= 0);
    }

    #[cfg(windows)]
    #[test]
    fn tao_s_event_window_is_told_by_its_class_name() {
        use super::is_tao_event_window_class;
        let wide = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
        assert!(is_tao_event_window_class(&wide("Tao Thread Event Target")));
        // HZMM's own window (tao's default class), the tray icon's, and
        // names only alike.
        for other in ["Window Class", "tray_icon_app", "Tao Thread Event", "Tao Thread Event Target2", "tao thread event target", ""] {
            assert!(!is_tao_event_window_class(&wide(other)), "{other:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_log_tells_what_ends_the_session() {
        use super::session_end_cause;
        use windows::Win32::Foundation::LPARAM;
        use windows::Win32::UI::WindowsAndMessaging::{ENDSESSION_CLOSEAPP, ENDSESSION_CRITICAL, ENDSESSION_LOGOFF};
        let cause = |flags: u32| session_end_cause(LPARAM(flags as isize));
        assert!(cause(0).contains("shutting down"));
        assert!(cause(ENDSESSION_CRITICAL).contains("shutting down"));
        assert!(cause(ENDSESSION_LOGOFF).contains("logging off"));
        assert!(cause(ENDSESSION_LOGOFF | ENDSESSION_CRITICAL).contains("logging off"));
        assert!(cause(ENDSESSION_CLOSEAPP).contains("Restart Manager"));
        // The flags read the same when the lParam came sign-extended.
        assert!(session_end_cause(LPARAM(ENDSESSION_LOGOFF as i32 as isize)).contains("logging off"));
    }

    /// The end of the Windows session as Windows sends it, with tao's own
    /// event loop and its window for the thread's events, HZMM's subclass on
    /// that window and on a stand-in for HZMM's window, and the core behind
    /// the app's gate. HZMM ends the process at WM_ENDSESSION, so each round
    /// runs in a process of its own: this test binary, running `child` alone.
    #[cfg(windows)]
    mod session_end {
        use super::super::{session_end_cause, tao_event_windows, watch_for_session_end, watch_session_end_of};
        use crate::bridge;
        use dioxus::desktop::tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
        use dioxus::desktop::tao::platform::run_return::EventLoopExtRunReturn;
        use dioxus::desktop::tao::platform::windows::EventLoopBuilderExtWindows;
        use hzmm_core::net::{RawRequest, RawResponse, Transport, TransportError};
        use std::ffi::c_void;
        use std::path::{Path, PathBuf};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{ENDSESSION_CLOSEAPP, ENDSESSION_LOGOFF, WM_ENDSESSION, WM_QUERYENDSESSION};

        /// tao's event loop, with the same window for its thread's events as
        /// the one Dioxus builds on the main thread; here on the test's own
        /// thread, and without making the test process DPI aware.
        fn event_loop() -> EventLoop<()> {
            EventLoopBuilder::new().with_any_thread(true).with_dpi_aware(false).build()
        }

        #[test]
        fn tao_s_event_window_is_found_by_its_class_and_watched() {
            let event_loop = event_loop();
            let found = tao_event_windows();
            assert_eq!(found.len(), 1, "tao's window for its thread's events, found by its class name");
            assert!(watch_for_session_end(found[0], found[0]));
            drop(event_loop);
        }

        /// One end of the session.
        #[derive(Clone, Copy, Debug)]
        struct Round {
            /// The messages' lParam.
            lparam: u32,
            /// Windows sends to tao's event window first, else to HZMM's.
            tao_first: bool,
            /// A core call is under way, to end LONG_CALL after the end of
            /// the session began.
            long_call: bool,
        }

        impl Round {
            fn to_var(self) -> String {
                format!("{},{},{}", self.lparam, u8::from(self.tao_first), u8::from(self.long_call))
            }

            fn from_var(var: &str) -> Option<Round> {
                let mut parts = var.split(',');
                let lparam = parts.next()?.parse().ok()?;
                let tao_first = parts.next()? == "1";
                let long_call = parts.next()? == "1";
                Some(Round { lparam, tao_first, long_call })
            }
        }

        /// The round `child` runs.
        const ROUND_VAR: &str = "HZMM_TEST_SESSION_END_ROUND";
        /// The folder its core works in.
        const FOLDER_VAR: &str = "HZMM_TEST_SESSION_END_FOLDER";
        /// How long the long call goes on once the end of the session began.
        const LONG_CALL: Duration = Duration::from_millis(1000);
        /// Written by the long call as it ends: whether HZMM's window could
        /// be seen then ("shown" or "hidden").
        const WORK_DONE: &str = "work-done.txt";

        // How `child` ends when HZMM didn't end it (HZMM's own end: 0).
        const NOT_SET_UP: i32 = 20;
        const NOT_YES: i32 = 21;
        const DID_NOT_GO_ON: i32 = 22;
        const NOT_ENDED: i32 = 23;
        const LOOP_ENDED: i32 = 24;
        const STUCK: i32 = 25;

        /// A round's process: its exit code, what it printed, hzmm.log.
        struct Run {
            code: Option<i32>,
            output: String,
            log: String,
            folder: tempfile::TempDir,
        }

        fn run(round: Round) -> Run {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let folder = tempfile::tempdir().unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["shell::tests::session_end::child", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
                .env(ROUND_VAR, round.to_var())
                .env(FOLDER_VAR, folder.path())
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .unwrap();
            let log = std::fs::read_to_string(folder.path().join("config").join("hzmm.log")).unwrap_or_default();
            let output = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            Run { code: out.status.code(), output, log, folder }
        }

        impl Run {
            fn report(&self, round: Round) -> String {
                format!("{round:?}, exit code {:?}\n--- output\n{}\n--- hzmm.log\n{}", self.code, self.output, self.log)
            }

            /// HZMM ended the process cleanly at WM_ENDSESSION, its last
            /// word in the log saying what ended the session.
            fn assert_closed(&self, round: Round) {
                assert_eq!(self.code, Some(0), "{}", self.report(round));
                assert!(!self.output.contains("panicked") && !self.log.contains("Panic"), "{}", self.report(round));
                let closes = format!("{}: HZMM closes", session_end_cause(LPARAM(round.lparam as isize)));
                assert!(self.log.lines().last().is_some_and(|line| line.ends_with(&closes)), "{}", self.report(round));
            }

            /// The first log line from `from` on with `text`.
            fn line(&self, text: &str, from: usize) -> usize {
                let at = self.log.lines().skip(from).position(|line| line.contains(text));
                at.map(|at| at + from).unwrap_or_else(|| panic!("no {text:?} from line {from} of\n{}", self.log))
            }
        }

        #[test]
        fn hzmm_closes_cleanly_at_whichever_window_hears_of_the_end_first() {
            for lparam in [0, ENDSESSION_LOGOFF, ENDSESSION_CLOSEAPP] {
                for tao_first in [true, false] {
                    let round = Round { lparam, tao_first, long_call: false };
                    let run = run(round);
                    run.assert_closed(round);
                    // Nothing under way: no reason set, nothing waited for.
                    assert!(!run.log.contains("Windows asks") && !run.log.contains("once the core work"), "{}", run.report(round));
                }
            }
        }

        #[test]
        fn the_end_of_the_session_waits_for_the_core_work_under_way_with_the_window_gone() {
            let round = Round { lparam: 0, tao_first: true, long_call: true };
            let run = run(round);
            run.assert_closed(round);
            // The reason was set when Windows asked, gone when the end was
            // called off, set again; then the work was waited for.
            let asked = run.line("Windows asks whether the session may end: yes, with core work under way", 0);
            let called_off = run.line("was called off: HZMM goes on", asked);
            let asked_again = run.line("Windows asks whether the session may end: yes, with core work under way", called_off);
            run.line("HZMM closes once the core work under way is finished", asked_again);
            assert!(!run.log.contains("with core work still under way"), "{}", run.report(round));
            // The call ended before the process did, HZMM's window gone by then.
            let done = std::fs::read_to_string(run.folder.path().join(WORK_DONE)).unwrap_or_default();
            assert_eq!(done, "hidden", "{}", run.report(round));
        }

        /// One round, in this process: the window's thread runs tao's event
        /// loop, another thread sends as Windows does. Nothing in a test run.
        #[test]
        #[ignore = "a process of its own for the end-of-session tests"]
        fn child() {
            let Some(round) = std::env::var(ROUND_VAR).ok().and_then(|var| Round::from_var(&var)) else { return };
            let folder = PathBuf::from(std::env::var_os(FOLDER_VAR).expect("the round's folder"));
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(60));
                eprintln!("still running after 60 s");
                std::process::exit(STUCK);
            });
            // As the app's own hook: a panic goes to the log.
            std::panic::set_hook(Box::new(|info| {
                if let Some(core) = bridge::try_core() {
                    core.log.error(format!("Panic: {info}"));
                }
                eprintln!("panicked: {info}");
            }));
            bridge::install(core_in(&folder));
            let mut event_loop = event_loop();
            let window = stand_in_window();
            watch_session_end_of(window);
            let found = tao_event_windows();
            let &[tao] = found.as_slice() else {
                eprintln!("tao's event windows: {}", found.len());
                std::process::exit(NOT_SET_UP);
            };
            let (window, tao) = (window.0 as isize, tao.0 as isize);
            std::thread::spawn(move || send_round(round, &folder, window, tao));
            event_loop.run_return(|_, _, control_flow| *control_flow = ControlFlow::Wait);
            eprintln!("tao's event loop ended");
            std::process::exit(LOOP_ENDED);
        }

        /// Windows' side of a round, from another thread: asked, called
        /// off, asked again, then the end, each to both windows in the
        /// round's order (Windows goes on to the next window only once one
        /// answers).
        fn send_round(round: Round, folder: &Path, window: isize, tao: isize) {
            use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SendMessageW};
            let (window, tao) = (HWND(window as *mut c_void), HWND(tao as *mut c_void));
            let order = if round.tao_first { [tao, window] } else { [window, tao] };
            let lparam = LPARAM(round.lparam as isize);
            let send = |hwnd: HWND, msg: u32, wparam: usize| unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(lparam)) }.0;
            let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            if round.long_call {
                let done = folder.join(WORK_DONE);
                let window = window.0 as isize;
                runtime.spawn(bridge::call(move |core| {
                    // Under way until the end has begun (the gate shut), and
                    // LONG_CALL after, however slow the steps before.
                    let deadline = Instant::now() + Duration::from_secs(30);
                    while !core.net.downloads_stopped() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    std::thread::sleep(LONG_CALL);
                    let shown = unsafe { IsWindowVisible(HWND(window as *mut c_void)) }.as_bool();
                    let _ = std::fs::write(&done, if shown { "shown" } else { "hidden" });
                }));
                let deadline = Instant::now() + Duration::from_secs(10);
                while bridge::running() == 0 {
                    if Instant::now() > deadline {
                        eprintln!("the long call never started");
                        std::process::exit(NOT_SET_UP);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let ask = || {
                for hwnd in order {
                    let answer = send(hwnd, WM_QUERYENDSESSION, 0);
                    if answer != 1 {
                        eprintln!("WM_QUERYENDSESSION answered {answer}");
                        std::process::exit(NOT_YES);
                    }
                }
            };
            ask();
            // Called off (another program said no): HZMM goes on, core
            // calls start and downloads may go.
            for hwnd in order {
                send(hwnd, WM_ENDSESSION, 0);
            }
            let call = runtime.block_on(async { tokio::time::timeout(Duration::from_secs(10), bridge::call(|_| 42)).await });
            if !matches!(call, Ok(42)) || bridge::core().net.downloads_stopped() {
                eprintln!("called off, HZMM doesn't go on: {call:?}");
                std::process::exit(DID_NOT_GO_ON);
            }
            ask();
            // The session ends: HZMM ends this process before the message
            // comes back.
            send(order[0], WM_ENDSESSION, 1);
            eprintln!("WM_ENDSESSION with TRUE came back");
            std::process::exit(NOT_ENDED);
        }

        /// No network: nothing here asks for it.
        struct NoNetwork;

        impl Transport for NoNetwork {
            fn send(&self, _req: RawRequest) -> Result<RawResponse, TransportError> {
                Err(TransportError::Other("no network in this test".into()))
            }
        }

        /// A core with its folders in `folder`, its network behind the
        /// app's gate.
        fn core_in(folder: &Path) -> hzmm_core::Core {
            let dirs = hzmm_core::ctx::Dirs {
                config_dir: folder.join("config"),
                temp_dir: folder.join("temp"),
                home_dir: folder.join("home"),
                local_app_data: folder.join("local"),
                exe_path: folder.join("app").join("HZMM Manager.exe"),
                system_root: folder.join("windows"),
            };
            hzmm_core::Core::new(dirs, Arc::new(bridge::gated(NoNetwork)), Arc::new(hzmm_core::sys::RealSystem), "2.0.0", false)
        }

        /// HZMM's window as Windows sees it: top-level and visible, yet
        /// never drawn (layered, and no size), as tao's event window is.
        fn stand_in_window() -> HWND {
            use windows::core::w;
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, SetWindowLongPtrW, GWL_STYLE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
            };
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    w!("HZMM session-end test"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("a window");
            unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize) };
            hwnd
        }
    }

    #[test]
    fn a_widened_page_ends_at_the_work_area_right_edge() {
        // Inside: stays.
        assert_eq!(nudged_x(100, 1000, 8, 0, 1920), None);
        assert_eq!(nudged_x(920, 1000, 8, 0, 1920), None);
        // Past it: the page ends exactly at the edge; the border lies left of it.
        assert_eq!(nudged_x(1000, 1200, 8, 0, 1920), Some(712));
        // As wide as the work area: the page fills it, the border off its left edge.
        assert_eq!(nudged_x(50, 1920, 8, 0, 1920), Some(-8));
        // A taskbar on the left: never past the work area's left edge.
        assert_eq!(nudged_x(300, 1872, 8, 48, 1920), Some(40));
        // A second display.
        assert_eq!(nudged_x(3000, 1000, 11, 1920, 3840), Some(2829));
    }
}
