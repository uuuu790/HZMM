//! utils/readonly-preview.ts — display helpers for read-only config values:
//! a value the parser can't rewrite safely (it spans several lines, shares
//! its line with another assignment, or is a function). The editor only
//! shows such a value. The raw Lua is a poor preview on its own: a multi-line
//! table collapses to `{ "Pistol", "Rifle", }`, and `Width = 800, Height =
//! 600` would show `800, Height = 600` in the Width row.
//!
//!   readonly_preview      one line for the row: whitespace collapsed,
//!                         comments dropped, no separator before `}`, only
//!                         this key's own value (or an em dash)
//!   readonly_full_value   the whole value on one line (accessible name)
//!   readonly_tooltip      the value as written, de-indented (title)
//!   value_shape           list / table / code, for the badge
//!   gate_value            the value enableKey / showWhen checks compare
//!
//! Positions are byte offsets; every character the scan looks at is ASCII.

use super::config_parser::Keyval;
use crate::js;

pub const READONLY_EMPTY: &str = "—";

const ARIA_MAX: usize = 300;
const TOOLTIP_MAX_CHARS: usize = 2000;
const TOOLTIP_MAX_LINES: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValueShape {
    List,
    Table,
    Code,
}

impl ValueShape {
    /// The badge type the editor shows for it.
    pub fn as_str(self) -> &'static str {
        match self {
            ValueShape::List => "list",
            ValueShape::Table => "table",
            ValueShape::Code => "code",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seg {
    Code,
    Str,
    LongStr,
    Comment,
}

/// Cleaned Lua text plus a per-byte "is code" mask (false inside strings).
struct Cleaned {
    text: String,
    mask: Vec<bool>,
}

#[derive(Clone, Copy)]
enum Tok<'a> {
    Word(&'a str),
    Punct(u8),
}

/// A top-level token and the bracket depth it sits at (an opening bracket
/// reports the depth outside it, a closing one the depth after it).
struct TopToken<'a> {
    i: usize,
    depth: i32,
    tok: Tok<'a>,
}

/// The end of a long bracket `[=*[` starting at `at` (the value's end when it
/// never closes), or None when there is none there.
fn long_end(src: &str, at: usize) -> Option<usize> {
    let b = src.as_bytes();
    if b.get(at) != Some(&b'[') {
        return None;
    }
    let mut k = at + 1;
    while b.get(k) == Some(&b'=') {
        k += 1;
    }
    if b.get(k) != Some(&b'[') {
        return None;
    }
    let level = k - at - 1;
    let close = format!("]{}]", "=".repeat(level));
    Some(match src[k + 1..].find(&close) {
        Some(p) => k + 1 + p + level + 2,
        None => src.len(),
    })
}

/// Lua source → code / string / long string / comment runs, so the cleanup
/// never touches a comma or brace inside a string or comment. An unterminated
/// long bracket runs to the end of the value, an unterminated quoted string to
/// the end of its line.
fn lex_segments(src: &str) -> Vec<(Seg, &str)> {
    fn flush<'a>(out: &mut Vec<(Seg, &'a str)>, src: &'a str, from: usize, to: usize) {
        if from < to {
            out.push((Seg::Code, &src[from..to]));
        }
    }
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut code_from = 0;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            flush(&mut out, src, code_from, i);
            let end = long_end(src, i + 2).unwrap_or_else(|| src[i..].find('\n').map_or(src.len(), |p| i + p));
            out.push((Seg::Comment, &src[i..end]));
            i = end;
            code_from = i;
        } else if c == b'"' || c == b'\'' {
            flush(&mut out, src, code_from, i);
            let mut j = i + 1;
            while j < b.len() && b[j] != c && b[j] != b'\n' {
                if b[j] != b'\\' {
                    j += 1;
                    continue;
                }
                // `\z` skips the whitespace after it, line breaks included; a
                // `\` right before a line break continues onto the next line.
                j += 2;
                if b.get(j - 1) == Some(&b'z') {
                    while let Some(ch) = src.get(j..).and_then(|r| r.chars().next()) {
                        if !js::is_js_whitespace(ch) {
                            break;
                        }
                        j += ch.len_utf8();
                    }
                }
            }
            let j = (j + 1).min(b.len());
            out.push((Seg::Str, &src[i..j]));
            i = j;
            code_from = i;
        } else if c == b'[' && long_end(src, i).is_some() {
            flush(&mut out, src, code_from, i);
            let end = long_end(src, i).unwrap_or(src.len());
            out.push((Seg::LongStr, &src[i..end]));
            i = end;
            code_from = i;
        } else {
            i += 1;
        }
    }
    flush(&mut out, src, code_from, b.len());
    out
}

/// Comments out, whitespace collapsed, `,` / `;` before a closing `}` dropped.
fn clean_lua(value: &str) -> Cleaned {
    // A comment is one space of code; neighbouring code runs merge.
    let mut merged: Vec<(Seg, String)> = Vec::new();
    for (kind, text) in lex_segments(value) {
        let (kind, text) = if kind == Seg::Comment { (Seg::Code, " ") } else { (kind, text) };
        if kind == Seg::Code {
            if let Some((Seg::Code, prev)) = merged.last_mut() {
                prev.push_str(text);
                continue;
            }
        }
        merged.push((kind, text.to_string()));
    }
    let mut text = String::new();
    let mut mask = Vec::new();
    for (kind, t) in merged {
        let t = match kind {
            Seg::Code => {
                let t = re!(r"\s+").replace_all(&t, " ");
                let t = re!(r"[,;](\s*)\}").replace_all_with(&t, |c| format!("{}}}", c.at(1)));
                re!(r"\{\s+\}").replace_all(&t, "{}")
            }
            Seg::LongStr => re!(r"\s+").replace_all(&t, " "),
            // A quoted string continued over lines (`\z`, `\` + line break).
            _ if t.contains('\n') => re!(r"\s*\n\s*").replace_all(&t, " "),
            _ => t,
        };
        mask.extend(std::iter::repeat_n(kind == Seg::Code, t.len()));
        text.push_str(&t);
    }
    // Trim: only code whitespace can sit at either end.
    let b = text.as_bytes();
    let (mut from, mut to) = (0, b.len());
    while from < to && mask[from] && b[from] == b' ' {
        from += 1;
    }
    while to > from && mask[to - 1] && b[to - 1] == b' ' {
        to -= 1;
    }
    Cleaned { text: text[from..to].to_string(), mask: mask[from..to].to_vec() }
}

/// Statement keywords that can't occur inside an expression (`function` can:
/// `x and function() … end`).
const STATEMENT_KW: &[&str] = &["if", "local", "for", "while", "repeat", "do", "return", "goto", "break"];
/// Block words, as the parser's lexer counts them.
const BLOCK_OPEN: &[&str] = &["function", "if", "do", "repeat"];
const BLOCK_CLOSE: &[&str] = &["end", "until"];

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// The code tokens of a cleaned value outside function bodies (a body's `=`,
/// `,` and keywords belong to its own statements).
fn top_tokens(cl: &Cleaned) -> Vec<TopToken<'_>> {
    let b = cl.text.as_bytes();
    let mut out = Vec::new();
    let mut depth: i32 = 0;
    let mut block = 0;
    let mut i = 0;
    while i < b.len() {
        if !cl.mask[i] {
            i += 1;
            continue;
        }
        let c = b[i];
        if (c.is_ascii_alphabetic() || c == b'_') && (i == 0 || !cl.mask[i - 1] || !is_word(b[i - 1])) {
            let len = b[i..].iter().take_while(|x| is_word(**x)).count();
            let word = &cl.text[i..i + len];
            if block > 0 {
                if BLOCK_OPEN.contains(&word) {
                    block += 1;
                } else if BLOCK_CLOSE.contains(&word) {
                    block -= 1;
                }
            } else if word == "function" {
                block = 1;
            } else {
                out.push(TopToken { i, depth, tok: Tok::Word(word) });
            }
            i += len;
            continue;
        }
        if block == 0 {
            match c {
                b'{' | b'(' | b'[' => {
                    out.push(TopToken { i, depth, tok: Tok::Punct(c) });
                    depth += 1;
                }
                b'}' | b')' | b']' => {
                    depth -= 1;
                    out.push(TopToken { i, depth, tok: Tok::Punct(c) });
                }
                b',' | b';' | b'=' => out.push(TopToken { i, depth, tok: Tok::Punct(c) }),
                _ => {}
            }
        }
        i += 1;
    }
    out
}

/// A bare `=` at `i`: not part of `==`, `~=`, `<=`, `>=`.
fn is_assign(b: &[u8], i: usize) -> bool {
    let prev = if i == 0 { b' ' } else { b[i - 1] };
    b.get(i + 1) != Some(&b'=') && !b"=~<>".contains(&prev)
}

/// This key's own value out of a line holding more than one statement: cut
/// at the first top-level `,` / `;` (`800, Height = 600`), before the target
/// of a second assignment (`800 Height = 600`: a bare `=` can't occur inside
/// a Lua expression), before a statement keyword (`1 if A then …`), or at a
/// closing bracket with no opener in the value (`Enabled = false }`).
fn own_value(cl: &Cleaned) -> String {
    let text = &cl.text;
    let b = text.as_bytes();
    let cut = |at: usize| -> String {
        let s = js::trim(&text[..at]);
        js::trim(s.strip_suffix([',', ';']).unwrap_or(s)).to_string()
    };
    for t in top_tokens(cl) {
        if t.depth < 0 {
            return cut(t.i);
        }
        if t.depth != 0 {
            continue;
        }
        match t.tok {
            Tok::Word(w) => {
                if t.i > 0 && STATEMENT_KW.contains(&w) {
                    return cut(t.i);
                }
            }
            Tok::Punct(b',' | b';') => return cut(t.i),
            Tok::Punct(b'=') if is_assign(b, t.i) => {
                // Back up over the second assignment's target.
                let mut j = t.i as isize - 1;
                while j >= 0 && b[j as usize] == b' ' {
                    j -= 1;
                }
                if j >= 0 && cl.mask[j as usize] && b[j as usize] == b']' {
                    // `["key"] = …` / `[1] = …`: back to the matching `[`.
                    let mut d = 0;
                    while j >= 0 {
                        let k = j as usize;
                        if cl.mask[k] {
                            if b[k] == b']' {
                                d += 1;
                            } else if b[k] == b'[' {
                                d -= 1;
                                if d == 0 {
                                    j -= 1;
                                    break;
                                }
                            }
                        }
                        j -= 1;
                    }
                } else {
                    while j >= 0 && cl.mask[j as usize] && (is_word(b[j as usize]) || b[j as usize] == b'.') {
                        j -= 1;
                    }
                }
                return cut((j + 1) as usize);
            }
            Tok::Punct(_) => {}
        }
    }
    text.clone()
}

fn collapse(value: &str) -> String {
    js::trim(&re!(r"\s+").replace_all(value, " ")).to_string()
}

fn or_empty(s: String) -> String {
    if s.is_empty() {
        READONLY_EMPTY.to_string()
    } else {
        s
    }
}

/// The one-line preview of a read-only value for its row. `is_quoted`: the
/// value is a decoded string, shown as text and never parsed as code.
pub fn readonly_preview(value: &str, is_quoted: bool) -> String {
    or_empty(if is_quoted { collapse(value) } else { own_value(&clean_lua(value)) })
}

/// At most `max` UTF-16 units, an ellipsis last, never half a character.
fn cap(s: &str, max: usize) -> String {
    if js::utf16_len(s) <= max {
        return s.to_string();
    }
    format!("{}…", js::trim_end(js::slice_utf16(s, max - 1)))
}

/// The whole value on one line (comments dropped), for the accessible name.
pub fn readonly_full_value(value: &str, is_quoted: bool) -> String {
    let text = if is_quoted { collapse(value) } else { clean_lua(value).text };
    or_empty(cap(&text, ARIA_MAX))
}

/// The value as the file has it, de-indented and capped, for a title tooltip.
pub fn readonly_tooltip(value: &str) -> String {
    let no_cr = value.replace('\r', "");
    let lines: Vec<&str> = no_cr.split('\n').collect();
    // The first line starts right after `Key =`; the rest carry the file's
    // indentation. Strip what they all share.
    let common = lines[1..]
        .iter()
        .filter(|l| !js::trim(l).is_empty())
        .map(|l| l.bytes().take_while(|c| *c == b' ' || *c == b'\t').count())
        .min()
        .unwrap_or(0);
    let mut out: Vec<String> = vec![js::trim(lines[0]).to_string()];
    // A blank line ends up empty whatever its indentation.
    out.extend(lines[1..].iter().map(|l| if js::trim(l).is_empty() { String::new() } else { js::trim_end(&l[common..]).to_string() }));
    if out.len() > TOOLTIP_MAX_LINES {
        out.truncate(TOOLTIP_MAX_LINES);
        out.push("…".to_string());
    }
    cap(&out.join("\n"), TOOLTIP_MAX_CHARS)
}

/// The value an enableKey / Enable* gate or a showWhen dependency compares:
/// an editable entry's value, or a read-only entry's own value (`false` in
/// `Enabled = false, Debug = false`). None when a read-only value isn't a
/// plain scalar (a table, a function, a string with escapes): such a value
/// must neither switch a gate on nor off. (TS null; a missing entry, TS
/// undefined, is the caller's own None.)
pub fn gate_value(entry: &Keyval) -> Option<String> {
    if !entry.readonly {
        return Some(entry.value.clone());
    }
    // A read-only string mostly keeps an escape the parser can't decode
    // (`"\72ard"` stays `\72ard`): its text isn't the real value.
    if entry.is_quoted {
        return (!entry.value.contains('\\')).then(|| entry.value.clone());
    }
    let own = own_value(&clean_lua(&entry.value));
    if let Some(m) = re!(r#"^(["'])((?:(?!\1)[^\\\n])*)\1$"#).exec(&own) {
        return Some(m.at(2).to_string());
    }
    re!(r"^[\w.+-]+$").test(&own).then_some(own)
}

/// The kind of a raw (unquoted) value: Code for a function, Table for a
/// table constructor with named fields, List for one with only positional
/// items, None otherwise. Only this key's own value counts.
pub fn value_shape(value: &str) -> Option<ValueShape> {
    let own = own_value(&clean_lua(value));
    if re!(r"^function\b").test(&own) {
        return Some(ValueShape::Code);
    }
    if !own.starts_with('{') || !own.ends_with('}') {
        return None;
    }
    // Named field = a bare `=` directly inside the outer braces.
    let cl = clean_lua(&own);
    let named = top_tokens(&cl).iter().any(|t| matches!(t.tok, Tok::Punct(b'=')) && t.depth == 1 && is_assign(cl.text.as_bytes(), t.i));
    Some(if named { ValueShape::Table } else { ValueShape::List })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_logic::config_parser::{parse_config_file, Entry, ParseOptions, Syntax};

    fn preview(v: &str) -> String {
        readonly_preview(v, false)
    }

    fn entry_of(text: &str, key: &str) -> Keyval {
        parse_config_file(text, ParseOptions { syntax: Some(Syntax::Lua), strict: None })
            .iter()
            .filter_map(Entry::keyval)
            .find(|k| k.key == key)
            .cloned()
            .unwrap()
    }

    #[test]
    fn collapses_tables_and_drops_trailing_separators() {
        assert_eq!(preview("{\n        \"Pistol\",\n        \"Rifle\",\n    }"), "{ \"Pistol\", \"Rifle\" }");
        assert_eq!(preview("{\n  a = { 1, 2, },\n  b = {\n  },\n}"), "{ a = { 1, 2 }, b = {} }");
        assert_eq!(preview("{\n  1;\n  2;\n}"), "{ 1; 2 }");
        assert_eq!(preview("{\n  \"Pistol\", -- sidearm\n  --[[ \"Knife\", ]]\n  \"Rifle\",\n}"), "{ \"Pistol\", \"Rifle\" }");
    }

    #[test]
    fn never_rewrites_inside_strings() {
        assert_eq!(preview("{\n  \"a, }\",\n  'x  y',\n}"), "{ \"a, }\", 'x  y' }");
        assert_eq!(preview("{\n  [[one,\n two]],\n}"), "{ [[one, two]] }");
    }

    #[test]
    fn only_this_keys_own_value() {
        assert_eq!(preview("800, Height = 600"), "800");
        assert_eq!(preview("800; Height = 600"), "800");
        assert_eq!(preview("800 Height = 600"), "800");
        assert_eq!(preview("{ 1, 2 }, Other = { 3 }"), "{ 1, 2 }");
        assert_eq!(preview("[[say \"hi]], Speed = 2"), "[[say \"hi]]");
        assert_eq!(preview("5 [\"x\"] = 1"), "5");
    }

    #[test]
    fn cuts_before_a_statement_keyword() {
        assert_eq!(preview("1 if DEBUG then X = 2 end"), "1");
        assert_eq!(preview("5; local y = 2"), "5");
        // `function` is an expression too, never a cut point.
        assert_eq!(preview("ok and function() return 1 end"), "ok and function() return 1 end");
        // Keywords inside strings / identifiers don't count.
        assert_eq!(preview("\"if you can\", Other = 1"), "\"if you can\"");
        assert_eq!(preview("modifier_do + 1"), "modifier_do + 1");
    }

    #[test]
    fn joins_a_string_continued_over_lines() {
        assert_eq!(preview("\"Welcome to \\z\n            the server\""), "\"Welcome to \\z the server\"");
        assert_eq!(preview("\"Line one\\\nline two\""), "\"Line one\\ line two\"");
    }

    #[test]
    fn comparisons_and_functions() {
        assert_eq!(preview("a == b"), "a == b");
        assert_eq!(preview("a ~= b"), "a ~= b");
        assert_eq!(preview("a <= b"), "a <= b");
        assert_eq!(preview("function()\n    x = 1\n    return x\nend"), "function() x = 1 return x end");
        assert_eq!(preview("function(a, b)\n  if a then return a, b end\nend"), "function(a, b) if a then return a, b end end");
        assert_eq!(preview("function() return 1 end, Other = 2"), "function() return 1 end");
    }

    #[test]
    fn em_dash_when_nothing_to_show() {
        assert_eq!(preview(""), READONLY_EMPTY);
        assert_eq!(preview(", Height = 600"), READONLY_EMPTY);
        assert_eq!(preview("-- only a comment"), READONLY_EMPTY);
        assert_eq!(readonly_preview("hello, world = 1", true), "hello, world = 1");
        assert_eq!(readonly_preview("", true), READONLY_EMPTY);
    }

    #[test]
    fn previews_real_parser_output() {
        let multi = entry_of("local Config = {\n    AllowedWeapons = {\n        \"Pistol\",\n        \"Rifle\",\n    },\n}\nreturn Config\n", "AllowedWeapons");
        assert!(multi.readonly);
        assert_eq!(preview(&multi.value), "{ \"Pistol\", \"Rifle\" }");
        let two = entry_of("local Config = {\n    Width = 800, Height = 600,\n}\nreturn Config\n", "Width");
        assert!(two.readonly);
        assert_eq!(preview(&two.value), "800");
    }

    #[test]
    fn full_value() {
        assert_eq!(readonly_full_value("800, Height = 600", false), "800, Height = 600");
        assert_eq!(readonly_full_value("{\n  \"a\", -- x\n  \"b\",\n}", false), "{ \"a\", \"b\" }");
        let items: Vec<String> = (0..200).map(|i| format!("\"item{i}\"")).collect();
        let out = readonly_full_value(&format!("{{ {} }}", items.join(", ")), false);
        assert!(js::utf16_len(&out) <= 300);
        assert!(out.ends_with('…'));
        // Never half a surrogate pair.
        let emoji = readonly_full_value(&format!("\"{}\"", "😀".repeat(200)), true);
        assert!(js::utf16_len(&emoji) <= 300 && emoji.ends_with("😀…"));
    }

    #[test]
    fn tooltip() {
        assert_eq!(readonly_tooltip("{\n        \"Pistol\",\n        \"Rifle\",\n    }"), "{\n    \"Pistol\",\n    \"Rifle\",\n}");
        let mut many = vec!["{".to_string()];
        many.extend((0..80).map(|i| format!("  {i},")));
        many.push("}".into());
        let out = readonly_tooltip(&many.join("\r\n"));
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), 41);
        assert_eq!(lines[40], "…");
        assert!(!out.contains('\r'));
        // A blank line shorter than the common indent.
        assert_eq!(readonly_tooltip("{\n    a,\n\u{a0}\n    b,\n  }"), "{\n  a,\n\n  b,\n}");
    }

    #[test]
    fn shapes() {
        assert_eq!(value_shape("{ \"a\", \"b\" }"), Some(ValueShape::List));
        assert_eq!(value_shape("{\n  {1, 2},\n  {3},\n}"), Some(ValueShape::List));
        assert_eq!(value_shape("{\n  Pistol = 5,\n}"), Some(ValueShape::Table));
        assert_eq!(value_shape("{ [1] = \"a\" }"), Some(ValueShape::Table));
        assert_eq!(value_shape("{ a == b }"), Some(ValueShape::List));
        assert_eq!(value_shape("function() return 1 end"), Some(ValueShape::Code));
        // A function body's `=` is not a named field.
        assert_eq!(value_shape("{\n  function() x = 1 end,\n}"), Some(ValueShape::List));
        assert_eq!(value_shape("{ OnHit = function() x = 1 end }"), Some(ValueShape::Table));
        assert_eq!(value_shape("800, Height = 600"), None);
        assert_eq!(value_shape("\"x\""), None);
        assert_eq!(value_shape("{ 1, 2 }, Other = 3"), Some(ValueShape::List));
    }

    #[test]
    fn gate_values() {
        let kv = |value: &str, readonly: bool, is_quoted: bool| {
            let mut k = entry_of("return {\n  A = 1,\n}", "A");
            k.value = value.to_string();
            k.readonly = readonly;
            k.is_quoted = is_quoted;
            gate_value(&k)
        };
        assert_eq!(kv("true", false, false).as_deref(), Some("true"));
        assert_eq!(kv("false, Debug = false", true, false).as_deref(), Some("false"));
        assert_eq!(kv("\"Hard\", Other = 1", true, false).as_deref(), Some("Hard"));
        assert_eq!(kv("{ 1, 2 }", true, false), None);
        assert_eq!(kv("\\72ard", true, true), None);
        assert_eq!(kv("Hard", true, true).as_deref(), Some("Hard"));
        assert_eq!(kv("-1.5", true, false).as_deref(), Some("-1.5"));
    }
}
