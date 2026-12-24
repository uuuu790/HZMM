//! components/tabs/ModulesTab.jsx: the library. Search, the type filter, the
//! sort menu, rescan and "update all" in the toolbar; the selection bar; the
//! PAK / UE4SS·Lua / UE4SS·C++ lists.

use crate::components::common::module_list::ModuleList;
use crate::components::common::LiquidGlass;
use crate::components::modals::mod_detail::ModDetailModal;
use crate::components::{use_dom_id, use_outside_mousedown, Icon};
use crate::hooks::field::use_field;
use crate::hooks::game::{handle_rescan, CONFLICTS, RESCANNING};
use crate::hooks::mods::{handle_batch_remove, handle_batch_toggle, ACTIVE_MODULE_ID, FILTER_TYPE, MODULES, NEXUS_API_KEY, SEARCH_QUERY, SELECTED_MODS, SORT_BY};
use crate::hooks::update_checker::{handle_update_all, run_check, UPDATE_ALL_BUSY, UPDATE_ALL_PROGRESS, UPDATE_COUNT};
use crate::i18n::Texts;
use crate::icons;
use crate::state::{t, LANG};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use hzmm_core::types::{ModType, ScannedMod, Ue4ssSubtype};
use std::collections::HashSet;

/// What the list is sorted by, and its label.
const SORT_OPTIONS: [(&str, fn(&Texts) -> &'static str); 5] = [
    ("name", |t| t.sortName),
    ("nameDesc", |t| t.sortNameDesc),
    ("type", |t| t.sortType),
    ("status", |t| t.sortStatus),
    ("newest", |t| t.sortNewest),
];

const FILTERS: [&str; 4] = ["all", "PAK", "UE4SS", "C++"];

/// The open sort menu's place (fixed, under its button): top and right edge
/// distance. The menu is drawn by the app over everything (the React version
/// portaled it to the body), so the whole page is its glass's backdrop.
static SORT_MENU: GlobalSignal<Option<(f64, f64)>> = Signal::global(|| None);
const SORT_BUTTON_ID: &str = "hzmm-sort-button";
const SORT_MENU_ID: &str = "hzmm-sort-menu";

/// `customName || title || filename`: what search and the name sorts use.
fn search_name(m: &ScannedMod) -> &str {
    match m.custom_name.as_deref() {
        Some(name) if !name.is_empty() => name,
        _ if !m.title.is_empty() => &m.title,
        _ => &m.filename,
    }
}

/// `new Date(m.modified)` in ms; None where JS gets NaN. The scan writes
/// toISOString's form, with a sign on a year past 9999 (`+10000-01-01T…`).
fn modified_ms(m: &ScannedMod) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(&m.modified)
        .map(|d| d.timestamp_millis())
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(&m.modified, "%Y-%m-%dT%H:%M:%S%.fZ").map(|d| d.and_utc().timestamp_millis()))
        .ok()
}

/// The mods the lists show: the type filter (`C++` is the UE4SS C++ subset),
/// the search, the sort. A filter matching no list type keeps nothing.
pub fn processed_modules(mods: &[ScannedMod], filter: &str, query: &str, sort: &str) -> Vec<ScannedMod> {
    let query = hzmm_core::js::trim(query).to_lowercase();
    let mut list: Vec<ScannedMod> = mods
        .iter()
        .filter(|m| match filter {
            "C++" => m.kind == ModType::Ue4ss && m.subtype == Some(Ue4ssSubtype::Cpp),
            "all" => true,
            other => m.kind.as_str() == other,
        })
        .filter(|m| query.is_empty() || search_name(m).to_lowercase().contains(&query))
        .cloned()
        .collect();
    match sort {
        "name" => list.sort_by(|a, b| hzmm_core::js::locale_compare(search_name(a), search_name(b))),
        "nameDesc" => list.sort_by(|a, b| hzmm_core::js::locale_compare(search_name(b), search_name(a))),
        "type" => list.sort_by(|a, b| hzmm_core::js::locale_compare(a.kind.as_str(), b.kind.as_str())),
        "status" => list.sort_by_key(|m| !m.enabled),
        // Newest first, a time that can't be read last. A key keeps the order
        // total (a comparison that calls NaN equal to everything is not, and
        // Rust's sort may panic on that).
        "newest" => list.sort_by_cached_key(|m| std::cmp::Reverse(modified_ms(m))),
        _ => {}
    }
    list
}

/// The lists' mods, for the tab, its detail dialog and "select all".
pub static PROCESSED: GlobalMemo<Vec<ScannedMod>> =
    Memo::global(|| processed_modules(&MODULES.read(), &FILTER_TYPE.read(), &SEARCH_QUERY.read(), &SORT_BY.read()));

/// The open mod's details, over everything (the React lists portaled the
/// dialog to the body) while one of the lists shows the mod: they cover PAKs
/// and UE4SS mods with a known subtype. Keyed by filename: a list refresh
/// hands in a new copy without fetching the README again.
#[component]
pub fn ModDetailHost() -> Element {
    let Some(id) = ACTIVE_MODULE_ID.read().clone() else { return rsx! {} };
    let found = PROCESSED.read().iter().find(|m| {
        let key = if m.kind == ModType::Pak { m.id.clone() } else { format!("ue4ss:{}", m.filename) };
        (m.kind == ModType::Pak || m.subtype.is_some()) && key == id
    }).cloned();
    match found {
        Some(m) => rsx! { ModDetailModal { key: "{m.filename}", m } },
        None => rsx! {},
    }
}

/// Rescan, then check Nexus again past the 6 h throttle: the player's way to
/// refresh the update badges.
fn rescan_and_recheck() {
    spawn_forever(async {
        handle_rescan().await;
        run_check(true).await;
    });
}

/// The sort menu, drawn over everything while open.
#[component]
pub fn SortMenu() -> Element {
    let Some((top, right)) = *SORT_MENU.read() else { return rsx! {} };
    let t = t();
    let sort = SORT_BY.read().clone();
    rsx! {
        LiquidGlass {
            id: SORT_MENU_ID,
            radius: 18.0,
            edge: 14.0,
            strength: 26.0,
            blur: 10.0,
            class: "lg-menu fixed min-w-[120px] py-1.5 rounded-[18px] z-[9999] animate-zoom-in overflow-hidden",
            style: "top: {top}px; right: {right}px;",
            for (i, (value, label)) in SORT_OPTIONS.iter().map(|(v, l)| (*v, l(t))).enumerate() {
                button {
                    key: "{value}",
                    onclick: move |_| {
                        *SORT_BY.write() = value.to_string();
                        *SORT_MENU.write() = None;
                    },
                    class: "w-full text-left px-4 py-2 text-[11px] cursor-pointer flex items-center gap-2.5 opacity-0 animate-[langItemIn_0.3s_ease_forwards] transition-colors duration-150",
                    class: if sort == value { "text-[var(--accent-600)] font-bold" } else { "text-[#475569] dark:text-[#cbd5e1] hover:bg-[rgba(255,255,255,0.5)] dark:hover:bg-[rgba(255,255,255,0.06)] font-normal" },
                    style: "animation-delay: {i * 40}ms",
                    if sort == value {
                        span { class: "w-1.5 h-1.5 rounded-full shrink-0", style: "background-color: var(--accent-500)" }
                    }
                    span { style: if sort == value { "margin-left: 0" } else { "margin-left: 14px" }, "{label}" }
                }
            }
        }
    }
}

/// The type filter pills, with the sliding indicator under the current one.
#[component]
fn FilterPills() -> Element {
    let t = t();
    let filter = FILTER_TYPE.read().clone();
    let lang = LANG.read().clone();
    let bar_id = use_dom_id();
    let mut indicator = use_signal(|| (0.0_f64, 0.0_f64));
    // Measured after the labels are on screen (and again for a new language,
    // whose labels have other widths).
    {
        let bar_id = bar_id.clone();
        use_effect(use_reactive!(|filter, lang| {
            let _ = &lang;
            let js = format!(
                "for (let i = 0; i < 20; i++) {{ \
                   const bar = document.getElementById({bar}); \
                   const btn = bar && bar.querySelector('[data-filter=' + JSON.stringify({f}) + ']'); \
                   if (bar && btn) {{ const a = bar.getBoundingClientRect(), b = btn.getBoundingClientRect(); return [b.left - a.left, b.width]; }} \
                   await new Promise(requestAnimationFrame); \
                 }} return null;",
                bar = crate::components::js_string(&bar_id),
                f = crate::components::js_string(&filter),
            );
            spawn(async move {
                if let Ok(Some((left, width))) = document::eval(&js).join::<Option<(f64, f64)>>().await {
                    indicator.set((left, width));
                }
            });
        }));
    }
    let (left, width) = indicator();
    rsx! {
        div { id: "{bar_id}", class: "relative flex items-center bg-white/40 dark:bg-slate-900/40 rounded-full border border-slate-200/60 dark:border-slate-700/60 p-0.5",
            div {
                class: "absolute top-0.5 bottom-0.5 rounded-full shadow-sm transition-all duration-300 ease-[cubic-bezier(0.34,1.56,0.64,1)] pointer-events-none",
                style: "background-color: var(--accent-500); left: {left}px; width: {width}px;",
            }
            for kind in FILTERS {
                button {
                    key: "{kind}",
                    "data-filter": kind,
                    onclick: move |_| *FILTER_TYPE.write() = kind.to_string(),
                    class: "relative z-10 px-3 py-1.5 text-[11px] font-bold rounded-full transition-colors duration-300",
                    class: if filter == kind { "text-white" } else { "text-slate-500 dark:text-slate-400 hover:text-slate-700 dark:hover:text-slate-200" },
                    if kind == "all" { "{t.filterAll}" } else { "{kind}" }
                }
            }
        }
    }
}

#[component]
pub fn ModulesTab() -> Element {
    let t = t();
    let modules_empty = MODULES.read().is_empty();
    let processed = PROCESSED.read().clone();
    let filter = FILTER_TYPE.read().clone();
    let selected_count = SELECTED_MODS.read().len();
    let has_selection = selected_count > 0;
    let rescanning = *RESCANNING.read();
    let update_count = *UPDATE_COUNT.read();
    let update_all_busy = *UPDATE_ALL_BUSY.read();
    let has_key = !NEXUS_API_KEY.read().is_empty();
    let sort = SORT_BY.read().clone();
    let sort_label = SORT_OPTIONS.iter().find(|(v, _)| *v == sort).map(|(_, l)| l(t)).unwrap_or_default();
    let sort_open = SORT_MENU.read().is_some();
    let search_field = use_field();

    // The menu belongs to this tab: gone with it, and closed by a press
    // anywhere but on it or its button.
    use_drop(|| *SORT_MENU.write() = None);
    use_outside_mousedown(&[SORT_BUTTON_ID, SORT_MENU_ID], || {
        if SORT_MENU.peek().is_some() {
            *SORT_MENU.write() = None;
        }
    });

    // Mod filenames named in a resource conflict.
    let conflict_set = use_memo(|| CONFLICTS.read().iter().flatten().flat_map(|c| c.mods.iter().cloned()).collect::<HashSet<String>>());

    // UE4SS mods that ship a settings file the player edits: the row's
    // settings shortcut. PAKs never have one. Asked again only when the
    // UE4SS mods (name or change time) change, not on every refresh.
    let ue4ss_key = use_memo(|| {
        MODULES.read().iter().filter(|m| m.kind == ModType::Ue4ss).map(|m| (m.filename.clone(), m.modified.clone())).collect::<Vec<_>>()
    });
    let mut config_set = use_signal(HashSet::<String>::new);
    let mut config_task = use_signal(|| None::<Task>);
    use_effect(move || {
        let names: Vec<String> = ue4ss_key.read().iter().map(|(name, _)| name.clone()).collect();
        if let Some(task) = config_task.write().take() {
            task.cancel();
        }
        let task = spawn(async move {
            let found = crate::bridge::call(move |c| {
                names
                    .into_iter()
                    .filter(|name| {
                        hzmm_core::mods_config::get_config_files(c, name)
                            .map(|files| files.iter().any(|f| hzmm_core::ui_logic::config_parser::is_user_config_file(&f.name, &f.relative_path)))
                            .unwrap_or(false)
                    })
                    .collect::<HashSet<String>>()
            })
            .await;
            config_set.set(found);
        });
        config_task.set(Some(task));
    });

    let toggle_sort = move |_| {
        if SORT_MENU.peek().is_some() {
            *SORT_MENU.write() = None;
            return;
        }
        spawn(async move {
            let js = format!(
                "const r = document.getElementById({}).getBoundingClientRect(); return [r.top + r.height + 8, window.innerWidth - r.right];",
                crate::components::js_string(SORT_BUTTON_ID)
            );
            if let Ok((top, right)) = document::eval(&js).join::<(f64, f64)>().await {
                *SORT_MENU.write() = Some((top, right));
            }
        });
    };

    let update_all_label = if update_all_busy {
        match *UPDATE_ALL_PROGRESS.read() {
            Some((current, total)) => format!("{} {current}/{total}", t.updating),
            None => t.updating.to_string(),
        }
    } else {
        format!("{} ({update_count})", t.updateAll)
    };

    rsx! {
        div { class: "flex flex-col gap-2 w-full animate-slide-up",
            // The toolbar is always there, so Rescan stays reachable with an
            // empty library (mods dropped into the folder by hand). Above the
            // lists, which paint after it.
            div { class: "relative z-20 flex flex-col gap-2 mb-2 px-2 animate-slide-up", style: "animation-fill-mode: both; animation-delay: 0ms; animation-duration: 500ms;",
                div { class: "flex items-center gap-2 flex-wrap",
                    div { class: "relative flex-1 min-w-[180px]",
                        Icon { icon: icons::SEARCH, class: "absolute left-3.5 top-1/2 -translate-y-1/2 w-4 h-4 text-slate-400 dark:text-slate-500 pointer-events-none" }
                        input {
                            r#type: "text",
                            "data-edits": search_field.edits(),
                            value: "{SEARCH_QUERY}",
                            oninput: move |e| *SEARCH_QUERY.write() = search_field.text(&e),
                            placeholder: t.search,
                            class: "w-full pl-10 pr-4 py-2 text-xs font-medium rounded-full bg-white/50 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-700 dark:text-slate-200 placeholder-slate-400 dark:placeholder-slate-500 focus:outline-none focus:ring-2 transition-all shadow-inner",
                            style: "--tw-ring-color: rgba(var(--accent-rgb), 0.3)",
                        }
                    }

                    FilterPills {}

                    div { class: "relative",
                        button {
                            id: SORT_BUTTON_ID,
                            onclick: toggle_sort,
                            class: "flex items-center gap-1.5 px-3 py-2 text-[11px] font-bold rounded-full bg-white/50 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-600 dark:text-slate-300 hover:border-slate-300 dark:hover:border-slate-600 transition-all duration-200 shadow-inner cursor-pointer",
                            "{sort_label}"
                            Icon { icon: icons::CHEVRON_DOWN, class: if sort_open { "w-3.5 h-3.5 transition-transform duration-300 rotate-180" } else { "w-3.5 h-3.5 transition-transform duration-300 " } }
                        }
                    }

                    button {
                        onclick: move |_| rescan_and_recheck(),
                        disabled: rescanning,
                        class: "flex items-center gap-1.5 px-3 py-2 text-[11px] font-bold rounded-full bg-white/50 dark:bg-slate-950/50 border border-slate-200/80 dark:border-slate-700/80 text-slate-600 dark:text-slate-300 hover:bg-violet-50 dark:hover:bg-violet-900/20 hover:border-violet-300 dark:hover:border-violet-700 hover:text-violet-600 dark:hover:text-violet-400 transition-all duration-200 shadow-inner cursor-pointer",
                        class: if rescanning { "opacity-70 pointer-events-none" },
                        Icon { icon: icons::REFRESH_CW, class: if rescanning { "w-3.5 h-3.5 animate-spin" } else { "w-3.5 h-3.5 " } }
                        if rescanning { "{t.rescanning}" } else { "{t.rescanMods}" }
                    }

                    // Update all: with an API key (without one each card's
                    // button opens the Nexus page) and outdated mods present.
                    if has_key && update_count > 0 {
                        button {
                            onclick: move |_| handle_update_all(),
                            disabled: update_all_busy,
                            class: "flex items-center gap-1.5 px-3 py-2 text-[11px] font-bold rounded-full bg-sky-500/10 dark:bg-sky-500/15 border border-sky-400/40 dark:border-sky-500/30 text-sky-600 dark:text-sky-400 hover:bg-sky-500/20 hover:border-sky-500/60 transition-all duration-200 shadow-inner cursor-pointer",
                            class: if update_all_busy { "opacity-70 pointer-events-none" },
                            Icon { icon: icons::ARROW_UP_CIRCLE, class: if update_all_busy { "w-3.5 h-3.5 animate-spin" } else { "w-3.5 h-3.5 " } }
                            span { class: "tabular-nums", "{update_all_label}" }
                        }
                    }
                }

                // The selection hints only make sense with mods present.
                if !modules_empty && !has_selection {
                    p { class: "text-[10px] text-slate-400 dark:text-slate-500 font-medium px-2", "{t.multiSelectHint}" }
                }
                if has_selection {
                    div { class: "flex items-center gap-1.5 flex-wrap animate-slide-up", style: "animation-duration: 300ms",
                        span { class: "text-[10px] font-bold px-2 py-0.5 rounded-full shadow-inner", style: "background-color: var(--accent-100); color: var(--accent-600)",
                            "{selected_count} {t.selectedCount}"
                        }
                        div { class: "w-px h-4 bg-slate-200 dark:bg-slate-700" }
                        button {
                            onclick: move |_| *SELECTED_MODS.write() = PROCESSED.peek().iter().map(|m| m.filename.clone()).collect(),
                            class: "px-2 py-1 text-[10px] font-bold rounded-full text-slate-600 dark:text-slate-300 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200 active:scale-95",
                            "{t.selectAll}"
                        }
                        div { class: "w-px h-4 bg-slate-200 dark:bg-slate-700" }
                        button { onclick: move |_| handle_batch_toggle(true), class: "flex items-center gap-1 px-2 py-1 text-[10px] font-bold rounded-full text-emerald-600 dark:text-emerald-400 hover:bg-emerald-50 dark:hover:bg-emerald-900/30 transition-all duration-200 active:scale-95",
                            Icon { icon: icons::POWER, class: "w-2.5 h-2.5" }
                            "{t.batchEnable}"
                        }
                        button { onclick: move |_| handle_batch_toggle(false), class: "flex items-center gap-1 px-2 py-1 text-[10px] font-bold rounded-full text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200 active:scale-95",
                            Icon { icon: icons::POWER, class: "w-2.5 h-2.5" }
                            "{t.batchDisable}"
                        }
                        button { onclick: move |_| handle_batch_remove(), class: "flex items-center gap-1 px-2 py-1 text-[10px] font-bold rounded-full text-rose-500 dark:text-rose-400 hover:bg-rose-50 dark:hover:bg-rose-900/30 transition-all duration-200 active:scale-95",
                            Icon { icon: icons::TRASH2, class: "w-2.5 h-2.5" }
                            "{t.batchDelete}"
                        }
                        div { class: "w-px h-4 bg-slate-200 dark:bg-slate-700" }
                        button { onclick: move |_| SELECTED_MODS.write().clear(), class: "p-1 rounded-full text-slate-400 hover:text-slate-600 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200 active:scale-95",
                            Icon { icon: icons::X, class: "w-3 h-3" }
                        }
                    }
                }
            }

            if modules_empty {
                // Nothing installed yet.
                div { class: "flex flex-col items-center justify-center min-h-[40vh] text-slate-400 dark:text-slate-500 gap-3",
                    div { class: "relative",
                        div { class: "absolute inset-0 rounded-full ambient-loop", style: "background-color: rgba(var(--accent-rgb), 0.1); animation: emptyBreath 3s ease-in-out infinite;" }
                        Icon { icon: icons::PACKAGE, class: "relative w-14 h-14 opacity-40 ambient-loop", style: "animation: emptyBreath 3s ease-in-out infinite" }
                    }
                    h3 { class: "text-lg font-bold animate-slide-up", style: "animation-delay: 100ms", "{t.noMods}" }
                    p { class: "text-sm animate-slide-up", style: "animation-delay: 200ms", "{t.noModsDesc}" }
                }
            } else if processed.is_empty() {
                // The search or filter matched nothing.
                div { class: "flex flex-col items-center justify-center py-12 text-slate-400 dark:text-slate-500 animate-slide-up", style: "animation-duration: 500ms",
                    Icon { icon: icons::SEARCH, class: "w-10 h-10 mb-3 opacity-40 ambient-loop", style: "animation: emptyBreath 3s ease-in-out infinite" }
                    p { class: "text-sm font-bold", "{t.noMods}" }
                }
            } else {
                // PAK / UE4SS·Lua / UE4SS·C++ side by side; a list with no
                // mods of its kind shows nothing.
                if filter == "all" || filter == "PAK" {
                    ModuleList { kind: ModType::Pak, subtype: None, title: t.pakTitle, icon: icons::PACKAGE, color_class: "text-indigo-600 dark:text-indigo-400", config_set, conflict_set }
                }
                if filter == "all" || filter == "UE4SS" {
                    ModuleList { kind: ModType::Ue4ss, subtype: Some(Ue4ssSubtype::Lua), title: t.ue4ssLuaTitle, icon: icons::PUZZLE, color_class: "text-emerald-600 dark:text-emerald-400", config_set, conflict_set }
                }
                if filter == "all" || filter == "UE4SS" || filter == "C++" {
                    ModuleList { kind: ModType::Ue4ss, subtype: Some(Ue4ssSubtype::Cpp), title: t.ue4ssCppTitle, icon: icons::BINARY, color_class: "text-amber-600 dark:text-amber-400", config_set, conflict_set }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanned(id: &str, title: &str, kind: ModType, subtype: Option<Ue4ssSubtype>, enabled: bool, modified: &str) -> ScannedMod {
        ScannedMod {
            id: id.into(),
            filename: id.into(),
            title: title.into(),
            enabled,
            size: 0,
            modified: modified.into(),
            kind,
            subtype,
            hybrid: None,
            linked_paks: None,
            linked_ue4ss: None,
            path: String::new(),
            custom_name: None,
        }
    }

    fn ids(list: &[ScannedMod]) -> Vec<&str> {
        list.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn filters_searches_and_sorts_like_the_tab() {
        let mods = vec![
            scanned("b.pak", "Beta", ModType::Pak, None, false, "2026-01-02T00:00:00.000Z"),
            scanned("a.pak", "alpha", ModType::Pak, None, true, "2026-01-03T00:00:00.000Z"),
            scanned("lua", "Lua Thing", ModType::Ue4ss, Some(Ue4ssSubtype::Lua), true, "2026-01-01T00:00:00.000Z"),
            scanned("cpp", "Cpp Thing", ModType::Ue4ss, Some(Ue4ssSubtype::Cpp), false, "bad date"),
        ];
        assert_eq!(ids(&processed_modules(&mods, "all", "", "name")), ["a.pak", "b.pak", "cpp", "lua"]);
        assert_eq!(ids(&processed_modules(&mods, "all", "", "nameDesc")), ["lua", "cpp", "b.pak", "a.pak"]);
        assert_eq!(ids(&processed_modules(&mods, "C++", "", "name")), ["cpp"]);
        assert_eq!(ids(&processed_modules(&mods, "UE4SS", "", "name")), ["cpp", "lua"]);
        assert_eq!(ids(&processed_modules(&mods, "all", "  THING ", "name")), ["cpp", "lua"]);
        assert_eq!(ids(&processed_modules(&mods, "all", "", "status")), ["a.pak", "lua", "b.pak", "cpp"]);
        assert_eq!(ids(&processed_modules(&mods, "PAK", "", "newest")), ["a.pak", "b.pak"]);
        let mut renamed = mods.clone();
        renamed[0].custom_name = Some("Zulu".into());
        assert_eq!(ids(&processed_modules(&renamed, "PAK", "", "name")), ["a.pak", "b.pak"]);
        assert_eq!(ids(&processed_modules(&renamed, "PAK", "zul", "name")), ["b.pak"]);
        assert_eq!(ids(&processed_modules(&mods, "all", "", "newest")), ["a.pak", "b.pak", "lua", "cpp"]);
    }

    #[test]
    fn newest_reads_every_time_the_scan_writes_and_puts_an_unreadable_one_last() {
        // More than 20: from there on Rust's sort may panic on an order that
        // isn't total.
        let mut mods: Vec<ScannedMod> =
            (1..=20).map(|d| scanned(&format!("d{d:02}"), "x", ModType::Pak, None, true, &format!("2026-01-{d:02}T00:00:00.000Z"))).collect();
        mods.insert(9, scanned("bad", "x", ModType::Pak, None, true, "bad date"));
        mods.push(scanned("far", "x", ModType::Pak, None, true, "+10000-01-01T00:00:00.000Z"));
        let mut want = vec!["far".to_string()];
        want.extend((1..=20).rev().map(|d| format!("d{d:02}")));
        want.push("bad".into());
        assert_eq!(ids(&processed_modules(&mods, "all", "", "newest")), want);
    }

    #[test]
    fn names_sort_in_the_display_language_where_windows_has_icu() {
        // Chromium's application locale for the machine's display languages
        // picks the rules here (this crate's tests don't get core's fixed
        // test locale).
        let Some(collator) = hzmm_core::collator::display_language() else { return };
        // Every locale sorts an accented letter with its letter: "café"
        // comes before "cafz", where the root model would put it after z.
        // Whether it comes before "cafe" is the locale's own call (Chinese
        // puts the accented one first), so that order comes from the collator.
        let mods = vec![
            scanned("z", "cafz", ModType::Pak, None, true, ""),
            scanned("e", "café", ModType::Pak, None, true, ""),
            scanned("c", "cafe", ModType::Pak, None, true, ""),
        ];
        let accent_first = collator.lock().unwrap().compare("café", "cafe") == std::cmp::Ordering::Less;
        let (first, second) = if accent_first { ("e", "c") } else { ("c", "e") };
        assert_eq!(ids(&processed_modules(&mods, "all", "", "name")), [first, second, "z"]);
        assert_eq!(ids(&processed_modules(&mods, "all", "", "nameDesc")), ["z", second, first]);
    }
}
