//! components/modals/LogModal.jsx: the end of the UE4SS log, errors red and
//! warnings amber.

use super::{ModalFrame, ModalHeader};
use crate::components::Icon;
use crate::hooks::escape::use_escape_key;
use crate::hooks::game::{handle_open_log_file, LOG_LINES, LOG_LOADING, LOG_MODAL_OPEN};
use crate::icons;
use crate::state::t;
use dioxus::prelude::*;

/// Whether `text` holds one of `words` as a whole word, any case (JS
/// `/\bWORD\b/i`: word characters are ASCII letters, digits and `_`).
fn has_word(text: &str, words: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_word = |i: usize| bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    words.iter().any(|w| {
        lower.match_indices(w).any(|(at, _)| (at == 0 || !is_word(at - 1)) && !is_word(at + w.len()))
    })
}

/// A line's level, judged on its start only (` ERROR ` / `[ERROR]`), not on
/// a message body that happens to say "error".
pub fn line_class(line: &str) -> &'static str {
    let head = hzmm_core::js::slice_utf16(line, 32);
    if has_word(head, &["error", "fatal"]) {
        "py-0.5 text-red-600 dark:text-red-400"
    } else if has_word(head, &["warn", "warning"]) {
        "py-0.5 text-amber-600 dark:text-amber-400"
    } else {
        "py-0.5 "
    }
}

fn close() {
    *LOG_MODAL_OPEN.write() = false;
}

#[component]
pub fn LogModal() -> Element {
    let t = t();
    use_escape_key(true, close);
    let loading = *LOG_LOADING.read();
    let lines = LOG_LINES.read().clone();
    rsx! {
        ModalFrame { labelled_by: "log-modal-title", width: "max-w-2xl", on_close: move |_| close(),
            ModalHeader { id: "log-modal-title", icon: icons::FILE_TEXT, icon_class: "w-5 h-5 text-sky-500", title: t.viewLogs, on_close: move |_| close(),
                button { onclick: move |_| handle_open_log_file(), class: "flex items-center gap-1.5 px-3 py-1.5 text-[11px] font-bold rounded-full bg-slate-100 dark:bg-slate-800 text-slate-600 dark:text-slate-300 hover:bg-sky-50 dark:hover:bg-sky-900/30 hover:text-sky-600 dark:hover:text-sky-400 transition-colors border border-slate-200 dark:border-slate-700",
                    Icon { icon: icons::EXTERNAL_LINK, class: "w-3 h-3" }
                    "{t.openLogFile}"
                }
            }
            div { class: "p-4 max-h-[60vh] overflow-y-auto [&::-webkit-scrollbar]:w-2 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full hover:[&::-webkit-scrollbar-thumb]:bg-slate-400/80 dark:hover:[&::-webkit-scrollbar-thumb]:bg-slate-600/80",
                if loading {
                    div { class: "flex flex-col items-center gap-3 py-8 text-slate-400",
                        Icon { icon: icons::REFRESH_CW, class: "w-6 h-6 animate-spin" }
                        p { class: "text-sm font-medium", "{t.logLoading}" }
                    }
                } else if let Some(lines) = lines {
                    if lines.is_empty() {
                        div { class: "flex flex-col items-center gap-2 py-8 text-slate-400",
                            Icon { icon: icons::FILE_TEXT, class: "w-8 h-8" }
                            p { class: "text-sm font-medium", "{t.logEmpty}" }
                        }
                    } else {
                        div { class: "bg-slate-50 dark:bg-slate-950 border border-slate-200/60 dark:border-slate-800/60 rounded-xl p-4 font-mono text-[11px] leading-relaxed text-slate-700 dark:text-slate-300 overflow-x-auto [&::-webkit-scrollbar]:h-1.5 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/60 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full hover:[&::-webkit-scrollbar-thumb]:bg-slate-400/80 dark:hover:[&::-webkit-scrollbar-thumb]:bg-slate-600/80",
                            for (i, line) in lines.iter().enumerate() {
                                div { key: "{i}", class: line_class(line), "{line}" }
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

    #[test]
    fn levels_come_from_the_start_of_the_line() {
        assert!(line_class("[12:00:01] [ERROR] boom").contains("red"));
        assert!(line_class("[12:00:01] Fatal: boom").contains("red"));
        assert!(line_class("[12:00:01] [Warning] hm").contains("amber"));
        assert!(line_class("[12:00:01] WARN x").contains("amber"));
        // Not a level: inside a word, or past the first 32 characters.
        assert!(!line_class("[12:00:01] ErrorHandler ready").contains("red"));
        assert!(!line_class("[12:00:01] Warnings_count=0").contains("amber"));
        assert!(!line_class("[12:00:01] Loaded the mod list; error count was zero").contains("red"));
        // Both: error wins.
        assert!(line_class("ERROR WARN").contains("red"));
    }
}
