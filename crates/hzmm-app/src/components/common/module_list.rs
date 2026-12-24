//! components/common/ModuleList.jsx: one collapsible list of installed mods
//! (PAK, UE4SS·Lua or UE4SS·C++) with selection, rename, update, rollback,
//! Nexus link, settings, uninstall and the on/off switch on each row.

use crate::components::common::{GlassCard, Toggle, ToggleSize};
use crate::components::mod_icons::{clean_mod_name, display_name, mod_icon, title_or_filename};
use crate::components::tabs::modules::PROCESSED;
use crate::components::{js_string, use_dom_id, Icon};
use crate::hooks::field::use_field;
use crate::hooks::mods::{
    handle_module_click, handle_rename_mod, handle_toggle_enable, handle_toggle_select, handle_uninstall_local_mod, mod_key,
    NEWLY_INSTALLED, NEXUS_API_KEY, SELECTED_MODS,
};
use crate::hooks::nexus_sources::{handle_rollback_mod, strip_disabled, LINKED_MAP, ROLLBACK_MAP};
use crate::hooks::update_checker::{handle_update_mod, update_map_key, MOD_UPDATE_PROGRESS, UPDATE_MAP, UPDATING_MOD_ID};
use crate::icons::{self, IconData};
use crate::state::{t, CONFIG_EDITOR_MOD, LINK_TARGET};
use dioxus::prelude::*;
use hzmm_core::types::{ModType, ScannedMod, Ue4ssSubtype};
use std::collections::HashSet;

/// The list's mods, in the tab's order.
fn list_mods(all: &[ScannedMod], kind: ModType, subtype: Option<Ue4ssSubtype>) -> Vec<ScannedMod> {
    all.iter().filter(|m| m.kind == kind && (subtype.is_none() || m.subtype == subtype)).cloned().collect()
}

/// The filenames from the range anchor to `index` (Shift+click). The anchor
/// is the clicked mod's key, not a row number: a re-sort or new search
/// reorders this same list. None when there is no anchor or it left the list.
fn range_from(list: &[ScannedMod], anchor: Option<&str>, index: usize) -> Option<Vec<String>> {
    let anchor = list.iter().position(|m| Some(mod_key(m)) == anchor)?;
    let (start, end) = (anchor.min(index), anchor.max(index));
    Some(list[start..=end].iter().map(|m| m.filename.clone()).collect())
}

/// The mod's name, with a rename button. A click on the name falls through
/// to the row (details); only the pencil starts editing.
#[component]
fn InlineModName(m: ScannedMod) -> Element {
    let t = t();
    let mut editing = use_signal(|| false);
    let mut value = use_signal(String::new);
    let input_id = use_dom_id();
    let field = use_field();
    let shown = display_name(&m);
    let original = clean_mod_name(title_or_filename(&m));
    let custom = m.custom_name.clone().filter(|n| !n.is_empty());

    let mut save = {
        let id = m.id.clone();
        let original = original.clone();
        let custom = custom.clone();
        move || {
            // Once: Enter saves and the field then goes away (its blur must
            // not save again), Escape cancels.
            if !*editing.peek() {
                return;
            }
            editing.set(false);
            let entered = hzmm_core::js::trim(&value.peek()).to_string();
            if entered.is_empty() || entered == original {
                // Back to the name from the file: clear the player's own.
                if custom.is_some() {
                    handle_rename_mod(id.clone(), String::new());
                }
            } else if Some(&entered) != custom.as_ref() {
                handle_rename_mod(id.clone(), entered);
            }
        }
    };

    if editing() {
        let mut save_on_key = save.clone();
        return rsx! {
            div { class: "flex items-center gap-1.5 min-w-0 flex-1", onclick: move |e| e.stop_propagation(),
                input {
                    id: "{input_id}",
                    r#type: "text",
                    "data-edits": field.edits(),
                    value: "{value}",
                    oninput: move |e| value.set(field.text(&e)),
                    onblur: move |_| save(),
                    onkeydown: move |e| match e.key() {
                        Key::Enter => {
                            e.prevent_default();
                            save_on_key();
                        }
                        Key::Escape => {
                            e.prevent_default();
                            editing.set(false);
                        }
                        _ => {}
                    },
                    class: "text-sm md:text-base font-bold text-slate-800 dark:text-slate-100 bg-white/80 dark:bg-slate-800/80 border border-slate-300 dark:border-slate-600 rounded-md px-2 py-0.5 outline-none focus:border-[var(--accent-400)] focus:ring-1 focus:ring-[var(--accent-400)] w-full min-w-0 transition-colors duration-200",
                    style: "max-width: 280px",
                }
            }
        };
    }

    rsx! {
        div { class: "flex items-center gap-1 min-w-0",
            h4 { class: "text-sm md:text-base font-bold text-slate-800 dark:text-slate-100 truncate leading-tight transition-colors duration-300", "{shown}" }
            button {
                r#type: "button",
                onclick: move |e| {
                    e.stop_propagation();
                    e.prevent_default();
                    value.set(shown.clone());
                    editing.set(true);
                    // Focused with the text selected once the field is there.
                    let id = js_string(&input_id);
                    document::eval(&format!(
                        "for (let i = 0; i < 20; i++) {{ const el = document.getElementById({id}); if (el) {{ el.focus(); el.select(); break; }} await new Promise(requestAnimationFrame); }}"
                    ));
                },
                title: t.renameMod,
                "aria-label": t.renameMod,
                class: "shrink-0 p-1 rounded-full text-slate-400 dark:text-slate-500 opacity-0 group-hover:opacity-80 focus-visible:opacity-100 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-200/70 dark:hover:bg-slate-700/60 transition-[opacity,color,background-color] duration-200",
                Icon { icon: icons::PENCIL, class: "w-3 h-3" }
            }
        }
    }
}

/// One mod's row.
#[component]
fn ModRow(
    m: ScannedMod,
    index: usize,
    kind: ModType,
    subtype: Option<Ue4ssSubtype>,
    anchor: Signal<Option<String>>,
    has_selection: bool,
    has_config: bool,
    in_conflict: bool,
) -> Element {
    let t = t();
    let mut anchor = anchor;
    let key = mod_key(&m).to_string();
    let icon = mod_icon(&m);
    let selected = SELECTED_MODS.read().contains(&m.filename);
    let update = UPDATE_MAP.read().get(&update_map_key(&m.filename)).cloned();
    let updating = *UPDATING_MOD_ID.read();
    let update_busy = update.as_ref().is_some_and(|u| updating == Some(u.mod_id));
    // Updates run one at a time: the other rows' buttons wait.
    let update_locked = !update_busy && updating.is_some();
    let progress = *MOD_UPDATE_PROGRESS.read();
    let has_key = !NEXUS_API_KEY.read().is_empty();
    let is_new = NEWLY_INSTALLED.read().contains(&key);
    let name = display_name(&m);
    let bare = strip_disabled(&m.filename);
    let rollback = ROLLBACK_MAP.read().get(&bare).cloned();
    // Linked mods (installed from Nexus or claimed with the link button) open
    // their Nexus page; the rest offer the link button in the same place.
    let linked = LINKED_MAP.read().get(&bare).copied();

    // Classes, not inline style: Dioxus keeps an inline property that a
    // later style string leaves out (a deselected new row kept its tint).
    let ring = if is_new {
        "ring-2 ring-[color:rgba(var(--accent-rgb),0.6)] animate-[newModPulse_0.8s_ease-out_2]"
    } else if selected {
        "ring-2 ring-[color:rgba(var(--accent-rgb),0.5)]"
    } else {
        ""
    };
    let tint = if selected { "bg-[rgba(var(--accent-rgb),0.04)]!" } else { "" };

    let row_click = {
        let m = m.clone();
        let key = key.clone();
        move |e: MouseEvent| {
            let mods = e.modifiers();
            // Ctrl+click: select this one.
            if mods.ctrl() || mods.meta() {
                e.prevent_default();
                handle_toggle_select(m.filename.clone());
                anchor.set(Some(key.clone()));
                return;
            }
            // Shift+click: the range from the last clicked row.
            if mods.shift() && anchor.peek().is_some() {
                e.prevent_default();
                let list = list_mods(&PROCESSED.peek(), kind, subtype);
                let range = range_from(&list, anchor.peek().as_deref(), index);
                match range {
                    Some(filenames) => SELECTED_MODS.write().extend(filenames),
                    None => {
                        // The anchor is gone (filtered out or removed): start
                        // over from here.
                        handle_toggle_select(m.filename.clone());
                        anchor.set(Some(key.clone()));
                    }
                }
                return;
            }
            handle_module_click(key.clone());
        }
    };
    let check_click = {
        let m = m.clone();
        let key = key.clone();
        move |e: MouseEvent| {
            e.stop_propagation();
            let range = if e.modifiers().shift() {
                range_from(&list_mods(&PROCESSED.peek(), kind, subtype), anchor.peek().as_deref(), index)
            } else {
                None
            };
            match range {
                Some(filenames) => SELECTED_MODS.write().extend(filenames),
                None => handle_toggle_select(m.filename.clone()),
            }
            anchor.set(Some(key.clone()));
        }
    };

    let update_label = if update_busy {
        match progress {
            Some(p) if p < 100 => format!("{p}%"),
            _ => t.updating.to_string(),
        }
    } else if has_key {
        t.updateMod.to_string()
    } else {
        t.viewOnNexus.to_string()
    };
    let version_chip = m.hybrid.unwrap_or(false);

    rsx! {
        div {
            class: "flex flex-col relative animate-slide-up",
            style: "animation-fill-mode: both; animation-delay: {index.min(20) * 25}ms; animation-duration: 350ms;",
            GlassCard {
                onclick: row_click,
                class: "group flex flex-row items-center px-3 py-1.5 md:px-4 md:py-2 gap-3 relative z-10 {ring} {tint}",

                // The type icon doubles as the selection checkbox: hovering the
                // row (or any selection) cross-fades it into a checkbox in
                // place, so nothing in the row moves.
                div { class: "relative w-8 h-8 md:w-9 md:h-9 shrink-0",
                    div { class: if has_selection { "absolute inset-0 transition-[opacity,scale] duration-200 opacity-0 scale-75" } else { "absolute inset-0 transition-[opacity,scale] duration-200 group-hover:opacity-0 group-hover:scale-75" },
                        div {
                            class: "w-full h-full flex items-center justify-center rounded-full bg-gradient-to-br {icon.color} border border-white dark:border-white/10 shadow-sm",
                            class: if !m.enabled { "opacity-50 grayscale" },
                            Icon { icon: icon.icon, class: "w-4 h-4 {icon.icon_color}" }
                        }
                    }
                    button {
                        r#type: "button",
                        onclick: check_click,
                        class: if has_selection { "absolute inset-0 flex items-center justify-center rounded-full hover:bg-slate-200/60 dark:hover:bg-slate-700/50 transition-[opacity,scale,background-color] duration-200 opacity-100" } else { "absolute inset-0 flex items-center justify-center rounded-full hover:bg-slate-200/60 dark:hover:bg-slate-700/50 transition-[opacity,scale,background-color] duration-200 opacity-0 scale-75 group-hover:opacity-100 group-hover:scale-100" },
                        if selected {
                            Icon { icon: icons::CHECK_SQUARE, class: "w-5 h-5", style: "color: var(--accent-500)" }
                        } else {
                            Icon { icon: icons::SQUARE, class: "w-5 h-5 text-slate-400 dark:text-slate-500" }
                        }
                    }
                }

                div { class: if m.enabled { "flex flex-col flex-1 min-w-0 transition-opacity duration-300" } else { "flex flex-col flex-1 min-w-0 transition-opacity duration-300 opacity-60" },
                    div { class: "flex items-center gap-2 min-w-0",
                        InlineModName { m: m.clone() }
                        // The list header already says PAK / Lua / C++: the
                        // chip only shows when it adds something (hybrid).
                        if version_chip {
                            span { class: "shrink-0 text-[11px] font-mono px-2 py-0.5 rounded-full border leading-none transition-colors duration-700 text-orange-600 dark:text-orange-400 bg-orange-50 dark:bg-orange-900/20 border-orange-200 dark:border-orange-800/50", "{t.hybrid}" }
                        }
                        if in_conflict {
                            span { class: "shrink-0 flex items-center gap-1 text-[11px] font-bold px-2 py-0.5 rounded-full bg-amber-100 dark:bg-amber-900/20 text-amber-600 dark:text-amber-400 border border-amber-200 dark:border-amber-800/50", title: t.conflictResource,
                                Icon { icon: icons::ALERT_TRIANGLE, class: "w-3.5 h-3.5" }
                                "{t.conflict}"
                            }
                        }
                        if let Some(u) = update.clone() {
                            span { class: "shrink-0 flex items-center gap-1 text-[11px] font-bold px-2 py-0.5 rounded-full bg-sky-100 dark:bg-sky-900/20 text-sky-600 dark:text-sky-400 border border-sky-200 dark:border-sky-800/50", title: t.updateAvailable,
                                Icon { icon: icons::ARROW_UP_CIRCLE, class: "w-3.5 h-3.5" }
                                match (u.current_version.flatten().filter(|v| !v.is_empty()), u.latest_version.flatten().filter(|v| !v.is_empty())) {
                                    (Some(current), Some(latest)) if current != latest => rsx! { "{current} → {latest}" },
                                    _ => rsx! { "{t.updateAvailable}" },
                                }
                            }
                        }
                    }
                    p { class: "text-[11px] text-slate-500 dark:text-slate-400 truncate font-medium transition-colors duration-700", "{m.filename}" }
                }

                div { class: "flex items-center gap-1 md:gap-1.5 shrink-0",
                    if let Some(u) = update.clone() {
                        button {
                            onclick: move |e| {
                                e.stop_propagation();
                                if !update_busy && !update_locked {
                                    handle_update_mod(u.clone());
                                }
                            },
                            disabled: update_busy || update_locked,
                            class: "relative overflow-hidden flex items-center gap-1 px-2.5 py-1 text-[10px] font-bold rounded-full border transition-all duration-300 active:scale-95 bg-sky-500/10 dark:bg-sky-500/15 text-sky-600 dark:text-sky-400 border-sky-400/40 dark:border-sky-500/30",
                            class: if update_busy { "pointer-events-none" } else if update_locked { "opacity-50 cursor-not-allowed" } else { "hover:bg-sky-500/20 hover:border-sky-500/60 hover:-translate-y-0.5" },
                            title: if has_key { t.updateMod } else { t.viewOnNexus },
                            // The download fills the button left to right; at
                            // 100 % the install is still running (spinner).
                            if update_busy {
                                if let Some(p) = progress {
                                    span { "aria-hidden": "true", class: "absolute inset-y-0 left-0 bg-sky-500/25 dark:bg-sky-400/25 transition-[width] duration-300 ease-out pointer-events-none", style: "width: {p}%" }
                                }
                            }
                            Icon { icon: icons::ARROW_UP_CIRCLE, class: if update_busy { "relative w-3 h-3 animate-spin" } else { "relative w-3 h-3 " } }
                            span { class: "relative hidden sm:inline tabular-nums", "{update_label}" }
                        }
                    }
                    if has_config {
                        button {
                            onclick: {
                                let m = m.clone();
                                move |e: MouseEvent| {
                                    e.stop_propagation();
                                    *CONFIG_EDITOR_MOD.write() = Some(m.clone());
                                }
                            },
                            class: "p-1.5 rounded-full text-slate-400 hover:text-[var(--accent-500)] hover:bg-[rgba(var(--accent-rgb),0.12)] transition-all duration-300 hover:scale-110 active:scale-95",
                            title: t.configEditBtn,
                            "aria-label": t.configEditBtn,
                            Icon { icon: icons::SLIDERS, class: "w-3.5 h-3.5" }
                        }
                    }
                    if let Some(r) = rollback {
                        button {
                            onclick: {
                                let m = m.clone();
                                move |e: MouseEvent| {
                                    e.stop_propagation();
                                    handle_rollback_mod(&m);
                                }
                            },
                            class: "p-1.5 rounded-full text-slate-400 hover:text-amber-500 hover:bg-amber-50 dark:hover:bg-amber-500/20 transition-all duration-300 hover:scale-110 active:scale-95",
                            title: match r.snapshot.version.as_deref().filter(|v| !v.is_empty()) {
                                Some(v) => format!("{} → v{v}", t.rollback),
                                None => t.rollback.to_string(),
                            },
                            Icon { icon: icons::HISTORY, class: "w-3.5 h-3.5" }
                        }
                    }
                    match linked {
                        None => rsx! {
                            button {
                                onclick: {
                                    let m = m.clone();
                                    move |e: MouseEvent| {
                                        e.stop_propagation();
                                        *LINK_TARGET.write() = Some(m.clone());
                                    }
                                },
                                class: "p-1.5 rounded-full text-slate-400 hover:text-orange-500 hover:bg-orange-50 dark:hover:bg-orange-500/20 transition-all duration-300 hover:scale-110 active:scale-95",
                                title: t.linkNexus,
                                "aria-label": t.linkNexus,
                                Icon { icon: icons::LINK2, class: "w-3.5 h-3.5" }
                            }
                        },
                        Some(mod_id) => rsx! {
                            button {
                                onclick: move |e: MouseEvent| {
                                    e.stop_propagation();
                                    crate::shell::open_external(format!("https://www.nexusmods.com/humanitz/mods/{mod_id}"));
                                },
                                class: "p-1.5 rounded-full text-slate-400 hover:text-orange-500 hover:bg-orange-50 dark:hover:bg-orange-500/20 transition-all duration-300 hover:scale-110 active:scale-95",
                                title: t.viewOnNexus,
                                "aria-label": t.viewOnNexus,
                                Icon { icon: icons::EXTERNAL_LINK, class: "w-3.5 h-3.5" }
                            }
                        },
                    }
                    button {
                        onclick: {
                            let filename = m.filename.clone();
                            move |e: MouseEvent| {
                                e.stop_propagation();
                                handle_uninstall_local_mod(filename.clone());
                            }
                        },
                        class: "p-1.5 rounded-full text-slate-400 hover:text-rose-500 hover:bg-rose-50 dark:hover:bg-rose-500/20 transition-all duration-300 hover:scale-110 active:scale-95",
                        title: t.uninstall,
                        Icon { icon: icons::TRASH2, class: "w-3.5 h-3.5" }
                    }
                    Toggle {
                        size: ToggleSize::Sm,
                        checked: m.enabled,
                        on_change: {
                            let filename = m.filename.clone();
                            move |_| handle_toggle_enable(filename.clone())
                        },
                        label: name,
                        class: "ml-1.5",
                    }
                }
            }
        }
    }
}

#[component]
pub fn ModuleList(
    kind: ModType,
    subtype: Option<Ue4ssSubtype>,
    title: &'static str,
    icon: IconData,
    color_class: &'static str,
    config_set: Signal<HashSet<String>>,
    conflict_set: Memo<HashSet<String>>,
) -> Element {
    let mut expanded = use_signal(|| true);
    let anchor = use_signal(|| None::<String>);
    let mods = list_mods(&PROCESSED.read(), kind, subtype);
    if mods.is_empty() {
        return rsx! {};
    }
    let has_selection = !SELECTED_MODS.read().is_empty();
    let open = expanded();
    rsx! {
        div { class: "animate-slide-up",
            div {
                class: "flex items-center gap-2 px-4 cursor-pointer group transition-all duration-300 outline-none focus:outline-none active:outline-none [-webkit-tap-highlight-color:transparent] rounded-full py-1",
                class: if open { "mb-3" } else { "mb-1" },
                onclick: move |_| expanded.toggle(),
                Icon { icon, class: if open { "w-5 h-5 {color_class} dark:opacity-90 transition-transform duration-500" } else { "w-5 h-5 {color_class} dark:opacity-90 transition-transform duration-500 scale-90 opacity-70 rotate-12" } }
                h3 { class: "text-lg font-bold text-slate-700 dark:text-slate-200 tracking-wide transition-colors duration-300 group-hover:text-slate-900 dark:group-hover:text-white", "{title}" }
                span { class: "ml-2 px-2 py-0.5 rounded-full bg-slate-200 dark:bg-slate-800 text-slate-600 dark:text-slate-300 text-xs font-bold transition-colors duration-700 shadow-inner", "{mods.len()}" }
                div { class: "ml-auto p-1 rounded-full bg-transparent group-hover:bg-slate-200/50 dark:group-hover:bg-slate-800/50 transition-all duration-300 group-hover:shadow-sm",
                    Icon { icon: icons::CHEVRON_DOWN, class: if open { "w-5 h-5 text-slate-400 dark:text-slate-500 transition-transform duration-500 ease-out rotate-0" } else { "w-5 h-5 text-slate-400 dark:text-slate-500 transition-transform duration-500 ease-out -rotate-90" } }
                }
            }

            div { class: if open { "grid transition-all duration-500 ease-in-out grid-rows-[1fr] opacity-100" } else { "grid transition-all duration-500 ease-in-out grid-rows-[0fr] opacity-0" },
                div { class: "overflow-hidden flex flex-col gap-2 px-2 py-1",
                    for (index, m) in mods.into_iter().enumerate() {
                        ModRow {
                            key: "{mod_key(&m)}",
                            has_config: config_set.read().contains(&m.filename),
                            in_conflict: conflict_set.read().contains(&m.filename),
                            m,
                            index,
                            kind,
                            subtype,
                            anchor,
                            has_selection,
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(filename: &str) -> ScannedMod {
        ScannedMod {
            id: filename.into(),
            filename: filename.into(),
            title: String::new(),
            enabled: true,
            size: 0,
            modified: String::new(),
            kind: ModType::Pak,
            subtype: None,
            hybrid: None,
            linked_paks: None,
            linked_ue4ss: None,
            path: String::new(),
            custom_name: None,
        }
    }

    #[test]
    fn ranges_follow_the_anchor_mod_not_its_old_row() {
        let list: Vec<ScannedMod> = ["a", "b", "c", "d"].iter().map(|n| named(n)).collect();
        assert_eq!(range_from(&list, Some("b"), 3), Some(vec!["b".into(), "c".into(), "d".into()]));
        assert_eq!(range_from(&list, Some("d"), 1), Some(vec!["b".into(), "c".into(), "d".into()]));
        assert_eq!(range_from(&list, Some("gone"), 1), None);
        assert_eq!(range_from(&list, None, 1), None);
    }
}
