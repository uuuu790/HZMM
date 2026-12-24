//! The renderer's Vitest suites for the config editor's logic
//! (tests/renderer/*.test.js), ported one file per suite. A TS call that
//! "returns the same array" (a refusal) is `None` here; inputs the Rust types
//! can't express (`removeKeyvalAt(entries, -1)`, `parseLuaArray(123)`) are
//! left out.

use super::config_parser::*;
use super::widget_helpers::*;
use serde_json::Value;

mod bugfix_f;
mod editor_safety;
mod fix_parser;
mod keybind;
mod parser;
mod root_model;
mod save_safety;

/// parseConfigFile(text): the syntax sniffed.
fn parse(text: &str) -> Vec<Entry> {
    parse_config_file(text, ParseOptions::default())
}

/// parseConfigFile(text, { syntax }).
fn parse_as(text: &str, syntax: Syntax) -> Vec<Entry> {
    parse_config_file(text, ParseOptions { syntax: Some(syntax), strict: None })
}

fn lua(text: &str) -> Vec<Entry> {
    parse_as(text, Syntax::Lua)
}

fn ini(text: &str) -> Vec<Entry> {
    parse_as(text, Syntax::Ini)
}

fn kvs(entries: &[Entry]) -> Vec<&Keyval> {
    entries.iter().filter_map(Entry::keyval).collect()
}

fn keys(entries: &[Entry]) -> Vec<&str> {
    entries.iter().filter_map(Entry::keyval).map(|k| k.key.as_str()).collect()
}

/// The first keyval with this key.
fn kv<'a>(entries: &'a [Entry], key: &str) -> &'a Keyval {
    entries.iter().filter_map(Entry::keyval).find(|k| k.key == key).unwrap_or_else(|| panic!("no keyval {key}"))
}

fn kv_index(entries: &[Entry], key: &str) -> usize {
    entries.iter().position(|e| e.keyval().is_some_and(|k| k.key == key)).unwrap_or_else(|| panic!("no keyval {key}"))
}

fn value_at(entries: &[Entry], idx: Option<usize>) -> Option<&str> {
    idx.and_then(|i| entries.get(i)).and_then(Entry::keyval).map(|k| k.value.as_str())
}

/// `entries[i] = { ...entries[i], value }`.
fn set_value(entries: &mut [Entry], idx: usize, value: &str) {
    entries[idx].keyval_mut().expect("a keyval").value = value.to_string();
}

/// The same entries with every line of `key` set to `value` (readonly ones
/// too: the serializer must ignore that).
fn edit(entries: &[Entry], key: &str, value: &str) -> Vec<Entry> {
    let mut out = entries.to_vec();
    for e in &mut out {
        if let Some(kv) = e.keyval_mut().filter(|k| k.key == key) {
            kv.value = value.to_string();
        }
    }
    out
}

/// serializeConfig(prepareEntriesForSave(entries, keyDefMap)), the map built
/// from `schema_json` (None: comment mode).
fn save_with(entries: &[Entry], schema_json: Option<Value>) -> String {
    let map = schema_json.map(|s| build_entry_key_def_map(entries, Some(&schema(s))));
    serialize_config(&prepare_entries_for_save(entries, map.as_ref()))
}

/// A schema with one section `S` holding `keys`.
fn one(keys: Value) -> Value {
    serde_json::json!({ "sections": { "S": { "keys": keys } } })
}

/// `kind:name`, as the TS tests printed a configModel.
fn model(entries: &[Entry]) -> String {
    config_model(entries).key()
}

fn idx_of(entries: &[Entry], key: &str, section: &str) -> Option<usize> {
    resolve_entry_idx(&build_section_key_index(entries), section, key)
}

#[track_caller]
fn assert_lua_parses(text: &str) {
    if let Some(e) = crate::lua_syntax::lua_syntax_error(text) {
        panic!("does not parse ({e}):\n{text}");
    }
}

fn schema(v: Value) -> ConfigSchema {
    normalize_schema(&v).expect("a schema object")
}

fn key_def(v: Value) -> KeyDef {
    KeyDef(v.as_object().cloned().expect("a key definition object"))
}

fn opts(is_quoted: bool) -> AppendOptions {
    AppendOptions { is_quoted, ..Default::default() }
}

fn hint(section: &str) -> AppendOptions {
    AppendOptions { section_hint: Some(section.to_string()), ..Default::default() }
}

/// ConfigEditorModal + SchemaRow glue, reduced to what the tests drive
/// (the TS suites' `Editor` class).
struct Editor {
    syntax: Syntax,
    schema: ConfigSchema,
    entries: Vec<Entry>,
}

impl Editor {
    fn new(text: &str, schema_json: Value) -> Editor {
        Editor::with_file(text, schema_json, "config.lua")
    }

    fn with_file(text: &str, schema_json: Value, file: &str) -> Editor {
        let syntax = if file.ends_with(".ini") { Syntax::Ini } else { Syntax::Lua };
        Editor { syntax, schema: schema(schema_json), entries: parse_as(text, syntax) }
    }

    fn idx(&self, key: &str) -> Option<usize> {
        self.idx_in(key, "Main")
    }

    fn idx_in(&self, key: &str, section: &str) -> Option<usize> {
        idx_of(&self.entries, key, section)
    }

    fn value(&self, key: &str) -> Option<&str> {
        value_at(&self.entries, self.idx(key))
    }

    fn set(&mut self, key: &str, value: &str) {
        self.set_in(key, value, "Main");
    }

    fn set_in(&mut self, key: &str, value: &str, section: &str) {
        if let Some(i) = self.idx_in(key, section) {
            if let Some(kv) = self.entries[i].keyval_mut().filter(|k| !k.readonly) {
                kv.value = value.to_string();
            }
        }
    }

    /// false when the parser refused.
    fn toggle(&mut self, key: &str) -> bool {
        self.toggle_in(key, "Main")
    }

    fn toggle_in(&mut self, key: &str, section: &str) -> bool {
        let next = match self.idx_in(key, section) {
            Some(i) => remove_keyval_at(&self.entries, i),
            None => {
                let sec = &self.schema.sections[section];
                let def = &sec.keys[key];
                let index = build_section_key_index(&self.entries);
                let names: Vec<&str> = sec.keys.keys().map(String::as_str).collect();
                let section_hint = resolve_section_name(&index, section, &names);
                let seed = default_to_value_str(Some(def)).unwrap_or_else(|| typed_default_seed(def.ty(), def.options()));
                let is_quoted = self.syntax != Syntax::Ini
                    && key_def_needs_quote(Some(def), guess_value_type(&seed) == SchemaType::String);
                let opts = AppendOptions {
                    is_quoted,
                    format: Some(self.syntax),
                    section_hint: Some(section_hint),
                    section_id: None,
                };
                append_keyval(&self.entries, key, &seed, &opts)
            }
        };
        match next {
            Some(entries) => {
                self.entries = entries;
                true
            }
            None => false,
        }
    }

    fn key_def_map(&self) -> KeyDefMap {
        build_entry_key_def_map(&self.entries, Some(&self.schema))
    }

    fn reset(&mut self) {
        self.entries = reset_entries_to_defaults(&self.entries, Some(&self.key_def_map()));
    }

    /// Save, then re-open from the written text like the modal does.
    fn save(&mut self) -> String {
        let text = serialize_config(&prepare_entries_for_save(&self.entries, Some(&self.key_def_map())));
        self.entries = parse_as(&text, self.syntax);
        text
    }
}
