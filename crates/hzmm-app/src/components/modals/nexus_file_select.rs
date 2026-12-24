//! components/modals/NexusFileSelectModal.jsx: which Main file to install
//! when a card's install button finds more than one (Vanilla / Modded,
//! compatibility variants...).

use crate::components::Icon;
use crate::hooks::escape::use_escape_key;
use crate::hooks::nexus_browse::{close_picker, install_picked, FILE_PICKER, PICKER_INSTALLING};
use crate::icons;
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::locale_fmt::group_thousands;
use hzmm_core::ui_logic::bbcode::plain_lines;
use hzmm_core::ui_logic::format::{format_file_size, format_nexus_date};

/// The picker; closes on Escape or a click beside it, unless installing.
#[component]
pub fn NexusFileSelectModal() -> Element {
    let t = t();
    use_escape_key(true, close_picker);
    let Some(picker) = FILE_PICKER.read().clone() else { return rsx! {} };
    let installing = *PICKER_INSTALLING.read();
    let mod_name = picker.card.name.clone();

    rsx! {
        div {
            class: "fixed inset-0 z-[100] bg-black/40 backdrop-blur-sm flex items-center justify-center p-2 sm:p-4 [-webkit-app-region:no-drag] animate-fade-in",
            onclick: move |_| close_picker(),
            // Full width on a small window, 2xl at most; the list scrolls
            // inside so the dialog never runs off the screen.
            div {
                class: "w-full max-w-2xl max-h-[92vh] sm:max-h-[88vh] flex flex-col bg-white dark:bg-slate-900 rounded-2xl sm:rounded-3xl shadow-[0_24px_80px_-12px_rgba(0,0,0,0.25)] dark:shadow-[0_24px_80px_-12px_rgba(0,0,0,0.6)] border border-slate-200 dark:border-slate-700 overflow-hidden animate-modal-spring",
                onclick: move |e| e.stop_propagation(),

                header { class: "flex items-center justify-between px-4 sm:px-6 py-3 sm:py-4 border-b border-slate-100 dark:border-slate-800 shrink-0",
                    div { class: "flex flex-col gap-0.5 min-w-0 flex-1",
                        span { class: "text-[10px] font-black tracking-widest uppercase text-slate-400 dark:text-slate-500", "{t.nexusSelectVersion}" }
                        h2 { class: "text-lg font-black text-slate-800 dark:text-slate-100 line-clamp-1", title: "{mod_name}", "{mod_name}" }
                    }
                    button {
                        onclick: move |_| close_picker(),
                        disabled: installing.is_some(),
                        class: "shrink-0 w-9 h-9 rounded-full flex items-center justify-center text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 hover:text-slate-700 dark:hover:text-slate-200 disabled:opacity-40 disabled:cursor-not-allowed [transition:background-color_200ms,color_200ms]",
                        Icon { icon: icons::X, class: "w-4 h-4" }
                    }
                }

                div { class: "flex-1 overflow-y-auto scroll-fade-thumb p-3 sm:p-4 flex flex-col gap-2 min-h-0",
                    for file in picker.files {
                        button {
                            key: "{file.file_id}",
                            onclick: {
                                let file = file.clone();
                                move |_| {
                                    if PICKER_INSTALLING.peek().is_none() {
                                        install_picked(file.clone());
                                    }
                                }
                            },
                            disabled: installing.is_some(),
                            class: "text-left flex flex-col gap-2 p-4 rounded-2xl border border-slate-200 dark:border-slate-700 bg-slate-50/50 dark:bg-slate-800/40 hover:bg-white dark:hover:bg-slate-800 hover:border-[var(--accent-300)] dark:hover:border-[var(--accent-700)] hover:shadow-[0_8px_24px_rgba(var(--accent-rgb),0.12)] hover:-translate-y-0.5 active:scale-[0.99] disabled:opacity-40 disabled:cursor-not-allowed disabled:hover:translate-y-0 disabled:hover:bg-slate-50/50 dark:disabled:hover:bg-slate-800/40",
                            style: "transition: background-color 200ms, border-color 200ms, box-shadow 200ms, translate 200ms, scale 100ms, opacity 200ms",
                            div { class: "flex items-start justify-between gap-3",
                                div { class: "flex-1 min-w-0",
                                    h3 { class: "text-sm font-black text-slate-800 dark:text-slate-100 line-clamp-1", "{file.name}" }
                                    if !file.version.is_empty() {
                                        span { class: "inline-block mt-0.5 text-[11px] font-mono font-bold", style: "color: var(--accent-600)", "v{file.version}" }
                                    }
                                }
                                div { class: "shrink-0 flex items-center gap-2",
                                    span { class: "flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-white dark:bg-slate-700 text-[10px] font-bold text-slate-500 dark:text-slate-400",
                                        Icon { icon: icons::PACKAGE, class: "w-3 h-3" }
                                        "{format_file_size(file.display_size_bytes())}"
                                    }
                                    if installing == Some(file.file_id) {
                                        span { class: "flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[10px] font-bold text-white", style: "background-color: var(--accent-500)",
                                            Icon { icon: icons::REFRESH_CW, class: "w-3 h-3 animate-spin" }
                                            "{t.nexusInstalling}"
                                        }
                                    }
                                }
                            }
                            if let Some(description) = file.description.as_deref().map(plain_lines).filter(|d| !d.is_empty()) {
                                p { class: "text-[13px] text-slate-500 dark:text-slate-400 leading-relaxed whitespace-pre-line break-words", "{description}" }
                            }
                            div { class: "flex items-center gap-4 text-[11px] text-slate-400 dark:text-slate-500",
                                span { class: "flex items-center gap-1",
                                    Icon { icon: icons::CLOCK, class: "w-3 h-3" }
                                    "{format_nexus_date(&file.uploaded_timestamp)}"
                                }
                                if let Some(downloads) = file.total_downloads {
                                    span { class: "flex items-center gap-1",
                                        Icon { icon: icons::DOWNLOAD, class: "w-3 h-3" }
                                        "{group_thousands(downloads)}"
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
