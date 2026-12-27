//! App.jsx's own state and the three utils/*-bridge.js openers: one window,
//! so one copy of each, readable from any component.

use crate::hooks::toast::{add_toast_with, ToastAction, ToastKind, ToastOptions};
use crate::i18n::{self, Texts};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use hzmm_core::types::ScannedMod;
use hzmm_core::ui_logic::error_text::{self, ErrorToastAction};
use serde_json::Value;
use std::cell::RefCell;
use std::time::Duration;

/// The sidebar's tabs, in its order (the tab-switch slide direction comes
/// from it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Dashboard,
    Modules,
    Profiles,
    Nexus,
    SteamWorkshop,
    Settings,
}

impl Tab {
    pub const ORDER: [Tab; 6] = [Tab::Dashboard, Tab::Modules, Tab::Profiles, Tab::Nexus, Tab::SteamWorkshop, Tab::Settings];

    pub fn index(self) -> usize {
        Tab::ORDER.iter().position(|t| *t == self).unwrap_or(0)
    }

    /// The React tab id (also the i18n key of its title).
    pub fn id(self) -> &'static str {
        match self {
            Tab::Dashboard => "dashboard",
            Tab::Modules => "modules",
            Tab::Profiles => "profiles",
            Tab::Nexus => "nexus",
            Tab::SteamWorkshop => "steamWorkshop",
            Tab::Settings => "settings",
        }
    }
}

/// How long a card stays pointed out after a toast's button sent the player
/// to it (the UE4SS Engine card, the Nexus API key): three pulses of
/// .animate-card-callout.
pub const CARD_CALLOUT_MS: u64 = 2800;

pub static LANG: GlobalSignal<String> = Signal::global(|| "zh-TW".to_string());
pub static ACTIVE_TAB: GlobalSignal<Tab> = Signal::global(|| Tab::Dashboard);
/// The tab before the current one (the slide direction).
pub static PREV_TAB: GlobalSignal<Tab> = Signal::global(|| Tab::Dashboard);
pub static MINIMIZE_TO_TRAY: GlobalSignal<bool> = Signal::global(|| true);
/// HZMM runs from the Temp folder (startup::runs_from_temp).
pub static IN_TEMP: GlobalSignal<bool> = Signal::global(|| false);
pub static AUTO_START: GlobalSignal<bool> = Signal::global(|| false);
pub static UI_ZOOM: GlobalSignal<f64> = Signal::global(|| 1.0);
/// Power users installing the same archive again and again skip the preview.
pub static SKIP_INSTALL_PREVIEW: GlobalSignal<bool> = Signal::global(|| false);
pub static CONFIG_EDITOR_MOD: GlobalSignal<Option<ScannedMod>> = Signal::global(|| None);
/// The mod the "link to Nexus" dialog is open for.
pub static LINK_TARGET: GlobalSignal<Option<ScannedMod>> = Signal::global(|| None);
/// Problem report dialog, while open.
pub static REPORT_REQUEST: GlobalSignal<Option<ReportRequest>> = Signal::global(|| None);
pub static UE4SS_CARD_CALLOUT: GlobalSignal<bool> = Signal::global(|| false);
pub static NEXUS_KEY_CALLOUT: GlobalSignal<bool> = Signal::global(|| false);
/// True once the splash is gone: start-up notices wait for it so they show on
/// the interface, in the player's language.
pub static SPLASH_GONE: GlobalSignal<bool> = Signal::global(|| false);
/// Counts the window's resizes (at most one a frame), for what measures
/// itself again after one (window.addEventListener('resize')).
pub static WINDOW_RESIZES: GlobalSignal<u64> = Signal::global(|| 0);
/// The scale of the display the window is on (1.25 for 125%).
pub static DISPLAY_SCALE: GlobalSignal<f64> = Signal::global(|| 1.0);

/// The UI text in the current language. Read during render, it re-renders the
/// component when the language changes.
pub fn t() -> &'static Texts {
    i18n::texts(&LANG.read())
}

/// A text by its i18n key, for the core's lookups (error sentences).
pub fn lookup(key: &str) -> Option<String> {
    t().get(key).map(str::to_string)
}

/// Switches tabs, remembering the one left (the slide direction).
pub fn set_active_tab(tab: Tab) {
    let current = *ACTIVE_TAB.peek();
    if current != tab {
        *PREV_TAB.write() = current;
        *ACTIVE_TAB.write() = tab;
    }
}

/// settings:set, its answer ignored as in the React build. Done here and now,
/// not on a worker: Electron's IPC delivered it before any later call, so a
/// call made after this one sees the new value (a key set, then validated).
/// A small JSON write, like electron-store's on Electron's main thread.
pub fn persist_setting(key: &'static str, value: Value) {
    let _ = hzmm_core::settings::set(crate::bridge::core(), key, value);
}

/// settings:get, in order with persist_setting.
pub fn get_setting(key: &str, default: Value) -> Value {
    hzmm_core::settings::get(crate::bridge::core(), key, default)
}

// --- App.jsx's settings handlers ---------------------------------------------

/// The header's language menu.
pub fn change_lang(code: &str) {
    *LANG.write() = code.to_string();
    // Stored profiles with a blank or non-text name are shown under the
    // language's placeholder: read them again under the new one (React's
    // loadProfiles ran again when its fallback name changed).
    crate::hooks::profiles::load_profiles();
    // index.html ships the start-up language. Keep <html lang> on the UI
    // language: Chromium picks CJK fallback fonts by it (Japanese kanji
    // otherwise get Chinese glyphs) and screen readers choose their voice by it.
    document::eval(&format!("document.documentElement.lang = {}", crate::components::js_string(code)));
    let code = code.to_string();
    spawn_forever(async move {
        crate::bridge::call(move |c| hzmm_core::locale::set_preference(c, &code)).await;
    });
}

pub fn set_minimize_to_tray(enabled: bool) {
    *MINIMIZE_TO_TRAY.write() = enabled;
    persist_setting("minimizeToTray", Value::Bool(enabled));
}

pub fn set_auto_start(enabled: bool) {
    *AUTO_START.write() = enabled;
    spawn_forever(async move {
        let _ = crate::bridge::call(move |c| hzmm_core::startup::set_auto_start(c, enabled)).await;
    });
}

pub fn set_skip_install_preview(enabled: bool) {
    *SKIP_INSTALL_PREVIEW.write() = enabled;
    persist_setting("skipInstallPreview", Value::Bool(enabled));
}

/// Zooms the interface. After the reflow, when the content area overflows
/// sideways, the window grows just enough to fit it (grow-only, clamped to
/// the screen); the horizontal scroll stays as the fallback past that.
pub fn set_ui_zoom(factor: f64) {
    let z = hzmm_core::ui_logic::zoom::clamp_zoom(factor);
    *UI_ZOOM.write() = z;
    dioxus::desktop::window().set_zoom_level(z);
    persist_setting("uiZoom", serde_json::json!(z));
    spawn_forever(async move {
        let needed = document::eval(&format!(
            "return await window.hzmm.neededWindowWidth({})",
            hzmm_core::js::number_to_string(z)
        ))
        .join::<f64>()
        .await;
        if let Ok(width) = needed {
            if width > 0.0 {
                crate::shell::fit_window(width);
            }
        }
    });
}

/// Ctrl+= / Ctrl+- / Ctrl+0.
pub fn zoom_key(key: &str) {
    use hzmm_core::ui_logic::zoom::{step_zoom, ZOOM_STEP};
    let z = *UI_ZOOM.peek();
    match key {
        "zoom-in" => set_ui_zoom(step_zoom(z, ZOOM_STEP)),
        "zoom-out" => set_ui_zoom(step_zoom(z, -ZOOM_STEP)),
        "zoom-reset" => set_ui_zoom(1.0),
        _ => {}
    }
}

// --- report-bridge.js --------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReportSourceUi {
    Settings,
    ErrorToast,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ReportRequest {
    pub source: ReportSourceUi,
    /// The error text the report is about.
    pub context: Option<String>,
    /// Tells requests apart (React compared the objects): another one while
    /// the dialog is open starts over, with an empty note.
    pub seq: u64,
}

thread_local! {
    static REPORT_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Opens the report dialog.
pub fn open_report(source: ReportSourceUi, context: Option<String>) {
    let seq = REPORT_SEQ.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    *REPORT_REQUEST.write() = Some(ReportRequest { source, context, seq });
}

/// Toast options for an install / update failure: stays up longer, with a
/// "Report this problem" button.
pub fn report_toast_options(message: String) -> ToastOptions {
    ToastOptions::long_with(ToastAction::new(t().reportThisProblem, move || {
        open_report(ReportSourceUi::ErrorToast, Some(message.clone()))
    }))
}

// --- ue4ss-card-bridge.js / nexus-key-bridge.js ------------------------------

thread_local! {
    static UE4SS_CALLOUT_TIMER: RefCell<Option<Task>> = const { RefCell::new(None) };
    static NEXUS_KEY_CALLOUT_TIMER: RefCell<Option<Task>> = const { RefCell::new(None) };
}

fn callout(signal: &'static GlobalSignal<bool>, timer: &'static std::thread::LocalKey<RefCell<Option<Task>>>) {
    *signal.write() = true;
    if let Some(old) = timer.with(|t| t.borrow_mut().take()) {
        old.cancel();
    }
    let task = spawn_forever(async move {
        tokio::time::sleep(Duration::from_millis(CARD_CALLOUT_MS)).await;
        *signal.write() = false;
    });
    timer.with(|t| *t.borrow_mut() = Some(task));
}

/// The Home page, with the UE4SS Engine card pointed out for a moment.
pub fn open_ue4ss_card() {
    set_active_tab(Tab::Dashboard);
    *crate::hooks::mods::ACTIVE_MODULE_ID.write() = None;
    callout(&UE4SS_CARD_CALLOUT, &UE4SS_CALLOUT_TIMER);
}

/// Settings, with the Nexus API key's card pointed out the same way.
pub fn open_nexus_key() {
    set_active_tab(Tab::Settings);
    *crate::hooks::mods::ACTIVE_MODULE_ID.write() = None;
    callout(&NEXUS_KEY_CALLOUT, &NEXUS_KEY_CALLOUT_TIMER);
}

/// "This mod needs UE4SS": stays up longer, with a button to the card.
pub fn ue4ss_card_toast_options() -> ToastOptions {
    ToastOptions::long_with(ToastAction::new(t().installUe4ss, open_ue4ss_card))
}

/// "Set your Nexus API key first": stays up longer, with a button to the key.
pub fn nexus_key_toast_options() -> ToastOptions {
    ToastOptions::long_with(ToastAction::new(t().nexusGoToSettings, open_nexus_key))
}

// --- utils/error-toast.js ----------------------------------------------------

/// The error the way a player should read it.
pub fn friendly_error_text(raw: &str) -> String {
    error_text::friendly_error_text(lookup, raw)
}

/// A failed install / update toast with "Report this problem": the toast
/// shows the readable error, the report keeps the raw one. An error whose fix
/// is installing UE4SS gets "Install UE4SS" in its place.
pub fn show_error_toast(prefix: &str, raw: &str) {
    let toast = error_text::error_toast(lookup, prefix, raw);
    let options = match toast.action {
        ErrorToastAction::GoToUe4ssCard => ue4ss_card_toast_options(),
        ErrorToastAction::Report { raw } => report_toast_options(raw),
    };
    add_toast_with(toast.message, ToastKind::Error, options);
}
