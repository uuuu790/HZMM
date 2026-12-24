//! components/modals/ProfileImportModal.jsx: a profile's mods that are not
//! here, before it is applied: download the ones Nexus can send (Premium),
//! open the pages of the rest, or apply without them.

use super::{ModalFrame, ModalHeader};
use crate::components::Icon;
use crate::hooks::escape::use_escape_key;
use crate::hooks::profiles::{close_import_modal, import_apply_anyway, import_download_and_apply, IMPORT_DOWNLOADING, IMPORT_MODAL, IMPORT_PROGRESS};
use crate::i18n::fill;
use crate::icons;
use crate::shell::open_external;
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::js::value_to_string;
use hzmm_core::lenient::truthy;
use serde_json::Value;

/// A source's text field (displayName, filename); nothing when missing.
fn text(source: &Value, key: &str) -> String {
    match &source[key] {
        Value::Null => String::new(),
        v => value_to_string(v),
    }
}

#[component]
pub fn ProfileImportModal() -> Element {
    // Not while downloading: close_import_modal waits for the downloads.
    use_escape_key(true, close_import_modal);
    let t = t();
    let Some(m) = IMPORT_MODAL.read().clone() else { return rsx! {} };
    let downloading = *IMPORT_DOWNLOADING.read();
    let progress = IMPORT_PROGRESS.read().clone();
    let missing = m.missing.len().to_string();
    let auto_count = m.auto.len().to_string();
    let manual_count = m.manual.len().to_string();
    let premium_hint = !m.premium && m.auto.is_empty() && m.manual.iter().any(|s| truthy(&s["modId"]));
    let (current, total) = match &progress {
        Some(p) => (p.current.to_string(), p.total.to_string()),
        None => ("0".to_string(), m.auto.len().to_string()),
    };

    rsx! {
        ModalFrame { labelled_by: "profile-import-title", width: "max-w-xl", on_close: move |_| close_import_modal(),
            ModalHeader {
                id: "profile-import-title",
                icon: icons::DOWNLOAD_CLOUD,
                icon_class: "w-5 h-5",
                accent_icon: true,
                title: t.profileMissingTitle,
                on_close: move |_| close_import_modal(),
                closable: !downloading,
            }

            div { class: "p-5 max-h-[70vh] overflow-y-auto",
                p { class: "text-sm text-slate-500 dark:text-slate-400 mb-4", "{fill(t.profileMissingDesc, &[(\"n\", missing.as_str())])}" }

                if !m.auto.is_empty() {
                    div { class: "mb-4",
                        p { class: "text-xs font-bold uppercase tracking-wide text-slate-400 mb-2", "{fill(t.profileAutoSection, &[(\"n\", auto_count.as_str())])}" }
                        div { class: "flex flex-col gap-1.5",
                            for source in m.auto.iter() {
                                div { key: "{text(source, \"filename\")}", class: "flex items-center gap-2 text-sm text-slate-700 dark:text-slate-200 px-3 py-1.5 rounded-lg bg-slate-100/70 dark:bg-slate-800/60",
                                    Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-3.5 h-3.5 text-emerald-500 shrink-0" }
                                    span { class: "truncate", "{text(source, \"displayName\")}" }
                                }
                            }
                        }
                    }
                }

                if !m.manual.is_empty() {
                    div { class: "mb-2",
                        p { class: "text-xs font-bold uppercase tracking-wide text-slate-400 mb-1", "{fill(t.profileManualSection, &[(\"n\", manual_count.as_str())])}" }
                        p { class: "text-[11px] text-amber-600 dark:text-amber-400 mb-2 flex items-center gap-1",
                            Icon { icon: icons::ALERT_TRIANGLE, class: "w-3 h-3" }
                            "{t.profileManualHint}"
                        }
                        div { class: "flex flex-col gap-1.5",
                            for source in m.manual.iter() {
                                if truthy(&source["modId"]) {
                                    button {
                                        key: "{text(source, \"filename\")}",
                                        onclick: {
                                            let url = format!("https://www.nexusmods.com/humanitz/mods/{}", value_to_string(&source["modId"]));
                                            move |_| open_external(url.clone())
                                        },
                                        class: "flex items-center gap-2 text-sm px-3 py-1.5 rounded-lg bg-slate-100/70 dark:bg-slate-800/60 text-left hover:bg-slate-200/70 dark:hover:bg-slate-700/60 text-slate-700 dark:text-slate-200",
                                        span { class: "truncate flex-1", "{text(source, \"displayName\")}" }
                                        Icon { icon: icons::EXTERNAL_LINK, class: "w-3.5 h-3.5 shrink-0" }
                                    }
                                } else {
                                    div {
                                        key: "{text(source, \"filename\")}",
                                        class: "flex items-center gap-2 text-sm px-3 py-1.5 rounded-lg bg-slate-100/70 dark:bg-slate-800/60 text-left text-slate-500 dark:text-slate-400",
                                        span { class: "truncate flex-1", "{text(source, \"displayName\")}" }
                                    }
                                }
                            }
                        }
                    }
                }

                if premium_hint {
                    p { class: "text-[11px] text-slate-400 mt-3", "{t.profilePremiumHint}" }
                }
            }

            div { class: "px-6 py-4 border-t border-slate-200/60 dark:border-slate-700/50 flex items-center justify-end gap-2",
                if downloading {
                    span { class: "flex items-center gap-2 text-sm text-slate-500 dark:text-slate-400",
                        Icon { icon: icons::REFRESH_CW, class: "w-4 h-4 animate-spin", style: "color: var(--accent-500)" }
                        "{fill(t.profileDownloading, &[(\"current\", current.as_str()), (\"total\", total.as_str())])}"
                    }
                } else {
                    if !m.all_missing {
                        button { onclick: move |_| import_apply_anyway(), class: "px-4 py-2 text-sm font-bold rounded-full text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 transition-colors", "{t.profileApplyAnyway}" }
                    }
                    if !m.auto.is_empty() {
                        button { onclick: move |_| import_download_and_apply(), class: "px-4 py-2 text-sm font-bold rounded-full text-white transition-all active:scale-95 bg-[var(--accent-500)]", "{t.profileDownloadBtn}" }
                    }
                    if m.all_missing && m.auto.is_empty() {
                        button { onclick: move |_| close_import_modal(), class: "px-4 py-2 text-sm font-bold rounded-full text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 transition-colors", "{t.confirmCancel}" }
                    }
                }
            }
        }
    }
}
