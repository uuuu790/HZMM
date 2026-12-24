//! components/tabs/SettingsTab.jsx: look, behaviour, the game folder and
//! Nexus, maintenance, backups, about and app updates.

use crate::components::common::{GlassCard, Toggle};
use crate::components::Icon;
use crate::hooks::app_update::{handle_check_update, handle_download_update, handle_install_update, UpdateState, APP_VERSION, UPDATE_ERROR, UPDATE_INFO, UPDATE_PROGRESS, UPDATE_STATE};
use crate::hooks::backups::{handle_backup, handle_delete_backup, handle_restore_backup, BACKUPS, BACKUP_LOADING};
use crate::hooks::field::use_field;
use crate::hooks::game::{handle_browse_path, handle_conflict_scan, handle_detect_path, handle_open_logs, DETECTING, GAME_PATH};
use crate::hooks::mods::{handle_set_nexus_api_key, NEXUS_API_KEY};
use crate::hooks::nxm::{handle_set_nxm_enabled, NXM_ENABLED};
use crate::hooks::theme::{change_theme, toggle_dark, IS_DARK, THEME_ID};
use crate::icons::{self, IconData};
use crate::shell::{open_external, open_path};
use crate::state::{
    lookup, open_report, set_auto_start, set_minimize_to_tray, set_skip_install_preview, set_ui_zoom, t, ReportSourceUi, AUTO_START,
    MINIMIZE_TO_TRAY, NEXUS_KEY_CALLOUT, SKIP_INSTALL_PREVIEW, UI_ZOOM,
};
use crate::theme::THEME_PRESETS;
use dioxus::prelude::*;
use hzmm_core::js::math_round;
use hzmm_core::lenient::truthy;
use hzmm_core::ui_logic::error_text::friendly_update_error_text;
use hzmm_core::types::BackupInfo;
use hzmm_core::ui_logic::format::{format_backup_timestamp, format_bytes, format_local_date_time, known_percent, version_label};
use serde_json::Value;

/// Where a player gets the new version by hand when the in-app update can't
/// install it.
const HZMM_RELEASES_URL: &str = "https://github.com/uuuu790/HZMM/releases/latest";

/// Neutral pill button that picks up the theme accent on hover.
const SECONDARY_BTN: &str = "flex items-center justify-center gap-1.5 px-3.5 py-2 text-xs font-bold rounded-full border border-slate-200/80 dark:border-slate-700/70 bg-white/60 dark:bg-slate-800/60 text-slate-600 dark:text-slate-300 hover:text-[var(--accent-600)] dark:hover:text-[var(--accent-400)] hover:border-[rgba(var(--accent-rgb),0.45)] hover:bg-[rgba(var(--accent-rgb),0.08)] transition-all duration-300 active:scale-95 shadow-sm";

/// Small underlined text button, for the follow-ups under an error line.
const TEXT_LINK_BTN: &str = "text-[11px] font-bold text-slate-500 dark:text-slate-400 hover:text-[var(--accent-600)] dark:hover:text-[var(--accent-400)] underline underline-offset-2 transition-colors";

/// The accent-filled button (create backup, download update); the React
/// version swapped its colour and shadow on mouse enter / leave.
const ACCENT_BTN: &str = "flex items-center gap-2 px-4 py-2 text-xs font-bold rounded-full text-white transition-all duration-300 active:scale-95 shadow-sm bg-[var(--accent-500)] hover:bg-[var(--accent-600)] hover:shadow-[0_10px_15px_-3px_rgba(var(--accent-rgb),0.3)]";

const CARD_CLASS: &str = "group flex flex-col gap-3 px-4 py-3 md:px-5 md:py-3.5";

/// One stagger for the whole page: the cards cascade top to bottom.
fn card_anim(index: usize) -> String {
    format!("animation-fill-mode: both; animation-delay: {}ms; animation-duration: 500ms;", index.min(12) * 30)
}

/// The end of the path ("C:\…\common\HumanitZ"): the folder name is the part
/// that matters; the full path stays in the tooltip.
pub fn shorten_path(p: &str) -> String {
    let parts: Vec<&str> = p.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        return p.to_string();
    }
    let sep = if p.contains('\\') { "\\" } else { "/" };
    [parts[0], "…", parts[parts.len() - 2], parts[parts.len() - 1]].join(sep)
}

/// The changelog's lines as drawn: `## ` headings, `- ` bullets, the rest
/// plain; blank lines dropped.
#[derive(Debug, PartialEq)]
pub enum ChangelogLine {
    Heading(String),
    Bullet(String),
    Text(String),
}

pub fn changelog_lines(changelog: &str) -> Vec<ChangelogLine> {
    changelog
        .split('\n')
        .filter_map(|line| {
            let trimmed = hzmm_core::js::trim(line);
            if trimmed.is_empty() {
                None
            } else if trimmed.starts_with("## ") {
                Some(ChangelogLine::Heading(trimmed.replacen("## ", "", 1)))
            } else if trimmed.starts_with("- ") {
                Some(ChangelogLine::Bullet(trimmed.replacen("- ", "", 1)))
            } else {
                Some(ChangelogLine::Text(trimmed.to_string()))
            }
        })
        .collect()
}

/// Every settings row shares one anatomy (accent icon chip, title and
/// description, controls on the right), so the page reads as one system.
/// The row wraps on narrow windows: the controls drop below the text
/// instead of squeezing it.
#[component]
fn SettingRow(icon: IconData, title: String, desc: String, #[props(default)] badge: Option<Element>, #[props(default)] no_controls: bool, children: Element) -> Element {
    rsx! {
        div { class: "flex flex-wrap items-center gap-x-4 gap-y-2",
            div {
                class: "p-2.5 rounded-full border shrink-0 shadow-sm transition-transform duration-500 group-hover:scale-110",
                style: "background-color: rgba(var(--accent-rgb), 0.12); border-color: rgba(var(--accent-rgb), 0.25); color: var(--accent-500);",
                Icon { icon, class: "w-5 h-5" }
            }
            div { class: "flex flex-col flex-1 min-w-[12rem]",
                div { class: "flex items-center gap-2 min-w-0",
                    h4 { class: "text-sm md:text-base font-bold text-slate-800 dark:text-slate-100 truncate leading-tight transition-colors duration-700", "{title}" }
                    {badge}
                }
                if !desc.is_empty() {
                    p { class: "mt-0.5 text-[11px] md:text-xs text-slate-500 dark:text-slate-400 font-medium leading-snug transition-colors duration-700", "{desc}" }
                }
            }
            if !no_controls {
                div { class: "flex items-center gap-2 shrink-0 ml-auto", {children} }
            }
        }
    }
}

#[component]
fn SectionLabel(text: String) -> Element {
    rsx! {
        h3 { class: "px-4 pt-4 first:pt-0 -mb-1 text-[11px] font-bold tracking-[0.14em] text-slate-400 dark:text-slate-500 transition-colors duration-700", "{text}" }
    }
}

#[component]
fn Divider() -> Element {
    rsx! { div { class: "h-px bg-slate-200/60 dark:bg-slate-700/50" } }
}

/// Shown under the Check / Download button after that step failed.
#[component]
fn UpdateErrorNote(message: Option<String>) -> Element {
    match message.filter(|m| !m.is_empty()) {
        Some(m) => rsx! { span { class: "text-[11px] font-medium text-right max-w-[220px] leading-snug text-red-500 dark:text-red-400", "{m}" } },
        None => rsx! {},
    }
}

#[component]
pub fn SettingsTab() -> Element {
    let t = t();
    let dark = *IS_DARK.read();
    let theme_id = THEME_ID.read().clone();

    // The slider moves a draft; the real zoom applies on release, so the
    // whole UI doesn't re-scale on every step mid-drag.
    let mut draft_zoom = use_signal(|| *UI_ZOOM.peek());
    let (zoom_field, key_field) = (use_field(), use_field());
    use_effect(move || draft_zoom.set(*UI_ZOOM.read()));
    let commit_zoom = move || {
        let draft = *draft_zoom.peek();
        if draft != *UI_ZOOM.peek() {
            set_ui_zoom(draft);
        }
    };
    let ui_zoom = *UI_ZOOM.read();

    // A toast sent the player here for the Nexus API key: its card on screen.
    let callout = *NEXUS_KEY_CALLOUT.read();
    use_effect(move || {
        if *NEXUS_KEY_CALLOUT.read() {
            document::eval("const c = document.querySelector('[data-nexus-key-card]'); if (c) c.scrollIntoView({ block: 'nearest' });");
        }
    });

    let game_path = GAME_PATH.read().clone().filter(|p| !p.is_empty());
    let detecting = *DETECTING.read();
    let api_key = NEXUS_API_KEY.read().clone();
    let backups: Vec<BackupInfo> = BACKUPS.read().iter().filter(|b| !b.legacy).cloned().collect();
    let backup_loading = *BACKUP_LOADING.read();
    let app_version = APP_VERSION.read().clone();
    let shown_version = if app_version.is_empty() { "1.0.0".to_string() } else { app_version };
    let update_state = *UPDATE_STATE.read();
    let update_error = UPDATE_ERROR.read().clone();
    let update_info = UPDATE_INFO.read().clone();
    let update_pct = known_percent(*UPDATE_PROGRESS.read() as f64);

    rsx! {
        div { class: "flex flex-col gap-3 w-full px-2",

            // ============ Interface ============
            SectionLabel { text: t.settingsGroupInterface }

            div { class: "animate-slide-up", style: card_anim(0),
                GlassCard { is_pill: false, onclick: move |_| toggle_dark(), class: CARD_CLASS,
                    SettingRow {
                        icon: if dark { icons::MOON } else { icons::SUN },
                        title: t.appearance,
                        desc: t.appearanceDesc,
                        badge: rsx! {
                            span { class: "shrink-0 text-[10px] text-slate-500 dark:text-slate-400 font-mono bg-slate-100 dark:bg-slate-800 px-2 py-0.5 rounded-full border border-slate-200 dark:border-slate-700 leading-none transition-colors duration-700 shadow-inner",
                                if dark { "{t.darkMode}" } else { "{t.lightMode}" }
                            }
                        },
                        button {
                            onclick: move |e| {
                                e.stop_propagation();
                                toggle_dark();
                            },
                            "aria-label": if dark { t.lightMode } else { t.darkMode },
                            class: "relative flex items-center w-16 h-8 md:w-20 md:h-9 bg-slate-200/80 dark:bg-slate-800 rounded-full p-1 shadow-inner transition-colors duration-500 hover:scale-105 active:scale-95",
                            div {
                                class: if dark { "absolute top-1 bottom-1 w-[28px] md:w-[36px] bg-white dark:bg-slate-600 rounded-full shadow-md transition-transform duration-500 translate-x-[28px] md:translate-x-[36px]" } else { "absolute top-1 bottom-1 w-[28px] md:w-[36px] bg-white dark:bg-slate-600 rounded-full shadow-md transition-transform duration-500 translate-x-0" },
                                style: "transition-timing-function: cubic-bezier(0.34, 1.56, 0.64, 1)",
                            }
                            div {
                                class: if dark { "relative flex-1 flex justify-center items-center z-10 transition-colors duration-500 text-slate-400 dark:text-slate-500" } else { "relative flex-1 flex justify-center items-center z-10 transition-colors duration-500 " },
                                style: if !dark { "color: var(--accent-500)" },
                                Icon { icon: icons::SUN, class: "w-3.5 h-3.5 md:w-4 md:h-4" }
                            }
                            div {
                                class: if dark { "relative flex-1 flex justify-center items-center z-10 transition-colors duration-500 " } else { "relative flex-1 flex justify-center items-center z-10 transition-colors duration-500 text-slate-400 dark:text-slate-600" },
                                style: if dark { "color: var(--accent-300)" },
                                Icon { icon: icons::MOON, class: "w-3.5 h-3.5 md:w-4 md:h-4" }
                            }
                        }
                    }
                }
            }

            div { class: "animate-slide-up", style: card_anim(1),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow { icon: icons::PALETTE, title: t.theme, desc: t.themeDesc, no_controls: true }
                    div { class: "flex items-center justify-around gap-2 px-1 pb-1",
                        for (index, preset) in THEME_PRESETS.iter().enumerate() {
                            ThemeButton { key: "{preset.id}", index, active: theme_id == preset.id }
                        }
                    }
                }
            }
            div { class: "animate-slide-up", style: card_anim(2),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow { icon: icons::ZOOM_IN, title: t.uiZoom, desc: t.uiZoomDesc,
                        input {
                            r#type: "range",
                            min: "0.5",
                            max: "2",
                            step: "0.1",
                            "data-edits": zoom_field.edits(),
                            value: "{draft_zoom}",
                            oninput: move |e| {
                                if let Ok(v) = zoom_field.text(&e).parse::<f64>() {
                                    draft_zoom.set(v);
                                }
                            },
                            onmouseup: move |_| commit_zoom(),
                            ontouchend: move |_| commit_zoom(),
                            onkeyup: move |_| commit_zoom(),
                            "aria-label": t.uiZoom,
                            class: "w-28 sm:w-40 accent-[var(--accent-500)] cursor-pointer",
                        }
                        span { class: "w-11 text-right text-sm font-bold font-mono text-slate-700 dark:text-slate-200 tabular-nums", "{math_round(draft_zoom() * 100.0)}%" }
                        button {
                            onclick: move |_| set_ui_zoom(1.0),
                            disabled: ui_zoom == 1.0 && draft_zoom() == 1.0,
                            class: "px-3 py-1.5 text-xs font-bold rounded-full text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 transition-colors disabled:opacity-40 disabled:pointer-events-none",
                            "{t.uiZoomReset}"
                        }
                    }
                }
            }

            // ============ General ============
            SectionLabel { text: t.settingsGroupGeneral }

            div { class: "animate-slide-up", style: card_anim(3),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow { icon: icons::MINIMIZE2, title: t.minimizeToTray, desc: t.minimizeToTrayDesc,
                        Toggle { checked: *MINIMIZE_TO_TRAY.read(), on_change: move |v| set_minimize_to_tray(v), label: t.minimizeToTray.to_string() }
                    }
                    Divider {}
                    SettingRow { icon: icons::POWER, title: t.autoStart, desc: t.autoStartDesc,
                        Toggle { checked: *AUTO_START.read(), on_change: move |v| set_auto_start(v), label: t.autoStart.to_string() }
                    }
                    Divider {}
                    // Pairs with the "don't show again" box in the install preview.
                    SettingRow { icon: icons::EYE_OFF, title: t.skipInstallPreview, desc: t.skipInstallPreviewDesc,
                        Toggle { checked: *SKIP_INSTALL_PREVIEW.read(), on_change: move |v| set_skip_install_preview(v), label: t.skipInstallPreview.to_string() }
                    }
                }
            }

            // ============ Game & Nexus ============
            SectionLabel { text: t.settingsGroupGame }

            div { class: "animate-slide-up", style: card_anim(4),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow { icon: icons::FOLDER, title: t.gamePath, desc: t.gamePathDesc,
                        if let Some(path) = game_path {
                            button {
                                onclick: {
                                    let path = path.clone();
                                    move |_| open_path(path.clone())
                                },
                                title: "{path}",
                                class: "group/path flex items-center gap-1.5 max-w-[14rem] px-3 py-1.5 text-[11px] md:text-xs font-mono rounded-full bg-white/50 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-700 dark:text-slate-200 shadow-inner hover:border-[rgba(var(--accent-rgb),0.45)] transition-colors duration-300",
                                Icon { icon: icons::FOLDER_OPEN, class: "w-3.5 h-3.5 shrink-0 text-slate-400 group-hover/path:text-[var(--accent-500)] transition-colors duration-300" }
                                span { class: "truncate", "{shorten_path(&path)}" }
                            }
                        } else {
                            span { class: "px-3 py-1.5 text-[11px] md:text-xs rounded-full border border-dashed border-slate-300 dark:border-slate-700 text-slate-400 dark:text-slate-500", "{t.gamePathPlaceholder}" }
                        }
                        button {
                            onclick: move |_| handle_detect_path(),
                            disabled: detecting,
                            class: if detecting { "{SECONDARY_BTN} opacity-70 pointer-events-none" } else { "{SECONDARY_BTN} " },
                            title: t.gamePathDetect,
                            Icon { icon: icons::REFRESH_CW, class: if detecting { "w-3.5 h-3.5 animate-spin" } else { "w-3.5 h-3.5 " } }
                            span { class: "hidden lg:inline", "{t.gamePathDetect}" }
                        }
                        button { onclick: move |_| handle_browse_path(), class: SECONDARY_BTN, "{t.gamePathBrowse}" }
                    }
                }
            }

            div { "data-nexus-key-card": "true", class: "animate-slide-up", style: card_anim(5),
                GlassCard { is_pill: false, class: if callout { "{CARD_CLASS} animate-card-callout" } else { "{CARD_CLASS} " },
                    SettingRow {
                        icon: icons::KEY_ROUND,
                        title: t.nexusApiKey,
                        desc: t.nexusApiKeyDesc,
                        badge: if api_key.is_empty() { None } else {
                            Some(rsx! {
                                span { class: "shrink-0 flex items-center gap-1 text-[10px] font-bold px-2 py-0.5 rounded-full bg-emerald-100 dark:bg-emerald-900/30 text-emerald-700 dark:text-emerald-400 border border-emerald-200 dark:border-emerald-800/50 shadow-inner",
                                    Icon { icon: icons::CHECK_CIRCLE, class: "w-3 h-3" }
                                    "{t.apiKeySet}"
                                }
                            })
                        },
                        input {
                            r#type: "password",
                            "data-edits": key_field.edits(),
                            value: "{api_key}",
                            oninput: move |e| handle_set_nexus_api_key(key_field.text(&e)),
                            placeholder: t.nexusApiKeyPlaceholder,
                            "aria-label": t.nexusApiKey,
                            // No autofill: Chromium / password managers were
                            // seen wiping the saved key on launch.
                            autocomplete: "off",
                            "data-lpignore": "true",
                            "data-1p-ignore": "true",
                            "data-form-type": "other",
                            class: "w-32 md:w-48 px-3 py-1.5 text-[11px] md:text-xs rounded-full bg-white/50 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-700 dark:text-slate-200 placeholder-slate-400 dark:placeholder-slate-500 focus:outline-none focus:ring-2 focus:ring-[rgba(var(--accent-rgb),0.4)] transition-all shadow-inner font-mono truncate",
                        }
                        button { onclick: move |_| open_external("https://next.nexusmods.com/settings/api-keys".into()), class: SECONDARY_BTN, "{t.nexusGetKey}" }
                    }
                    Divider {}
                    // nxm:// links: one-click installs from the Nexus website.
                    SettingRow { icon: icons::MOUSE_POINTER_CLICK, title: t.nxmHandler, desc: t.nxmHandlerDesc,
                        Toggle { checked: *NXM_ENABLED.read(), on_change: move |v| handle_set_nxm_enabled(v), label: t.nxmHandler.to_string() }
                    }
                }
            }

            // ============ Maintenance ============
            SectionLabel { text: t.settingsGroupMaintenance }

            div { class: "animate-slide-up", style: card_anim(6),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow { icon: icons::WRENCH, title: t.toolsTitle, desc: t.toolsDesc,
                        button { onclick: move |_| handle_conflict_scan(), class: SECONDARY_BTN,
                            Icon { icon: icons::ALERT_TRIANGLE, class: "w-3.5 h-3.5" }
                            "{t.conflictScan}"
                        }
                        button { onclick: move |_| handle_open_logs(), class: SECONDARY_BTN,
                            Icon { icon: icons::FILE_TEXT, class: "w-3.5 h-3.5" }
                            "{t.viewLogs}"
                        }
                    }
                    Divider {}
                    SettingRow { icon: icons::SEND, title: t.reportProblem, desc: t.reportProblemDesc,
                        button { onclick: move |_| open_report(ReportSourceUi::Settings, None), class: SECONDARY_BTN,
                            Icon { icon: icons::SEND, class: "w-3.5 h-3.5" }
                            "{t.reportProblem}"
                        }
                    }
                }
            }

            div { class: "animate-slide-up", style: card_anim(7),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow { icon: icons::SAVE, title: t.backup, desc: t.backupDesc,
                        button { onclick: move |_| handle_backup(), disabled: backup_loading, class: "{ACCENT_BTN} disabled:opacity-60",
                            if backup_loading {
                                Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin" }
                            } else {
                                Icon { icon: icons::SAVE, class: "w-3.5 h-3.5" }
                            }
                            "{t.backupCreate}"
                        }
                    }
                    if !backups.is_empty() {
                        div { class: "flex flex-col gap-1.5",
                            for (i, backup) in backups.into_iter().enumerate() {
                                BackupRow { key: "{backup.name}", index: i, backup }
                            }
                        }
                    }
                }
            }

            div { class: "animate-slide-up", style: card_anim(8),
                GlassCard { is_pill: false, class: CARD_CLASS,
                    SettingRow {
                        icon: icons::INFO,
                        title: t.about,
                        desc: "HZMM — HumanitZ Mod Manager",
                        badge: rsx! { span { class: "shrink-0 text-[10px] font-mono font-bold px-2 py-0.5 rounded-full bg-slate-100 dark:bg-slate-800 text-slate-500 dark:text-slate-400 border border-slate-200 dark:border-slate-700 shadow-inner", "v{shown_version}" } },
                        match update_state {
                            UpdateState::Idle => rsx! {
                                div { class: "flex flex-col items-end gap-1.5",
                                    button { onclick: move |_| handle_check_update(), class: SECONDARY_BTN, "{t.checkUpdate}" }
                                    UpdateErrorNote { message: update_error.clone() }
                                }
                            },
                            UpdateState::Checking => rsx! {
                                span { class: "flex items-center gap-2 px-4 py-2 text-xs font-bold text-slate-500 dark:text-slate-400",
                                    Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin" }
                                    "{t.checking}"
                                }
                            },
                            UpdateState::Latest => rsx! {
                                span { class: "flex items-center gap-2 px-3 py-1.5 text-[11px] font-bold text-emerald-600 dark:text-emerald-400 bg-emerald-50 dark:bg-emerald-900/30 rounded-full border border-emerald-200 dark:border-emerald-800",
                                    Icon { icon: icons::CHECK_CIRCLE, class: "w-3.5 h-3.5" }
                                    "{t.latestVersion}"
                                }
                            },
                            UpdateState::Available => rsx! {
                                div { class: "flex flex-col items-end gap-1.5",
                                    button { onclick: move |_| handle_download_update(), class: ACCENT_BTN,
                                        Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-3.5 h-3.5" }
                                        "{t.downloadUpdate}"
                                    }
                                    UpdateErrorNote { message: update_error.clone() }
                                }
                            },
                            UpdateState::Downloading => rsx! {
                                div { class: "flex items-center gap-3",
                                    div { class: "w-24 h-2 bg-slate-200/80 dark:bg-slate-800/80 rounded-full overflow-hidden shadow-inner",
                                        // An unknown size: full-width shimmer, no percentage.
                                        div {
                                            class: "h-full transition-all duration-500 ease-out rounded-full shimmer-sweep",
                                            style: match update_pct {
                                                Some(p) => format!("background-image: linear-gradient(to right, var(--accent-400), var(--accent-500)); width: {p}%; opacity: 1;"),
                                                None => "background-image: linear-gradient(to right, var(--accent-400), var(--accent-500)); width: 100%; opacity: 0.6;".to_string(),
                                            },
                                        }
                                    }
                                    match update_pct {
                                        None => rsx! { Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin", style: "color: var(--accent-500)" } },
                                        Some(p) => rsx! { span { class: "text-[11px] font-bold tabular-nums", style: "color: var(--accent-500)", "{math_round(p)}%" } },
                                    }
                                }
                            },
                            UpdateState::Ready => rsx! {
                                div { class: "flex flex-col items-end gap-1.5",
                                    button { onclick: move |_| handle_install_update(), class: "flex items-center gap-2 px-4 py-2 text-xs font-bold rounded-full bg-emerald-500 hover:bg-emerald-600 text-white transition-all duration-300 active:scale-95 shadow-sm hover:shadow-md",
                                        Icon { icon: icons::ZAP, class: "w-3.5 h-3.5" }
                                        "{t.installUpdate}"
                                    }
                                    if let Some(err) = update_error.clone().filter(|e| !e.is_empty()) {
                                        // The readable text; the report keeps the raw error. It
                                        // may name where the current version was left, a path
                                        // with no break in it: it wraps anywhere in the box.
                                        span { class: "text-[11px] font-medium text-right max-w-[220px] leading-snug text-red-500 dark:text-red-400 [overflow-wrap:anywhere]",
                                            "{friendly_update_error_text(lookup, &err)}"
                                        }
                                        button { onclick: move |_| open_external(HZMM_RELEASES_URL.into()), class: TEXT_LINK_BTN, "{t.updateDownloadManual}" }
                                        button {
                                            onclick: {
                                                let err = err.clone();
                                                move |_| open_report(ReportSourceUi::ErrorToast, Some(err.clone()))
                                            },
                                            class: TEXT_LINK_BTN,
                                            "{t.reportThisProblem}"
                                        }
                                    }
                                }
                            },
                        }
                    }
                    if let Some(info) = update_info.filter(|i| update_state == UpdateState::Available && !i.changelog.is_empty()) {
                        div { class: "bg-slate-50 dark:bg-slate-900/50 rounded-xl border border-slate-200/60 dark:border-slate-700/50 overflow-hidden",
                            div { class: "px-3 py-2 text-[11px] text-slate-500 dark:text-slate-400 leading-relaxed max-h-28 overflow-y-auto [&::-webkit-scrollbar]:w-1.5 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full hover:[&::-webkit-scrollbar-thumb]:bg-slate-400/80 dark:hover:[&::-webkit-scrollbar-thumb]:bg-slate-600/80",
                                p { class: "font-bold text-slate-600 dark:text-slate-300 mb-1.5", "{t.newVersion}: {version_label(&info.latest_version)}" }
                                for (i, line) in changelog_lines(&info.changelog).into_iter().enumerate() {
                                    match line {
                                        ChangelogLine::Heading(text) => rsx! { p { key: "{i}", class: "font-bold text-slate-600 dark:text-slate-300 mt-1.5 mb-0.5", "{text}" } },
                                        ChangelogLine::Bullet(text) => rsx! { p { key: "{i}", class: "pl-2", "• {text}" } },
                                        ChangelogLine::Text(text) => rsx! { p { key: "{i}", "{text}" } },
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One accent preset: its swatch and name; the new colours spread from it.
#[component]
fn ThemeButton(index: usize, active: bool) -> Element {
    let preset = &THEME_PRESETS[index];
    let id = preset.id;
    let mut chars = id.chars();
    let key = format!("theme{}{}", chars.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default(), chars.as_str());
    let label = lookup(&key).unwrap_or_else(|| id.to_string());
    // The ring is a class over a colour variable: Dioxus keeps an inline
    // property that a later style string leaves out, so an inline ring
    // stayed on the preset that was active before.
    let swatch = format!("background: linear-gradient(135deg, {}, {}); --swatch-ring: {};", preset.accent[4], preset.gradient_to, preset.accent[5]);
    rsx! {
        button {
            id: "theme-preset-{id}",
            onclick: move |_| change_theme(id, Some(&format!("theme-preset-{id}"))),
            "aria-pressed": if active { "true" } else { "false" },
            class: if active { "flex flex-col items-center gap-2 px-3 py-2 rounded-2xl transition-all duration-300 active:scale-90 bg-white/80 dark:bg-slate-800/80 shadow-md scale-105" } else { "flex flex-col items-center gap-2 px-3 py-2 rounded-2xl transition-all duration-300 active:scale-90 hover:bg-white/40 dark:hover:bg-slate-800/40 hover:scale-105" },
            div {
                class: if active {
                    "w-8 h-8 rounded-lg transition-all duration-300 scale-110 [box-shadow:0_0_0_2.5px_#fff,0_0_0_4.5px_var(--swatch-ring)] dark:[box-shadow:0_0_0_2.5px_#0f172a,0_0_0_4.5px_var(--swatch-ring)]"
                } else {
                    "w-8 h-8 rounded-lg transition-all duration-300 shadow-sm hover:scale-110"
                },
                style: swatch,
            }
            span { class: if active { "text-xs font-bold tracking-wide transition-colors duration-300 text-slate-800 dark:text-slate-100" } else { "text-xs font-bold tracking-wide transition-colors duration-300 text-slate-500 dark:text-slate-400" }, "{label}" }
        }
    }
}

/// One backup: its worlds, auto mark, date and size; restore and delete.
#[component]
fn BackupRow(index: usize, backup: BackupInfo) -> Element {
    let t = t();
    let worlds: Vec<String> = match backup.extra.get("worlds") {
        Some(Value::Array(list)) => list.iter().map(|w| hzmm_core::js::value_to_string(w.get("name").unwrap_or(&Value::Null))).collect(),
        _ => Vec::new(),
    };
    let total_size = backup.extra.get("totalSize").map(hzmm_core::lenient::js_number).filter(|n| n.is_finite()).unwrap_or(0.0);
    let date = match backup.extra.get("date") {
        Some(d) if truthy(d) => format_local_date_time(d),
        _ => format_backup_timestamp(&backup.timestamp, false),
    };
    let auto = backup.extra.get("auto").is_some_and(truthy);
    let (restore_path, delete_path) = (backup.path.clone(), backup.path.clone());
    rsx! {
        div {
            class: "flex items-center gap-3 px-4 py-3 rounded-xl bg-slate-50/80 dark:bg-slate-900/50 border border-slate-100 dark:border-slate-800 transition-all duration-300 hover:bg-white/80 dark:hover:bg-slate-800/50 animate-slide-up",
            style: "animation-fill-mode: both; animation-delay: {index.min(10) * 40}ms; animation-duration: 400ms;",
            div { class: "p-2 rounded-full shrink-0", style: "background-color: rgba(var(--accent-rgb), 0.1); color: var(--accent-500);",
                Icon { icon: icons::SAVE, class: "w-4 h-4" }
            }
            div { class: "flex flex-col flex-1 min-w-0",
                div { class: "flex items-center gap-1.5 flex-wrap",
                    if worlds.is_empty() {
                        // No world list: backup.json was missing or unreadable.
                        span { class: "text-sm font-bold text-slate-400 dark:text-slate-500 italic", "{t.backupNoDetails}" }
                    } else {
                        for (j, name) in worlds.into_iter().enumerate() {
                            span { key: "{j}", class: "inline-flex items-center gap-1 px-2 py-0.5 text-xs font-bold rounded-full", style: "color: var(--accent-600); background-color: rgba(var(--accent-rgb), 0.1);",
                                Icon { icon: icons::MAP, class: "w-3 h-3" }
                                "{name}"
                            }
                        }
                    }
                }
                div { class: "flex items-center gap-2 mt-0.5",
                    // Made by HZMM itself: before a profile is applied or a restore.
                    if auto {
                        span { class: "px-1.5 text-[10px] font-bold rounded-full text-slate-500 dark:text-slate-400 bg-slate-200/70 dark:bg-slate-700/60", "{t.backupAuto}" }
                    }
                    span { class: "text-[10px] text-slate-400 dark:text-slate-500", "{date}" }
                    if total_size > 0.0 {
                        span { class: "text-[10px] text-slate-300 dark:text-slate-600", "·" }
                        span { class: "text-[10px] text-slate-400 dark:text-slate-500", "{format_bytes(total_size)}" }
                    }
                }
            }
            div { class: "flex items-center gap-1 shrink-0",
                button {
                    onclick: move |_| handle_restore_backup(restore_path.clone()),
                    class: "flex items-center gap-1 px-2.5 py-1 text-[10px] font-bold rounded-full transition-all duration-300 active:scale-95 hover:shadow-sm text-[var(--accent-500)] border border-[rgba(var(--accent-rgb),0.2)] bg-[rgba(var(--accent-rgb),0.08)] hover:bg-[rgba(var(--accent-rgb),0.15)]",
                    Icon { icon: icons::ROTATE_CCW, class: "w-3 h-3" }
                    "{t.backupRestore}"
                }
                button {
                    onclick: move |_| handle_delete_backup(delete_path.clone()),
                    title: t.confirmDeleteBackupTitle,
                    class: "p-1.5 rounded-full text-slate-400 hover:text-rose-500 hover:bg-rose-50 dark:hover:bg-rose-500/20 transition-all duration-300 hover:scale-110 active:scale-95",
                    Icon { icon: icons::TRASH2, class: "w-3 h-3" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_keep_their_end() {
        assert_eq!(shorten_path(r"C:\Program Files (x86)\Steam\steamapps\common\HumanitZ"), r"C:\…\common\HumanitZ");
        assert_eq!(shorten_path(r"D:\Games\HumanitZ"), r"D:\Games\HumanitZ");
        assert_eq!(shorten_path("/home/a/b/c"), "home/…/b/c");
        assert_eq!(shorten_path(""), "");
    }

    #[test]
    fn changelog_shapes() {
        assert_eq!(
            changelog_lines("## New\n- a - b\n\n  plain  \n"),
            vec![ChangelogLine::Heading("New".into()), ChangelogLine::Bullet("a - b".into()), ChangelogLine::Text("plain".into())]
        );
    }
}
