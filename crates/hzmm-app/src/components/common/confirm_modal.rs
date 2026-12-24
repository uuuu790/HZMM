//! components/common/ConfirmModal.jsx: the one yes/no dialog. Escape answers
//! it before any other dialog (the key bridge asks it first).

use crate::components::Icon;
use crate::hooks::confirm::{close_confirm, ConfirmBody, ConfirmVariant, CONFIRM};
use crate::icons;
use crate::state::t;
use dioxus::prelude::*;

#[component]
pub fn ConfirmModal() -> Element {
    let Some(state) = CONFIRM.read().clone() else { return rsx! {} };
    let t = t();
    let danger = state.variant == ConfirmVariant::Danger;
    let (badge, icon) = if danger {
        ("bg-rose-100 dark:bg-rose-900/30 text-rose-500", icons::TRASH2)
    } else {
        ("bg-amber-100 dark:bg-amber-900/30 text-amber-500", icons::ALERT_TRIANGLE)
    };
    let confirm_class = if danger {
        "bg-rose-500 hover:bg-rose-600 shadow-[0_10px_15px_-3px_rgba(244,63,94,0.3)]"
    } else {
        "bg-amber-500 hover:bg-amber-600 shadow-[0_10px_15px_-3px_rgba(245,158,11,0.3)]"
    };
    let on_confirm = state.on_confirm.clone();
    rsx! {
        // Above every other modal (z-90 / z-100): a question raised while one is
        // open must be seen, since it takes the keyboard focus. Below toasts and
        // the self-update overlay (z-200).
        div {
            class: "fixed inset-0 z-[150] flex items-center justify-center p-4 [-webkit-app-region:no-drag]",
            onclick: move |_| close_confirm(),
            div { class: "absolute inset-0 bg-black/30 dark:bg-black/50 backdrop-blur-sm animate-zoom-in duration-300" }
            div {
                onclick: move |e| e.stop_propagation(),
                role: "dialog",
                "aria-modal": "true",
                "aria-labelledby": "confirm-modal-title",
                class: "relative w-full max-w-sm bg-white/80 dark:bg-slate-900/80 backdrop-blur-2xl border border-white/60 dark:border-slate-700/50 rounded-[2rem] shadow-[0_25px_50px_-12px_rgba(0,0,0,0.1)] dark:shadow-[0_25px_50px_-12px_rgba(0,0,0,0.4)] p-6 md:p-8 animate-modal-spring flex flex-col items-center text-center gap-4",
                div { class: "p-4 rounded-full {badge}",
                    Icon { icon, class: "w-7 h-7" }
                }
                h3 { id: "confirm-modal-title", class: "text-lg font-black text-slate-800 dark:text-white tracking-tight", "{state.title}" }
                match &state.description {
                    ConfirmBody::Text(text) => rsx! {
                        p { class: "text-sm text-slate-500 dark:text-slate-400 font-medium leading-relaxed whitespace-pre-line", "{text}" }
                    },
                    ConfirmBody::Custom(render) => rsx! {
                        div { class: "text-sm text-slate-500 dark:text-slate-400 font-medium leading-relaxed", {render()} }
                    },
                }
                div { class: "flex items-center gap-3 w-full mt-2",
                    button {
                        onclick: move |_| close_confirm(),
                        class: "flex-1 px-4 py-2.5 text-sm font-bold rounded-full bg-slate-100 dark:bg-slate-800 text-slate-600 dark:text-slate-300 border border-slate-200 dark:border-slate-700 hover:bg-slate-200 dark:hover:bg-slate-700 transition-all duration-300 active:scale-95",
                        "{t.confirmCancel}"
                    }
                    button {
                        // The primary action takes the focus when the dialog opens,
                        // so the keyboard lands inside it.
                        onmounted: move |e| async move {
                            let _ = e.set_focus(true).await;
                        },
                        onclick: move |_| {
                            on_confirm();
                            close_confirm();
                        },
                        class: "flex-1 px-4 py-2.5 text-sm font-bold rounded-full text-white transition-all duration-300 active:scale-95 {confirm_class}",
                        "{t.confirmYes}"
                    }
                }
            }
        }
    }
}
