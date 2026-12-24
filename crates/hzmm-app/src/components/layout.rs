//! components/layout: the sidebar, the page header, and the window's caption
//! buttons and top resize edge (Electron drew those natively: its title bar
//! overlay and frameless resize border).

use crate::components::caption_glyph::{CaptionGlyph, Glyph};
use crate::components::common::{LgTag, LiquidGlass};
use crate::components::{use_dom_id, use_outside_mousedown, Icon};
use crate::hooks::app_update::{UpdateState, APP_VERSION, UPDATE_INFO, UPDATE_STATE};
use crate::hooks::game::{handle_launch, LaunchState, GAME_VERSION, IS_GAME_RUNNING, LAUNCH_STATE};
use crate::hooks::mods::ACTIVE_MODULE_ID;
use crate::hooks::update_checker::UPDATE_COUNT;
use crate::icons::{self, IconData};
use crate::page::ICON_URL;
use crate::state::{change_lang, set_active_tab, t, Tab, ACTIVE_TAB, DISPLAY_SCALE, LANG, PREV_TAB, UI_ZOOM, WINDOW_RESIZES};
use dioxus::desktop::tao::window::ResizeDirection;
use dioxus::desktop::DesktopContext;
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use hzmm_core::locale::SUPPORTED_LOCALES;
use hzmm_core::types::GameVersionInfo;
use hzmm_core::ui_logic::format::version_label;

/// Steam Workshop is a work-in-progress tab: HumanitZ has no official
/// Workshop yet, so the Electron build only showed it in dev builds. Not
/// ported; the nav count below follows this.
pub const SHOW_STEAM_WORKSHOP: bool = false;

/// Whether the window is maximized (the caption's maximize / restore glyph).
pub static IS_MAXIMIZED: GlobalSignal<bool> = Signal::global(|| false);

/// Whether the window is in full screen (F11), where it holds still; kept by
/// the caption (CaptionButtons).
static IS_FULL_SCREEN: GlobalSignal<bool> = Signal::global(|| false);

/// How the maximize button looks while a window over it has the mouse (a
/// run that asks for one, on Windows 11: snap_overlay.rs): the page never
/// sees that mouse, so the button's own :hover and :active never come. Idle
/// whenever the page has the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NcVisual {
    #[default]
    Idle,
    Hover,
    Press,
}

impl NcVisual {
    /// The button's data-nc attribute: none while idle.
    fn attribute(self) -> Option<&'static str> {
        match self {
            NcVisual::Idle => None,
            NcVisual::Hover => Some("hover"),
            NcVisual::Press => Some("press"),
        }
    }
}

/// The maximize button's look, from the window over it (NcVisual).
pub static MAX_BUTTON_NC: GlobalSignal<NcVisual> = Signal::global(|| NcVisual::Idle);

fn go_to(tab: Tab) {
    set_active_tab(tab);
    *ACTIVE_MODULE_ID.write() = None;
}

#[component]
fn YtSpinner(#[props(default)] class: String) -> Element {
    rsx! {
        svg { class: "yt-spinner {class}", view_box: "0 0 24 24", fill: "none",
            circle { class: "yt-spinner-track", cx: "12", cy: "12", r: "9.5", stroke: "currentColor", stroke_opacity: "0.2", stroke_width: "2.5" }
            circle { class: "yt-spinner-arc", cx: "12", cy: "12", r: "9.5", stroke: "currentColor", stroke_width: "2.5", stroke_linecap: "round" }
        }
    }
}

/// One sidebar tab: its radio and its label (the CSS pairs them as siblings
/// and counts the radios for the sliding capsule).
/// `updates`: the Modules tab's count of mods with a newer version.
#[component]
fn NavTab(tab: Tab, input_id: &'static str, icon: IconData, label: String, #[props(default)] updates: usize) -> Element {
    let active = *ACTIVE_TAB.read() == tab;
    let title = t().updatesAvailable;
    rsx! {
        input { r#type: "radio", name: "sidebar-tab", id: input_id, checked: active, onchange: move |_| go_to(tab) }
        label { r#for: input_id,
            Icon { icon, class: "w-5 h-5 shrink-0 transition-transform duration-300" }
            span { class: "hidden lg:block font-medium tracking-wide", "{label}" }
            span { class: "side-tip lg:hidden", "aria-hidden": "true", "{label}" }
            if updates > 0 {
                span { class: "ml-auto hidden lg:flex items-center justify-center min-w-[20px] h-5 px-1.5 text-[10px] font-bold rounded-full bg-sky-500 text-white shadow-sm", title, "{updates}" }
                span { class: "lg:hidden absolute top-2.5 right-4 w-2 h-2 rounded-full bg-sky-500 ring-2 ring-white dark:ring-slate-900" }
            }
        }
    }
}

/// The launch button's version badge.
fn game_version_badge(version: &Option<GameVersionInfo>) -> String {
    let filled = |s: &Option<String>| s.as_deref().filter(|v| !v.is_empty()).map(str::to_string);
    match version {
        Some(GameVersionInfo::Steam { version_name, build_id, .. }) => filled(version_name)
            .map(|v| format!("v{v}"))
            .or_else(|| filled(build_id).map(|b| format!("#{b}")))
            .unwrap_or_else(|| "v1.0".to_string()),
        Some(GameVersionInfo::File { file_version }) if !file_version.is_empty() => format!("v{file_version}"),
        _ => "v1.0".to_string(),
    }
}

#[component]
pub fn Sidebar() -> Element {
    let t = t();
    let tab = *ACTIVE_TAB.read();
    let prev = *PREV_TAB.read();
    // Which way the selection capsule travels decides which of its edges
    // leads (.sidebar-nav[data-dir]).
    let dir = if tab.index() >= prev.index() { "down" } else { "up" };
    let nav_count = if SHOW_STEAM_WORKSHOP { 6 } else { 5 };
    let update_state = *UPDATE_STATE.read();
    let has_update = matches!(update_state, UpdateState::Available | UpdateState::Downloading | UpdateState::Ready);
    let running = *IS_GAME_RUNNING.read();
    let launch = *LAUNCH_STATE.read();
    let launch_label = if running || launch == LaunchState::Confirmed {
        t.gameRunning
    } else if launch == LaunchState::Launching {
        t.launching
    } else {
        t.launch
    };
    let count = *UPDATE_COUNT.read();
    let launch_class = format!(
        "lg-tinted launch-hover relative w-full flex items-center justify-center lg:justify-start gap-3 text-white p-3 lg:px-5 lg:py-3.5 rounded-2xl lg:rounded-full transition-[translate,scale] duration-500 overflow-hidden z-10 {}",
        // While the game runs the tint turns emerald. A class, not inline
        // style: Dioxus keeps an inline property that a later style string
        // leaves out, so the green would outlive the game.
        if running {
            "cursor-default [--accent-rgb:16,185,129]"
        } else if launch != LaunchState::Idle {
            "cursor-default launch-active"
        } else {
            "hover:-translate-y-0.5 active:scale-95"
        }
    );
    let latest = UPDATE_INFO.read().as_ref().map(|i| i.latest_version.clone()).filter(|v| !v.is_empty());
    let app_version = APP_VERSION.read().clone();
    let shown_version = if app_version.is_empty() { "1.0.0".to_string() } else { app_version };
    rsx! {
        // Floating glass panel inset from the window edges. No refraction:
        // its backdrop is only the blurred light, so there is nothing to bend.
        LiquidGlass { tag: LgTag::Aside, refract: false, blur: 18.0, class: "relative m-3 mr-0 rounded-[28px] w-20 lg:w-64 flex flex-col z-20",
            div { class: "h-24 flex items-center justify-center lg:justify-start lg:px-8 border-b border-slate-900/[0.06] dark:border-white/[0.06] transition-colors duration-700 [-webkit-app-region:drag]",
                div {
                    "data-app-logo": "true",
                    class: "w-10 h-10 shrink-0 rounded-full logo-breath transition-[filter] duration-700",
                    style: "background-image: url({ICON_URL}); background-size: contain; background-repeat: no-repeat; background-position: center; filter: hue-rotate(var(--icon-hue-rotate));",
                }
                h1 { class: "hidden lg:block ml-4 text-2xl font-black tracking-widest text-transparent bg-clip-text transition-all duration-700", style: "background-image: linear-gradient(to right, var(--gradient-from), var(--gradient-to));",
                    "HZMM"
                }
            }

            nav { class: "flex-1 py-8 px-4 [-webkit-app-region:no-drag]",
                div { class: "sidebar-nav", "data-dir": dir, style: "--total-radio: {nav_count}",
                    NavTab { tab: Tab::Dashboard, input_id: "tab-dashboard", icon: icons::LAYOUT_DASHBOARD, label: t.dashboard }
                    NavTab { tab: Tab::Modules, input_id: "tab-modules", icon: icons::LAYERS, label: t.modules, updates: count }
                    NavTab { tab: Tab::Profiles, input_id: "tab-profiles", icon: icons::SAVE, label: t.profiles }
                    NavTab { tab: Tab::Nexus, input_id: "tab-nexus", icon: icons::COMPASS, label: t.nexus }
                    if SHOW_STEAM_WORKSHOP {
                        NavTab { tab: Tab::SteamWorkshop, input_id: "tab-steam-workshop", icon: icons::HAMMER, label: t.steamWorkshop }
                    }
                    NavTab { tab: Tab::Settings, input_id: "tab-settings", icon: icons::SETTINGS, label: t.settings }
                    div { class: "glider-container",
                        div { class: "glider" }
                    }
                }
            }

            // Update pill: the most important app-level state ("you should
            // update") above the launch button; it opens Settings, where the
            // download and install buttons are.
            if has_update {
                div { class: "px-4 pb-3 [-webkit-app-region:no-drag]",
                    button {
                        onclick: move |_| go_to(Tab::Settings),
                        title: t.newVersion,
                        class: "w-full flex items-center justify-center lg:justify-start gap-2 lg:gap-3 px-2 lg:px-4 py-2 lg:py-2.5 rounded-xl lg:rounded-full bg-gradient-to-r from-amber-400/20 to-orange-400/20 dark:from-amber-500/15 dark:to-orange-500/15 border border-amber-400/40 dark:border-amber-500/30 text-amber-700 dark:text-amber-300 hover:border-amber-500/60 dark:hover:border-amber-400/50 hover:bg-amber-400/25 dark:hover:bg-amber-500/20 hover:-translate-y-0.5 active:scale-95 animate-slide-up",
                        style: "transition: translate 200ms, scale 100ms, background-color 200ms, border-color 200ms; animation-duration: 400ms;",
                        Icon { icon: icons::ARROW_UP_CIRCLE, class: "w-4 h-4 lg:w-4 lg:h-4 shrink-0 animate-pulse ambient-loop" }
                        div { class: "hidden lg:flex flex-col items-start min-w-0 flex-1",
                            span { class: "text-[11px] font-black tracking-wider truncate", "{t.newVersion}" }
                            if let Some(latest) = latest {
                                span { class: "text-[10px] font-mono opacity-70 truncate",
                                    if update_state == UpdateState::Ready { "{t.updateReady}" } else { "{version_label(&latest)}" }
                                }
                            }
                        }
                    }
                }
            }

            // Launch Game button
            div { class: "px-4 pb-6 [-webkit-app-region:no-drag]",
                div { class: "relative w-full group side-tip-host",
                    div {
                        class: "absolute -inset-1.5 blur-lg opacity-40 animate-pulse ambient-loop transition-all duration-500 rounded-2xl lg:rounded-full pointer-events-none",
                        class: if running { "bg-gradient-to-r from-emerald-500 to-green-500" },
                        style: if !running { "background: linear-gradient(to right, var(--gradient-from), var(--gradient-to));" },
                    }
                    // Accent-tinted glass; the glow halo behind it is what the
                    // rim refracts. While the game runs the tint turns emerald.
                    // The page script centres icon and label on hover.
                    LiquidGlass {
                        tag: LgTag::Button,
                        onclick: move |_| handle_launch(),
                        disabled: running || launch != LaunchState::Idle,
                        aria_label: launch_label,
                        radius: 26.0,
                        edge: 10.0,
                        strength: 18.0,
                        blur: 4.0,
                        class: launch_class,
                        div { class: "icon-mover shrink-0 relative z-10",
                            div { class: "svg-wrapper",
                                if (running && launch == LaunchState::Idle) || launch == LaunchState::Confirmed {
                                    Icon { icon: icons::CHECK_CIRCLE, class: "w-5 h-5" }
                                } else if launch == LaunchState::Launching {
                                    YtSpinner { class: "w-5 h-5" }
                                } else {
                                    Icon { icon: icons::PLAY, class: "w-5 h-5 fill-white" }
                                }
                            }
                        }
                        div { class: "launch-content hidden lg:flex items-center gap-3 relative z-10 min-w-0 flex-1",
                            span { class: "launch-text font-black tracking-widest text-sm truncate whitespace-nowrap", "{launch_label}" }
                            span { class: "launch-badge font-mono text-[10px] font-bold bg-white/20 text-white/90 px-2 py-0.5 rounded-full whitespace-nowrap shrink-0 shadow-inner",
                                "{game_version_badge(&GAME_VERSION.read())}"
                            }
                        }
                    }
                    span { class: "side-tip lg:hidden", "aria-hidden": "true", "{launch_label}" }
                }
            }

            div { class: "hidden lg:flex p-4 border-t border-slate-900/[0.06] dark:border-white/[0.06] items-center gap-2 text-slate-400 dark:text-slate-500 transition-colors duration-700",
                Icon { icon: icons::SETTINGS, class: "w-4 h-4 rounded-full shrink-0" }
                span { class: "text-[10px] font-mono font-bold tracking-wider truncate",
                    "HZMM Manager v{shown_version}"
                }
            }
        }
    }
}

#[component]
pub fn AppHeader() -> Element {
    let t = t();
    let tab = *ACTIVE_TAB.read();
    let lang = LANG.read().clone();
    let mut open = use_signal(|| false);
    // The entry animation is dropped once it finishes. Left in place, its
    // `forwards` fill keeps an opacity animation active on the header, which
    // makes Chromium treat the header as a backdrop root: the glass menu below
    // could then only see (and blur) the header itself.
    let mut entered = use_signal(|| false);
    let menu_id = use_dom_id();
    use_outside_mousedown(&[&menu_id], move || open.set(false));
    // The header keeps the main content's max width so its right edge lines
    // up with the rightmost card; Nexus is wider, and the width springs.
    let wide = tab == Tab::Nexus;
    let title = match tab {
        Tab::Modules => t.modules,
        Tab::Dashboard => t.dashboard,
        Tab::Profiles => t.profiles,
        Tab::Nexus => t.nexus,
        Tab::SteamWorkshop => t.steamWorkshop,
        Tab::Settings => t.settings,
    };
    let current_name = SUPPORTED_LOCALES.iter().find(|l| l.code == lang).map(|l| l.name.to_string()).unwrap_or_else(|| lang.clone());
    let is_open = open();
    rsx! {
        header {
            onanimationend: move |e: Event<AnimationData>| {
                // Only its own entrance (the menu's animations bubble here).
                if e.data().animation_name() == "slideDownFade" {
                    entered.set(true);
                }
            },
            class: "w-full flex justify-between items-center mb-6 z-30 relative duration-700 select-none [-webkit-app-region:drag]",
            class: if !entered() { "animate-slide-down" },
            class: if wide { "max-w-[1600px]" } else { "max-w-6xl" },
            // Matches <main>'s springy width transition.
            style: "transition: max-width 500ms cubic-bezier(0.34, 1.56, 0.64, 1);",
            h2 { class: "text-2xl font-light text-slate-600 dark:text-slate-400 tracking-wide flex items-center gap-3 transition-colors duration-700",
                // splash.js waits for this to reach the screen, i.e. for the
                // interface's first paint, before starting its droplets.
                span { "elementtiming": "hzmm-ui", class: "text-slate-400 dark:text-slate-500 font-bold", "HZMM" }
                span { class: "text-slate-300 dark:text-slate-600", "/" }
                span { class: "font-bold text-slate-800 dark:text-slate-200", "{title}" }
            }

            div { class: "flex items-center gap-2 [-webkit-app-region:no-drag]",
                div { class: "relative", id: "{menu_id}",
                    // Glass capsule, like a toolbar item floating over the window.
                    LiquidGlass {
                        tag: LgTag::Button,
                        onclick: move |_| open.set(!is_open),
                        radius: 20.0,
                        edge: 8.0,
                        strength: 14.0,
                        blur: 8.0,
                        class: "group relative flex items-center gap-2 px-4 py-2 rounded-full text-slate-600 dark:text-slate-300 font-bold text-sm cursor-pointer transition-[scale] duration-300 hover:scale-105 active:scale-95",
                        Icon { icon: icons::GLOBE, class: "w-4 h-4 transition-transform duration-500 group-hover:rotate-[30deg]", style: "color: var(--accent-500)" }
                        span { class: "hidden sm:inline", "{current_name}" }
                        Icon { icon: icons::CHEVRON_DOWN, class: if is_open { "w-3 h-3 transition-transform duration-300 rotate-180" } else { "w-3 h-3 transition-transform duration-300" } }
                    }
                    if is_open {
                        // Floating glass menu: the cards underneath bend along its rim.
                        LiquidGlass {
                            radius: 22.0,
                            edge: 16.0,
                            strength: 30.0,
                            blur: 10.0,
                            class: "lg-menu absolute left-1/2 -translate-x-1/2 top-full mt-2 min-w-[140px] py-1.5 rounded-[22px] z-50 animate-zoom-in",
                            for (i, (code, name)) in SUPPORTED_LOCALES.iter().map(|l| (l.code, l.name)).enumerate() {
                                button {
                                    key: "{code}",
                                    onclick: move |_| {
                                        change_lang(code);
                                        open.set(false);
                                    },
                                    style: "animation-delay: {i * 40}ms",
                                    class: "w-full text-left px-4 py-2 text-sm cursor-pointer flex items-center gap-3 opacity-0 animate-[langItemIn_0.3s_ease_forwards] transition-colors duration-150",
                                    class: if code == lang { "font-bold text-[var(--accent-600)] dark:text-[var(--accent-400)]" } else { "text-slate-600 dark:text-slate-300 hover:bg-white/50 dark:hover:bg-white/[0.06]" },
                                    if code == lang {
                                        span { class: "w-1.5 h-1.5 rounded-full shrink-0", style: "background-color: var(--accent-500)" }
                                    }
                                    span { class: if code == lang { "" } else { "ml-[18px]" }, "{name}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The frame's sizes in device-independent pixels, Windows' unit for a
/// window frame: Electron's title bar overlay (36 tall, 46-wide buttons, the
/// first pixel of each left empty) and its frameless resize border (5 deep, diagonal for the
/// last 16 at a corner). A window over the maximize button (snap_overlay.rs)
/// is placed from the caption's two.
pub(crate) const CAPTION_HEIGHT: f64 = 36.0;
pub(crate) const CAPTION_BUTTON_WIDTH: f64 = 46.0;
const CAPTION_BUTTON_GAP: f64 = 1.0;
const RESIZE_EDGE: f64 = 5.0;
const RESIZE_CORNER: f64 = 16.0;

/// `dip` device-independent pixels as CSS px at UI zoom `zoom`: the zoom
/// scales the whole page (WebView2's zoom factor), while a window frame
/// keeps its size whatever the page's zoom.
pub(super) fn frame_px(dip: f64, zoom: f64) -> String {
    let zoom = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
    format!("{}px", (dip / zoom * 1000.0).round() / 1000.0)
}

/// Presses on the frame stop at #root, where Dioxus listens too, so the
/// frame's own handlers still run: the document's "pressed outside"
/// watchers (hzmm.watchOutside) never see them, as they never see a press
/// on a native frame, and an open menu stays open.
const FRAME_PRESS_GUARD: &str = "const root = document.getElementById('root');
if (root && !root.hzmmFramePresses) {
  root.hzmmFramePresses = true;
  root.addEventListener('mousedown', e => {
    if (e.target instanceof Element && e.target.closest('.window-frame')) e.stopPropagation();
  });
}";

/// A press on one of the page's frame edges: with the left button, the
/// system's resize as from a native frame edge, or, the second press of a
/// double click on the top edge, that double click handed to Windows as from
/// a native top edge (shell::press_resize_edge). A press with any button
/// leaves the keyboard focus where it was: the page never saw a press on the
/// native edge.
fn resize_from(e: MouseEvent, direction: ResizeDirection) {
    e.prevent_default();
    if e.trigger_button() == Some(MouseButton::Primary) {
        crate::shell::press_resize_edge(direction);
    }
}

/// The window frame, which the page draws as the window has none of its own
/// (Electron drew it natively):
/// - minimize / maximize / close where Electron's title bar overlay put
///   them, the top-right corner, drawn as Chromium drew them there: its
///   glyphs (caption_glyph.rs) and colours, the close button red under the
///   mouse, named in the interface's language;
/// - a resize edge along the top, diagonal at the top-left corner: the page
///   covers the window's own top edge (the other edges resize outside the
///   page), and a double click on it is handed to Windows as one on a
///   native top edge. None while maximized or in full screen, where the
///   window doesn't resize.
///
/// Sized in device-independent pixels whatever the UI zoom. A press leaves
/// the keyboard focus where it was, as on a native caption: a focused button
/// would take the next Space or Enter. Marked `window-frame`, which the
/// splash leaves visible and usable above it (splash.css).
///
/// In a run that asks for it (snap_overlay.rs: debug builds with
/// HZMM_TRY_SNAP_OVERLAY set), on Windows 11, a transparent window of the
/// app's own lies over the maximize button, meant to have Windows show its
/// Snap Layouts there as over 1.x's native button: it takes the button's
/// mouse, its hover and press come back as the button's data-nc attribute,
/// and it goes by the button's name. Every other run has no window there:
/// the button has its own :hover and :active, as it has wherever none lies
/// over it (full screen, Windows 10).
#[component]
pub fn CaptionButtons() -> Element {
    use_hook(|| {
        document::eval(FRAME_PRESS_GUARD);
    });
    // No window in unit tests.
    let desktop = use_hook(try_consume_context::<DesktopContext>);
    use_hook({
        let desktop = desktop.clone();
        move || {
            let Some(mut looks) = desktop.as_ref().and_then(|d| crate::snap_overlay::install(&d.window)) else { return };
            spawn(async move {
                while let Some(look) = looks.recv().await {
                    *MAX_BUTTON_NC.write() = look;
                }
            });
        }
    });
    use_drop(crate::snap_overlay::uninstall);
    // A window over the maximize button, which takes its mouse, goes by the
    // button's name.
    use_effect(|| {
        let t = t();
        crate::snap_overlay::set_name(if *IS_MAXIMIZED.read() { t.windowRestore } else { t.windowMaximize });
    });
    // Full screen comes and goes with a resize of the page (F11, the
    // maximize button there, a launch that puts it back); tao has noted
    // the new state by then.
    use_effect(move || {
        let _ = WINDOW_RESIZES.read();
        if let Some(desktop) = &desktop {
            let full_screen = desktop.window.fullscreen().is_some();
            if *IS_FULL_SCREEN.peek() != full_screen {
                *IS_FULL_SCREEN.write() = full_screen;
            }
        }
    });
    let t = t();
    let maximized = *IS_MAXIMIZED.read();
    let maximize_look = MAX_BUTTON_NC.read().attribute();
    let resizes = !maximized && !*IS_FULL_SCREEN.read();
    let zoom = *UI_ZOOM.read();
    let height = frame_px(CAPTION_HEIGHT, zoom);
    let buttons_width = frame_px(3.0 * CAPTION_BUTTON_WIDTH, zoom);
    // The gap takes a pixel of the button's own width, which the glyph's
    // centre doesn't move for.
    let gap = frame_px(CAPTION_BUTTON_GAP, zoom);
    let button_style = format!("width: {}; border-left: {gap} solid transparent; padding-right: {gap};", frame_px(CAPTION_BUTTON_WIDTH, zoom));
    let (scale, rounded) = (*DISPLAY_SCALE.read(), crate::snap_overlay::on_windows_11());
    let edge = frame_px(RESIZE_EDGE, zoom);
    let corner = frame_px(RESIZE_CORNER, zoom);
    let base = "h-full flex items-center justify-center bg-clip-padding text-[#6b7280] dark:text-[#94a3b8] transition-colors ease-out active:duration-0";
    rsx! {
        if resizes {
            div {
                class: "window-frame fixed top-0 left-0 z-[1000] [-webkit-app-region:no-drag]",
                "aria-hidden": "true",
                style: "width: {corner}; height: {edge}; cursor: nwse-resize;",
                onmousedown: move |e| resize_from(e, ResizeDirection::NorthWest),
            }
            div {
                class: "window-frame fixed top-0 z-[1000] [-webkit-app-region:no-drag]",
                "aria-hidden": "true",
                style: "left: {corner}; right: {buttons_width}; height: {edge}; cursor: ns-resize;",
                onmousedown: move |e| resize_from(e, ResizeDirection::North),
            }
        }
        div {
            class: "window-frame fixed top-0 right-0 flex z-[1000] [-webkit-app-region:no-drag] select-none",
            style: "height: {height};",
            onmousedown: move |e| e.prevent_default(),
            button {
                class: "{base} hover:bg-black/10 dark:hover:bg-white/10 active:bg-black/20 dark:active:bg-white/20",
                style: "{button_style}",
                tabindex: "-1",
                "aria-label": t.windowMinimize,
                onclick: move |_| crate::shell::minimize_window(),
                CaptionGlyph { glyph: Glyph::Minimize, scale, zoom, rounded }
            }
            button {
                class: "{base} hover:bg-black/10 dark:hover:bg-white/10 active:bg-black/20 dark:active:bg-white/20 data-[nc=hover]:bg-black/10 dark:data-[nc=hover]:bg-white/10 data-[nc=press]:bg-black/20 dark:data-[nc=press]:bg-white/20",
                style: "{button_style}",
                tabindex: "-1",
                "data-nc": maximize_look,
                "aria-label": if maximized { t.windowRestore } else { t.windowMaximize },
                onclick: move |_| crate::shell::toggle_maximize_window(),
                CaptionGlyph { glyph: if maximized { Glyph::Restore } else { Glyph::Maximize }, scale, zoom, rounded }
            }
            button {
                class: "{base} hover:bg-[#e81123] hover:text-white dark:hover:text-white active:bg-[#e81123]/60",
                style: "{button_style}",
                tabindex: "-1",
                "aria-label": t.close,
                onclick: move |_| crate::shell::close_window(),
                CaptionGlyph { glyph: Glyph::Close, scale, zoom, rounded }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus::core::{AttributeValue, Mutation, VirtualDom};

    const SPLASH_CSS: &str = include_str!("../../assets/splash.css");

    /// The attributes the frame sets from its state, as (name, value), with
    /// the interface in `lang`, the window maximized or not, in full screen
    /// or not, at UI zoom `zoom`.
    fn frame_attributes(lang: &str, maximized: bool, full_screen: bool, zoom: f64) -> Vec<(String, String)> {
        frame_attributes_with(lang, maximized, full_screen, zoom, NcVisual::Idle)
    }

    /// As `frame_attributes`, the maximize button looking `look` from the
    /// window over it.
    fn frame_attributes_with(lang: &str, maximized: bool, full_screen: bool, zoom: f64, look: NcVisual) -> Vec<(String, String)> {
        let mut dom = VirtualDom::new(CaptionButtons);
        dom.in_runtime(|| {
            *LANG.write() = lang.to_string();
            *IS_MAXIMIZED.write() = maximized;
            *IS_FULL_SCREEN.write() = full_screen;
            *UI_ZOOM.write() = zoom;
            *MAX_BUTTON_NC.write() = look;
        });
        dom.rebuild_to_vec()
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::SetAttribute { name, value: AttributeValue::Text(value), .. } => Some((name.to_string(), value)),
                _ => None,
            })
            .collect()
    }

    fn attribute(attributes: Vec<(String, String)>, wanted: &str) -> Vec<String> {
        attributes.into_iter().filter(|(name, _)| name == wanted).map(|(_, value)| value).collect()
    }

    #[test]
    fn caption_buttons_are_named_in_the_interface_language() {
        let labels = |lang: &str, maximized: bool| attribute(frame_attributes(lang, maximized, false, 1.0), "aria-label");
        assert_eq!(labels("zh-TW", false), ["最小化", "最大化", "關閉"]);
        assert_eq!(labels("zh-TW", true), ["最小化", "還原", "關閉"]);
        assert_eq!(labels("de", false), ["Minimieren", "Maximieren", "Schließen"]);
        assert_eq!(labels("en", true), ["Minimize", "Restore", "Close"]);
    }

    #[test]
    fn the_frame_keeps_its_size_whatever_the_zoom() {
        assert_eq!(frame_px(36.0, 1.0), "36px");
        assert_eq!(frame_px(36.0, 0.5), "72px");
        assert_eq!(frame_px(46.0, 2.0), "23px");
        assert_eq!(frame_px(36.0, 1.1), "32.727px");
        // No usable zoom: the size as it is.
        assert_eq!(frame_px(10.0, 0.0), "10px");
        assert_eq!(frame_px(10.0, f64::NAN), "10px");

        // At 50% the page draws everything at half size: the frame is set
        // at twice its size.
        let half = attribute(frame_attributes("en", false, false, 0.5), "style");
        for style in [
            "height: 72px;",
            "width: 92px; border-left: 2px solid transparent; padding-right: 2px;",
            "width: 32px; height: 10px; cursor: nwse-resize;",
            "left: 32px; right: 276px; height: 10px; cursor: ns-resize;",
        ] {
            assert!(half.iter().any(|s| s == style), "{style} not in {half:?}");
        }
    }

    #[test]
    fn the_maximize_button_looks_as_the_window_over_it_says() {
        let looks = |look: NcVisual| attribute(frame_attributes_with("en", false, false, 1.0, look), "data-nc");
        assert_eq!(looks(NcVisual::Hover), ["hover"]);
        assert_eq!(looks(NcVisual::Press), ["press"]);
        assert!(looks(NcVisual::Idle).is_empty());
        // Maximized: the restore button, the same button.
        assert_eq!(attribute(frame_attributes_with("en", true, false, 1.0, NcVisual::Hover), "data-nc"), ["hover"]);
        // The looks it is given are its own :hover and :active ones, which
        // stay for where no window lies over it.
        let classes = attribute(frame_attributes("en", false, false, 1.0), "class");
        let maximize = classes.iter().find(|c| c.contains("data-[nc=")).expect("the maximize button's class");
        for (own, given) in [
            ("hover:bg-black/10", "data-[nc=hover]:bg-black/10"),
            ("dark:hover:bg-white/10", "dark:data-[nc=hover]:bg-white/10"),
            ("active:bg-black/20", "data-[nc=press]:bg-black/20"),
            ("dark:active:bg-white/20", "dark:data-[nc=press]:bg-white/20"),
        ] {
            let words: Vec<&str> = maximize.split_whitespace().collect();
            assert!(words.contains(&own) && words.contains(&given), "{own} / {given} in {maximize}");
        }
        // Only the maximize button has a window over it.
        assert_eq!(classes.iter().filter(|c| c.contains("data-[nc=")).count(), 1);
    }

    #[test]
    fn no_window_goes_over_the_maximize_button_in_a_page_without_one() {
        // Unit tests have no window (no DesktopContext).
        let mut dom = VirtualDom::new(CaptionButtons);
        dom.rebuild_in_place();
        assert!(!crate::snap_overlay::installed());
        drop(dom);
        assert!(!crate::snap_overlay::installed());
    }

    #[cfg(windows)]
    #[test]
    fn a_window_over_the_maximize_button_goes_by_the_button_s_name() {
        // The buttons drawn again, then their effects run.
        let settle = |dom: &mut VirtualDom| {
            dom.render_immediate_to_vec();
            dom.process_events();
        };
        let mut dom = VirtualDom::new(CaptionButtons);
        dom.in_runtime(|| {
            *LANG.write() = "en".to_string();
            *IS_MAXIMIZED.write() = false;
        });
        dom.rebuild_in_place();
        settle(&mut dom);
        assert_eq!(crate::snap_overlay::name(), "Maximize");
        // Maximized, then another language: renamed each time, as the
        // button's own aria-label.
        dom.in_runtime(|| *IS_MAXIMIZED.write() = true);
        settle(&mut dom);
        assert_eq!(crate::snap_overlay::name(), "Restore");
        dom.in_runtime(|| *LANG.write() = "zh-TW".to_string());
        settle(&mut dom);
        assert_eq!(crate::snap_overlay::name(), "還原");
    }

    #[test]
    fn the_window_over_the_maximize_button_covers_it_at_every_scale_and_zoom() {
        use crate::snap_overlay::max_button_rect;
        let css_px = |dip: f64, zoom: f64| frame_px(dip, zoom).trim_end_matches("px").parse::<f64>().unwrap();
        for dpi in [96, 120, 144, 168, 192] {
            for client in [1280, 1601] {
                let (x, y, width, height) = max_button_rect(client, dpi);
                for zoom in [0.5, 1.0, 1.1, 2.0] {
                    // The page's button in physical pixels: CSS px at the UI
                    // zoom and the display's scale, in the page's top-right
                    // corner, second from the right.
                    let scale = f64::from(dpi) / 96.0 * zoom;
                    let button_width = css_px(CAPTION_BUTTON_WIDTH, zoom) * scale;
                    let button_height = css_px(CAPTION_HEIGHT, zoom) * scale;
                    let button_left = f64::from(client) - 2.0 * button_width;
                    let at = format!("{dpi} dpi, zoom {zoom}, {client} wide");
                    assert!((f64::from(width) - button_width).abs() <= 1.0, "{at}: {width} vs {button_width}");
                    assert!((f64::from(height) - button_height).abs() <= 1.0, "{at}: {height} vs {button_height}");
                    assert!((f64::from(x) - button_left).abs() <= 1.0, "{at}: {x} vs {button_left}");
                    assert_eq!(y, 0, "{at}");
                }
            }
        }
    }

    #[test]
    fn the_resize_edge_is_there_only_while_the_window_resizes() {
        let styles = |maximized: bool, full_screen: bool| attribute(frame_attributes("en", maximized, full_screen, 1.0), "style");
        let normal = styles(false, false);
        assert!(normal.iter().any(|s| s.contains("cursor: ns-resize")), "{normal:?}");
        assert!(normal.iter().any(|s| s.contains("cursor: nwse-resize")), "{normal:?}");
        // Maximized, in full screen (from a normal window or a maximized
        // one): it holds still, so no edge; the buttons stay.
        for (maximized, full_screen) in [(true, false), (false, true), (true, true)] {
            let held = styles(maximized, full_screen);
            assert!(held.iter().any(|s| s == "height: 36px;"), "{held:?}");
            assert!(!held.iter().any(|s| s.contains("resize")), "{held:?}");
        }
    }

    /// A press with `button` as the page sends it.
    fn serialized_press(button: MouseButton) -> dioxus::html::SerializedMouseData {
        use dioxus::html::geometry::{ClientPoint, Coordinates, ElementPoint, PagePoint, ScreenPoint};
        use dioxus::html::input_data::MouseButtonSet;
        use dioxus::html::Modifiers;
        let at = Coordinates::new(ScreenPoint::new(0.0, 0.0), ClientPoint::new(0.0, 0.0), ElementPoint::new(0.0, 0.0), PagePoint::new(0.0, 0.0));
        dioxus::html::SerializedMouseData::new(Some(button), MouseButtonSet::only(button), at, Modifiers::empty())
    }

    /// A press on the page with `button`, as a handler gets it.
    fn press(button: MouseButton) -> MouseEvent {
        Event::new(std::rc::Rc::new(dioxus::html::MouseData::new(serialized_press(button))), true)
    }

    #[test]
    fn a_press_on_the_resize_edge_with_another_button_keeps_the_focus_and_resizes_nothing() {
        for button in [MouseButton::Secondary, MouseButton::Auxiliary] {
            let e = press(button);
            // There is no window here: starting a resize would panic.
            resize_from(e.clone(), ResizeDirection::North);
            assert!(!e.default_action_enabled(), "{button:?}");
        }
    }

    #[test]
    fn a_press_on_the_caption_buttons_keeps_the_focus() {
        use dioxus::core::ElementId;
        use dioxus::html::{PlatformEventData, SerializedHtmlEventConverter};
        // The page's events arrive serialized, as in the window.
        dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
        // Maximized: no resize edge, so the buttons' bar is all that listens
        // for presses (its buttons only for clicks).
        let mut dom = VirtualDom::new(CaptionButtons);
        dom.in_runtime(|| {
            *LANG.write() = "en".to_string();
            *IS_MAXIMIZED.write() = true;
            *IS_FULL_SCREEN.write() = false;
            *UI_ZOOM.write() = 1.0;
        });
        let listening: Vec<ElementId> = dom
            .rebuild_to_vec()
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::NewEventListener { name, id } if name == "mousedown" => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(listening.len(), 1, "{listening:?}");
        for button in [MouseButton::Primary, MouseButton::Secondary, MouseButton::Auxiliary] {
            let data: std::rc::Rc<dyn std::any::Any> = std::rc::Rc::new(PlatformEventData::new(Box::new(serialized_press(button))));
            let e = Event::new(data, true);
            dom.runtime().handle_event("mousedown", e.clone(), listening[0]);
            assert!(!e.default_action_enabled(), "{button:?}");
        }
    }

    /// The declarations of the first rule in splash.css whose selector ends
    /// with `selector`.
    fn splash_rule(selector: &str) -> &'static str {
        let at = SPLASH_CSS.find(&format!("{selector} {{")).unwrap_or_else(|| panic!("no rule for {selector}"));
        let rule = &SPLASH_CSS[at..];
        &rule[rule.find('{').unwrap() + 1..rule.find('}').unwrap()]
    }

    fn z_index(declarations: &str) -> u32 {
        let at = declarations.find("z-index:").expect("a z-index") + "z-index:".len();
        declarations[at..].trim_start().split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap()
    }

    #[test]
    fn splash_css_is_only_css() {
        // It goes into a <style> as it is: anything ahead of the first rule
        // would become part of that rule's selector, and the browser would
        // drop the rule (the splash's place over the window, its colours).
        assert!(SPLASH_CSS.trim_start().starts_with("/*"));
        for markup in ["<style", "</style", "<meta", "<title", "<!--", "-->"] {
            assert!(!SPLASH_CSS.contains(markup), "{markup} in splash.css");
        }
        let mut code = String::new();
        let mut rest = SPLASH_CSS;
        while let Some(start) = rest.find("/*") {
            code.push_str(&rest[..start]);
            let end = rest[start..].find("*/").expect("a closed comment");
            rest = &rest[start + end + 2..];
        }
        code.push_str(rest);
        assert_eq!(code.matches('{').count(), code.matches('}').count());
        assert!(splash_rule("#splash-screen").contains("position: fixed"));
    }

    #[test]
    fn the_splash_leaves_the_window_frame_visible_above_it() {
        let frame = splash_rule("#root .window-frame");
        assert!(frame.contains("visibility: visible"), "{frame}");
        assert!(z_index(frame) > z_index(splash_rule("#splash-screen")), "{frame}");
        // The interface fades out around the frame: opacity on #root would
        // take the frame inside it along.
        assert!(!SPLASH_CSS.contains("#root { opacity"));
        assert!(splash_rule("> :not(.window-frame)").contains("opacity: 0"));
    }

    #[test]
    fn version_badge() {
        let steam = |name: Option<&str>, build: Option<&str>| GameVersionInfo::Steam {
            version_name: name.map(str::to_string),
            build_id: build.map(str::to_string),
            last_updated: None,
        };
        assert_eq!(game_version_badge(&Some(steam(Some("1.2"), Some("99")))), "v1.2");
        assert_eq!(game_version_badge(&Some(steam(Some(""), Some("99")))), "#99");
        assert_eq!(game_version_badge(&Some(steam(None, None))), "v1.0");
        assert_eq!(game_version_badge(&Some(GameVersionInfo::File { file_version: "0.9.1".into() })), "v0.9.1");
        assert_eq!(game_version_badge(&None), "v1.0");
    }
}
