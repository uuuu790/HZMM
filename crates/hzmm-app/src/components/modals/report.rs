//! components/modals/ReportModal.jsx: the problem report. Shows everything
//! the report would send (each part can be unticked and read in full), takes
//! the player's own note and an optional Nexus name, then sends it, or saves
//! it as a file when sending fails. Opened from Settings or an install /
//! update error toast.

use super::ModalFrame;
use crate::bridge::{call, call_untracked};
use crate::components::Icon;
use crate::dialogs;
use crate::hooks::escape::use_escape_key;
use crate::hooks::field::use_field;
use crate::i18n::fill;
use crate::icons;
use crate::shell::copy_text;
use crate::state::{t, ReportRequest, ReportSourceUi, REPORT_REQUEST};
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::report;
use hzmm_core::types::{ReportPreview, ReportSection, ReportSectionKey, ReportSource};
use hzmm_core::ui_logic::format::format_bytes;
use std::collections::HashSet;
use std::panic::AssertUnwindSafe;

const NOTE_MAX: usize = 4000;
const NEXUS_NAME_MAX: usize = 64;

const SCROLLBAR: &str = "[&::-webkit-scrollbar]:w-1.5 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full";
const FIELD: &str = "w-full px-3.5 py-2.5 text-sm rounded-2xl bg-white/60 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-700 dark:text-slate-200 placeholder-slate-400 dark:placeholder-slate-500 focus:outline-none focus:ring-2 focus:ring-[rgba(var(--accent-rgb),0.4)] transition-shadow shadow-inner";
const SECONDARY_BTN: &str = "flex items-center justify-center gap-1.5 px-4 py-2 text-xs font-bold rounded-full border border-slate-200/80 dark:border-slate-700/70 bg-white/60 dark:bg-slate-800/60 text-slate-600 dark:text-slate-300 hover:text-[var(--accent-600)] dark:hover:text-[var(--accent-400)] hover:border-[rgba(var(--accent-rgb),0.45)] transition-all duration-300 active:scale-95 disabled:opacity-50 disabled:pointer-events-none";

/// A part's title key.
fn section_title_key(key: ReportSectionKey) -> &'static str {
    match key {
        ReportSectionKey::Context => "reportSectionContext",
        ReportSectionKey::App => "reportSectionApp",
        ReportSectionKey::Hw => "reportSectionHw",
        ReportSectionKey::Disk => "reportSectionDisk",
        ReportSectionKey::Av => "reportSectionAv",
        ReportSectionKey::Game => "reportSectionGame",
        ReportSectionKey::Mods => "reportSectionMods",
        ReportSectionKey::Log => "reportSectionLog",
    }
}

/// collecting → ready → sending → sent; collect-failed / send-failed on errors.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Collecting,
    CollectFailed,
    Ready,
    Sending,
    Sent,
    SendFailed,
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_default()
}

fn close_now() {
    *REPORT_REQUEST.write() = None;
}

#[component]
fn PrimaryButton(on_click: EventHandler<()>, #[props(default)] disabled: bool, children: Element) -> Element {
    rsx! {
        button {
            r#type: "button",
            onclick: move |_| on_click.call(()),
            disabled,
            class: "flex items-center justify-center gap-2 px-5 py-2 text-xs font-bold rounded-full text-white shadow-md transition-all duration-300 active:scale-95 hover:shadow-lg disabled:opacity-50 disabled:pointer-events-none",
            style: "background: linear-gradient(to right, var(--gradient-from), var(--gradient-to))",
            {children}
        }
    }
}

/// One part of the report: tick to include, its size, and its text on demand.
#[component]
fn SectionRow(
    section: ReportSection,
    title: String,
    included: bool,
    expanded: bool,
    disabled: bool,
    on_toggle_include: EventHandler<()>,
    on_toggle_expand: EventHandler<()>,
) -> Element {
    let t = t();
    let size = format_bytes(section.text.len() as f64);
    rsx! {
        div { class: if included { "rounded-2xl border transition-colors duration-300 border-slate-200/70 dark:border-slate-700/50 bg-white/40 dark:bg-slate-800/30" } else { "rounded-2xl border transition-colors duration-300 border-dashed border-slate-300/70 dark:border-slate-700/60" },
            div { class: "flex items-center gap-3 px-3.5 py-2.5",
                label { class: if disabled { "flex items-center gap-2.5 flex-1 min-w-0 select-none " } else { "flex items-center gap-2.5 flex-1 min-w-0 select-none cursor-pointer" },
                    input {
                        r#type: "checkbox",
                        checked: included,
                        disabled,
                        onchange: move |_| on_toggle_include.call(()),
                        class: "w-4 h-4 shrink-0 rounded accent-[var(--accent-500)] cursor-pointer",
                    }
                    span { class: if included { "text-sm font-bold truncate text-slate-700 dark:text-slate-200" } else { "text-sm font-bold truncate text-slate-400 dark:text-slate-500 line-through" }, "{title}" }
                    span { class: "shrink-0 text-[10px] font-mono text-slate-400 dark:text-slate-500", "{size}" }
                }
                button {
                    r#type: "button",
                    onclick: move |_| on_toggle_expand.call(()),
                    "aria-expanded": if expanded { "true" } else { "false" },
                    class: "shrink-0 flex items-center gap-1 px-2.5 py-1 text-[11px] font-bold rounded-full text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 hover:text-[var(--accent-600)] dark:hover:text-[var(--accent-400)] transition-colors",
                    if expanded { "{t.reportHideContent}" } else { "{t.reportShowContent}" }
                    Icon { icon: icons::CHEVRON_DOWN, class: if expanded { "w-3.5 h-3.5 transition-transform duration-300 rotate-180" } else { "w-3.5 h-3.5 transition-transform duration-300 " } }
                }
            }
            if expanded {
                pre { class: "mx-3.5 mb-3 max-h-60 overflow-auto rounded-xl bg-slate-50 dark:bg-slate-950 border border-slate-200/60 dark:border-slate-800/60 p-3 font-mono text-[11px] leading-relaxed text-slate-600 dark:text-slate-300 whitespace-pre-wrap [overflow-wrap:anywhere] {SCROLLBAR}",
                    "{section.text}"
                }
            }
        }
    }
}

/// The dialog for `request`; keyed by it, so a new report starts over with
/// an empty note while Retry keeps what was typed.
#[component]
pub fn ReportModal(request: ReportRequest) -> Element {
    let t = t();
    let mut phase = use_signal(|| Phase::Collecting);
    let mut preview = use_signal(|| None::<ReportPreview>);
    let mut excluded = use_signal(HashSet::<ReportSectionKey>::new);
    let mut expanded = use_signal(|| None::<ReportSectionKey>);
    let mut note = use_signal(String::new);
    let mut nexus_name = use_signal(String::new);
    let (note_field, name_field) = (use_field(), use_field());
    let mut error = use_signal(String::new);
    let mut sent_id = use_signal(String::new);
    let mut saved_path = use_signal(String::new);
    let mut copied = use_signal(|| false);

    let source = match request.source {
        ReportSourceUi::Settings => ReportSource::Settings,
        ReportSourceUi::ErrorToast => ReportSource::ErrorToast,
    };
    let context = request.context.clone();
    // Collects everything the report would send (again on Retry).
    let collect = use_callback(move |_: ()| {
        phase.set(Phase::Collecting);
        preview.set(None);
        excluded.set(HashSet::new());
        expanded.set(None);
        error.set(String::new());
        sent_id.set(String::new());
        saved_path.set(String::new());
        copied.set(false);
        let context = context.clone();
        spawn(async move {
            // Collecting can't fail by design; a bug in it is shown, not a crash.
            let result = call(move |c| std::panic::catch_unwind(AssertUnwindSafe(|| report::collect(c, source, context.as_deref())))).await;
            match result {
                Ok(collected) => {
                    preview.set(Some(collected));
                    phase.set(Phase::Ready);
                }
                Err(panic) => {
                    error.set(panic_text(&*panic));
                    phase.set(Phase::CollectFailed);
                }
            }
        });
    });
    use_hook(move || collect.call(()));

    let close = move || {
        if *phase.peek() != Phase::Sending {
            close_now();
        }
    };
    use_escape_key(true, close);

    // What send / save would put in: the ticked parts' keys, the note, the name.
    let payload = move || {
        let excluded = excluded.peek();
        let include: Vec<String> = preview
            .peek()
            .as_ref()
            .map(|p| p.sections.iter().filter(|s| !excluded.contains(&s.key)).map(|s| s.key.as_str().to_string()).collect())
            .unwrap_or_default();
        (include, note.peek().clone(), nexus_name.peek().clone())
    };
    let can_send_now = move || {
        let (include, note, _) = payload();
        matches!(*phase.peek(), Phase::Ready | Phase::SendFailed) && preview.peek().is_some() && (!include.is_empty() || !js::trim(&note).is_empty())
    };

    let send = move |_: ()| {
        if !can_send_now() {
            return;
        }
        let Some(token) = preview.peek().as_ref().map(|p| p.token.clone()) else { return };
        let (include, note, nexus) = payload();
        phase.set(Phase::Sending);
        error.set(String::new());
        saved_path.set(String::new());
        spawn(async move {
            // Only sends: quitting doesn't wait for it.
            match call_untracked(move |c| report::send(c, &token, &include, &note, &nexus)).await {
                Ok(id) => {
                    sent_id.set(id);
                    phase.set(Phase::Sent);
                }
                Err(e) => {
                    error.set(e.message);
                    phase.set(Phase::SendFailed);
                }
            }
        });
    };

    // In the Desktop folder, as a .txt (its error shows only after a failed send).
    let save = move |_| {
        let Some(token) = preview.peek().as_ref().map(|p| p.token.clone()) else { return };
        let (include, note, nexus) = payload();
        spawn(async move {
            let name = {
                let token = token.clone();
                call(move |c| report::save_file_name(c, &token)).await
            };
            let name = match name {
                Ok(name) => name,
                Err(e) => {
                    error.set(e.message);
                    return;
                }
            };
            let Some(path) = dialogs::save_file(dirs::desktop_dir(), &name, "Text", &["txt"]).await else { return };
            let target = path.clone();
            match call(move |c| report::save_to(c, &token, &include, &note, &nexus, &target)).await {
                Ok(()) => saved_path.set(path),
                Err(e) => error.set(e.message),
            }
        });
    };

    // Shown in full on screen when the clipboard can't be had.
    let copy_id = move |_| {
        if copy_text(&sent_id.peek()) {
            copied.set(true);
        }
    };

    let phase_now = phase();
    let busy = phase_now == Phase::Sending;
    let editable = matches!(phase_now, Phase::Ready | Phase::SendFailed);
    let preview_now = preview.read().clone();
    let sections = preview_now.as_ref().map(|p| p.sections.clone()).unwrap_or_default();
    let excluded_now = excluded.read().clone();
    let expanded_now = expanded();
    let note_now = note();
    let nexus_now = nexus_name();
    let included_count = sections.iter().filter(|s| !excluded_now.contains(&s.key)).count();
    let total_bytes: usize = sections.iter().filter(|s| !excluded_now.contains(&s.key)).map(|s| s.text.len()).sum::<usize>() + note_now.len() + nexus_now.len();
    let can_send = editable && preview_now.is_some() && (included_count > 0 || !js::trim(&note_now).is_empty());
    let show_form = (editable || busy) && preview_now.is_some();
    let error_now = error();
    let saved_now = saved_path();
    let total_text = fill(t.reportTotalSize, &[("size", &format_bytes(total_bytes as f64))]);
    let saved_text = fill(t.reportSavedTo, &[("path", &saved_now)]);

    rsx! {
        ModalFrame { labelled_by: "report-modal-title", width: "max-w-2xl flex flex-col max-h-[90vh]", on_close: move |_| close(),
            div { class: "flex items-center justify-between px-6 py-4 border-b border-slate-200/60 dark:border-slate-700/50 shrink-0",
                h3 { id: "report-modal-title", class: "text-base font-bold text-slate-800 dark:text-slate-100 flex items-center gap-2",
                    Icon { icon: icons::SEND, class: "w-5 h-5", style: "color: var(--accent-500)" }
                    "{t.reportTitle}"
                }
                button {
                    r#type: "button",
                    onclick: move |_| close(),
                    disabled: busy,
                    "aria-label": t.close,
                    class: "p-1.5 rounded-full hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-400 hover:text-slate-600 dark:hover:text-slate-300 transition-colors disabled:opacity-40",
                    Icon { icon: icons::X, class: "w-4 h-4" }
                }
            }

            div { class: "flex-1 min-h-0 overflow-y-auto px-6 py-5 {SCROLLBAR}",
                if phase_now == Phase::Collecting {
                    div { class: "flex flex-col items-center gap-3 py-10 text-slate-400",
                        Icon { icon: icons::REFRESH_CW, class: "w-7 h-7 animate-spin", style: "color: var(--accent-500)" }
                        p { class: "text-sm font-medium", "{t.reportCollecting}" }
                    }
                }

                if phase_now == Phase::CollectFailed {
                    div { class: "flex flex-col items-center gap-3 py-8 text-center",
                        Icon { icon: icons::ALERT_TRIANGLE, class: "w-8 h-8 text-amber-500" }
                        p { class: "text-sm font-bold text-slate-700 dark:text-slate-200", "{t.reportCollectFailed}" }
                        p { class: "text-xs text-slate-500 dark:text-slate-400 break-all", "{error_now}" }
                        button { r#type: "button", onclick: move |_| collect.call(()), class: SECONDARY_BTN,
                            Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5" }
                            " {t.retry}"
                        }
                    }
                }

                if phase_now == Phase::Sent {
                    div { class: "flex flex-col items-center gap-3 py-8 text-center",
                        div { class: "p-3 rounded-full bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
                            Icon { icon: icons::CHECK_CIRCLE, class: "w-8 h-8" }
                        }
                        p { class: "text-base font-bold text-slate-800 dark:text-slate-100", "{t.reportSentTitle}" }
                        div { class: "flex items-center gap-2",
                            span { class: "text-xs font-bold text-slate-500 dark:text-slate-400", "{t.reportSentId}" }
                            span { class: "px-3 py-1 rounded-full font-mono text-sm font-bold tracking-wider bg-slate-100 dark:bg-slate-800 text-slate-800 dark:text-slate-100 border border-slate-200 dark:border-slate-700 select-all", "{sent_id}" }
                            button { r#type: "button", onclick: copy_id, class: SECONDARY_BTN,
                                if copied() {
                                    Icon { icon: icons::CHECK_CIRCLE, class: "w-3.5 h-3.5" }
                                    "{t.reportCopied}"
                                } else {
                                    Icon { icon: icons::COPY, class: "w-3.5 h-3.5" }
                                    "{t.reportCopyId}"
                                }
                            }
                        }
                        p { class: "max-w-md text-xs text-slate-500 dark:text-slate-400 leading-relaxed", "{t.reportSentHint}" }
                    }
                }

                if show_form {
                    div { class: "flex flex-col gap-4",
                        p { class: "text-sm text-slate-600 dark:text-slate-300 leading-relaxed", "{t.reportIntro}" }

                        div { class: "flex flex-col gap-1.5",
                            label { r#for: "report-note", class: "text-xs font-bold text-slate-600 dark:text-slate-300", "{t.reportNoteLabel}" }
                            textarea {
                                id: "report-note",
                                rows: "3",
                                "data-edits": note_field.edits(),
                                value: "{note_now}",
                                maxlength: "{NOTE_MAX}",
                                disabled: busy,
                                oninput: move |e| note.set(note_field.text(&e)),
                                placeholder: t.reportNotePlaceholder,
                                class: "{FIELD} resize-y min-h-[4.5rem]",
                            }
                        }

                        div { class: "flex flex-col gap-1.5",
                            label { r#for: "report-nexus-name", class: "text-xs font-bold text-slate-600 dark:text-slate-300", "{t.reportNexusLabel}" }
                            input {
                                id: "report-nexus-name",
                                r#type: "text",
                                "data-edits": name_field.edits(),
                                value: "{nexus_now}",
                                maxlength: "{NEXUS_NAME_MAX}",
                                disabled: busy,
                                oninput: move |e| nexus_name.set(name_field.text(&e)),
                                autocomplete: "off",
                                class: "{FIELD} max-w-xs",
                            }
                            p { class: "text-[11px] text-slate-500 dark:text-slate-400", "{t.reportNexusHint}" }
                        }

                        div { class: "flex flex-col gap-2",
                            p { class: "text-xs font-bold text-slate-600 dark:text-slate-300", "{t.reportPartsLabel}" }
                            for section in sections {
                                SectionRow {
                                    key: "{section.key.as_str()}",
                                    title: t.get(section_title_key(section.key)).unwrap_or(section.key.as_str()).to_string(),
                                    included: !excluded_now.contains(&section.key),
                                    expanded: expanded_now == Some(section.key),
                                    disabled: busy,
                                    on_toggle_include: {
                                        let key = section.key;
                                        move |_| {
                                            let mut set = excluded.write();
                                            if !set.remove(&key) {
                                                set.insert(key);
                                            }
                                        }
                                    },
                                    on_toggle_expand: {
                                        let key = section.key;
                                        move |_| {
                                            let next = if *expanded.peek() == Some(key) { None } else { Some(key) };
                                            expanded.set(next);
                                        }
                                    },
                                    section,
                                }
                            }
                        }

                        p { class: "flex items-start gap-2 text-[11px] leading-relaxed text-slate-500 dark:text-slate-400",
                            Icon { icon: icons::SHIELD_CHECK, class: "w-4 h-4 shrink-0 text-emerald-500" }
                            span { "{t.reportNeverSent}" }
                        }
                    }
                }
            }

            if show_form {
                div { class: "shrink-0 flex flex-col gap-2 px-6 py-4 border-t border-slate-200/60 dark:border-slate-700/50",
                    if phase_now == Phase::SendFailed {
                        p { class: "flex items-start gap-2 text-xs font-medium text-rose-600 dark:text-rose-400",
                            Icon { icon: icons::ALERT_TRIANGLE, class: "w-4 h-4 shrink-0" }
                            span { class: "break-all", "{t.reportSendFailed} {error_now}" }
                        }
                    }
                    if !saved_now.is_empty() {
                        p { class: "text-xs font-medium text-emerald-600 dark:text-emerald-400 break-all", "{saved_text}" }
                    }
                    div { class: "flex flex-wrap items-center gap-2",
                        span { class: "text-[11px] font-mono text-slate-400 dark:text-slate-500 mr-auto", "{total_text}" }
                        button { r#type: "button", onclick: save, disabled: busy, class: SECONDARY_BTN,
                            Icon { icon: icons::SAVE, class: "w-3.5 h-3.5" }
                            " {t.reportSaveFile}"
                        }
                        PrimaryButton { on_click: send, disabled: !can_send,
                            if busy {
                                Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin" }
                                "{t.reportSending}"
                            } else {
                                Icon { icon: icons::SEND, class: "w-3.5 h-3.5" }
                                if phase_now == Phase::SendFailed { "{t.retry}" } else { "{t.reportSend}" }
                            }
                        }
                    }
                }
            }

            if phase_now == Phase::Sent {
                div { class: "shrink-0 flex justify-end px-6 py-4 border-t border-slate-200/60 dark:border-slate-700/50",
                    PrimaryButton { on_click: move |_| close_now(), "{t.close}" }
                }
            }
        }
    }
}
