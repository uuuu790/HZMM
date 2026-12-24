//! components/modals/NexusLinkModal.jsx: claims a hand-installed mod for its
//! Nexus page. Search, pick the page, then the file you have (exact update
//! checks) or skip (only new uploads are reported). The link itself is one
//! call, nexus::link_mod.

use super::ModalFrame;
use crate::bridge::{call, call_untracked};
use crate::components::{set_if_alive, Icon};
use crate::hooks::escape::use_escape_key;
use crate::hooks::field::use_field;
use crate::hooks::nexus_sources::handle_linked_done;
use crate::hooks::toast::{add_toast, ToastKind};
use crate::icons;
use crate::state::{t, LINK_TARGET};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::nexus;
use hzmm_core::types::{NexusModFile, ScannedMod, V2ModCard};
use hzmm_core::ui_logic::nexus_view::file_date_suffix;

const ROW: &str = "rounded-xl border border-slate-200/70 dark:border-slate-700/60 bg-white/60 dark:bg-slate-800/60 hover:border-orange-400/60 hover:bg-orange-50/50 dark:hover:bg-orange-900/15 transition-colors duration-150 text-left";

fn close() {
    *LINK_TARGET.write() = None;
}

fn non_empty(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

/// The dialog for `target`; keyed by its file, so another mod starts fresh,
/// searching for its name.
#[component]
pub fn NexusLinkModal(target: ScannedMod) -> Element {
    let t = t();
    use_escape_key(true, close);
    let custom = target.custom_name.as_deref().and_then(non_empty);
    // The search starts from the name the player sees.
    let seed = custom.or_else(|| non_empty(&target.title)).unwrap_or("").to_string();
    let heading = custom.or_else(|| non_empty(&target.title)).unwrap_or(&target.filename).to_string();

    let mut query = use_signal(|| seed.clone());
    let field = use_field();
    let mut results = use_signal(Vec::<V2ModCard>::new);
    let mut searching = use_signal(|| false);
    let mut selected = use_signal(|| None::<V2ModCard>);
    let mut files = use_signal(Vec::<NexusModFile>::new);
    let mut loading_files = use_signal(|| false);
    let mut linking = use_signal(|| false);
    // Bumped by every search and pick (and by Back), so a slower earlier
    // answer can't replace what is on screen: a stale file list would link
    // the picked page to another mod's file.
    let mut search_token = use_signal(|| 0_u64);
    let mut pick_token = use_signal(|| 0_u64);

    let mut run_search = move |q: String| {
        let q = js::trim(&q).to_string();
        if q.is_empty() {
            return;
        }
        *search_token.write() += 1;
        let token = *search_token.peek();
        searching.set(true);
        spawn(async move {
            // Only asks Nexus: quitting doesn't wait for it.
            let found = call_untracked(move |c| nexus::search_mods(c, &q)).await;
            if *search_token.peek() != token {
                return;
            }
            results.set(found.map(|page| page.nodes).unwrap_or_default());
            searching.set(false);
        });
    };
    use_hook(move || run_search(seed));

    let mut pick = move |candidate: V2ModCard| {
        *pick_token.write() += 1;
        let token = *pick_token.peek();
        let mod_id = candidate.mod_id;
        selected.set(Some(candidate));
        files.set(Vec::new());
        loading_files.set(true);
        spawn(async move {
            // Only asks Nexus: quitting doesn't wait for it.
            let found = call_untracked(move |c| nexus::get_mod_files(c, mod_id)).await;
            if *pick_token.peek() != token {
                return;
            }
            files.set(found.unwrap_or_default());
            loading_files.set(false);
        });
    };

    // Finishes and reports even when the dialog was closed meanwhile.
    let filename = target.filename.clone();
    let do_link = use_callback(move |(file_id, version): (Option<i64>, Option<String>)| {
        let Some(page) = selected.peek().clone() else { return };
        if *linking.peek() {
            return;
        }
        linking.set(true);
        let filename = filename.clone();
        spawn_forever(async move {
            let name = filename.clone();
            let result = call(move |c| nexus::link_mod(c, page.mod_id, &name, file_id, version.as_deref())).await;
            match result {
                Ok(()) => {
                    add_toast(crate::state::t().linkDone, ToastKind::Success);
                    handle_linked_done();
                    if LINK_TARGET.peek().as_ref().is_some_and(|m| m.filename == filename) {
                        close();
                    }
                }
                Err(e) => add_toast(format!("{}: {}", crate::state::t().linkFailed, e.message), ToastKind::Error),
            }
            set_if_alive(linking, false);
        });
    });

    let is_linking = linking();
    let page = selected();

    rsx! {
        ModalFrame { labelled_by: "nexus-link-modal-title", width: "max-w-2xl", on_close: move |_| close(),
            div { class: "flex items-center justify-between px-6 py-4 border-b border-slate-200/60 dark:border-slate-700/50",
                h3 { id: "nexus-link-modal-title", class: "text-base font-bold text-slate-800 dark:text-slate-100 flex items-center gap-2 min-w-0",
                    Icon { icon: icons::LINK2, class: "w-5 h-5 text-orange-500 shrink-0" }
                    span { class: "truncate", "{t.linkNexus} — {heading}" }
                }
                button {
                    onclick: move |_| close(),
                    "aria-label": t.close,
                    class: "p-1.5 rounded-full hover:bg-slate-100 dark:hover:bg-slate-800 text-slate-400 hover:text-slate-600 dark:hover:text-slate-300 transition-colors shrink-0",
                    Icon { icon: icons::X, class: "w-4 h-4" }
                }
            }

            div { class: "p-6 max-h-[70vh] overflow-y-auto flex flex-col gap-3",
                if let Some(page) = page {
                    button {
                        onclick: move |_| {
                            *pick_token.write() += 1;
                            selected.set(None);
                        },
                        class: "self-start flex items-center gap-1 px-2 py-1 text-[10px] font-bold rounded-full text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200",
                        Icon { icon: icons::CHEVRON_LEFT, class: "w-3 h-3" }
                        " {page.name}"
                    }
                    p { class: "text-[11px] font-bold text-slate-600 dark:text-slate-300", "{t.linkPickFile}" }
                    if loading_files() {
                        div { class: "flex justify-center py-4",
                            Icon { icon: icons::REFRESH_CW, class: "w-5 h-5 animate-spin text-orange-500" }
                        }
                    } else {
                        div { class: "flex flex-col gap-1.5",
                            for file in files() {
                                button {
                                    key: "{file.file_id}",
                                    onclick: {
                                        let (file_id, version) = (file.file_id, non_empty(&file.version).map(str::to_string));
                                        move |_| do_link.call((Some(file_id), version.clone()))
                                    },
                                    disabled: is_linking,
                                    class: "flex items-center gap-2 px-3 py-2 {ROW}",
                                    div { class: "flex flex-col flex-1 min-w-0",
                                        span { class: "text-[12px] font-bold text-slate-700 dark:text-slate-200 truncate", "{file.name}" }
                                        span { class: "text-[10px] text-slate-400 dark:text-slate-500 truncate",
                                            if !file.version.is_empty() { "v{file.version}" }
                                            "{file_date_suffix(&file.uploaded_timestamp)}"
                                        }
                                    }
                                    Icon { icon: icons::CHECK, class: "w-3.5 h-3.5 text-orange-500 shrink-0 opacity-0 group-hover:opacity-100" }
                                }
                            }
                            button {
                                onclick: {
                                    let version = non_empty(&page.version).map(str::to_string);
                                    move |_| do_link.call((None, version.clone()))
                                },
                                disabled: is_linking,
                                class: "mt-1 px-3 py-2 text-[11px] font-bold rounded-full text-slate-500 dark:text-slate-400 border border-dashed border-slate-300 dark:border-slate-600 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200",
                                "{t.linkSkipFile}"
                            }
                        }
                    }
                } else {
                    div { class: "flex items-center gap-2",
                        input {
                            r#type: "text",
                            "data-edits": field.edits(),
                            value: "{query}",
                            oninput: move |e| query.set(field.text(&e)),
                            onkeydown: move |e| {
                                if e.key() == Key::Enter {
                                    run_search(query.peek().clone());
                                }
                            },
                            placeholder: t.linkSearchPlaceholder,
                            class: "flex-1 min-w-0 px-3 py-2 text-xs rounded-full bg-white/50 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-700 dark:text-slate-200 placeholder-slate-400 dark:placeholder-slate-500 focus:outline-none focus:ring-2 focus:ring-orange-500/50 transition-all shadow-inner",
                        }
                        button {
                            onclick: move |_| run_search(query.peek().clone()),
                            disabled: searching(),
                            class: "shrink-0 flex items-center gap-1 px-3 py-2 text-[11px] font-bold rounded-full bg-orange-500/10 dark:bg-orange-500/15 text-orange-600 dark:text-orange-400 border border-orange-400/40 dark:border-orange-500/30 hover:bg-orange-500/20 transition-all duration-200 active:scale-95",
                            if searching() {
                                Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin" }
                            } else {
                                Icon { icon: icons::SEARCH, class: "w-3.5 h-3.5" }
                            }
                        }
                    }
                    if !searching() {
                        if results.read().is_empty() {
                            p { class: "text-xs text-slate-400 dark:text-slate-500 text-center py-6 font-medium", "{t.linkNoResults}" }
                        } else {
                            div { class: "flex flex-col gap-1.5",
                                for found in results() {
                                    button {
                                        key: "{found.mod_id}",
                                        onclick: {
                                            let found = found.clone();
                                            move |_| pick(found.clone())
                                        },
                                        class: "flex items-center gap-3 px-3 py-2 {ROW}",
                                        if let Some(src) = found.thumbnail_url.as_deref().filter(|s| !s.is_empty()) {
                                            img { src: "{src}", alt: "", class: "w-9 h-9 rounded-lg object-cover shrink-0" }
                                        }
                                        div { class: "flex flex-col flex-1 min-w-0",
                                            span { class: "text-[12px] font-bold text-slate-700 dark:text-slate-200 truncate", "{found.name}" }
                                            span { class: "text-[10px] text-slate-400 dark:text-slate-500 truncate",
                                                "#{found.mod_id}"
                                                if !found.version.is_empty() { " · v{found.version}" }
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
    }
}
