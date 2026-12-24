//! components/tabs/DashboardTab.jsx: the UE4SS engine card, the drop zone,
//! the library counts and the at-a-glance health row.

use crate::components::common::AnimatedNumber;
use crate::components::Icon;
use crate::hooks::backups::{handle_backup, BACKUPS, BACKUP_LOADING};
use crate::hooks::game::{
    handle_conflict_scan, handle_ue4ss_action, handle_ue4ss_manual_install, is_processing, Ue4ssUi, CONFLICTS, UE4SS_PROGRESS,
    UE4SS_STATUS, UE4SS_VERSION,
};
use crate::hooks::mods::{handle_drop, handle_import_files, ACTIVE_MODULE_ID, FILTER_TYPE, IS_DRAGGING, MODULES};
use crate::hooks::update_checker::UPDATE_COUNT;
use crate::icons::{self, IconData};
use crate::state::{set_active_tab, t, Tab, UE4SS_CARD_CALLOUT};
use dioxus::html::HasFileData;
use dioxus::prelude::*;
use hzmm_core::types::ModType;
use hzmm_core::ui_logic::format::{format_backup_timestamp, format_nexus_date, known_percent};

// No backdrop-filter on cards in the scroller: see GlassCard.
const STAT_CARD: &str = "group w-full bg-white/60 dark:bg-slate-900/60 border border-slate-200 dark:border-white/10 rounded-full py-3.5 px-5 md:px-6 shadow-sm flex items-center transition-all duration-500 hover:shadow-md hover:-translate-y-0.5 hover:border-[rgba(var(--accent-rgb),0.35)] active:scale-[0.99]";

/// A health chip's colours: classes, or the accent as inline style.
#[derive(Clone, Copy)]
enum Tone {
    Sky,
    Emerald,
    Amber,
    Slate,
    Accent,
}

impl Tone {
    fn chip(self) -> &'static str {
        match self {
            Tone::Sky => "bg-sky-100 dark:bg-sky-900/40 text-sky-500 dark:text-sky-400",
            Tone::Emerald => "bg-emerald-100 dark:bg-emerald-900/40 text-emerald-500 dark:text-emerald-400",
            Tone::Amber => "bg-amber-100 dark:bg-amber-900/40 text-amber-500 dark:text-amber-400",
            Tone::Slate => "bg-slate-100 dark:bg-slate-800 text-slate-400 dark:text-slate-500",
            Tone::Accent => "",
        }
    }

    fn style(self) -> Option<&'static str> {
        matches!(self, Tone::Accent).then_some("background-color: rgba(var(--accent-rgb), 0.12); color: var(--accent-500)")
    }
}

/// The library, filtered to a type ("all" for everything).
fn open_modules(filter: &str) {
    *FILTER_TYPE.write() = filter.to_string();
    *ACTIVE_MODULE_ID.write() = None;
    set_active_tab(Tab::Modules);
}

/// Local-zip fallback for the engine: the same subtle icon button in every
/// actionable state; the tooltip carries the explanation.
#[component]
fn ManualInstallButton() -> Element {
    let t = t();
    rsx! {
        button {
            onclick: move |_| handle_ue4ss_manual_install(),
            title: t.manualInstallHint,
            "aria-label": t.manualInstall,
            class: "w-8 h-8 shrink-0 rounded-full flex items-center justify-center border border-slate-300 dark:border-slate-600 text-slate-500 dark:text-slate-400 bg-white/60 dark:bg-slate-800/60 hover:text-slate-700 dark:hover:text-slate-200 hover:border-slate-400 dark:hover:border-slate-500 hover:shadow-sm transition-all duration-300 active:scale-90",
            Icon { icon: icons::UPLOAD_CLOUD, class: "w-3.5 h-3.5" }
        }
    }
}

#[component]
fn Ue4ssCard() -> Element {
    let t = t();
    let status = *UE4SS_STATUS.read();
    let processing = is_processing();
    let version = UE4SS_VERSION.read().clone();
    let callout = *UE4SS_CARD_CALLOUT.read();
    // A toast sent the player here for UE4SS: make sure the card is on screen.
    use_effect(move || {
        if *UE4SS_CARD_CALLOUT.read() {
            document::eval("requestAnimationFrame(() => document.querySelector('[data-ue4ss-card]')?.scrollIntoView?.({ block: 'nearest' }))");
        }
    });
    // -1 (unknown download size): a full-width shimmer and no percentage.
    let pct = known_percent(f64::from(*UE4SS_PROGRESS.read()));
    let tone = if processing {
        ""
    } else {
        match status {
            Ue4ssUi::Uninstalled => "bg-white/60 dark:bg-slate-900/60 border-slate-200 dark:border-white/10",
            Ue4ssUi::Update => "bg-amber-50/80 dark:bg-amber-900/20 border-amber-200 dark:border-amber-800/50",
            Ue4ssUi::Repair => "bg-rose-50/80 dark:bg-rose-900/20 border-rose-200 dark:border-rose-800/50",
            _ => "bg-emerald-50/80 dark:bg-emerald-900/20 border-emerald-200 dark:border-emerald-800/50",
        }
    };
    let icon_tone = if processing {
        ""
    } else {
        match status {
            Ue4ssUi::Uninstalled => "bg-slate-100 dark:bg-slate-800 border-slate-200 dark:border-slate-700 text-slate-400",
            Ue4ssUi::Update => "bg-amber-100 dark:bg-amber-900/50 border-amber-200 dark:border-amber-700 text-amber-500 dark:text-amber-400",
            Ue4ssUi::Repair => "bg-rose-100 dark:bg-rose-900/50 border-rose-200 dark:border-rose-700 text-rose-500 dark:text-rose-400",
            _ => "bg-emerald-100 dark:bg-emerald-900/50 border-emerald-200 dark:border-emerald-700 text-emerald-500 dark:text-emerald-400",
        }
    };
    let status_text = if processing {
        t.processing
    } else {
        match status {
            Ue4ssUi::Uninstalled => t.status_uninstalled,
            Ue4ssUi::Update => t.status_update,
            Ue4ssUi::Repair => t.status_repair,
            _ => t.status_ok,
        }
    };
    let bar_style = format!(
        "width: {}; {}overflow: hidden; background-image: linear-gradient(to right, var(--accent-400), var(--accent-500));",
        pct.map(|p| format!("{}%", hzmm_core::js::number_to_string(p))).unwrap_or_else(|| "100%".into()),
        // Both branches set opacity: Dioxus keeps an inline property that a
        // later style string leaves out.
        if pct.is_none() { "opacity: 0.6; " } else { "opacity: 1; " }
    );
    rsx! {
        div {
            "data-ue4ss-card": "true",
            class: "relative overflow-hidden border rounded-full py-4 px-6 md:px-8 flex items-center gap-5 shadow-sm transition-all duration-700 hover:shadow-md hover:-translate-y-0.5 {tone}",
            class: if callout { "animate-card-callout" },
            style: if processing { "background-color: rgba(var(--accent-rgb), 0.05); border-color: var(--accent-200);" },
            div {
                class: "w-12 h-12 rounded-full flex items-center justify-center shrink-0 border shadow-inner transition-colors duration-700 {icon_tone}",
                style: if processing { "background-color: var(--accent-100); border-color: var(--accent-200); color: var(--accent-500);" },
                if processing {
                    Icon { icon: icons::REFRESH_CW, class: "w-5 h-5 animate-spin" }
                } else {
                    Icon { icon: icons::PUZZLE, class: "w-5 h-5" }
                }
            }

            div { class: "flex-1 min-w-0 flex flex-col justify-center",
                div { class: "flex items-center gap-3 mb-1",
                    h4 { class: "text-base font-bold text-slate-800 dark:text-slate-100 truncate transition-colors duration-700", "{t.engine}" }
                    if !processing {
                        match status {
                            Ue4ssUi::Uninstalled => rsx! {
                                span { class: "flex items-center gap-1 text-[10px] font-bold px-2 py-0.5 rounded-full bg-slate-200 dark:bg-slate-800 text-slate-600 dark:text-slate-300 shrink-0 transition-colors duration-700 shadow-inner", "{t.notInstalled}" }
                            },
                            Ue4ssUi::Update => rsx! {
                                span { class: "flex items-center gap-1 text-[10px] font-bold px-2 py-0.5 rounded-full bg-amber-200 dark:bg-amber-900/50 text-amber-800 dark:text-amber-300 border border-amber-300/50 dark:border-amber-700 animate-pulse ambient-loop shrink-0 transition-colors duration-700",
                                    Icon { icon: icons::ALERT_TRIANGLE, class: "w-3 h-3" }
                                    " {t.updateAvailable}"
                                }
                            },
                            Ue4ssUi::Repair => rsx! {
                                span { class: "flex items-center gap-1 text-[10px] font-bold px-2 py-0.5 rounded-full bg-rose-200 dark:bg-rose-900/50 text-rose-800 dark:text-rose-300 border border-rose-300/50 dark:border-rose-700 shrink-0 transition-colors duration-700",
                                    Icon { icon: icons::ALERT_TRIANGLE, class: "w-3 h-3" }
                                    " {t.needsRepair}"
                                }
                            },
                            Ue4ssUi::Installed => rsx! {
                                span { class: "flex items-center gap-1 text-[10px] font-bold px-2 py-0.5 rounded-full bg-emerald-200 dark:bg-emerald-900/50 text-emerald-800 dark:text-emerald-300 border border-emerald-300/50 dark:border-emerald-700 shrink-0 transition-colors duration-700 shadow-inner",
                                    Icon { icon: icons::CHECK_CIRCLE, class: "w-3 h-3" }
                                    " {t.installed}"
                                }
                            },
                            _ => rsx! {},
                        }
                    }
                }
                p {
                    class: "text-xs text-slate-500 dark:text-slate-400 font-medium truncate transition-colors duration-700",
                    title: if !processing && status == Ue4ssUi::Repair { t.status_repair },
                    "{status_text}"
                }
            }

            div { class: "shrink-0 ml-4 hidden sm:flex items-center gap-3 justify-end min-w-[140px]",
                if processing {
                    div { class: "flex items-center gap-3",
                        div { class: "w-28 h-2.5 bg-slate-200/80 dark:bg-slate-800/80 rounded-full overflow-hidden shadow-inner relative transition-colors duration-700",
                            div { class: "absolute left-0 top-0 bottom-0 transition-all duration-700 ease-out rounded-full shimmer-sweep", style: "{bar_style}",
                                div { class: "absolute inset-0 rounded-full" }
                            }
                        }
                        span { class: "flex justify-end text-[11px] font-bold tabular-nums min-w-[2.5rem] text-right", style: "color: var(--accent-500)",
                            match pct {
                                None => rsx! { Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin" } },
                                Some(p) => rsx! { "{hzmm_core::js::math_round(p)}%" },
                            }
                        }
                    }
                } else {
                    match status {
                        Ue4ssUi::Uninstalled => rsx! {
                            div { class: "flex items-center gap-2 w-full",
                                button { onclick: move |_| handle_ue4ss_action(), class: "flex flex-1 items-center justify-center gap-2 px-4 py-2 bg-slate-800 dark:bg-slate-700 hover:bg-slate-700 dark:hover:bg-slate-600 text-white text-xs font-bold rounded-full transition-all duration-300 shadow-sm hover:shadow-md whitespace-nowrap active:scale-95",
                                    Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-3.5 h-3.5" }
                                    " {t.deploy}"
                                }
                                ManualInstallButton {}
                            }
                        },
                        Ue4ssUi::Update => rsx! {
                            if let Some(v) = version.clone().filter(|v| !v.is_empty()) {
                                span { class: "text-[10px] font-bold text-slate-400 dark:text-slate-500 font-mono hidden md:block transition-colors duration-700", "{v}" }
                            }
                            button { onclick: move |_| handle_ue4ss_action(), class: "flex items-center justify-center gap-2 px-4 py-2 bg-amber-500 hover:bg-amber-600 text-white text-xs font-bold rounded-full transition-all duration-300 shadow-sm hover:shadow-[0_10px_15px_-3px_rgba(245,158,11,0.3)] whitespace-nowrap active:scale-95",
                                Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5" }
                                " {t.update}"
                            }
                            ManualInstallButton {}
                        },
                        // A reinstall: brings back UE4SS's own Mods content,
                        // keeps the player's mods and settings.
                        Ue4ssUi::Repair => rsx! {
                            button { onclick: move |_| handle_ue4ss_action(), class: "flex items-center justify-center gap-2 px-4 py-2 bg-rose-500 hover:bg-rose-600 text-white text-xs font-bold rounded-full transition-all duration-300 shadow-sm hover:shadow-[0_10px_15px_-3px_rgba(244,63,94,0.3)] whitespace-nowrap active:scale-95",
                                Icon { icon: icons::WRENCH, class: "w-3.5 h-3.5" }
                                " {t.repair}"
                            }
                            ManualInstallButton {}
                        },
                        Ue4ssUi::Installed => rsx! {
                            div { class: "flex items-center gap-2 text-[11px] bg-white/50 dark:bg-slate-800/50 px-3 py-1.5 rounded-full border border-emerald-100 dark:border-emerald-800/50 transition-colors duration-700 shadow-inner",
                                span { class: "text-slate-500 dark:text-slate-400 font-bold",
                                    "{t.version}: "
                                    span { class: "font-mono text-slate-700 dark:text-slate-200", {version.clone().filter(|v| !v.is_empty()).unwrap_or_else(|| "N/A".into())} }
                                }
                            }
                        },
                        _ => rsx! {},
                    }
                }
            }
        }
    }
}

#[component]
fn DropZone() -> Element {
    let t = t();
    let dragging = *IS_DRAGGING.read();
    rsx! {
        div {
            onclick: move |_| handle_import_files(),
            ondragover: move |e: DragEvent| {
                e.prevent_default();
                if !*IS_DRAGGING.peek() {
                    *IS_DRAGGING.write() = true;
                }
            },
            ondragleave: move |_| *IS_DRAGGING.write() = false,
            ondrop: move |e: DragEvent| {
                e.prevent_default();
                // The event's own files, which Dioxus takes from Windows' drag.
                // On Windows its data transfer holds a stand-in, "file.txt".
                let paths = e.data().files().iter().map(|f| f.path().to_string_lossy().to_string()).collect();
                handle_drop(paths);
            },
            class: "group relative overflow-hidden w-full py-8 md:py-10 mt-2 mb-2 rounded-[2.5rem] border-2 border-dashed flex flex-col items-center justify-center transition-all duration-500 cursor-pointer",
            class: if dragging { "scale-[1.01]" } else { "bg-white/40 dark:bg-slate-900/40 border-slate-300 dark:border-slate-700 hover:bg-white/60 dark:hover:bg-slate-800/60 hover:border-[var(--accent-400)] hover:shadow-[0_10px_15px_-3px_rgba(var(--accent-rgb),0.1)]" },
            style: if dragging { "background-color: rgba(var(--accent-rgb), 0.05); border-color: var(--accent-500); box-shadow: 0 0 30px rgba(var(--accent-rgb), 0.15);" },

            button {
                onclick: move |e| {
                    e.stop_propagation();
                    handle_import_files();
                },
                class: "absolute top-4 right-4 md:top-5 md:right-6 flex items-center gap-1.5 px-3 py-1.5 bg-white/80 dark:bg-slate-800/80 text-slate-600 dark:text-slate-300 text-xs font-bold rounded-full border border-slate-200/60 dark:border-slate-600/60 shadow-sm transition-all duration-300 hover:-translate-y-0.5 active:scale-95 z-10 hover:bg-[rgba(var(--accent-rgb),0.05)] hover:text-[var(--accent-600)] hover:border-[var(--accent-300)] dark:hover:bg-[rgba(var(--accent-rgb),0.05)] dark:hover:text-[var(--accent-600)] dark:hover:border-[var(--accent-300)]",
                Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-3.5 h-3.5" }
                "{t.importMod}"
            }

            div {
                class: "p-4 rounded-full mb-3 transition-all duration-500 shadow-sm group-hover:scale-110",
                class: if dragging { "text-white animate-bounce" } else { "bg-slate-100 dark:bg-slate-800 text-slate-400 dark:text-slate-500" },
                style: if dragging { "background-color: var(--accent-500)" },
                Icon { icon: icons::UPLOAD_CLOUD, class: "w-8 h-8" }
            }
            h4 {
                class: "text-lg font-bold transition-colors duration-500",
                class: if !dragging { "text-slate-700 dark:text-slate-200" },
                style: if dragging { "color: var(--accent-600)" },
                if dragging { "{t.dropzoneActive}" } else { "{t.dropzoneTitle}" }
            }
            p {
                class: "text-xs font-medium mt-1 transition-colors duration-500",
                class: if !dragging { "text-slate-500 dark:text-slate-400" },
                style: if dragging { "color: rgba(var(--accent-rgb), 0.8)" },
                "{t.dropzoneDesc}"
            }
        }
    }
}

/// A library count card: click through to the library pre-filtered.
#[component]
fn LibraryCard(mod_type: ModType, title: String, icon: IconData, chip: &'static str, tilt: &'static str) -> Element {
    let t = t();
    let (total, enabled) = {
        let mods = MODULES.read();
        let of_type: Vec<_> = mods.iter().filter(|m| m.kind == mod_type).collect();
        (of_type.len(), of_type.iter().filter(|m| m.enabled).count())
    };
    rsx! {
        button {
            onclick: move |_| open_modules(mod_type.as_str()),
            title: t.modules,
            class: "{STAT_CARD} justify-between",
            div { class: "flex items-center gap-3 min-w-0",
                div { class: "p-2.5 rounded-full shadow-inner transition-transform duration-500 group-hover:scale-110 {tilt} {chip}",
                    Icon { icon, class: "w-5 h-5" }
                }
                div { class: "flex flex-col items-start min-w-0",
                    h4 { class: "text-sm font-bold text-slate-800 dark:text-slate-200 transition-colors duration-700", "{title}" }
                    span { class: "text-[11px] font-medium text-slate-500 dark:text-slate-400 truncate", {t.dashEnabledCount.replacen("{n}", &enabled.to_string(), 1)} }
                }
            }
            div { class: "flex items-center gap-2 shrink-0",
                div { class: "text-2xl font-black text-slate-700 dark:text-slate-100 transition-colors duration-700",
                    AnimatedNumber { value: total as i64 }
                    " "
                    span { class: "text-[10px] font-bold text-slate-500 dark:text-slate-400 ml-1 transition-colors duration-700", "{t.installed}" }
                }
                Icon { icon: icons::CHEVRON_RIGHT, class: "w-4 h-4 text-slate-300 dark:text-slate-600 transition-transform duration-300 group-hover:translate-x-0.5" }
            }
        }
    }
}

/// One at-a-glance chip: the state, and the shortcut to deal with it.
#[component]
fn HealthCard(
    icon: IconData,
    tone_chip: &'static str,
    tone_style: Option<&'static str>,
    text: String,
    #[props(default)] spin: bool,
    #[props(default)] action: Option<String>,
    #[props(default)] disabled: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button { onclick: move |_| onclick.call(()), disabled, class: "{STAT_CARD} gap-3 disabled:opacity-70",
            div { class: "p-2.5 rounded-full shadow-inner shrink-0 transition-transform duration-500 group-hover:scale-110 {tone_chip}", style: tone_style,
                Icon { icon, class: if spin { "w-5 h-5 animate-spin" } else { "w-5 h-5 " } }
            }
            span { class: "flex-1 min-w-0 text-left text-sm font-bold text-slate-700 dark:text-slate-200 truncate transition-colors duration-700", "{text}" }
            if let Some(action) = action {
                span { class: "shrink-0 text-[11px] font-bold transition-colors duration-300", style: "color: var(--accent-500)", "{action}" }
            } else {
                Icon { icon: icons::CHEVRON_RIGHT, class: "w-4 h-4 shrink-0 text-slate-300 dark:text-slate-600 transition-transform duration-300 group-hover:translate-x-0.5" }
            }
        }
    }
}

#[component]
pub fn DashboardTab() -> Element {
    let t = t();
    let update_count = *UPDATE_COUNT.read();
    let backup_loading = *BACKUP_LOADING.read();
    let backup_date = BACKUPS.read().iter().find(|b| !b.legacy).map(|b| match b.extra.get("date") {
        Some(date) if hzmm_core::lenient::truthy(date) => format_nexus_date(date),
        _ => format_backup_timestamp(&b.timestamp, true),
    });
    let conflict_count = CONFLICTS.read().as_ref().map(Vec::len);
    let (updates_tone, updates_icon, updates_text) = if update_count > 0 {
        (Tone::Sky, icons::ARROW_UP_CIRCLE, t.updateNotifyBody.replacen("{n}", &update_count.to_string(), 1))
    } else {
        (Tone::Emerald, icons::CHECK_CIRCLE, t.dashAllUpToDate.to_string())
    };
    let (conflict_tone, conflict_icon, conflict_text) = match conflict_count {
        None => (Tone::Slate, icons::SHIELD_CHECK, t.dashConflictsUnscanned.to_string()),
        Some(0) => (Tone::Emerald, icons::SHIELD_CHECK, t.conflictNone.to_string()),
        Some(n) => (Tone::Amber, icons::ALERT_TRIANGLE, format!("{n} {}", t.conflictFound)),
    };
    let backup_text = match backup_date {
        Some(date) => format!("{} · {date}", t.dashLastBackup),
        None => t.backupEmpty.to_string(),
    };
    rsx! {
        div { class: "flex flex-col gap-4 animate-zoom-in duration-500",
            Ue4ssCard {}
            DropZone {}

            div { class: "grid grid-cols-1 md:grid-cols-2 gap-4 mt-2",
                LibraryCard { mod_type: ModType::Pak, title: t.pakTitle, icon: icons::PACKAGE, chip: "bg-indigo-100 dark:bg-indigo-900/50 text-indigo-500 dark:text-indigo-400", tilt: "group-hover:rotate-6" }
                LibraryCard { mod_type: ModType::Ue4ss, title: t.ue4ssTitle, icon: icons::PUZZLE, chip: "bg-emerald-100 dark:bg-emerald-900/50 text-emerald-500 dark:text-emerald-400", tilt: "group-hover:-rotate-6" }
            }

            // At-a-glance health: updates, conflicts, last backup; each is
            // also the shortcut to deal with it.
            div { class: "grid grid-cols-1 lg:grid-cols-3 gap-4",
                HealthCard { icon: updates_icon, tone_chip: updates_tone.chip(), tone_style: updates_tone.style(), text: updates_text, onclick: move |_| open_modules("all") }
                HealthCard { icon: conflict_icon, tone_chip: conflict_tone.chip(), tone_style: conflict_tone.style(), text: conflict_text, onclick: move |_| handle_conflict_scan() }
                HealthCard {
                    icon: if backup_loading { icons::REFRESH_CW } else { icons::SAVE },
                    spin: backup_loading,
                    tone_chip: Tone::Accent.chip(),
                    tone_style: Tone::Accent.style(),
                    text: backup_text,
                    action: t.backupCreate.to_string(),
                    disabled: backup_loading,
                    onclick: move |_| handle_backup(),
                }
            }
        }
    }
}
