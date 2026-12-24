//! components/common/NexusModCard.jsx and NexusModCardSkeleton.jsx: a mod
//! in the Nexus grid, and its loading placeholder.

use crate::components::Icon;
use crate::hooks::nexus_browse::{quick_install, SELECTED};
use crate::icons;
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::types::V2ModCard;
use hzmm_core::ui_logic::format::format_count;

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

/// The grid's thumbnail: the full picture, else the thumbnail.
pub fn card_picture(card: &V2ModCard) -> Option<&str> {
    non_empty(&card.picture_url).or_else(|| non_empty(&card.thumbnail_url))
}

/// The install button's look in each state. The accent and the shadows are
/// classes: a style only some states set would stay behind (Dioxus keeps a
/// style property the next style string leaves out).
fn install_button_state(just_done: bool, installed: bool, installing: bool, installing_any: bool) -> &'static str {
    if just_done {
        "bg-emerald-500 text-white shadow-[0_4px_10px_-2px_rgba(16,185,129,0.5)]"
    } else if installed && !installing {
        "bg-emerald-50 dark:bg-emerald-900/30 text-emerald-600 dark:text-emerald-400 border border-emerald-200/60 dark:border-emerald-800/40"
    } else if installing_any {
        "bg-slate-200 dark:bg-slate-800 text-slate-400 cursor-not-allowed"
    } else {
        "text-white bg-[var(--accent-500)] shadow-[0_4px_10px_-2px_rgba(var(--accent-rgb),0.4)]"
    }
}

/// One mod: picture, name, author, summary, counts and the install button.
/// Cards stream in one after another (25 ms apart, the first 20).
#[component]
pub fn NexusModCard(
    card: V2ModCard,
    index: usize,
    /// This card's quick install runs.
    installing: bool,
    /// Some card's quick install runs: the others wait.
    installing_any: bool,
    /// A Nexus receipt exists for the mod.
    installed: bool,
    /// HZMM's own page: no install button.
    self_mod: bool,
    /// The download's percentage while installing, when known.
    progress: Option<f64>,
    /// The install just succeeded: a short green "Installed".
    succeeded: bool,
) -> Element {
    let t = t();
    let just_done = succeeded;
    let thumb = card_picture(&card).map(str::to_string);
    let author = non_empty(&card.author).unwrap_or("—").to_string();
    let delay_ms = index.min(20) * 25;
    let button_state = install_button_state(just_done, installed, installing, installing_any);
    let label = if just_done {
        t.nexusInstalledToast.to_string()
    } else if installing {
        match progress {
            Some(p) => format!("{}%", js::number_to_string(p)),
            None => t.nexusInstalling.to_string(),
        }
    } else if installed {
        t.nexusInstalledLabel.to_string()
    } else {
        t.nexusInstall.to_string()
    };
    let open = {
        let card = card.clone();
        move |_| *SELECTED.write() = Some(card.clone())
    };
    let install = {
        let card = card.clone();
        move |e: MouseEvent| {
            e.stop_propagation();
            if !installing_any && !just_done {
                quick_install(card.clone());
            }
        }
    };

    rsx! {
        div {
            onclick: open,
            class: "group relative flex flex-col rounded-2xl bg-white/60 dark:bg-slate-900/50 border border-slate-200/50 dark:border-slate-700/50 overflow-hidden cursor-pointer hover:border-slate-300/70 dark:hover:border-slate-600/70 animate-slide-up",
            // Hover transitions only what changes; `contain` keeps a card's
            // reflow and paint from touching its neighbours.
            style: "animation-fill-mode: both; animation-delay: {delay_ms}ms; animation-duration: 350ms; transition: border-color 300ms, background-color 300ms; contain: layout paint;",

            div { class: "relative aspect-[16/9] bg-slate-100 dark:bg-slate-800 overflow-hidden",
                if let Some(src) = thumb {
                    // A picture that fails to load is hidden (page script).
                    img {
                        src: "{src}",
                        alt: "{card.name}",
                        "loading": "lazy",
                        "decoding": "async",
                        "data-hide-broken": "true",
                        class: "w-full h-full object-cover group-hover:scale-[1.03]",
                        style: "transition: transform 500ms, scale 500ms",
                    }
                } else {
                    div { class: "w-full h-full flex items-center justify-center text-slate-300 dark:text-slate-600",
                        span { class: "text-4xl font-black", "?" }
                    }
                }
                if card.adult_content {
                    span { class: "absolute top-2 right-2 px-2 py-0.5 text-[10px] font-black tracking-widest uppercase bg-red-500 text-white rounded-full shadow-md", "18+" }
                }
                if !card.version.is_empty() {
                    span { class: "absolute bottom-2 left-2 px-2 py-0.5 text-[10px] font-mono font-bold bg-black/60 backdrop-blur-sm text-white rounded-full", "v{card.version}" }
                }
            }

            div { class: "flex flex-col gap-2 p-4 flex-1",
                h3 { class: "text-sm font-black text-slate-800 dark:text-slate-100 line-clamp-2 leading-snug", "{card.name}" }
                div { class: "flex items-center gap-1 text-[11px] text-slate-500 dark:text-slate-400",
                    Icon { icon: icons::USER, class: "w-3 h-3" }
                    span { class: "truncate", "{author}" }
                }
                // The clamped summary keeps its own height; the footer's
                // mt-auto pins it to the bottom.
                if let Some(summary) = non_empty(&card.summary) {
                    p { class: "text-xs text-slate-500 dark:text-slate-400 line-clamp-2 leading-relaxed", "{summary}" }
                }

                div { class: "flex items-center justify-between gap-2 pt-2 border-t border-slate-100 dark:border-slate-800/60 mt-auto",
                    div { class: "flex items-center gap-3 text-[11px] text-slate-500 dark:text-slate-400 min-w-0",
                        span { class: "flex items-center gap-1", title: t.nexusDownloads,
                            Icon { icon: icons::DOWNLOAD, class: "w-3 h-3" }
                            "{format_count(Some(card.downloads as f64))}"
                        }
                        span { class: "flex items-center gap-1", title: t.nexusEndorsements,
                            Icon { icon: icons::THUMBS_UP, class: "w-3 h-3" }
                            "{format_count(Some(card.endorsements as f64))}"
                        }
                    }
                    if self_mod {
                        span { class: "shrink-0 flex items-center gap-1.5 px-3 py-1.5 text-[11px] font-bold rounded-full bg-slate-100 dark:bg-slate-800 text-slate-400 dark:text-slate-500 border border-slate-200/60 dark:border-slate-700/60",
                            "{t.nexusSelfModBadge}"
                        }
                    } else {
                        button {
                            onclick: install,
                            disabled: installing_any || just_done,
                            title: if installed { t.nexusInstalledLabel } else { t.nexusInstallLatest },
                            class: "shrink-0 flex items-center gap-1.5 px-3 py-1.5 text-xs font-bold rounded-full active:scale-95 [transition:background-color_300ms,box-shadow_300ms,color_300ms,transform_100ms,scale_100ms] {button_state}",
                            if just_done || (installed && !installing) {
                                Icon { icon: icons::CHECK, class: "w-3 h-3" }
                            } else if installing {
                                Icon { icon: icons::REFRESH_CW, class: "w-3 h-3 animate-spin" }
                            } else {
                                Icon { icon: icons::PLAY, class: "w-3 h-3 fill-current" }
                            }
                            span { class: "hidden sm:inline", "{label}" }
                        }
                    }
                }
            }
        }
    }
}

/// The card's silhouette while the list loads.
#[component]
pub fn NexusModCardSkeleton(index: usize) -> Element {
    let delay_ms = index.min(15) * 35;
    rsx! {
        div {
            class: "relative flex flex-col rounded-2xl bg-white/60 dark:bg-slate-900/50 border border-slate-200/50 dark:border-slate-700/50 overflow-hidden animate-slide-up",
            style: "animation-fill-mode: both; animation-delay: {delay_ms}ms; animation-duration: 420ms; contain: layout paint;",
            div { class: "relative aspect-[16/9] bg-slate-200/70 dark:bg-slate-800/80 overflow-hidden animate-pulse",
                div { class: "absolute inset-0 bg-gradient-to-br from-transparent via-white/10 to-transparent" }
            }
            div { class: "flex flex-col gap-2.5 p-4",
                div { class: "h-4 w-3/4 rounded-md bg-slate-200/70 dark:bg-slate-800/80 animate-pulse" }
                div { class: "h-3 w-1/3 rounded-md bg-slate-200/50 dark:bg-slate-800/60 animate-pulse" }
                div { class: "h-2.5 w-full rounded-md bg-slate-200/40 dark:bg-slate-800/50 animate-pulse mt-1" }
                div { class: "h-2.5 w-5/6 rounded-md bg-slate-200/40 dark:bg-slate-800/50 animate-pulse" }
                div { class: "flex items-center justify-between pt-2 border-t border-slate-100 dark:border-slate-800/60 mt-auto",
                    div { class: "h-3 w-16 rounded-md bg-slate-200/50 dark:bg-slate-800/60 animate-pulse" }
                    div { class: "h-7 w-20 rounded-full bg-slate-200/70 dark:bg-slate-800/80 animate-pulse" }
                }
            }
        }
    }
}
