//! components/modals/ModDetailModal.jsx: an installed mod's README (the part
//! in the app's language when the README has 【language】 sections), its
//! hybrid links, and the way to its settings.

use crate::bridge::call;
use crate::components::mod_icons::{clean_mod_name, mod_icon, title_or_filename};
use crate::components::Icon;
use crate::hooks::escape::use_escape_key;
use crate::hooks::mods::ACTIVE_MODULE_ID;
use crate::icons;
use crate::state::{t, CONFIG_EDITOR_MOD, LANG};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use hzmm_core::mods_readme::Readme;
use hzmm_core::types::{ModType, ScannedMod};
use std::time::Duration;
use unicode_normalization::UnicodeNormalization;

/// The README section shown for each UI language. Earlier names win, so
/// 繁體中文 beats a 简体中文 section.
const LANG_TO_SECTION: [(&str, &[&str]); 7] = [
    ("zh-TW", &["繁體中文", "正體中文", "中文"]),
    ("en", &["English"]),
    ("ja", &["日本語"]),
    ("ko", &["한국어"]),
    ("ru", &["Русский"]),
    ("de", &["Deutsch"]),
    ("fr", &["Français", "Francais"]),
];
const ENGLISH: &[&str] = &["English"];

/// Other language names that only END a section and are never shown: a
/// 【Español】 block between two supported languages must not be glued onto
/// the section above it. Kept to unambiguous names (no 2-letter codes, which
/// would also match ordinary headings).
const OTHER_SECTION_LABELS: &[&str] = &[
    "Chinese", "Japanese", "Korean", "Russian", "German", "French",
    "简体", "簡體", "英文", "英語", "英语", "日文", "日語", "韓文", "韩文", "韓語", "韩语", "韓国語",
    "俄文", "德文", "法文",
    "Español", "Espanol", "Spanish", "Português", "Portugues", "Portuguese",
    "Polski", "Italiano", "Italian", "Türkçe", "Turkish", "Українська", "Ukrainian",
    "Čeština", "Czech", "Tiếng Việt", "Vietnamese", "Bahasa Indonesia", "Indonesian",
    "ภาษาไทย", "Nederlands", "Dutch", "Svenska", "Swedish", "Magyar", "Hungarian",
    "Română", "Romanian", "العربية", "Arabic",
];

/// Labels compare case- and normalization-insensitively, so 【ENGLISH】 and a
/// decomposed "Français" still count.
fn norm_label(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

fn section_keys(lang: &str) -> &'static [&'static str] {
    LANG_TO_SECTION.iter().find(|(code, _)| *code == lang).map(|(_, keys)| *keys).unwrap_or(ENGLISH)
}

/// The README as safe HTML, the language's part of it (ModDetailModal's
/// readmeHtml). None when nothing of it would show (an empty language
/// section, say): then no README box is drawn. Blank counts as nothing: where
/// the sanitizer leaves only a line break, DOMPurify left an empty string.
fn localized_readme_html(content: &str, lang: &str) -> Option<String> {
    // Without a UTF-8 BOM (Notepad), so the first heading is found.
    let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let html = hzmm_core::ui_logic::html_sanitize::sanitize_readme(&extract_localized_readme(content, lang));
    (!hzmm_core::js::trim(&html).is_empty()).then_some(html)
}

/// The part of a multi-language README (sections headed 【English】,
/// 【繁體中文】...) for the language: its own, else English, else the first.
/// Only markers naming a language count: 【安裝】 or 【注意】 are ordinary
/// headings and stay inside their section. A README with fewer than two
/// language sections comes back whole.
pub fn extract_localized_readme(content: &str, lang: &str) -> String {
    let boundary: Vec<String> = LANG_TO_SECTION
        .iter()
        .flat_map(|(_, keys)| keys.iter())
        .chain(OTHER_SECTION_LABELS.iter())
        .map(|k| norm_label(k))
        .collect();
    // (label, where its 【 starts, where its 】 ends), like /【([^】]+)】/g.
    let mut sections: Vec<(String, usize, usize)> = Vec::new();
    let mut from = 0;
    while let Some(found) = content[from..].find('【') {
        let inner = from + found + '【'.len_utf8();
        match content[inner..].find('】') {
            // 【】 is no marker; the search goes on after the 【.
            Some(0) => from = inner,
            Some(len) => {
                let label = norm_label(&content[inner..inner + len]);
                let end = inner + len + '】'.len_utf8();
                if boundary.iter().any(|k| label.contains(k.as_str())) {
                    sections.push((label, from + found, end));
                }
                from = end;
            }
            None => break,
        }
    }
    if sections.len() < 2 {
        return content.to_string();
    }
    let find = |keys: &[&str]| {
        keys.iter().find_map(|k| {
            let k = norm_label(k);
            sections.iter().position(|(label, ..)| label.contains(&k))
        })
    };
    let target = find(section_keys(lang)).or_else(|| find(ENGLISH)).unwrap_or(0);
    let start = sections[target].2;
    let end = sections.get(target + 1).map(|s| s.1).unwrap_or(content.len());
    // Without the 【...】 heading itself.
    hzmm_core::js::trim(&content[start..end]).to_string()
}

/// A hybrid's PAK as players know it: `X_P.pak` → `X.pak`.
fn pak_label(pak: &str) -> String {
    match pak.strip_suffix("_P.pak") {
        Some(stem) => format!("{stem}.pak"),
        None => pak.to_string(),
    }
}

fn close() {
    *ACTIVE_MODULE_ID.write() = None;
}

#[component]
pub fn ModDetailModal(m: ScannedMod) -> Element {
    let t = t();
    use_escape_key(true, close);
    let mut readme = use_signal(|| None::<Readme>);
    let mut readme_loading = use_signal(|| false);
    let mut has_config = use_signal(|| false);
    let mut fetch = use_signal(|| None::<Task>);

    // Fetched once per mod (the host keys this dialog by filename) and again
    // for a new language.
    {
        let first = m.clone();
        use_effect(move || {
            let lang = LANG.read().clone();
            readme.set(None);
            has_config.set(false);
            readme_loading.set(true);
            if let Some(old) = fetch.write().take() {
                old.cancel();
            }
            let m = first.clone();
            let task = spawn(async move {
                let (for_readme, for_config) = (m.filename.clone(), m.filename.clone());
                let readme_part = async {
                    let found = call(move |c| hzmm_core::mods_readme::get_readme(c, &for_readme, Some(lang.as_str()))).await.ok().flatten();
                    let has = found.is_some();
                    readme.set(found);
                    readme_loading.set(false);
                    has
                };
                let config_part = async {
                    let has = call(move |c| {
                        hzmm_core::mods_config::get_config_files(c, &for_config)
                            .map(|files| files.iter().any(|f| hzmm_core::ui_logic::config_parser::is_user_config_file(&f.name, &f.relative_path)))
                            .unwrap_or(false)
                    })
                    .await;
                    has_config.set(has);
                    has
                };
                let (has_readme, has_settings) = tokio::join!(readme_part, config_part);
                // No README but settings: straight to the settings editor.
                if !has_readme && has_settings {
                    *CONFIG_EDITOR_MOD.write() = Some(m);
                    close();
                }
            });
            fetch.set(Some(task));
        });
    }

    // Neither a README nor settings (an empty shell: a bare PAK, a stub
    // main.lua): no dialog, not even while loading.
    let readme_now = readme.read().clone();
    if readme_now.is_none() && !has_config() {
        return rsx! {};
    }

    let icon = mod_icon(&m);
    let title = clean_mod_name(title_or_filename(&m));
    let hybrid = m.hybrid.unwrap_or(false);
    let readme_html = readme_now.as_ref().and_then(|r| localized_readme_html(&r.content, &LANG.read()));
    let (chip_class, chip_icon, chip_text) = if hybrid {
        ("bg-orange-100 dark:bg-orange-900/30 text-orange-600 dark:text-orange-400", icons::LINK2, t.hybrid)
    } else if m.kind == ModType::Pak {
        ("bg-indigo-100 dark:bg-indigo-900/30 text-indigo-600 dark:text-indigo-400", icons::PACKAGE, m.kind.as_str())
    } else {
        ("bg-emerald-100 dark:bg-emerald-900/30 text-emerald-600 dark:text-emerald-400", icons::PUZZLE, m.kind.as_str())
    };
    let linked_paks = m.linked_paks.clone().filter(|_| hybrid);
    let linked_ue4ss = m.linked_ue4ss.clone().filter(|l| hybrid && !l.is_empty());

    rsx! {
        div { class: "fixed inset-0 z-[90] flex items-center justify-center p-6 [-webkit-app-region:no-drag]", onclick: move |_| close(),
            div { class: "absolute inset-0 bg-black/30 dark:bg-black/50 backdrop-blur-sm animate-zoom-in duration-300" }
            div {
                onclick: move |e| e.stop_propagation(),
                role: "dialog",
                "aria-modal": "true",
                "aria-labelledby": "mod-detail-modal-title",
                class: "relative w-[80vw] max-w-3xl max-h-[80vh] bg-white/95 dark:bg-slate-900/95 backdrop-blur-2xl border border-white/60 dark:border-slate-700/50 rounded-[2rem] shadow-[0_25px_50px_-12px_rgba(0,0,0,0.15)] dark:shadow-[0_25px_50px_-12px_rgba(0,0,0,0.5)] animate-modal-spring flex flex-col overflow-hidden",

                div { class: "flex items-center gap-4 px-6 py-5 border-b border-slate-200/60 dark:border-slate-700/50 shrink-0",
                    div { class: "w-14 h-14 rounded-full bg-gradient-to-br {icon.color} border border-white dark:border-white/10 flex items-center justify-center shadow-[0_10px_15px_-3px_rgba(0,0,0,0.05)] dark:shadow-[0_10px_15px_-3px_rgba(0,0,0,0.3)] shrink-0",
                        Icon { icon: icon.icon, class: "w-7 h-7 {icon.icon_color}" }
                    }
                    div { class: "flex-1 min-w-0",
                        h3 { id: "mod-detail-modal-title", class: "text-lg font-black text-slate-800 dark:text-white tracking-tight truncate", "{title}" }
                        div { class: "flex items-center gap-2 mt-1",
                            span { class: "text-[10px] font-bold px-2 py-0.5 rounded-full flex items-center gap-1 {chip_class}",
                                Icon { icon: chip_icon, class: "w-2.5 h-2.5" }
                                "{chip_text}"
                            }
                            span { class: if m.enabled { "text-[10px] font-bold px-2 py-0.5 rounded-full bg-emerald-100 dark:bg-emerald-900/30 text-emerald-600 dark:text-emerald-400" } else { "text-[10px] font-bold px-2 py-0.5 rounded-full bg-slate-100 dark:bg-slate-800 text-slate-500 dark:text-slate-400" },
                                if m.enabled { "{t.enabled}" } else { "{t.disabled}" }
                            }
                        }
                    }
                    button { onclick: move |_| close(), "aria-label": t.close, class: "p-2 rounded-full text-slate-400 hover:text-slate-600 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200 active:scale-90 shrink-0",
                        Icon { icon: icons::X, class: "w-5 h-5" }
                    }
                }

                div { class: "flex-1 overflow-y-auto px-6 py-5 flex flex-col gap-4 [&::-webkit-scrollbar]:w-2 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full",
                    if let Some(paks) = linked_paks {
                        div {
                            h4 { class: "text-[10px] font-bold text-orange-500 dark:text-orange-400 uppercase tracking-widest mb-1.5", "{t.linkedPak}" }
                            div { class: "flex flex-wrap gap-1.5",
                                for pak in paks {
                                    div { key: "{pak}", class: "flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-orange-50/80 dark:bg-orange-900/10 border border-orange-200/50 dark:border-orange-800/30",
                                        Icon { icon: icons::PACKAGE, class: "w-3 h-3 text-orange-500" }
                                        span { class: "text-[11px] font-mono font-medium text-orange-700 dark:text-orange-300", "{pak_label(&pak)}" }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(ue4ss) = linked_ue4ss {
                        div {
                            h4 { class: "text-[10px] font-bold text-orange-500 dark:text-orange-400 uppercase tracking-widest mb-1.5", "{t.linkedUe4ss}" }
                            div { class: "flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-orange-50/80 dark:bg-orange-900/10 border border-orange-200/50 dark:border-orange-800/30 w-fit",
                                Icon { icon: icons::PUZZLE, class: "w-3 h-3 text-orange-500" }
                                span { class: "text-[11px] font-mono font-medium text-orange-700 dark:text-orange-300", "{ue4ss}" }
                            }
                        }
                    }

                    if readme_loading() {
                        div { class: "flex items-center justify-center py-12 text-slate-400",
                            Icon { icon: icons::REFRESH_CW, class: "w-5 h-5 animate-spin" }
                        }
                    }
                    if let (Some(html), Some(r)) = (readme_html, readme_now.as_ref()) {
                        div { class: "flex-1 flex flex-col min-h-0",
                            div { class: "flex items-center gap-1.5 mb-2 shrink-0",
                                Icon { icon: icons::FILE_TEXT, class: "w-3.5 h-3.5 text-slate-400 dark:text-slate-500" }
                                span { class: "text-[10px] font-bold text-slate-400 dark:text-slate-500 uppercase tracking-widest", "{t.readmeTitle}" }
                                span { class: "text-[9px] font-mono text-slate-400 dark:text-slate-500", "({r.filename})" }
                            }
                            div { class: "flex-1 rounded-xl border border-slate-200/60 dark:border-slate-700/50 overflow-hidden bg-white/50 dark:bg-slate-800/30",
                                // Links: the page script stops every press,
                                // the app opens web and plain mail links in
                                // the browser (shell.rs open_link).
                                div {
                                    class: "mod-readme px-6 py-5 overflow-y-auto max-h-[50vh] [&::-webkit-scrollbar]:w-1.5 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full",
                                    dangerous_inner_html: "{html}",
                                }
                            }
                        }
                    }
                }

                if has_config() {
                    div { class: "px-6 py-3.5 border-t border-slate-200/60 dark:border-slate-700/50 flex justify-end shrink-0",
                        button {
                            onclick: {
                                let m = m.clone();
                                move |_| {
                                    close();
                                    // After this dialog's exit.
                                    let m = m.clone();
                                    spawn_forever(async move {
                                        tokio::time::sleep(Duration::from_millis(200)).await;
                                        *CONFIG_EDITOR_MOD.write() = Some(m);
                                    });
                                }
                            },
                            class: "flex items-center gap-1.5 px-5 py-2 text-xs font-bold rounded-full text-white transition-all duration-300 active:scale-95 shadow-sm",
                            style: "background-color: var(--accent-500); box-shadow: 0 10px 15px -3px rgba(var(--accent-rgb), 0.3);",
                            Icon { icon: icons::SLIDERS, class: "w-3.5 h-3.5" }
                            "{t.configEditBtn}"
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

    const TWO: &str = "【English】\nHello\n## Install\n\n【繁體中文】\n你好\n【安裝】說明\n";

    #[test]
    fn picks_the_language_section() {
        assert_eq!(extract_localized_readme(TWO, "zh-TW"), "你好\n【安裝】說明");
        assert_eq!(extract_localized_readme(TWO, "en"), "Hello\n## Install");
        // No section for the language: English. An unknown code: English.
        assert_eq!(extract_localized_readme(TWO, "ja"), "Hello\n## Install");
        assert_eq!(extract_localized_readme(TWO, "xx"), "Hello\n## Install");
    }

    #[test]
    fn single_language_or_plain_readmes_stay_whole() {
        assert_eq!(extract_localized_readme("【English】 only", "zh-TW"), "【English】 only");
        assert_eq!(extract_localized_readme("【安裝】a 【注意】b", "en"), "【安裝】a 【注意】b");
        assert_eq!(extract_localized_readme("plain", "en"), "plain");
    }

    #[test]
    fn other_languages_end_sections_and_labels_are_loose() {
        let text = "【ENGLISH】 one 【Español】 dos 【Deutsch】 drei";
        assert_eq!(extract_localized_readme(text, "en"), "one");
        assert_eq!(extract_localized_readme(text, "de"), "drei");
        // No English and no match: the first section.
        assert_eq!(extract_localized_readme("【Español】 uno 【Deutsch】 zwei", "ko"), "uno");
        // A decomposed ç still names French.
        let decomposed = "【English】 hi 【Franc\u{0327}ais】 salut";
        assert_eq!(extract_localized_readme(decomposed, "fr"), "salut");
        // 繁體中文 wins over a 简体中文 section that comes first.
        assert_eq!(extract_localized_readme("【简体中文】 简 【繁體中文】 繁", "zh-TW"), "繁");
    }

    #[test]
    fn a_readme_with_nothing_to_show_draws_no_box() {
        for blank in ["", "\u{FEFF}", "\n", "\r\n  \n"] {
            assert_eq!(localized_readme_html(blank, "en"), None, "{blank:?}");
        }
        // The language's section is empty.
        let sections = "【English】\n\n【繁體中文】\n說明";
        assert_eq!(localized_readme_html(sections, "en"), None);
        assert!(localized_readme_html(sections, "zh-TW").is_some_and(|h| h.contains("說明")));
        // All of it taken out by the sanitizer.
        assert_eq!(localized_readme_html("<script>alert(1)</script>", "en"), None);
        assert!(localized_readme_html("\u{FEFF}# Hi", "en").is_some_and(|h| h.contains("<h1>Hi</h1>")));
    }

    #[test]
    fn odd_brackets() {
        // An empty 【】 is skipped; a 【 inside a label belongs to it.
        assert_eq!(extract_localized_readme("【】x 【English】 a 【【Deutsch】 b", "de"), "b");
        // An unclosed 【 ends the search.
        assert_eq!(extract_localized_readme("【English】 a 【Deutsch】 b 【open", "de"), "b 【open");
    }
}
