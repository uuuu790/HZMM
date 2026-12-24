//! components/modals/ConfigEditorModal.jsx and config-editor/*: a mod's
//! settings, from its hzmm.config.json schema or, without one, from the
//! comments in its config files. The rows' logic (which show, their labels,
//! types and gating) is hzmm_core::ui_logic::config_view; this is the dialog,
//! its data and the widgets.

mod comment;
mod schema;
mod widgets;

use crate::bridge::call;
use crate::components::mod_icons::{clean_mod_name, title_or_filename};
use crate::components::Icon;
use crate::hooks::confirm::{show_confirm, ConfirmVariant};
use crate::hooks::escape::use_escape_key;
use crate::hooks::field::use_field;
use crate::hooks::toast::{add_toast_with, ToastKind, ToastOptions, ToastPart, TOAST_LONG_DURATION_MS};
use crate::i18n::{fill, Texts};
use crate::icons;
use crate::state::{t, CONFIG_EDITOR_MOD, LANG};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::lenient::truthy;
use hzmm_core::mods_config;
use hzmm_core::types::ScannedMod;
use hzmm_core::ui_logic::config_parser::{
    append_keyval, build_entry_key_def_map, config_model, guess_value_type, is_known_type, is_user_config_file,
    key_def_needs_quote, normalize_schema, parse_config_file, remove_keyval_at, serialize_config, syntax_for_file,
    AppendOptions, ConfigSchema, Entry, KeyDef, ParseOptions, SchemaType, Syntax,
};
use hzmm_core::ui_logic::config_search::{count_schema_matches, KeyMatcher, RenderableKeys};
use hzmm_core::ui_logic::config_view::{describe_save_failure, SaveFailureTexts};
use hzmm_core::ui_logic::widget_helpers::{
    entries_at_defaults, normalize_keybind_entries, prepare_entries_for_save, reset_entries_to_defaults,
};
use hzmm_core::Core;
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;

/// Toast tags: a new toast of the same kind replaces the one still showing,
/// so a save that succeeds on retry clears the previous attempt's error.
const SAVE_TOAST_TAG: &str = "config-editor-save";
const OPTIONAL_TOAST_TAG: &str = "config-editor-optional";

thread_local! {
    /// Bumped when an editor opens and when it closes: a save still running
    /// belongs to the editor it started in, and drops its result once that
    /// one is gone (React's loadGen).
    static EDITOR_GEN: Cell<u64> = const { Cell::new(0) };
}

fn bump_gen() -> u64 {
    EDITOR_GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    })
}

fn current_gen() -> u64 {
    EDITOR_GEN.with(Cell::get)
}

#[derive(Clone, Debug, PartialEq)]
struct EditorFile {
    name: String,
    relative_path: String,
    /// As it was read, or last saved.
    text: String,
}

/// The entries being edited, every config file's in one list, and the file
/// (index into the editor's files) of each.
#[derive(Clone, Debug, PartialEq, Default)]
struct Doc {
    entries: Vec<Entry>,
    file_of: Vec<usize>,
}

impl Doc {
    /// Schema mode: one file.
    fn single(entries: Vec<Entry>) -> Doc {
        Doc { file_of: vec![0; entries.len()], entries }
    }
}

/// The editor's state, which the rows reach through context (the React
/// renderers got callbacks).
#[derive(Clone, Copy)]
struct Editor {
    gen: u64,
    mod_filename: Signal<String>,
    files: Signal<Vec<EditorFile>>,
    doc: Signal<Doc>,
    /// As loaded / last saved: Save lights up when `doc` differs.
    original: Signal<Doc>,
    schema: Signal<Option<ConfigSchema>>,
    saving: Signal<bool>,
    /// Bumped on every edit: a save keeps an edit typed while it ran.
    revision: Signal<u64>,
}

/// Parse one config file: *.lua as Lua, *.ini / *.cfg as INI, the rest sniffed.
fn parse_file(text: &str, file: &EditorFile) -> Vec<Entry> {
    parse_config_file(text, ParseOptions { syntax: syntax_for_file(&file.relative_path), strict: None })
}

/// Re-parse a file just saved from `file_entries`. A sniffed file keeps the
/// syntax it was loaded as (its keyvals' format), still with the hybrid
/// (non-strict) Lua rules: an edited value (`{Clan} Bob`, a trailing `,` in
/// an INI value) must not flip the re-parse to the other syntax.
fn reparse_saved_file(text: &str, file: &EditorFile, file_entries: &[Entry]) -> Vec<Entry> {
    let format = match syntax_for_file(&file.relative_path) {
        None => file_entries.iter().find_map(Entry::keyval).map(|kv| kv.format),
        Some(_) => None,
    };
    match format {
        None => parse_file(text, file),
        Some(syntax) => parse_config_file(text, ParseOptions { syntax: Some(syntax), strict: Some(false) }),
    }
}

/// Schema mode: entries as the editor starts from them, pre-1.4 keybind
/// values already converted. Snapshot as "original" too, so opening the
/// editor alone doesn't enable Save.
fn with_schema_fixups(entries: &[Entry], schema: &ConfigSchema) -> Vec<Entry> {
    normalize_keybind_entries(entries, Some(&build_entry_key_def_map(entries, Some(schema))))
}

struct Loaded {
    files: Vec<EditorFile>,
    doc: Doc,
    schema: Option<ConfigSchema>,
}

/// The schema editor when the mod ships a schema whose config file reads;
/// else every user config file that has a setting, for the comment editor.
fn load(core: &Core, mod_filename: &str) -> Loaded {
    let raw = mods_config::get_config_schema(core, mod_filename).ok().flatten();
    if let Some(raw) = raw.filter(Value::is_object) {
        let config_file = raw.get("configFile").filter(|v| truthy(v)).and_then(Value::as_str);
        if let (Some(config_file), true) = (config_file, raw.get("sections").is_some_and(truthy)) {
            // A config file that doesn't read: the comment editor instead.
            if let (Ok(text), Some(schema)) = (mods_config::read_config(core, mod_filename, config_file), normalize_schema(&raw)) {
                let file = EditorFile { name: config_file.to_string(), relative_path: config_file.to_string(), text };
                let entries = with_schema_fixups(&parse_file(&file.text, &file), &schema);
                return Loaded { files: vec![file], doc: Doc::single(entries), schema: Some(schema) };
            }
        }
    }
    let mut files = Vec::new();
    let mut doc = Doc::default();
    for f in mods_config::get_config_files(core, mod_filename).unwrap_or_default() {
        if !is_user_config_file(&f.name, &f.relative_path) {
            continue;
        }
        let Ok(text) = mods_config::read_config(core, mod_filename, &f.relative_path) else { continue };
        let file = EditorFile { name: f.name, relative_path: f.relative_path, text };
        let parsed = parse_file(&file.text, &file);
        if parsed.iter().any(Entry::is_keyval) {
            doc.file_of.extend(std::iter::repeat_n(files.len(), parsed.len()));
            doc.entries.extend(parsed);
            files.push(file);
        }
    }
    Loaded { files, doc, schema: None }
}

fn save_failure_texts(t: &'static Texts) -> SaveFailureTexts<'static> {
    SaveFailureTexts {
        syntax_error_line: t.toastConfigSyntaxErrorLine,
        syntax_error: t.toastConfigSyntaxError,
        generic: t.toastConfigError,
    }
}

/// A long error toast in parts, replacing the one with the same tag.
fn error_toast(parts: Vec<ToastPart>, tag: &str) {
    let message = parts.iter().map(|p| p.title.as_str()).collect::<Vec<_>>().join("\n");
    let options = ToastOptions { duration_ms: Some(TOAST_LONG_DURATION_MS), tag: Some(tag.to_string()), parts, ..ToastOptions::default() };
    add_toast_with(message, ToastKind::Error, options);
}

impl Editor {
    fn set_doc(mut self, doc: Doc) {
        self.doc.set(doc);
        *self.revision.write() += 1;
    }

    /// A row's edit. Read-only values are never edited (their widgets are
    /// disabled, this is the backstop).
    fn update_value(mut self, idx: usize, value: String) {
        let changes = self.doc.peek().entries.get(idx).and_then(Entry::keyval).is_some_and(|kv| !kv.readonly && kv.value != value);
        if !changes {
            return;
        }
        if let Some(kv) = self.doc.write().entries.get_mut(idx).and_then(Entry::keyval_mut) {
            kv.value = value;
        }
        *self.revision.write() += 1;
    }

    fn toast_optional_refused(self, template: &str, key: &str) {
        let files = self.files.peek();
        let file = files.first().map(|f| if f.name.is_empty() { f.relative_path.as_str() } else { f.name.as_str() });
        let file = file.filter(|f| !f.is_empty()).unwrap_or("config.lua");
        let message = fill(template, &[("key", key), ("file", file)]);
        error_toast(vec![ToastPart { title: message, detail: String::new() }], OPTIONAL_TOAST_TAG);
    }

    /// An optional key switched on: its line goes into the file (where the
    /// schema section's other keys are), so the next save writes it. When
    /// the parser finds no safe place for it, the player is told instead of
    /// the switch silently staying off.
    fn add_optional(self, key: &str, value: &str, row_type: &str, section_hint: &str, key_def: &KeyDef, section_id: &str) {
        let format = match self.files.peek().first() {
            Some(f) => syntax_for_file(&f.relative_path),
            None => Some(Syntax::Lua),
        };
        let doc = self.doc.peek();
        // INI as the file reads: its keyvals' format; with none yet, `.ini`,
        // or `[Section]` lines and no Lua table. INI values are never quoted.
        let is_ini = match doc.entries.iter().find_map(Entry::keyval) {
            Some(kv) => kv.format == Syntax::Ini,
            None => format == Some(Syntax::Ini) || config_model(&doc.entries).kind.as_str() == "ini",
        };
        // Lua quoting follows the schema type; an unknown one follows the
        // type the row edits the key as (a key with options quotes like a
        // select).
        let quote_def = if is_known_type(key_def.ty()) {
            key_def.clone()
        } else {
            let mut fields = key_def.0.clone();
            let ty = if key_def.get("options").is_some_and(truthy) && row_type == "string" { "select" } else { row_type };
            fields.insert("type".to_string(), Value::String(ty.to_string()));
            KeyDef(fields)
        };
        let is_quoted = !is_ini && key_def_needs_quote(Some(&quote_def), guess_value_type(value) == SchemaType::String);
        let options = AppendOptions {
            is_quoted,
            format,
            section_hint: Some(section_hint.to_string()),
            section_id: Some(section_id.to_string()),
        };
        let updated = append_keyval(&doc.entries, key, value, &options);
        drop(doc);
        match updated {
            Some(entries) => self.set_doc(Doc::single(entries)),
            None => self.toast_optional_refused(t().toastConfigOptionalRefused, key),
        }
    }

    /// An optional key switched off: its line leaves the file, so the mod's
    /// `if Config.X ~= nil` treats it as off. Refused (and said so) when a
    /// line of it is read-only or removing it would change how the file reads.
    fn remove_optional(self, idx: usize) {
        let doc = self.doc.peek();
        let updated = remove_keyval_at(&doc.entries, idx);
        let key = doc.entries.get(idx).and_then(Entry::keyval).map(|kv| kv.key.clone()).unwrap_or_default();
        drop(doc);
        match updated {
            Some(entries) => self.set_doc(Doc::single(entries)),
            None => self.toast_optional_refused(t().toastConfigOptionalRemoveRefused, &key),
        }
    }

    /// The footer reset: schema defaults (an optional key without one leaves
    /// the file; read-only and unbound lines stay); without a schema, the
    /// unsaved edits are dropped.
    fn reset(self) {
        let schema = self.schema.peek().clone();
        let doc = match schema {
            None => self.original.peek().clone(),
            Some(schema) => {
                let entries = &self.doc.peek().entries;
                Doc::single(reset_entries_to_defaults(entries, Some(&build_entry_key_def_map(entries, Some(&schema)))))
            }
        };
        self.set_doc(doc);
    }

    /// Writes each file on its own, so one failure doesn't stop the rest,
    /// and names exactly which failed and why. A file without an edit is not
    /// written: its mod may have saved it since. Values are checked first: an
    /// invalid number reverts, an out-of-range one is clamped, text is
    /// quoted by type (inputs only clamp on blur, and Save can beat the blur).
    fn save(mut self) {
        let files = self.files.peek().clone();
        if files.is_empty() {
            return;
        }
        let gen = self.gen;
        let start_revision = *self.revision.peek();
        self.saving.set(true);
        let schema = self.schema.peek().clone();
        let doc = self.doc.peek().clone();
        let key_def_map = schema.as_ref().map(|s| build_entry_key_def_map(&doc.entries, Some(s)));
        let normalized = prepare_entries_for_save(&doc.entries, key_def_map.as_ref());
        let mod_filename = self.mod_filename.peek().clone();
        let texts = t();
        spawn_forever(async move {
            let jobs: Vec<(EditorFile, Vec<Entry>)> = files
                .iter()
                .enumerate()
                .map(|(i, file)| {
                    let entries = normalized.iter().zip(&doc.file_of).filter(|(_, f)| **f == i).map(|(e, _)| e.clone()).collect();
                    (file.clone(), entries)
                })
                .collect();
            // (index, file, its entries) as on disk now; (file name, why) failed.
            let (saved, failed) = call(move |core| {
                let mut saved = Vec::new();
                let mut failed = Vec::new();
                for (i, (mut file, entries)) in jobs.into_iter().enumerate() {
                    let text = serialize_config(&entries);
                    if text != file.text {
                        if let Err(err) = mods_config::save_config(core, &mod_filename, &file.relative_path, &text) {
                            let name = if file.name.is_empty() { file.relative_path.clone() } else { file.name.clone() };
                            failed.push((name, err.message));
                            continue;
                        }
                        file.text = text;
                    }
                    saved.push((i, file, entries));
                }
                (saved, failed)
            })
            .await;
            if current_gen() == gen {
                let mut files = self.files.write();
                for (i, file, _) in &saved {
                    files[*i] = file.clone();
                }
            }
            if failed.is_empty() {
                // Re-parsed, so each entry describes the file on disk again
                // (inserted lines, added commas, rebuilt values).
                let mut fresh = Doc::default();
                for (i, file, entries) in &saved {
                    let parsed = reparse_saved_file(&file.text, file, entries);
                    fresh.file_of.extend(std::iter::repeat_n(*i, parsed.len()));
                    fresh.entries.extend(parsed);
                }
                if let Some(schema) = &schema {
                    fresh.entries = with_schema_fixups(&fresh.entries, schema);
                }
                // Closed (or another mod opened) meanwhile: that editor is
                // left alone. An edit typed while the save ran is kept, and
                // stays unsaved.
                if current_gen() == gen {
                    if *self.revision.peek() == start_revision {
                        self.set_doc(fresh.clone());
                    }
                    self.original.set(fresh);
                }
                add_toast_with(texts.toastConfigSaved, ToastKind::Success, ToastOptions { tag: Some(SAVE_TOAST_TAG.to_string()), ..ToastOptions::default() });
            } else {
                // Save stays lit for a retry. Long-lived: the reason takes a
                // while to read.
                let failure_texts = save_failure_texts(texts);
                let parts = failed
                    .iter()
                    .map(|(name, reason)| {
                        let (title, detail) = describe_save_failure(name, reason, &failure_texts);
                        ToastPart { title, detail }
                    })
                    .collect();
                error_toast(parts, SAVE_TOAST_TAG);
            }
            if current_gen() == gen {
                self.saving.set(false);
            }
        });
    }
}

fn close() {
    *CONFIG_EDITOR_MOD.write() = None;
}

/// Mounted at the App level: the editor of the mod in CONFIG_EDITOR_MOD,
/// fresh for each mod.
#[component]
pub fn ConfigEditorHost() -> Element {
    let m = CONFIG_EDITOR_MOD.read().clone();
    match m {
        Some(m) => rsx! {
            ConfigEditorModal { key: "{m.filename}", m }
        },
        None => rsx! {},
    }
}

#[component]
fn ConfigEditorModal(m: ScannedMod) -> Element {
    let t = t();
    let gen = use_hook(bump_gen);
    use_drop(|| {
        bump_gen();
    });
    let editor = use_context_provider(|| Editor {
        gen,
        mod_filename: Signal::new(m.filename.clone()),
        files: Signal::new(Vec::new()),
        doc: Signal::new(Doc::default()),
        original: Signal::new(Doc::default()),
        schema: Signal::new(None),
        saving: Signal::new(false),
        revision: Signal::new(0),
    });
    let mut loading = use_signal(|| true);
    let mut search = use_signal(String::new);
    let search_field = use_field();
    // A press that starts in the dialog and ends on the backdrop (a text
    // selection dragged out) is no click outside.
    let pressed_inside = use_hook(|| Rc::new(Cell::new(false)));
    let pressed_outside = use_hook(|| Rc::new(Cell::new(false)));

    use_hook(|| {
        let filename = m.filename.clone();
        let mut ed = editor;
        spawn(async move {
            let loaded = call(move |core| load(core, &filename)).await;
            ed.files.set(loaded.files);
            ed.original.set(loaded.doc.clone());
            ed.doc.set(loaded.doc);
            ed.schema.set(loaded.schema);
            loading.set(false);
        })
    });

    let has_changes = use_memo(move || *editor.doc.read() != *editor.original.read());
    // Escape, the X, a click outside: unsaved edits don't go without a word.
    let ask_to_close = move || {
        if *has_changes.peek() && !*editor.saving.peek() {
            show_confirm(t.confirmDiscardTitle, t.confirmDiscardDesc, close, ConfirmVariant::Warning);
        } else {
            close();
        }
    };
    use_escape_key(true, ask_to_close);
    let key_def_map = use_memo(move || {
        let schema = editor.schema.read();
        schema.as_ref().map(|s| build_entry_key_def_map(&editor.doc.read().entries, Some(s)))
    });
    // Every value at its schema default already: reset would change
    // nothing. Without a schema: no unsaved edits.
    let all_at_defaults = use_memo(move || match &*key_def_map.read() {
        Some(map) => entries_at_defaults(&editor.doc.read().entries, Some(map)),
        None => !has_changes(),
    });
    let keyval_count = use_memo(move || editor.doc.read().entries.iter().filter(|e| e.is_keyval()).count());
    // The schema editor also shows a file with no settings yet (an all-
    // optional `local Config = {}`) as long as some key can be switched on.
    let show_schema = use_memo(move || {
        editor.schema.read().as_ref().is_some_and(|s| keyval_count() > 0 || s.sections.values().any(|sec| sec.keys.values().any(KeyDef::optional)))
    });
    let search_counts = use_memo(move || {
        let query = search.read();
        let schema = editor.schema.read();
        match schema.as_ref() {
            Some(schema) if !js::trim(&query).is_empty() => {
                let lang = LANG.read();
                let matcher = KeyMatcher::new(&query, &lang);
                let renderable = RenderableKeys::new(&editor.doc.read().entries);
                count_schema_matches(Some(schema), &matcher, &lang, Some(&renderable))
            }
            _ => (0, 0),
        }
    });

    let query = search();
    let search_active = !js::trim(&query).is_empty();
    let (matched, total) = search_counts();
    let has_schema = editor.schema.read().is_some();
    let no_files = editor.files.read().is_empty();
    let saving = *editor.saving.read();
    let changed = has_changes();
    let name = m.custom_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(title_or_filename(&m));
    let subtitle = clean_mod_name(name);

    let (inside_down, outside_down, outside_click) = (pressed_inside.clone(), pressed_outside.clone(), pressed_outside.clone());
    rsx! {
        div {
            class: "fixed inset-0 z-[95] flex items-center justify-center p-2 sm:p-4 [-webkit-app-region:no-drag]",
            onmousedown: move |_| {
                outside_down.set(!inside_down.get());
                inside_down.set(false);
            },
            onclick: move |_| {
                // Only a click outside the dialog gets here.
                if outside_click.get() {
                    ask_to_close();
                }
                outside_click.set(false);
            },
            div { class: "absolute inset-0 bg-black/30 dark:bg-black/50 backdrop-blur-sm animate-zoom-in duration-300" }
            div {
                onmousedown: move |_| pressed_inside.set(true),
                onclick: move |e| e.stop_propagation(),
                role: "dialog",
                "aria-modal": "true",
                "aria-labelledby": "config-editor-modal-title",
                class: "relative w-full max-w-2xl max-h-[92vh] sm:max-h-[88vh] lg:max-h-[85vh] bg-white/90 dark:bg-slate-900/90 backdrop-blur-2xl border border-white/60 dark:border-slate-700/50 rounded-2xl sm:rounded-[2rem] shadow-[0_25px_50px_-12px_rgba(0,0,0,0.15)] dark:shadow-[0_25px_50px_-12px_rgba(0,0,0,0.5)] animate-modal-spring flex flex-col overflow-hidden",

                div { class: "flex items-center gap-3 px-6 py-4 border-b border-slate-200/60 dark:border-slate-700/50",
                    div { class: "p-2.5 rounded-full", style: "background-color: rgba(var(--accent-rgb), 0.1); color: var(--accent-500);",
                        Icon { icon: icons::SLIDERS, class: "w-5 h-5" }
                    }
                    div { class: "flex-1 min-w-0",
                        h3 { id: "config-editor-modal-title", class: "text-base font-black text-slate-800 dark:text-white tracking-tight truncate", "{t.configEditor}" }
                        p { class: "text-[11px] text-slate-500 dark:text-slate-400 font-medium truncate", "{subtitle}" }
                    }
                    button {
                        onclick: move |_| ask_to_close(),
                        "aria-label": t.close,
                        class: "p-2 rounded-full text-slate-400 hover:text-slate-600 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-200 active:scale-90",
                        Icon { icon: icons::X, class: "w-5 h-5" }
                    }
                }

                // Search: only the schema editor has keys to search.
                if has_schema {
                    div { class: "px-6 pt-3 pb-1 border-b border-slate-200/60 dark:border-slate-700/50",
                        div { class: "relative flex items-center",
                            Icon { icon: icons::SEARCH, class: "absolute left-3 w-4 h-4 text-slate-400 dark:text-slate-500 pointer-events-none" }
                            input {
                                r#type: "text",
                                "data-edits": search_field.edits(),
                                value: "{query}",
                                oninput: move |e| search.set(search_field.text(&e)),
                                placeholder: t.configSearchPlaceholder,
                                class: "w-full pl-9 pr-24 py-2 text-sm rounded-xl bg-slate-50 dark:bg-slate-950/60 border border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 placeholder:text-slate-400 dark:placeholder:text-slate-500 focus:outline-none focus:ring-1 focus:border-[color:var(--accent-400)] transition-all duration-200",
                                style: "--tw-ring-color: rgba(var(--accent-rgb), 0.2);",
                            }
                            if search_active {
                                span { class: "absolute right-9 text-[10px] font-mono font-bold text-slate-400 dark:text-slate-500 tabular-nums", "{matched}/{total}" }
                                button {
                                    r#type: "button",
                                    onclick: move |_| search.set(String::new()),
                                    title: t.configSearchClear,
                                    class: "absolute right-2 w-6 h-6 inline-flex items-center justify-center rounded-md text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-200 dark:hover:bg-slate-700 transition-colors",
                                    Icon { icon: icons::X, class: "w-3.5 h-3.5" }
                                }
                            }
                        }
                    }
                }

                div { class: "flex-1 overflow-y-auto px-6 py-4 [&::-webkit-scrollbar]:w-2 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full",
                    if loading() {
                        div { class: "flex items-center justify-center py-16 text-slate-400 dark:text-slate-500",
                            Icon { icon: icons::REFRESH_CW, class: "w-5 h-5 animate-spin" }
                        }
                    } else if no_files || (!show_schema() && keyval_count() == 0) {
                        div { class: "flex flex-col items-center justify-center py-16 text-slate-400 dark:text-slate-500 gap-2",
                            Icon { icon: icons::FILE_TEXT, class: "w-10 h-10 mb-1" }
                            p { class: "text-sm font-medium", "{t.configNoFiles}" }
                        }
                    } else if show_schema() {
                        schema::SchemaRenderer { query: query.clone() }
                    } else {
                        comment::CommentModeRenderer {}
                    }
                }

                if keyval_count() > 0 || show_schema() {
                    div { class: "flex items-center justify-between px-6 py-3.5 border-t border-slate-200/60 dark:border-slate-700/50",
                        button {
                            onclick: move |_| editor.reset(),
                            disabled: all_at_defaults(),
                            class: "flex items-center gap-1.5 px-3.5 py-2 text-xs font-bold rounded-full text-slate-500 dark:text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all duration-300 active:scale-95 disabled:opacity-30 disabled:cursor-not-allowed border border-transparent hover:border-slate-200 dark:hover:border-slate-700",
                            Icon { icon: icons::ROTATE_CCW, class: "w-3.5 h-3.5" }
                            "{t.configReset}"
                        }
                        button {
                            onclick: move |_| editor.save(),
                            disabled: !changed || saving,
                            class: "flex items-center gap-1.5 px-5 py-2 text-xs font-bold rounded-full text-white transition-all duration-300 active:scale-95 shadow-sm disabled:opacity-40 disabled:cursor-not-allowed",
                            style: "background-color: var(--accent-500); box-shadow: 0 10px 15px -3px rgba(var(--accent-rgb), 0.3);",
                            if saving {
                                Icon { icon: icons::REFRESH_CW, class: "w-3.5 h-3.5 animate-spin" }
                                "{t.configSaving}"
                            } else {
                                Icon { icon: icons::SAVE, class: "w-3.5 h-3.5" }
                                if changed { "{t.configSave}" } else { "{t.configSaved}" }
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
    use crate::i18n::texts;

    #[test]
    fn save_failures_are_localized_with_their_line() {
        let zh = save_failure_texts(texts("zh-TW"));
        let en = save_failure_texts(texts("en"));
        let d = |file: &str, reason: &str, t: &SaveFailureTexts| describe_save_failure(file, reason, t);
        assert_eq!(
            d("config.lua", "Lua syntax error in config.lua: [3:14] '}' expected near 'Hard'", &zh),
            ("config.lua 第 3 行有語法錯誤，已取消儲存".to_string(), "'}' expected near 'Hard'".to_string())
        );
        assert_eq!(
            d("config.lua", "Lua syntax error in Scripts/config.lua: [12:0] unexpected symbol near '='", &en),
            ("Syntax error on line 12 of config.lua — not saved".to_string(), "unexpected symbol near '='".to_string())
        );
        assert_eq!(
            d("config.lua", "Lua syntax error in config.lua: Maximum call stack size exceeded", &zh),
            ("config.lua 有語法錯誤，已取消儲存".to_string(), "Maximum call stack size exceeded".to_string())
        );
        assert_eq!(
            d("config.lua", "EPERM: operation not permitted", &zh),
            ("設定檔儲存失敗: config.lua".to_string(), "EPERM: operation not permitted".to_string())
        );
        assert_eq!(d("config.lua", "", &zh), ("設定檔儲存失敗: config.lua".to_string(), String::new()));
    }

    fn file(rel: &str) -> EditorFile {
        EditorFile { name: rel.to_string(), relative_path: rel.to_string(), text: String::new() }
    }

    #[test]
    fn a_sniffed_file_reparses_in_the_syntax_it_was_read_as() {
        // An INI value with a Lua-looking brace stays INI after a save.
        let f = file("settings.conf");
        let loaded = parse_file("[General]\nName = {Clan} Bob\n", &f);
        let kv = loaded.iter().find_map(Entry::keyval).unwrap();
        assert_eq!(kv.format, Syntax::Ini);
        let again = reparse_saved_file("[General]\nName = {Clan} Bob\n", &f, &loaded);
        assert_eq!(again.iter().find_map(Entry::keyval).unwrap().format, Syntax::Ini);
        // A .lua file always reads as Lua.
        let lua = file("config.lua");
        let entries = parse_file("local C = {\n  A = 1,\n}\nreturn C\n", &lua);
        assert_eq!(reparse_saved_file("local C = {\n  A = 1,\n}\nreturn C\n", &lua, &entries), entries);
    }
}
