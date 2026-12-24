//! The config editor's rows as the dialog draws them
//! (components/modals/config-editor: SchemaRenderer.jsx, SchemaRow.jsx,
//! CommentModeRenderer.jsx and the widgets' value logic): which rows show,
//! their labels, descriptions, badges and types, and what switches them off.
//! Pure, so it is tested without a window; the app draws it.

use super::config_parser::{
    build_section_key_index, guess_value_type, resolve_entry_idx, resolve_section_name, ConfigSchema, Entry, KeyDef,
    Keyval, Kind, SchemaType,
};
use super::config_search::{schema_text, KeyMatcher};
use super::jsre::Re;
use super::readonly_preview::{gate_value, readonly_preview, value_shape};
use super::safe_expr::eval_arithmetic;
use super::widget_helpers::{clamp_to_range, default_to_value_str, infer_key_type, value_equals_default, EntryView};
use crate::js;
use crate::lenient::truthy;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Schema mode
// ---------------------------------------------------------------------------

/// A row's widget type (SchemaRenderer.jsx inferRowType): widget_helpers'
/// infer_key_type, except that a read-only value of a key without a known
/// schema type only needs a badge: list / table / code for a table or a
/// function, else the type of this key's own value (`800` in
/// `800, H = 600`).
pub fn infer_row_type(key_def: Option<&KeyDef>, kv: Option<&Keyval>) -> &'static str {
    if let Some(kv) = kv.filter(|kv| kv.readonly && !kv.is_quoted) {
        if key_def.and_then(KeyDef::known_type).is_none() {
            let raw = kv.orig_value.as_deref().unwrap_or(&kv.value);
            return match value_shape(raw) {
                Some(shape) => shape.as_str(),
                None => guess_value_type(&readonly_preview(raw, false)).as_str(),
            };
        }
    }
    infer_key_type(key_def, kv.map(EntryView::from)).as_str()
}

/// An {eval:} result as a description shows it (formatEvalResult): a whole
/// number without decimals, anything else with exactly two. Float noise
/// still counts as whole (1.1 * 100 prints `110`, not `110.00`).
pub fn format_eval_result(n: f64) -> String {
    let whole = js::math_round(n);
    let is_integer = n.is_finite() && n.fract() == 0.0;
    if is_integer || (n - whole).abs() <= 1e-12 * n.abs().max(1.0) {
        return js::number_to_string(whole);
    }
    js::to_fixed_any(n, 2)
}

/// A schema description with `{eval: <arithmetic>}` computed from the row's
/// value and `{value}` filled in. The schema ships inside an untrusted mod
/// folder: eval_arithmetic parses a math-only grammar, nothing else runs.
pub fn interpolate_description(raw: &str, shown_value: &str) -> String {
    // `parseFloat(value) || 0`: a value that isn't a number (a field being
    // retyped, a lone "-", true, a table) counts as 0.
    let v = js::parse_float(shown_value);
    let v = if v.is_nan() || v == 0.0 { 0.0 } else { v };
    let out = re!(r"\{eval:\s*([^}]+)\}").replace_all_with(raw, |m| match eval_arithmetic(m.at(1), v) {
        Some(r) => format_eval_result(r),
        None => m.as_str().to_string(),
    });
    out.replace("{value}", shown_value)
}

/// One schema row (SchemaRow.jsx's props, worked out by SchemaRenderer).
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaRowView {
    pub key_name: String,
    pub section_id: String,
    pub key_def: KeyDef,
    /// The entry the row edits; None for an optional key the file lacks.
    pub entry_idx: Option<usize>,
    /// The entry's value, or the default an absent optional key would get.
    pub current_value: String,
    pub is_present: bool,
    pub is_optional: bool,
    /// The parser couldn't isolate a safely rewritable value: shown only.
    pub readonly: bool,
    pub is_quoted: bool,
    /// bool, int, float, string, text, color, keybind, select, list,
    /// multi-select; or a read-only value's table / code.
    pub ty: &'static str,
    pub label: String,
    /// With {value} / {eval:} filled in; empty for none.
    pub description: String,
    pub default_str: Option<String>,
    pub can_reset: bool,
    /// Gated section, optional key switched off, or read-only: nothing edits it.
    pub widget_disabled: bool,
    /// The section's enableKey is off (the row is dimmed as a whole).
    pub section_gated: bool,
    /// The section's name in the file, where a switched-on key goes.
    pub section_hint: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaSectionView {
    pub id: String,
    pub label: String,
    pub is_open: bool,
    pub rows: Vec<SchemaRowView>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SchemaView {
    /// A search matched nothing: one "no match" line instead.
    pub no_match: bool,
    /// A read-only row is on screen: the one explanation at the top.
    pub readonly_visible: bool,
    pub sections: Vec<SchemaSectionView>,
}

/// Which sections start open: the schema's `collapsed` where it says, else
/// open, unless there are more than 10 sections (a weapon mod with one per
/// gun): those all start folded, so the dialog paints at once.
pub fn initial_open_sections(schema: &ConfigSchema) -> HashMap<String, bool> {
    let too_many = schema.sections.len() > 10;
    schema
        .sections
        .iter()
        .map(|(id, s)| {
            let open = match s.fields.get("collapsed") {
                Some(Value::Bool(collapsed)) => !collapsed,
                _ => !too_many,
            };
            (id.clone(), open)
        })
        .collect()
}

/// The schema editor's sections and rows. `matcher` is Some while searching
/// (every matched section forced open, showWhen bypassed so a hidden
/// dependent key still surfaces); `is_open` is the player's fold state.
/// Rows bind to entries like the save does (resolve_entry_idx): a required
/// key the file lacks gets no row, an optional one gets a switched-off row.
pub fn schema_view(
    schema: &ConfigSchema,
    entries: &[Entry],
    lang: &str,
    matcher: Option<&KeyMatcher>,
    is_open: impl Fn(&str) -> bool,
) -> SchemaView {
    let index = build_section_key_index(entries);
    // What an enableKey / showWhen compares: None for a key the file lacks,
    // Some(None) for a read-only value that isn't a plain scalar.
    let gate = |section_id: &str, key: &str| -> Option<Option<String>> {
        resolve_entry_idx(&index, section_id, key).map(|i| entries.get(i).and_then(Entry::keyval).and_then(gate_value))
    };

    // While searching: the keys that match in each section. Only keys that
    // get a row count, so a section of matches the file lacks is hidden.
    let matched: Option<HashMap<&str, HashSet<&str>>> = matcher.map(|m| {
        schema
            .sections
            .iter()
            .map(|(section_id, section)| {
                let section_label = schema_text(section.fields.get("label"), lang);
                let keys = section
                    .keys
                    .iter()
                    .filter(|(key_name, key_def)| {
                        let has_row = key_def.optional() || resolve_entry_idx(&index, section_id, key_name).is_some();
                        has_row && m.matches(key_name, key_def, section_id, &section_label)
                    })
                    .map(|(key_name, _)| key_name.as_str())
                    .collect();
                (section_id.as_str(), keys)
            })
            .collect()
    });
    if matched.as_ref().is_some_and(|info| info.values().all(HashSet::is_empty)) {
        return SchemaView { no_match: true, ..SchemaView::default() };
    }

    let mut view = SchemaView::default();
    for (section_id, section) in &schema.sections {
        let section_matches = matched.as_ref().map(|info| info.get(section_id.as_str()));
        if section_matches.is_some_and(|keys| keys.is_none_or(HashSet::is_empty)) {
            continue;
        }
        let label = non_empty(schema_text(section.fields.get("label"), lang)).unwrap_or_else(|| section_id.clone());
        let key_names: Vec<&str> = section.keys.keys().map(String::as_str).collect();
        let section_hint = resolve_section_name(&index, section_id, &key_names);
        let enable_key: Option<String> = section.fields.get("enableKey").filter(|v| truthy(v)).map(js::value_to_string);
        let section_disabled =
            enable_key.as_deref().is_some_and(|ek| gate(section_id, ek).flatten().as_deref() == Some("false"));
        let open = matcher.is_some() || is_open(section_id);
        let mut rows = Vec::new();
        for (key_name, key_def) in section.keys.iter().filter(|_| open) {
            if section_matches.flatten().is_some_and(|keys| !keys.contains(key_name.as_str())) {
                continue;
            }
            let is_optional = key_def.optional();
            let entry_idx = resolve_entry_idx(&index, section_id, key_name);
            let is_present = entry_idx.is_some();
            // A required key must be in the file; an optional one shows
            // switched off.
            if !is_optional && !is_present {
                continue;
            }
            let kv = entry_idx.and_then(|i| entries.get(i)).and_then(Entry::keyval);
            let ty = infer_row_type(Some(key_def), kv);
            let readonly = kv.is_some_and(|kv| kv.readonly);
            let is_quoted = kv.is_some_and(|kv| kv.is_quoted);
            let current_value = match kv {
                Some(kv) => kv.value.clone(),
                None => default_to_value_str(Some(key_def)).unwrap_or_default(),
            };
            let label = non_empty(schema_text(key_def.get("label"), lang)).unwrap_or_else(|| key_name.clone());
            let raw_description = schema_text(key_def.get("description"), lang);
            // {value} / {eval:} of a read-only row use this key's own value.
            let shown_value = if readonly { readonly_preview(&current_value, is_quoted) } else { current_value.clone() };
            let description =
                if raw_description.is_empty() { String::new() } else { interpolate_description(&raw_description, &shown_value) };

            // showWhen: a read-only dependency without a plain value never
            // hides the row; a dependency the file lacks does.
            if matcher.is_none() {
                if let Some(show_when) = key_def.get("showWhen").filter(|v| truthy(v)) {
                    let visible = js::object_entries(show_when).iter().all(|(dep_key, dep_val)| match gate(section_id, dep_key) {
                        Some(None) => true,
                        Some(Some(v)) => v == js::value_to_string(dep_val),
                        None => false,
                    });
                    if !visible {
                        continue;
                    }
                }
            }

            let section_gated = section_disabled && enable_key.as_deref() != Some(key_name.as_str());
            let widget_disabled = section_gated || (is_optional && !is_present) || readonly;
            let default_str = default_to_value_str(Some(key_def));
            let can_reset = is_present
                && default_str.is_some()
                && !widget_disabled
                && !value_equals_default(&current_value, key_def, SchemaType::parse(ty));
            view.readonly_visible |= readonly;
            rows.push(SchemaRowView {
                key_name: key_name.clone(),
                section_id: section_id.clone(),
                key_def: key_def.clone(),
                entry_idx,
                current_value,
                is_present,
                is_optional,
                readonly,
                is_quoted,
                ty,
                label,
                description,
                default_str,
                can_reset,
                widget_disabled,
                section_gated,
                section_hint: section_hint.clone(),
            });
        }
        view.sections.push(SchemaSectionView { id: section_id.clone(), label, is_open: open, rows });
    }
    view
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

// ---------------------------------------------------------------------------
// Comment mode
// ---------------------------------------------------------------------------

/// Widget type of a comment-mode row, from the value as the file had it
/// (commentValueType): only an unquoted number is numeric; a read-only line
/// is typed by this key's own value (`800` in `Width = 800, Height = 600`).
pub fn comment_value_type(kv: &Keyval) -> SchemaType {
    if kv.is_quoted {
        return SchemaType::String;
    }
    let raw = kv.orig_value.as_deref().unwrap_or(&kv.value);
    if kv.readonly {
        guess_value_type(&readonly_preview(raw, false))
    } else {
        guess_value_type(raw)
    }
}

/// A `"value" : description` choice found in the comments above a key.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommentRowView {
    pub idx: usize,
    pub key: String,
    pub value: String,
    pub orig_value: Option<String>,
    pub is_quoted: bool,
    pub readonly: bool,
    /// The widget's type, from the original value.
    pub value_type: SchemaType,
    /// The badge's: a table / function value says LIST / TABLE / CODE.
    pub badge: &'static str,
    pub description: String,
    /// Two or more choices → pills.
    pub options: Option<Vec<CommentOption>>,
    /// Switched off by its Enable* key or an "Active when" comment.
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CommentItem {
    /// A section header with keys under it.
    Section { idx: usize, name: String },
    Row(CommentRowView),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct CommentView {
    /// Some value is read-only: the one explanation at the top.
    pub has_readonly: bool,
    pub items: Vec<CommentItem>,
}

/// Descriptions longer than this are cut (never inside a surrogate pair).
const DESCRIPTION_MAX: usize = 60;

pub fn truncate_description(s: &str) -> String {
    if js::utf16_len(s) <= DESCRIPTION_MAX {
        return s.to_string();
    }
    format!("{}...", js::slice_utf16(s, DESCRIPTION_MAX))
}

/// A key name as words: `maxHealth_bonus` → `max Health bonus`.
pub fn readable_key_name(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    let mut prev: Option<char> = None;
    for c in key.chars() {
        if prev.is_some_and(|p| p.is_ascii_lowercase()) && c.is_ascii_uppercase() {
            out.push(' ');
        }
        out.push(if c == '_' { ' ' } else { c });
        prev = Some(c);
    }
    out
}

/// escapeRegExp: `s` as a literal inside a JS regular expression.
fn escape_regexp(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A JS `i`-flag (non-unicode) comparison key for one character.
fn fold(c: char) -> char {
    if c.len_utf16() != 1 {
        return c;
    }
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) if u.len_utf16() == 1 && !(u32::from(c) >= 128 && u32::from(u) < 128) => u,
        _ => c,
    }
}

/// `text` after `prefix`, compared like a JS `i` regex compares a literal.
fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut rest = text.char_indices();
    for p in prefix.chars() {
        let (_, t) = rest.next()?;
        if t != p && fold(t) != fold(p) {
            return None;
        }
    }
    Some(rest.next().map_or("", |(i, _)| &text[i..]))
}

fn comment_text(e: &Entry) -> Option<&str> {
    match &e.kind {
        Kind::Comment { text } => Some(text),
        _ => None,
    }
}

// Where a scan over the comments around a key stops.
fn ends_block(e: &Entry) -> bool {
    e.is_keyval() || e.is_section() || matches!(e.kind, Kind::LuaStructure)
}

fn is_enable_key(key: &str) -> bool {
    key.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("enable"))
}

/// The comment-driven editor (no hzmm.config.json): every config file's
/// rows in one list, `files[i]` the file of entry i; each scan (descriptions,
/// choices, gating, a section's keys) stops at the end of its own file.
pub fn comment_view(entries: &[Entry], files: &[usize], lang: &str) -> CommentView {
    let same = |i: usize, j: usize| files.get(i) == files.get(j);
    // "Key.lang - desc" / `"value".lang : desc`, compiled once.
    let lang_desc = (!lang.is_empty()).then(|| Re::new(&format!(r"^\.{}\s*[-:–—]\s*(.+)", escape_regexp(lang)), "i"));
    let lang_option =
        (!lang.is_empty()).then(|| Re::new(&format!(r#"^"(.+?)"\s*\.\s*{}\s*[:：\-–—]\s*(.+)"#, escape_regexp(lang)), "i"));
    let mut view = CommentView { has_readonly: entries.iter().any(|e| e.keyval().is_some_and(|kv| kv.readonly)), items: Vec::new() };

    for (idx, entry) in entries.iter().enumerate() {
        if let Kind::Section { name, .. } = &entry.kind {
            // Only a section with keys under it (in its own file).
            let has_keys = entries[idx + 1..]
                .iter()
                .enumerate()
                .map(|(k, e)| (idx + 1 + k, e))
                .take_while(|(j, e)| !e.is_section() && same(*j, idx))
                .any(|(_, e)| e.is_keyval());
            if has_keys {
                view.items.push(CommentItem::Section { idx, name: name.clone() });
            }
            continue;
        }
        let Some(kv) = entry.keyval() else { continue };
        let value_type = comment_value_type(kv);
        let shape = if kv.is_quoted { None } else { value_shape(kv.orig_value.as_deref().unwrap_or(&kv.value)) };
        // The comments directly above, nearest first, up to the previous
        // key / section / structure line or the file's start.
        let above = || (0..idx).rev().take_while(|&i| !ends_block(&entries[i]) && same(i, idx)).map(|i| &entries[i]);
        // ... and the same block, ending at a blank line too.
        let block_above = || above().take_while(|e| !e.is_blank());

        // Description: "Key.lang - desc", else "Key - desc" in the comments
        // above; else the top of the comment block right above; else the
        // inline comment; else the comment right below; else the key's name.
        let mut description: Option<String> = None;
        let mut fallback: Option<String> = None;
        for text in above().filter_map(comment_text).filter(|t| !t.is_empty()) {
            let Some(rest) = strip_prefix_ci(text, &kv.key) else { continue };
            if let Some(m) = lang_desc.as_ref().and_then(|re| re.exec(rest)) {
                description = Some(js::trim(m.at(1)).to_string());
                break;
            }
            if fallback.as_deref().is_none_or(str::is_empty) {
                if let Some(m) = re!(r"^\s*[-:–—]\s*(.+)").exec(rest) {
                    fallback = Some(js::trim(m.at(1)).to_string());
                }
            }
        }
        let mut description = description.filter(|d| !d.is_empty()).or(fallback).filter(|d| !d.is_empty());
        if description.is_none() {
            for e in block_above() {
                match comment_text(e) {
                    Some("") => break,
                    Some(text) => description = Some(text.to_string()),
                    None => {}
                }
            }
        }
        if description.is_none() {
            description = kv.inline_desc.clone().filter(|d| !d.is_empty());
        }
        if description.is_none() {
            description = entries[idx + 1..]
                .iter()
                .enumerate()
                .take_while(|(k, e)| !ends_block(e) && !e.is_blank() && same(idx + 1 + k, idx))
                .filter_map(|(_, e)| comment_text(e))
                .find(|t| !t.is_empty())
                .map(str::to_string);
        }
        let description = truncate_description(&description.unwrap_or_else(|| readable_key_name(&kv.key)));

        // Choices: repeated `"value" : desc` (or `"value".lang : desc`)
        // lines above a plain text value; two or more make pills.
        let mut options = None;
        if value_type == SchemaType::String && !kv.readonly && shape.is_none() {
            // value → (desc in the UI language, desc without a language)
            let mut found: IndexMap<String, (Option<String>, Option<String>)> = IndexMap::new();
            for text in block_above().filter_map(comment_text).filter(|t| !t.is_empty()) {
                if let Some(m) = lang_option.as_ref().and_then(|re| re.exec(text)) {
                    found.entry(m.at(1).to_string()).or_default().0 = Some(js::trim(m.at(2)).to_string());
                    continue;
                }
                if let Some(m) = re!(r#"^"(.+?)"\s*[:：\-–—]\s*(.+)"#).exec(text) {
                    let slot = &mut found.entry(m.at(1).to_string()).or_default().1;
                    if slot.as_deref().is_none_or(str::is_empty) {
                        *slot = Some(js::trim(m.at(2)).to_string());
                    }
                }
            }
            if found.len() >= 2 {
                options = Some(
                    found
                        .into_iter()
                        .rev()
                        .map(|(value, (in_lang, plain))| {
                            let label = in_lang.filter(|l| !l.is_empty()).or(plain.filter(|l| !l.is_empty())).unwrap_or_else(|| value.clone());
                            CommentOption { value, label }
                        })
                        .collect(),
                );
            }
        }

        // Gating, on the dependency's own value (gate_value); a value that
        // isn't a plain scalar never gates.
        let mut disabled = false;
        // 1. An "Active when Key = "Value"" comment above.
        for text in block_above().filter_map(comment_text).filter(|t| !t.is_empty()) {
            if let Some(m) = re!(r#"(\w+)\s*=\s*"(.+?)""#).exec(text) {
                let dep = entries.iter().enumerate().find_map(|(j, e)| e.keyval().filter(|d| d.key == m.at(1) && same(j, idx)));
                if let Some(value) = dep.and_then(gate_value) {
                    disabled = value != m.at(2);
                }
                break;
            }
        }
        // 2. The section's Enable* switch above (not for the switch itself).
        if !disabled && !is_enable_key(&kv.key) {
            for i in (0..idx).rev() {
                let e = &entries[i];
                if e.is_section() || !same(i, idx) {
                    break;
                }
                if let Some(switch) = e.keyval().filter(|s| is_enable_key(&s.key)) {
                    disabled = gate_value(switch).as_deref() == Some("false");
                    break;
                }
            }
        }

        view.items.push(CommentItem::Row(CommentRowView {
            idx,
            key: kv.key.clone(),
            value: kv.value.clone(),
            orig_value: kv.orig_value.clone(),
            is_quoted: kv.is_quoted,
            readonly: kv.readonly,
            value_type,
            badge: shape.map_or(value_type.as_str(), |s| s.as_str()),
            description,
            options,
            disabled,
        }));
    }
    view
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

/// The localized lines of a failed save (`{file}` / `{line}` filled in).
pub struct SaveFailureTexts<'a> {
    pub syntax_error_line: &'a str,
    pub syntax_error: &'a str,
    pub generic: &'a str,
}

/// One file that failed to save → `(title, detail)` for the error toast
/// (ConfigEditorModal.jsx describeSaveFailure). The saver refuses a
/// config.lua that no longer parses with "Lua syntax error in <path>:
/// [line:col] <msg>" (no `[l:c]` when the parser gave no position): that
/// becomes the localized title naming the line, the parser's own (English)
/// message the detail. Any other failure is `<generic>: <file>` with the raw
/// reason.
pub fn describe_save_failure(file_name: &str, reason: &str, texts: &SaveFailureTexts) -> (String, String) {
    if let Some(m) = re!(r"^Lua syntax error in (.+?): (?:\[(\d+):\d+\]\s*)?([\s\S]*)$").exec(reason) {
        let line = m.get(2);
        let template = if line.is_some() { texts.syntax_error_line } else { texts.syntax_error };
        let title = template.replace("{file}", file_name).replace("{line}", line.unwrap_or(""));
        return (title, js::trim(m.at(3)).to_string());
    }
    (format!("{}: {}", texts.generic, file_name), js::trim(reason).to_string())
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

/// A <textarea> reports its value with every CRLF and lone CR turned into
/// LF, so a decoded Lua `\r\n` / `\r` would be saved as `\n` after any edit
/// (StringListInput.jsx restoreLineBreaks). Given the value before the edit
/// and the textarea's value after it, this puts the CRs back: the unchanged
/// text before and after the edit keeps its original breaks exactly, and a
/// break typed in the edited part takes the value's own style when all its
/// breaks are alike (CRLF or CR), else LF.
pub fn restore_line_breaks(prev: &str, next: &str) -> String {
    if !prev.contains('\r') || next.contains('\r') {
        return next.to_string();
    }
    let norm = prev.replace("\r\n", "\n").replace('\r', "\n");
    if next == norm {
        return prev.to_string();
    }
    let old: Vec<char> = prev.chars().collect();
    let norm: Vec<char> = norm.chars().collect();
    let new: Vec<char> = next.chars().collect();
    // start[i]: where normalized char i begins in `old` (a CRLF is one char).
    let mut start = Vec::with_capacity(norm.len() + 1);
    let mut i = 0;
    while i < old.len() {
        start.push(i);
        if old[i] == '\r' && old.get(i + 1) == Some(&'\n') {
            i += 1;
        }
        i += 1;
    }
    start.push(old.len());
    let mut p = 0;
    while p < norm.len() && p < new.len() && norm[p] == new[p] {
        p += 1;
    }
    let mut s = 0;
    while s < norm.len() - p && s < new.len() - p && norm[norm.len() - 1 - s] == new[new.len() - 1 - s] {
        s += 1;
    }
    let crlf = prev.matches("\r\n").count();
    let cr = prev.matches('\r').count() - crlf;
    let lf = prev.matches('\n').count() - crlf;
    let nl = if cr == 0 && lf == 0 {
        "\r\n"
    } else if crlf == 0 && lf == 0 {
        "\r"
    } else {
        "\n"
    };
    let typed: String = new[p..new.len() - s].iter().collect::<String>().replace('\n', nl);
    let head: String = old[..start[p]].iter().collect();
    let tail: String = old[start[norm.len() - s]..].iter().collect();
    format!("{head}{typed}{tail}")
}

/// The colour a picker shows for a stored value (ColorPicker.jsx): `#rrggbb`
/// as is, `rrggbb` and `#rgb` expanded, anything else black.
pub fn color_swatch(value: &str) -> String {
    let t = js::trim(value);
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    match (t.strip_prefix('#'), t.len()) {
        (Some(h), 7) if hex(h) => t.to_lowercase(),
        (None, 6) if hex(t) => format!("#{}", t.to_lowercase()),
        (Some(h), 4) if hex(h) => format!("#{}", h.chars().flat_map(|c| [c, c]).collect::<String>().to_lowercase()),
        _ => "#000000".to_string(),
    }
}

/// A multi-select's items after toggling `v`: the schema's options in their
/// order, then the items already in the value that aren't options (a custom
/// entry, an option the schema dropped), so a toggle never wipes them.
pub fn multi_select_toggle(current: &[String], option_values: &[String], v: &str) -> Vec<String> {
    let mut selected: Vec<&str> = Vec::new();
    for item in current {
        if !selected.contains(&item.as_str()) {
            selected.push(item);
        }
    }
    if let Some(k) = selected.iter().position(|s| *s == v) {
        selected.remove(k);
    } else {
        selected.push(v);
    }
    let mut ordered: Vec<String> = option_values.iter().filter(|o| selected.contains(&o.as_str())).cloned().collect();
    ordered.extend(current.iter().filter(|item| !option_values.contains(item) && selected.contains(&item.as_str())).cloned());
    ordered
}

/// `parseInt(s, 10)`: leading whitespace, a sign, then as many digits as
/// there are; NaN for none.
pub fn parse_int10(s: &str) -> f64 {
    let t = js::trim_start(s);
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return f64::NAN;
    }
    let n = digits[..end].parse::<f64>().unwrap_or(f64::NAN);
    if neg {
        -n
    } else {
        n
    }
}

/// Where a slider's thumb sits for the stored value (min when it isn't a
/// number).
pub fn slider_position(value: &str, min: f64, is_int: bool) -> f64 {
    let n = if is_int { parse_int10(value) } else { js::parse_float(value) };
    if n.is_nan() {
        min
    } else {
        n
    }
}

/// A slider value as stored (SliderInput.jsx commit): rounded to its
/// precision, then clamped with the save-time rule. A float at or past a
/// bound isn't rounded first: it becomes the bound itself, so a tiny max
/// (0.00004) never rounds to 0.
pub fn slider_commit(raw: &str, min: f64, max: f64, ty: &str) -> String {
    let n = js::number_from_str(raw);
    let rounded = if ty == "int" {
        js::number_to_string(js::math_round(n))
    } else if n <= min || n >= max {
        js::number_to_string(n)
    } else {
        js::number_to_string(js::parse_float(&js::to_fixed_any(n, 4)))
    };
    clamp_to_range(&rounded, Some(min), Some(max), Some(ty))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_logic::config_parser::{normalize_schema, parse_config_file, ParseOptions, Syntax};
    use crate::ui_logic::readonly_preview::{readonly_full_value, readonly_tooltip};
    use serde_json::json;

    fn lua(text: &str) -> Vec<Entry> {
        parse_config_file(text, ParseOptions { syntax: Some(Syntax::Lua), strict: None })
    }

    fn ini(text: &str) -> Vec<Entry> {
        parse_config_file(text, ParseOptions { syntax: Some(Syntax::Ini), strict: None })
    }

    fn table(lines: &[&str]) -> String {
        let mut all = vec!["local Config = {"];
        all.extend_from_slice(lines);
        all.extend_from_slice(&["}", "return Config", ""]);
        all.join("\n")
    }

    fn def(v: Value) -> KeyDef {
        KeyDef(v.as_object().unwrap().clone())
    }

    fn schema(v: Value) -> ConfigSchema {
        normalize_schema(&v).unwrap()
    }

    fn kv_of(entries: &[Entry], key: &str) -> Keyval {
        entries.iter().find_map(|e| e.keyval().filter(|kv| kv.key == key)).unwrap().clone()
    }

    /// `K = <value>` in a table, with its value then edited to `typed` and
    /// its original dropped when `orig` is false (a line switched on).
    fn kv(value: &str, typed: &str, orig: bool) -> Keyval {
        let mut kv = kv_of(&lua(&table(&[&format!("    K = {value},")])), "K");
        kv.value = typed.to_string();
        if !orig {
            kv.orig_value = None;
        }
        kv
    }

    fn view(text: &str, s: &ConfigSchema) -> SchemaView {
        schema_view(s, &lua(text), "en", None, |_| true)
    }

    fn row<'a>(v: &'a SchemaView, key: &str) -> &'a SchemaRowView {
        v.sections.iter().flat_map(|s| &s.rows).find(|r| r.key_name == key).unwrap_or_else(|| panic!("no row {key}"))
    }

    fn has_row(v: &SchemaView, key: &str) -> bool {
        v.sections.iter().flat_map(|s| &s.rows).any(|r| r.key_name == key)
    }

    #[test]
    fn row_types_come_from_the_original_value() {
        assert_eq!(infer_row_type(Some(&def(json!({ "default": 5 }))), Some(&kv("5", "1,5", true))), "int");
        assert_eq!(infer_row_type(Some(&def(json!({ "type": "number" }))), Some(&kv("1.5", "fast", true))), "float");
        assert_eq!(infer_row_type(Some(&def(json!({}))), Some(&kv("true", "x", true))), "bool");
        // A quoted value is text even when it looks numeric.
        assert_eq!(infer_row_type(Some(&def(json!({}))), Some(&kv("\"1234\"", "1234", true))), "string");
        // A known schema type always wins.
        assert_eq!(infer_row_type(Some(&def(json!({ "type": "text" }))), Some(&kv("5", "5", true))), "text");
        // A line switched on this session: its default decides, then its value.
        assert_eq!(infer_row_type(Some(&def(json!({ "default": 5 }))), Some(&kv("5", "5", false))), "int");
        assert_eq!(infer_row_type(Some(&def(json!({ "default": 2.5 }))), Some(&kv("2.5", "2.5", false))), "float");
        assert_eq!(infer_row_type(Some(&def(json!({ "default": true }))), Some(&kv("true", "true", false))), "bool");
        assert_eq!(infer_row_type(Some(&def(json!({ "default": "10" }))), Some(&kv("10", "10", false))), "string");
        assert_eq!(infer_row_type(Some(&def(json!({}))), Some(&kv("3", "3", false))), "int");
        // A read-only value: its shape, or its own value.
        let ro = lua(&table(&["    L = {", "        \"a\",", "    },", "    T = {", "        A = 1,", "    },", "    W = 800, H = 600,"]));
        assert_eq!(infer_row_type(Some(&def(json!({}))), Some(&kv_of(&ro, "L"))), "list");
        assert_eq!(infer_row_type(Some(&def(json!({}))), Some(&kv_of(&ro, "T"))), "table");
        assert_eq!(infer_row_type(Some(&def(json!({}))), Some(&kv_of(&ro, "W"))), "int");
    }

    #[test]
    fn eval_results_print_whole_numbers_without_float_noise() {
        assert_eq!(format_eval_result(1.1 * 100.0), "110");
        assert_eq!(format_eval_result(0.07 * 100.0), "7");
        assert_eq!(format_eval_result(4.9 * 100.0), "490");
        assert_eq!(format_eval_result(-1.1 * 100.0), "-110");
        assert_eq!(format_eval_result(70.0), "70");
        assert_eq!(format_eval_result(52.5), "52.50");
        assert_eq!(format_eval_result(0.125), "0.13");
        assert_eq!(format_eval_result(1e6 + 0.0001), "1000000.00");
        assert_eq!(format_eval_result(1234567890123.0), "1234567890123");
        // toFixed keeps the sign of a small negative result.
        assert_eq!(format_eval_result(-0.004), "-0.00");
        assert_eq!(format_eval_result(-0.0), "0");
    }

    #[test]
    fn eval_counts_a_value_that_is_not_a_number_as_zero() {
        let f_to_c = "{value} °F = {eval: (value - 32) * 5 / 9} °C";
        // A field being retyped, a lone minus sign, a bool, a table preview.
        assert_eq!(interpolate_description(f_to_c, ""), " °F = -17.78 °C");
        assert_eq!(interpolate_description(f_to_c, "-"), "- °F = -17.78 °C");
        assert_eq!(interpolate_description("{eval: value * 60} s", "true"), "0 s");
        assert_eq!(interpolate_description("{eval: value + 1}", "{ \"a\", \"b\" }"), "1");
        assert_eq!(interpolate_description("{eval: value * 2}", ""), "0");
        // A number still counts as itself; a result that isn't finite keeps the token.
        assert_eq!(interpolate_description("{eval: value * 2}", "-3"), "-6");
        assert_eq!(interpolate_description("{eval: 1000 / value}", ""), "{eval: 1000 / value}");
        // An optional key switched off with no default computes with 0.
        let s = schema(json!({ "configFile": "config.lua", "sections": { "S": { "keys": {
            "On": { "type": "bool" },
            "HeatWarning": { "type": "int", "optional": true, "description": "{eval: (value - 32) * 5 / 9} °C" },
        } } } }));
        let v = view(&table(&["    On = true,"]), &s);
        let heat = row(&v, "HeatWarning");
        assert!(!heat.is_present);
        assert_eq!(heat.description, "-17.78 °C");
    }

    #[test]
    fn descriptions_fill_value_and_eval() {
        let s = schema(json!({ "configFile": "config.lua", "sections": { "S": { "keys": {
            "DamageMul": { "type": "float", "widget": "slider", "min": 0.1, "max": 5, "step": 0.1, "description": "Deals {eval: value * 100}% of normal damage." },
            "Carry": { "type": "int", "description": "Max carry {eval: 35 * (1 + value / 100)} kg" },
            "Bad": { "type": "int", "description": "{eval: alert(1)} stays, {value} fills" },
        } } } }));
        let v = view(&table(&["    DamageMul = 1.1,", "    Carry = 50,", "    Bad = 3,"]), &s);
        assert_eq!(row(&v, "DamageMul").description, "Deals 110% of normal damage.");
        assert_eq!(row(&v, "Carry").description, "Max carry 52.50 kg");
        assert_eq!(row(&v, "Bad").description, "{eval: alert(1)} stays, 3 fills");
        // A read-only row uses its own value.
        let s = schema(json!({ "configFile": "c.lua", "sections": { "S": { "keys": {
            "DayLength": { "type": "int", "description": "{value} min = {eval: value * 60} s" },
        } } } }));
        let v = view("local C = {\n  DayLength = 30, NightLength = 10,\n}\nreturn C\n", &s);
        assert_eq!(row(&v, "DayLength").description, "30 min = 1800 s");
    }

    const RO_CONFIG: &str = "local Config = {\n    Enabled = true,\n    AllowedWeapons = {\n        \"Pistol\",\n        \"Rifle\",\n    },\n    Width = 800, Height = 600,\n}\nreturn Config\n";

    fn ro_schema(collapsed: Option<bool>) -> ConfigSchema {
        let mut section = json!({ "label": "General", "keys": {
            "Enabled": { "type": "bool" }, "AllowedWeapons": { "type": "list" }, "Width": { "type": "int" },
        } });
        if let Some(c) = collapsed {
            section["collapsed"] = json!(c);
        }
        schema(json!({ "configFile": "config.lua", "sections": { "General": section } }))
    }

    #[test]
    fn read_only_rows_show_their_own_value_and_one_note() {
        let s = ro_schema(None);
        let v = view(RO_CONFIG, &s);
        assert!(v.readonly_visible);
        let list = row(&v, "AllowedWeapons");
        assert!(list.readonly && list.widget_disabled && !list.section_gated);
        assert_eq!(list.ty, "list");
        assert_eq!(readonly_preview(&list.current_value, list.is_quoted), "{ \"Pistol\", \"Rifle\" }");
        assert_eq!(readonly_tooltip(&list.current_value), "{\n    \"Pistol\",\n    \"Rifle\",\n}");
        let width = row(&v, "Width");
        assert_eq!((width.ty, width.readonly), ("int", true));
        assert_eq!(readonly_preview(&width.current_value, false), "800");
        assert_eq!(readonly_full_value(&width.current_value, false), "800, Height = 600");
        assert!(!row(&v, "Enabled").readonly);

        // No note without read-only rows on screen: folded, or filtered away.
        let plain = schema(json!({ "configFile": "c.lua", "sections": { "S": { "keys": { "A": { "type": "int" } } } } }));
        assert!(!view("local C = {\n  A = 1,\n}\nreturn C\n", &plain).readonly_visible);
        let folded = ro_schema(Some(true));
        let open = initial_open_sections(&folded);
        let v = schema_view(&folded, &lua(RO_CONFIG), "en", None, |id| open[id]);
        assert!(!v.readonly_visible && v.sections[0].rows.is_empty() && !v.sections[0].is_open);
        let matcher = KeyMatcher::new("Enabled", "en");
        let v = schema_view(&s, &lua(RO_CONFIG), "en", Some(&matcher), |_| false);
        assert!(!v.readonly_visible);
        assert_eq!(v.sections[0].rows.iter().map(|r| r.key_name.as_str()).collect::<Vec<_>>(), ["Enabled"]);
    }

    #[test]
    fn many_sections_start_folded_and_search_forces_matches_open() {
        let mut sections = serde_json::Map::new();
        let mut lines = Vec::new();
        for i in 1..=11 {
            sections.insert(format!("Sec{i}"), json!({ "label": format!("Section {i}"), "keys": { format!("Key{i}"): { "type": "int" } } }));
            lines.push(format!("    Key{i} = {i},"));
        }
        let s = schema(json!({ "configFile": "config.lua", "sections": sections }));
        let open = initial_open_sections(&s);
        assert!(open.values().all(|o| !o));
        let text = table(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        let v = schema_view(&s, &lua(&text), "en", None, |id| open[id]);
        assert!(!has_row(&v, "Key3"));
        let v = schema_view(&s, &lua(&text), "en", None, |id| id == "Sec3");
        assert!(has_row(&v, "Key3") && v.sections[2].is_open);
        let matcher = KeyMatcher::new("Key4", "en");
        let v = schema_view(&s, &lua(&text), "en", Some(&matcher), |_| false);
        assert_eq!(v.sections.len(), 1);
        assert!(v.sections[0].is_open && has_row(&v, "Key4"));
    }

    #[test]
    fn search_counts_only_keys_with_a_row() {
        let s = schema(json!({ "configFile": "config.lua", "sections": {
            "General": { "label": "General", "keys": { "MaxHealth": { "type": "int", "label": "Max health" } } },
            "Stamina": { "label": "Stamina", "keys": {
                "MaxStamina": { "type": "int" }, "Regen": { "type": "int" }, "Boost": { "type": "int", "optional": true, "default": 2 },
            } },
        } }));
        let entries = lua("local Config = {\n    MaxHealth = 100,\n}\nreturn Config\n");
        let regen = KeyMatcher::new("regen", "en");
        assert!(schema_view(&s, &entries, "en", Some(&regen), |_| true).no_match);
        let stamina = KeyMatcher::new("stamina", "en");
        let v = schema_view(&s, &entries, "en", Some(&stamina), |_| true);
        assert!(!v.no_match);
        assert_eq!(v.sections.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["Stamina"]);
        let boost = row(&v, "Boost");
        assert!(boost.is_optional && !boost.is_present && boost.widget_disabled && !boost.section_gated);
        assert_eq!(boost.current_value, "2");
    }

    #[test]
    fn non_string_schema_text_falls_back_to_the_key_name() {
        let s = schema(json!({ "configFile": "config.lua", "sections": { "S": { "label": { "en": { "x": 1 } }, "keys": {
            "Speed": { "type": "int", "label": { "en": {} }, "description": { "en": 5 } },
            "Rate": { "type": "int", "description": { "en": ["a", "b"] } },
        } } } }));
        let v = view(&table(&["    Speed = 1,", "    Rate = 2,"]), &s);
        assert_eq!(v.sections[0].label, "S");
        assert_eq!((row(&v, "Speed").label.as_str(), row(&v, "Speed").description.as_str()), ("Speed", ""));
        assert_eq!(row(&v, "Rate").description, "");
    }

    fn gated_config(enabled: &str) -> String {
        table(&[
            &format!("  Enabled = {enabled},"),
            "  Speed = 5,",
            "  Fast = true,",
            "  Mode = \"a\",",
            "  Tint = \"#ff0000\",",
            "  Extra = 3,",
        ])
    }

    #[test]
    fn an_enable_key_gates_its_section() {
        let s = schema(json!({ "configFile": "c.lua", "sections": { "S": { "label": "S", "enableKey": "Enabled", "keys": {
            "Enabled": { "type": "bool" }, "Speed": { "type": "int", "default": 1 }, "Fast": { "type": "bool" },
            "Mode": { "type": "select", "options": [{ "value": "a" }, { "value": "b" }] }, "Tint": { "type": "color" },
            "Extra": { "type": "int", "optional": true, "default": 3 }, "Other": { "type": "int", "optional": true, "default": 1 },
        } } } }));
        let off = view(&gated_config("false"), &s);
        for key in ["Speed", "Fast", "Mode", "Tint", "Extra", "Other"] {
            let r = row(&off, key);
            assert!(r.section_gated && r.widget_disabled && !r.can_reset, "{key}");
        }
        assert!(!row(&off, "Enabled").widget_disabled);
        let on = view(&gated_config("true"), &s);
        let speed = row(&on, "Speed");
        assert!(!speed.widget_disabled && speed.can_reset);
        assert_eq!(speed.default_str.as_deref(), Some("1"));
        let other = row(&on, "Other");
        assert!(other.widget_disabled && !other.section_gated && !other.is_present);
        assert!(!row(&on, "Extra").can_reset);

        // A read-only gate compares its own value.
        let s = schema(json!({ "configFile": "config.lua", "sections": { "S": { "label": "S", "enableKey": "Enabled", "keys": {
            "Enabled": { "type": "bool" }, "Speed": { "type": "int" },
        } } } }));
        assert!(row(&view(&table(&["    Enabled = false, Debug = false,", "    Speed = 5,"]), &s), "Speed").widget_disabled);
        assert!(!row(&view(&table(&["    Enabled = true, Debug = false,", "    Speed = 5,"]), &s), "Speed").widget_disabled);
        let closing = "local Config = {\n    Speed = 5,\n    Enabled = false }\nreturn Config\n";
        assert!(row(&view(closing, &s), "Speed").widget_disabled);
    }

    #[test]
    fn show_when_follows_its_dependency() {
        let s = schema(json!({ "configFile": "config.lua", "sections": { "S": { "label": "S", "keys": {
            "Mode": { "type": "string" }, "HardBonus": { "type": "int", "showWhen": { "Mode": "Hard" } },
        } } } }));
        assert!(has_row(&view(&table(&["    Mode = \"Hard\", Other = 1,", "    HardBonus = 1,"]), &s), "HardBonus"));
        assert!(!has_row(&view(&table(&["    Mode = \"Easy\", Other = 1,", "    HardBonus = 1,"]), &s), "HardBonus"));
        // A read-only dependency without a plain value never hides it.
        assert!(has_row(&view(&table(&["    Mode = { \"Hard\" }, Other = 1,", "    HardBonus = 1,"]), &s), "HardBonus"));
        // A dependency the file lacks hides it; a search shows it anyway.
        assert!(!has_row(&view(&table(&["    HardBonus = 1,"]), &s), "HardBonus"));
        let m = KeyMatcher::new("bonus", "en");
        assert!(has_row(&schema_view(&s, &lua(&table(&["    HardBonus = 1,"])), "en", Some(&m), |_| true), "HardBonus"));
    }

    fn comment(entries: &[Entry]) -> CommentView {
        comment_view(entries, &vec![0; entries.len()], "en")
    }

    fn crow<'a>(v: &'a CommentView, key: &str) -> &'a CommentRowView {
        v.items
            .iter()
            .find_map(|i| match i {
                CommentItem::Row(r) if r.key == key => Some(r),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no row {key}"))
    }

    #[test]
    fn comment_rows_find_their_descriptions() {
        let v = comment(&lua(&table(&[
            "    -- Speed.en - English speed",
            "    -- Speed - plain speed",
            "    Speed = 5,",
            "    -- Limit - first",
            "    -- the block's top line",
            "    Max = 3,",
            "",
            "    -- Top of the block",
            "    -- second line",
            "    Rate = 1,",
            "    Inline = 2, -- from the same line",
            "    Below = 4,",
            "    -- below it",
            "",
            "    maxHealth_bonus = 1,",
        ])));
        assert_eq!(crow(&v, "Speed").description, "English speed");
        assert_eq!(crow(&v, "Max").description, "Limit - first");
        assert_eq!(crow(&v, "Rate").description, "Top of the block");
        assert_eq!(crow(&v, "Inline").description, "from the same line");
        assert_eq!(crow(&v, "Below").description, "below it");
        assert_eq!(crow(&v, "maxHealth_bonus").description, "max Health bonus");

        // An INI key holding regex syntax is a literal.
        let e = ini("[Settings]\n; +Paths - folders to scan\n+Paths = a\nC++ = on\n");
        let v = comment_view(&e, &vec![0; e.len()], "zh-TW");
        assert_eq!(crow(&v, "+Paths").description, "folders to scan");
        assert_eq!(crow(&v, "C++").description, "C++");
        // Case-insensitive like the JS `i` regex.
        let v = comment(&lua(&table(&["    -- SPEED - loud", "    speed = 1,"])));
        assert_eq!(crow(&v, "speed").description, "loud");
    }

    #[test]
    fn comment_descriptions_cut_whole_characters() {
        let fire = "\u{1F525}";
        let desc = format!("{}{fire} hot stuff", "a".repeat(59));
        let v = comment(&lua(&table(&[&format!("    -- Rate - {desc}"), "    Rate = 5,"])));
        assert_eq!(crow(&v, "Rate").description, format!("{}...", "a".repeat(59)));
        let desc = format!("{}{fire} more text", "a".repeat(58));
        let v = comment(&lua(&table(&[&format!("    -- Rate - {desc}"), "    Rate = 5,"])));
        assert_eq!(crow(&v, "Rate").description, format!("{}{fire}...", "a".repeat(58)));
    }

    #[test]
    fn comment_rows_type_badge_and_choices() {
        let v = comment(&lua(&table(&[
            "  -- Password - server password",
            "  Password = \"1234\",",
            "  -- Port - server port",
            "  Port = 7777,",
            "  -- Weapons - allowed weapon list",
            "  Weapons = {",
            "    \"Pistol\",",
            "  },",
            "  -- Width - window size",
            "  Width = 800, Height = 600,",
            "  -- Loadout - starting gear",
            "  Loadout = {",
            "    Primary = \"Rifle\",",
            "  },",
            "  -- \"Easy\" : relaxed",
            "  -- \"Easy\".en : relaxed (en)",
            "  -- \"Hard\" : brutal",
            "  Mode = \"Easy\",",
        ])));
        assert!(v.has_readonly);
        let pw = crow(&v, "Password");
        assert_eq!((pw.value_type, pw.badge), (SchemaType::String, "string"));
        assert_eq!(crow(&v, "Port").badge, "int");
        assert_eq!((crow(&v, "Weapons").badge, crow(&v, "Weapons").readonly), ("list", true));
        assert_eq!(crow(&v, "Width").badge, "int");
        assert_eq!(crow(&v, "Loadout").badge, "table");
        let mode = crow(&v, "Mode");
        let options = mode.options.as_ref().unwrap();
        assert_eq!(options.iter().map(|o| (o.value.as_str(), o.label.as_str())).collect::<Vec<_>>(), [("Easy", "relaxed (en)"), ("Hard", "brutal")]);
        // No "Mode - ..." line: the top of the comment block above.
        assert_eq!(mode.description, "\"Easy\" : relaxed");
    }

    #[test]
    fn comment_rows_gate_within_their_own_file() {
        let v = comment(&lua("-- ==[ Combat ]==\nEnableCombat = false\nDamage = 5\nMode = \"Hard\"\n"));
        assert!(crow(&v, "Damage").disabled && crow(&v, "Mode").disabled && !crow(&v, "EnableCombat").disabled);

        let on = comment(&lua(&table(&["    Mode = \"Fixed\", Other = 1,", "    -- Active when Mode = \"Fixed\"", "    FixedRadius = 1800,"])));
        assert!(!crow(&on, "FixedRadius").disabled);
        let off = comment(&lua(&table(&["    Mode = \"Free\", Other = 1,", "    -- Active when Mode = \"Fixed\"", "    FixedRadius = 1800,"])));
        assert!(crow(&off, "FixedRadius").disabled);
        let table_dep = comment(&lua(&table(&["    Mode = { \"Fixed\" }, Other = 1,", "    -- Active when Mode = \"Fixed\"", "    FixedRadius = 1800,"])));
        assert!(!crow(&table_dep, "FixedRadius").disabled);
        assert!(crow(&comment(&lua(&table(&["    EnableRadius = false, RadiusMode = \"Fixed\",", "    Speed = 2,"]))), "Speed").disabled);
        assert!(!crow(&comment(&lua(&table(&["    EnableRadius = true, RadiusMode = \"Fixed\",", "    Speed = 2,"]))), "Speed").disabled);

        // Two files: nothing crosses from one into the next.
        let two = |a: &str, b: &str| {
            let (a, b) = (ini(a), ini(b));
            let files: Vec<usize> = std::iter::repeat_n(0, a.len()).chain(std::iter::repeat_n(1, b.len())).collect();
            comment_view(&[a, b].concat(), &files, "en")
        };
        let v = two("EnableDebug = false\nDebugLevel = 2\n", "OpenMenu = F6\nMenuScale = 1.0\n");
        assert!(crow(&v, "DebugLevel").disabled && !crow(&v, "OpenMenu").disabled && !crow(&v, "MenuScale").disabled);
        let v = two("[Main]\nSpeed = 1\n[Unused]\n", "Volume = 5\n");
        let headers: Vec<&str> = v.items.iter().filter_map(|i| match i {
            CommentItem::Section { name, .. } => Some(name.as_str()),
            _ => None,
        }).collect();
        assert_eq!(headers, ["Main"]);
        let v = two("Mode = Easy\n", "Mode = Hard\n; Active when Mode = \"Hard\"\nBonus = 3\n");
        assert!(!crow(&v, "Bonus").disabled);
    }

    #[test]
    fn line_breaks_come_back() {
        assert_eq!(restore_line_breaks("a\nb", "a\nbc"), "a\nbc");
        assert_eq!(restore_line_breaks("a\r\nb", "a\r\nbc"), "a\r\nbc");
        assert_eq!(restore_line_breaks("a\r\nb\rc\nd", "a\nb\nc\nd"), "a\r\nb\rc\nd");
        assert_eq!(restore_line_breaks("a\r\nb", "a\nbc"), "a\r\nbc");
        assert_eq!(restore_line_breaks("x\ry", "x!\ny"), "x!\ry");
        assert_eq!(restore_line_breaks("a\r\nb\rc\nd", "a\nb\nc\nd!"), "a\r\nb\rc\nd!");
        assert_eq!(restore_line_breaks("a\r\nb\rc\nd", "A\nb\nc\nd"), "A\r\nb\rc\nd");
        assert_eq!(restore_line_breaks("a\r\nb", "a\nb\nc"), "a\r\nb\r\nc");
        assert_eq!(restore_line_breaks("a\rb", "a\n\nb"), "a\r\rb");
        assert_eq!(restore_line_breaks("a\r\nb\nc", "a\nb\nc\nd"), "a\r\nb\nc\nd");
        assert_eq!(restore_line_breaks("a\r\nb", "ab"), "ab");
        assert_eq!(restore_line_breaks("a\r\n\r\nb", "a\nb"), "a\r\nb");
        assert_eq!(restore_line_breaks("a\r\nb", ""), "");
    }

    #[test]
    fn widget_values() {
        assert_eq!(color_swatch("#3B82F6"), "#3b82f6");
        assert_eq!(color_swatch(" 3b82f6 "), "#3b82f6");
        assert_eq!(color_swatch("#fA0"), "#ffaa00");
        assert_eq!(color_swatch("red"), "#000000");
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let options = s(&["Fire", "Ice", "Poison"]);
        assert_eq!(multi_select_toggle(&s(&["Custom", "Ice"]), &options, "Fire"), s(&["Fire", "Ice", "Custom"]));
        assert_eq!(multi_select_toggle(&s(&["Fire", "Ice"]), &options, "Fire"), s(&["Ice"]));
        assert_eq!(slider_position("2.5", 0.0, true), 2.0);
        assert_eq!(slider_position("x", 0.5, false), 0.5);
        assert_eq!(slider_commit("0.123456", 0.0, 1.0, "float"), "0.1235");
        assert_eq!(slider_commit("7.6", 0.0, 5.0, "int"), "5");
        assert_eq!(slider_commit("0.00004", 0.0, 0.00004, "float"), "0.00004");
    }
}
