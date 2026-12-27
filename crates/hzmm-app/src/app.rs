//! App.jsx: the window's layout, the start-up sequence, core's pushes and the
//! window-wide keys.

use crate::bridge::{call, take_events};
use crate::components::common::{ConfirmModal, ToastContainer};
use crate::components::layout::{AppHeader, CaptionButtons, Sidebar, IS_MAXIMIZED};
use crate::components::modals::config_editor::ConfigEditorHost;
use crate::components::modals::GlobalModals;
use crate::components::tabs::dashboard::DashboardTab;
use crate::components::tabs::modules::{ModDetailHost, ModulesTab, SortMenu};
use crate::components::tabs::nexus::{NexusOverlays, NexusTab};
use crate::components::tabs::profiles::ProfilesTab;
use crate::components::tabs::settings::SettingsTab;
use crate::components::modals::profile_import::ProfileImportModal;
use crate::hooks::profiles::IMPORT_MODAL;
use crate::hooks::app_update::{self, handle_check_update, init_version, IS_UPDATING};
use crate::hooks::backups::init_backups;
use crate::hooks::escape::dispatch_escape;
use crate::hooks::game::{self, init_game};
use crate::hooks::mods::{init_mods, refresh_mods, MODULES};
use crate::hooks::nexus_browse;
use crate::hooks::nexus_sources::{claim_mods, refresh_nexus_sources};
use crate::hooks::nxm::{self, init_nxm};
use crate::hooks::profiles::init_profiles;
use crate::hooks::theme::{init_theme, IS_DARK};
use crate::hooks::toast::{add_toast_with, ToastAction, ToastKind, ToastOptions, ToastPart};
use crate::hooks::update_checker;
use crate::state::{get_setting, t, zoom_key, Tab, ACTIVE_TAB, AUTO_START, DISPLAY_SCALE, IN_TEMP, LANG, MINIMIZE_TO_TRAY, PREV_TAB, SKIP_INSTALL_PREVIEW, SPLASH_GONE, UI_ZOOM, WINDOW_RESIZES};
use dioxus::desktop::tao::event::Event;
use dioxus::desktop::{use_muda_event_handler, use_tray_icon_event_handler, use_tray_menu_event_handler, use_wry_event_handler};
use dioxus::prelude::*;
use hzmm_core::events::CoreEvent;
use hzmm_core::game::RUNNING_POLL_INTERVAL;
use hzmm_core::interrupted::{Kind, Leftover};
use serde_json::json;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time::MissedTickBehavior;

/// What the page was built with (page.rs), for the signals to start from.
pub struct StartupLook {
    pub lang: String,
    pub dark: bool,
    pub theme_id: String,
}

pub static STARTUP_LOOK: OnceLock<StartupLook> = OnceLock::new();

/// What a change that didn't finish last time left behind (main.rs looks
/// before the window opens).
pub static LEFTOVERS: OnceLock<Vec<Leftover>> = OnceLock::new();


/// A push from core, on the UI thread (the window.api.*.on* listeners).
fn dispatch(ev: CoreEvent) {
    match ev {
        CoreEvent::ModsUpdated => {
            spawn(async move { refresh_mods(true).await });
            nexus_browse::on_mods_updated();
        }
        CoreEvent::DownloadProgress(p) => {
            update_checker::on_download_progress(p);
            nexus_browse::on_download_progress(p);
        }
        CoreEvent::Ue4ssProgress(p) => game::on_ue4ss_progress(p),
        CoreEvent::Ue4ssNeedsRepair { .. } => game::on_ue4ss_needs_repair(),
        CoreEvent::AppUpdateProgress(p) => app_update::on_progress(p),
        CoreEvent::AppUpdateInstallFailed(message) => app_update::on_install_failed(message),
        CoreEvent::GameRunning(running) => game::on_game_running(running),
        CoreEvent::VanillaRestored { .. } => game::on_vanilla_restored(),
        CoreEvent::NxmInstallStarted { .. } => nxm::on_install_started(),
        CoreEvent::NxmInstallDone { mod_id, file_id, updated, .. } => nxm::on_install_done(mod_id, file_id, updated),
        CoreEvent::NxmInstallFailed { error, .. } => nxm::on_install_failed(error),
        CoreEvent::NxmWrongGame { .. } => nxm::on_wrong_game(),
        CoreEvent::NxmConfirmGameRunning { request_id, mod_id, file_id } => {
            nxm::on_confirm_game_running(request_id, mod_id, file_id)
        }
        CoreEvent::LocaleChanged(lang) => crate::tray::set_locale(&lang),
    }
}

/// Start-up (App.jsx init): the saved settings, then everything the pages
/// show loaded side by side; whichever fails, the splash still goes.
async fn start_up() {
    // The interface is rendered: the splash lets it paint underneath, then
    // starts its droplets.
    document::eval("window.hzmmSplash && window.hzmmSplash.uiMounted && window.hzmmSplash.uiMounted()");
    *AUTO_START.write() = call(hzmm_core::startup::auto_start_enabled).await;
    *IN_TEMP.write() = call(hzmm_core::startup::runs_from_temp).await;
    init_profiles();
    tokio::join!(init_game(), init_version(), init_backups(), init_mods());
    let running = call(hzmm_core::game::is_running).await;
    game::on_game_running(running);
    // Hand the splash over to the interface; never stuck behind it.
    let _ = document::eval("await window.hzmm.finishSplash(); return true").join::<bool>().await;
    *SPLASH_GONE.write() = true;
    crate::shell::mark_started();
    tell_leftovers();
    tell_in_temp();
}

/// HZMM was opened inside its zip, from the Temp folder: where to open it
/// instead, and why. Up until the player closes it, at every such start.
fn tell_in_temp() {
    if !*IN_TEMP.peek() {
        return;
    }
    let t = t();
    let parts = [t.inTempTitle, t.inTempDesc].map(|line| ToastPart { title: line.to_string(), detail: String::new() }).to_vec();
    add_toast_with(t.inTempTitle, ToastKind::Warning, ToastOptions { duration_ms: Some(0), parts, ..ToastOptions::default() });
}

/// One notice for whatever a change that didn't finish left, until the
/// player closes it: what each is and where (a kind found more than once
/// names the first and how many more; the log has them all). Its button
/// opens the first folder HZMM may open (the save folder is the game's).
fn tell_leftovers() {
    let Some(found) = LEFTOVERS.get().filter(|found| !found.is_empty()) else { return };
    let t = t();
    let mut parts = vec![ToastPart { title: t.interruptedTitle.to_string(), detail: String::new() }];
    for kind in [Kind::Rollback, Kind::Install, Kind::Restore, Kind::Backup] {
        let paths: Vec<&str> = found.iter().filter(|left| left.kind == kind).map(|left| left.path.as_str()).collect();
        let Some(first) = paths.first() else { continue };
        let title = match kind {
            Kind::Rollback => t.interruptedRollback,
            Kind::Install => t.interruptedInstall,
            Kind::Restore => t.interruptedRestore,
            Kind::Backup => t.interruptedBackup,
        };
        let detail = if paths.len() > 1 { format!("{first} (+{})", paths.len() - 1) } else { first.to_string() };
        parts.push(ToastPart { title: title.to_string(), detail });
    }
    let action = found.iter().find(|left| left.kind != Kind::Restore).map(|left| {
        let folder = left.path.clone();
        ToastAction::new(t.interruptedOpenFolder, move || crate::shell::open_path(folder.clone()))
    });
    add_toast_with(t.interruptedTitle, ToastKind::Warning, ToastOptions { duration_ms: Some(0), action, parts, ..ToastOptions::default() });
}

/// Whether the game runs, every few seconds while the window can be seen
/// (TS startGameRunningPolling); the first answer at once.
async fn poll_game_running() {
    let poller = crate::shell::poller();
    let first = poller.clone();
    call(move |c| first.check(c)).await;
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + RUNNING_POLL_INTERVAL, RUNNING_POLL_INTERVAL);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let window = dioxus::desktop::window();
        // A hidden debug run stands for a window on screen.
        let (visible, minimized) = (window.is_visible() || crate::shell::try_hidden(), window.is_minimized());
        let p = poller.clone();
        call(move |c| p.tick(c, visible, minimized)).await;
    }
}

/// An nxm:// link (from this launch's command line or a later launch's) is
/// installed by core, off this thread: it may wait on a question.
fn handle_nxm_args(args: &[String]) {
    if let Some(url) = hzmm_core::nxm::find_nxm_url_in_args(args) {
        spawn(async move {
            crate::webview::link_under_way(&url);
            let link = url.clone();
            call(move |c| hzmm_core::nxm::handle_url(c, &url)).await;
            crate::webview::link_done(&link);
        });
    }
}

/// Later launches (Electron's second-instance): the window comes to the
/// front, and takes the link they carried. While quitting the window is gone
/// and no core work starts any more, yet this process still holds the lock
/// a launch would take: the launch is started again, to go on once this
/// process has ended.
async fn take_later_launches() {
    let Some(mut launches) = crate::single_instance::take_forwarded() else { return };
    while let Some(args) = launches.recv().await {
        if crate::shell::quitting() {
            launch_once_ended(args);
            continue;
        }
        crate::shell::show_window();
        handle_nxm_args(&args);
    }
}

/// Starts this exe again with a later launch's arguments: it first waits for
/// this process to end (main.rs, as after an update), then starts as that
/// launch would have, its nxm link included.
fn launch_once_ended(launch: Vec<String>) {
    // Here and now: this process may end before another thread gets to it.
    let core = crate::bridge::core();
    let exe = core.dirs.exe_path.to_string_lossy().into_owned();
    let folder = core.dirs.exe_path.parent().map(|p| p.to_string_lossy().into_owned());
    match core.sys.spawn_detached(&exe, &relaunch_args(std::process::id(), &launch), folder.as_deref()) {
        Ok(()) => core.log.info("A later launch arrived while HZMM was closing: it starts again once this one has ended"),
        Err(e) => core.log.warn(format!("A later launch arrived while HZMM was closing and could not be started again: {}", e.message)),
    }
}

/// The wait for `pid` first (the first `UPDATED_FROM_FLAG` is the one
/// read), then the launch's own arguments without its program path.
pub fn relaunch_args(pid: u32, launch: &[String]) -> Vec<String> {
    [hzmm_core::app_update::UPDATED_FROM_FLAG.to_string(), pid.to_string()].into_iter().chain(launch.iter().skip(1).cloned()).collect()
}

#[component]
pub fn App() -> Element {
    use_hook(|| {
        if let Some(look) = STARTUP_LOOK.get() {
            *LANG.write() = look.lang.clone();
            init_theme(look.dark, look.theme_id.clone());
        }
        *MINIMIZE_TO_TRAY.write() = get_setting("minimizeToTray", json!(true)).as_bool().unwrap_or(true);
        *SKIP_INSTALL_PREVIEW.write() = hzmm_core::lenient::truthy(&get_setting("skipInstallPreview", json!(false)));
        let zoom = hzmm_core::ui_logic::zoom::clamp_zoom_value(Some(&get_setting("uiZoom", json!(1))));
        *UI_ZOOM.write() = zoom;
        dioxus::desktop::window().set_zoom_level(zoom);

        // Where the window is, for the next launch. Last time maximized, or
        // in full screen: so again, before Dioxus first shows it (never in a
        // test run: that would show it).
        let ctx = dioxus::desktop::window();
        *DISPLAY_SCALE.write() = ctx.window.scale_factor();
        crate::window_state::start(&crate::bridge::core().dirs.config_dir, &ctx.window);
        if !crate::shell::try_hidden() && crate::window_state::initial().is_some_and(|p| p.maximized) {
            ctx.window.set_maximized(true);
            *IS_MAXIMIZED.write() = true;
        }
        if !crate::shell::try_hidden() && crate::window_state::initial().is_some_and(|p| p.full_screen) {
            crate::shell::set_full_screen(true);
        }
        crate::webview::set_up();
        crate::shell::watch_session_end();
        crate::shell::keep_system_menu_right(&ctx.window);

        spawn(start_up());
        #[cfg(debug_assertions)]
        if crate::shell::try_hidden() {
            spawn(crate::try_run::watch_drags());
        }
        // The installed Nexus mods' update check (useUpdateChecker's mount
        // effect), beside the loading and once: core answers from its 6 h
        // cache or asks Nexus, and only a fresh answer with updates notifies.
        spawn(update_checker::run_check(false));
        spawn(async move {
            init_nxm().await;
            // A link HZMM was started with (Electron: once the page loaded).
            let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
            handle_nxm_args(&args);
        });
        spawn(take_later_launches());
        spawn(poll_game_running());
        // The window's place, written once it settles (and at close).
        spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                crate::window_state::save();
            }
        });
        // Core's pushes.
        spawn(async move {
            if let Some(mut events) = take_events() {
                while let Some(ev) = events.recv().await {
                    dispatch(ev);
                }
            }
        });
        // Escape, the zoom keys, the window keys (Ctrl+W, Ctrl+M, F11), and
        // window resizes (the caption's maximize glyph), from the page script.
        spawn(async move {
            let mut keys = document::eval("window.hzmm.keyBridge(dioxus); await new Promise(() => {})");
            while let Ok(key) = keys.recv::<String>().await {
                match key.as_str() {
                    "escape" => dispatch_escape(),
                    "close-window" => crate::shell::close_window(),
                    "minimize-window" => crate::shell::minimize_window(),
                    "toggle-full-screen" => crate::shell::toggle_full_screen(),
                    "resize" => {
                        let maximized = dioxus::desktop::window().is_maximized();
                        if *IS_MAXIMIZED.peek() != maximized {
                            *IS_MAXIMIZED.write() = maximized;
                        }
                        *WINDOW_RESIZES.write() += 1;
                    }
                    other => zoom_key(other),
                }
            }
        });
        // Presses on links in the page's HTML (READMEs, Nexus descriptions):
        // the page script stops them, the app opens what 1.x opened.
        spawn(async move {
            let mut links = document::eval("window.hzmm.linkBridge(dioxus); await new Promise(() => {})");
            while let Ok(press) = links.recv::<serde_json::Value>().await {
                if let Ok(press) = serde_json::from_value::<crate::shell::LinkPress>(press) {
                    crate::shell::open_link(&press);
                }
            }
        });
        // Checked for a new version a few seconds in, so it doesn't race the
        // splash, the first scans or Nexus: a clean interface first, then the
        // "new version" pill fades in if there is one.
        spawn(async move {
            tokio::time::sleep(Duration::from_secs(6)).await;
            handle_check_update();
        });
    });

    // The notification-area icon lives as long as the App (dropped, it
    // leaves the taskbar). Not in test runs: it would show on the real one.
    let _tray = use_hook(|| if crate::shell::try_hidden() { None } else { crate::tray::create(&LANG.peek()) });
    use_tray_icon_event_handler(crate::tray::on_icon_event);
    // Dioxus hands tray menu clicks on as one kind or the other.
    use_tray_menu_event_handler(crate::tray::on_menu_event);
    use_muda_event_handler(crate::tray::on_menu_event);
    use_wry_event_handler(|event, _| {
        if let Event::WindowEvent { event, .. } = event {
            crate::shell::on_window_event(event);
        }
    });

    // filename → Nexus source lookups follow the installed mods.
    use_effect(|| {
        let _ = MODULES.read();
        spawn(async move {
            refresh_nexus_sources().await;
            claim_mods().await;
        });
    });

    let dark = *IS_DARK.read();
    let tab = *ACTIVE_TAB.read();
    let prev = *PREV_TAB.read();
    // The slide direction is fixed at the switch: later re-renders must not
    // flip it and replay the entrance.
    let tab_anim = if tab.index() >= prev.index() { "animate-tab-left" } else { "animate-tab-right" };
    let wide = tab == Tab::Nexus;
    let t = t();

    rsx! {
        div { class: if dark { "min-h-screen font-sans overflow-hidden flex relative transition-colors duration-700 ease-in-out dark text-slate-200" } else { "min-h-screen font-sans overflow-hidden flex relative transition-colors duration-700 ease-in-out text-slate-800" },

            svg { width: "0", height: "0", class: "absolute",
                defs {
                    filter { id: "goo-filter",
                        feGaussianBlur { "in": "SourceGraphic", "stdDeviation": "8", result: "blur" }
                        feColorMatrix { "in": "blur", r#type: "matrix", values: "1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 18 -7", result: "goo" }
                        feBlend { "in": "SourceGraphic", "in2": "goo" }
                    }
                }
            }

            // Background
            div { class: if dark { "fixed inset-0 pointer-events-none transition-colors duration-1000 -z-20 bg-slate-950" } else { "fixed inset-0 pointer-events-none transition-colors duration-1000 -z-20 bg-slate-50" } }

            // Ambient light: one soft light from above (.ambient-light).
            div { class: "ambient-light fixed inset-0 pointer-events-none overflow-hidden -z-10", "aria-hidden": "true",
                div { class: "ambient-key" }
            }
            // Outside the light's stacking context so its soft-light blend
            // sees the base colour too.
            div { class: "ambient-grain fixed inset-0 pointer-events-none -z-[5]", "aria-hidden": "true" }

            // The window's drag strip along the top.
            div { class: "fixed top-0 left-0 right-0 h-[36px] z-[999] [-webkit-app-region:drag] pointer-events-none" }

            Sidebar {}

            // A pinned header and a scroll area under it (the scrollbar starts
            // below the title row). min-w-0 lets this column shrink to the
            // window: a flex item's automatic minimum counts the full length
            // of every truncated line.
            div { class: "flex-1 min-w-0 flex flex-col h-screen relative z-10 md:pl-12",
                div { class: "absolute top-0 left-0 w-full h-12 [-webkit-app-region:drag]" }

                div { class: "shrink-0 w-full flex flex-col items-center pt-12 px-4 md:px-8",
                    AppHeader {}
                }

                // The thumb shows only while scrolling (page script). pt-1.5
                // keeps first-row focus rings from being cut at the top.
                div { id: "hzmm-scroll", class: "scroll-fade-thumb flex-1 w-full overflow-auto scroll-smooth flex flex-col px-4 md:px-8 pt-1.5 pb-12",
                    main { class: if wide { "tab-width-spring w-full flex-1 mx-auto relative z-10 max-w-[1600px]" } else { "tab-width-spring w-full flex-1 mx-auto relative z-10 max-w-6xl" },
                        // Keyed by tab: a switch remounts the page and plays its entrance.
                        for current in std::iter::once(tab) {
                            div { key: "{current.id()}", class: tab_anim,
                                TabPage { tab: current }
                            }
                        }
                    }
                }
            }

            // Global overlays
            ToastContainer {}
            ConfirmModal {}
            ConfigEditorHost {}
            GlobalModals {}

            if *IS_UPDATING.read() {
                div { class: "fixed inset-0 z-[200] flex items-center justify-center p-4 [-webkit-app-region:no-drag]",
                    div { class: "absolute inset-0 bg-black/50 backdrop-blur-sm" }
                    div { class: "relative w-full max-w-xs bg-white/90 dark:bg-slate-900/90 backdrop-blur-2xl border border-white/60 dark:border-slate-700/50 rounded-[2rem] shadow-2xl p-8 flex flex-col items-center text-center gap-5 animate-modal-spring",
                        div { class: "relative w-16 h-16",
                            div { class: "absolute inset-0 rounded-full border-4 border-slate-200 dark:border-slate-700" }
                            div { class: "absolute inset-0 rounded-full border-4 border-transparent animate-spin", style: "border-top-color: var(--accent-500)" }
                        }
                        div {
                            h3 { class: "text-lg font-bold text-slate-800 dark:text-white", "{t.updatingTitle}" }
                            p { class: "text-sm text-slate-500 dark:text-slate-400 mt-1", "{t.updatingDesc}" }
                        }
                    }
                }
            }

            CaptionButtons {}

            // Over everything, like the React portals to the body.
            SortMenu {}
            if tab == Tab::Modules {
                ModDetailHost {}
            }
            if tab == Tab::Profiles && IMPORT_MODAL.read().is_some() {
                ProfileImportModal {}
            }
            if tab == Tab::Nexus {
                NexusOverlays {}
            }
        }
    }
}

/// The current tab's page.
#[component]
fn TabPage(tab: Tab) -> Element {
    match tab {
        Tab::Dashboard => rsx! { DashboardTab {} },
        Tab::Modules => rsx! { ModulesTab {} },
        Tab::Profiles => rsx! { ProfilesTab {} },
        Tab::Nexus => rsx! { NexusTab {} },
        Tab::Settings => rsx! { SettingsTab {} },
        _ => rsx! {
            div { class: "p-8 text-slate-500 dark:text-slate-400", "{tab.id()}" }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::relaunch_args;
    use hzmm_core::app_update::updated_from;
    use hzmm_core::nxm::find_nxm_url_in_args;

    /// As the started process sees its command line: its program path first.
    fn command_line(args: Vec<String>) -> Vec<String> {
        std::iter::once("C:\\HZMM\\HZMM Manager.exe".to_string()).chain(args).collect()
    }

    #[test]
    fn a_launch_while_quitting_waits_for_this_process_then_runs_as_it_would_have() {
        let link = "nxm://humanitz/mods/1/files/2?key=k&expires=1";
        let args = relaunch_args(4242, &["D:\\Other\\HZMM Manager.exe".into(), link.into()]);
        assert_eq!(args, ["--hzmm-updated-from", "4242", link]);
        let started = command_line(args);
        assert_eq!(updated_from(&started), Some(4242));
        assert_eq!(find_nxm_url_in_args(&started).as_deref(), Some(link));
        // A launch started by an update (it waited for its old version, then
        // found this one running): this process is the one it waits for now.
        let started = command_line(relaunch_args(7, &["x.exe".into(), "--hzmm-updated-from".into(), "4242".into()]));
        assert_eq!(updated_from(&started), Some(7));
        // A plain one.
        assert_eq!(relaunch_args(7, &["x.exe".into()]), ["--hzmm-updated-from", "7"]);
    }
}
