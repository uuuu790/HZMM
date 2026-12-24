//! components/modals/WorldSelectModal.jsx: which world saves a manual backup
//! takes (all of them to begin with).

use super::{ModalFrame, ModalHeader};
use crate::components::Icon;
use crate::hooks::backups::{handle_confirm_backup, AVAILABLE_WORLDS, WORLD_SELECT_LOADING, WORLD_SELECT_OPEN};
use crate::hooks::escape::use_escape_key;
use crate::icons;
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::ui_logic::format::{format_bytes, format_nexus_date};
use indexmap::IndexSet;

fn close() {
    *WORLD_SELECT_OPEN.write() = false;
}

/// The tick box drawn on each row.
#[component]
fn Tick(checked: bool) -> Element {
    rsx! {
        div {
            class: if checked { "w-5 h-5 rounded-md border-2 flex items-center justify-center shrink-0 transition-colors border-transparent" } else { "w-5 h-5 rounded-md border-2 flex items-center justify-center shrink-0 transition-colors border-slate-300 dark:border-slate-600" },
            style: if checked { "background-color: var(--accent-500)" },
            if checked {
                Icon { icon: icons::CHECK, class: "w-3.5 h-3.5 text-white" }
            }
        }
    }
}

#[component]
pub fn WorldSelectModal() -> Element {
    let t = t();
    use_escape_key(true, close);
    // In the order picked (the confirm sends them so); None until the player
    // picks, everything being ticked from the list's first frame.
    let mut picked = use_signal(|| None::<IndexSet<String>>);

    let loading = *WORLD_SELECT_LOADING.read();
    let worlds = AVAILABLE_WORLDS.read().clone();
    let all: IndexSet<String> = worlds.iter().map(|w| w.name.clone()).collect();
    let chosen = picked.read().clone().unwrap_or_else(|| all.clone());
    let total: u64 = worlds.iter().filter(|w| chosen.contains(&w.name)).map(|w| w.total_size).sum();
    let all_selected = !worlds.is_empty() && chosen.len() == worlds.len();
    let count = chosen.len();

    rsx! {
        ModalFrame { labelled_by: "world-select-modal-title", width: "max-w-xl", no_drag: false, on_close: move |_| close(),
            ModalHeader { id: "world-select-modal-title", icon: icons::SAVE, icon_class: "w-5 h-5", accent_icon: true, title: t.backupSelectWorlds, on_close: move |_| close() }
            div { class: "p-5 max-h-[70vh] overflow-y-auto",
                if loading {
                    div { class: "flex flex-col items-center gap-3 py-8 text-slate-400",
                        Icon { icon: icons::REFRESH_CW, class: "w-8 h-8 animate-spin", style: "color: var(--accent-500)" }
                        p { class: "text-sm font-medium", "{t.backupScanning}" }
                    }
                } else if !worlds.is_empty() {
                    div { class: "flex flex-col gap-3",
                        div {
                            class: "flex items-center gap-3 px-4 py-3 rounded-2xl bg-slate-50/60 dark:bg-slate-800/40 border border-slate-200/60 dark:border-slate-700/40 cursor-pointer select-none",
                            onclick: move |_| {
                                picked.set(if all_selected { Some(IndexSet::new()) } else { None });
                            },
                            Tick { checked: all_selected }
                            span { class: "text-sm font-bold text-slate-700 dark:text-slate-200 flex-1", "{t.backupSelectAll}" }
                            span { class: "text-xs font-medium text-slate-400 dark:text-slate-500", "{format_bytes(total as f64)}" }
                        }

                        for world in worlds {
                            div {
                                key: "{world.name}",
                                class: "flex items-center gap-3 px-4 py-3 rounded-2xl border border-slate-200/60 dark:border-slate-700/40 cursor-pointer select-none hover:bg-slate-50/60 dark:hover:bg-slate-800/30 transition-colors",
                                onclick: {
                                    let (name, all) = (world.name.clone(), all.clone());
                                    move |_| {
                                        let mut picked = picked.write();
                                        let set = picked.get_or_insert_with(|| all.clone());
                                        if !set.shift_remove(&name) {
                                            set.insert(name.clone());
                                        }
                                    }
                                },
                                Tick { checked: chosen.contains(&world.name) }
                                div { class: "flex-1 min-w-0",
                                    p { class: "text-sm font-bold text-slate-800 dark:text-slate-100 truncate", "{world.name}" }
                                    p { class: "text-[11px] text-slate-500 dark:text-slate-400 font-medium",
                                        "{format_bytes(world.total_size as f64)}"
                                        if !world.last_modified.is_empty() {
                                            span { class: "ml-2",
                                                "· {t.backupLastPlayed} {format_nexus_date(&serde_json::Value::String(world.last_modified.clone()))}"
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        button {
                            onclick: move |_| handle_confirm_backup(chosen.iter().cloned().collect()),
                            disabled: count == 0,
                            class: if count == 0 { "w-full py-3 mt-1 text-sm font-bold rounded-full text-white transition-all duration-300 active:scale-[0.98] shadow-md hover:shadow-lg opacity-50 cursor-not-allowed" } else { "w-full py-3 mt-1 text-sm font-bold rounded-full text-white transition-all duration-300 active:scale-[0.98] shadow-md hover:shadow-lg " },
                            style: "background: linear-gradient(to right, var(--gradient-from), var(--gradient-to))",
                            Icon { icon: icons::SAVE, class: "w-4 h-4 inline mr-2" }
                            "{t.backupCreate} ({count} {t.backupSelectedCount})"
                        }
                    }
                } else {
                    div { class: "flex flex-col items-center gap-3 py-8 text-slate-400",
                        p { class: "text-sm font-medium", "{t.backupNoWorlds}" }
                    }
                }
            }
        }
    }
}
