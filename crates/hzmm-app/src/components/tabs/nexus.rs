//! components/tabs/NexusTab.jsx: Nexus Mods in the app — browse by sort or
//! search, open a mod's page, install (Premium) in one click.
//!
//! Validation only tells Premium apart: browsing needs no key, the install
//! buttons do. Only a rejected key or no connection stop the page.

use crate::bridge::{call, call_untracked};
use crate::components::common::{NexusModCard, NexusModCardSkeleton};
use crate::components::modals::nexus_detail::NexusModDetailModal;
use crate::components::modals::nexus_file_select::NexusFileSelectModal;
use crate::components::{js_string, Icon};
use crate::hooks::field::use_field;
use crate::hooks::nexus_browse::{
    self, fetch_reason, Account, ACCOUNT, FILE_PICKER, INSTALLED, INSTALLING_MOD, JUST_INSTALLED, PROGRESS, SELECTED,
};
use crate::i18n::fill;
use crate::icons::{self, IconData};
use crate::shell::open_external;
use crate::state::{set_active_tab, t, Tab, LANG, WINDOW_RESIZES};
use dioxus::core::Task;
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::nexus::{self, Validation};
use hzmm_core::types::V2ModCard;
use std::collections::HashSet;
use std::time::Duration;

/// The sort pills: V2 list sort, icon, label key.
const SEGMENTS: [(&str, IconData, &str); 4] = [
    ("latest_added", icons::SPARKLES, "nexusLatestAdded"),
    ("latest_updated", icons::CLOCK, "nexusLatestUpdated"),
    ("most_downloaded", icons::TRENDING_UP, "nexusMostDownloaded"),
    ("trending", icons::FLAME, "nexusTrending"),
];

/// Typing settles this long before a search goes out.
const SEARCH_DEBOUNCE_MS: u64 = 300;
/// Skeletons stay up through the page's 500 ms width spring, even when the
/// list came from the cache at once: real cards landing mid-spring re-lay
/// the grid every frame.
const BOOTUP_MS: u64 = 550;
const SKEL_COUNT: usize = 12;
/// The skeleton layer fades out while the cards already cascade in under it.
const SKEL_FADE_MS: u64 = 150;

const GRID: &str = "grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-5 gap-4";
const PILL_BUTTON: &str = "flex items-center gap-1.5 px-3.5 py-2 text-xs font-bold rounded-full bg-slate-100/80 dark:bg-slate-800/60 border border-slate-200/50 dark:border-slate-700/50 text-slate-500 dark:text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 active:scale-95 transition-all";

fn segment_id(sort: &str) -> String {
    format!("nexus-seg-{sort}")
}

/// A stop the page can't get past: a rejected key, or no connection.
#[component]
fn GateCard(icon_color: &'static str, title: String, description: String, on_cta: EventHandler<()>, children: Element) -> Element {
    rsx! {
        div { class: "flex flex-col items-center justify-center py-24 text-center px-8 max-w-xl mx-auto",
            div { class: "w-20 h-20 rounded-2xl flex items-center justify-center mb-6 {icon_color} shadow-[0_8px_24px_rgba(0,0,0,0.05)] dark:shadow-[0_8px_24px_rgba(0,0,0,0.3)]",
                Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-10 h-10 text-white" }
            }
            h2 { class: "text-xl font-black tracking-wide text-slate-800 dark:text-slate-100 mb-2", "{title}" }
            p { class: "text-sm text-slate-500 dark:text-slate-400 leading-relaxed mb-6", "{description}" }
            button {
                onclick: move |_| on_cta.call(()),
                class: "flex items-center gap-2 px-5 py-2.5 rounded-full text-white text-sm font-bold transition-all duration-300 active:scale-95 hover:-translate-y-0.5",
                style: "background-color: var(--accent-500); box-shadow: 0 8px 20px rgba(var(--accent-rgb), 0.3);",
                {children}
            }
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Gate {
    Validating,
    Browse,
    KeyInvalid,
    Network(String),
}

/// Runs validate, then the browse page; a rejected key or no connection
/// gets its own stop.
#[component]
pub fn NexusTab() -> Element {
    let t = t();
    // Fresh on every visit, like the React tab's state.
    use_hook(nexus_browse::reset);
    use_drop(nexus_browse::reset);
    let mut gate = use_signal(|| Gate::Validating);
    let mut task = use_signal(|| None::<Task>);
    let mut run_validate = move || {
        gate.set(Gate::Validating);
        if let Some(old) = task.write().take() {
            old.cancel();
        }
        task.set(Some(spawn(async move {
            // Only asks Nexus: quitting doesn't wait for it.
            let (account, next) = match call_untracked(nexus::validate).await {
                Validation::Premium { name, .. } => (Some(Account { premium: true, no_key: false, name }), Gate::Browse),
                Validation::NotPremium { name } => (Some(Account { premium: false, no_key: false, name }), Gate::Browse),
                // Browsing needs no key; installing says so.
                Validation::NoKey => (Some(Account { premium: false, no_key: true, name: None }), Gate::Browse),
                Validation::Invalid { .. } => (None, Gate::KeyInvalid),
                Validation::Network { error } => (None, Gate::Network(error)),
            };
            if let Some(account) = account {
                *ACCOUNT.write() = account;
            }
            gate.set(next);
        })));
    };
    use_hook(move || run_validate());

    match gate() {
        Gate::Validating => rsx! {
            div { class: "flex items-center justify-center py-24",
                Icon { icon: icons::REFRESH_CW, class: "w-6 h-6 animate-spin text-slate-400 dark:text-slate-500" }
            }
        },
        Gate::KeyInvalid => rsx! {
            GateCard {
                icon_color: "bg-gradient-to-br from-red-500 to-rose-600",
                title: t.nexusApiKeyInvalid,
                description: t.nexusApiKeyInvalidDesc,
                on_cta: move |_| set_active_tab(Tab::Settings),
                "{t.nexusGoToSettings}"
            }
        },
        Gate::Network(error) => rsx! {
            GateCard {
                icon_color: "bg-gradient-to-br from-slate-500 to-slate-700",
                title: t.nexusNetworkError,
                description: error,
                on_cta: move |_| run_validate(),
                Icon { icon: icons::REFRESH_CW, class: "w-4 h-4" }
                " {t.retry}"
            }
        },
        Gate::Browse => rsx! {
            BrowseUi {}
        },
    }
}

/// The browse page: sort pills, search, the status line and the grid.
#[component]
fn BrowseUi() -> Element {
    let t = t();
    let account = ACCOUNT.read().clone();
    let mut category = use_signal(|| SEGMENTS[0].0);
    let mut search_query = use_signal(String::new);
    let search_field = use_field();
    let mut debounced = use_signal(String::new);
    let mut search_timer = use_signal(|| None::<Task>);
    // Narrows the loaded list (browse or search) to mods with a Nexus
    // receipt: installed from here, or linked from the Library.
    let mut installed_only = use_signal(|| false);
    let mut mods = use_signal(Vec::<V2ModCard>::new);
    let mut total_count = use_signal(|| 0_i64);
    let mut error = use_signal(|| None::<&'static str>);
    // Bumped by Refresh: loads again though sort and query are unchanged.
    let mut refresh_key = use_signal(|| 0_u64);
    // What the list answers. It is loading while something else is asked for,
    // worked out while drawing: set by the effects below, the frame after a
    // click would draw all the old cards once more, and the one the list
    // comes in on would show neither skeletons nor cards.
    let mut loaded = use_signal(|| None::<(&'static str, String, u64)>);
    let asked = use_memo(move || (category(), debounced(), refresh_key()));
    let loading = use_memo(move || loaded.read().as_ref() != Some(&*asked.read()));
    let mut load_task = use_signal(|| None::<Task>);
    let mut bootup_done = use_signal(|| false);
    let gate_open = use_memo(move || !loading() && bootup_done());
    let mut skel_gone = use_signal(|| false);
    let mut skel_timer = use_signal(|| None::<Task>);
    // The sliding pill under the active sort: left and width in px.
    let mut indicator = use_signal(|| None::<(f64, f64)>);
    let mut measure_task = use_signal(|| None::<Task>);

    use_hook(move || {
        nexus_browse::start_browsing();
        spawn(async move {
            tokio::time::sleep(Duration::from_millis(BOOTUP_MS)).await;
            bootup_done.set(true);
        });
    });

    // By sort, or by keyword while there is one.
    use_effect(move || {
        let ask = asked();
        if let Some(old) = load_task.write().take() {
            old.cancel();
        }
        load_task.set(Some(spawn(async move {
            // Only asks Nexus (the answer is cached in memory): quitting
            // doesn't wait for it.
            let (sort, query) = (ask.0, ask.1.clone());
            let result = if query.is_empty() {
                call_untracked(move |c| nexus::list_mods(c, Some(sort))).await
            } else {
                call_untracked(move |c| nexus::search_mods(c, &query)).await
            };
            match result {
                Ok(page) => {
                    error.set(None);
                    mods.set(page.nodes);
                    total_count.set(page.total_count);
                }
                Err(e) => {
                    error.set(Some(fetch_reason(&e)));
                    mods.set(Vec::new());
                    total_count.set(0);
                }
            }
            loaded.set(Some(ask));
        })));
    });

    // The gate opens: the skeletons fade out (150 ms) over the cards that
    // already stream in, one continuous motion with no empty frame.
    use_effect(move || {
        let open = gate_open();
        if let Some(old) = skel_timer.write().take() {
            old.cancel();
        }
        if open {
            skel_timer.set(Some(spawn(async move {
                tokio::time::sleep(Duration::from_millis(SKEL_FADE_MS + 20)).await;
                skel_gone.set(true);
            })));
        } else if *skel_gone.peek() {
            skel_gone.set(false);
        }
    });

    let in_search_mode = use_memo(move || !debounced.read().is_empty());

    // Measured, so the pill slides between sorts instead of jumping: again
    // when the labels change (language, search mode, the md breakpoint).
    use_effect(move || {
        let active = category();
        let _ = in_search_mode();
        let _ = LANG.read();
        let _ = WINDOW_RESIZES.read();
        if let Some(old) = measure_task.write().take() {
            old.cancel();
        }
        measure_task.set(Some(spawn(async move {
            // After the frame that shows the change; the buttons may still be
            // on their way in.
            let script = format!(
                "await new Promise(requestAnimationFrame); \
                 for (let i = 0; i < 20; i++) {{ \
                   const el = document.getElementById({id}); \
                   if (el && el.offsetWidth) return [el.offsetLeft, el.offsetWidth]; \
                   await new Promise(requestAnimationFrame); \
                 }} return null;",
                id = js_string(&segment_id(active))
            );
            if let Ok(Some(found)) = document::eval(&script).join::<Option<(f64, f64)>>().await {
                if *indicator.peek() != Some(found) {
                    indicator.set(Some(found));
                }
            }
        })));
    });

    let installed_ids = use_memo(move || INSTALLED.read().iter().map(|r| r.mod_id).collect::<HashSet<i64>>());
    // The list holds the whole catalogue (core pages past Nexus's 80 per
    // request), so the filter finds every installed mod.
    let visible = use_memo(move || {
        let all = mods.read();
        if installed_only() {
            let ids = installed_ids.read();
            all.iter().filter(|m| ids.contains(&m.mod_id)).cloned().collect::<Vec<_>>()
        } else {
            all.clone()
        }
    });

    let mut set_query = move |value: String| {
        search_query.set(value.clone());
        if let Some(old) = search_timer.write().take() {
            old.cancel();
        }
        search_timer.set(Some(spawn(async move {
            tokio::time::sleep(Duration::from_millis(SEARCH_DEBOUNCE_MS)).await;
            let query = js::trim(&value).to_string();
            if *debounced.peek() != query {
                debounced.set(query);
            }
        })));
    };

    // Drops the cached page first (awaited, so the reload can't read it).
    let refresh = move |_| {
        let prefix = if debounced.peek().is_empty() { "list" } else { "search" };
        spawn(async move {
            call(move |c| nexus::clear_cache(c, Some(prefix))).await;
            *refresh_key.write() += 1;
        });
    };

    let open_on_web = move |_| {
        let query = search_query.peek().clone();
        let url = if js::trim(&query).is_empty() {
            "https://www.nexusmods.com/humanitz".to_string()
        } else {
            format!("https://www.nexusmods.com/humanitz/mods/?BH=0&keyword={}", js::encode_uri_component(&query))
        };
        open_external(url);
    };

    let loading_now = loading();
    let error_now = if loading_now { None } else { error() };
    let searching = in_search_mode();
    let only_installed = installed_only();
    let gate_open = gate_open();
    let visible_now = visible.read();
    let ids_now = installed_ids.read();
    let installing = *INSTALLING_MOD.read();
    let progress = *PROGRESS.read();
    let just_installed = *JUST_INSTALLED.read();
    let current_sort = category();
    let query_now = debounced();
    let grid_key = format!("grid:{current_sort}:{query_now}:{}", if only_installed { "installed" } else { "all" });
    let skel_key = format!("skel:{current_sort}:{query_now}");
    let refresh_class = if loading_now { format!("{PILL_BUTTON} opacity-50 pointer-events-none") } else { PILL_BUTTON.to_string() };
    // Opacity as a class: the fade, then the layer goes.
    let skel_class = if gate_open { format!("{GRID} opacity-0 pointer-events-none") } else { format!("{GRID} opacity-100") };
    let count_text = if only_installed {
        fill(t.nexusInstalledCount, &[("n", &visible_now.len().to_string())])
    } else if searching {
        fill(t.nexusSearchResults, &[("n", &total_count().to_string())])
    } else {
        fill(t.nexusCountTotal, &[("n", &total_count().to_string())])
    };
    let segments: Vec<(&'static str, IconData, &'static str, &'static str)> = SEGMENTS
        .iter()
        .map(|&(id, icon, key)| {
            let class = if id == current_sort {
                "relative z-10 flex items-center gap-1.5 px-3.5 py-1.5 text-xs font-bold rounded-full transition-colors duration-300 active:scale-95 text-white"
            } else {
                "relative z-10 flex items-center gap-1.5 px-3.5 py-1.5 text-xs font-bold rounded-full transition-colors duration-300 active:scale-95 text-slate-500 dark:text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
            };
            (id, icon, t.get(key).unwrap_or_default(), class)
        })
        .collect();

    rsx! {
        div { class: "flex flex-col gap-4 animate-zoom-in duration-500",
            // Sort pills, search, refresh, search on the website.
            div { class: "flex items-center gap-3 flex-wrap",
                div { class: if searching { "relative flex items-center gap-1 p-1 rounded-full bg-slate-100/80 dark:bg-slate-800/60 border border-slate-200/50 dark:border-slate-700/50 transition-opacity duration-200 opacity-40 pointer-events-none" } else { "relative flex items-center gap-1 p-1 rounded-full bg-slate-100/80 dark:bg-slate-800/60 border border-slate-200/50 dark:border-slate-700/50 transition-opacity duration-200" },
                    // One layer behind the buttons that moves, rather than
                    // each button repainting its own background.
                    if let Some((left, width)) = indicator() {
                        div {
                            "aria-hidden": "true",
                            class: "absolute top-1 bottom-1 rounded-full shadow-sm pointer-events-none transition-all duration-500 ease-[cubic-bezier(0.34,1.56,0.64,1)] bg-[var(--accent-500)]",
                            style: "left: {left}px; width: {width}px;",
                        }
                    }
                    for (id, icon, label, class) in segments {
                        button {
                            key: "{id}",
                            id: segment_id(id),
                            onclick: move |_| {
                                if *category.peek() != id {
                                    category.set(id);
                                }
                            },
                            class,
                            Icon { icon, class: "w-3.5 h-3.5" }
                            span { class: "hidden md:inline", "{label}" }
                        }
                    }
                }

                div { class: "flex-1 min-w-[240px] relative",
                    Icon { icon: icons::SEARCH, class: "absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-slate-400 dark:text-slate-500 pointer-events-none" }
                    input {
                        r#type: "text",
                        "data-edits": search_field.edits(),
                        value: "{search_query}",
                        oninput: move |e| set_query(search_field.text(&e)),
                        placeholder: t.nexusSearchPlaceholderV2,
                        class: "w-full pl-10 pr-10 py-2 text-sm rounded-full bg-white/80 dark:bg-slate-900/80 border border-slate-200/50 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 placeholder-slate-400 dark:placeholder-slate-500 focus:outline-none focus:ring-2 focus:ring-offset-0 transition-all",
                        style: "--tw-ring-color: rgba(var(--accent-rgb), 0.3)",
                    }
                    if !search_query.read().is_empty() {
                        button {
                            onclick: move |_| set_query(String::new()),
                            class: "absolute right-3 top-1/2 -translate-y-1/2 w-5 h-5 rounded-full bg-slate-200 dark:bg-slate-700 text-slate-500 dark:text-slate-400 hover:bg-slate-300 dark:hover:bg-slate-600 flex items-center justify-center transition-colors",
                            title: t.clear,
                            "aria-label": t.clear,
                            Icon { icon: icons::X, class: "w-3 h-3" }
                        }
                    }
                }

                button {
                    onclick: refresh,
                    disabled: loading_now,
                    title: t.nexusRefresh,
                    class: "{refresh_class}",
                    Icon { icon: icons::REFRESH_CW, class: if loading_now { "w-3.5 h-3.5 animate-spin" } else { "w-3.5 h-3.5" } }
                    span { class: "hidden md:block", "{t.nexusRefresh}" }
                }
                button { onclick: open_on_web, title: t.nexusSearchOnWeb, class: PILL_BUTTON,
                    Icon { icon: icons::EXTERNAL_LINK, class: "w-3.5 h-3.5" }
                    span { class: "hidden md:block", "{t.nexusSearchOnWeb}" }
                }
            }

            // The account (no key: to Settings; no Premium: browse only),
            // the count, and the installed-only filter.
            div { class: "flex flex-wrap items-center gap-x-4 gap-y-2 text-xs sm:text-[13px] font-bold tracking-widest uppercase text-slate-400 dark:text-slate-500",
                if account.no_key {
                    button {
                        onclick: move |_| set_active_tab(Tab::Settings),
                        class: "flex items-center gap-1 text-amber-500 hover:text-amber-600 dark:hover:text-amber-400 active:scale-95 [transition:color_200ms,scale_100ms] cursor-pointer",
                        Icon { icon: icons::KEY, class: "w-3.5 h-3.5" }
                        "{t.nexusBrowseOnlyNoKey}"
                    }
                } else if let (true, Some(name)) = (account.premium, account.name.as_deref().filter(|n| !n.is_empty())) {
                    span { class: "flex items-center gap-1",
                        Icon { icon: icons::CROWN, class: "w-3.5 h-3.5 text-amber-500" }
                        "Premium · {name}"
                    }
                } else {
                    span { class: "flex items-center gap-1 text-amber-500",
                        Icon { icon: icons::CROWN, class: "w-3.5 h-3.5" }
                        "{t.nexusPremiumInstallOnly}"
                    }
                }
                if !loading_now && error_now.is_none() {
                    span { "{count_text}" }
                }
                // On the count line: the top bar has no room left at the
                // default 1280 px window.
                button {
                    onclick: move |_| installed_only.toggle(),
                    "aria-pressed": if only_installed { "true" } else { "false" },
                    title: t.nexusInstalledOnly,
                    class: if only_installed { "ml-auto flex items-center gap-1.5 px-3 py-1 rounded-full border text-xs font-bold normal-case tracking-normal active:scale-95 transition-all duration-300 text-white border-transparent bg-[var(--accent-500)] shadow-[0_4px_14px_rgba(var(--accent-rgb),0.3)]" } else { "ml-auto flex items-center gap-1.5 px-3 py-1 rounded-full border text-xs font-bold normal-case tracking-normal active:scale-95 transition-all duration-300 bg-slate-100/80 dark:bg-slate-800/60 border-slate-200/50 dark:border-slate-700/50 text-slate-500 dark:text-slate-400 hover:text-slate-700 dark:hover:text-slate-200" },
                    Icon { icon: icons::PACKAGE_CHECK, class: "w-3.5 h-3.5" }
                    "{t.nexusInstalledOnly}"
                }
            }

            if let Some(reason) = error_now {
                div { class: "flex flex-col items-center justify-center py-24 text-center px-8 animate-slide-up", style: "animation-duration: 400ms",
                    Icon { icon: icons::DOWNLOAD_CLOUD, class: "w-10 h-10 text-slate-400 mb-3" }
                    p { class: "text-sm text-slate-500 dark:text-slate-400", "{t.nexusNetworkError}" }
                    p { class: "text-xs text-slate-400 dark:text-slate-500 mt-1 font-mono", "{reason}" }
                }
            } else if gate_open && visible_now.is_empty() {
                if only_installed {
                    div { class: "flex flex-col items-center justify-center py-24 text-center px-8 text-slate-400 dark:text-slate-500 animate-slide-up", style: "animation-duration: 400ms",
                        Icon { icon: icons::PACKAGE_CHECK, class: "w-10 h-10 mb-3 ambient-loop", style: "animation: emptyBreath 3s ease-in-out infinite" }
                        p { class: "text-sm", "{t.nexusNoInstalled}" }
                        p { class: "text-xs mt-1 max-w-md leading-relaxed", "{t.nexusNoInstalledHint}" }
                    }
                } else {
                    div { class: "flex flex-col items-center justify-center py-24 text-slate-400 dark:text-slate-500 animate-slide-up", style: "animation-duration: 400ms",
                        Icon { icon: icons::SEARCH, class: "w-10 h-10 mb-3 ambient-loop", style: "animation: emptyBreath 3s ease-in-out infinite" }
                        p { class: "text-sm", "{t.nexusNoResults}" }
                    }
                }
            } else {
                // Both layers share one grid cell: the skeletons fade on top
                // while the cards appear in place, and the height always
                // follows the real grid.
                div { style: "display: grid; grid-template-areas: \"stack\";",
                    if gate_open {
                        // Keyed: a new sort, search or filter plays the cascade again.
                        for key in std::iter::once(grid_key) {
                            div { key: "{key}", class: GRID, style: "grid-area: stack; contain: layout style;",
                                for (i, card) in visible_now.iter().enumerate() {
                                    NexusModCard {
                                        key: "{card.mod_id}",
                                        card: card.clone(),
                                        index: i,
                                        installing: installing == Some(card.mod_id),
                                        installing_any: installing.is_some(),
                                        installed: ids_now.contains(&card.mod_id),
                                        self_mod: card.is_self(),
                                        progress: if installing == Some(card.mod_id) { progress } else { None },
                                        succeeded: just_installed == Some(card.mod_id),
                                    }
                                }
                            }
                        }
                    }
                    if !gate_open || !skel_gone() {
                        for key in std::iter::once(skel_key) {
                            div {
                                key: "{key}",
                                class: "{skel_class}",
                                style: "grid-area: stack; contain: layout style; transition: opacity {SKEL_FADE_MS}ms ease-out; will-change: opacity;",
                                for i in 0..SKEL_COUNT {
                                    NexusModCardSkeleton { key: "{i}", index: i }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The tab's dialogs, drawn over everything (React portaled them to the
/// body; inside the page they would move with its entrance transform).
#[component]
pub fn NexusOverlays() -> Element {
    let selected = SELECTED.read().clone();
    let picker_open = FILE_PICKER.read().is_some();
    rsx! {
        if let Some(card) = selected {
            NexusModDetailModal { key: "{card.mod_id}", card }
        }
        if picker_open {
            NexusFileSelectModal {}
        }
    }
}
