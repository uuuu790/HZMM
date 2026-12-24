//! components/common/ToastContainer.jsx.

use crate::components::Icon;
use crate::hooks::toast::{dismiss_toast, ToastKind, TOASTS};
use crate::icons;
use dioxus::prelude::*;

#[component]
pub fn ToastContainer() -> Element {
    let toasts = TOASTS.read().clone();
    rsx! {
        // Above the confirm dialog (z-150): a result arriving while it is open stays readable.
        div { class: "fixed bottom-6 right-6 z-[160] flex flex-col-reverse gap-3 pointer-events-none",
            // Not a `for` with a block in it: the key would sit one template too
            // deep, and every toast after a dismissed one would slide in again.
            {
                toasts.into_iter().map(|toast| {
                    // Near-opaque tinted surfaces: a translucent tint let what sat
                    // behind the toast decide the text contrast.
                    let surface = match toast.kind {
                        ToastKind::Success => "bg-emerald-50/95 dark:bg-emerald-950/90 border-emerald-300/60 dark:border-emerald-500/30 shadow-[0_10px_15px_-3px_rgba(16,185,129,0.15)]",
                        ToastKind::Error => "bg-rose-50/95 dark:bg-rose-950/90 border-rose-300/60 dark:border-rose-500/30 shadow-[0_10px_15px_-3px_rgba(244,63,94,0.15)]",
                        ToastKind::Warning => "bg-amber-50/95 dark:bg-amber-950/90 border-amber-300/60 dark:border-amber-500/30 shadow-[0_10px_15px_-3px_rgba(245,158,11,0.15)]",
                        ToastKind::Info => "bg-white/95 dark:bg-slate-900/95 border-slate-200/70 dark:border-white/10 shadow-[0_10px_15px_-3px_rgba(0,0,0,0.05)] dark:shadow-[0_10px_15px_-3px_rgba(0,0,0,0.2)]",
                    };
                    let badge = match toast.kind {
                        ToastKind::Success => "bg-emerald-500/20 text-emerald-600 dark:text-emerald-400",
                        ToastKind::Error => "bg-rose-500/20 text-rose-600 dark:text-rose-400",
                        ToastKind::Warning => "bg-amber-500/20 text-amber-600 dark:text-amber-400",
                        ToastKind::Info => "bg-slate-200/50 dark:bg-slate-700/50 text-slate-600 dark:text-slate-300",
                    };
                    let icon = match toast.kind {
                        ToastKind::Success => icons::CHECK_CIRCLE,
                        ToastKind::Error => icons::X,
                        ToastKind::Warning => icons::ALERT_TRIANGLE,
                        ToastKind::Info => icons::INFO,
                    };
                    let id = toast.id;
                    rsx! {
                        div {
                            key: "{id}",
                            class: "pointer-events-auto flex items-center gap-3 px-5 py-3.5 min-w-[280px] max-w-[400px] rounded-2xl backdrop-blur-xl border animate-toast-in {surface} transition-all duration-500",
                            div { class: "shrink-0 p-1.5 rounded-full {badge}",
                                Icon { icon, class: "w-4 h-4" }
                            }
                            // An action sits under the message, so a long error keeps the full width.
                            div { class: "flex-1 min-w-0",
                                span { class: "block text-sm font-semibold text-slate-700 dark:text-slate-200 leading-snug [overflow-wrap:anywhere]",
                                    if toast.parts.is_empty() {
                                        "{toast.message}"
                                    }
                                    for (i, part) in toast.parts.iter().enumerate() {
                                        span { key: "{i}", class: if i > 0 { "block mt-2" } else { "block" },
                                            span { class: "block text-balance", "{part.title}" }
                                            if !part.detail.is_empty() {
                                                span { class: "block mt-1 font-mono text-[11px] font-medium leading-snug text-slate-500 dark:text-slate-400 break-words", "{part.detail}" }
                                            }
                                        }
                                    }
                                }
                                if let Some(action) = toast.action.clone() {
                                    button {
                                        r#type: "button",
                                        onclick: move |_| {
                                            dismiss_toast(id);
                                            (action.on_click)();
                                        },
                                        class: "mt-2 px-3 py-1.5 text-xs font-bold rounded-full border border-slate-300/70 dark:border-white/15 bg-white/70 dark:bg-slate-800/70 text-slate-700 dark:text-slate-200 hover:border-[rgba(var(--accent-rgb),0.5)] hover:text-[var(--accent-600)] dark:hover:text-[var(--accent-400)] transition-colors duration-200 active:scale-95",
                                        "{action.label}"
                                    }
                                }
                            }
                            button {
                                onclick: move |_| dismiss_toast(id),
                                class: "shrink-0 p-1 rounded-full text-slate-400 hover:text-slate-600 dark:hover:text-slate-200 hover:bg-slate-200/50 dark:hover:bg-slate-700/50 transition-all duration-200 active:scale-90",
                                Icon { icon: icons::X, class: "w-3.5 h-3.5" }
                            }
                        }
                    }
                })
            }
        }
    }
}
