//! components/tabs/ProfilesTab.jsx: saved sets of enabled mods (create,
//! apply, export, import, delete), each opening to the mods it holds.

use crate::components::common::GlassCard;
use crate::components::mod_icons::clean_mod_name;
use crate::components::Icon;
use crate::hooks::field::use_field;
use crate::hooks::mods::MODULES;
use crate::hooks::profiles::{
    handle_apply_profile, handle_create_profile, handle_delete_profile, handle_export_profile, handle_import_profile, profile_id,
    ACTIVE_PROFILE_ID, APPLYING_PROFILE_ID, NEW_PROFILE_NAME, PROFILES,
};
use crate::i18n::fill;
use crate::icons::{self, IconData};
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::types::{ModType, ScannedMod};
use hzmm_core::ui_logic::profiles::normalize_filename;
use serde_json::Value;
use std::collections::HashMap;

/// A profile field as the page shows it: text and numbers as they are,
/// anything else (missing, null) as nothing.
fn field_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(_) => hzmm_core::js::value_to_string(v),
        _ => String::new(),
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct ProfileMod {
    pub filename: String,
    pub name: String,
}

/// One kind of mod in an opened profile.
#[derive(Clone, PartialEq, Debug)]
pub struct ProfileGroup {
    pub label: &'static str,
    pub icon: IconData,
    pub mods: Vec<ProfileMod>,
    pub dot: &'static str,
    pub icon_color: &'static str,
}

/// A profile's mods by kind (UE4SS, PAK, then the ones not installed here),
/// named as the library names them. Matched on the enabled-form name
/// profiles store, so a PAK that is `.disabled` on disk still resolves.
pub fn profile_groups(enabled: &[String], installed: &HashMap<String, ScannedMod>) -> [Vec<ProfileMod>; 3] {
    let (mut ue4ss, mut pak, mut other) = (Vec::new(), Vec::new(), Vec::new());
    for filename in enabled {
        let found = installed.get(&normalize_filename(filename));
        let name = match found {
            Some(m) if m.custom_name.as_deref().is_some_and(|n| !n.is_empty()) => m.custom_name.clone().unwrap_or_default(),
            Some(m) if !m.title.is_empty() => clean_mod_name(&m.title),
            _ => clean_mod_name(filename),
        };
        let entry = ProfileMod { filename: filename.clone(), name };
        match found.map(|m| m.kind) {
            Some(ModType::Pak) => pak.push(entry),
            Some(ModType::Ue4ss) => ue4ss.push(entry),
            None => other.push(entry),
        }
    }
    [ue4ss, pak, other]
}

#[component]
pub fn ProfilesTab() -> Element {
    let t = t();
    let expanded = use_signal(|| None::<String>);
    let (enabled_now, installed) = {
        let modules = MODULES.read();
        let installed: HashMap<String, ScannedMod> = modules.iter().map(|m| (normalize_filename(&m.filename), m.clone())).collect();
        (modules.iter().filter(|m| m.enabled).count(), installed)
    };
    let profiles = PROFILES.read().clone();
    let active = ACTIVE_PROFILE_ID.read().clone();
    let applying = APPLYING_PROFILE_ID.read().clone();
    let new_name = NEW_PROFILE_NAME.read().clone();
    let name_field = use_field();
    let count = profiles.len().to_string();

    rsx! {
        div { class: "flex flex-col gap-4 w-full animate-slide-up duration-500",
            // The page header already names this tab, so this row only carries
            // the count and the import action.
            div { class: "flex items-center gap-3 px-4",
                span { class: "text-xs font-bold text-slate-500 dark:text-slate-400 transition-colors duration-700", "{fill(t.profileCount, &[(\"n\", count.as_str())])}" }
                button {
                    onclick: move |_| handle_import_profile(),
                    class: "ml-auto flex items-center gap-1.5 px-3.5 py-2 text-xs font-bold rounded-full border border-slate-200/80 dark:border-slate-700/70 text-slate-600 dark:text-slate-300 bg-white/60 dark:bg-slate-900/40 hover:bg-white dark:hover:bg-slate-800/70 hover:border-slate-300 dark:hover:border-slate-600 transition-all duration-300 active:scale-95 shadow-sm",
                    Icon { icon: icons::DOWNLOAD, class: "w-3.5 h-3.5" }
                    "{t.importProfile}"
                }
            }

            // Create new profile
            div { class: "px-2",
                GlassCard { is_pill: false, class: "flex flex-col sm:flex-row items-stretch sm:items-center gap-3 px-5 py-4 md:px-6 md:py-5",
                    div { class: "flex items-center gap-3 flex-1 min-w-0",
                        div { class: "p-2.5 rounded-full shadow-inner shrink-0", style: "background-color: rgba(var(--accent-rgb), 0.1); color: var(--accent-500);",
                            Icon { icon: icons::PLUS, class: "w-5 h-5" }
                        }
                        div { class: "flex flex-col flex-1 min-w-0",
                            h4 { class: "text-sm font-bold text-slate-800 dark:text-slate-100 transition-colors duration-700", "{t.saveAsProfile}" }
                            p { class: "text-[11px] text-slate-500 dark:text-slate-400 font-medium transition-colors duration-700", "{t.currentConfig}: {enabled_now} {t.profileModCount}" }
                        }
                    }
                    div { class: "flex items-center gap-2 bg-slate-100/50 dark:bg-slate-950/40 p-1.5 rounded-full border border-slate-200/50 dark:border-slate-800/50 shadow-inner transition-colors duration-500",
                        input {
                            r#type: "text",
                            "data-edits": name_field.edits(),
                            value: "{new_name}",
                            oninput: move |e| *NEW_PROFILE_NAME.write() = name_field.text(&e),
                            onkeydown: move |e| {
                                if e.key() == Key::Enter {
                                    handle_create_profile();
                                }
                            },
                            placeholder: t.profilePlaceholder,
                            class: "w-full sm:w-40 lg:w-52 px-4 py-2 text-xs rounded-full bg-transparent text-slate-700 dark:text-slate-200 placeholder-slate-400 dark:placeholder-slate-500 focus:outline-none transition-all font-medium focus:bg-white/50 dark:focus:bg-slate-900/50",
                        }
                        button {
                            onclick: move |_| handle_create_profile(),
                            disabled: hzmm_core::js::trim(&new_name).is_empty(),
                            class: "px-4 py-2 text-xs font-bold rounded-full text-white transition-all duration-300 active:scale-95 shadow-sm disabled:opacity-40 disabled:cursor-not-allowed whitespace-nowrap bg-[var(--accent-500)] enabled:hover:bg-[var(--accent-600)] enabled:hover:shadow-[0_10px_15px_-3px_rgba(var(--accent-rgb),0.3)]",
                            "{t.newProfile}"
                        }
                    }
                }
            }

            // Profile list
            if profiles.is_empty() {
                div { class: "flex flex-col items-center justify-center py-16 text-center",
                    div { class: "p-5 rounded-full bg-slate-100 dark:bg-slate-800 text-slate-400 dark:text-slate-500 mb-4",
                        Icon { icon: icons::SAVE, class: "w-10 h-10" }
                    }
                    h4 { class: "text-lg font-bold text-slate-500 dark:text-slate-400 mb-1", "{t.noProfiles}" }
                    p { class: "text-sm text-slate-400 dark:text-slate-500", "{t.createFirstProfile}" }
                }
            } else {
                div { class: "flex flex-col gap-3 px-2",
                    // Not a `for` with a block in it: the key would sit one template
                    // too deep, and removing a profile would redo every one below it.
                    {
                        profiles.into_iter().enumerate().map(|(index, profile)| {
                            let id = profile_id(&profile);
                            let enabled: Vec<String> = profile["enabledModFilenames"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                            let [ue4ss, pak, other] = profile_groups(&enabled, &installed);
                            let groups: Vec<ProfileGroup> = [
                                ProfileGroup { label: t.profileGroupUe4ss, icon: icons::PUZZLE, mods: ue4ss, dot: "#34d399", icon_color: "#10b981" },
                                ProfileGroup { label: t.profileGroupPak, icon: icons::BOX, mods: pak, dot: "#818cf8", icon_color: "#6366f1" },
                                ProfileGroup { label: t.profileGroupOther, icon: icons::BOX, mods: other, dot: "#94a3b8", icon_color: "#64748b" },
                            ]
                            .into_iter()
                            .filter(|g| !g.mods.is_empty())
                            .collect();
                            rsx! {
                                ProfileCard {
                                    key: "{id}",
                                    index,
                                    active: active.as_deref() == Some(id.as_str()),
                                    applying: applying.clone(),
                                    profile,
                                    groups,
                                    expanded,
                                }
                            }
                        })
                    }
                }
            }
        }
    }
}

/// One profile: name, count and date, apply / export / delete; a click opens
/// the mods it holds.
#[component]
fn ProfileCard(index: usize, profile: Value, active: bool, applying: Option<String>, groups: Vec<ProfileGroup>, expanded: Signal<Option<String>>) -> Element {
    let t = t();
    let id = profile_id(&profile);
    let is_expanded = expanded.read().as_deref() == Some(id.as_str());
    let enabled_count = profile["enabledModFilenames"].as_array().map_or(0, Vec::len);
    let name = field_text(&profile["name"]);
    let created = field_text(&profile["createdAt"]);
    let busy = applying.as_deref() == Some(id.as_str());
    let apply_class = format!(
        "flex-1 sm:flex-none flex items-center justify-center gap-1.5 px-4 py-2 text-xs font-bold rounded-full transition-all duration-300 active:scale-95 {} {}",
        if active {
            "text-white bg-[var(--accent-500)] shadow-[0_4px_6px_-1px_rgba(var(--accent-rgb),0.3)]"
        } else {
            "shadow-sm bg-slate-800 dark:bg-slate-700 text-white enabled:hover:bg-[var(--accent-500)] enabled:hover:shadow-[0_10px_15px_-3px_rgba(var(--accent-rgb),0.3)]"
        },
        if busy { "opacity-80 pointer-events-none" } else { "" }
    );
    let (toggle_id, apply_id, export_id, delete_id) = (id.clone(), id.clone(), id.clone(), id);
    rsx! {
        div {
            class: "animate-slide-up",
            style: "animation-fill-mode: both; animation-delay: {index.min(20) * 25}ms; animation-duration: 350ms;",
            GlassCard {
                is_pill: false,
                class: if active { "group flex flex-col px-4 py-3 md:px-5 md:py-3.5 relative ring-2 ring-[color:rgba(var(--accent-rgb),0.5)] bg-white/80 dark:bg-slate-800/80 shadow-[0_8px_24px_rgba(0,0,0,0.08)]" } else { "group flex flex-col px-4 py-3 md:px-5 md:py-3.5 relative " },
                div {
                    class: "flex flex-col sm:flex-row items-start sm:items-center gap-3 cursor-pointer",
                    onclick: move |_| {
                        let open = expanded.peek().as_deref() == Some(toggle_id.as_str());
                        expanded.set(if open { None } else { Some(toggle_id.clone()) });
                    },
                    div {
                        class: if active { "p-2.5 rounded-full shrink-0 transition-all duration-500 shadow-sm group-hover:scale-110" } else { "p-2.5 rounded-full shrink-0 transition-all duration-500 shadow-sm bg-slate-100 dark:bg-slate-800 text-slate-400 dark:text-slate-500 group-hover:scale-110" },
                        style: if active { "background-color: var(--accent-100); color: var(--accent-500);" },
                        Icon { icon: icons::SAVE, class: "w-5 h-5" }
                    }
                    div { class: "flex flex-col flex-1 min-w-0",
                        div { class: "flex items-center gap-2 mb-0.5",
                            h4 { class: "text-sm md:text-base font-bold text-slate-800 dark:text-slate-100 truncate leading-tight transition-colors duration-700", "{name}" }
                            if active {
                                span {
                                    class: "flex items-center gap-1 text-[9px] font-bold px-2 py-0.5 rounded-full border",
                                    style: "background-color: var(--accent-100); color: var(--accent-600); border-color: rgba(var(--accent-rgb), 0.2);",
                                    Icon { icon: icons::CHECK_CIRCLE, class: "w-2.5 h-2.5" }
                                    "{t.activeProfile}"
                                }
                            }
                            Icon { icon: icons::CHEVRON_DOWN, class: if is_expanded { "w-4 h-4 text-slate-400 transition-transform duration-300 rotate-180" } else { "w-4 h-4 text-slate-400 transition-transform duration-300 " } }
                        }
                        p { class: "text-[11px] text-slate-500 dark:text-slate-400 font-medium transition-colors duration-700", "{enabled_count} {t.profileModCount} · {created}" }
                    }
                    div { class: "flex items-center gap-2 shrink-0 w-full sm:w-auto",
                        button {
                            onclick: move |e| {
                                e.stop_propagation();
                                handle_apply_profile(apply_id.clone());
                            },
                            disabled: applying.is_some(),
                            class: "{apply_class}",
                            if busy {
                                Icon { icon: icons::REFRESH_CW, class: "w-3 h-3 animate-spin" }
                            } else {
                                Icon { icon: icons::PLAY, class: "w-3 h-3 fill-white" }
                            }
                            "{t.applyProfile}"
                        }
                        button {
                            onclick: move |e| {
                                e.stop_propagation();
                                handle_export_profile(export_id.clone());
                            },
                            title: t.exportProfile,
                            class: "p-2 rounded-full text-slate-400 hover:text-[var(--accent-500)] hover:bg-slate-100 dark:hover:bg-slate-700/50 transition-all duration-300 hover:scale-110 active:scale-95",
                            Icon { icon: icons::UPLOAD, class: "w-4 h-4" }
                        }
                        button {
                            onclick: move |e| {
                                e.stop_propagation();
                                handle_delete_profile(delete_id.clone());
                            },
                            class: "p-2 rounded-full text-slate-400 hover:text-rose-500 hover:bg-rose-50 dark:hover:bg-rose-500/20 transition-all duration-300 hover:scale-110 active:scale-95",
                            Icon { icon: icons::TRASH2, class: "w-4 h-4" }
                        }
                    }
                }

                if !groups.is_empty() {
                    div {
                        class: "grid transition-[grid-template-rows] duration-300 ease-in-out",
                        style: if is_expanded { "grid-template-rows: 1fr" } else { "grid-template-rows: 0fr" },
                        div { class: "overflow-hidden min-h-0",
                            div { class: if is_expanded { "flex flex-col gap-3 border-t border-slate-200/60 dark:border-slate-700/60 pt-3 mt-1" } else { "flex flex-col gap-3 " },
                                for group in groups {
                                    div { key: "{group.label}",
                                        div { class: "flex items-center gap-2 mb-2 px-1",
                                            Icon { icon: group.icon, class: "w-3.5 h-3.5", style: "color: {group.icon_color}" }
                                            span { class: "text-[11px] font-bold text-slate-500 dark:text-slate-400 uppercase tracking-wider", "{group.label}" }
                                            span { class: "text-[10px] font-bold px-1.5 py-0.5 rounded-full bg-slate-100 dark:bg-slate-800 text-slate-500 dark:text-slate-400", "{group.mods.len()}" }
                                        }
                                        div { class: "grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-1 px-1",
                                            for m in group.mods {
                                                div { key: "{m.filename}", class: "flex items-center gap-2 px-3 py-1.5 rounded-lg bg-slate-50/80 dark:bg-slate-800/50 transition-colors duration-200",
                                                    div { class: "w-1.5 h-1.5 rounded-full shrink-0", style: "background-color: {group.dot}" }
                                                    span { class: "text-xs text-slate-700 dark:text-slate-300 font-medium truncate", title: "{m.filename}", "{m.name}" }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanned(filename: &str, title: &str, kind: ModType, custom: Option<&str>) -> ScannedMod {
        ScannedMod {
            id: filename.into(),
            filename: filename.into(),
            title: title.into(),
            enabled: true,
            size: 0,
            modified: String::new(),
            kind,
            subtype: None,
            hybrid: None,
            linked_paks: None,
            linked_ue4ss: None,
            path: String::new(),
            custom_name: custom.map(str::to_string),
        }
    }

    #[test]
    fn mods_group_by_kind_and_keep_library_names() {
        let mods = [
            scanned("Loot_P.pak.disabled", "", ModType::Pak, None),
            scanned("CoolLua", "Cool Lua", ModType::Ue4ss, Some("")),
            scanned("Named_P.pak", "", ModType::Pak, Some("My Name")),
        ];
        let installed: HashMap<String, ScannedMod> = mods.iter().map(|m| (normalize_filename(&m.filename), m.clone())).collect();
        let wanted = ["Loot_P.pak", "CoolLua", "Named_P.pak", "Gone_P.pak"].map(String::from);
        let [ue4ss, pak, other] = profile_groups(&wanted, &installed);
        assert_eq!(ue4ss, vec![ProfileMod { filename: "CoolLua".into(), name: "Cool Lua".into() }]);
        assert_eq!(
            pak,
            vec![ProfileMod { filename: "Loot_P.pak".into(), name: "Loot".into() }, ProfileMod { filename: "Named_P.pak".into(), name: "My Name".into() }]
        );
        assert_eq!(other, vec![ProfileMod { filename: "Gone_P.pak".into(), name: "Gone".into() }]);
    }

    #[test]
    fn fields_show_text_and_numbers_only() {
        assert_eq!(field_text(&serde_json::json!("2026-12-15")), "2026-12-15");
        assert_eq!(field_text(&serde_json::json!(5)), "5");
        assert_eq!(field_text(&serde_json::json!(null)), "");
        assert_eq!(field_text(&serde_json::json!(true)), "");
    }
}
