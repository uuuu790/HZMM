//! components/modals/ConflictModal.jsx: PAKs that change the same game file,
//! which one wins, and "make it win".

use super::{ModalFrame, ModalHeader};
use crate::components::Icon;
use crate::hooks::escape::use_escape_key;
use crate::hooks::game::{handle_make_win, CONFLICTS, CONFLICT_MODAL_OPEN, CONFLICT_SCANNING, MAKING_WIN};
use crate::icons;
use crate::state::t;
use dioxus::prelude::*;
use hzmm_core::types::PakConflict;
use std::collections::HashSet;

/// UE mounts paks alphabetically by their path under Content/Paks (case-
/// insensitive) and the later mount wins conflicting assets. The core sends
/// that verdict (`winner`, plus `can_win`: who a rename can still make win:
/// not a pak whose rival sits in a later folder, as ~mods beats Paks/mods/).
/// Without it: the alphabetically last filename, right while every pak
/// shares one folder.
fn winner(c: &PakConflict) -> Option<String> {
    c.winner.clone().or_else(|| {
        let mut best: Option<&String> = None;
        for m in &c.mods {
            if best.is_none_or(|w| m.to_lowercase() > w.to_lowercase()) {
                best = Some(m);
            }
        }
        best.cloned()
    })
}

/// Where a pak sits, shown only when a conflict spans folders.
fn folder_label(dir: Option<&String>) -> String {
    match dir {
        Some(d) if !d.is_empty() => format!("Paks/{d}"),
        _ => "Paks".into(),
    }
}

fn close() {
    *CONFLICT_MODAL_OPEN.write() = false;
}

#[component]
pub fn ConflictModal() -> Element {
    let t = t();
    use_escape_key(true, close);
    let scanning = *CONFLICT_SCANNING.read();
    let conflicts = CONFLICTS.read().clone();
    let making = MAKING_WIN.read().clone();

    rsx! {
        ModalFrame { labelled_by: "conflict-modal-title", width: "max-w-2xl", on_close: move |_| close(),
            ModalHeader { id: "conflict-modal-title", icon: icons::ALERT_TRIANGLE, icon_class: "w-5 h-5 text-amber-500", title: t.conflictScan, on_close: move |_| close() }
            div { class: "p-6 max-h-[70vh] overflow-y-auto",
                if scanning {
                    div { class: "flex flex-col items-center gap-3 py-8 text-slate-400",
                        Icon { icon: icons::REFRESH_CW, class: "w-8 h-8 animate-spin text-amber-500" }
                        p { class: "text-sm font-medium", "{t.conflictScanning}" }
                    }
                } else if let Some(list) = conflicts {
                    if list.is_empty() {
                        div { class: "flex flex-col items-center gap-3 py-8 text-emerald-500",
                            Icon { icon: icons::CHECK_CIRCLE, class: "w-10 h-10" }
                            p { class: "text-sm font-bold", "{t.conflictNone}" }
                        }
                    } else {
                        div { class: "flex flex-col gap-3",
                            p { class: "text-xs font-bold text-amber-600 dark:text-amber-400", "{list.len()} {t.conflictFound}" }
                            p { class: "text-[10px] text-slate-500 dark:text-slate-400 font-medium leading-relaxed", "{t.conflictOrderHint}" }
                            for (i, c) in list.into_iter().enumerate() {
                                ConflictCard { key: "{i}", c, making: making.clone() }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ConflictCard(c: PakConflict, making: Option<String>) -> Element {
    let t = t();
    let winner = winner(&c);
    let spans_folders = c.dirs.as_ref().is_some_and(|d| d.iter().collect::<HashSet<_>>().len() > 1);
    rsx! {
        div { class: "bg-amber-50/60 dark:bg-amber-900/20 border border-amber-200/60 dark:border-amber-800/40 rounded-xl px-4 py-3",
            p { class: "text-xs font-bold text-slate-700 dark:text-slate-200 mb-1.5 break-all",
                "{t.conflictResource}:"
                br {}
                span { class: "font-mono text-[11px] text-amber-600 dark:text-amber-400", "{c.resource}" }
            }
            div { class: "flex flex-col gap-1.5",
                for (j, m) in c.mods.iter().enumerate() {
                    ConflictRow {
                        key: "{j}",
                        name: m.clone(),
                        others: c.mods.iter().filter(|x| *x != m).cloned().collect::<Vec<_>>(),
                        folder: if spans_folders { Some(folder_label(c.dirs.as_ref().and_then(|d| d.get(j)))) } else { None },
                        is_winner: winner.as_ref() == Some(m),
                        can_win: c.can_win.as_ref().is_none_or(|w| w.contains(m)),
                        busy: making.as_ref() == Some(m),
                        locked: making.is_some(),
                    }
                }
            }
        }
    }
}

/// One pak of a conflict: the winner, a pak a rename cannot help, or the
/// "make it win" button (one rename at a time).
#[component]
fn ConflictRow(name: String, others: Vec<String>, folder: Option<String>, is_winner: bool, can_win: bool, busy: bool, locked: bool) -> Element {
    let t = t();
    let label = name.clone();
    rsx! {
        div { class: "flex items-center gap-2 min-w-0",
            span { class: if is_winner { "flex-1 min-w-0 truncate text-[10px] font-bold px-2 py-1 rounded-full border bg-emerald-50 dark:bg-emerald-900/25 border-emerald-300/70 dark:border-emerald-700/50 text-emerald-700 dark:text-emerald-400" } else { "flex-1 min-w-0 truncate text-[10px] font-bold px-2 py-1 rounded-full border bg-white dark:bg-slate-800 border-slate-200 dark:border-slate-700 text-slate-600 dark:text-slate-300" },
                if is_winner {
                    Icon { icon: icons::TROPHY, class: "inline w-3 h-3 mr-1 -mt-0.5" }
                }
                "{label}"
                if let Some(folder) = folder {
                    span { class: "ml-1.5 font-mono font-medium opacity-60", "{folder}" }
                }
            }
            if is_winner {
                span { class: "shrink-0 text-[10px] font-bold text-emerald-600 dark:text-emerald-400 px-2", "{t.conflictWinner}" }
            } else if !can_win {
                span { class: "shrink-0 text-[10px] font-medium text-slate-400 dark:text-slate-500 px-2", title: t.conflictFolderWinsHint, "{t.conflictFolderWins}" }
            } else {
                button {
                    onclick: move |_| {
                        if !busy && !locked {
                            handle_make_win(name.clone(), others.clone());
                        }
                    },
                    disabled: busy || locked,
                    class: if busy || locked { "shrink-0 flex items-center gap-1 px-2.5 py-1 text-[10px] font-bold rounded-full border transition-all duration-300 active:scale-95 bg-sky-500/10 dark:bg-sky-500/15 text-sky-600 dark:text-sky-400 border-sky-400/40 dark:border-sky-500/30 opacity-60 pointer-events-none" } else { "shrink-0 flex items-center gap-1 px-2.5 py-1 text-[10px] font-bold rounded-full border transition-all duration-300 active:scale-95 bg-sky-500/10 dark:bg-sky-500/15 text-sky-600 dark:text-sky-400 border-sky-400/40 dark:border-sky-500/30 hover:bg-sky-500/20 hover:border-sky-500/60" },
                    Icon { icon: icons::ARROW_UP, class: if busy { "w-3 h-3 animate-spin" } else { "w-3 h-3 " } }
                    "{t.conflictMakeWin}"
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn conflict(mods: &[&str], winner: Option<&str>) -> PakConflict {
        PakConflict {
            resource: "Game/X.uasset".into(),
            mods: mods.iter().map(|m| m.to_string()).collect(),
            dirs: None,
            winner: winner.map(String::from),
            can_win: None,
        }
    }

    #[test]
    fn the_last_name_wins_without_a_verdict() {
        assert_eq!(winner(&conflict(&["b_P.pak", "A_P.pak", "C_P.pak"], None)).as_deref(), Some("C_P.pak"));
        // Case-insensitive; the first of equal names stays.
        assert_eq!(winner(&conflict(&["z.pak", "Z.pak"], None)).as_deref(), Some("z.pak"));
        assert_eq!(winner(&conflict(&["a.pak", "z.pak"], Some("a.pak"))).as_deref(), Some("a.pak"));
        assert_eq!(winner(&conflict(&[], None)), None);
        assert_eq!(folder_label(Some(&"mods".to_string())), "Paks/mods");
        assert_eq!(folder_label(Some(&String::new())), "Paks");
        assert_eq!(folder_label(None), "Paks");
    }
}
