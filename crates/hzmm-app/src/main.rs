#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod bridge;
mod components;
mod dialogs;
mod hooks;
mod i18n;
mod icons;
mod identity;
mod native_box;
mod page;
mod shell;
mod single_instance;
mod snap_overlay;
mod state;
mod theme;
mod tray;
#[cfg(debug_assertions)]
mod try_run;
mod webview;
mod window_state;

use dioxus::desktop::tao::dpi::PhysicalPosition;
use dioxus::desktop::{Config, LogicalSize, WindowBuilder, WindowCloseBehaviour};
use hzmm_core::ctx::{Core, Dirs};
use hzmm_core::net::ReqwestTransport;
use hzmm_core::report::{BoxKind, MessageBox};
use hzmm_core::sys::{RealSystem, System};
use i18n::Texts;
use serde_json::json;
use single_instance::{LegacyLock, Running};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Microsoft's WebView2 download page (the missing-WebView2 box's Download).
const WEBVIEW2_DOWNLOAD: &str = "https://developer.microsoft.com/microsoft-edge/webview2/#download";
/// As Electron: leftover 1.x portable folders are looked for a while after
/// start, not while the window opens.
const PORTABLE_SWEEP_DELAY: Duration = Duration::from_secs(30);

/// The last panic's message and place, for the failure box.
static LAST_PANIC: Mutex<Option<String>> = Mutex::new(None);

fn main() {
    shell::load_only_windows_dlls();
    webview::mark_launch();
    identity::set();
    let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    // Started by an update over the version that is quitting now: its lock
    // goes with it, so wait for that first. It ends once its core work is
    // done, which can take up to shell::WORK_WAIT.
    if let Some(pid) = hzmm_core::app_update::updated_from(&args) {
        let wait = hzmm_core::app_update::PREVIOUS_EXIT_WAIT.max(shell::WORK_WAIT + Duration::from_secs(15));
        single_instance::wait_for_exit(pid, wait);
    }
    let dirs = Dirs::from_env();
    // HZMM 1.x is still open (in the tray, or started at login): the two
    // would write over each other's settings and mods, and this start-up
    // would clear its downloads. Nothing is touched; 1.x is quit first. Its
    // window is looked for before this launch takes its own lock (2.x never
    // makes one): a launch while the box is up (the browser's nxm link) finds
    // it too and says so, instead of handing its arguments to a launch that
    // only shows the box.
    let legacy = single_instance::legacy_profile(&dirs.config_dir);
    if legacy.as_deref().is_some_and(single_instance::legacy_window_open) {
        warn_before_core(&dirs.config_dir, |t| (t.legacyRunningTitle, t.legacyRunningDetail));
        return;
    }
    let instance = match single_instance::acquire(&dirs.config_dir, &args) {
        Ok(instance) => instance,
        // HZMM already runs: it was handed this launch's arguments.
        Err(Running::HandedOver) => return,
        // Without a word nothing at all would happen, at every start.
        Err(Running::Silent) => {
            warn_before_core(&dirs.config_dir, |t| (t.notAnsweringTitle, t.notAnsweringDetail));
            return;
        }
    };
    // 1.x's lockfile, which a running 2.x holds too, is taken with this
    // launch's own lock: taking it tells whether 1.x runs (started since its
    // window was looked for), and from then on a 1.x started quits at once.
    // When 1.x holds it this launch gives its lock up before saying so, so a
    // launch meanwhile looks for itself. A launch that has no lock can't tell
    // 1.x from another 2.x by the file, and starts.
    let legacy_lock = legacy.map_or(LegacyLock::NotInstalled, |profile| instance.take_legacy_lock(&profile));
    if legacy_lock == LegacyLock::HeldBy1x {
        instance.release();
        warn_before_core(&dirs.config_dir, |t| (t.legacyRunningTitle, t.legacyRunningDetail));
        return;
    }
    instance.serve();
    install_panic_hook();
    // A panic anywhere on the window's thread ends up here (tao hands those
    // from its event loop on). Normally the loop ends the process itself.
    if std::panic::catch_unwind(AssertUnwindSafe(|| run(dirs, legacy_lock))).is_err() {
        report_failure();
        std::process::exit(1);
    }
}

/// `legacy_lock`: what became of 1.x's lockfile, for the log.
fn run(dirs: Dirs, legacy_lock: LegacyLock) {
    // The browser engine's own data (cache, the splash's memory), apart from
    // the settings folder and from Electron's profile.
    let webview_data = dirs.local_app_data.join("HZMM Manager").join("WebView2");
    // Downloads stop when quitting or the end of the session closes the gate.
    let net = Arc::new(bridge::gated(ReqwestTransport));
    let system: Arc<dyn System> = Arc::new(RealSystem);
    // Hidden test runs: nothing opens on the desktop or changes this account.
    #[cfg(debug_assertions)]
    let system: Arc<dyn System> = if shell::try_hidden() { Arc::new(try_run::TrySystem::default()) } else { system };
    let core = bridge::install(Core::new(dirs, net, system, APP_VERSION, cfg!(debug_assertions)));
    // The transport's own warnings (the Windows certificate store left out,
    // a proxy setting it can't follow) go to hzmm.log, from the first
    // request on: a GUI program's stderr goes nowhere.
    let c = core.clone();
    hzmm_core::net::set_log(move |m| c.log.warn(m));
    core.log.info(format!("HZMM Manager started — version {APP_VERSION}"));
    match legacy_lock {
        LegacyLock::Held => core.log.info("HZMM 1.x's lockfile is held: a 1.x started while this one runs quits at once"),
        LegacyLock::Failed(e) => {
            core.log.warn(format!("HZMM 1.x's lockfile could not be held ({e}): this HZMM doesn't keep a 1.x from starting beside it"))
        }
        LegacyLock::NotInstalled | LegacyLock::HeldBy1x => {}
    }
    match dioxus::desktop::wry::webview_version() {
        // For problem reports (Electron: process.versions.chrome).
        Ok(version) => hzmm_core::report::set_webview_version(&core, &version),
        Err(e) => {
            core.log.error(format!("WebView2 Runtime not found: {e}"));
            webview2_missing(&core);
            std::process::exit(1);
        }
    }

    #[cfg(windows)]
    identity::mend_start_menu(&core);
    // What Electron did once ready, before its window: update leftovers, the
    // login item and nxm registration re-pointed, crash leftovers cleared.
    hzmm_core::startup::on_launch(&core);
    // What a change that didn't finish last time left, for the window to
    // tell: looked for before any new change can start.
    let _ = app::LEFTOVERS.set(hzmm_core::interrupted::check(&core));
    let c = core.clone();
    spawn_thread("hzmm-prefetch", move || hzmm_core::github_release::prefetch_latest_release(&c));
    let c = core.clone();
    spawn_thread("hzmm-portable-sweep", move || {
        std::thread::sleep(PORTABLE_SWEEP_DELAY);
        hzmm_core::notices::write_out(&c);
        let temp = c.dirs.temp_dir.to_string_lossy().into_owned();
        hzmm_core::portable_cleanup::sweep_stale_portable_unpacks(&temp, &c.dirs.exe_path.to_string_lossy(), &c.log);
    });

    // The first frame is already in the user's look (Electron: the preload
    // and the window's background colour).
    let lang = hzmm_core::locale::current_locale(&core);
    let dark = hzmm_core::settings::get(&core, "darkMode", json!(false)) == json!(true);
    let theme_id = hzmm_core::settings::get(&core, "themeId", json!("ember")).as_str().unwrap_or("ember").to_string();
    let index = page::index_html(&page::Look { lang: &lang, dark, theme_id: &theme_id, version: APP_VERSION });
    let _ = app::STARTUP_LOOK.set(app::StartupLook { lang, dark, theme_id });

    // Where it was last time. An explicit place and size also keep Dioxus's
    // own restore (debug builds) out of it.
    let placement = window_state::load(&core.dirs.config_dir);
    let mut window = WindowBuilder::new()
        .with_title("HZMM Manager")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(placement.width, placement.height))
        .with_min_inner_size(LogicalSize::new(window_state::MIN_SIZE.0, window_state::MIN_SIZE.1))
        // The page's own background colour (below) shows once WebView2 has
        // drawn a first frame. Until then this one: Windows' white otherwise.
        .with_background_color(page::background(dark));
    if let Some((x, y)) = placement.position {
        window = window.with_position(PhysicalPosition::new(x, y));
    }
    #[cfg(windows)]
    {
        use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
        let (small, big) = shell::window_icons();
        let small = small.or_else(|| dioxus::desktop::icon_from_memory(page::ICON_PNG).ok());
        window = window.with_window_icon(small).with_taskbar_icon(big);
    }
    // Test runs (rust/try-app.ps1): the window never shows, the page still runs.
    #[cfg(debug_assertions)]
    let window = window.with_visible(!shell::try_hidden());
    let cfg = Config::new()
        .with_window(window)
        .with_background_color(page::background(dark))
        // No menu: the window keys of Electron's default menu that 1.x kept
        // are the page script's (Ctrl+W, Ctrl+M, F11). Its reload and DevTools
        // keys do nothing: Dioxus turns WebView2's browser keys off and never
        // lets its page load again, and only debug builds have DevTools.
        .with_menu(None)
        .with_custom_index(index)
        .with_root_name("root")
        .with_custom_protocol(page::PROTOCOL, |_webview, request| page::serve(request))
        .with_data_directory(webview_data)
        .with_disable_context_menu(!cfg!(debug_assertions))
        // Electron's will-navigate guard: the page never leaves for another.
        // Dioxus itself would send an http(s) or mailto navigation to the
        // browser unchecked; a link press never becomes one (the page script
        // stops it, shell.rs opens it through shell:open-external's checks).
        .with_navigation_handler(|_url| false)
        // Closing only hides: shell.rs decides between the tray and quitting,
        // and a quit closes the window itself once core work is done.
        .with_close_behaviour(WindowCloseBehaviour::WindowHides)
        // The tray's click is the App's (it also asks whether the game runs).
        .with_tray_icon_show_window_on_click(false);
    // Test runs (rust/try-app.ps1) bring switches such as the DevTools port.
    let test_run = std::env::var("HZMM_WEBVIEW2_ARGS").ok().filter(|_| cfg!(debug_assertions));
    let cfg = cfg.with_windows_browser_args(webview::browser_switches(test_run.as_deref()));
    webview::keep_rtss_out();
    dioxus::LaunchBuilder::desktop().with_cfg(cfg).launch(app::App);
}

fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.to_string()).spawn(f) {
        if let Some(core) = bridge::try_core() {
            core.log.warn(format!("Could not start {name}: {e}"));
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// Every panic goes to the log, from any thread (a background one's is only
/// logged; the window's ends the app through `report_failure`).
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let at = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current();
        let detail = format!("{}{at} (thread {})", panic_message(info.payload()), thread.name().unwrap_or("unnamed"));
        if let Some(core) = bridge::try_core() {
            core.log.error(format!("Panic: {detail}"));
        }
        *LAST_PANIC.lock().unwrap_or_else(|e| e.into_inner()) = Some(detail);
        default(info);
    }));
}

/// The window's thread panicked. Before the interface was up, as Electron's
/// reportStartupFailure: what failed, where the log is, an offer to send a
/// problem report. Later, what failed and where the log is.
fn report_failure() {
    let detail = LAST_PANIC.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| "unknown panic".to_string());
    let Some(core) = bridge::try_core() else {
        native_box::error(hzmm_core::main_text::main_text("en").startup_failed, &detail, hzmm_core::main_text::main_text("en").close_button);
        return;
    };
    let log_path = core.log.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    // The language may be what broke: English then.
    let text = std::panic::catch_unwind(AssertUnwindSafe(|| hzmm_core::main_text::main_text(&hzmm_core::locale::current_locale(core))))
        .unwrap_or_else(|_| hzmm_core::main_text::main_text("en"));
    let with_log = [detail.as_str(), log_path.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
    if shell::started() {
        core.log.error(format!("Crashed: {detail}"));
        native_box::error(text.crashed, &with_log, text.close_button);
        return;
    }
    core.log.error(format!("Startup failed: {detail}"));
    let offered = std::panic::catch_unwind(AssertUnwindSafe(|| {
        hzmm_core::report::offer_startup_failure_report(core, &detail, &log_path, &mut |b: &MessageBox| native_box::show(b));
    }));
    if offered.is_err() {
        // The report flow itself broke: still say what failed.
        let why = LAST_PANIC.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
        core.log.error(format!("Startup report failed: {why}"));
        native_box::error(text.startup_failed, &with_log, text.close_button);
    }
}

/// No WebView2 Runtime, so no window: say so and offer Microsoft's page.
fn webview2_missing(core: &Core) {
    let text = hzmm_core::main_text::main_text(&hzmm_core::locale::current_locale(core));
    let choice = native_box::show(&MessageBox {
        kind: BoxKind::Error,
        message: text.webview2_missing.into(),
        detail: text.webview2_missing_detail.into(),
        buttons: vec![text.webview2_download_button.into(), text.close_button.into()],
        default_id: 0,
        cancel_id: 1,
    });
    if choice == 0 {
        hzmm_core::settings::open_external(core, WEBVIEW2_DOWNLOAD);
    }
}

/// Why this launch ends (HZMM 1.x runs, or an HZMM that hangs) and what to
/// do, in the UI's language. Before core: nothing is written, config.json
/// only read.
fn warn_before_core(config_dir: &Path, texts: fn(&Texts) -> (&'static str, &'static str)) {
    let lang = std::panic::catch_unwind(|| ui_language(config_dir)).unwrap_or_else(|_| "en".to_string());
    let t = i18n::texts(&lang);
    let (message, detail) = texts(t);
    native_box::show(&MessageBox {
        kind: BoxKind::Warning,
        message: message.into(),
        detail: detail.into(),
        buttons: vec![t.close.into()],
        default_id: 0,
        cancel_id: 0,
    });
}

/// The language the UI would show (locale::current_locale without a core):
/// the one saved in config.json, else Windows' own.
fn ui_language(config_dir: &Path) -> String {
    saved_language(config_dir).unwrap_or_else(|| hzmm_core::locale::detect_locale_from(&RealSystem.ui_locale()))
}

/// config.json's `lang` when it is one of the UI's. The file is read as the
/// settings store reads it (a BOM, a lone surrogate 1.x wrote elsewhere in
/// it), and only read.
fn saved_language(config_dir: &Path) -> Option<String> {
    let config = hzmm_core::config_store::ConfigStore::peek(config_dir)?;
    let lang = config.get("lang")?.as_str()?;
    hzmm_core::locale::is_supported(lang).then(|| lang.to_string())
}

#[cfg(test)]
mod tests {
    use super::saved_language;

    #[test]
    fn the_saved_language_is_read_from_config_json() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(saved_language(dir.path()), None);
        let write = |text: &str| std::fs::write(dir.path().join("config.json"), text).unwrap();
        write(r#"{"darkMode":true,"lang":"de"}"#);
        assert_eq!(saved_language(dir.path()).as_deref(), Some("de"));
        write("\u{FEFF}{\"lang\":\"zh-TW\"}");
        assert_eq!(saved_language(dir.path()).as_deref(), Some("zh-TW"));
        // A lone surrogate 1.x's JSON.stringify wrote into another setting
        // (a mod name cut in half): read as the store reads it.
        write("{\"lang\":\"ja\",\"modCustomNames\":{\"Cool_P.pak\":\"Cool \\ud83d\"}}");
        assert_eq!(saved_language(dir.path()).as_deref(), Some("ja"));
        // Not a UI language, not text, or no setting: the UI falls back to Windows'.
        write(r#"{"lang":"xx"}"#);
        assert_eq!(saved_language(dir.path()), None);
        write(r#"{"lang":3}"#);
        assert_eq!(saved_language(dir.path()), None);
        write(r#"{"darkMode":true}"#);
        assert_eq!(saved_language(dir.path()), None);
        write("{ not json");
        assert_eq!(saved_language(dir.path()), None);
        write(r#"["lang","de"]"#);
        assert_eq!(saved_language(dir.path()), None);
        // Only read: nothing else appears beside it.
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["config.json"]);
    }
}
