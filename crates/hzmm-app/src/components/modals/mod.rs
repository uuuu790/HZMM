//! Dialogs drawn over the page.

pub mod config_editor;
pub mod conflict;
pub mod log;
pub mod mod_detail;
pub mod nexus_detail;
pub mod nexus_file_select;
pub mod nexus_link;
pub mod preview;
pub mod profile_import;
pub mod report;
pub mod world_select;

use crate::components::Icon;
use crate::hooks::backups::WORLD_SELECT_OPEN;
use crate::hooks::game::{CONFLICT_MODAL_OPEN, LOG_MODAL_OPEN};
use crate::hooks::mods::SHOW_PREVIEW;
use crate::icons::{self, IconData};
use crate::state::{t, LINK_TARGET, REPORT_REQUEST};
use dioxus::prelude::*;

/// The app's dialogs, each mounted while open (App.jsx's global overlays,
/// in its order: a later one covers an earlier one).
#[component]
pub fn GlobalModals() -> Element {
    let link_target = LINK_TARGET.read().clone();
    let report_request = REPORT_REQUEST.read().clone();
    rsx! {
        if *CONFLICT_MODAL_OPEN.read() {
            conflict::ConflictModal {}
        }
        // Keyed: another mod (or another report) starts fresh.
        if let Some(target) = link_target {
            nexus_link::NexusLinkModal { key: "{target.filename}", target }
        }
        if *LOG_MODAL_OPEN.read() {
            log::LogModal {}
        }
        if *SHOW_PREVIEW.read() {
            preview::PreviewModal {}
        }
        if let Some(request) = report_request {
            report::ReportModal { key: "{request.seq}", request }
        }
        if *WORLD_SELECT_OPEN.read() {
            world_select::WorldSelectModal {}
        }
    }
}

/// The dialogs' frame: a dimmed, blurred backdrop that closes on a click and
/// the glass card in the middle (`width`: its max-w class).
#[component]
pub fn ModalFrame(
    labelled_by: &'static str,
    width: &'static str,
    on_close: EventHandler<()>,
    #[props(default = true)] no_drag: bool,
    children: Element,
) -> Element {
    rsx! {
        div { class: if no_drag { "fixed inset-0 z-[100] flex items-center justify-center p-4 [-webkit-app-region:no-drag]" } else { "fixed inset-0 z-[100] flex items-center justify-center p-4" },
            div { class: "absolute inset-0 bg-black/40 backdrop-blur-sm animate-zoom-in", onclick: move |_| on_close.call(()) }
            div {
                role: "dialog",
                "aria-modal": "true",
                "aria-labelledby": labelled_by,
                class: "relative w-full {width} bg-white/80 dark:bg-slate-900/80 backdrop-blur-2xl rounded-[2rem] shadow-[0_25px_50px_-12px_rgba(0,0,0,0.15)] dark:shadow-[0_25px_50px_-12px_rgba(0,0,0,0.5)] border border-white/60 dark:border-slate-700/50 overflow-hidden animate-modal-spring",
                {children}
            }
        }
    }
}

/// A dialog's title row: icon, title, any extra buttons (children), close.
#[component]
pub fn ModalHeader(
    id: &'static str,
    icon: IconData,
    icon_class: &'static str,
    #[props(default)] accent_icon: bool,
    title: String,
    on_close: EventHandler<()>,
    /// No close button (a download that must finish).
    #[props(default = true)] closable: bool,
    children: Element,
) -> Element {
    rsx! {
        div { class: "flex items-center justify-between px-6 py-4 border-b border-slate-200/60 dark:border-slate-700/50",
            h3 { id, class: "text-base font-bold text-slate-800 dark:text-slate-100 flex items-center gap-2",
                Icon { icon, class: icon_class, style: if accent_icon { Some("color: var(--accent-500)".to_string()) } else { None } }
                "{title}"
            }
            div { class: "flex items-center gap-2",
                {children}
                if closable {
                    button {
                        onclick: move |_| on_close.call(()),
                        "aria-label": t().close,
                        class: "p-1.5 rounded-full hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-400 hover:text-slate-600 dark:hover:text-slate-300 transition-colors",
                        Icon { icon: icons::X, class: "w-4 h-4" }
                    }
                }
            }
        }
    }
}
