//! utils/widget-helpers.ts — small pure helpers shared by the config
//! editor's widgets and the editor itself: number checks, defaults, value
//! typing, and what saving / the footer reset do to the entries.

use super::config_parser::{
    guess_value_type, is_float, is_int, is_known_type, is_lua_table_literal, option_value, parse_lua_array,
    parse_lua_array_items, remove_keyvals_at, remove_keyvals_at_tracked, serialize_lua_array, value_needs_quote, Entry,
    KeyDef, KeyDefMap, Keyval, SchemaType, Syntax,
};
use super::keybind::normalize_keybind;
use crate::js;
use serde_json::Value;

/// Strict number check for an int / float value. Anything else (empty,
/// "ten", "1,5", "10 -- m") is never written to the file: widgets revert it
/// on blur and prepare_entries_for_save reverts whatever is left at save.
/// Finite only: Lua reads `1e999` as math.huge, which no setting expects.
pub fn is_valid_number(value: &str, ty: &str) -> bool {
    let form = if ty == "int" { is_int(value) } else { is_float(value) };
    form && js::number_from_str(value).is_finite()
}

/// Is `value` at the schema default? int / float compare numerically ("25"
/// equals a default of 25.0 / "25.0"); list / multi-select compare their
/// items (`{1, 2}` equals `{"1", "2"}`); everything else compares strings.
/// `ty` is the type the row edits the key as (infer_key_type) — it decides
/// for a key whose schema type is missing or unknown.
pub fn value_equals_default(value: &str, key_def: &KeyDef, ty: Option<SchemaType>) -> bool {
    let Some(def) = default_to_value_str(Some(key_def)) else { return false };
    let t: Option<&str> = if is_known_type(key_def.ty()) { key_def.ty() } else { ty.map(SchemaType::as_str).or(key_def.ty()) };
    if matches!(t, Some("int" | "float")) && is_float(value) && is_float(&def) {
        return js::number_from_str(value) == js::number_from_str(&def);
    }
    if matches!(t, Some("list" | "multi-select")) {
        if let (Some(a), Some(b)) = (parse_lua_array(value), parse_lua_array(&def)) {
            return a == b;
        }
    }
    value == def
}

/// A schema `default` in the string form entries store. Array defaults
/// (list / multi-select) become a Lua array literal that round-trips through
/// parse_lua_array (JSON numbers in them stay bare); floats keep at least one
/// decimal so 3.0 doesn't degrade to "3"; keybind defaults in the pre-1.4
/// format ("Numpad1") are converted, so they compare equal to the converted
/// value the editor shows. None when no default is declared.
pub fn default_to_value_str(key_def: Option<&KeyDef>) -> Option<String> {
    let key_def = key_def?;
    let def = key_def.default_value()?;
    if let Value::Array(items) = def {
        return Some(serialize_lua_array(items, None));
    }
    if key_def.ty() == Some("float") {
        if let Some(x) = def.as_f64().filter(|x| x.is_finite() && x.fract() == 0.0) {
            return Some(js::to_fixed_any(x, 1));
        }
    }
    if key_def.ty() == Some("keybind") {
        return Some(normalize_keybind(&js::value_to_string(def)));
    }
    Some(js::value_to_string(def))
}

/// Keybind values stored in the pre-1.4 format ("Ctrl+1", "Numpad1") in
/// UE4SS Key names. Only `value` changes: `orig_value` keeps the file's text,
/// so the line is rewritten on the next save, while the caller snapshots the
/// converted entries as "original" — opening the editor alone isn't an edit.
pub fn normalize_keybind_entries(entries: &[Entry], key_def_map: Option<&KeyDefMap>) -> Vec<Entry> {
    let Some(map) = key_def_map else { return entries.to_vec() };
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut e = e.clone();
            let is_keybind = map.get(&i).is_some_and(|d| d.key_def.ty() == Some("keybind"));
            if let Some(kv) = e.keyval_mut().filter(|kv| !kv.readonly && is_keybind && !kv.value.is_empty()) {
                kv.value = normalize_keybind(&kv.value);
            }
            e
        })
        .collect()
}

/// The seed for an optional key without a schema default. Strings / color /
/// keybind serialize quoted (`key = "",`) so empty is fine; numbers / bools /
/// lists serialize bare — empty would write `key = ,`. A key with `options`
/// (a select) seeds with its first option's value, so the file never holds
/// an off-list value.
pub fn typed_default_seed(ty: Option<&str>, options: Option<&Vec<Value>>) -> String {
    if !matches!(ty, Some("list" | "multi-select")) {
        if let Some(first) = options.and_then(|o| o.first()) {
            return option_value(first).map_or_else(|| "undefined".to_string(), js::value_to_string);
        }
    }
    match ty {
        Some("bool") => "false",
        Some("int") => "0",
        Some("float") => "0.0",
        Some("list" | "multi-select") => "{}",
        _ => "",
    }
    .to_string()
}

/// The parts of an entry infer_key_type reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct EntryView<'a> {
    pub value: Option<&'a str>,
    pub orig_value: Option<&'a str>,
    pub is_quoted: bool,
}

impl<'a> From<&'a Keyval> for EntryView<'a> {
    fn from(kv: &'a Keyval) -> Self {
        EntryView { value: Some(&kv.value), orig_value: kv.orig_value.as_deref(), is_quoted: kv.is_quoted }
    }
}

/// The type a schema row edits an entry as: a known schema type wins; an
/// unknown / missing one is inferred from the value the file had when it was
/// read (`orig_value`) — never from what is being typed — and a quoted value
/// is text even when it looks like a number. A key that is absent, or a line
/// switched on in this session (no orig_value), is typed by its default (a
/// string default is text even when it reads "0042" or "true"; an array
/// default is a list), then by its value. An array default keeps a one-line
/// array in the file a list too.
pub fn infer_key_type(key_def: Option<&KeyDef>, entry: Option<EntryView>) -> SchemaType {
    if let Some(t) = key_def.and_then(KeyDef::known_type) {
        return t;
    }
    if entry.is_some_and(|e| e.is_quoted) {
        return SchemaType::String;
    }
    let def = key_def.and_then(KeyDef::default_value);
    if let Some(orig) = entry.and_then(|e| e.orig_value) {
        if matches!(def, Some(Value::Array(_))) && is_lua_table_literal(orig) && parse_lua_array(orig).is_some() {
            return SchemaType::List;
        }
        return guess_value_type(orig);
    }
    match def {
        Some(Value::Array(_)) => return SchemaType::List,
        Some(Value::Bool(_)) => return SchemaType::Bool,
        Some(Value::Number(n)) => {
            if let Some(x) = n.as_f64().filter(|x| x.is_finite()) {
                return if x.fract() == 0.0 { SchemaType::Int } else { SchemaType::Float };
            }
        }
        _ => {}
    }
    match entry {
        None => SchemaType::String,
        Some(_) if matches!(def, Some(Value::String(_))) => SchemaType::String,
        Some(e) => guess_value_type(e.value.unwrap_or("")),
    }
}

/// Clamp a valid number string into min / max. An in-range value keeps its
/// own string, so "3.0" isn't degraded to "3". A clamped float is the bound
/// itself, never rounded (max 0.00004 must not become "0"); an int is
/// rounded, and rounding never pushes it back out of range.
pub fn clamp_to_range(value: &str, min: Option<f64>, max: Option<f64>, ty: Option<&str>) -> String {
    if min.is_none() && max.is_none() {
        return value.to_string();
    }
    let n = js::number_from_str(value);
    let mut clamped = n;
    if let Some(m) = min {
        clamped = js::math_max(m, clamped);
    }
    if let Some(m) = max {
        clamped = js::math_min(m, clamped);
    }
    if clamped == n {
        return value.to_string();
    }
    let below = |r: f64| min.is_some_and(|m| r < m);
    let outside = |r: f64| below(r) || max.is_some_and(|m| r > m);
    if ty == Some("int") {
        let r = js::math_round(clamped);
        if !outside(r) {
            return js::number_to_string(r);
        }
        // Outside and not below min → above max, so max is set.
        let bound = if below(r) { min.unwrap_or(f64::NAN).ceil() } else { max.unwrap_or(f64::NAN).floor() };
        return js::number_to_string(bound);
    }
    js::number_to_string(clamped)
}

/// [`clamp_to_range`] with a key definition's min / max / type.
pub fn clamp_to_def(value: &str, key_def: &KeyDef) -> String {
    clamp_to_range(value, key_def.min(), key_def.max(), key_def.ty())
}

fn is_lua_numeral(v: &str) -> bool {
    re!(r"^-?(?:0[xX](?:[0-9a-fA-F]+(?:\.[0-9a-fA-F]*)?|\.[0-9a-fA-F]+)(?:[pP][-+]?\d+)?|(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?)$")
        .test(v)
}

fn is_number_or_bool(v: &str) -> bool {
    v == "true" || v == "false" || is_lua_numeral(v)
}

const LUA_WORDS: [&str; 19] = [
    "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local", "not", "or",
    "repeat", "return", "then", "until", "while",
];

// `Name` / `Key.F6` — a (dotted) name that isn't a keyword.
fn is_name_path(v: &str) -> bool {
    re!(r"^[A-Za-z_]\w*(\.[A-Za-z_]\w*)*$").test(v) && v.split('.').all(|p| !LUA_WORDS.contains(&p))
}

// May an edited value on a bare Lua line of unknown type stay bare?
//   schema mode  — only a number / true / false, or a table constructor that
//                  replaces one (anything else is text: quoted);
//   comment mode — also nil, a name / dotted name (`Key.F6`) or a table
//                  constructor: the raw Lua the author wrote is kept
//                  editable, while free text (`Very Hard`) is quoted instead
//                  of producing a file that doesn't load.
fn may_stay_bare(value: &str, orig_value: Option<&str>, schema_mode: bool) -> bool {
    if is_number_or_bool(value) {
        return true;
    }
    if schema_mode {
        return is_lua_table_literal(orig_value.unwrap_or("")) && is_lua_table_literal(value);
    }
    value == "nil" || is_name_path(value) || is_lua_table_literal(value)
}

// A list / multi-select value re-serialized so numbers stay numbers: an item
// equal to a multi-select option (or an item of the array `default`) whose
// schema value is a JSON number is bare, and so is an item that was bare in
// the file (`Slots = {1, 2}`) and is unchanged. Everything else is a quoted
// string.
fn array_with_bare_numbers(value: &str, orig_value: Option<&str>, key_def: &KeyDef) -> String {
    let Some(items) = parse_lua_array(value) else { return value.to_string() };
    let mut numeric: Vec<String> = Vec::new();
    if key_def.ty() == Some("multi-select") {
        numeric.extend(key_def.options().into_iter().flatten().filter_map(option_value).filter_map(number_text));
    }
    if let Some(Value::Array(def)) = key_def.default_value() {
        numeric.extend(def.iter().filter_map(number_text));
    }
    let mut pool: Vec<String> = parse_lua_array_items(orig_value.unwrap_or(""))
        .unwrap_or_default()
        .into_iter()
        .filter(|it| it.bare)
        .map(|it| it.text)
        .collect();
    let bare: Vec<bool> = items
        .iter()
        .map(|item| {
            if numeric.contains(item) && is_lua_numeral(item) {
                return true;
            }
            match pool.iter().position(|p| p == item) {
                None => false,
                Some(k) => {
                    pool.remove(k);
                    true
                }
            }
        })
        .collect();
    let values: Vec<Value> = items.into_iter().map(Value::String).collect();
    serialize_lua_array(&values, Some(&|_: &Value, i: usize| bare[i]))
}

fn number_text(v: &Value) -> Option<String> {
    v.as_f64().filter(|x| x.is_finite() && v.is_number()).map(js::number_to_string)
}

/// Normalize entries right before they're serialized. Only edited / newly
/// added keyvals change — an untouched line (value == orig_value) and every
/// readonly entry are written back verbatim. `key_def_map` is None in
/// comment mode. The value's type is the schema type when it is one the
/// editor knows, else inferred from the ORIGINAL value (comment mode: an
/// unquoted original number is a number, a quoted "1234" is text):
///   - int / float: an invalid number reverts to the line's original value
///     (or the schema default); a valid edit of a schema key is clamped to
///     min / max (inputs only clamp on blur, so a value typed and saved
///     without blurring would otherwise be written unbounded).
///   - in Lua files, quoting follows a known schema type (text / color /
///     keybind / string selects quoted, numbers / bools / lists bare). A bare
///     line of unknown type stays bare only for a value that is still a
///     literal of its kind — anything else is written quoted; clearing it
///     keeps the line. list / multi-select values keep numbers bare. INI
///     lines keep their own quoting — the serializer only adds quotes a
///     value needs to read back intact.
pub fn prepare_entries_for_save(entries: &[Entry], key_def_map: Option<&KeyDefMap>) -> Vec<Entry> {
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let Some(kv) = e.keyval() else { return e.clone() };
            if kv.readonly || kv.orig_value.as_deref() == Some(kv.value.as_str()) {
                return e.clone();
            }
            let is_lua = kv.format != Syntax::Ini;
            let def: Option<&KeyDef> = key_def_map.and_then(|m| m.get(&i)).map(|d| &d.key_def);
            let known = def.and_then(KeyDef::known_type);
            let ty = known.unwrap_or_else(|| {
                if key_def_map.is_some() {
                    infer_key_type(def, Some(kv.into()))
                } else if kv.is_quoted {
                    SchemaType::String
                } else {
                    guess_value_type(kv.orig_value.as_deref().unwrap_or(""))
                }
            });
            // A key without a schema type that its array default makes a list
            // is written like a declared list (bare table, numbers kept bare).
            let quote_type = known.or((ty == SchemaType::List).then_some(SchemaType::List));
            let mut num_type = matches!(ty, SchemaType::Int | SchemaType::Float).then_some(ty);
            if key_def_map.is_none() && num_type.is_some() {
                num_type = Some(SchemaType::Float);
            }

            let mut value = kv.value.clone();
            // INI has no escapes: a line break would split the line — write a space.
            if !is_lua {
                value = re!(r"\r\n|\r|\n").replace_all(&value, " ");
            }
            if let Some(nt) = num_type {
                if !is_valid_number(&value, nt.as_str()) {
                    value = match &kv.orig_value {
                        Some(orig) => orig.clone(),
                        None => match default_to_value_str(def) {
                            Some(d) if is_valid_number(&d, nt.as_str()) => d,
                            _ => typed_default_seed(Some(nt.as_str()), None),
                        },
                    };
                }
                if let Some(d) = def {
                    if kv.orig_value.as_deref() != Some(value.as_str()) && is_valid_number(&value, nt.as_str()) {
                        value = clamp_to_range(&value, d.min(), d.max(), Some(nt.as_str()));
                    }
                }
            }

            let mut is_quoted = kv.is_quoted;
            if is_lua {
                if let (Some(qt), Some(d)) = (quote_type, def) {
                    is_quoted = value_needs_quote(Some(qt.as_str()), d.options());
                    if matches!(qt, SchemaType::List | SchemaType::MultiSelect)
                        && kv.orig_value.as_deref() != Some(value.as_str())
                    {
                        value = array_with_bare_numbers(&value, kv.orig_value.as_deref(), d);
                    }
                } else if !kv.is_quoted && num_type.is_none() {
                    if js::trim(&value).is_empty() {
                        if let Some(orig) = &kv.orig_value {
                            value = orig.clone();
                        }
                    } else {
                        is_quoted = !may_stay_bare(&value, kv.orig_value.as_deref(), key_def_map.is_some());
                    }
                }
            }
            if value == kv.value && is_quoted == kv.is_quoted {
                return e.clone();
            }
            let mut out = e.clone();
            if let Some(k) = out.keyval_mut() {
                k.value = value;
                k.is_quoted = is_quoted;
                k.quote_char = Some(kv.quote_char.unwrap_or('"'));
            }
            out
        })
        .collect()
}

/// Footer "Reset to defaults", through the rows' own entry ↔ key binding,
/// so an entry no row shows is never touched, and a readonly one never is
/// either:
///   - key with a schema default → that default (kept as is when it's
///     already numerically equal, so "25" vs 25.0 isn't a spurious edit);
///   - optional key without a default → removed (its default is "absent"),
///     every line of it in the same table, like the row's toggle (a key the
///     removal refuses stays);
///   - any other key → left alone.
pub fn reset_entries_to_defaults(entries: &[Entry], key_def_map: Option<&KeyDefMap>) -> Vec<Entry> {
    let mut remove: Vec<usize> = Vec::new();
    let mut out: Vec<Entry> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let Some(kv) = e.keyval().filter(|kv| !kv.readonly) else { return e.clone() };
            let Some(def) = key_def_map.and_then(|m| m.get(&i)).map(|d| &d.key_def) else { return e.clone() };
            match default_to_value_str(Some(def)) {
                None => {
                    if def.optional() {
                        remove.push(i);
                    }
                    e.clone()
                }
                Some(d) => {
                    if value_equals_default(&kv.value, def, Some(infer_key_type(Some(def), Some(kv.into())))) {
                        e.clone()
                    } else {
                        let mut out = e.clone();
                        if let Some(k) = out.keyval_mut() {
                            k.value = d;
                        }
                        out
                    }
                }
            }
        })
        .collect();
    if remove.is_empty() {
        return out;
    }
    // All at once (one safety check); if that's refused, key by key so only
    // the key that can't go stays.
    if let Some(together) = remove_keyvals_at(&out, &remove) {
        return together;
    }
    // `ids[k]` is the original index of out[k].
    let mut ids: Vec<usize> = (0..out.len()).collect();
    for target in remove {
        let Some(idx) = ids.iter().position(|&id| id == target) else { continue };
        if let Some((next, dropped)) = remove_keyvals_at_tracked(&out, &[idx]) {
            ids = ids.into_iter().enumerate().filter(|(k, _)| !dropped.contains(k)).map(|(_, id)| id).collect();
            out = next;
        }
    }
    out
}

/// Would the footer reset change anything? Same binding and rules as
/// reset_entries_to_defaults: a present optional key without a default is
/// "not at default" (its default is absent).
pub fn entries_at_defaults(entries: &[Entry], key_def_map: Option<&KeyDefMap>) -> bool {
    entries.iter().enumerate().all(|(i, e)| {
        let Some(kv) = e.keyval().filter(|kv| !kv.readonly) else { return true };
        let Some(def) = key_def_map.and_then(|m| m.get(&i)).map(|d| &d.key_def) else { return true };
        if default_to_value_str(Some(def)).is_none() {
            return !def.optional();
        }
        value_equals_default(&kv.value, def, Some(infer_key_type(Some(def), Some(kv.into()))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_logic::config_parser::parse_lua_array;
    use serde_json::json;

    fn def(v: Value) -> KeyDef {
        KeyDef(v.as_object().cloned().unwrap_or_default())
    }

    #[test]
    fn default_to_value_str_cases() {
        assert_eq!(default_to_value_str(Some(&def(json!({})))), None);
        assert_eq!(default_to_value_str(Some(&def(json!({ "default": null })))), None);
        assert_eq!(default_to_value_str(None), None);
        // Not a bare CSV: String(["Fire","Ice"]) would write broken Lua.
        assert_eq!(
            default_to_value_str(Some(&def(json!({ "type": "multi-select", "default": ["Fire", "Ice"] })))).as_deref(),
            Some(r#"{"Fire", "Ice"}"#)
        );
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "list", "default": [] })))).as_deref(), Some("{}"));
        let s = default_to_value_str(Some(&def(json!({ "type": "multi-select", "default": ["Fire", "Ice", "Poison"] }))));
        assert_eq!(parse_lua_array(&s.unwrap()), Some(vec!["Fire".into(), "Ice".into(), "Poison".into()]));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "float", "default": 3 })))).as_deref(), Some("3.0"));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "float", "default": 3.5 })))).as_deref(), Some("3.5"));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "int", "default": 42 })))).as_deref(), Some("42"));
        // A JSON 3.0 is the number 3 in JS.
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "int", "default": 3.0 })))).as_deref(), Some("3"));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "bool", "default": true })))).as_deref(), Some("true"));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "string", "default": "hi" })))).as_deref(), Some("hi"));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "keybind", "default": "Numpad1" })))).as_deref(), Some("NUM_ONE"));
        assert_eq!(default_to_value_str(Some(&def(json!({ "type": "list", "default": [1, "a"] })))).as_deref(), Some(r#"{1, "a"}"#));
    }

    #[test]
    fn typed_default_seed_cases() {
        assert_eq!(typed_default_seed(Some("list"), None), "{}");
        assert_eq!(typed_default_seed(Some("multi-select"), None), "{}");
        assert_eq!(typed_default_seed(Some("bool"), None), "false");
        assert_eq!(typed_default_seed(Some("float"), None), "0.0");
        assert_eq!(typed_default_seed(Some("text"), None), "");
        let options = vec![json!({ "value": 2 }), json!({ "value": 3 })];
        assert_eq!(typed_default_seed(Some("select"), Some(&options)), "2");
        assert_eq!(typed_default_seed(Some("multi-select"), Some(&options)), "{}");
    }

    #[test]
    fn clamps_like_the_ts() {
        assert_eq!(clamp_to_range("5", Some(0.0), Some(10.0), Some("int")), "5");
        assert_eq!(clamp_to_range("3.0", Some(0.0), Some(10.0), Some("float")), "3.0");
        assert_eq!(clamp_to_range("15", Some(0.0), Some(10.0), Some("int")), "10");
        assert_eq!(clamp_to_range("-2.5", Some(-2.4), None, Some("int")), "-2");
        assert_eq!(clamp_to_range("0.5", None, Some(0.00004), Some("float")), "0.00004");
        // Rounding would land outside: the bound inward.
        assert_eq!(clamp_to_range("9", Some(0.5), Some(0.7), Some("int")), "0");
        assert_eq!(clamp_to_range("-9", Some(0.2), Some(0.7), Some("int")), "1");
        assert_eq!(clamp_to_range("7", None, None, Some("int")), "7");
    }

    #[test]
    fn valid_numbers() {
        for ok in ["0", "-5", "12"] {
            assert!(is_valid_number(ok, "int"), "{ok}");
        }
        for ok in [".5", "3.", "1e3", "-2.5E-3"] {
            assert!(is_valid_number(ok, "float"), "{ok}");
            assert!(!is_valid_number(ok, "int"), "{ok}");
        }
        for bad in ["", "ten", "1,5", "10 -- m", "1e999", "0x10"] {
            assert!(!is_valid_number(bad, "float"), "{bad}");
        }
    }

    #[test]
    fn infers_types() {
        let view = |value: &'static str, orig: Option<&'static str>, quoted: bool| EntryView {
            value: Some(value),
            orig_value: orig,
            is_quoted: quoted,
        };
        assert_eq!(infer_key_type(Some(&def(json!({ "type": "text" }))), Some(view("5", Some("5"), false))), SchemaType::Text);
        assert_eq!(infer_key_type(None, Some(view("5", Some("5"), true))), SchemaType::String);
        assert_eq!(infer_key_type(None, Some(view("abc", Some("5"), false))), SchemaType::Int);
        assert_eq!(
            infer_key_type(Some(&def(json!({ "default": [1] }))), Some(view("{1}", Some("{1, 2}"), false))),
            SchemaType::List
        );
        assert_eq!(infer_key_type(Some(&def(json!({ "default": "0042" }))), Some(view("0042", None, false))), SchemaType::String);
        assert_eq!(infer_key_type(Some(&def(json!({ "default": 2.5 }))), None), SchemaType::Float);
        assert_eq!(infer_key_type(Some(&def(json!({ "default": 2 }))), None), SchemaType::Int);
        assert_eq!(infer_key_type(Some(&def(json!({}))), None), SchemaType::String);
        assert_eq!(infer_key_type(Some(&def(json!({}))), Some(view("true", None, false))), SchemaType::Bool);
    }
}
