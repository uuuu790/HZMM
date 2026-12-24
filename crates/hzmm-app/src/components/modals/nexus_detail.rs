//! components/modals/NexusModDetailModal.jsx: a Nexus mod's page in the
//! app: banner, counts, its description and every file, each installable.

use crate::bridge::call_untracked;
use crate::components::common::nexus_mod_card::card_picture;
use crate::components::{set_if_alive, Icon};
use crate::hooks::escape::use_escape_key;
use crate::hooks::nexus_browse::{fetch_reason, install_file_from_details, INSTALLED, SELECTED};
use crate::icons;
use crate::shell::open_external;
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::nexus;
use hzmm_core::types::{NexusModFile, V2ModCard, V2ModDetail};
use hzmm_core::ui_logic::bbcode::{bbcode_to_html, plain_lines};
use hzmm_core::ui_logic::format::{format_count, format_file_size, format_nexus_date};
use hzmm_core::ui_logic::nexus_view::{group_files, FILE_CATEGORY_ORDER};
use serde_json::Value;

/// The one column that the title, the figures, the tabs and what they show
/// share: about 85 letters of a description's 16 px text to a line.
const COLUMN: &str = "w-full max-w-[44rem] mx-auto";

/// The scrollbar's 8 px are kept free on both sides, so the column under it
/// stays in line with the one above (whose padding is 8 px more).
const BODY_SCROLLBAR: &str = "[scrollbar-gutter:stable_both-edges] [&::-webkit-scrollbar]:w-2 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full";

#[derive(Clone, PartialEq, Debug)]
enum Load {
    Loading,
    /// The detail request failed: its reason ("network", "invalid-id").
    Failed(&'static str),
    /// The detail (None when Nexus has no such mod) and the files (empty
    /// when only they failed).
    Ready { detail: Option<V2ModDetail>, files: Vec<NexusModFile> },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Section {
    Description,
    Files,
}

fn close() {
    *SELECTED.write() = None;
}

/// The look of a file's install button.
fn install_button_state(this_installing: bool, this_installed: bool, any_installing: bool) -> &'static str {
    if this_installing {
        "bg-slate-200 dark:bg-slate-800 text-slate-400"
    } else if this_installed && !any_installing {
        "bg-emerald-50 dark:bg-emerald-900/30 text-emerald-600 dark:text-emerald-400 border border-emerald-200/60 dark:border-emerald-800/40"
    } else if any_installing {
        "bg-slate-200 dark:bg-slate-800 text-slate-400 cursor-not-allowed"
    } else {
        "text-white bg-[var(--accent-500)] shadow-[0_4px_10px_-2px_rgba(var(--accent-rgb),0.4)]"
    }
}

/// The mod `card` opened from the grid; its details load in. Keyed by the
/// mod, so another mod starts fresh on its description.
#[component]
pub fn NexusModDetailModal(card: V2ModCard) -> Element {
    let t = t();
    let mod_id = card.mod_id;
    use_escape_key(true, close);
    let mut load = use_signal(|| Load::Loading);
    let mut section = use_signal(|| Section::Description);
    let installing_file = use_signal(|| None::<i64>);

    use_hook(move || {
        spawn(async move {
            // Only asks Nexus: quitting doesn't wait for it.
            let (detail, files) = tokio::join!(
                call_untracked(move |c| nexus::get_mod_detail(c, mod_id)),
                call_untracked(move |c| nexus::get_mod_files(c, mod_id)),
            );
            load.set(match detail {
                Err(e) => Load::Failed(fetch_reason(&e)),
                Ok(detail) => Load::Ready { detail, files: files.unwrap_or_default() },
            });
        });
    });

    let install = move |file: NexusModFile| {
        if installing_file.peek().is_some() {
            return;
        }
        let file_id = file.file_id;
        install_file_from_details(
            mod_id,
            file,
            move || set_if_alive(installing_file, Some(file_id)),
            move || set_if_alive(installing_file, None),
        );
    };

    let state = load.read().clone();
    let (detail, files) = match &state {
        Load::Ready { detail, files } => (detail.clone(), files.clone()),
        _ => (None, Vec::new()),
    };
    // What the page shows: the loaded detail, the grid's card until then.
    let shown: &V2ModCard = detail.as_ref().map(|d| &d.card).unwrap_or(&card);
    let banner = match &detail {
        Some(d) => d.banner_url().map(str::to_string),
        None => card_picture(&card).map(str::to_string),
    };
    let author = match &detail {
        Some(d) => d.author_name().or_else(|| d.uploaded_by()),
        None => card.author.as_deref().filter(|a| !a.is_empty()),
    }
    .unwrap_or("—")
    .to_string();
    // HZMM's own page: no install buttons.
    let is_self = match &detail {
        Some(d) => d.is_self(),
        None => card.is_self(),
    };
    let updated = detail.as_ref().map(|d| d.card.updated_at.clone()).filter(|u| !u.is_empty()).map(|u| format_nexus_date(&Value::String(u)));
    let description_html = detail
        .as_ref()
        .and_then(|d| d.description.as_deref())
        .filter(|d| !d.is_empty())
        .map(bbcode_to_html)
        .filter(|html| !html.is_empty());
    let summary = shown.summary.clone().filter(|s| !s.is_empty());

    let receipts = INSTALLED.read();
    let mod_installed = receipts.iter().any(|r| r.mod_id == mod_id);
    // Per file: only the file actually installed lights up.
    let installed_file_ids: Vec<i64> = receipts.iter().filter(|r| r.mod_id == mod_id).filter_map(|r| r.file_id).collect();
    drop(receipts);

    // By category in the page's order, newest first; Deleted and Archived
    // are left out (and not counted).
    let groups = group_files(&files);
    let file_count: usize = groups.values().map(Vec::len).sum();
    let no_files = groups.is_empty();
    let file_sections: Vec<(i64, &'static str, Vec<NexusModFile>)> = FILE_CATEGORY_ORDER
        .iter()
        .filter_map(|&(category, label_key)| {
            let list = groups.get(&category).filter(|l| !l.is_empty())?;
            Some((category, t.get(label_key).unwrap_or_default(), list.iter().map(|f| (*f).clone()).collect()))
        })
        .collect();
    drop(groups);
    let files_label = if file_count > 0 { format!("{} ({file_count})", t.nexusFiles) } else { t.nexusFiles.to_string() };
    let installing = installing_file();
    let current = section();
    let tabs = [(Section::Description, t.nexusDescriptionTab.to_string()), (Section::Files, files_label)];

    rsx! {
        div {
            class: "fixed inset-0 z-[90] flex items-center justify-center p-2 sm:p-4 md:p-6 [-webkit-app-region:no-drag]",
            onclick: move |_| close(),
            div { class: "absolute inset-0 bg-black/30 dark:bg-black/50 backdrop-blur-sm animate-zoom-in duration-300" }
            // As wide as its one column needs (1.x went to 1400 px, a line of
            // the description then running to 200 letters), 900 px tall at most.
            div {
                onclick: move |e| e.stop_propagation(),
                class: "relative w-full max-w-[min(85vw,56rem)] max-h-[92vh] sm:max-h-[88vh] lg:max-h-[min(85vh,900px)] bg-white/95 dark:bg-slate-900/95 backdrop-blur-2xl border border-white/60 dark:border-slate-700/50 rounded-2xl sm:rounded-[2rem] shadow-[0_25px_50px_-12px_rgba(0,0,0,0.15)] dark:shadow-[0_25px_50px_-12px_rgba(0,0,0,0.5)] animate-modal-spring flex flex-col overflow-hidden",

                // The full picture across the top, the title on a gradient;
                // a theme-tinted gradient without one.
                div { class: "relative shrink-0 h-36 sm:h-44 lg:h-52",
                    div { class: "absolute inset-0", style: "background: linear-gradient(135deg, rgba(var(--accent-rgb),0.35), rgba(15,23,42,0.6))" }
                    if let Some(src) = banner {
                        img { src: "{src}", alt: "", "data-hide-broken": "true", class: "absolute inset-0 w-full h-full object-cover" }
                    }
                    div { class: "absolute inset-0 bg-gradient-to-t from-white/95 dark:from-slate-900/95 via-white/55 dark:via-slate-900/55 to-transparent" }
                    button {
                        onclick: move |_| close(),
                        title: t.close,
                        "aria-label": t.close,
                        class: "absolute top-3 right-3 w-9 h-9 rounded-full bg-white/80 dark:bg-slate-800/80 backdrop-blur-xl flex items-center justify-center text-slate-600 dark:text-slate-300 hover:bg-white dark:hover:bg-slate-800 shadow-md active:scale-90 transition-all",
                        Icon { icon: icons::X, class: "w-4 h-4 sm:w-5 sm:h-5" }
                    }
                    div { class: "absolute inset-x-0 px-4 sm:px-6 lg:px-8 bottom-3 sm:bottom-4",
                        div { class: "{COLUMN} flex items-center gap-2 sm:gap-3 flex-wrap",
                            h2 { class: "text-lg sm:text-2xl lg:text-3xl font-black text-slate-900 dark:text-slate-50 leading-tight drop-shadow-sm", "{shown.name}" }
                            if mod_installed {
                                span { class: "shrink-0 flex items-center gap-1 text-[10px] font-black tracking-widest uppercase px-2.5 py-1 rounded-full bg-emerald-500/15 text-emerald-600 dark:text-emerald-400 border border-emerald-500/30",
                                    span { class: "w-1.5 h-1.5 rounded-full bg-emerald-500" }
                                    "{t.nexusInstalledLabel}"
                                }
                            }
                        }
                    }
                }

                div { class: "shrink-0 px-4 sm:px-6 lg:px-8 py-3 border-b border-slate-200/60 dark:border-slate-700/50",
                    div { class: "{COLUMN} flex items-center gap-x-3.5 sm:gap-x-5 gap-y-1.5 flex-wrap text-[13px] sm:text-sm text-slate-500 dark:text-slate-400",
                        span { class: "flex items-center gap-1",
                            Icon { icon: icons::USER, class: "w-3.5 h-3.5" }
                            "{author}"
                        }
                        if !shown.version.is_empty() {
                            span { class: "font-mono", "v{shown.version}" }
                        }
                        span { class: "flex items-center gap-1", title: t.nexusDownloads,
                            Icon { icon: icons::DOWNLOAD, class: "w-3.5 h-3.5" }
                            "{format_count(Some(shown.downloads as f64))}"
                        }
                        span { class: "flex items-center gap-1", title: t.nexusEndorsements,
                            Icon { icon: icons::THUMBS_UP, class: "w-3.5 h-3.5" }
                            "{format_count(Some(shown.endorsements as f64))}"
                        }
                        if let Some(date) = updated {
                            span { class: "flex items-center gap-1",
                                Icon { icon: icons::CALENDAR, class: "w-4 h-4" }
                                "{date}"
                            }
                        }
                        button {
                            onclick: move |_| open_external(format!("https://www.nexusmods.com/humanitz/mods/{mod_id}")),
                            class: "ml-auto flex items-center gap-1 text-blue-600 dark:text-blue-400 hover:underline",
                            Icon { icon: icons::EXTERNAL_LINK, class: "w-3.5 h-3.5" }
                            "{t.nexusVisitPage}"
                        }
                    }
                }

                div { class: "flex-1 overflow-y-auto px-2 sm:px-4 lg:px-6 pb-6 sm:pb-8 lg:pb-12 {BODY_SCROLLBAR}",
                    {match state {
                        Load::Loading => rsx! {
                            div { class: "flex items-center justify-center py-20 text-slate-400",
                                Icon { icon: icons::REFRESH_CW, class: "w-6 h-6 animate-spin" }
                            }
                        },
                        Load::Failed(reason) => rsx! {
                            div { class: "flex flex-col items-center justify-center py-16 text-center",
                                p { class: "text-sm text-slate-500 dark:text-slate-400", "{t.nexusNetworkError}" }
                                p { class: "text-xs text-slate-400 font-mono mt-1", "{reason}" }
                            }
                        },
                        Load::Ready { .. } => rsx! {
                            div { class: "{COLUMN} flex gap-1 mb-5 border-b border-slate-200/60 dark:border-slate-700/50",
                                for (key, label) in tabs {
                                    button {
                                        key: "{key:?}",
                                        onclick: move |_| section.set(key),
                                        class: if current == key { "px-4 py-2.5 text-[13px] font-bold transition-colors text-slate-900 dark:text-slate-100" } else { "px-4 py-2.5 text-[13px] font-bold transition-colors text-slate-400 dark:text-slate-500 hover:text-slate-600 dark:hover:text-slate-300" },
                                        style: if current == key { "border-bottom: 2px solid var(--accent-500); margin-bottom: -1px" },
                                        "{label}"
                                    }
                                }
                            }
                            if current == Section::Description {
                                div { class: "{COLUMN} flex flex-col gap-6",
                                    if let Some(summary) = summary.clone() {
                                        p { class: "text-base leading-[1.7] text-slate-700 dark:text-slate-200 border-l-[3px] border-[var(--accent-500)] pl-4", "{summary}" }
                                    }
                                    // BBCode turned into a safe subset of HTML; its links
                                    // open in the browser (page script).
                                    if let Some(html) = description_html {
                                        div { class: "nexus-description", dangerous_inner_html: "{html}" }
                                    } else {
                                        p { class: "text-sm text-slate-500 dark:text-slate-400",
                                            if summary.is_none() { "{t.nexusNoDescription}" }
                                        }
                                    }
                                }
                            } else {
                                div { class: "{COLUMN} flex flex-col gap-4",
                                    for (category, label, list) in file_sections {
                                        div { key: "{category}",
                                            div { class: "flex items-center gap-2 mb-2",
                                                // Main stands out in amber, with a star.
                                                span { class: if category == 1 { "text-[11px] sm:text-xs font-black tracking-widest uppercase text-amber-500" } else { "text-[11px] sm:text-xs font-black tracking-widest uppercase text-slate-400 dark:text-slate-500" },
                                                    "{label}"
                                                }
                                                if category == 1 {
                                                    Icon { icon: icons::STAR, class: "w-3.5 h-3.5 text-amber-500 fill-amber-500" }
                                                }
                                                div { class: "h-px flex-1 bg-slate-200 dark:bg-slate-700/50" }
                                            }
                                            div { class: "flex flex-col gap-2",
                                                for (idx, file) in list.into_iter().enumerate() {
                                                    FileRow {
                                                        key: "{file.file_id}",
                                                        installed: installed_file_ids.contains(&file.file_id),
                                                        file,
                                                        index: idx,
                                                        is_self,
                                                        installing,
                                                        on_install: install,
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if no_files {
                                        p { class: "text-xs text-slate-400 dark:text-slate-500 italic", "{t.nexusNoFiles}" }
                                    }
                                }
                            }
                        },
                    }}
                }
            }
        }
    }
}

/// One file: name, version, size, date, downloads, description, and its
/// install button.
#[component]
fn FileRow(
    file: NexusModFile,
    index: usize,
    /// HZMM's own page: a muted pill instead of the button (keeps the row aligned).
    is_self: bool,
    installed: bool,
    /// The file being installed from this dialog, if any.
    installing: Option<i64>,
    on_install: EventHandler<NexusModFile>,
) -> Element {
    let t = t();
    let this_installing = installing == Some(file.file_id);
    let state = install_button_state(this_installing, installed, installing.is_some());
    let delay_ms = index * 40;
    let description = file.description.as_deref().map(plain_lines).filter(|d| !d.is_empty());
    rsx! {
        div {
            class: "flex items-center gap-2 sm:gap-3 p-2 sm:p-3 rounded-xl bg-slate-50/80 dark:bg-slate-800/40 border border-slate-200/50 dark:border-slate-700/50 animate-slide-up",
            style: "animation-fill-mode: both; animation-delay: {delay_ms}ms; animation-duration: 380ms;",
            div { class: "flex-1 min-w-0",
                div { class: "flex items-center gap-1.5 sm:gap-2 flex-wrap",
                    span { class: "text-sm sm:text-base font-bold text-slate-800 dark:text-slate-100 truncate", "{file.name}" }
                    if !file.version.is_empty() {
                        span { class: "text-[11px] sm:text-xs font-mono bg-slate-200 dark:bg-slate-700 text-slate-600 dark:text-slate-300 px-1.5 sm:px-2 py-0.5 rounded", "{file.version}" }
                    }
                }
                div { class: "flex items-center gap-x-2.5 sm:gap-x-3 gap-y-0.5 flex-wrap text-xs sm:text-[13px] text-slate-400 dark:text-slate-500 mt-1.5 font-mono",
                    span { "{format_file_size(file.display_size_bytes())}" }
                    span { "{format_nexus_date(&file.uploaded_timestamp)}" }
                    if let Some(downloads) = file.total_downloads {
                        span { class: "flex items-center gap-1", title: t.nexusDownloads,
                            Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-3.5 h-3.5" }
                            "{format_count(Some(downloads as f64))}"
                        }
                    }
                }
                if let Some(description) = description {
                    p { class: "text-[13px] sm:text-sm leading-relaxed text-slate-500 dark:text-slate-400 mt-1.5 whitespace-pre-line break-words", "{description}" }
                }
            }
            if is_self {
                span { class: "shrink-0 flex items-center gap-1 sm:gap-1.5 px-2.5 sm:px-4 py-1.5 sm:py-2 text-[10px] sm:text-[11px] font-bold rounded-full bg-slate-100 dark:bg-slate-800 text-slate-400 dark:text-slate-500 border border-slate-200/60 dark:border-slate-700/60",
                    "{t.nexusSelfModBadge}"
                }
            } else {
                button {
                    onclick: {
                        let file = file.clone();
                        move |_| on_install.call(file.clone())
                    },
                    disabled: installing.is_some(),
                    class: "shrink-0 flex items-center gap-1 sm:gap-1.5 px-2.5 sm:px-4 py-1.5 sm:py-2 text-[11px] sm:text-xs font-bold rounded-full transition-all duration-300 active:scale-95 {state}",
                    if this_installing {
                        Icon { icon: icons::REFRESH_CW, class: "w-3 h-3 animate-spin" }
                        span { class: "hidden sm:inline", " {t.nexusInstalling}" }
                    } else if installed {
                        Icon { icon: icons::CHECK, class: "w-3 h-3" }
                        span { class: "hidden sm:inline", " {t.nexusInstalledLabel}" }
                    } else {
                        Icon { icon: icons::PLAY, class: "w-3 h-3 fill-current" }
                        span { class: "hidden sm:inline", " {t.nexusInstall}" }
                    }
                }
            }
        }
    }
}
