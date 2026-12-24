//! utils/config-parser.ts — reading and writing mod config files for the
//! config editor.
//!
//! Supports Lua (a root table — `return { ... }`, `local Config = { ... }
//! return Config`, a lone global `Config = { ... }` — or plain `Key = value`
//! globals) and INI. The parser emits a flat list of entries (keyval /
//! comment / section / blank / lua_structure) that keeps enough of the
//! original formatting to write every unmodified line back verbatim: config
//! files come from mod authors who care about their spacing, decoration and
//! inline comments, and the editor only changes `value`.
//!
//! Lua files are lexed (strings — `\`-newline / `\z` continuations included —
//! long brackets, block comments, brace depth and function/if/do block depth)
//! and read through an explicit ROOT TABLE (see [`find_root_table`]):
//!   a. a chunk-level `return {`            → the returned table is the root;
//!   b. `return Name` + the last chunk-level `local Name = {` / `Name = {`
//!                                          → that table is the root;
//!   c. no returned table, exactly one chunk-level multi-line table opener
//!      whose body has a `Key = value` field and no other chunk-level
//!      `Key = value` line                  → that table is the root;
//!   d. otherwise plain globals: every chunk-level `Key = value` line.
//! With a root table ONLY its first-level fields become keyvals; other
//! tables, globals and nested keys pass through untouched and never bind to a
//! schema row. A field the editor can't rewrite safely (it spans several
//! lines, shares its line with another statement, is a function, has code
//! after an inline block comment, …) is still a keyval but `readonly`: it
//! always serializes from `raw`.
//!
//! Indexes are byte offsets (the TS counted UTF-16 units): every character
//! the parser looks for is ASCII, so the two agree on where things are.

use crate::js;
use crate::lenient::{js_number, truthy};
use indexmap::IndexMap;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Syntax {
    #[default]
    Lua,
    Ini,
}

/// Where a file's keyvals live: a Lua root table, Lua globals, or INI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Table,
    Globals,
    Ini,
}

/// How a Lua root table is found — see [`find_root_table`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootKind {
    Return,
    Named,
    Sole,
}

/// One line (a keyval: one or more lines) of a config file.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Entry {
    pub kind: Kind,
    pub raw: String,
    /// Lua only: the byte index just past the line's last code character;
    /// None when the line has none.
    pub code_end: Option<usize>,
    /// Parsed with the sniffed hybrid comment rules (not strict Lua).
    pub hybrid: bool,
    pub root_open: bool,
    pub root_empty: bool,
    pub root_one_line: bool,
    pub root_close: bool,
    pub root_kind: Option<RootKind>,
    pub root_name: Option<String>,
    /// A chunk-level `return` sits on this entry's line(s).
    pub return_stmt: bool,
    pub returns_value: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Kind {
    #[default]
    Blank,
    Comment {
        text: String,
    },
    Section {
        name: String,
        /// A comment banner (`-- ====[ NAME ]====`): groups keys, no scope.
        decorative: bool,
    },
    LuaStructure,
    Keyval(Keyval),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyval {
    pub key: String,
    /// Always text: the editor stores every value as a string.
    pub value: String,
    /// The value as read from the file; None on a line added this session.
    pub orig_value: Option<String>,
    pub is_quoted: bool,
    pub quote_char: Option<char>,
    /// The file's syntax (the TS kept it twice, as `syntax` and `format`).
    pub format: Syntax,
    pub container: Container,
    pub prefix: String,
    pub inline_desc: Option<String>,
    pub trailing: String,
    pub had_comma: bool,
    pub sep: char,
    pub comma_at: usize,
    pub readonly: bool,
    pub multiline: bool,
    /// Plain names a second statement on this line assigns (`A = 1; B = 2` → B).
    pub assigns: Vec<String>,
    pub table_id: Option<u32>,
}

impl Entry {
    fn new(kind: Kind, raw: &str) -> Entry {
        Entry { kind, raw: raw.to_string(), ..Default::default() }
    }

    pub fn keyval(&self) -> Option<&Keyval> {
        match &self.kind {
            Kind::Keyval(kv) => Some(kv),
            _ => None,
        }
    }

    pub fn keyval_mut(&mut self) -> Option<&mut Keyval> {
        match &mut self.kind {
            Kind::Keyval(kv) => Some(kv),
            _ => None,
        }
    }

    pub fn is_keyval(&self) -> bool {
        matches!(self.kind, Kind::Keyval(_))
    }

    pub fn is_blank(&self) -> bool {
        matches!(self.kind, Kind::Blank)
    }

    pub fn is_section(&self) -> bool {
        matches!(self.kind, Kind::Section { .. })
    }

    /// A real INI `[Section]` (not a comment banner).
    pub fn is_real_section(&self) -> bool {
        matches!(self.kind, Kind::Section { decorative: false, .. })
    }

    pub fn section_name(&self) -> Option<&str> {
        match &self.kind {
            Kind::Section { name, .. } => Some(name),
            _ => None,
        }
    }

    /// The line that opens the root table (multi-line, one-line or empty).
    pub fn is_root_opener(&self) -> bool {
        self.root_open || self.root_empty || self.root_one_line
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ParseOptions {
    /// None sniffs the syntax from the text ('auto').
    pub syntax: Option<Syntax>,
    pub strict: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelKind {
    Return,
    Named,
    Sole,
    Ini,
    Globals,
}

impl ModelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelKind::Return => "return",
            ModelKind::Named => "named",
            ModelKind::Sole => "sole",
            ModelKind::Ini => "ini",
            ModelKind::Globals => "globals",
        }
    }
}

impl From<RootKind> for ModelKind {
    fn from(k: RootKind) -> ModelKind {
        match k {
            RootKind::Return => ModelKind::Return,
            RootKind::Named => ModelKind::Named,
            RootKind::Sole => ModelKind::Sole,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigModel {
    pub kind: ModelKind,
    pub name: Option<String>,
}

impl ConfigModel {
    /// `kind:name` ("named:Config", "globals:null"): two parses read a file
    /// the same way when their keys are equal.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.name.as_deref().unwrap_or("null"))
    }
}

/// keyName → entry index; None when the name is ambiguous (two Lua tables).
pub type KeyBucket = IndexMap<String, Option<usize>>;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SectionKeyIndex {
    pub key_index_map: IndexMap<String, KeyBucket>,
    pub has_structured_sections: bool,
    pub section_names: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SchemaType {
    Bool,
    Int,
    Float,
    String,
    Text,
    Color,
    Keybind,
    Select,
    List,
    MultiSelect,
}

impl SchemaType {
    pub fn parse(s: &str) -> Option<SchemaType> {
        Some(match s {
            "bool" => SchemaType::Bool,
            "int" => SchemaType::Int,
            "float" => SchemaType::Float,
            "string" => SchemaType::String,
            "text" => SchemaType::Text,
            "color" => SchemaType::Color,
            "keybind" => SchemaType::Keybind,
            "select" => SchemaType::Select,
            "list" => SchemaType::List,
            "multi-select" => SchemaType::MultiSelect,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SchemaType::Bool => "bool",
            SchemaType::Int => "int",
            SchemaType::Float => "float",
            SchemaType::String => "string",
            SchemaType::Text => "text",
            SchemaType::Color => "color",
            SchemaType::Keybind => "keybind",
            SchemaType::Select => "select",
            SchemaType::List => "list",
            SchemaType::MultiSelect => "multi-select",
        }
    }
}

/// One key of hzmm.config.json (docs/CONFIG_SCHEMA.md "Field reference"),
/// kept as the JSON the mod shipped: type, label, description, default,
/// optional, widget, min, max, step, options, showWhen, openPath. Read
/// through the accessors, which coerce like the TS did.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct KeyDef(pub Map<String, Value>);

impl KeyDef {
    pub fn get(&self, field: &str) -> Option<&Value> {
        self.0.get(field)
    }

    /// `type` when it is a string.
    pub fn ty(&self) -> Option<&str> {
        self.0.get("type").and_then(Value::as_str)
    }

    /// `type` when the editor has a widget for it.
    pub fn known_type(&self) -> Option<SchemaType> {
        self.ty().and_then(SchemaType::parse)
    }

    /// `default`, unless absent or null (the two read the same everywhere).
    pub fn default_value(&self) -> Option<&Value> {
        self.0.get("default").filter(|v| !v.is_null())
    }

    pub fn optional(&self) -> bool {
        self.0.get("optional").is_some_and(truthy)
    }

    /// `min` as a number (JS coercion: null is 0, junk is NaN).
    pub fn min(&self) -> Option<f64> {
        self.0.get("min").map(js_number)
    }

    pub fn max(&self) -> Option<f64> {
        self.0.get("max").map(js_number)
    }

    /// `options` when it is an array.
    pub fn options(&self) -> Option<&Vec<Value>> {
        self.0.get("options").and_then(Value::as_array)
    }
}

/// An option's value: `{value}` objects or plain values (`o && typeof o ===
/// 'object' ? o.value : o`). None is JS undefined.
pub fn option_value(o: &Value) -> Option<&Value> {
    match o {
        Value::Object(m) => m.get("value"),
        Value::Array(_) => None,
        other => Some(other),
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SchemaSection {
    /// label, collapsed, enableKey, … as written.
    pub fields: Map<String, Value>,
    pub keys: IndexMap<String, KeyDef>,
}

/// A normalized schema (see [`normalize_schema`]).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ConfigSchema {
    /// Every top-level field but `sections` (configFile, …).
    pub fields: Map<String, Value>,
    pub sections: IndexMap<String, SchemaSection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntryKeyDef {
    pub section_id: String,
    pub key_name: String,
    pub key_def: KeyDef,
}

/// entry index → its schema binding.
pub type KeyDefMap = BTreeMap<usize, EntryKeyDef>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuaArrayItem {
    pub text: String,
    pub bare: bool,
    pub unsupported: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AppendOptions {
    pub is_quoted: bool,
    /// Only matters for a file with no keyvals and no root table: Some(Ini)
    /// starts an INI file (the TS default was 'lua').
    pub format: Option<Syntax>,
    pub section_hint: Option<String>,
    pub section_id: Option<String>,
}

// A "user-editable" config file: not the mod's entry-point main.lua and not
// an internal scripts/ file. Shared by the mod details (whether to show
// "Edit config") and the config editor (which files to load).
pub fn is_user_config_file(name: &str, relative_path: &str) -> bool {
    name.to_lowercase() != "main.lua" && !relative_path.to_lowercase().starts_with("scripts/")
}

fn js_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key),
        Value::Array(a) => js::array_index(key).and_then(|i| a.get(i as usize)),
        _ => None,
    }
}

/// A localized string (`{ en: "...", "zh-TW": "..." }`) in `lang`, else in
/// English, else the first one; a plain string as is.
pub fn resolve_i18n(obj: Option<&Value>, lang: &str) -> String {
    let Some(obj) = obj.filter(|v| truthy(v)) else { return String::new() };
    if let Value::String(s) = obj {
        return s.clone();
    }
    let first = js::object_entries(obj).into_iter().next().map(|(_, v)| v);
    [js_get(obj, lang), js_get(obj, "en"), first]
        .into_iter()
        .flatten()
        .find(|v| truthy(v))
        .map(js::value_to_string)
        .unwrap_or_default()
}

/// The syntax the editor parses a config file as: *.lua → Lua, *.ini /
/// *.cfg → INI, anything else is sniffed (None).
pub fn syntax_for_file(name: &str) -> Option<Syntax> {
    let lower = name.to_lowercase();
    if lower.ends_with(".lua") {
        Some(Syntax::Lua)
    } else if lower.ends_with(".ini") || lower.ends_with(".cfg") {
        Some(Syntax::Ini)
    } else {
        None
    }
}

// A brace in a Lua table-constructor position: a line whose code ends with
// `{` (a multi-line table opener), a line that is only a closing `}` (`},`
// `};` `})`), or `return {`. A brace inside an INI value (`Name = {Clan} X`)
// is none of these.
fn lua_table_line(text: &str) -> bool {
    re!(
        r"^[ \t]*(?![;#])(?:[^\r\n]*\{[ \t]*(?:--[^\r\n]*)?|\}[ \t]*[,;)]?[ \t]*(?:--[^\r\n]*)?|return[ \t]*\{[^\r\n]*)\r?$",
        "m"
    )
    .test(text)
}

fn lua_keyword_line(text: &str) -> bool {
    re!(r"^[ \t]*(--|local\s|return\b|function\b)", "m").test(text)
}

// A one-line table field: `Key = { ... }` whose opening brace closes at the
// end of the value (quotes skipped; a trailing `,` / `;` / `--` comment is
// fine). `Name = {Clan} Bob` / `Msg = {player} joined {server}` are INI
// values: their first brace closes before the value ends.
fn has_one_line_table_field(text: &str) -> bool {
    for m in re!(r"^[ \t]*[^=\s;#[\]]+[ \t]*=[ \t]*(\{.*)$", "m").find_all(text) {
        let v = m.at(1);
        let b = v.as_bytes();
        let mut depth = 0i32;
        let mut q: Option<u8> = None;
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if let Some(qc) = q {
                if c == b'\\' {
                    i += 1;
                } else if c == qc {
                    q = None;
                }
            } else if c == b'"' || c == b'\'' {
                q = Some(c);
            } else if c == b'{' {
                depth += 1;
            } else if c == b'}' {
                depth -= 1;
                if depth == 0 {
                    if re!(r"^[ \t]*[,;]?[ \t]*(--.*)?\r?$").test(&v[i + 1..]) {
                        return true;
                    }
                    break;
                }
            }
            i += 1;
        }
    }
    false
}

// 'auto' sniffing: `[Section]` headers without a Lua table constructor → INI
// (unless braces come with another Lua signal — a `[Word]` line inside a long
// comment of a Lua file with one-line tables); any Lua signal (a table
// constructor, a `--` comment line, local/return/function, a field's trailing
// comma) → Lua; plain `key = value` text — braces inside a value included —
// stays INI.
fn detect_syntax(text: &str) -> Syntax {
    let has_braces = text.contains(['{', '}']);
    if re!(r"^[ \t]*\[[^[\]=]+\][ \t]*\r?$", "m").test(text)
        && !lua_table_line(text)
        && !(has_braces && lua_keyword_line(text))
    {
        return Syntax::Ini;
    }
    if lua_table_line(text)
        || has_one_line_table_field(text)
        || lua_keyword_line(text)
        || re!(r",[ \t]*(--.*)?\r?$", "m").test(text)
    {
        return Syntax::Lua;
    }
    Syntax::Ini
}

fn leading_ws(s: &str) -> &str {
    &s[..s.len() - s.trim_start_matches([' ', '\t']).len()]
}

fn line_count(raw: &str) -> usize {
    raw.split('\n').count()
}

/// The int form the editor reads and writes (`-?\d+`).
pub fn is_int(s: &str) -> bool {
    re!(r"^-?\d+$").test(s)
}

/// The float forms (`.5`, `3.`, `1e3`, `-2.5E-3`; no hex, no inf/nan).
pub fn is_float(s: &str) -> bool {
    re!(r"^-?(\d+(\.\d*)?|\.\d+)([eE][-+]?\d+)?$").test(s)
}

// ---------------------------------------------------------------------------
// INI lines
// ---------------------------------------------------------------------------

// INI key: anything but `=`, whitespace, `;`, `#`, `[`, `]` (so
// `window-width` and `Audio.Volume` bind too).
fn ini_key_ok(key: &str) -> bool {
    re!(r"^[^=\s;#[\]]+$").test(key)
}

// Where an INI line's inline comment starts, scanning from `from` — the
// value start, never inside the key / `=` prefix. A comment is `;`, `#` or
// `--` preceded by whitespace. A `;` right at the value start is a comment
// too when the prefix ends in whitespace (`Key = ; note` is an empty value),
// but `#` / `--` there belong to the value (`Color = #FF0000 ; main`). Only a
// quote AT the value start opens a quoted value (INI has no escapes: it
// closes at the next same quote); an apostrophe mid-value is plain text.
// Returns the index of the comment (or of the whitespace before it).
fn find_ini_comment_start(s: &str, from: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = from;
    match b.get(i) {
        Some(&q @ (b'"' | b'\'')) => {
            let close = i + 1 + s[i + 1..].find(q as char)?;
            i = close + 1;
        }
        Some(b';') if i > 0 && (b[i - 1] == b' ' || b[i - 1] == b'\t') => return Some(i),
        _ => {}
    }
    while i < b.len() {
        let c = b[i];
        if (c == b' ' || c == b'\t')
            && (b.get(i + 1) == Some(&b';') || b.get(i + 1) == Some(&b'#') || s[i + 1..].starts_with("--"))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn is_ini_quoted(code: &str) -> bool {
    let b = code.as_bytes();
    b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0]
}

// `[Section]`, optionally followed by a `;` / `#` comment.
fn ini_section(trimmed: &str) -> Option<String> {
    re!(r"^\[([^\]]*)\]\s*(?:[;#].*)?$").exec(trimmed).map(|m| js::trim(m.at(1)).to_string())
}

// `banners_are_sections`: a comment banner (`; ====[ Audio ]====`) only
// groups keys in a file WITHOUT real `[Section]`s — next to real ones it's
// just a comment, or rows would bind across the real section boundaries.
fn parse_ini_line(line: &str, banners_are_sections: bool) -> Entry {
    let body = line.strip_suffix('\r').unwrap_or(line);
    let trimmed = js::trim(body);
    if trimmed.is_empty() {
        return Entry::new(Kind::Blank, line);
    }
    if re!(r"^(--|;|#|//)").test(trimmed) {
        return comment_entry(line, trimmed, banners_are_sections);
    }
    if let Some(name) = ini_section(trimmed) {
        return Entry::new(Kind::Section { name, decorative: false }, line);
    }
    let Some(m) = re!(r"^(\s*)([^=\s;#[\]]+)(\s*=\s*)").exec(body) else {
        return Entry::new(Kind::Comment { text: String::new() }, line);
    };
    // INI values are taken literally: no escapes, a trailing comma is part
    // of the value, surrounding quotes only strip.
    let value_start = m.end();
    let at = find_ini_comment_start(body, value_start);
    let code = js::trim_end(&body[value_start..at.unwrap_or(body.len())]);
    let code_end = value_start + code.len();
    let is_quoted = is_ini_quoted(code);
    let value = if is_quoted { &code[1..code.len() - 1] } else { code };
    let trailing = &body[code_end..];
    Entry::new(
        Kind::Keyval(Keyval {
            key: m.at(2).to_string(),
            value: value.to_string(),
            orig_value: Some(value.to_string()),
            is_quoted,
            quote_char: if is_quoted { code.chars().next() } else { None },
            format: Syntax::Ini,
            container: Container::Ini,
            prefix: m.as_str().to_string(),
            inline_desc: describe_trailing(trailing),
            trailing: trailing.to_string(),
            had_comma: false,
            sep: ',',
            comma_at: code_end,
            readonly: false,
            multiline: false,
            assigns: Vec::new(),
            table_id: None,
        }),
        line,
    )
}

fn parse_ini(text: &str) -> Vec<Entry> {
    let lines: Vec<&str> = text.split('\n').collect();
    let has_real_sections = lines.iter().any(|l| ini_section(js::trim(l)).is_some());
    lines.iter().map(|l| parse_ini_line(l, !has_real_sections)).collect()
}

// Does `literal`, written after `Key = ` and followed by the line's own
// `trailing` comment, read back as `value` (surrounding whitespace aside —
// INI readers trim it) with that comment — and only it — split off?
fn ini_reads_back(literal: &str, value: &str, trailing: &str) -> bool {
    let e = parse_ini_line(&format!("k = {literal}{trailing}"), true);
    match e.keyval() {
        Some(kv) => {
            js::trim(&kv.trailing) == js::trim(trailing)
                && (kv.value == value || (!kv.is_quoted && kv.value == js::trim(value)))
        }
        None => false,
    }
}

// The literal for an INI value: bare when that reads back intact, otherwise
// quoted — a value holding ` ;` / ` #` / ` --`, starting with `;`, wrapped in
// quotes itself, or one a following comment would run into (`'`). An
// already-quoted line keeps its quote char when it can; a value holding `"`
// prefers `'`.
fn ini_literal(value: &str, quote_char: Option<char>, trailing: &str) -> String {
    let q1 = if quote_char == Some('\'') || (quote_char.is_none() && value.contains('"') && !value.contains('\'')) {
        '\''
    } else {
        '"'
    };
    let q2 = if q1 == '"' { '\'' } else { '"' };
    let mut candidates = Vec::new();
    if quote_char.is_none() {
        candidates.push(value.to_string());
    }
    candidates.push(format!("{q1}{value}{q1}"));
    candidates.push(format!("{q2}{value}{q2}"));
    candidates.iter().find(|c| ini_reads_back(c, value, trailing)).unwrap_or(&candidates[0]).clone()
}

// ---------------------------------------------------------------------------
// Lua lexing
// ---------------------------------------------------------------------------

/// What a line leaves open for the next one (see [`lex_lua_line`]).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Long {
    /// A short string continued on the next line (`\` or a `\z` still
    /// skipping whitespace at the line end).
    Quote { quote: u8, z: bool },
    /// A long string / block comment waiting for `close` (`]==]`).
    Bracket { close: String, comment: bool },
}

#[derive(Clone, Debug, Default)]
struct LexState {
    long: Option<Long>,
    brace: i32,
    paren: i32,
    block: i32,
    min: i32,
}

#[derive(Clone, Copy, Debug, Default)]
struct LexResult {
    comment_at: Option<usize>,
    code_end: Option<usize>,
    code_after_comment: bool,
}

/// One lexed line of a Lua file (see [`lex_lua`]).
struct LineInfo<'a> {
    line: &'a str,
    body: &'a str,
    start: LexState,
    end: LexState,
    skip: bool,
    comment_at: Option<usize>,
    code_end: Option<usize>,
    code_after_comment: bool,
}

struct ShortScan {
    end: Option<usize>,
    cont: bool,
    z: bool,
}

struct RootTable {
    kind: RootKind,
    name: String,
    open: usize,
    close: Option<usize>,
    one_line: bool,
    empty: bool,
}

const BLOCK_OPEN: [&str; 4] = ["function", "if", "do", "repeat"];
const BLOCK_CLOSE: [&str; 2] = ["end", "until"];
const LUA_KEYWORDS: [&str; 22] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in", "local", "nil",
    "not", "or", "repeat", "return", "then", "true", "until", "while",
];

fn is_block_open(w: &str) -> bool {
    BLOCK_OPEN.contains(&w)
}

fn is_block_close(w: &str) -> bool {
    BLOCK_CLOSE.contains(&w)
}

fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// `^\[(=*)\[`: the number of `=` and the opener's length.
fn long_open(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    if b.first() != Some(&b'[') {
        return None;
    }
    let eqs = b[1..].iter().take_while(|&&c| c == b'=').count();
    (b.get(1 + eqs) == Some(&b'[')).then_some((eqs, eqs + 2))
}

fn long_close(eqs: usize) -> String {
    format!("]{}]", "=".repeat(eqs))
}

// Scan a short string from `i` (just past the opening quote, or the start of
// a continuation line). `z` is true while a `\z` escape is still skipping
// whitespace. Returns the index past the closing quote, or — when the line
// ends inside the string — no end and `cont`: Lua continues the string on
// the next line (a `\` right before the line break, or a `\z` still skipping
// whitespace).
fn scan_short_string(s: &[u8], mut i: usize, q: u8, mut z: bool) -> ShortScan {
    while i < s.len() {
        let c = s[i];
        if z {
            if matches!(c, b' ' | b'\t' | 0x0c | 0x0b) {
                i += 1;
                continue;
            }
            z = false;
        }
        if c == q {
            return ShortScan { end: Some(i + 1), cont: false, z: false };
        }
        if c == b'\\' {
            if i + 1 >= s.len() {
                return ShortScan { end: None, cont: true, z: false };
            }
            if s[i + 1] == b'z' {
                z = true;
                i += 2;
                continue;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    ShortScan { end: None, cont: z, z }
}

// Lex one line of Lua, updating the multi-line state `st` in place:
//   long  — an open long string / block comment, or a short string
//           continued on the next line
//   brace / paren — `{` / `(` depth outside strings and comments
//   block — function/if/do/repeat blocks still waiting for end/until
//   min   — the lowest brace depth reached on this line
// Returns where the line's first comment starts, the index just past its
// last code character (string contents count as code), and whether code
// follows a comment that started on this line (`X = 5 --[[a]] + 3`).
fn lex_lua_line(s: &str, st: &mut LexState) -> LexResult {
    let b = s.as_bytes();
    let mut r = LexResult::default();
    let code = |r: &mut LexResult, end: usize| {
        r.code_end = Some(end);
        if r.comment_at.is_some() {
            r.code_after_comment = true;
        }
    };
    st.min = st.brace;
    let mut i = 0;
    while i < b.len() {
        if let Some(long) = st.long.clone() {
            match long {
                Long::Quote { quote, z } => {
                    let sc = scan_short_string(b, i, quote, z);
                    match sc.end {
                        None => {
                            if i < b.len() {
                                code(&mut r, b.len());
                            }
                            st.long = if sc.cont { Some(Long::Quote { quote, z: sc.z }) } else { None };
                            break;
                        }
                        Some(end) => {
                            st.long = None;
                            i = end;
                            code(&mut r, i);
                            continue;
                        }
                    }
                }
                Long::Bracket { close, comment } => match s[i..].find(&close) {
                    None => {
                        if !comment && i < b.len() {
                            code(&mut r, b.len());
                        }
                        break;
                    }
                    Some(off) => {
                        i += off + close.len();
                        st.long = None;
                        if !comment {
                            code(&mut r, i);
                        }
                        continue;
                    }
                },
            }
        }
        let c = b[i];
        if matches!(c, b' ' | b'\t' | 0x0c | 0x0b) {
            i += 1;
        } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
            if r.comment_at.is_none() {
                r.comment_at = Some(i);
            }
            let Some((eqs, len)) = long_open(&s[i + 2..]) else { break }; // line comment: rest of the line
            st.long = Some(Long::Bracket { close: long_close(eqs), comment: true });
            i += 2 + len;
        } else if let Some((eqs, len)) = (c == b'[').then(|| long_open(&s[i..])).flatten() {
            st.long = Some(Long::Bracket { close: long_close(eqs), comment: false });
            i += len;
            code(&mut r, i);
        } else if c == b'"' || c == b'\'' {
            let sc = scan_short_string(b, i + 1, c, false);
            match sc.end {
                None => {
                    // Unterminated on this line: continued (`\` / `\z`) or a syntax error.
                    code(&mut r, b.len());
                    if sc.cont {
                        st.long = Some(Long::Quote { quote: c, z: sc.z });
                    }
                    break;
                }
                Some(end) => {
                    i = end;
                    code(&mut r, i);
                }
            }
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let mut j = i + 1;
            while j < b.len() && is_word_byte(b[j]) {
                j += 1;
            }
            let word = &s[i..j];
            if is_block_open(word) {
                st.block += 1;
            } else if is_block_close(word) {
                st.block -= 1;
            }
            i = j;
            code(&mut r, i);
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            // Skip a numeral whole so the letters of `0xEnd` / `1e5` never read as keywords.
            i += 1;
            while i < b.len() && (is_word_byte(b[i]) || b[i] == b'.') {
                i += 1;
            }
            code(&mut r, i);
        } else {
            match c {
                b'{' => st.brace += 1,
                b'}' => {
                    st.brace -= 1;
                    st.min = st.min.min(st.brace);
                }
                b'(' => st.paren += 1,
                b')' => st.paren -= 1,
                _ => {}
            }
            i += 1;
            code(&mut r, i);
        }
    }
    r
}

struct ValueShape {
    second_field: bool,
    bare_eq: bool,
    assigns: Vec<String>,
}

// Walk one line's value code with the lexer's string / long-bracket /
// comment skipping and report what makes it unsafe to rewrite:
//   second_field — a top-level `,` / `;` followed by more code (`1, B = 2`,
//                  `1, 2`): rewriting the value would drop it;
//   bare_eq      — a top-level `=` that isn't `==` `~=` `<=` `>=`
//                  (`1920 Height = 1080`, `1 if A then B = 2 end`): a
//                  second statement shares the line;
//   assigns      — the plain names those extra statements assign (`Height`).
fn scan_lua_value(code: &str) -> ValueShape {
    let b = code.as_bytes();
    let mut depth = 0i32;
    let mut shape = ValueShape { second_field: false, bare_eq: false, assigns: Vec::new() };
    let skip_long = |at: usize| -> Option<usize> {
        let (eqs, len) = long_open(&code[at..])?;
        Some(match code[at + len..].find(&long_close(eqs)) {
            None => code.len(),
            Some(off) => at + len + off + eqs + 2,
        })
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            match scan_short_string(b, i + 1, c, false).end {
                None => break,
                Some(end) => {
                    i = end;
                    continue;
                }
            }
        }
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            match skip_long(i + 2) {
                None => break, // line comment: nothing after it counts
                Some(end) => {
                    i = end;
                    continue;
                }
            }
        }
        if c == b'[' {
            if let Some(end) = skip_long(i) {
                i = end;
                continue;
            }
        }
        if c == b'{' || c == b'(' || c == b'[' {
            depth += 1;
        } else if c == b'}' || c == b')' || c == b']' {
            depth -= 1;
        } else if depth <= 0 {
            if (c == b',' || c == b';') && !js::trim(&code[i + 1..]).is_empty() {
                shape.second_field = true;
            } else if c == b'=' && b.get(i + 1) != Some(&b'=') && !(i == 0 || matches!(b[i - 1], b'=' | b'~' | b'<' | b'>'))
            {
                // (At i == 0 the TS tested `'=~<>'.includes('')`, which is true.)
                shape.bare_eq = true;
                // The plain name right before the `=` (not `a.b =` / `a:b =`).
                let mut end = i;
                while let Some(ch) = code[..end].chars().next_back() {
                    if !js::is_js_whitespace(ch) {
                        break;
                    }
                    end -= ch.len_utf8();
                }
                let mut start = end;
                while start > 0 && is_word_byte(b[start - 1]) {
                    start -= 1;
                }
                let name = &code[start..end];
                let after_dot = start > 0 && matches!(b[start - 1], b'.' | b':');
                if name.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                    && !after_dot
                    && !LUA_KEYWORDS.contains(&name)
                {
                    shape.assigns.push(name.to_string());
                }
            }
        }
        i += 1;
    }
    shape
}

/// `{ ... }` and nothing else: one balanced table constructor.
pub fn is_lua_table_literal(value: &str) -> bool {
    let code = js::trim(value);
    if !code.starts_with('{') || !code.ends_with('}') {
        return false;
    }
    let b = code.as_bytes();
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            let Some(end) = scan_short_string(b, i + 1, c, false).end else { return false };
            i = end - 1;
        } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
            return false;
        } else if let Some((eqs, len)) = (c == b'[').then(|| long_open(&code[i..])).flatten() {
            let Some(off) = code[i + len..].find(&long_close(eqs)) else { return false };
            i += len + off + eqs + 1;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 && i != b.len() - 1 {
                return false;
            }
        }
        i += 1;
    }
    depth == 0
}

fn keyval_re() -> &'static super::jsre::Re {
    re!(r"^(\s*)([A-Za-z_]\w*)(\s*=(?!=)\s*)")
}

// A value whose code ends with a binary operator continues on the next line.
fn trailing_op(code: &str) -> bool {
    re!(r"(?:[-+*/%^<>=~&|]|\.\.|\b(?:and|or|not))$").test(code)
}

// A line whose code starts with a binary operator continues the expression
// on the line before it (`Motd = "a"` / `.. "b"`). `--` is a comment.
fn leading_op(code: &str) -> bool {
    re!(r"^(?:\.\.|-(?!-)|[+*/%^<>=~&|]|(?:and|or)\b)").test(code)
}

// Chunk-level root table forms (matched against a line's code, comments cut).
fn opener_re() -> &'static super::jsre::Re {
    re!(r"^(?:local\s+)?([A-Za-z_]\w*)\s*(?:<\s*[A-Za-z_]\w*\s*>\s*)?=\s*\{")
}

fn empty_opener(code: &str) -> bool {
    re!(r"^(?:(?:local\s+)?[A-Za-z_]\w*\s*(?:<\s*[A-Za-z_]\w*\s*>\s*)?=|return)\s*\{\s*\}").test(code)
}

fn return_table(code: &str) -> bool {
    re!(r"^return\s*\{").test(code)
}

fn lua_unescape(c: char) -> Option<char> {
    Some(match c {
        '\\' => '\\',
        '"' => '"',
        '\'' => '\'',
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        _ => return None,
    })
}

// Unescape the Lua escapes the editor round-trips: \\ \" \' \n \t \r.
// Anything else stays literal.
fn unescape_lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(u) = it.peek().copied().and_then(lua_unescape) {
                out.push(u);
                it.next();
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Escape text for a Lua quoted string: backslash, the quote char, newline,
/// CR, tab.
pub fn escape_lua_string(s: &str, quote_char: char) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote_char => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

// Does a quoted string's body hold an escape outside \\ \" \' \n \t \r?
fn has_unsupported_escape(body: &str) -> bool {
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        if !matches!(b.get(i + 1), Some(b'\\' | b'"' | b'\'' | b'n' | b't' | b'r')) {
            return true;
        }
        i += 2;
    }
    false
}

struct Scalar {
    quote_char: char,
    value: String,
    unsupported: bool,
}

// A value that is exactly one Lua string literal → its decoded text. A
// single-line long string (`[[...]]`) decodes too and is rewritten as a
// double-quoted string if edited. `unsupported` flags escapes we can't
// re-encode faithfully (\x41, \65, \z …) — such an entry becomes readonly.
fn parse_lua_scalar(code: &str) -> Option<Scalar> {
    let b = code.as_bytes();
    if let Some(&q @ (b'"' | b'\'')) = b.first() {
        let mut i = 1;
        while i < b.len() && b[i] != q {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        if i != b.len() - 1 {
            return None;
        }
        let body = &code[1..b.len() - 1];
        return Some(Scalar {
            quote_char: q as char,
            value: unescape_lua_string(body),
            unsupported: has_unsupported_escape(body),
        });
    }
    // /^\[(=*)\[([\s\S]*)\]\1\]$/ whose middle holds no closer of its own.
    let (eqs, len) = long_open(code)?;
    let close = long_close(eqs);
    if code.len() < len + close.len() || !code.ends_with(&close) {
        return None;
    }
    let mid = &code[len..code.len() - close.len()];
    if mid.contains(&close) {
        return None;
    }
    Some(Scalar { quote_char: '"', value: mid.to_string(), unsupported: false })
}

// Inline comment text for comment-mode descriptions.
fn describe_trailing(trailing: &str) -> Option<String> {
    let mut t = js::trim(trailing).to_string();
    if t.is_empty() {
        return None;
    }
    if re!(r"^--\[=*\[").test(&t) {
        t = re!(r"\]=*\]$").replace_first(&t, "");
    }
    t = js::trim(&re!(r"^(--(\[=*\[)?|;|#)\s*").replace_first(&t, "")).to_string();
    // Strip a numbering prefix (`1 - Easy` → `Easy`), never a range's start
    // (`0-100`, `1 - 16 players`): the lookahead sits before `\s*` so it
    // can't backtrack past the spaces.
    let out = js::trim(&re!(r"^\d+\s*[-–—](?!\s*\d)\s*").replace_first(&t, "")).to_string();
    (!out.is_empty()).then_some(out)
}

fn clean_section_name(s: &str) -> String {
    js::trim(&re!(r"\s*[-–—]\s*\(.+\)\s*$").replace_first(s, "")).to_string()
}

// Classify a full-line comment. `allow_section` is false inside sub-tables
// and function bodies — a banner there doesn't group root-level keys.
fn comment_entry(raw: &str, trimmed: &str, allow_section: bool) -> Entry {
    if let Some(block) = re!(r"^--\[(=*)\[").exec(trimmed) {
        let close = format!("]{}]", block.at(1));
        let open_end = block.end();
        let close_idx = trimmed[open_end..].find(&close).map(|o| o + open_end);
        if let (true, Some(ci)) = (allow_section, close_idx) {
            // A one-line block comment: a section name --[[▓▓[ NAME ]▓▓--]]?
            if let Some(sec) = re!(r"\[\s*(.+?)\s*\]").exec(&trimmed[open_end..ci]) {
                // Decorative: comment banners group keys visually but don't
                // create a real scope — Lua table keys share one namespace.
                return Entry::new(Kind::Section { name: clean_section_name(sec.at(1)), decorative: true }, raw);
            }
        }
        return Entry::new(Kind::Comment { text: String::new() }, raw);
    }
    let body = re!(r"^(--|;|#|//)\s*").replace_first(trimmed, "");
    // A section header: -- ====[ NAME ]==== or # ====[ NAME ]====
    if allow_section {
        if let Some(sec) = re!(r"^\W*\[\s*(.+?)\s*\]\W*$").exec(&body) {
            return Entry::new(Kind::Section { name: clean_section_name(sec.at(1)), decorative: true }, raw);
        }
    }
    // Separators, decoration and pure symbol lines show no text.
    let decorative = re!(r"^[=\-~*.#[\](){}<>/\\|_\s]+$").test(&body) || body.starts_with('=') || body.is_empty();
    Entry::new(Kind::Comment { text: if decorative { String::new() } else { body } }, raw)
}

// Line-comment prefixes besides `--`. A real .lua file (strict) reads a
// leading `;` as an empty statement followed by code (`;B = 2` inside a
// table); sniffed hybrid files ('auto') keep treating it as a comment.
fn comment_prefix(s: &str, strict: bool) -> bool {
    s.starts_with('#') || s.starts_with("//") || (!strict && s.starts_with(';'))
}

fn lex_lua(text: &str, strict: bool) -> Vec<LineInfo<'_>> {
    let mut st = LexState::default();
    text.split('\n')
        .map(|line| {
            let body = line.strip_suffix('\r').unwrap_or(line);
            let start = st.clone();
            // `#` / `//` (and, in sniffed hybrid files, `;`) lines are
            // comments — don't count their braces.
            let skip = st.long.is_none() && comment_prefix(js::trim_start(body), strict);
            let mut lx = LexResult::default();
            if skip {
                st.min = st.brace;
            } else {
                lx = lex_lua_line(body, &mut st);
            }
            LineInfo {
                line,
                body,
                start,
                end: st.clone(),
                skip,
                comment_at: lx.comment_at,
                code_end: lx.code_end,
                code_after_comment: lx.code_after_comment,
            }
        })
        .collect()
}

// The statement-level `return` in a chunk-level line's code — at its start
// or after a `;` (`local Config = {}; return Config`) — as Some(value: true
// when it returns something other than nothing / nil), or None. Strings are
// blanked first so a `"; return"` inside one isn't mistaken for a statement.
// Blocks are tracked like lex_lua_line does: a `return` inside a function
// body (`local function f(x) x = 1; return x end`) never ends the chunk —
// `open_functions` is how many function bodies the line starts inside — and
// the returned value stops at the `end` / `until` / `else` closing the block
// that holds the return (`if X then A = 1; return end` returns nothing).
fn chunk_return(code: &str, open_functions: i32) -> Option<bool> {
    let bare = re!(r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\[(=*)\[[\s\S]*?\]\1\]"#).replace_all(code, "\"\"");
    // Words, numerals (skipped whole, so `0xEnd` reads no keyword), any other char.
    let tokens = re!(r"[A-Za-z_]\w*|\.?\d[\w.]*|\S");
    let mut blocks: Vec<&str> = vec!["function"; open_functions.max(0) as usize];
    let mut stmt_start = true;
    let mut pos = 0;
    while let Some(m) = tokens.exec_from(&bare, pos) {
        pos = m.end();
        let tok = m.as_str();
        if tok == "return" && stmt_start && !blocks.contains(&"function") {
            let from = pos;
            let mut to = bare.len();
            let mut depth = 0;
            while let Some(n) = tokens.exec_from(&bare, pos) {
                pos = n.end();
                let t = n.as_str();
                if depth == 0 && (t == ";" || t == "else" || t == "elseif" || is_block_close(t)) {
                    to = n.start();
                    break;
                }
                if is_block_open(t) {
                    depth += 1;
                } else if is_block_close(t) {
                    depth -= 1;
                }
            }
            let rest = js::trim(&bare[from..to]);
            return Some(!rest.is_empty() && rest != "nil");
        }
        if is_block_open(tok) {
            blocks.push(tok);
        } else if is_block_close(tok) {
            blocks.pop();
        }
        stmt_start = tok == ";";
    }
    None
}

// A line that starts at chunk level: outside every table, parenthesis,
// block and string / comment.
fn at_chunk_level(li: &LineInfo) -> bool {
    !li.skip && li.start.long.is_none() && li.start.brace == 0 && li.start.paren <= 0 && li.start.block <= 0
}

/// The line's code with a trailing comment cut off ("" when it has none).
fn code_of<'a>(li: &LineInfo<'a>) -> &'a str {
    li.code_end.map_or("", |c| &li.body[..c])
}

fn code_text<'a>(li: &LineInfo<'a>) -> &'a str {
    js::trim(code_of(li))
}

fn tail<'a>(li: &LineInfo<'a>) -> &'a str {
    js::trim_end(code_of(li))
}

// A `Key = value` line starting at brace depth `depth`, outside blocks/strings.
fn is_field_line(li: &LineInfo, depth: i32) -> bool {
    !li.skip
        && li.start.long.is_none()
        && li.start.brace == depth
        && li.start.paren <= 0
        && li.start.block <= 0
        && keyval_re().test(li.body)
}

// The root table (see the module header), or None for plain globals. `open`
// / `close` are line indexes (`close` is None for a one-line or
// unterminated table).
fn find_root_table(info: &[LineInfo]) -> Option<RootTable> {
    let top: Vec<usize> = (0..info.len()).filter(|&k| at_chunk_level(&info[k])).collect();
    let table_at = |k: usize, kind: RootKind, name: &str| -> RootTable {
        let li = &info[k];
        let one_line = li.end.brace <= 0;
        let close = if one_line { None } else { (k + 1..info.len()).find(|&j| info[j].end.min < 1) };
        RootTable {
            kind,
            name: name.to_string(),
            open: k,
            close,
            one_line,
            empty: one_line && empty_opener(code_text(li)),
        }
    };

    // a. `return {`
    for &k in top.iter().rev() {
        let li = &info[k];
        if !li.code_after_comment && return_table(code_text(li)) {
            return Some(table_at(k, RootKind::Return, "return"));
        }
    }
    // b. `return Name` → the last chunk-level `local Name = {` / `Name = {` before it.
    for x in (0..top.len()).rev() {
        let li = &info[top[x]];
        if li.code_after_comment {
            continue;
        }
        let Some(m) = re!(r"^return\s+([A-Za-z_]\w*)\s*;?$").exec(code_text(li)) else { continue };
        let name = m.at(1);
        for y in (0..x).rev() {
            let o = &info[top[y]];
            if o.code_after_comment {
                continue;
            }
            if let Some(om) = opener_re().exec(code_text(o)) {
                if om.at(1) == name {
                    return Some(table_at(top[y], RootKind::Named, name));
                }
            }
        }
        break;
    }
    // c. one multi-line table holding `Key = value` fields and nothing else at chunk level.
    let openers: Vec<usize> = top
        .iter()
        .copied()
        .filter(|&k| info[k].end.brace > 0 && !info[k].code_after_comment && opener_re().test(code_text(&info[k])))
        .collect();
    if openers.len() != 1 {
        return None;
    }
    let k = openers[0];
    let name = opener_re().exec(code_text(&info[k])).map(|m| m.at(1).to_string()).unwrap_or_default();
    let t = table_at(k, RootKind::Sole, &name);
    let end = t.close.unwrap_or(info.len() - 1);
    let has_field = (k + 1..=end).any(|j| is_field_line(&info[j], 1));
    if !has_field {
        return None;
    }
    if top.iter().any(|&j| j != k && keyval_re().test(info[j].body)) {
        return None;
    }
    Some(t)
}

fn parse_lua(text: &str, strict: bool) -> Vec<Entry> {
    let info = lex_lua(text, strict);
    let root = find_root_table(&info);
    let container = if root.is_some() { Container::Table } else { Container::Globals };
    let field_depth = i32::from(root.is_some());
    let in_root = |k: usize| match &root {
        None => true,
        Some(r) => !r.one_line && k > r.open && r.close.is_none_or(|c| k <= c),
    };
    // The value is still open after this line: an unclosed brace / paren /
    // function block, or a long string, continued short string or block
    // comment — a block comment opened on a field's line makes the
    // comment's lines part of that field's entry.
    let still_open =
        |li: &LineInfo, base: i32| li.end.brace > base || li.end.paren > 0 || li.end.block > 0 || li.end.long.is_some();

    let mut entries: Vec<Entry> = Vec::new();
    let mut first_line: Vec<usize> = Vec::new(); // entry index → its first line
    let mut i = 0;
    while i < info.len() {
        let li = &info[i];
        let trimmed = js::trim(li.body);
        first_line.push(i);
        if let Some(long) = &li.start.long {
            let kind = if matches!(long, Long::Bracket { comment: true, .. }) {
                Kind::Comment { text: String::new() }
            } else {
                Kind::LuaStructure
            };
            entries.push(Entry { code_end: li.code_end, ..Entry::new(kind, li.line) });
            i += 1;
            continue;
        }
        if trimmed.is_empty() {
            entries.push(Entry::new(Kind::Blank, li.line));
            i += 1;
            continue;
        }
        if trimmed.starts_with("--") || comment_prefix(trimmed, strict) {
            let allow_section = li.start.block <= 0 && li.start.brace <= field_depth;
            entries.push(Entry { code_end: li.code_end, ..comment_entry(li.line, trimmed, allow_section) });
            i += 1;
            continue;
        }
        if is_field_line(li, field_depth) && in_root(i) {
            // A root-level field. Its value may continue over following
            // lines (unclosed `{`, long / continued string, function body,
            // trailing operator, a next code line starting with an operator,
            // a block comment opened on its line) — all of them become ONE
            // readonly entry.
            let Some(m) = keyval_re().exec(li.body) else { unreachable!("is_field_line tested it") };
            let base = li.start.brace;
            let mut pending = li.code_end.is_none_or(|c| c <= m.end()) || trailing_op(tail(li));
            let mut j = i;
            loop {
                while j < info.len() - 1 && (still_open(&info[j], base) || pending) {
                    j += 1;
                    if info[j].code_end.is_some() {
                        pending = trailing_op(tail(&info[j]));
                    }
                }
                // Complete so far — unless it has no separator yet and the
                // next code line (past blank / comment lines) starts with a
                // binary operator.
                let mut lc = j;
                while lc > i && info[lc].code_end.is_none() {
                    lc -= 1;
                }
                if tail(&info[lc]).ends_with([',', ';']) {
                    break;
                }
                let mut k = j + 1;
                while k < info.len()
                    && info[k].code_end.is_none()
                    && info[k].start.long.is_none()
                    && info[k].end.long.is_none()
                {
                    k += 1;
                }
                let Some(next) = info.get(k) else { break };
                if next.skip
                    || next.start.long.is_some()
                    || next.code_end.is_none()
                    || !leading_op(js::trim_start(next.body))
                {
                    break;
                }
                // Sniffed hybrid files: a decoration line (`=====`, `*** Loot
                // ***`, `<Loot>`) starts AND ends with an operator; a real
                // continuation (`.. "b"`, `* 5`) ends with an operand.
                if !strict && trailing_op(tail(next)) {
                    break;
                }
                j = k;
                pending = trailing_op(tail(next));
            }
            let mut kv = build_lua_keyval(&info, i, j, m.as_str(), m.at(2), container);
            if let Some(k) = kv.keyval_mut() {
                k.table_id = Some(0);
            }
            // A chunk-level field sharing its (first or closing) line with a
            // `return` (`A = 1; return A`) ends the chunk too. A block still
            // open at the closing line's start is the value's own function body.
            if root.is_none() {
                let ret = chunk_return(code_text(li), 0).or_else(|| {
                    let last = &info[j];
                    if j > i && last.end.brace <= base && last.end.block <= 0 {
                        chunk_return(code_text(last), last.start.block - li.start.block)
                    } else {
                        None
                    }
                });
                if let Some(value) = ret {
                    kv.return_stmt = true;
                    kv.returns_value = value;
                }
            }
            entries.push(kv);
            i = j + 1;
            continue;
        }
        // Lua structure (local X = {, }, return X, sub-table / function lines).
        let mut e = Entry { code_end: li.code_end, ..Entry::new(Kind::LuaStructure, li.line) };
        if at_chunk_level(li) {
            if let Some(value) = chunk_return(code_text(li), 0) {
                // `return` ends the chunk — nothing may be inserted after this line.
                e.return_stmt = true;
                e.returns_value = value;
            }
        }
        entries.push(e);
        i += 1;
    }

    if let Some(root) = &root {
        let entry_of_line = |line: usize| (0..first_line.len()).rev().find(|&k| first_line[k] <= line);
        if let Some(o) = entry_of_line(root.open) {
            let e = &mut entries[o];
            if !root.one_line {
                e.root_open = true;
            } else if root.empty {
                e.root_empty = true;
            } else {
                e.root_one_line = true;
            }
            e.root_kind = Some(root.kind);
            e.root_name = Some(root.name.clone());
        }
        if let Some(c) = root.close.and_then(entry_of_line) {
            entries[c].root_close = true;
        }
    }
    // Remember a hybrid (sniffed) parse, so the self-checks re-parse the same
    // way — a `;` comment read as code could otherwise shift block depth.
    if !strict {
        for e in &mut entries {
            e.hybrid = true;
        }
    }
    entries
}

fn build_lua_keyval(info: &[LineInfo], i: usize, j: usize, prefix: &str, key: &str, container: Container) -> Entry {
    let first = &info[i];
    let vs = prefix.len();
    // The entry's last line that has code — a trailing block comment's
    // lines have none. A missing separator would go right after that code.
    let mut lc = j;
    while lc > i && info[lc].code_end.is_none() {
        lc -= 1;
    }
    let last = &info[lc];
    let code_end = if lc == i { first.code_end.map_or(vs, |c| c.max(vs)) } else { last.code_end.unwrap_or(0) };
    let offset: usize = info[i..lc].iter().map(|li| li.line.len() + 1).sum();
    let code = if lc == i {
        first.body[vs..code_end].to_string()
    } else {
        let mut parts = vec![&first.body[vs..]];
        parts.extend(info[i + 1..lc].iter().map(|li| li.body));
        parts.push(&last.body[..code_end]);
        parts.join("\n")
    };
    let had_comma = code.ends_with([',', ';']);
    let sep = if had_comma { code.chars().next_back().unwrap_or(',') } else { ',' };
    let value = js::trim(if had_comma { &code[..code.len() - 1] } else { &code }).to_string();
    let trailing = last.body[code_end..].to_string();
    let raw = info[i..=j].iter().map(|li| li.line).collect::<Vec<_>>().join("\n");
    let mut kv = Keyval {
        key: key.to_string(),
        value: value.clone(),
        orig_value: Some(value.clone()),
        is_quoted: false,
        quote_char: None,
        format: Syntax::Lua,
        container,
        prefix: prefix.to_string(),
        inline_desc: None,
        trailing,
        had_comma,
        sep,
        comma_at: offset + code_end,
        readonly: true,
        multiline: false,
        assigns: Vec::new(),
        table_id: None,
    };

    if i == j {
        let scalar = parse_lua_scalar(&value);
        let shape = scan_lua_value(&value);
        kv.readonly = value.is_empty()
            || re!(r"^function\b").test(&value)
            || first.code_after_comment
            || shape.second_field
            || shape.bare_eq
            || first.end.brace < first.start.brace
            || scalar.as_ref().is_some_and(|s| s.unsupported)
            || parse_lua_array_items(&value).is_some_and(|items| items.iter().any(|it| it.unsupported));
        if let Some(s) = scalar {
            kv.value = s.value.clone();
            kv.orig_value = Some(s.value);
            kv.is_quoted = true;
            kv.quote_char = Some(s.quote_char);
        }
        kv.inline_desc = describe_trailing(&kv.trailing);
        kv.assigns = shape.assigns;
    } else {
        let first_trail = first.comment_at.map_or("", |c| &first.body[c..]);
        kv.inline_desc = describe_trailing(first_trail).or_else(|| describe_trailing(&kv.trailing));
        kv.multiline = true;
    }
    Entry::new(Kind::Keyval(kv), &raw)
}

/// Parse a config file. `opts.syntax` None sniffs it.
pub fn parse_config_file(text: &str, opts: ParseOptions) -> Vec<Entry> {
    let syntax = opts.syntax.unwrap_or_else(|| detect_syntax(text));
    // A .lua file (syntax Lua) is lexed as strict Lua; a sniffed one keeps the
    // hybrid comment rules. opts.strict overrides (the self-checks' re-parse).
    match syntax {
        Syntax::Ini => parse_ini(text),
        Syntax::Lua => parse_lua(text, opts.strict.unwrap_or(opts.syntax == Some(Syntax::Lua))),
    }
}

/// How a parsed file is read: INI, Lua globals, or the root table's form —
/// return (`return {`), named (`return Name`) or sole (the only chunk-level
/// table, no return) — and its name.
pub fn config_model(entries: &[Entry]) -> ConfigModel {
    if let Some(root) = entries.iter().find(|e| e.is_root_opener()) {
        // parse_lua sets root_kind / root_name together with the root flags.
        return ConfigModel {
            kind: root.root_kind.map_or(ModelKind::Return, ModelKind::from),
            name: root.root_name.clone(),
        };
    }
    let first_kv = entries.iter().find_map(Entry::keyval);
    if first_kv.is_some_and(|k| k.format == Syntax::Ini) || entries.iter().any(Entry::is_real_section) {
        return ConfigModel { kind: ModelKind::Ini, name: None };
    }
    ConfigModel { kind: ModelKind::Globals, name: None }
}

fn model_key(entries: &[Entry]) -> String {
    config_model(entries).key()
}

// Literal for a rebuilt / new Lua line: strings are escaped; an unquoted
// empty value is never emitted bare (`Key = ,`).
fn format_lua_literal(value: &str, is_quoted: bool, quote_char: Option<char>) -> String {
    if !is_quoted {
        return if js::trim(value).is_empty() { "\"\"".into() } else { value.into() };
    }
    let q = if quote_char == Some('\'') { '\'' } else { '"' };
    format!("{q}{}{q}", escape_lua_string(value, q))
}

fn serialize_ini_keyval(kv: &Keyval, raw_value: &str, raw: &str) -> String {
    let cr = if raw.ends_with('\r') { "\r" } else { "" };
    // INI has no escapes: a line break can't be part of a value (it would
    // start a new line of the file) — it is written as a space.
    let value = re!(r"\r\n|\r|\n").replace_all(raw_value, " ");
    let prefix = &kv.prefix;
    let mut trailing = kv.trailing.clone();
    if js::trim(&value).is_empty() && !kv.is_quoted {
        // An emptied value is written as `Key =` / `Key=` (the line's own
        // prefix). A `;` comment stays (after a space, so it still reads as a
        // comment); a `#` / `--` one would read back as the value — dropped.
        let t = js::trim_start(&trailing);
        let comment = if t.starts_with(';') { format!(" {t}") } else { String::new() };
        return format!("{}{comment}{cr}", prefix.trim_end_matches([' ', '\t']));
    }
    if !trailing.is_empty() && !trailing.starts_with([' ', '\t']) {
        trailing = format!(" {trailing}");
    }
    let quote = kv.is_quoted.then(|| kv.quote_char.unwrap_or('"'));
    let literal = ini_literal(&value, quote, &trailing);
    format!("{prefix}{literal}{trailing}{cr}")
}

fn serialize_keyval(e: &Entry, kv: &Keyval) -> String {
    let raw = &e.raw;
    // Untouched parsed line → `raw` verbatim: the exact original formatting
    // (spacing around `=`, single vs double quotes, a trailing `\r` on CRLF
    // files). Readonly entries (multi-line values, two statements on one
    // line, functions) are never rebuilt.
    if kv.readonly || kv.orig_value.as_deref() == Some(kv.value.as_str()) {
        return raw.clone();
    }
    let value = &kv.value;
    if kv.format == Syntax::Ini {
        return serialize_ini_keyval(kv, value, raw);
    }
    // A Lua value cleared to nothing would write `Key = ,` — keep the line.
    if !kv.is_quoted && js::trim(value).is_empty() && kv.orig_value.is_some() {
        return raw.clone();
    }
    // Rebuild from the parsed pieces: the original `indent key = ` prefix,
    // the separator recorded at parse time, the trailing comment, and the
    // line's own EOL.
    let comma = if kv.had_comma { kv.sep.to_string() } else { String::new() };
    let cr = if raw.ends_with('\r') { "\r" } else { "" };
    format!("{}{}{comma}{}{cr}", kv.prefix, format_lua_literal(value, kv.is_quoted, kv.quote_char), kv.trailing)
}

/// The entries as file text.
pub fn serialize_config(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|e| match e.keyval() {
            Some(kv) => serialize_keyval(e, kv),
            None => e.raw.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// The sectionName → keyName → entryIndex lookup for the schema renderer.
// `has_structured_sections` is true only when the file has a REAL section
// marker (an INI `[Section]` line). Decorative comment banners still bucket
// keys — schemas whose section ids match the banner names resolve via the
// exact hit — but they must NOT make the file "structured": Lua table keys
// share one flat namespace, and banner names rarely equal schema section ids
// ("UPGRADE STORAGE EXTRA CAPACITY" vs "UpgradeStorage"). `section_names`
// lists every section marker's name — also a banner with no fields under it
// yet, which has no bucket but is still where its keys belong.
pub fn build_section_key_index(entries: &[Entry]) -> SectionKeyIndex {
    let mut index = SectionKeyIndex::default();
    let mut current = String::new();
    for (i, e) in entries.iter().enumerate() {
        match &e.kind {
            Kind::Section { name, decorative } => {
                current = name.clone();
                if !decorative {
                    index.has_structured_sections = true;
                }
                if !current.is_empty() && !index.section_names.contains(&current) {
                    index.section_names.push(current.clone());
                }
            }
            Kind::Keyval(kv) => {
                let bucket = index.key_index_map.entry(current.clone()).or_default();
                // A repeat in the same table keeps the later line (Lua's
                // last-wins); the same name in two different Lua tables is
                // ambiguous → None, which resolve_entry_idx never binds.
                let v = match bucket.get(&kv.key) {
                    Some(None) => None,
                    Some(Some(p)) if entries[*p].keyval().map(|k| k.table_id) != Some(kv.table_id) => None,
                    _ => Some(i),
                };
                bucket.insert(kv.key.clone(), v);
            }
            _ => {}
        }
    }
    index
}

// Section names are compared case- and punctuation-insensitively, because a
// decorative banner is prose ("UPGRADE STORAGE EXTRA CAPACITY") while a
// schema section id is an identifier ("UpgradeStorage").
fn norm_section(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

// Find the FILE's section name for a schema section id: exact, then
// normalized equality, then "the banner expands the id" prefix. A prefix hit
// only counts when exactly one banner matches — two candidates mean we can't
// tell them apart, and guessing would silently bind the row to the wrong
// block. Candidates are every section marker in the file, not only the ones
// that already hold a field.
fn match_section_by_name(index: &SectionKeyIndex, section_id: &str) -> Option<String> {
    if index.key_index_map.contains_key(section_id) {
        return Some(section_id.to_string());
    }
    let want = norm_section(section_id);
    if want.is_empty() {
        return None;
    }
    let mut names: Vec<&String> = Vec::new();
    for n in index.section_names.iter().chain(index.key_index_map.keys()) {
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    }
    if let Some(exact) = names.iter().find(|n| norm_section(n) == want) {
        return Some((*exact).clone());
    }
    let prefixed: Vec<&&String> = names.iter().filter(|n| norm_section(n).starts_with(&want)).collect();
    (prefixed.len() == 1).then(|| (*prefixed[0]).clone())
}

// Resolve a schema (sectionId, keyName) to an entry index. Structured (INI)
// configs get strict per-section scoping, so a key name repeated under two
// `[Section]`s can't leak across scopes.
//
// Flat configs (no sections, or decorative banners only) try the banner
// whose name matches the schema section, then fall back to scanning every
// bucket — but ONLY when the key name is unique in the file. A key repeated
// under two banners (`Damage` under both `[ AK47 ]` and `[ M4 ]`) is
// ambiguous: the row is hidden rather than wired to the wrong line. A bucket
// entry of None (the name repeats in two different Lua tables) is ambiguous
// too: it stops the lookup without binding.
pub fn resolve_entry_idx(index: &SectionKeyIndex, section_id: &str, key_name: &str) -> Option<usize> {
    if let Some(v) = index.key_index_map.get(section_id).and_then(|b| b.get(key_name)) {
        return *v;
    }
    if index.has_structured_sections {
        return None;
    }
    if let Some(name) = match_section_by_name(index, section_id) {
        if let Some(v) = index.key_index_map.get(&name).and_then(|b| b.get(key_name)) {
            return *v;
        }
    }
    let owners: Vec<&KeyBucket> = index.key_index_map.values().filter(|b| b.contains_key(key_name)).collect();
    if owners.len() == 1 {
        owners[0].get(key_name).copied().flatten()
    } else {
        None
    }
}

// entry index → its schema binding: the SAME binding the rendered rows use
// (resolve_entry_idx), so save-time clamping, the footer reset and the "all
// at defaults" check touch exactly the lines the rows show. Entries no schema
// key resolves to are absent; when two schema keys resolve to one entry the
// first in schema order wins.
pub fn build_entry_key_def_map(entries: &[Entry], schema: Option<&ConfigSchema>) -> KeyDefMap {
    let mut map = KeyDefMap::new();
    let Some(schema) = schema else { return map };
    let index = build_section_key_index(entries);
    for (section_id, section) in &schema.sections {
        for (key_name, key_def) in &section.keys {
            if let Some(idx) = resolve_entry_idx(&index, section_id, key_name) {
                map.entry(idx).or_insert_with(|| EntryKeyDef {
                    section_id: section_id.clone(),
                    key_name: key_name.clone(),
                    key_def: key_def.clone(),
                });
            }
        }
    }
    map
}

// Tolerate common schema slips instead of failing the editor: a section
// without `keys` is empty, a null / non-object key definition is skipped, and
// `options` written as plain values (["Easy","Hard"] / [1,2]) become {value}.
// None for a schema that isn't an object at all.
pub fn normalize_schema(schema: &Value) -> Option<ConfigSchema> {
    if !matches!(schema, Value::Object(_) | Value::Array(_)) {
        return None;
    }
    let mut out = ConfigSchema::default();
    if let Value::Object(m) = schema {
        out.fields = m.iter().filter(|(k, _)| k.as_str() != "sections").map(|(k, v)| (k.clone(), v.clone())).collect();
    }
    let sections = js_get(schema, "sections").filter(|v| truthy(v));
    for (id, raw_section) in sections.map(js::object_entries).unwrap_or_default() {
        if !matches!(raw_section, Value::Object(_) | Value::Array(_)) {
            continue;
        }
        let mut section = SchemaSection::default();
        if let Value::Object(m) = raw_section {
            section.fields = m.iter().filter(|(k, _)| k.as_str() != "keys").map(|(k, v)| (k.clone(), v.clone())).collect();
        }
        let raw_keys = js_get(raw_section, "keys").filter(|v| matches!(v, Value::Object(_) | Value::Array(_)));
        for (key_name, raw_def) in raw_keys.map(js::object_entries).unwrap_or_default() {
            let Value::Object(def) = raw_def else { continue };
            let mut def = def.clone();
            if let Some(options) = def.get("options") {
                let normalized: Vec<Value> = match options {
                    Value::Array(list) => list
                        .iter()
                        .filter(|o| match o {
                            Value::Null => false,
                            Value::Object(m) => m.contains_key("value"),
                            Value::Array(_) => false,
                            _ => true,
                        })
                        .map(|o| match o {
                            Value::Object(_) => o.clone(),
                            plain => serde_json::json!({ "value": plain }),
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                if normalized.is_empty() {
                    def.remove("options");
                } else {
                    def.insert("options".into(), Value::Array(normalized));
                }
            }
            section.keys.insert(key_name, KeyDef(def));
        }
        out.sections.insert(id, section);
    }
    Some(out)
}

// Map a schema section id onto the section name the file ACTUALLY uses, so
// writes land where resolve_entry_idx reads from: a decorative banner's text
// rarely equals the schema's section id, and append_keyval matches section
// markers by name. Resolution mirrors resolve_entry_idx: exact / normalized
// banner name first, then the section of one of the schema section's own
// keys — only a key that lives in exactly ONE bucket. Falls back to the
// schema id when nothing resolves (append_keyval's "after the last keyval").
pub fn resolve_section_name(index: &SectionKeyIndex, section_id: &str, key_names: &[&str]) -> String {
    if index.key_index_map.contains_key(section_id) || index.has_structured_sections {
        return section_id.to_string();
    }
    if let Some(name) = match_section_by_name(index, section_id) {
        return name;
    }
    for key_name in key_names {
        let owners: Vec<&String> =
            index.key_index_map.iter().filter(|(_, b)| b.contains_key(*key_name)).map(|(n, _)| n).collect();
        if owners.len() == 1 {
            return owners[0].clone();
        }
    }
    section_id.to_string()
}

/// The type a value reads as: every form a number check accepts is a
/// number — int is `-?\d+` only; `.5`, `3.`, `1e3`, `-2.5E-3` are float.
pub fn guess_value_type(val: &str) -> SchemaType {
    if val == "true" || val == "false" {
        SchemaType::Bool
    } else if is_int(val) {
        SchemaType::Int
    } else if is_float(val) {
        SchemaType::Float
    } else {
        SchemaType::String
    }
}

// An entry with code on it. `code_end` is Lua-only; a missing one means no code.
fn has_code(e: &Entry) -> bool {
    e.is_keyval() || e.code_end.is_some()
}

// The first entry from index `from` through `to` that has code on it.
fn next_code_entry(entries: &[Entry], from: usize, to: usize) -> Option<&Entry> {
    (from..entries.len()).take_while(|&i| i <= to).map(|i| &entries[i]).find(|e| has_code(e))
}

// A table line whose code starts with a field separator (`;B = 2`, `, C = 3`).
fn leads_with_separator(e: Option<&Entry>) -> bool {
    e.is_some_and(|e| !e.is_keyval() && re!(r"^[ \t]*[,;]").test(&e.raw))
}

// Give a keyval a trailing comma (before any inline comment) so a field can
// follow it inside a table.
fn with_comma(e: &Entry) -> Entry {
    let mut out = e.clone();
    if let Some(at) = e.keyval().map(|kv| kv.comma_at.min(e.raw.len())) {
        out.raw = format!("{},{}", &e.raw[..at], &e.raw[at..]);
        if let Some(kv) = out.keyval_mut() {
            kv.had_comma = true;
            kv.sep = ',';
        }
    }
    out
}

// The same entries with every parsed keyval back at its original value — the
// file's structure without the unsaved edits, for the self-checks below.
fn structure_only(entries: &[Entry]) -> Vec<Entry> {
    entries
        .iter()
        .map(|e| {
            let mut e = e.clone();
            if let Some(kv) = e.keyval_mut() {
                if let Some(orig) = &kv.orig_value {
                    if kv.value != *orig {
                        kv.value = orig.clone();
                    }
                }
            }
            e
        })
        .collect()
}

fn reparse(entries: &[Entry], syntax: Syntax) -> Vec<Entry> {
    let strict = syntax == Syntax::Lua && !entries.iter().any(|e| e.hybrid);
    parse_config_file(&serialize_config(entries), ParseOptions { syntax: Some(syntax), strict: Some(strict) })
}

// Name of the real INI `[Section]` each entry sits in ("" before the first).
fn ini_scopes(entries: &[Entry]) -> Vec<String> {
    let mut cur = String::new();
    entries
        .iter()
        .map(|e| {
            if let Kind::Section { name, decorative: false } = &e.kind {
                cur = name.clone();
            }
            cur.clone()
        })
        .collect()
}

fn find_index(entries: &[Entry], pred: impl Fn(&Entry) -> bool) -> i64 {
    entries.iter().position(pred).map_or(-1, |i| i as i64)
}

// Insert a new keyval entry: the schema's optional-key toggle adds a real
// line so the value is written back to the config file.
//
// Placement depends on how the file is read (see config_model):
//   - Lua root table: after the last field of the `section_hint` block inside
//     the table, else after the last field, else just before the table's
//     closing `}`. A one-line empty root (`local Config = {}`, `return {}`)
//     is expanded onto separate lines first. The last code line before the
//     new one (a field, a positional item, `["k"] = v`, a sub-table's `}`)
//     gets a trailing comma if it lacks one, and the new line ends with one.
//   - Lua globals: `Key = value` without a comma (unless the neighbouring
//     line carries one — a brace-less field list), after the last global
//     and before a chunk-level `return`.
//   - INI: no comma, inside the matching `[Section]` (created at the end if
//     the file has sections but not this one), copying a sibling's `=`
//     spacing. An empty value is written `Key =`; a value that would read
//     back differently bare (` ; x`, ` # x`) is quoted.
// New lines copy a sibling's indentation and use CRLF when the file does.
//
// REFUSAL CONTRACT: None when the key can't be added safely —
//   - the root table is a one-line non-empty table (`local C = { A = 1 }`),
//     or has no closing line to insert before;
//   - the key can't be written as a plain key (a Lua keyword /
//     non-identifier, an INI key with `=`, whitespace, `;`, `#`, `[`, `]`);
//   - the target table / INI section already has a line for that key (the
//     row was ambiguous — another line would only shadow or be shadowed);
//   - the self-check fails: the result is serialized and re-parsed, and the
//     new key must come back as an editable field that resolve_entry_idx
//     binds (for `section_hint` / `section_id`) to exactly the inserted
//     line, with the file still read the same way (same model, same root
//     table) and every other field unchanged.
pub fn append_keyval(entries: &[Entry], key: &str, value: &str, opts: &AppendOptions) -> Option<Vec<Entry>> {
    let section_hint = opts.section_hint.as_deref().filter(|s| !s.is_empty());
    let kv = |i: usize| entries[i].keyval().expect("a keyval index");
    let kv_idx: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].is_keyval()).collect();
    let first_kv: Option<&Entry> = kv_idx.first().map(|&i| &entries[i]);
    let has_real_sections = entries.iter().any(Entry::is_real_section);
    let root_idx = find_index(entries, Entry::is_root_opener);
    let container = first_kv.and_then(Entry::keyval).map(|k| k.container).unwrap_or(if root_idx != -1 {
        Container::Table
    } else if has_real_sections || opts.format == Some(Syntax::Ini) {
        Container::Ini
    } else {
        Container::Globals
    });
    let syntax = if container == Container::Ini { Syntax::Ini } else { Syntax::Lua };
    let nl = if entries.iter().any(|e| e.raw.ends_with('\r')) { "\r" } else { "" };

    let key_ok = match syntax {
        Syntax::Lua => re!(r"^[A-Za-z_]\w*$").test(key) && !LUA_KEYWORDS.contains(&key),
        Syntax::Ini => ini_key_ok(key) && !key.starts_with("--") && !key.starts_with("//"),
    };
    if !key_ok {
        return None;
    }

    let open_idx = find_index(entries, |e| e.root_open);
    let close_idx = find_index(entries, |e| e.root_close);
    let expand_idx = if container == Container::Table { find_index(entries, |e| e.root_empty) } else { -1 };
    if container == Container::Table && expand_idx == -1 && (open_idx == -1 || close_idx == -1) {
        return None;
    }
    let inside_root = |idx: i64| open_idx < idx && idx <= close_idx;

    // One Lua table (or the global namespace) per file: any existing line
    // for the key — its own, or a second statement on another field's
    // readonly line (`A = 1; Key = 2`) — means the row was ambiguous: refuse
    // instead of adding a shadow.
    if syntax == Syntax::Lua && kv_idx.iter().any(|&i| kv(i).key == key || kv(i).assigns.iter().any(|a| a == key)) {
        return None;
    }
    // A globals file that returns a value (`return setmetatable(...)`,
    // `local Config = {}; return Config`) hands the mod what it returns — a
    // new global would never reach it, so don't write one.
    if container == Container::Globals && entries.iter().any(|e| e.returns_value) {
        return None;
    }

    // The last field to insert after. Inside a Lua table that's the last
    // line with code, not just the last bound field — an unbound item after
    // it (`;B = 2`, `"x",`, `["k"] = v`) must stay before the new line, or
    // its leading separator would follow the new line's comma (`,;` doesn't
    // parse).
    let is_anchor = |i: usize| {
        let e = &entries[i];
        e.is_keyval()
            || (container == Container::Table && has_code(e) && !e.root_open && !e.root_close && inside_root(i as i64))
    };
    let last_kv_in = |from: i64, to: i64| -> i64 {
        let mut i = to - 1;
        while i >= from {
            if is_anchor(i as usize) {
                return i;
            }
            i -= 1;
        }
        -1
    };
    // Appending at the very end goes before a final empty line so the file
    // keeps its trailing newline.
    let mut end_idx = entries.len() as i64;
    if let Some(last) = entries.last() {
        if last.is_blank() && last.raw.is_empty() {
            end_idx -= 1;
        }
    }

    let mut insert_idx: i64 = -1;
    let mut new_section = false;

    if expand_idx == -1 {
        let sec_start = match section_hint {
            Some(h) => entries
                .iter()
                .enumerate()
                .position(|(i, e)| {
                    e.section_name() == Some(h) && (container != Container::Table || inside_root(i as i64))
                })
                .map_or(-1, |i| i as i64),
            None => -1,
        };
        if sec_start != -1 {
            // The section ends at the next section marker or the root table's `}`.
            let mut sec_end = entries.len() as i64;
            for (i, e) in entries.iter().enumerate().skip(sec_start as usize + 1) {
                if e.is_section() {
                    sec_end = i as i64;
                    break;
                }
                if e.root_close {
                    sec_end = i as i64 + 1;
                    break;
                }
            }
            let last = last_kv_in(sec_start + 1, sec_end);
            insert_idx = if last != -1 { last + 1 } else { sec_start + 1 };
        } else if section_hint.is_some() && container == Container::Ini && has_real_sections {
            new_section = true;
            insert_idx = end_idx;
        }

        if insert_idx == -1 {
            insert_idx = if container == Container::Table {
                let last = last_kv_in(open_idx + 1, close_idx);
                if last != -1 {
                    last + 1
                } else {
                    close_idx
                }
            } else if let Some(&last) = kv_idx.last() {
                last as i64 + 1
            } else if container == Container::Globals {
                let ret = find_index(entries, |e| e.return_stmt);
                if ret != -1 {
                    ret
                } else {
                    end_idx
                }
            } else {
                end_idx
            };
        }
        // Never past the line that closes the root table (it may be a field:
        // `B = 2 }`) — the new line goes before it.
        if container == Container::Table && insert_idx > close_idx {
            insert_idx = close_idx;
        }
        // Nor past a chunk-level `return`: Lua requires it to be the last
        // statement, so a line after it doesn't load.
        if container == Container::Globals {
            let ret = find_index(entries, |e| e.return_stmt);
            if ret != -1 && insert_idx > ret {
                insert_idx = ret;
            }
        }
        if container == Container::Ini {
            let scopes = ini_scopes(entries);
            let scope = if new_section {
                section_hint.unwrap_or_default().to_string()
            } else {
                scopes.get((insert_idx - 1).max(0) as usize).cloned().unwrap_or_default()
            };
            if kv_idx.iter().any(|&i| kv(i).key == key && scopes[i] == scope) {
                return None;
            }
        }
    }

    // Indentation: the neighbouring field's, else the last code line's
    // inside the root table, else the first field's, else the root opener's + 4.
    let anchor: Option<&Entry> = if insert_idx > 0 { entries.get(insert_idx as usize - 1) } else { None };
    let anchor_kv = anchor.filter(|a| a.is_keyval());
    let indent: String = if expand_idx != -1 {
        format!("{}    ", leading_ws(&entries[expand_idx as usize].raw))
    } else if let Some(a) = anchor_kv {
        leading_ws(&a.raw).to_string()
    } else if container == Container::Table {
        let mut code_line: Option<&Entry> = None;
        let mut i = insert_idx - 1;
        while i > open_idx && code_line.is_none() {
            if has_code(&entries[i as usize]) {
                code_line = Some(&entries[i as usize]);
            }
            i -= 1;
        }
        match (code_line, first_kv) {
            (Some(c), _) => leading_ws(&c.raw).to_string(),
            (None, Some(f)) => leading_ws(&f.raw).to_string(),
            (None, None) => format!("{}    ", leading_ws(&entries[open_idx as usize].raw)),
        }
    } else if let Some(f) = first_kv {
        leading_ws(&f.raw).to_string()
    } else {
        String::new()
    };

    let mut eq = " = ".to_string();
    let sibling: Option<&Entry> = anchor_kv.or(first_kv);
    let sibling_kv = sibling.and_then(Entry::keyval);
    if syntax == Syntax::Ini {
        if let Some(s) = sibling_kv.filter(|s| !s.prefix.is_empty()) {
            // Skip the prefix's leading `\s*` as the INI pattern matched it —
            // it also holds a UTF-8 BOM, which leading_ws (and so the new
            // line's indent) leaves out.
            let lead = re!(r"^\s*").exec(&s.prefix).map_or(0, |m| m.end());
            let rest = s.prefix.get(lead + s.key.len()..).unwrap_or("");
            eq = if rest.is_empty() { " = ".into() } else { rest.into() };
        }
    }

    let (literal, quoted) = if syntax == Syntax::Ini {
        let quoted = opts.is_quoted && !value.is_empty();
        let literal = if js::trim(value).is_empty() && !quoted {
            String::new()
        } else {
            ini_literal(value, quoted.then_some('"'), "")
        };
        (literal, quoted)
    } else {
        let quoted = opts.is_quoted || js::trim(value).is_empty();
        (format_lua_literal(value, quoted, Some('"')), quoted)
    };
    // Table fields always end with a comma — unless the next code line in the
    // table starts with its own separator (`;B = 2`, `, C = 3`): `,;` doesn't
    // parse, so that separator follows the new field instead. Globals get
    // none — unless the file is a brace-less field list whose siblings end
    // with commas (a table body the mod wraps itself), whose own convention
    // is kept.
    let next_code = if container == Container::Table && expand_idx == -1 {
        next_code_entry(entries, insert_idx as usize, close_idx as usize)
    } else {
        None
    };
    let comma = if (container == Container::Table && !leads_with_separator(next_code))
        || (container == Container::Globals && sibling_kv.is_some_and(|s| s.had_comma && s.sep == ','))
    {
        ","
    } else {
        ""
    };
    let prefix = format!("{indent}{key}{eq}");
    let text = if syntax == Syntax::Ini && literal.is_empty() {
        prefix.trim_end_matches([' ', '\t']).to_string()
    } else {
        format!("{prefix}{literal}{comma}")
    };
    let mut new_entry = Entry::new(
        Kind::Keyval(Keyval {
            key: key.to_string(),
            value: value.to_string(),
            orig_value: None,
            is_quoted: quoted,
            quote_char: quoted.then_some('"'),
            format: syntax,
            container,
            prefix: prefix.clone(),
            inline_desc: None,
            trailing: String::new(),
            had_comma: !comma.is_empty(),
            sep: ',',
            comma_at: prefix.len() + literal.len(),
            readonly: false,
            multiline: false,
            assigns: Vec::new(),
            table_id: (syntax == Syntax::Lua).then_some(0),
        }),
        &text,
    );

    let mut out = entries.to_vec();
    let new_idx;
    if expand_idx != -1 {
        let ei = expand_idx as usize;
        let e = &entries[ei];
        let cr = if e.raw.ends_with('\r') { "\r" } else { "" };
        let body = e.raw.strip_suffix('\r').unwrap_or(&e.raw);
        let open = body.find('{')?;
        let close = open + body[open..].find('}')?;
        new_entry.raw.push_str(nl);
        let lw = leading_ws(body);
        let opener = Entry {
            kind: Kind::LuaStructure,
            raw: format!("{}{nl}", &body[..open + 1]),
            root_open: true,
            root_empty: false,
            code_end: Some(open + 1),
            ..e.clone()
        };
        let closer = Entry {
            raw: format!("{lw}{}{cr}", &body[close..]),
            root_close: true,
            code_end: Some(lw.len() + 1),
            ..Entry::new(Kind::LuaStructure, "")
        };
        out.remove(ei);
        out.insert(ei, closer);
        out.insert(ei, new_entry);
        out.insert(ei, opener);
        new_idx = ei + 1;
    } else {
        if container == Container::Table {
            // The last code line before the new one, inside the root table,
            // must end with a separator (or be the table's own `{`).
            let mut i = insert_idx - 1;
            while i >= open_idx {
                let iu = i as usize;
                if let Some(k) = out[iu].keyval() {
                    if !k.had_comma {
                        out[iu] = with_comma(&out[iu]);
                    }
                    break;
                }
                let Some(ce) = out[iu].code_end else {
                    i -= 1;
                    continue;
                };
                let last = ce.checked_sub(1).and_then(|p| out[iu].raw.as_bytes().get(p).copied());
                if !matches!(last, Some(b',' | b';' | b'{')) {
                    let raw = &out[iu].raw;
                    let at = ce.min(raw.len());
                    out[iu] = Entry { raw: format!("{},{}", &raw[..at], &raw[at..]), code_end: Some(ce + 1), ..out[iu].clone() };
                }
                break;
            }
        }
        let mut to_insert: Vec<Entry> = Vec::new();
        if new_section {
            if insert_idx > 0 && !entries[insert_idx as usize - 1].is_blank() {
                to_insert.push(Entry::new(Kind::Blank, ""));
            }
            let h = section_hint.unwrap_or_default();
            to_insert.push(Entry::new(Kind::Section { name: h.to_string(), decorative: false }, &format!("[{h}]")));
        }
        to_insert.push(new_entry);
        let iu = insert_idx as usize;
        let at_end = iu >= entries.len();
        let n = to_insert.len();
        for (k, e) in to_insert.iter_mut().enumerate() {
            if !(at_end && k == n - 1) {
                e.raw.push_str(nl);
            }
        }
        // Becoming the new last line: the old last line now needs its own EOL.
        if at_end && !nl.is_empty() && iu > 0 && !out[iu - 1].raw.ends_with('\r') {
            out[iu - 1].raw.push('\r');
        }
        for (k, e) in to_insert.into_iter().enumerate() {
            out.insert(iu + k, e);
        }
        new_idx = iu + n - 1;
    }

    let check = AppendCheck { key, value, quoted, syntax, section_hint, section_id: opts.section_id.as_deref() };
    verify_append(entries, &out, new_idx, &check).then_some(out)
}

// append_keyval's self-check (see its REFUSAL CONTRACT).
struct AppendCheck<'a> {
    key: &'a str,
    value: &'a str,
    quoted: bool,
    syntax: Syntax,
    section_hint: Option<&'a str>,
    section_id: Option<&'a str>,
}

fn verify_append(before: &[Entry], out: &[Entry], new_idx: usize, c: &AppendCheck) -> bool {
    let probe = structure_only(out);
    let line: usize = probe[..new_idx].iter().map(|e| line_count(&e.raw)).sum();
    let re = reparse(&probe, c.syntax);
    let mut re_idx = None;
    let mut l = 0;
    for (k, e) in re.iter().enumerate() {
        if l > line {
            break;
        }
        if l == line {
            re_idx = Some(k);
            break;
        }
        l += line_count(&e.raw);
    }
    let Some(re_idx) = re_idx else { return false };
    let Some(ne) = re[re_idx].keyval() else { return false };
    if ne.key != c.key || ne.readonly {
        return false;
    }
    if ne.value != c.value && (c.quoted || ne.value != js::trim(c.value)) {
        return false;
    }
    if c.syntax == Syntax::Lua && model_key(&re) != model_key(&reparse(&structure_only(before), c.syntax)) {
        return false;
    }
    let index = build_section_key_index(&re);
    if resolve_entry_idx(&index, c.section_hint.unwrap_or(""), c.key) != Some(re_idx) {
        return false;
    }
    if let Some(id) = c.section_id {
        if resolve_entry_idx(&index, id, c.key) != Some(re_idx) {
            return false;
        }
    }
    let others = |list: &[Entry], skip: usize| -> Vec<(String, String, bool)> {
        list.iter()
            .enumerate()
            .filter(|(k, _)| *k != skip)
            .filter_map(|(_, e)| e.keyval())
            .map(|kv| (kv.key.clone(), kv.value.clone(), kv.readonly))
            .collect()
    };
    others(&probe, new_idx) == others(&re, re_idx)
}

// Every line that defines the same key as entries[idx] in the same table:
// all of a Lua file's fields share one table (the root table, or the
// globals) — including a readonly line whose second statement assigns the
// key (`A = 1; Key = 2`) — and an INI key is scoped by its `[Section]`.
fn same_key_lines(entries: &[Entry], idx: usize) -> Vec<usize> {
    let Some(target) = entries[idx].keyval() else { return Vec::new() };
    if target.format == Syntax::Ini {
        let scopes = ini_scopes(entries);
        return (0..entries.len())
            .filter(|&k| entries[k].keyval().is_some_and(|e| e.key == target.key) && scopes[k] == scopes[idx])
            .collect();
    }
    (0..entries.len())
        .filter(|&k| {
            entries[k].keyval().is_some_and(|e| {
                e.format != Syntax::Ini && (e.key == target.key || e.assigns.iter().any(|a| *a == target.key))
            })
        })
        .collect()
}

/// [`remove_keyvals_at`] that also says which entry indexes went.
pub(crate) fn remove_keyvals_at_tracked(entries: &[Entry], idxs: &[usize]) -> Option<(Vec<Entry>, BTreeSet<usize>)> {
    let mut drop = BTreeSet::new();
    for &idx in idxs {
        if idx >= entries.len() || !entries[idx].is_keyval() {
            return None;
        }
        drop.extend(same_key_lines(entries, idx));
    }
    let kv = |k: usize| entries[k].keyval().expect("a keyval index");
    if drop.is_empty() || drop.iter().any(|&k| kv(k).readonly) {
        return None;
    }
    // Inside a table, a removed field's successor that starts with its own
    // separator (`;B = 2`, `, C = 3`) would then follow `{` or the previous
    // field's separator — `{;` / `,;` don't parse.
    for &k in &drop {
        if kv(k).container != Container::Table {
            continue;
        }
        let mut n = k + 1;
        while n < entries.len() && (drop.contains(&n) || !has_code(&entries[n])) {
            n += 1;
        }
        if leads_with_separator(entries.get(n)) {
            return None;
        }
    }
    let out: Vec<Entry> =
        entries.iter().enumerate().filter(|(k, _)| !drop.contains(k)).map(|(_, e)| e.clone()).collect();
    if kv(idxs[0]).format != Syntax::Ini
        && model_key(&reparse(&structure_only(&out), Syntax::Lua))
            != model_key(&reparse(&structure_only(entries), Syntax::Lua))
    {
        return None;
    }
    Some((out, drop))
}

// Remove every line of the keys at `idxs` (see same_key_lines), so the mod
// really reads nil. Refuses (None) when one of those lines is readonly (it
// may share its line with other code) or when the removal would change how
// the file is read (a globals file left with a single table would be re-read
// as that table's fields, or a lone global table losing its last field would
// turn into a plain global).
pub fn remove_keyvals_at(entries: &[Entry], idxs: &[usize]) -> Option<Vec<Entry>> {
    remove_keyvals_at_tracked(entries, idxs).map(|(out, _)| out)
}

// Remove a key by the index resolve_entry_idx handed the row being toggled
// off — every line of that key in the same table goes (Lua's last-wins would
// otherwise bring an earlier duplicate back to life). Same refusal contract
// as remove_keyvals_at.
pub fn remove_keyval_at(entries: &[Entry], idx: usize) -> Option<Vec<Entry>> {
    if idx >= entries.len() || !entries[idx].is_keyval() {
        return None;
    }
    remove_keyvals_at(entries, &[idx])
}

// Remove keyval entries with the given key. With `section_hint`, only
// entries inside that section go — needed when the schema has the same key
// name under several sections. Without it (or when the file has no marker
// of that name — a flat config.lua) every line of the key goes.
pub fn remove_keyval(entries: &[Entry], key: &str, section_hint: Option<&str>) -> Vec<Entry> {
    let flat = |entries: &[Entry]| {
        entries.iter().filter(|e| e.keyval().is_none_or(|k| k.key != key)).cloned().collect::<Vec<_>>()
    };
    let Some(hint) = section_hint.filter(|h| !h.is_empty()) else { return flat(entries) };
    if !entries.iter().any(|e| e.section_name() == Some(hint)) {
        return flat(entries);
    }
    let mut current = String::new();
    entries
        .iter()
        .filter(|e| {
            if let Some(name) = e.section_name() {
                current = name.to_string();
                return true;
            }
            !(e.keyval().is_some_and(|k| k.key == key) && current == hint)
        })
        .cloned()
        .collect()
}

// Is a value of the given schema type written as a quoted string? Numbers /
// bools / array literals stay bare; textual types (color, keybind, text) are
// quoted. A select is quoted unless every option value is a number or
// boolean. `options` may still hold plain values on a schema that hasn't
// been through normalize_schema.
pub fn value_needs_quote(ty: Option<&str>, options: Option<&Vec<Value>>) -> bool {
    if ty == Some("select") {
        let values: Vec<Option<&Value>> = options.map(|o| o.iter().map(option_value).collect()).unwrap_or_default();
        return !(!values.is_empty() && values.iter().all(|v| matches!(v, Some(Value::Number(_) | Value::Bool(_)))));
    }
    matches!(ty, Some("string" | "text" | "color" | "keybind"))
}

/// A schema type the editor has a widget for (anything else is inferred).
pub fn is_known_type(ty: Option<&str>) -> bool {
    ty.and_then(SchemaType::parse).is_some()
}

// Quoting for a value written under `key_def`: a known schema type decides;
// an unknown or missing type keeps `fallback` (the line's existing quoting).
pub fn key_def_needs_quote(key_def: Option<&KeyDef>, fallback: bool) -> bool {
    match key_def {
        Some(d) if is_known_type(d.ty()) => value_needs_quote(d.ty(), d.options()),
        _ => fallback,
    }
}

// A close-quote is escaped only when preceded by an odd number of
// backslashes (`\\"` is a literal backslash + the close quote).
fn is_quote_escaped(s: &[u8], idx: usize) -> bool {
    s[..idx].iter().rev().take_while(|&&c| c == b'\\').count() % 2 == 1
}

// A Lua-style array literal's items: `text` is the decoded string for a
// quoted item, the item's code for a bare one. A quoted item with an escape
// we can't re-encode (\x41, \65, \u{..}, \z) is `unsupported` — its keyval
// is readonly, like a scalar string's. None when the input doesn't look like
// an array literal. Quote-aware split on `,` and `;`; nested tables are not
// handled — list / multi-select widgets are flat by design.
pub fn parse_lua_array_items(value: &str) -> Option<Vec<LuaArrayItem>> {
    let trimmed = js::trim(value);
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') || trimmed.len() < 2 {
        return None;
    }
    let inner = js::trim(&trimmed[1..trimmed.len() - 1]);
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let b = inner.as_bytes();
    let mut items: Vec<String> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut quote: Option<u8> = None;
    let take = |cur: &mut Vec<u8>| js::trim(&String::from_utf8_lossy(&std::mem::take(cur))).to_string();
    for i in 0..b.len() {
        let c = b[i];
        match quote {
            None if c == b'"' || c == b'\'' => {
                quote = Some(c);
                current.push(c);
            }
            Some(q) if c == q && !is_quote_escaped(b, i) => {
                quote = None;
                current.push(c);
            }
            None if c == b',' || c == b';' => items.push(take(&mut current)),
            _ => current.push(c),
        }
    }
    let rest = take(&mut current);
    if !rest.is_empty() {
        items.push(rest);
    }
    Some(
        items
            .into_iter()
            .map(|t| {
                let tb = t.as_bytes();
                // Exactly one string literal; `"Sir " .. "Bob"` is code, kept bare.
                if let Some(&q @ (b'"' | b'\'')) = tb.first() {
                    if scan_short_string(tb, 1, q, false).end == Some(tb.len()) {
                        let body = &t[1..t.len() - 1];
                        return LuaArrayItem {
                            text: unescape_lua_string(body),
                            bare: false,
                            unsupported: has_unsupported_escape(body),
                        };
                    }
                }
                LuaArrayItem { text: t, bare: true, unsupported: false }
            })
            .collect(),
    )
}

/// A Lua-style array literal (`{"a", "b", "c"}`) as its items' text; None
/// when the input isn't one, so "empty list" and "not a list" differ.
pub fn parse_lua_array(value: &str) -> Option<Vec<String>> {
    parse_lua_array_items(value).map(|items| items.into_iter().map(|i| i.text).collect())
}

/// An array as a Lua array literal. Strings are double-quoted (escaped, so
/// they round-trip through parse_lua_array); numbers and booleans are bare,
/// as is any item `is_bare(item, i)` keeps bare (an unchanged bare number
/// from the file). Empty is `{}`.
pub fn serialize_lua_array(arr: &[Value], is_bare: Option<&dyn Fn(&Value, usize) -> bool>) -> String {
    if arr.is_empty() {
        return "{}".into();
    }
    let parts: Vec<String> = arr
        .iter()
        .enumerate()
        .map(|(i, s)| match s {
            Value::Number(_) | Value::Bool(_) => js::value_to_string(s),
            _ if is_bare.is_some_and(|f| f(s, i)) => js::value_to_string(s),
            _ => format!("\"{}\"", escape_lua_string(&js::value_to_string(s), '"')),
        })
        .collect();
    format!("{{{}}}", parts.join(", "))
}

/// [`serialize_lua_array`] for a list of strings.
pub fn serialize_lua_strings(items: &[String], is_bare: Option<&dyn Fn(usize) -> bool>) -> String {
    let values: Vec<Value> = items.iter().map(|s| Value::String(s.clone())).collect();
    match is_bare {
        Some(f) => serialize_lua_array(&values, Some(&|_: &Value, i: usize| f(i))),
        None => serialize_lua_array(&values, None),
    }
}

