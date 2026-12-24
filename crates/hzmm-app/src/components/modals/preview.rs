//! components/modals/PreviewModal.jsx: what the chosen archives will
//! install, before anything is copied.

use super::{ModalFrame, ModalHeader};
use crate::components::Icon;
use crate::hooks::escape::use_escape_key;
use crate::hooks::mods::{cancel_preview, handle_confirm_install, PREVIEW_DATA, PREVIEW_LOADING};
use crate::i18n::Texts;
use crate::icons::{self, IconData};
use crate::state::{friendly_error_text, open_report, set_skip_install_preview, t, ReportSourceUi};
use dioxus::prelude::*;

/// An archive kind's label, icon and colour.
fn kind_info(kind: &str, t: &'static Texts) -> (&'static str, IconData, &'static str) {
    match kind {
        "pak-only" => (t.modTypePak, icons::PACKAGE, "text-indigo-500"),
        "ue4ss-mod" => (t.modTypeUe4ss, icons::PUZZLE, "text-emerald-500"),
        "hybrid" => (t.modTypeHybrid, icons::PUZZLE, "text-orange-500"),
        "game-structure" => (t.modTypeGameStructure, icons::FOLDER, "text-amber-500"),
        "complex" => (t.modTypeComplex, icons::FILE_TEXT, "text-violet-500"),
        _ => (t.modTypeUnknown, icons::FILE_TEXT, "text-slate-500"),
    }
}

#[component]
pub fn PreviewModal() -> Element {
    let t = t();
    use_escape_key(true, cancel_preview);
    // Saved only on Confirm, so unticking the box (or cancelling) leaves the
    // preview on.
    let mut dont_show_again = use_signal(|| false);
    let loading = *PREVIEW_LOADING.read();
    let previews = PREVIEW_DATA.read().clone();

    rsx! {
        ModalFrame { labelled_by: "preview-modal-title", width: "max-w-xl", on_close: move |_| cancel_preview(),
            ModalHeader { id: "preview-modal-title", icon: icons::PACKAGE, icon_class: "w-5 h-5", accent_icon: true, title: t.previewTitle, on_close: move |_| cancel_preview() }
            div { class: "p-5 max-h-[70vh] overflow-y-auto",
                if loading {
                    div { class: "flex flex-col items-center gap-3 py-8 text-slate-400",
                        Icon { icon: icons::REFRESH_CW, class: "w-8 h-8 animate-spin", style: "color: var(--accent-500)" }
                        p { class: "text-sm font-medium", "{t.previewLoading}" }
                    }
                } else if !previews.is_empty() {
                    div { class: "flex flex-col gap-4",
                        for (i, preview) in previews.into_iter().enumerate() {
                            div { key: "{i}", class: "border border-slate-200/60 dark:border-slate-700/40 rounded-2xl overflow-hidden",
                                div { class: "flex items-center gap-3 px-4 py-3 bg-slate-50/60 dark:bg-slate-800/40",
                                    Icon { icon: kind_info(&preview.kind, t).1, class: "w-5 h-5 {kind_info(&preview.kind, t).2} shrink-0 self-start mt-0.5" }
                                    div { class: "flex-1 min-w-0",
                                        p { class: "text-sm font-bold text-slate-800 dark:text-slate-100 truncate", "{preview.file_name}" }
                                        p { class: "text-[11px] text-slate-500 dark:text-slate-400 font-medium",
                                            "{t.previewType}: "
                                            span { class: "font-bold {kind_info(&preview.kind, t).2}", "{kind_info(&preview.kind, t).0}" }
                                        }
                                        if !preview.mods.is_empty() {
                                            div { class: "flex flex-col gap-1 mt-2",
                                                for (j, m) in preview.mods.iter().enumerate() {
                                                    div { key: "{j}", class: "flex items-center gap-1.5",
                                                        if m.mod_type == "PAK" {
                                                            Icon { icon: icons::PACKAGE, class: "w-3.5 h-3.5 text-indigo-500 shrink-0" }
                                                        } else {
                                                            Icon { icon: icons::PUZZLE, class: "w-3.5 h-3.5 text-emerald-500 shrink-0" }
                                                        }
                                                        span { class: "text-[12px] font-semibold text-slate-700 dark:text-slate-200", "{m.name}" }
                                                        span { class: if m.mod_type == "PAK" { "text-[10px] font-bold px-1.5 py-0.5 rounded-full bg-indigo-100 dark:bg-indigo-900/30 text-indigo-600 dark:text-indigo-400" } else { "text-[10px] font-bold px-1.5 py-0.5 rounded-full bg-emerald-100 dark:bg-emerald-900/30 text-emerald-600 dark:text-emerald-400" },
                                                            "{m.mod_type}"
                                                        }
                                                        if m.existing.unwrap_or(false) {
                                                            span { class: "flex items-center gap-0.5 text-[10px] font-bold px-1.5 py-0.5 rounded-full bg-amber-100 dark:bg-amber-900/20 text-amber-600 dark:text-amber-400",
                                                                Icon { icon: icons::ALERT_TRIANGLE, class: "w-3 h-3" }
                                                                "{t.previewReinstall}"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(error) = preview.error.clone().filter(|e| !e.is_empty()) {
                                    div { class: "flex items-start justify-between gap-3 px-4 py-2",
                                        p { class: "text-[11px] text-rose-500 font-medium break-words", {friendly_error_text(&error)} }
                                        button {
                                            r#type: "button",
                                            onclick: {
                                                let context = format!("{}: {error}", preview.file_name);
                                                move |_| open_report(ReportSourceUi::ErrorToast, Some(context.clone()))
                                            },
                                            class: "shrink-0 text-[11px] font-bold text-slate-500 dark:text-slate-400 hover:text-[var(--accent-600)] dark:hover:text-[var(--accent-400)] underline underline-offset-2 transition-colors",
                                            "{t.reportThisProblem}"
                                        }
                                    }
                                }
                            }
                        }

                        button {
                            onclick: move |_| {
                                if dont_show_again() {
                                    set_skip_install_preview(true);
                                }
                                handle_confirm_install();
                            },
                            class: "w-full py-3 text-sm font-bold rounded-full text-white transition-all duration-300 active:scale-[0.98] shadow-md hover:shadow-lg",
                            style: "background: linear-gradient(to right, var(--gradient-from), var(--gradient-to))",
                            Icon { icon: icons::CHECK_CIRCLE, class: "w-4 h-4 inline mr-2" }
                            "{t.previewConfirm}"
                        }

                        // "Don't show again": mod authors who re-install the same
                        // archive find this dialog redundant. Settings has the
                        // matching switch to turn it back on.
                        label { class: "flex items-center gap-2 pt-1 cursor-pointer text-[11px] text-slate-500 dark:text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 transition-colors select-none",
                            input {
                                r#type: "checkbox",
                                class: "w-3.5 h-3.5 rounded accent-[var(--accent-500)] cursor-pointer",
                                checked: dont_show_again(),
                                onchange: move |e| dont_show_again.set(e.checked()),
                            }
                            span { "{t.previewDontShowAgain}" }
                        }
                    }
                }
            }
        }
    }
}
