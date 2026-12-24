//! services/lua-syntax.ts — checking Lua settings files.
//!
//! The Electron version used luaparse (Lua 5.3 grammar). This uses full_moon
//! with the Lua 5.4 grammar UE4SS runs, so `<const>` / `<close>` now parse.
//! Errors keep luaparse's "[line:column] message" shape (column from 0, in
//! UTF-16 units as JavaScript counted them): the page reads the line number
//! out of it.
//!
//! Where full_moon reads a text differently from both Lua 5.4 and luaparse,
//! theirs is followed here, except that nothing checks a `goto` and its
//! label, an assignment to a `<const>` local or two `<close>` ones in one
//! `local`. Limits differ: full_moon gives up past 64 levels, where each
//! block, table, bracket, call or unary operator inside another is a level
//! and a function written as a value two, so blocks, tables, brackets and
//! calls nest 63 or 64 deep and such functions only 31; Lua 5.4 allows about
//! 200 levels and luaparse read a thousand or more. Chains of `..` or `^` are
//! read at any length (Lua 5.4 stops at about 200, luaparse at thousands).
//!
//! full_moon keeps a quoted string's text as written and does not read its
//! escapes, so the strings are read with Lua's rules: one Lua 5.4 refuses to
//! load (`"C:\Games"`) fails the check with luaparse's message and position
//! for it. What else full_moon reads differently is changed in the copy of
//! the text it parses ([`full_moon_copy`]), byte offsets unchanged, or
//! checked in the tree it makes ([`parse_text`]).
//!
//! An error is placed where luaparse stopped. For a token luaparse could not
//! parse, that is worked out from the token full_moon's error names (for
//! `A = ,` it names the `=`), and the text is full_moon's; a number luaparse
//! read as two (`1.2.3`: `1.2`, then `.3`, where it stopped) gets Lua's text,
//! "malformed number". A token luaparse could not read (a character, a
//! number, a long string or comment left open, a `[=` that opens no long
//! string) and what full_moon does not check or checks elsewhere (a `break`
//! outside a loop, a value in parentheses assigned to, an attribute that is
//! not a whole `<const>` or `<close>`, a `...` outside a function that takes
//! `...`, a statement after the file's `return`) get luaparse's messages,
//! quoting tokens as written. luaparse read one token ahead, so a bad string
//! or a character it could not read in that token came first; which comes
//! first is worked out the same way here. Tokens are counted as luaparse
//! read them, the `;` and `break` the copy blanks for full_moon among them,
//! except that a malformed number is one token, as full_moon reads it
//! (luaparse read `.5.3` as `.5` and `.3`).
//!
//! Two kinds of places differ from luaparse's. Where luaparse stopped at
//! what this accepts on purpose (`<const>`, `0x.8`), the error is the next
//! one this finds. And full_moon leaves a statement it cannot parse out of
//! its tree: of what luaparse refused in one, a `...` and a value in
//! parentheses the statement starts with are looked for in the tokens, but
//! not every such value, or call, that is a later target (`a, (b), c.d(1 2) =
//! 1` is refused at the `2`, where luaparse stopped at the `,` after `(b)`).
//!
//! Parsing and walking the tree recurse once per nesting level, so they run
//! on a thread whose stack grows with the text. A text full_moon panics on
//! fails the check like any other that doesn't parse.

use crate::error::{Error, Result};
use full_moon::ast::lua54::Attribute;
use full_moon::ast::{
    Assignment, Ast, AstError, Call, Expression, Field, FunctionArgs, FunctionBody, If, Index, LastStmt, Parameter,
    Prefix, Stmt, Suffix, Var, While,
};
use full_moon::node::Node;
use full_moon::tokenizer::{Symbol, Token, TokenReference, TokenType, TokenizerError, TokenizerErrorType};
use full_moon::visitors::Visitor;
use full_moon::LuaVersion;
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

const READABLE_GLOBALS: [&str; 2] = ["Key", "ModifierKey"];

/// Lua's own globals: a settings file has no business replacing them.
const STANDARD_GLOBALS: [&str; 40] = [
    "_G", "_ENV", "_VERSION", "assert", "collectgarbage", "coroutine", "debug", "dofile", "error", "getfenv",
    "getmetatable", "io", "ipairs", "load", "loadfile", "loadstring", "math", "module", "next", "os", "package",
    "pairs", "pcall", "print", "rawequal", "rawget", "rawlen", "rawset", "require", "select", "setfenv",
    "setmetatable", "string", "table", "tonumber", "tostring", "type", "unpack", "utf8", "xpcall",
];

fn standard_global(name: &str) -> bool {
    STANDARD_GLOBALS.contains(&name)
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Run `f` on a thread with room for `len` bytes of nesting. Err with what
/// to report for the text when that can't be done: no such thread could be
/// made, or `f` panicked. A check fails then; it never takes the app down.
fn on_big_stack<R: Send>(len: usize, f: impl FnOnce() -> R + Send) -> std::result::Result<R, String> {
    let stack = (16usize << 20).saturating_add(len.saturating_mul(16 << 10)).min(8 << 30);
    std::thread::scope(|s| {
        let handle = std::thread::Builder::new()
            .name("lua-parse".into())
            .stack_size(stack)
            .spawn_scoped(s, f)
            .map_err(|_| "[1:0] file too large to check".to_string())?;
        handle.join().map_err(|panic| failed(&*panic))
    })
}

/// What a check that panicked reports: why, with no place in the text (the
/// page then names no line).
fn failed(panic: &(dyn std::any::Any + Send)) -> String {
    let why = panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into());
    format!("the Lua check failed: {why}")
}

/// `source` parsed, or luaparse's "[line:column] message" for where it
/// stopped. full_moon reaches an `unreachable!` on some texts it can't read:
/// such a text fails as one that does not parse.
fn parse(source: &str) -> std::result::Result<Ast, String> {
    std::panic::catch_unwind(|| parse_text(source)).unwrap_or_else(|panic| Err(failed(&*panic)))
}

fn parse_text(source: &str) -> std::result::Result<Ast, String> {
    let strings = read_strings(source);
    let copy = full_moon_copy(source, &strings.skipped_breaks);
    let parsed = full_moon::parse_fallible(&copy.text, LuaVersion::lua54());
    // The text full_moon parsed, to tell the tokens it made up, and the same
    // text with the tokens luaparse read, to find places and what to name.
    let (p, c) = (copy.text.as_bytes(), copy.tokens.as_slice());
    // The first token luaparse could not read (a string Lua refuses, a
    // character or number it could not read) and the first token it could
    // not parse: where each starts and its "[line:column] message".
    let mut unreadable = strings.problem;
    // What luaparse refused that full_moon reads: a `break` outside a loop
    // (luaparse refused it at the token after it; full_moon reads it as its
    // block's last statement), a value in parentheses assigned to (`(a) =
    // 1`), an attribute other than `const` and `close` or one left open, and
    // a `...` in a function that does not take `...`. Each wins over
    // full_moon's error at the same token. Values in parentheses and `...`s
    // are found in the tokens too, as full_moon leaves a statement that does
    // not parse out of the tree (`(a), b.c(1 2) = 1`); a `...` found there
    // only loses to full_moon's error at it, which reads no value there
    // (`function f() a, ... = 1 end`).
    let mut unparsable: Vec<(usize, String)> = Vec::new();
    let found = &copy.found;
    if let Some(&at) = found.stray_breaks.first() {
        let at = next_token(c, at);
        let near = token_text(source, c, at);
        unparsable.push((at, format!("{} no loop to break near '{near}'", place(source, at, 0))));
    }
    let target = parenthesized_target(p, c, parsed.ast()).into_iter().chain(found.parenthesized_target).min();
    for at in [target, unknown_attribute(p, parsed.ast())].into_iter().flatten() {
        unparsable.push((at, unexpected(source, c, at)));
    }
    let vararg = |at| (at, format!("{} cannot use '...' outside a vararg function near '...'", place(source, at, 0)));
    unparsable.extend(stray_vararg(parsed.ast()).map(vararg));
    // The first of each kind full_moon reports (a text with many
    // characters it can't read reports each), past `,`s it reports as
    // trailing that are not.
    let (mut unread, mut number, mut parse_error) = (None, None, None);
    let errors = parsed.errors();
    let last_unread = errors
        .iter()
        .filter_map(|e| match e {
            full_moon::Error::TokenizerError(t) => Some(t.position().bytes()),
            full_moon::Error::AstError(_) => None,
        })
        .max();
    for (i, e) in errors.iter().enumerate() {
        match e {
            full_moon::Error::TokenizerError(t) => match lexed(c, t) {
                Lexed::Unreadable(at) if unread.is_none_or(|(first, _)| at < first) => unread = Some((at, t)),
                Lexed::ReadWhole(at) if number.is_none_or(|(first, _)| at < first) => number = Some((at, t)),
                _ => {}
            },
            full_moon::Error::AstError(a)
                if parse_error.is_none() && !false_trailing_comma(c, &found.name_commas, last_unread, a) =>
            {
                let next = match errors.get(i + 1) {
                    Some(full_moon::Error::AstError(next)) => Some(next),
                    _ => None,
                };
                let at = stopped_at(&copy.text, c, &found.value_functions, parsed.ast(), a, next);
                // luaparse refused every attribute, at its `<`.
                let message = if ATTRIBUTE_ERRORS.contains(&a.error_message()) {
                    unexpected(source, c, at)
                } else {
                    format!("{} {}", place(source, at, 0), a.error_message())
                };
                parse_error = Some((at, message));
            }
            full_moon::Error::AstError(_) => {}
        }
    }
    if let Some((at, t)) = unread.filter(|(at, _)| unreadable.as_ref().is_none_or(|(first, _)| at < first)) {
        unreadable = Some((at, unreadable_message(source, c, t)));
    }
    // A `[=` that opens no long string, which full_moon reads as a `[` and
    // an `=`: luaparse could not read it, and named the token before it.
    if let Some(at) = open_bracket_without_string(c).filter(|at| unreadable.as_ref().is_none_or(|(first, _)| at < first)) {
        let before = token_before(c, at).unwrap_or(at);
        let near = token_text(source, c, before);
        unreadable = Some((at, format!("{} '[' expected near '{near}'", place(source, before, 0))));
    }
    if let Some((at, t)) = number {
        let token = source.get(t.position().bytes()..t.range().1.bytes()).unwrap_or("");
        unparsable.push((at, format!("{} malformed number near '{token}'", place(source, at, 0))));
    }
    // A number full_moon reads that Lua and luaparse refuse.
    if let Some(at) = misread_number(c) {
        let token = source.get(at..token_end(c, at)).unwrap_or("");
        match luaparse_number(c, at) {
            Err(stop) if unreadable.as_ref().is_none_or(|(first, _)| at < *first) => {
                let read = source.get(at..stop).unwrap_or("");
                unreadable = Some((at, format!("{} malformed number near '{read}'", place(source, stop, 1))));
            }
            Err(_) => {}
            Ok(end) => unparsable.push((end, format!("{} malformed number near '{token}'", place(source, end, 0)))),
        }
    }
    // luaparse refused what follows the file's `return` (or `break`) when it
    // read it. full_moon reads it as more statements and reports their errors
    // first, or drops a `return` or `break` there unreported.
    if let Some(at) = after_last_statement(&copy.text, parsed.ast()) {
        unparsable.push((at, unexpected(source, c, at)));
    }
    unparsable.extend(parse_error);
    unparsable.extend(found.stray_vararg.map(vararg));
    // The earliest, the first listed of those at the same token.
    let unparsable = unparsable.into_iter().min_by_key(|(at, _)| *at);
    // luaparse read the token after the one it could not parse before it
    // stopped: a token it could not read through there stopped it first.
    let first = match (unreadable, unparsable) {
        (Some(unreadable), Some(unparsable)) => {
            Some(if unreadable.0 <= next_token(c, unparsable.0) { unreadable } else { unparsable })
        }
        (unreadable, unparsable) => unreadable.or(unparsable),
    };
    match first {
        Some((_, message)) => Err(message),
        None => Ok(parsed.into_ast()),
    }
}

/// The source text of the token that starts at `at`, or `<eof>` at the end.
fn token_text<'a>(source: &'a str, c: &[u8], at: usize) -> &'a str {
    if at < c.len() {
        source.get(at..token_end(c, at)).unwrap_or("")
    } else {
        "<eof>"
    }
}

/// Where the token after the last statement of the file `text` (a `return`
/// or `break`) starts, when one follows there that luaparse refused: one
/// that does not go on with the values returned, after text that parses.
fn after_last_statement(text: &str, ast: &Ast) -> Option<usize> {
    /// Whether a call or an index may follow `e`: it ends in a name, a call,
    /// an index or brackets.
    fn ends_in_prefix(e: &Expression) -> bool {
        match e {
            Expression::BinaryOperator { rhs, .. } => ends_in_prefix(rhs),
            Expression::UnaryOperator { expression, .. } => ends_in_prefix(expression),
            Expression::Var(_) | Expression::FunctionCall(_) | Expression::Parentheses { .. } => true,
            _ => false,
        }
    }
    let c = text.as_bytes();
    let (last, semicolon) = ast.nodes().last_stmt_with_semicolon()?;
    let at = token_start(c, node_end(&(last, semicolon))?);
    if at >= c.len() {
        return None;
    }
    let token = &c[at..token_end(c, at)];
    let string = matches!(c[at], b'"' | b'\'') || long_bracket(c, at).is_some();
    // The copy has `~=` for `..` and `*` for `^`.
    let operator = matches!(
        token,
        b"+" | b"-" | b"*" | b"/" | b"//" | b"%" | b"==" | b"~=" | b"<" | b"<=" | b">" | b">=" | b"&" | b"|" | b"~"
            | b"<<" | b">>" | b"and" | b"or"
    );
    let goes_on = match last {
        LastStmt::Return(r) if semicolon.is_none() => match r.returns().iter().last() {
            // A value starts at the token: luaparse read it as the value returned.
            None => value_starts_at(c, at),
            // luaparse read on after an operator or a `,`, and read a call or
            // an index of a value that may have one.
            Some(value) => {
                operator
                    || token == b","
                    || (ends_in_prefix(value) && (string || matches!(token, b"(" | b"{" | b"[" | b"." | b":")))
            }
        },
        _ => false,
    };
    let parses = |before: &str| full_moon::parse_fallible(before, LuaVersion::lua54()).errors().is_empty();
    (!goes_on && text.get(..at).is_some_and(parses)).then_some(at)
}

/// luaparse's "[line:column] message" for the token at `at` it did not expect.
fn unexpected(source: &str, c: &[u8], at: usize) -> String {
    let token = token_text(source, c, at);
    let near = token_text(source, c, next_token(c, at));
    let kind = match c.get(at) {
        None => return format!("{} unexpected symbol near '{near}'", place(source, at, 0)),
        Some(b'a'..=b'z' | b'A'..=b'Z' | b'_') => match token {
            "true" | "false" => "boolean",
            // luaparse named nil a symbol.
            "nil" => "symbol",
            _ if KEYWORDS.contains(&token.as_bytes()) => "keyword",
            _ => "identifier",
        },
        Some(b'0'..=b'9') => "number",
        Some(b'.') if c.get(at + 1).is_some_and(u8::is_ascii_digit) => "number",
        Some(b'"' | b'\'') => "string",
        Some(b'[') if long_bracket(c, at).is_some() => "string",
        Some(_) => "symbol",
    };
    format!("{} unexpected {kind} '{token}' near '{near}'", place(source, at, 0))
}

/// What luaparse made of a token full_moon could not read.
enum Lexed {
    /// luaparse stopped reading in it: where the token starts.
    Unreadable(usize),
    /// luaparse read a number whole in it and stopped parsing at the token
    /// after (`.3` in `1.2.3`): where that starts.
    ReadWhole(usize),
}

/// What luaparse made of the token full_moon reports in `error`, read from
/// the copy `c`.
fn lexed(c: &[u8], error: &TokenizerError) -> Lexed {
    let at = error.position().bytes();
    match error.error() {
        TokenizerErrorType::InvalidNumber => match luaparse_number(c, at) {
            Ok(end) => Lexed::ReadWhole(end),
            Err(_) => Lexed::Unreadable(at),
        },
        _ => Lexed::Unreadable(at),
    }
}

/// luaparse's "[line:column] message" for the token full_moon reports in
/// `error`, which luaparse could not read either; `c` is the copy of
/// `source` with the tokens luaparse read. The columns are luaparse's: one
/// past where it had read to.
fn unreadable_message(source: &str, c: &[u8], error: &TokenizerError) -> String {
    let at = error.position().bytes();
    // luaparse read one past the end when a line break ended the text, unless
    // it was the one right after the opening bracket, which it skipped first.
    let unfinished = |what: &str, open: usize| {
        let (line, _) = line_and_column(source, at);
        let s = source.as_bytes();
        let mut body = long_bracket(s, open).map_or(s.len(), |level| open + level + 2);
        if matches!(s.get(body), Some(b'\n' | b'\r')) {
            body = after_break(s, body);
        }
        let past = if body < s.len() && matches!(s.last(), Some(b'\n' | b'\r')) { 2 } else { 1 };
        format!("{} unfinished long {what} (starting at line {line}) near '<eof>'", place(source, s.len(), past))
    };
    match error.error() {
        // luaparse named the token before the character, the one it had read last.
        TokenizerErrorType::UnexpectedToken(_) => {
            let near = token_before(c, at).map_or("<eof>", |before| token_text(source, c, before));
            format!("{} unexpected symbol '{}' near '{near}'", place(source, at, 1), chars_at(source, at, 1))
        }
        TokenizerErrorType::InvalidNumber => match luaparse_number(c, at) {
            Err(stop) => format!("{} malformed number near '{}'", place(source, stop, 1), &source[at..stop]),
            Ok(_) => format!("{} {}", place(source, at, 0), error.error()),
        },
        TokenizerErrorType::UnclosedComment => unfinished("comment", at + 2),
        TokenizerErrorType::UnclosedString if c.get(at) == Some(&b'[') => unfinished("string", at),
        other => format!("{} {other}", place(source, at, 0)),
    }
}

/// How luaparse read the number full_moon found malformed at `at`: Ok with
/// where the number it read ends (the rest, `.3` in `1.2.3`, it read as the
/// next token), or Err with where it found the number malformed (`0x`,
/// `1e+`: an exponent or a hexadecimal number without digits).
fn luaparse_number(c: &[u8], at: usize) -> std::result::Result<usize, usize> {
    let hex = c.get(at) == Some(&b'0') && matches!(c.get(at + 1), Some(b'x' | b'X'));
    let digit = |i: usize| c.get(i).is_some_and(|b| if hex { b.is_ascii_hexdigit() } else { b.is_ascii_digit() });
    let mut i = if hex { at + 2 } else { at };
    if hex && !digit(i) {
        return Err(i);
    }
    while digit(i) {
        i += 1;
    }
    if c.get(i) == Some(&b'.') {
        i += 1;
        while digit(i) {
            i += 1;
        }
    }
    if matches!((hex, c.get(i)), (false, Some(b'e' | b'E')) | (true, Some(b'p' | b'P'))) {
        i += 1;
        if matches!(c.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !c.get(i).is_some_and(u8::is_ascii_digit) {
            return Err(i);
        }
        while c.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    Ok(i)
}

/// Where the `,` or `=` after the first value in parentheses that is assigned
/// to (`(a) = 1`) starts: Lua and luaparse refuse those, full_moon reads them.
/// Left to full_moon's own error are brackets whose `)` it made up (`(x < =
/// 1)`, read as `(x <) = 1`; `p` is the text it parsed) and ones that a part
/// it could not read follows (`(a)., b = 1`).
fn parenthesized_target(p: &[u8], c: &[u8], ast: &Ast) -> Option<usize> {
    struct Targets<'a> {
        p: &'a [u8],
        c: &'a [u8],
        first: Option<usize>,
    }
    impl Visitor for Targets<'_> {
        fn visit_assignment(&mut self, node: &Assignment) {
            for var in node.variables() {
                let Var::Expression(target) = var else { continue };
                if let Prefix::Expression(e) = target.prefix() {
                    if let Expression::Parentheses { contained, .. } = &**e {
                        if made_up(self.p, contained.tokens().1.token()) {
                            continue;
                        }
                    }
                }
                if let (None, Some(end)) = (target.suffixes().next(), node_end(target)) {
                    let at = token_start(self.c, end);
                    if matches!(&self.c[at..token_end(self.c, at)], b"," | b"=") {
                        self.first = Some(self.first.map_or(at, |first| first.min(at)));
                    }
                }
            }
        }
    }
    let mut targets = Targets { p, c, first: None };
    targets.visit_ast(ast);
    targets.first
}

/// Where the `<` of the first attribute other than `const` and `close` starts
/// (`local x <foo> = 1`), or of one left open before a character full_moon
/// could not read (`local x <const@`): Lua refuses those, luaparse any
/// attribute, and full_moon reads any name there and reports no `>` missing
/// there. `p` is the text full_moon parsed.
fn unknown_attribute(p: &[u8], ast: &Ast) -> Option<usize> {
    struct Attributes<'a> {
        p: &'a [u8],
        first: Option<usize>,
    }
    impl Visitor for Attributes<'_> {
        fn visit_attribute(&mut self, node: &Attribute) {
            let name = node.name().token().to_string();
            let (open, close) = node.brackets().tokens();
            if (name != "const" && name != "close") || made_up(self.p, close.token()) {
                let at = open.token().start_position().bytes();
                self.first = Some(self.first.map_or(at, |first| first.min(at)));
            }
        }
    }
    let mut attributes = Attributes { p, first: None };
    attributes.visit_ast(ast);
    attributes.first
}

/// Where the first `...` starts that is in a function that does not take
/// `...` (the file itself does): Lua and luaparse refuse those, full_moon
/// reads them.
fn stray_vararg(ast: &Ast) -> Option<usize> {
    #[derive(Default)]
    struct Functions {
        /// Whether each function the visit is in takes `...`, innermost last.
        takes: Vec<bool>,
        first: Option<usize>,
    }
    impl Visitor for Functions {
        fn visit_function_body(&mut self, node: &FunctionBody) {
            self.takes.push(node.parameters().iter().any(|p| matches!(p, Parameter::Ellipsis(_))));
        }
        fn visit_function_body_end(&mut self, _: &FunctionBody) {
            self.takes.pop();
        }
        fn visit_expression(&mut self, node: &Expression) {
            if let Expression::Symbol(token) = node {
                if matches!(token.token_type(), TokenType::Symbol { symbol: Symbol::Ellipsis })
                    && self.takes.last() == Some(&false)
                {
                    let at = token.token().start_position().bytes();
                    self.first = Some(self.first.map_or(at, |first| first.min(at)));
                }
            }
        }
    }
    let mut functions = Functions::default();
    functions.visit_ast(ast);
    functions.first
}

/// Where the first number of the copy `c` starts that full_moon reads but Lua
/// and luaparse refuse: one that starts with a `.` and has a second one
/// (`.5.3`), or a hexadecimal one without a digit (`0x.`), or without one
/// before its `.` that a letter, `_` or `.` follows (`0x.ag`, `0x.8p1..2`):
/// Lua reads that on into the number, which it then finds malformed, and
/// luaparse refused every `0x.`.
fn misread_number(c: &[u8]) -> Option<usize> {
    first_token(c, |token, after| match token {
        [b'.', b'0'..=b'9', rest @ ..] => rest.contains(&b'.'),
        [b'0', b'x' | b'X', rest @ ..] => {
            !rest.iter().take_while(|b| !matches!(b, b'p' | b'P')).any(u8::is_ascii_hexdigit)
                || (rest.first() == Some(&b'.')
                    && after.first().is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'.')))
        }
        _ => false,
    })
}

/// Where the first `[` of the copy `c` starts that an `=` follows but that
/// opens no long string (`[=x`): luaparse could not read it. (A `[` that
/// opens one is a token with the whole string.)
fn open_bracket_without_string(c: &[u8]) -> Option<usize> {
    first_token(c, |token, after| token == b"[" && after.first() == Some(&b'='))
}

/// Where the first token of the copy `c` starts, as full_moon splits it,
/// for which `test` holds, given the token and the text after it.
fn first_token(c: &[u8], test: impl Fn(&[u8], &[u8]) -> bool) -> Option<usize> {
    let mut at = token_start(c, 0);
    while at < c.len() {
        let end = token_end(c, at);
        if test(&c[at..end], &c[end..]) {
            return Some(at);
        }
        at = token_start(c, end);
    }
    None
}

/// full_moon's messages that name the token before the one luaparse could
/// not parse: the last token read before a part that is missing.
const NAMES_THE_TOKEN_BEFORE: [&str; 16] = [
    "expected another variable",
    "expected values to set to",
    "expected an expression",
    "expected expression after",
    "expected name after `for`",
    "expected expressions after `in`",
    "expected start expression after",
    "expected end expression after",
    "expected condition after",
    "expected a condition after",
    "expected block after",
    "expected a block after",
    "expected identifier after `.`",
    "expected identifier after `:`",
    "expected arguments after",
    "trailing commas",
];

/// full_moon's messages about an attribute luaparse refused at its `<`: one
/// with no name, or with no `>` after the name.
const ATTRIBUTE_ERRORS: [&str; 2] = ["expected identifier after `<` for attribute", "expected `>` to close attribute"];

/// Whether full_moon's error `error` names a `,` of the copy `c` as trailing
/// that is not: one in a list of values (not one of the `name_commas`, those
/// among the names after a `local` or `for`, which a name must follow), a
/// value starts at the token after it, and full_moon gave up on that value
/// at a token it could not read further on (`last_unread` is where the last
/// of those starts), where luaparse stopped (`f(1, function() local @ x = 1
/// end)`).
fn false_trailing_comma(c: &[u8], name_commas: &[usize], last_unread: Option<usize>, error: &AstError) -> bool {
    let comma = error.token().start_position().bytes();
    error.error_message() == "trailing commas are not allowed"
        && name_commas.binary_search(&comma).is_err()
        && value_starts_at(c, next_token(c, comma))
        && last_unread.is_some_and(|at| at > comma)
}

/// Where the token luaparse could not parse starts, for full_moon's error
/// `error` on the text `p` it parsed (`ast`, the tree full_moon made of it
/// anyway; `next`, the error of its own full_moon reported right after it),
/// found in `c`, the same text with the tokens luaparse read.
fn stopped_at(p: &str, c: &[u8], value_functions: &[usize], ast: &Ast, error: &AstError, next: Option<&AstError>) -> usize {
    // A token full_moon made up names no place. It makes one up for a part
    // it finds missing because a character it could not read came first,
    // and that character is where luaparse stopped: placed past the end,
    // the error yields to that character's, or to any other.
    if made_up(p.as_bytes(), error.token()) {
        return c.len();
    }
    let named = error.token().start_position().bytes();
    match error.error_message() {
        // The `{`, or the last token of the last field read, which a
        // separator follows. full_moon lists brackets before what they hold,
        // so for a field that ends in a table with a separator last (`a = {
        // 1, },`) that is the table's separator: its `}` follows.
        "expected a field" if c.get(named) == Some(&b'{') => next_token(c, named),
        "expected a field" if matches!(c.get(named), Some(b',' | b';')) => after_separator(c, next_token(c, named)),
        "expected a field" => after_separator(c, named),
        // The `function`, which a name may follow.
        "expected a function body" => after_function_name(c, value_functions, named),
        // The `(`, which arguments may follow.
        "expected `)` to close function call" => after_arguments(p, c, ast, named),
        // The `,` after the start value, which the end value and a `,` follow.
        "expected step expression after `,`" => after_separator(c, next_token(c, named)),
        // The last token of the call's arguments as full_moon lists them;
        // luaparse read the call whole and stopped at the token after it.
        // full_moon asks for an `=` there next, and reports it if missing
        // (the token may be a stray closing bracket).
        "can't assign to the result of a call" => {
            let after = after_call(c, named);
            match next {
                Some(next) if next.error_message() == "expected `=` after name" => {
                    after.min(next.token().start_position().bytes())
                }
                _ => after,
            }
        }
        // luaparse stopped at the `<`. full_moon names the token after it
        // (the `<` itself when a character it could not read follows), or
        // the token after the attribute's name.
        "expected identifier after `<` for attribute" => {
            token_before(c, named).filter(|&open| &c[open..token_end(c, open)] == b"<").unwrap_or(named)
        }
        "expected `>` to close attribute" => token_before(c, named).and_then(|name| token_before(c, name)).unwrap_or(named),
        message if NAMES_THE_TOKEN_BEFORE.iter().any(|p| message.starts_with(p)) => next_token(c, named),
        _ => named,
    }
}

/// Whether full_moon made `token` up for one it found missing: it is not the
/// text `p` it parsed where it says it is (a made-up one says the start).
fn made_up(p: &[u8], token: &Token) -> bool {
    p.get(token.start_position().bytes()..token.end_position().bytes()) != Some(token.to_string().as_bytes())
}

/// The token after a call whose arguments' last token, as full_moon lists
/// them, starts at `last`. full_moon lists brackets before what they hold,
/// so only brackets that close follow that token in the call.
fn after_call(c: &[u8], last: usize) -> usize {
    let mut at = next_token(c, last);
    while matches!(c.get(at), Some(b')' | b']' | b'}')) {
        at = next_token(c, at);
    }
    at
}

const KEYWORDS: [&[u8]; 22] = [
    b"and", b"break", b"do", b"else", b"elseif", b"end", b"false", b"for", b"function", b"goto", b"if", b"in",
    b"local", b"nil", b"not", b"or", b"repeat", b"return", b"then", b"true", b"until", b"while",
];

/// Whether a name (not a keyword) starts at `at`.
fn name_at(c: &[u8], at: usize) -> bool {
    c.get(at).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_') && !KEYWORDS.contains(&&c[at..token_end(c, at)])
}

/// Whether a value starts at the token at `at`: a name, a number, a string,
/// or a token only a value starts with.
fn value_starts_at(c: &[u8], at: usize) -> bool {
    let Some(&first) = c.get(at) else {
        return false;
    };
    let token = &c[at..token_end(c, at)];
    matches!(first, b'"' | b'\'' | b'0'..=b'9')
        || long_bracket(c, at).is_some()
        || (first == b'.' && token.get(1).is_some_and(u8::is_ascii_digit))
        || name_at(c, at)
        || matches!(token, b"nil" | b"true" | b"false" | b"..." | b"function" | b"{" | b"(")
        || matches!(token, b"-" | b"not" | b"#" | b"~")
}

/// The token after the name of the function whose `function` is at
/// `function`: none for a function written as a value (one in brackets is
/// listed in `value_functions`), one name after `local function`, else
/// `a.b.c:d`.
fn after_function_name(c: &[u8], value_functions: &[usize], function: usize) -> usize {
    let before = token_before(c, function).map(|at| &c[at..token_end(c, at)]);
    let mut at = next_token(c, function);
    let value = value_functions.binary_search(&function).is_ok() || before.is_some_and(value_expected_after);
    if value || !name_at(c, at) {
        return at;
    }
    at = next_token(c, at);
    if matches!(before, Some(b"local")) {
        return at;
    }
    let mut colon = false;
    while !colon && matches!(&c[at..token_end(c, at)], b"." | b":") && name_at(c, next_token(c, at)) {
        colon = c[at] == b':';
        at = next_token(c, next_token(c, at));
    }
    at
}

/// Whether a value, not a statement, follows the token `token`: it is an
/// operator, an opening bracket, `=`, `,` or a keyword a value follows.
fn value_expected_after(token: &[u8]) -> bool {
    match token.first() {
        Some(b'a'..=b'z' | b'A'..=b'Z' | b'_') => {
            matches!(token, b"return" | b"in" | b"until" | b"while" | b"if" | b"elseif" | b"and" | b"or" | b"not")
        }
        // A string or a number; of `.`, `..` and `...`, the operator.
        Some(b'"' | b'\'' | b'0'..=b'9') => false,
        Some(b'.') => token == b"..",
        // A long string, or `[`.
        Some(b'[') => token == b"[",
        Some(_) => !matches!(token, b")" | b"]" | b"}" | b";" | b"::"),
        None => false,
    }
}

/// Where the token before the one that starts at `at` starts, if any.
fn token_before(c: &[u8], at: usize) -> Option<usize> {
    let mut before = None;
    let mut i = token_start(c, 0);
    while i < at {
        before = Some(i);
        i = next_token(c, i);
    }
    before
}

/// The token after the `,` or `;` that ends the value the token at `at` is
/// in: the first one from `at` on that is not inside a bracket or a function
/// opened after `at`.
fn after_separator(c: &[u8], mut at: usize) -> usize {
    let mut depth = 0usize;
    while at < c.len() {
        match &c[at..token_end(c, at)] {
            b"(" | b"[" | b"{" | b"function" | b"do" | b"if" | b"repeat" => depth += 1,
            b")" | b"]" | b"}" | b"end" | b"until" => depth = depth.saturating_sub(1),
            b"," | b";" if depth == 0 => return next_token(c, at),
            _ => {}
        }
        at = next_token(c, at);
    }
    at
}

/// The token after the arguments read for the call whose `(` is at `open` in
/// the text `p` full_moon parsed into `ast`. full_moon leaves a call out of
/// the tree when what holds it fails to parse (a call in a list of targets,
/// `a, f(1 2) = 3`); the call is then read again, as a value on its own.
fn after_arguments(p: &str, c: &[u8], ast: &Ast, open: usize) -> usize {
    if let Some(end) = arguments_end(ast, open) {
        return token_start(c, end);
    }
    const VALUE: &str = "return x";
    let alone = format!("{VALUE}{}", p.get(open..).unwrap_or(""));
    match arguments_end(full_moon::parse_fallible(&alone, LuaVersion::lua54()).ast(), VALUE.len()) {
        Some(end) => token_start(c, end - VALUE.len() + open),
        None => next_token(c, open),
    }
}

/// Just past the arguments (or the `(`, when there are none) of the call in
/// `ast` whose `(` is at `open`, if that call is in it.
fn arguments_end(ast: &Ast, open: usize) -> Option<usize> {
    struct Arguments {
        open: usize,
        end: Option<usize>,
    }
    impl Visitor for Arguments {
        fn visit_function_args(&mut self, node: &FunctionArgs) {
            if let FunctionArgs::Parentheses { parentheses, arguments } = node {
                let (left, _) = parentheses.tokens();
                if left.token().start_position().bytes() == self.open {
                    self.end = node_end(arguments).or(Some(left.token().end_position().bytes()));
                }
            }
        }
    }
    let mut arguments = Arguments { open, end: None };
    arguments.visit_ast(ast);
    arguments.end
}

/// Just past the last token of `node`. (full_moon's own end position of a
/// node is its last part's, which for `t[k]` is `k`'s.)
fn node_end(node: &impl Node) -> Option<usize> {
    node.tokens().map(|t| t.token().end_position().bytes()).max()
}

/// The text full_moon parses: `source` with the changes [`full_moon_copy`]
/// lists, each the same width, so byte offsets stay as they are (lines and
/// columns are counted in `source`).
struct Prepared {
    text: String,
    /// The copy as it was before [`rewrite_statements`] changed it: its
    /// tokens are the ones luaparse read, the `;` and `break` that copy
    /// blanks among them. Places and the tokens a message names are found
    /// in it; `text` only tells the tokens full_moon made up.
    tokens: Vec<u8>,
    found: Found,
}

/// What [`rewrite_statements`] finds in the tokens of the copy.
#[derive(Default)]
struct Found {
    /// Where each `break` outside a loop starts: luaparse refused those.
    stray_breaks: Vec<usize>,
    /// Where each `function` inside brackets starts, in order: a function
    /// written as a value.
    value_functions: Vec<usize>,
    /// Where each `,` among the names after a `local` or `for` starts, in
    /// order.
    name_commas: Vec<usize>,
    /// Where the first `...` read as a value starts that is in a function
    /// that does not take `...`: luaparse refused it there.
    stray_vararg: Option<usize>,
    /// Where the `,` or `=` starts that follows the first value in
    /// parentheses a statement starts with (`(a), b = 1`): luaparse refused
    /// it there.
    parenthesized_target: Option<usize>,
}

/// The copy of `source` full_moon parses, changed where full_moon reads Lua
/// differently from Lua 5.4 and luaparse:
/// - every `\r` a `\n`: full_moon ends a `--` comment at a `\n` only;
/// - the line breaks a `\z` skips spaces: full_moon ends the string at the
///   second one;
/// - every vertical tab and form feed a space: full_moon does not read them
///   as whitespace;
/// - every backtick a `$`: full_moon panics on a backtick outside a string,
///   and reports a `$` as a character it can't read;
/// - a first line that starts with "#!" spaces up to where luaparse's
///   `/^.*/` ended it, as luaparse blanked it: full_moon skips that line
///   itself but then drops a token it can't read right after it
///   unreported, and panics when that is a long comment left open to the
///   end;
/// - and the statements and operators [`rewrite_statements`] changes.
fn full_moon_copy(source: &str, skipped_breaks: &[usize]) -> Prepared {
    let mut bytes = source.as_bytes().to_vec();
    for b in bytes.iter_mut() {
        *b = match *b {
            b'\r' => b'\n',
            0x0b | 0x0c => b' ',
            b'`' => b'$',
            other => other,
        };
    }
    let shebang = shebang_end(&bytes);
    bytes[..shebang].fill(b' ');
    for &at in skipped_breaks {
        bytes[at] = b' ';
    }
    // Token for token the same as the rewritten copy, but with the `;` and
    // `break` luaparse read (`..` and `^` have the width of what replaces them).
    let tokens = bytes.clone();
    let found = rewrite_statements(&mut bytes);
    // ASCII bytes for ASCII bytes: the text stays the same UTF-8.
    let text = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Prepared { text, tokens, found }
}

/// One level of nesting, as [`rewrite_statements`] follows it.
#[derive(Clone, Copy, Default)]
struct Level {
    /// A list of statements (the file, a block, a function's body); else a
    /// bracket.
    statements: bool,
    /// A `break` here leaves a loop of the function the level is in.
    in_loop: bool,
    /// A statement may start at the next token: the list just began, or a
    /// `;` ended the statement before.
    fresh: bool,
    /// The list's `return` was read.
    returned: bool,
    /// A `while` or `for` was read: the next `do` begins the loop's body.
    loop_header: bool,
    /// The bracket holds a function's parameters: the function's body
    /// follows it.
    params: bool,
    /// The bracket is a `(` a statement starts with: what it holds is the
    /// statement's first target or the start of a call.
    target: bool,
    /// The bracket is a `{` where a value starts: a table written as a
    /// value, which no call or index may follow.
    table_value: bool,
    /// The function the level is in takes `...` (the file does); in a
    /// function's parameters, a `...` was read.
    vararg: bool,
}

impl Level {
    fn statements(in_loop: bool, vararg: bool) -> Level {
        Level { statements: true, in_loop, fresh: true, vararg, ..Level::default() }
    }
}

/// The tokens [`rewrite_statements`] acts on.
const WATCHED: [&[u8]; 22] = [
    b";", b"break", b"return", b"function", b"(", b"[", b"{", b")", b"]", b"}", b"while", b"for", b"do", b"then",
    b"repeat", b"elseif", b"else", b"end", b"until", b"..", b"^", b"...",
];

/// Goes over the tokens of the copy `c` as full_moon splits them, following
/// the blocks, loops and brackets they open and close, and changes in place:
/// - an empty statement (a `;` where a statement may start) to a space, and
///   a `break` in a loop to spaces, or to a `;` where it ends the statement
///   before it: full_moon allows one `;` after a statement, none at a
///   block's start, and reads `break` as the last statement of its block;
///   Lua 5.4 and luaparse read both as statements anywhere in a block. (A
///   `;` after a `return`, and a `break` after one, stay: both refused it.)
///   No check looks inside a loop, which is code;
/// - each `..` to `~=` and each `^` to `*`: full_moon recurses once per
///   operator in a chain of those right-associative ones and gives up past
///   64, while Lua 5.4 reads about 200 and luaparse thousands. It reads the
///   left-associative ones of the same width in a loop, and no check looks
///   at which operator joins two values.
///
/// Returns what it finds ([`Found`]). Two of those luaparse refused, and are
/// looked for in the tokens as full_moon may drop the statement they are in:
/// - a `...` counts after a token a value follows (not a `:`, nor a `,`
///   among the names after `local` or `for`: a name follows those);
/// - a statement starts with a `(` at the start of a block, after a `;`,
///   and after a token no call or index may follow: `end`, `break`, `nil`,
///   `true`, `false`, `...`, `::`, a number, or a string or table written
///   as a value (`x = {} (a), b = 1`; `f {} (a)` calls on).
fn rewrite_statements(c: &mut [u8]) -> Found {
    let mut levels = vec![Level::statements(false, true)];
    let mut found = Found::default();
    // A `function` was read: the next `(` opens its parameters.
    let mut function = false;
    // A value may start at the token: the one before is one a value follows.
    let mut value_next = false;
    // The tokens from a `local` or `for` on are names, `,`s and the `<` and
    // `>` of attributes: a name follows a `,` there.
    let mut names = false;
    // A statement starts at the token if a `(` is there: the one before ends
    // a statement.
    let mut statement_next = false;
    let mut at = token_start(c, 0);
    while at < c.len() {
        let end = token_end(c, at);
        let (value_here, statement_here) = (value_next, statement_next);
        let text = &c[at..end];
        names = matches!(text, b"local" | b"for") || (names && (matches!(text, b"," | b"<" | b">") || name_at(c, at)));
        if names && text == b"," {
            found.name_commas.push(at);
        }
        value_next = value_expected_after(text) && text != b":" && !(names && text == b",");
        statement_next = matches!(text, b"end" | b"break" | b"nil" | b"true" | b"false" | b"..." | b"::")
            || text[0].is_ascii_digit()
            || (text[0] == b'.' && text.get(1).is_some_and(u8::is_ascii_digit))
            || (value_here && (matches!(text[0], b'"' | b'\'') || long_bracket(c, at).is_some()));
        let token = WATCHED.iter().copied().find(|w| *w == text).unwrap_or(b"");
        let top = levels.len() - 1;
        let level = levels[top];
        match token {
            b";" if level.statements => {
                if level.fresh {
                    c[at] = b' ';
                } else if !level.returned {
                    levels[top].fresh = true;
                }
            }
            b"break" if level.statements && !level.returned => {
                if !level.in_loop {
                    found.stray_breaks.push(at);
                    levels[top].fresh = false;
                } else if level.fresh {
                    c[at..end].fill(b' ');
                } else {
                    c[at..end].fill(b' ');
                    c[at] = b';';
                    levels[top].fresh = true;
                }
            }
            b"(" | b"[" | b"{" => {
                levels[top].fresh = false;
                let params = function && token == b"(";
                function &= !params;
                let target = token == b"(" && !params && level.statements && (level.fresh || statement_here);
                let table_value = token == b"{" && value_here;
                levels.push(Level { params, target, table_value, vararg: level.vararg && !params, ..Level::default() });
            }
            b")" | b"]" | b"}" if !level.statements => {
                levels.pop();
                if level.params {
                    levels.push(Level::statements(false, level.vararg));
                }
                statement_next = level.table_value && token == b"}";
                let after = token_start(c, end);
                if level.target && token == b")" && matches!(&c[after..token_end(c, after)], b"," | b"=") {
                    found.parenthesized_target = found.parenthesized_target.or(Some(after));
                }
            }
            b"do" | b"then" | b"repeat" => {
                levels[top].fresh = false;
                levels[top].loop_header = false;
                let in_loop = token == b"repeat" || (token == b"do" && level.loop_header) || level.in_loop;
                levels.push(Level::statements(in_loop, level.vararg));
            }
            b"elseif" | b"else" | b"end" | b"until" => {
                if level.statements && top > 0 {
                    levels.pop();
                }
                let outer = levels.len() - 1;
                levels[outer].fresh = false;
                if token == b"else" {
                    let Level { in_loop, vararg, .. } = levels[outer];
                    levels.push(Level::statements(in_loop, vararg));
                }
            }
            b".." => {
                c[at..end].copy_from_slice(b"~=");
                levels[top].fresh = false;
            }
            b"^" => {
                c[at] = b'*';
                levels[top].fresh = false;
            }
            b"..." => {
                if level.params {
                    levels[top].vararg = true;
                } else if value_here && !level.vararg {
                    found.stray_vararg = found.stray_vararg.or(Some(at));
                }
                levels[top].fresh = false;
            }
            _ => {
                let level = &mut levels[top];
                level.fresh = false;
                level.returned |= token == b"return" && level.statements;
                level.loop_header |= token == b"while" || token == b"for";
                if token == b"function" {
                    function = true;
                    if !level.statements {
                        found.value_functions.push(at);
                    }
                }
            }
        }
        at = token_start(c, end);
    }
    found
}

/// Where the text after a first line that starts with "#!" begins (Lua and
/// luaparse skip that line, and the copy full_moon parses has it blank).
/// luaparse's `/^.*/` ended the line at a line break, U+2028 or U+2029,
/// and could not read what came next if it was one of the last two.
fn shebang_end(c: &[u8]) -> usize {
    if !c.starts_with(b"#!") {
        return 0;
    }
    let end = line_end(c, 0);
    c[..end].windows(3).position(|w| matches!(w, [0xe2, 0x80, 0xa8 | 0xa9])).unwrap_or(end)
}

/// Just past the token that starts at `at`, as full_moon's lexer splits the
/// copy `c`.
fn token_end(c: &[u8], at: usize) -> usize {
    let Some(&first) = c.get(at) else {
        return c.len();
    };
    let next = c.get(at + 1).copied();
    let end = match first {
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
            at + 1 + c[at + 1..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count()
        }
        b'0'..=b'9' => number_end(c, at),
        b'.' if next.is_some_and(|b| b.is_ascii_digit()) => number_end(c, at),
        b'"' | b'\'' => string_end(c, at),
        b'[' => long_bracket(c, at).map_or(at + 1, |level| long_bracket_end(c, at, level)),
        b'.' if next == Some(b'.') => at + if c.get(at + 2) == Some(&b'.') { 3 } else { 2 },
        b'=' | b'~' | b'<' | b'>' if next == Some(b'=') => at + 2,
        b'<' | b'>' | b'/' | b':' if next == Some(first) => at + 2,
        0xf0..=0xff => at + 4,
        0xe0..=0xef => at + 3,
        0xc0..=0xdf => at + 2,
        _ => at + 1,
    };
    end.min(c.len())
}

/// Just past the number that starts at `at`, read as full_moon reads one.
/// Where full_moon finds it malformed (a second `.`, an exponent or `0x`
/// without digits), the token runs on to the next whitespace.
fn number_end(c: &[u8], at: usize) -> usize {
    let digit = |i: usize| c.get(i).is_some_and(u8::is_ascii_digit);
    let malformed = |i: usize| i + c[i..].iter().take_while(|b| !b.is_ascii_whitespace()).count();
    // From the `e` or `p` on.
    let exponent = |mut i: usize| {
        i += 1;
        if matches!(c.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digit(i) {
            return malformed(i);
        }
        i + c[i..].iter().take_while(|b| b.is_ascii_digit()).count()
    };
    let hex = c[at] == b'0' && matches!(c.get(at + 1), Some(b'x' | b'X'));
    let mut i = if hex { at + 2 } else { at + 1 };
    let mut dot = false;
    loop {
        match c.get(i) {
            Some(b) if b.is_ascii_digit() || (hex && b.is_ascii_hexdigit()) => i += 1,
            Some(b'.') if dot => return malformed(i),
            Some(b'.') => {
                dot = true;
                i += 1;
            }
            Some(b'p' | b'P') if hex => return if i == at + 2 { malformed(i) } else { exponent(i) },
            Some(b'e' | b'E') if !hex => return exponent(i),
            _ => break,
        }
    }
    if hex && i == at + 2 {
        return malformed(i);
    }
    i
}

/// Just past the quoted string that opens at `at`, read as full_moon reads
/// one: a backslash takes the character after it, a line break ends it
/// unfinished unless an escape came before it.
fn string_end(c: &[u8], at: usize) -> usize {
    let quote = c[at];
    let (mut escape, mut after_escape) = (false, false);
    let mut i = at + 1;
    while let Some(&b) = c.get(i) {
        i += 1;
        if escape {
            escape = false;
            after_escape = true;
            continue;
        }
        match b {
            b'\\' => escape = true,
            b'\n' | b'\r' if after_escape => after_escape = false,
            b'\n' | b'\r' => return i,
            _ if b == quote => return i,
            _ => {}
        }
    }
    c.len()
}

/// Where the token after the one that starts at `at` starts.
fn next_token(c: &[u8], at: usize) -> usize {
    token_start(c, token_end(c, at))
}

/// The index after a line break at `at`: \r\n and \n\r are one break.
fn after_break(s: &[u8], at: usize) -> usize {
    let first = s[at];
    if s.get(at + 1).is_some_and(|&b| (b == b'\n' || b == b'\r') && b != first) {
        at + 2
    } else {
        at + 1
    }
}

/// The line and column of byte `at` of `source` as luaparse counted them:
/// lines from 1 as Lua counts them (\r\n and \n\r are one break), the
/// column from 0 in UTF-16 units from the line's start, as JavaScript indexed
/// the text.
fn line_and_column(source: &str, at: usize) -> (usize, usize) {
    let s = source.as_bytes();
    let at = at.min(s.len());
    let (mut line, mut line_start, mut i) = (1, 0, 0);
    while i < at {
        if s[i] == b'\n' || s[i] == b'\r' {
            i = after_break(s, i);
            (line, line_start) = (line + 1, i);
        } else {
            i += 1;
        }
    }
    let column = source.get(line_start.min(at)..at).map_or(0, |text| text.encode_utf16().count());
    (line, column)
}

/// luaparse's "[line:column]" for byte `at` of `source`, `ahead` columns on.
fn place(source: &str, at: usize, ahead: usize) -> String {
    let (line, column) = line_and_column(source, at);
    format!("[{line}:{}]", column + ahead)
}

/// Up to `n` chars of `source` from byte `at`, as luaparse's messages quote them.
fn chars_at(source: &str, at: usize, n: usize) -> &str {
    let rest = source.get(at..).unwrap_or("");
    &rest[..rest.char_indices().nth(n).map_or(rest.len(), |(end, _)| end)]
}

/// Where the line from `at` ends: its line break, or the end of the text.
fn line_end(s: &[u8], at: usize) -> usize {
    s[at..].iter().position(|&b| b == b'\n' || b == b'\r').map_or(s.len(), |n| at + n)
}

/// The level of the long bracket (`[[`, `[=[`, ...) that opens at `at`.
fn long_bracket(s: &[u8], at: usize) -> Option<usize> {
    if s.get(at) != Some(&b'[') {
        return None;
    }
    let level = s[at + 1..].iter().take_while(|&&b| b == b'=').count();
    (s.get(at + 1 + level) == Some(&b'[')).then_some(level)
}

/// Just past the bracket that closes a long bracket of `level` opening at
/// `at`, or the end of the text when none does.
fn long_bracket_end(s: &[u8], at: usize, level: usize) -> usize {
    let mut i = at + level + 2;
    while i < s.len() {
        if s[i] != b']' {
            i += 1;
            continue;
        }
        let equals = s[i + 1..].iter().take_while(|&&b| b == b'=').count();
        if equals == level && s.get(i + 1 + equals) == Some(&b']') {
            return i + 2 + equals;
        }
        i += 1 + equals;
    }
    s.len()
}

/// Just past the comment that starts at `at` (its `--`): a long one through
/// its closing bracket, a short one up to its line break.
fn comment_end(s: &[u8], at: usize) -> usize {
    let body = at + 2;
    match long_bracket(s, body) {
        Some(level) => long_bracket_end(s, body, level),
        None => line_end(s, body),
    }
}

/// Where the next token starts from `at` on: past whitespace and comments.
fn token_start(s: &[u8], mut at: usize) -> usize {
    loop {
        match s.get(at) {
            Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) => at += 1,
            Some(b'-') if s.get(at + 1) == Some(&b'-') => at = comment_end(s, at),
            _ => return at,
        }
    }
}

/// The quoted strings of a Lua text, read as Lua's lexer reads them.
struct Strings {
    /// The first one Lua refuses: where it starts and luaparse's
    /// "[line:column] message" for it.
    problem: Option<(usize, String)>,
    /// The bytes of the line breaks a `\z` skips in the strings read.
    skipped_breaks: Vec<usize>,
}

/// Finds the quoted strings past comments and long strings, and reads them
/// up to the first one Lua refuses.
fn read_strings(source: &str) -> Strings {
    let s = source.as_bytes();
    let mut skipped_breaks = Vec::new();
    // luaparse blanked a first line that starts with "#!".
    let mut i = shebang_end(s);
    while i < s.len() {
        i = match s[i] {
            b'-' if s.get(i + 1) == Some(&b'-') => comment_end(s, i),
            b'[' => long_bracket(s, i).map_or(i + 1, |level| long_bracket_end(s, i, level)),
            b'"' | b'\'' => match quoted_string(source, i, &mut skipped_breaks) {
                Ok(end) => end,
                Err(message) => return Strings { problem: Some((i, message)), skipped_breaks },
            },
            _ => i + 1,
        };
    }
    Strings { problem: None, skipped_breaks }
}

/// The quoted string that opens at `open`, read with Lua 5.4's rules: just
/// past its closing quote, or luaparse's "[line:column] message" for what Lua
/// refuses in it. Lua knows `\a \b \f \n \r \t \v \\ \" \'`, a backslash
/// before a line break, `\z` (it skips the whitespace after it, line breaks
/// too: those go into `skipped_breaks`), `\xXX`, `\ddd` up to 255 and
/// `\u{XXX}` up to 7FFFFFFF; a line break without a backslash, or the end of
/// the text, leaves the string unfinished. luaparse's column is one past
/// where it had read to: two past a line break or the end it had read over.
fn quoted_string(source: &str, open: usize, skipped_breaks: &mut Vec<usize>) -> std::result::Result<usize, String> {
    let s = source.as_bytes();
    let quote = s[open];
    let fail = |at: usize, ahead: usize, message: String| -> std::result::Result<usize, String> {
        Err(format!("{} {message}", place(source, at, ahead)))
    };
    let hex = |at: usize| s.get(at).is_some_and(u8::is_ascii_hexdigit);
    // Just past the char at `at`, and how far past the end luaparse read
    // when there is none.
    let past = |at: usize| -> (usize, usize) {
        match chars_at(source, at, 1).len() {
            0 => (s.len(), 2),
            len => (at + len, 1),
        }
    };
    let mut i = open + 1;
    loop {
        match s.get(i) {
            None => return fail(i, 2, format!("unfinished string near '{}'", &source[open..])),
            Some(b'\n' | b'\r') => return fail(i, 2, format!("unfinished string near '{}'", &source[open..i])),
            Some(&c) if c == quote => return Ok(i + 1),
            Some(b'\\') => i += 1,
            Some(_) => {
                i += 1;
                continue;
            }
        }
        // `i` is at the char after the backslash.
        match s.get(i) {
            Some(b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' | b'\\' | b'"' | b'\'') => i += 1,
            Some(b'\n' | b'\r') => i = after_break(s, i),
            Some(b'z') => {
                i += 1;
                while let Some(&c) = s.get(i) {
                    match c {
                        b' ' | b'\t' | 0x0b | 0x0c => i += 1,
                        b'\n' | b'\r' => {
                            let next = after_break(s, i);
                            skipped_breaks.extend(i..next);
                            i = next;
                        }
                        _ => break,
                    }
                }
            }
            Some(b'x') => {
                if !(hex(i + 1) && hex(i + 2)) {
                    return fail(i, 1, format!("hexadecimal digit expected near '\\{}'", chars_at(source, i, 2)));
                }
                i += 3;
            }
            Some(b'u') => {
                let u = i;
                if s.get(u + 1) != Some(&b'{') {
                    let (at, ahead) = past(u + 1);
                    return fail(at, ahead, format!("missing '{{' near '\\{}'", chars_at(source, u, 2)));
                }
                i = u + 2;
                if !hex(i) {
                    return fail(i, 1, format!("hexadecimal digit expected near '\\{}'", &source[u..i]));
                }
                let mut value: u64 = 0;
                let mut significant = None;
                while let Some(digit) = s.get(i).and_then(|&b| char::from(b).to_digit(16)) {
                    if digit != 0 && significant.is_none() {
                        significant = Some(i);
                    }
                    value = value * 16 + u64::from(digit);
                    i += 1;
                    if value > 0x7FFF_FFFF {
                        // Only an 8th digit after the leading zeros gets here;
                        // luaparse (Lua 5.3's limit) stopped after the 7th.
                        let seventh = significant.unwrap_or(i) + 7;
                        return fail(seventh, 1, format!("UTF-8 value too large near '\\{}'", &source[u..seventh]));
                    }
                }
                match s.get(i) {
                    Some(b'}') => i += 1,
                    Some(b'"' | b'\'') => {
                        return fail(i, 1, format!("missing '}}' near '\\{}'", &source[u..=i]));
                    }
                    _ => {
                        let (at, ahead) = past(i);
                        return fail(at, ahead, format!("hexadecimal digit expected near '\\{}'", &source[u..at]));
                    }
                }
            }
            Some(b'0'..=b'9') => {
                let digits = s[i..].iter().take(3).take_while(|b| b.is_ascii_digit()).count();
                let value: u32 = source[i..i + digits].parse().unwrap_or(0);
                i += digits;
                if value > 255 {
                    return fail(i, 1, format!("decimal escape too large near '\\{value}'"));
                }
            }
            _ => return fail(i, 1, format!("invalid escape sequence near '\\{}'", chars_at(source, i, 1))),
        }
    }
}

/// None when `text` parses as Lua, otherwise the parser's message
/// ("[3:0] expected `}` ...").
pub fn lua_syntax_error(text: &str) -> Option<String> {
    let source = strip_bom(text);
    on_big_stack(source.len(), || parse(source).err()).unwrap_or_else(Some)
}

fn name_of(tok: &TokenReference) -> String {
    tok.token().to_string()
}

fn call_kind(call: &Call) -> &'static str {
    let args = match call {
        Call::AnonymousCall(args) => &**args,
        Call::MethodCall(m) => m.args(),
        _ => return "CallExpression",
    };
    match args {
        FunctionArgs::String(_) => "StringCallExpression",
        FunctionArgs::TableConstructor(_) => "TableCallExpression",
        _ => "CallExpression",
    }
}

fn code(kind: &str) -> String {
    format!("it holds code ({kind})")
}

struct DataCheck {
    known: HashSet<String>,
}

impl DataCheck {
    fn identifier(&self, name: &str) -> Option<String> {
        if self.known.contains(name) {
            None
        } else {
            Some(format!("it reads \"{name}\", which the file does not define"))
        }
    }

    /// A prefix with suffixes (a.b[c](d)...), judged like luaparse's nested
    /// Member/Index/Call nodes from the outside in.
    fn chain<'a>(&self, prefix: &Prefix, suffixes: impl Iterator<Item = &'a Suffix>) -> Option<String> {
        let suffixes: Vec<&Suffix> = suffixes.collect();
        if let Some(Suffix::Call(call)) = suffixes.iter().rev().find(|s| matches!(s, Suffix::Call(_))) {
            return Some(code(call_kind(call)));
        }
        let first = match prefix {
            Prefix::Name(tok) => self.identifier(&name_of(tok)),
            Prefix::Expression(e) => self.value(e),
            _ => Some(code("Expression")),
        };
        if first.is_some() {
            return first;
        }
        for s in suffixes {
            if let Suffix::Index(Index::Brackets { expression, .. }) = s {
                if let Some(p) = self.value(expression) {
                    return Some(p);
                }
            }
        }
        None
    }

    fn var(&self, var: &Var) -> Option<String> {
        match var {
            Var::Name(tok) => self.identifier(&name_of(tok)),
            Var::Expression(ve) => self.chain(ve.prefix(), ve.suffixes()),
            _ => Some(code("Expression")),
        }
    }

    fn value(&self, e: &Expression) -> Option<String> {
        match e {
            Expression::Number(_) | Expression::String(_) => None,
            Expression::Symbol(tok) => match tok.token_type() {
                TokenType::Symbol { symbol: Symbol::True | Symbol::False | Symbol::Nil } => None,
                TokenType::Symbol { symbol: Symbol::Ellipsis } => Some(code("VarargLiteral")),
                _ => Some(code("Literal")),
            },
            Expression::Parentheses { expression, .. } => self.value(expression),
            Expression::UnaryOperator { expression, .. } => self.value(expression),
            Expression::BinaryOperator { lhs, rhs, .. } => self.value(lhs).or_else(|| self.value(rhs)),
            Expression::TableConstructor(t) => t.fields().iter().find_map(|f| match f {
                Field::ExpressionKey { key, value, .. } => self.value(key).or_else(|| self.value(value)),
                Field::NameKey { value, .. } => self.value(value),
                Field::NoKey(v) => self.value(v),
                _ => Some(code("TableField")),
            }),
            Expression::Var(v) => self.var(v),
            Expression::Function(_) => Some(code("FunctionDeclaration")),
            Expression::FunctionCall(fc) => self.chain(fc.prefix(), fc.suffixes()),
            _ => Some(code("Expression")),
        }
    }
}

fn unparen(mut e: &Expression) -> &Expression {
    while let Expression::Parentheses { expression, .. } = e {
        e = expression;
    }
    e
}

/// The name a target like `a.b[c]` finally writes into, if it is a name.
fn root_name(prefix: &Prefix) -> Option<String> {
    match prefix {
        Prefix::Name(tok) => Some(name_of(tok)),
        Prefix::Expression(e) => match unparen(e) {
            Expression::Var(Var::Name(tok)) => Some(name_of(tok)),
            Expression::Var(Var::Expression(ve)) => root_name(ve.prefix()),
            Expression::FunctionCall(fc) => root_name(fc.prefix()),
            _ => None,
        },
        _ => None,
    }
}

fn stmt_kind(s: &Stmt) -> &'static str {
    match s {
        Stmt::Do(_) => "DoStatement",
        Stmt::FunctionCall(_) => "CallStatement",
        Stmt::FunctionDeclaration(_) | Stmt::LocalFunction(_) => "FunctionDeclaration",
        Stmt::GenericFor(_) => "ForGenericStatement",
        Stmt::If(_) => "IfStatement",
        Stmt::NumericFor(_) => "ForNumericStatement",
        Stmt::Repeat(_) => "RepeatStatement",
        Stmt::While(_) => "WhileStatement",
        Stmt::Goto(_) => "GotoStatement",
        Stmt::Label(_) => "LabelStatement",
        _ => "Statement",
    }
}

fn data_error(ast: &full_moon::ast::Ast) -> Option<String> {
    let mut check = DataCheck { known: READABLE_GLOBALS.iter().map(|s| s.to_string()).collect() };
    let block = ast.nodes();
    for stmt in block.stmts() {
        match stmt {
            Stmt::LocalAssignment(local) => {
                if let Some(p) = local.expressions().iter().find_map(|e| check.value(e)) {
                    return Some(p);
                }
                for name in local.names() {
                    check.known.insert(name_of(name));
                }
            }
            Stmt::Assignment(assign) => {
                if let Some(p) = assign.expressions().iter().find_map(|e| check.value(e)) {
                    return Some(p);
                }
                for target in assign.variables() {
                    let problem = match target {
                        Var::Name(tok) => {
                            let name = name_of(tok);
                            if standard_global(&name) || READABLE_GLOBALS.contains(&name.as_str()) {
                                Some(format!("it assigns to \"{name}\""))
                            } else {
                                None
                            }
                        }
                        Var::Expression(ve) => match root_name(ve.prefix()) {
                            Some(root) if READABLE_GLOBALS.contains(&root.as_str()) => {
                                Some(format!("it assigns into \"{root}\""))
                            }
                            _ => check.var(target),
                        },
                        _ => check.var(target),
                    };
                    if problem.is_some() {
                        return problem;
                    }
                }
                for target in assign.variables() {
                    if let Var::Name(tok) = target {
                        check.known.insert(name_of(tok));
                    }
                }
            }
            other => return Some(code(stmt_kind(other))),
        }
    }
    match block.last_stmt() {
        Some(LastStmt::Return(ret)) => ret.returns().iter().find_map(|e| check.value(e)),
        Some(LastStmt::Break(_)) => Some(code("BreakStatement")),
        Some(_) => Some(code("Statement")),
        None => None,
    }
}

/// None when `text` only holds data — values assigned to names of its own
/// and a returned table, the shape of a mod's settings file — otherwise what
/// stands in the way. Used where the text comes from outside (an imported
/// profile): what is written under a settings file's name must not be a program.
pub fn lua_data_error(text: &str) -> Option<String> {
    let source = strip_bom(text);
    on_big_stack(source.len(), || match parse(source) {
        Ok(ast) => data_error(&ast),
        Err(e) => Some(e),
    })
    .unwrap_or_else(Some)
}

#[derive(Default)]
struct CodeFinder(bool);

impl Visitor for CodeFinder {
    fn visit_call(&mut self, _: &Call) {
        self.0 = true;
    }
    fn visit_function_body(&mut self, _: &FunctionBody) {
        self.0 = true;
    }
    fn visit_if(&mut self, _: &If) {
        self.0 = true;
    }
    fn visit_while(&mut self, _: &While) {
        self.0 = true;
    }
    fn visit_do(&mut self, _: &full_moon::ast::Do) {
        self.0 = true;
    }
    fn visit_repeat(&mut self, _: &full_moon::ast::Repeat) {
        self.0 = true;
    }
    fn visit_numeric_for(&mut self, _: &full_moon::ast::NumericFor) {
        self.0 = true;
    }
    fn visit_generic_for(&mut self, _: &full_moon::ast::GenericFor) {
        self.0 = true;
    }
    fn visit_goto(&mut self, _: &full_moon::ast::lua52::Goto) {
        self.0 = true;
    }
    fn visit_label(&mut self, _: &full_moon::ast::lua52::Label) {
        self.0 = true;
    }
    fn visit_last_stmt(&mut self, node: &LastStmt) {
        if matches!(node, LastStmt::Break(_)) {
            self.0 = true;
        }
    }
}

static FUNCTION_WORD: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?-u:\b)function(?-u:\b)").unwrap());

/// Whether `text` has functions, calls or control flow in it — a script or a
/// helper module, whatever its file is called. Text that does not parse
/// counts when it has the word `function` in it.
pub fn lua_holds_code(text: &str) -> bool {
    let source = strip_bom(text);
    on_big_stack(source.len(), || match parse(source) {
        Ok(ast) => {
            let mut finder = CodeFinder::default();
            finder.visit_ast(&ast);
            finder.0
        }
        Err(_) => FUNCTION_WORD.is_match(source),
    })
    .unwrap_or(true)
}

/// Refuse a *.lua write whose new content no longer parses, unless the file
/// on disk already fails (it may use syntax the parser does not know, and
/// refusing would lock the player out of editing it).
pub fn assert_lua_config_saveable(file_path: &str, relative_path: &str, content: &str) -> Result<()> {
    if !relative_path.to_ascii_lowercase().ends_with(".lua") {
        return Ok(());
    }
    let Some(new_error) = lua_syntax_error(content) else {
        return Ok(());
    };
    if Path::new(file_path).exists() {
        let old = crate::fsx::read_text(file_path)?;
        if lua_syntax_error(&old).is_some() {
            return Ok(());
        }
    }
    Err(Error::msg(format!("Lua syntax error in {relative_path}: {new_error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "local Config = {\n  Speed = 1.5,\n  Name = \"Bob\",\n}\nreturn Config\n";
    const UNESCAPED_QUOTE: &str = "local Config = {\n  Greeting = \"He said \"hi\"\",\n}\nreturn Config\n";

    #[test]
    fn accepts_valid_lua() {
        for text in [
            VALID,
            "return {\n  A = 1,\n  B = { 1, 2, 3 },\n}\n",
            "Config = {\n  A = true -- no trailing comma\n}\n",
            "A = 1\nB = \"x\"\n",
            "local Config = {}\nreturn Config\n",
            "-- 設定\r\nlocal C = { Name = \"中文\" }\r\nreturn C\r\n",
            "\u{feff}A = 1\n",
            "A = 7 // 2\nB = 1 << 4\n",
            "A = [[x]]\n--[==[ } ]==]\nB = [=[ { ]=]\n",
            "local MAX <const> = 10\nlocal Config = { Max = MAX }\nreturn Config\n",
            // Lua refuses a number with an exponent running into `..` as
            // malformed; luaparse read it, and so does this, as 1.x did.
            "A = 1e1..2",
            "A = 0x1p1..2",
        ] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
        }
    }

    #[test]
    fn rejects_broken_lua_with_a_line_number() {
        let re = regex::Regex::new(r"^\[\d+:\d+\] ").unwrap();
        for text in [
            "X = ,",
            "local Config = {\n  A = 1,\n",
            "local Config = {\n  A = 1,\n}}\n",
            UNESCAPED_QUOTE,
            "return {\n  A = 1\n  B = 2\n}\n",
        ] {
            let e = lua_syntax_error(text).expect(text);
            assert!(re.is_match(&e), "{e}");
        }
        let e = lua_syntax_error("return {\n  A = 1\n  B = 2\n}\n").unwrap();
        assert!(e.starts_with("[3:"), "{e}");
    }

    #[test]
    fn reads_string_escapes_as_lua_does() {
        for text in [
            "A = \"tab\\tnew\\nquote\\\" apos\\' back\\\\ bell\\a\\b\\f\\v\\r\"\n",
            "A = 'single \\\"quoted\\\" \\''\n",
            "A = \"\\x41\\x7e\\0\\65\\255\\0011\"\n",
            // Lua 5.4's limit, past luaparse's (10FFFF).
            "A = \"\\u{48}\\u{10FFFF}\\u{110000}\\u{7FFFFFFF}\\u{000000041}\"\n",
            "A = \"line\\\nnext\\\r\nlast\"\n",
            "A = \"skip\\z   \n\t  here\\z\"\n",
            "A = [[C:\\Games]]\nB = [==[\\q]==]\n-- \"C:\\Games\"\n",
        ] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
        }
        // luaparse's messages and positions (its column for these is one past
        // where it had read to, from 0).
        for (text, expected) in [
            ("A = \"C:\\Games\"\n", "[1:9] invalid escape sequence near '\\G'"),
            ("A = 'C:\\q'\n", "[1:9] invalid escape sequence near '\\q'"),
            ("A = 1\nB = { \"ok\", \"\\256\" }\n", "[2:18] decimal escape too large near '\\256'"),
            ("A = \"\\xG1\"\n", "[1:7] hexadecimal digit expected near '\\xG'"),
            ("A = \"\\x4\"\n", "[1:7] hexadecimal digit expected near '\\x4'"),
            ("A = \"\\x4G\"\n", "[1:7] hexadecimal digit expected near '\\x4'"),
            ("A = \"\\x\"\n", "[1:7] hexadecimal digit expected near '\\x\"'"),
            ("A = \"\\u48\"\n", "[1:9] missing '{' near '\\u4'"),
            ("A = \"\\u{}\"\n", "[1:9] hexadecimal digit expected near '\\u{'"),
            ("A = \"\\u{80000000}\"\n", "[1:16] UTF-8 value too large near '\\u{8000000'"),
            ("A = \"\\u{00FFFFFFFF}\"\n", "[1:18] UTF-8 value too large near '\\u{00FFFFFFF'"),
            ("A = \"\\u{41\"\n", "[1:11] missing '}' near '\\u{41\"'"),
            ("A = \"\\u{41G}\"\n", "[1:12] hexadecimal digit expected near '\\u{41G'"),
            // A line break only goes through right after a backslash.
            ("A = \"a\\tb\nc\"\n", "[1:11] unfinished string near '\"a\\tb'"),
            ("A = \"one\\\ntwo\\q\"\n", "[2:5] invalid escape sequence near '\\q'"),
            ("A = \"one\\\r\ntwo\\q\"\n", "[2:5] invalid escape sequence near '\\q'"),
            ("A = \"x\\z\n   \\q\"\n", "[2:5] invalid escape sequence near '\\q'"),
            ("A = \"x\\z\r\n\r\n  \\q\"", "[3:4] invalid escape sequence near '\\q'"),
            // Where the text ends inside the string.
            ("A = \"abc", "[1:10] unfinished string near '\"abc'"),
            ("A = \"abc\\", "[1:10] invalid escape sequence near '\\'"),
            ("A = \"\\u", "[1:9] missing '{' near '\\u'"),
            ("A = \"\\u{4", "[1:11] hexadecimal digit expected near '\\u{4'"),
            // Columns in UTF-16 units, as JavaScript counted them.
            ("A = \"\u{1F600}\\q\"", "[1:9] invalid escape sequence near '\\q'"),
            ("A = \"é\u{1F600}x\\q\"", "[1:11] invalid escape sequence near '\\q'"),
            ("A = 1 -- \u{1F600}\nB = \"\\q\"", "[2:7] invalid escape sequence near '\\q'"),
            // Lines as Lua counts them, past long strings and comments too.
            ("A = 1\rB = \"\\q\"", "[2:7] invalid escape sequence near '\\q'"),
            ("A = 1\n\rB = \"\\q\"", "[2:7] invalid escape sequence near '\\q'"),
            ("A = 1\nB = \"a\r\"", "[2:8] unfinished string near '\"a'"),
            ("A = [[\n\n]] B = \"\\q\"", "[3:10] invalid escape sequence near '\\q'"),
            ("--[==[\n]]\n]==] A = \"\\q\"", "[3:12] invalid escape sequence near '\\q'"),
            ("#!lua \"\\q\"\nA = \"\\w\"", "[2:7] invalid escape sequence near '\\w'"),
            // luaparse lexed one token past the one it stopped at: the string
            // right after it was read first.
            ("A = , \"\\q\"", "[1:9] invalid escape sequence near '\\q'"),
            ("A = ,\n\"\\q\"", "[2:3] invalid escape sequence near '\\q'"),
            ("A = = \"C:\\G\"", "[1:11] invalid escape sequence near '\\G'"),
            ("X = { 1 2 \"\\q\" }", "[1:13] invalid escape sequence near '\\q'"),
            ("X = { = \"C:\\G\" }", "[1:13] invalid escape sequence near '\\G'"),
            ("A = ) \"\\q\"", "[1:9] invalid escape sequence near '\\q'"),
            ("A = \"x\" \"C:\\G\"", "[1:13] invalid escape sequence near '\\G'"),
            ("local = \"\\q\"", "[1:11] invalid escape sequence near '\\q'"),
            ("A = {,\"\\q\"}", "[1:9] invalid escape sequence near '\\q'"),
            ("A = f(,\"\\q\")", "[1:10] invalid escape sequence near '\\q'"),
            ("A = (,\"\\q\")", "[1:9] invalid escape sequence near '\\q'"),
            ("A = 1;; = \"\\q\"", "[1:13] invalid escape sequence near '\\q'"),
            ("local A, = \"\\q\"", "[1:14] invalid escape sequence near '\\q'"),
            ("A = 1..2 \"\\q\"", "[1:12] invalid escape sequence near '\\q'"),
            ("A = \"a\" .. , \"\\q\"", "[1:16] invalid escape sequence near '\\q'"),
            ("A = 1 + , \"\\q\"", "[1:13] invalid escape sequence near '\\q'"),
            ("A = - , \"\\q\"", "[1:11] invalid escape sequence near '\\q'"),
            ("A = not , \"\\q\"", "[1:13] invalid escape sequence near '\\q'"),
            ("A = {[1] = , \"\\q\"}", "[1:16] invalid escape sequence near '\\q'"),
            ("A = { B = { , \"\\q\" } }", "[1:17] invalid escape sequence near '\\q'"),
            ("A.= \"\\q\"", "[1:7] invalid escape sequence near '\\q'"),
            ("A = 1 +\n,\n\"\\q\"", "[3:3] invalid escape sequence near '\\q'"),
            ("for i = 1, 2, , \"\\q\"", "[1:19] invalid escape sequence near '\\q'"),
            ("A = .5.3 \"\\q\"", "[1:12] invalid escape sequence near '\\q'"),
            ("function f() return ... \"\\q\" end", "[1:27] invalid escape sequence near '\\q'"),
            ("a, f(1) = \"\\q\"", "[1:13] invalid escape sequence near '\\q'"),
            // A call full_moon leaves out of the tree, its `)` missing.
            ("a, t[f(1, 2 \"\\q\") = 1", "[1:15] invalid escape sequence near '\\q'"),
            // The token luaparse read ahead counts the `;`s the copy full_moon
            // parses has blank: after one `;` it was the string, after `;;`
            // the second `;`.
            ("A = 1 +\n;\n\"\\q\"", "[3:3] invalid escape sequence near '\\q'"),
            ("A = 1 +\n;;\n\"\\q\"", "[2:0] expected expression after binary operator"),
            ("local a <const \"\\q\"", "[1:8] unexpected symbol '<' near 'const'"),
            ("A = [=x \"\\q\"", "[1:2] '[' expected near '='"),
            ("A = \"\\q\" [=x", "[1:7] invalid escape sequence near '\\q'"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
            assert_eq!(lua_data_error(text).as_deref(), Some(expected), "{text}");
        }
        // The first of two in the file; a syntax error after it does not
        // come first, one before it does.
        assert!(lua_syntax_error("A = \"\\q\"\nB = \"\\w\"\n").unwrap().starts_with("[1:7] "));
        assert_eq!(lua_syntax_error("A = \"\\q\"\nB = ,\n").as_deref(), Some("[1:7] invalid escape sequence near '\\q'"));
        for (text, at) in [
            ("A = ,\nB = \"\\q\"\n", "[1:"),
            ("X = { A = \"x\" B = \"C:\\G\" }", "[1:14] "),
            ("X = { A = , B = \"C:\\G\" }", "[1:"),
            ("A = {\n  B = 1,\n  C = 2\n  D = \"C:\\G\"\n}", "[4:2] "),
        ] {
            let e = lua_syntax_error(text).unwrap();
            assert!(e.starts_with(at) && !e.contains("escape"), "{e}");
        }
        // A syntax error's column counts UTF-16 units too.
        assert!(lua_syntax_error("A = \"\u{1F600}\" )").unwrap().starts_with("[1:9] "));
        // Text that does not load is code only when it says `function`.
        assert!(!lua_holds_code("return { Path = \"C:\\Games\" }\n"));
        assert!(lua_holds_code("local function f() return \"C:\\Games\" end\nreturn f\n"));
    }

    #[test]
    fn reads_line_breaks_as_lua_does() {
        // A `\z` skips every line break after it, Windows' too.
        for text in [
            "A = \"abc\\z\n\n  def\"\n",
            "A = \"abc\\z\r\n  def\"\r\nB = 'x\\z\r\n\r\n\t y'\r\n",
            "local C = { Path = \"C:\\\\Games\\z\r\n   \\\\HumanitZ\" }\r\nreturn C\r\n",
        ] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
            assert_eq!(lua_data_error(text), None, "{text}");
            assert!(!lua_holds_code(text), "{text}");
        }
        assert_eq!(
            lua_syntax_error("A = \"abc\\z\r\n  def\"\nB = \"\\q\"").as_deref(),
            Some("[3:7] invalid escape sequence near '\\q'")
        );
        // A `--` comment ends at a `\r` as well: what follows is read.
        assert_eq!(lua_data_error("-- note\rprint(\"x\")\r").as_deref(), Some("it holds code (CallStatement)"));
        assert!(lua_holds_code("-- note\rlocal function f() end\rreturn f\r"));
        assert_eq!(lua_syntax_error("-- note\rA = = 1\r").as_deref(), Some("[2:4] expected values to set to"));
        assert_eq!(lua_data_error("-- note\r\nA = 1 -- one\rB = 2\r"), None);
    }

    #[test]
    fn deep_nesting_fails_instead_of_crashing() {
        let deep = format!("return {}{}", "{".repeat(20000), "}".repeat(20000));
        assert!(lua_syntax_error(&deep).is_some());
        assert!(!lua_holds_code(&deep));
        // full_moon gives up past 64 levels; a function written as a value
        // is two.
        let limit = "exceeded allowed recursion depth";
        let tables = |n: usize| format!("A = {}{}", "{".repeat(n), "}".repeat(n));
        assert_eq!(lua_syntax_error(&tables(64)), None);
        assert!(lua_syntax_error(&tables(65)).unwrap().ends_with(limit));
        let brackets = |n: usize| format!("A = {}1{}", "(".repeat(n), ")".repeat(n));
        assert_eq!(lua_syntax_error(&brackets(63)), None);
        assert!(lua_syntax_error(&brackets(64)).unwrap().ends_with(limit));
        let blocks = |n: usize| format!("{}x = 1 {}", "do ".repeat(n), "end ".repeat(n));
        assert_eq!(lua_syntax_error(&blocks(63)), None);
        assert!(lua_syntax_error(&blocks(64)).unwrap().ends_with(limit));
        let functions = |n: usize| format!("A = {}1{}", "function() return ".repeat(n), " end".repeat(n));
        assert_eq!(lua_syntax_error(&functions(31)), None);
        assert!(lua_syntax_error(&functions(32)).unwrap().ends_with(limit));
        // full_moon nests a chain of `..` or `^`; the check reads one at any length.
        for op in ["..", "^"] {
            let chain = format!("A = {}1", format!("1 {op} ").repeat(20000));
            assert_eq!(lua_syntax_error(&chain), None, "{op}");
            assert_eq!(lua_data_error(&chain), None, "{op}");
        }
    }

    #[test]
    fn reads_empty_statements_as_lua_does() {
        for text in [
            "A = 1;;",
            ";A = 1",
            "A = 1; ;",
            ";",
            "do ; end",
            "if x then ; end",
            "repeat ; until x",
            "function f() ; end",
            "f();;g()",
            ";return 1",
            "A = function() ;; return ; end",
            "do ; return ; end ;",
            "A = 1;\n;\nB = 2;;",
        ] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
        }
        assert_eq!(lua_data_error("local C = { A = 1 };;\nreturn C;\n"), None);
        // A `;` is no field, and only one may follow a `return`.
        for (text, expected) in [
            ("A = {a;;b}", "[1:7] expected a field"),
            ("Config = { A = 1;; B = 2 }", "[1:17] expected a field"),
            ("do return 1;; end", "[1:12] expected `end` to close do block"),
            ("return;;", "[1:7] unexpected symbol ';' near '<eof>'"),
            ("return 1;;", "[1:9] unexpected symbol ';' near '<eof>'"),
            ("A = 1 ;= 2", "[1:7] unexpected token, this needs to be a statement"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
        // An error after an empty statement names its `;`, and is placed
        // after it, as luaparse read it.
        for (text, expected) in [
            ("A = 1;; [=x", "[1:6] '[' expected near ';'"),
            ("repeat\n;\n[=x", "[2:0] '[' expected near ';'"),
            ("while false do ;[= end", "[1:15] '[' expected near ';'"),
            ("if x then\n  ;\n  @\nend", "[3:3] unexpected symbol '@' near ';'"),
            ("if ;;é", "[1:3] expected condition after `if`"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn reads_break_as_lua_does() {
        // Anywhere in a loop's block.
        for text in [
            "while true do break print(1) end",
            "while x do break break end",
            "while x do break;; end",
            "repeat break x = 1 until x",
            "while x do break return end",
            "for k in pairs(t) do break; break; end",
            "while x do y = z break (f).x = 1 end",
            "for i = 1, 2 do if i then break end end",
        ] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
            assert!(lua_holds_code(text), "{text}");
        }
        // Outside a loop, luaparse stopped at the token after it.
        for (text, expected) in [
            ("break", "[1:5] no loop to break near '<eof>'"),
            ("break x = 1", "[1:6] no loop to break near 'x'"),
            ("do break end", "[1:9] no loop to break near 'end'"),
            ("while x do end break", "[1:20] no loop to break near '<eof>'"),
            ("function f() break end", "[1:19] no loop to break near 'end'"),
            ("while x do local f = function() break end end", "[1:38] no loop to break near 'end'"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
        // In a loop, an error after it names the whole `break`.
        for (text, expected) in [
            ("while x do y = 1 break @ end", "[1:24] unexpected symbol '@' near 'break'"),
            ("while x do y = 1 break [=x end", "[1:17] '[' expected near 'break'"),
            ("while x do break [=x end", "[1:11] '[' expected near 'break'"),
            ("for i = 1, 10 do\n  break\n  [=x\nend", "[2:2] '[' expected near 'break'"),
            ("for i = 1, 3 do if i == 2 then break[= end end", "[1:31] '[' expected near 'break'"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn refuses_a_statement_after_the_files_return() {
        for text in ["return f \"x\"", "return 1 -- one\n", "return { A = 1 };\n", "x = 1 return x .. \"y\""] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
        }
        for (text, expected) in [
            ("return return", "[1:7] unexpected keyword 'return' near '<eof>'"),
            ("return 1 return 2", "[1:9] unexpected keyword 'return' near '2'"),
            ("x = 1 return 1 return 2", "[1:15] unexpected keyword 'return' near '2'"),
            ("return 1 x = 2", "[1:9] unexpected identifier 'x' near '='"),
            ("return x y", "[1:9] unexpected identifier 'y' near '<eof>'"),
            ("return 1 end", "[1:9] unexpected keyword 'end' near '<eof>'"),
            ("return { A = 1 } (", "[1:17] unexpected symbol '(' near '<eof>'"),
            ("return 1 \"x\"", "[1:9] unexpected string '\"x\"' near '<eof>'"),
            ("return x;;", "[1:9] unexpected symbol ';' near '<eof>'"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn refuses_what_lua_and_luaparse_refuse() {
        for text in [
            "(a).b = 1",
            "(a)[1] = 2",
            "local x <const> = 1",
            "local x <close> = nil",
            "A = ...",
            "function f(a, ...) local t = {...} return #t end",
            "f(function(...) return ... end, ...)",
            "x = 1\n(a).b = 1",
            "(f)(1)",
            "local t = {}\n(f)(1)",
            "x = \"a\"\n(f).y = 1",
            // A string or table a call takes: the `(` calls on.
            "local s = f \"a\"\n(g)(1)",
            "local t = f {}\n(g)(1)",
            // Lua reads these hexadecimal numbers (luaparse refused every
            // `0x.`), and stops reading the number at a space.
            "A = 0x.8",
            "A = 0x.e",
            "A = 0x.8p1",
            "A = 0x.8p1 .. x",
            // Lua refuses it as malformed; luaparse read `0x1` and `g = 1`.
            "A = 0x1g = 1",
        ] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
        }
        for (text, expected) in [
            ("(a) = 1", "[1:4] unexpected symbol '=' near '1'"),
            ("(a), b = 1, 2", "[1:3] unexpected symbol ',' near 'b'"),
            ("((a)) = 1", "[1:6] unexpected symbol '=' near '1'"),
            ("a, (b) = 1, 2", "[1:7] unexpected symbol '=' near '1'"),
            ("(f()) = 1", "[1:6] unexpected symbol '=' near '1'"),
            ("(a)\n= 1", "[2:0] unexpected symbol '=' near '1'"),
            // Brackets whose `)` full_moon made up are no target: the error is
            // in what they hold.
            ("(x < = 1)", "[1:5] expected expression after binary operator"),
            ("(a and = 1)", "[1:7] expected expression after binary operator"),
            ("({ [1] = = 2 })", "[1:9] expected an expression after `=`"),
            ("local t = {}\n(t.a + = 1)", "[2:7] expected expression after binary operator"),
            ("local x <foo> = 1", "[1:8] unexpected symbol '<' near 'foo'"),
            // An attribute without its name or its `>`, refused at its `<`.
            ("local a <1> = 1", "[1:8] unexpected symbol '<' near '1'"),
            ("local a <const = 1", "[1:8] unexpected symbol '<' near 'const'"),
            ("local a <> = 1", "[1:8] unexpected symbol '<' near '>'"),
            ("local a\n<\n]\n= 1", "[2:0] unexpected symbol '<' near ']'"),
            ("local a <", "[1:8] unexpected symbol '<' near '<eof>'"),
            ("local a <const @", "[1:8] unexpected symbol '<' near 'const'"),
            ("local a <é> = 1", "[1:10] unexpected symbol 'é' near '<'"),
            ("function f() return ... end", "[1:20] cannot use '...' outside a vararg function near '...'"),
            (
                "function f(...) return function() return ... end end",
                "[1:41] cannot use '...' outside a vararg function near '...'",
            ),
            ("A = .5.3", "[1:6] malformed number near '.5.3'"),
            ("A = { .5.3 }", "[1:8] malformed number near '.5.3'"),
            ("A = 0x.", "[1:7] malformed number near '0x'"),
            ("A = 0x.p1", "[1:7] malformed number near '0x'"),
            // A `0x.` number that a letter, `_` or `.` runs into: Lua reads
            // that on into the number, which full_moon ends before it.
            ("A = 0x.ag = 1", "[1:7] malformed number near '0x'"),
            ("A = 0x.8p1x = 1", "[1:7] malformed number near '0x'"),
            ("local s = 0x.encode(modes)", "[1:13] malformed number near '0x'"),
            ("A = 0x.8p1..2", "[1:7] malformed number near '0x'"),
            ("A = 0X.a_ = 1", "[1:7] malformed number near '0X'"),
            // In a statement full_moon does not parse, and leaves out of the
            // tree: found in the tokens.
            ("function f() g(...[1]) end", "[1:15] cannot use '...' outside a vararg function near '...'"),
            ("function f()\n  if a or ... not b then end\nend", "[2:10] cannot use '...' outside a vararg function near '...'"),
            ("(a), b.c(1 2) = 1", "[1:3] unexpected symbol ',' near 'b'"),
            ("x = 1; (a), b.c(1 2) = 1", "[1:10] unexpected symbol ',' near 'b'"),
            ("function f() x = 1 end (a) = g(1 2)", "[1:27] unexpected symbol '=' near 'g'"),
            ("do end (a), b.c(1 2) = 1", "[1:10] unexpected symbol ',' near 'b'"),
            ("x = \"s\" (a), b.c(1 2) = 1", "[1:11] unexpected symbol ',' near 'b'"),
            ("x = [[s]] (a), b.c(1 2) = 1", "[1:13] unexpected symbol ',' near 'b'"),
            ("x = {} (a), b.c(1 2) = 1", "[1:10] unexpected symbol ',' near 'b'"),
            ("local function f() a, b[...], c.d(1 2) = 1 end", "[1:24] cannot use '...' outside a vararg function near '...'"),
            // A value in parentheses that is no statement's first target is
            // not looked for in the tokens: luaparse stopped at its `,`
            // ([1:6]).
            ("a, (b), c.d(1 2) = 1", "[1:14] expected `)` to close function call"),
            // No value goes where these `...`s are (a name or a target does):
            // full_moon's own error.
            ("function f() local a, ... = 1 end", "[1:22] trailing commas are not allowed"),
            ("function f() return a:... end", "[1:22] expected identifier after `:`"),
            ("function f() a, ... = 1 end", "[1:16] expected another variable"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
        // Lua refuses these and luaparse read them: a number with a decimal
        // point running into `..` (malformed to Lua), a leading `,`.
        for (text, expected) in [
            ("A = 1.5..x", "[1:7] malformed number near '1.5..x'"),
            ("A = .5..x", "[1:6] malformed number near '.5..x'"),
            ("A = 1...2", "[1:6] malformed number near '1...2'"),
            ("A = 0x1.8..2", "[1:9] malformed number near '0x1.8..2'"),
            ("return , x", "[1:7] unexpected symbol ',' near 'x'"),
            ("f(, x)", "[1:2] expected `)` to close function call"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn reports_what_luaparse_could_not_read_as_it_did() {
        for (text, expected) in [
            ("A = 1 @", "[1:7] unexpected symbol '@' near '1'"),
            ("A = 1 `", "[1:7] unexpected symbol '`' near '1'"),
            ("A = é", "[1:5] unexpected symbol 'é' near '='"),
            ("A = 1\u{a0}", "[1:6] unexpected symbol '\u{a0}' near '1'"),
            ("A = 0x", "[1:7] malformed number near '0x'"),
            ("A = 1e+", "[1:8] malformed number near '1e+'"),
            ("A = 0x1p", "[1:9] malformed number near '0x1p'"),
            // luaparse read `1.2` and stopped at `.3`.
            ("A = 1.2.3", "[1:7] malformed number near '1.2.3'"),
            ("A = [[", "[1:7] unfinished long string (starting at line 1) near '<eof>'"),
            ("A = [[\nx", "[2:2] unfinished long string (starting at line 1) near '<eof>'"),
            ("A = [==[\n\nx\n", "[4:2] unfinished long string (starting at line 1) near '<eof>'"),
            ("--[[ unfinished", "[1:16] unfinished long comment (starting at line 1) near '<eof>'"),
            ("--[[\n", "[2:1] unfinished long comment (starting at line 1) near '<eof>'"),
            ("A = 1\n--[=[ x", "[2:8] unfinished long comment (starting at line 2) near '<eof>'"),
            // A character full_moon could not read inside a call assigned to.
            ("A = 1\nB = 2\nC, f(é) = 3", "[3:6] unexpected symbol 'é' near '('"),
            ("a, b:c(é) = 1", "[1:8] unexpected symbol 'é' near '('"),
            // In a function written as a value after a `,`, where full_moon
            // reports the `,` as trailing.
            ("f(1, function()\n  local @ x = 1\nend)", "[2:9] unexpected symbol '@' near 'local'"),
            (
                "RegisterKeyBind(Key.F5, function()\n    if Config.Enabled ） then end\nend)",
                "[2:23] unexpected symbol '）' near 'Enabled'",
            ),
            ("f(1, function()\n  if x @ then end\nend)", "[2:8] unexpected symbol '@' near 'x'"),
            ("local a, b = 1, function()\n  local @ x = 1\nend", "[2:9] unexpected symbol '@' near 'local'"),
            ("return 1, function()\n  local @ x = 1\nend", "[2:9] unexpected symbol '@' near 'local'"),
            ("obj:m(1, function()\n  local @ x = 1\nend)", "[2:9] unexpected symbol '@' near 'local'"),
            ("A = { 1, function()\n  local @ x = 1\nend }", "[2:9] unexpected symbol '@' near 'local'"),
            // A `,` among names that no name follows is trailing.
            ("local a, (b) @", "[1:9] trailing commas are not allowed"),
            ("for k, {\n v in t do @ end", "[1:7] trailing commas are not allowed"),
            ("local a <const>, (b) @", "[1:17] trailing commas are not allowed"),
            // A `[=` that opens no long string, placed at the token before it.
            ("A = [=x]", "[1:2] '[' expected near '='"),
            ("A = {\n  [=1] = 2\n}", "[1:4] '[' expected near '{'"),
            ("A = t\n\n[=x]", "[1:4] '[' expected near 't'"),
            ("A = [=[ok]=] .. [=x", "[1:13] '[' expected near '..'"),
            // A `[=` that is the first token, placed at its `[`.
            ("[=", "[1:0] '[' expected near '['"),
            ("\n[=x", "[2:0] '[' expected near '['"),
            ("-- c\n  [=x", "[2:2] '[' expected near '['"),
            ("#!lua\n[=x", "[2:0] '[' expected near '['"),
            // After a first line that starts with "#!", which luaparse blanked
            // up to a line break, U+2028 or U+2029, and then could not read
            // the last two.
            ("#!x\u{2029}A = 1", "[1:4] unexpected symbol '\u{2029}' near '<eof>'"),
            ("#!x\u{2028}\nA = 1", "[1:4] unexpected symbol '\u{2028}' near '<eof>'"),
            ("#!\u{2028}", "[1:3] unexpected symbol '\u{2028}' near '<eof>'"),
            ("#!x\n--[[abc", "[2:8] unfinished long comment (starting at line 2) near '<eof>'"),
            ("#!/usr/bin/lua\n--[[ unfinished", "[2:16] unfinished long comment (starting at line 2) near '<eof>'"),
            ("#!x\r--[[abc", "[2:8] unfinished long comment (starting at line 2) near '<eof>'"),
            ("#!x\n[[abc", "[2:6] unfinished long string (starting at line 2) near '<eof>'"),
            ("#!x\n1e", "[2:3] malformed number near '1e'"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
        assert!(lua_syntax_error("#!x\n@ A = 1").unwrap().starts_with("[2:1] unexpected symbol '@'"));
        // A vertical tab and a form feed are whitespace, a backtick in a
        // string is text, and an index may be a long string.
        for text in ["A\u{b}=\u{c}1", "A = \"`\"", "A = t[ [=[x]=] ]", "#!x\nA = 1", "#!x", "#!x --[[\nA = 1"] {
            assert_eq!(lua_syntax_error(text), None, "{text}");
        }
    }

    #[test]
    fn a_check_that_panics_fails_the_text() {
        assert_eq!(on_big_stack(0, || -> u8 { panic!("boom") }), Err("the Lua check failed: boom".into()));
        assert_eq!(on_big_stack(0, || -> u8 { panic!("boom {}", 2) }), Err("the Lua check failed: boom 2".into()));
        assert_eq!(on_big_stack(0, || 7u8), Ok(7));
    }

    #[test]
    fn places_a_syntax_error_where_luaparse_stopped() {
        for (text, expected) in [
            ("A = ,", "[1:4] expected values to set to"),
            ("f(1 2)", "[1:4] expected `)` to close function call"),
            ("A = f(1, (2 3))", "[1:12] expected `)` after expression"),
            ("A = { 1, 2 3 }", "[1:11] expected `}` after last field"),
            ("for i = 1, 2, 3 4 do end", "[1:16] expected `do` after step expression"),
            ("A = function x() end", "[1:13] expected a function body"),
            ("A = { function f() end }", "[1:15] expected a function body"),
            ("x = 1 function f x() end", "[1:17] expected a function body"),
            ("local function f.x() end", "[1:16] expected a function body"),
            ("function a.b:c.d() end", "[1:14] expected a function body"),
            // A call assigned to: luaparse read the whole call and stopped at
            // the token after it.
            ("a, b.c(1, 2) = 1", "[1:13] can't assign to the result of a call"),
            ("a, f{x = 1}\n= 2", "[2:0] can't assign to the result of a call"),
            ("a, b.c(\n1\n)\n= 1", "[4:0] can't assign to the result of a call"),
            ("a, f(g(1)) = 1", "[1:11] can't assign to the result of a call"),
            ("a, f(1)(2) = 3", "[1:11] can't assign to the result of a call"),
            ("a, f() = 1", "[1:7] can't assign to the result of a call"),
            ("a, f(1), b = 1", "[1:7] can't assign to the result of a call"),
            ("a, f(1)) = 1", "[1:7] can't assign to the result of a call"),
            // A call without its `)`: luaparse stopped at the token after the
            // arguments it read, in a list of targets too.
            ("f(1 = 2", "[1:4] expected `)` to close function call"),
            ("A = f(1 = 2", "[1:8] expected `)` to close function call"),
            ("a, b.c(1 2) = 3", "[1:9] expected `)` to close function call"),
            ("a, f(1 = 2", "[1:7] expected `)` to close function call"),
            ("x, y(1\n2) = 3", "[2:0] expected `)` to close function call"),
            ("a, f( = 1", "[1:6] expected `)` to close function call"),
            ("a, f(1 } = 1", "[1:7] expected `)` to close function call"),
            ("a, f(g(1) } = 1", "[1:10] expected `)` to close function call"),
            ("a, f({1,} 2) = 3", "[1:10] expected `)` to close function call"),
            ("a, f(g(1 2) = 3", "[1:9] expected `)` to close function call"),
            ("a, f(1, 2 [=x", "[1:8] '[' expected near '2'"),
            // A field missing after a table's last `,` or `;`, the table in
            // another one.
            ("return {\n  a = {\n    b = 1,\n  },\n", "[5:0] expected a field"),
            ("A = {\n  B = {\n    C = 1,\n  },\n  = 2,\n}", "[5:2] expected a field"),
            ("Config = {\n  Keys = { Key.F5, Key.F6, },\n", "[3:0] expected a field"),
            ("A = { x = {1,}, , }", "[1:16] expected a field"),
            ("A = { x = { y = { 1; }; }; ; }", "[1:27] expected a field"),
            ("A = { f{1,}, , }", "[1:13] expected a field"),
            // A part missing after brackets a statement starts with.
            ("(a)., b = 1", "[1:4] expected identifier after `.`"),
            ("x, (a):, b = 1", "[1:7] expected identifier after `:`"),
        ] {
            assert_eq!(lua_syntax_error(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn holds_code() {
        for (text, expected) in [
            ("local M = {}\nfunction M.run() end\nreturn M\n", true),
            ("local json = require(\"json\")\nreturn {}\n", true),
            ("print \"hi\"\n", true),
            ("local t = {}\nfor i = 1, 3 do t[i] = i end\nreturn t\n", true),
            ("local t = {}\nif t then t.a = 1 end\nreturn t\n", true),
            ("local x <const> = 1\nlocal function f() return x end\nreturn f\n", true),
            (
                "local Config = { Radius = 500, Names = { \"a\" }, Key = Key.F5 }\nConfig.Mode = Modes.Fast\nreturn Config\n",
                false,
            ),
            ("return { Radius = \n", false),
            ("", false),
        ] {
            assert_eq!(lua_holds_code(text), expected, "{text}");
        }
    }

    #[test]
    fn data_only() {
        assert_eq!(lua_data_error("local C = { A = 1, B = { \"x\" }, K = Key.F5 }\nC.M = -1\nreturn C\n"), None);
        assert_eq!(lua_data_error("A = 1\nB = A + 2\nreturn { A, B }\n"), None);
        assert_eq!(
            lua_data_error("return { Mode = Modes.Fast }\n").as_deref(),
            Some("it reads \"Modes\", which the file does not define")
        );
        assert_eq!(lua_data_error("package.path = \"x\"\n").as_deref(), Some("it reads \"package\", which the file does not define"));
        assert_eq!(lua_data_error("print = 1\n").as_deref(), Some("it assigns to \"print\""));
        assert_eq!(lua_data_error("Key.F5 = 1\n").as_deref(), Some("it assigns into \"Key\""));
        assert_eq!(lua_data_error("A = f()\n").as_deref(), Some("it holds code (CallExpression)"));
        assert_eq!(lua_data_error("A = f\"x\"\n").as_deref(), Some("it holds code (StringCallExpression)"));
        assert_eq!(lua_data_error("A = function() end\n").as_deref(), Some("it holds code (FunctionDeclaration)"));
        assert_eq!(lua_data_error("print(1)\n").as_deref(), Some("it holds code (CallStatement)"));
        assert_eq!(lua_data_error("local t = {}\nt[x] = 1\n").as_deref(), Some("it reads \"x\", which the file does not define"));
        assert!(lua_data_error("X = ,").unwrap().starts_with('['));
    }

    #[test]
    fn saveable_rules() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.lua");
        let ps = p.to_string_lossy().into_owned();
        assert!(assert_lua_config_saveable(&ps, "config.ini", "X = ,").is_ok());
        let e = assert_lua_config_saveable(&ps, "config.lua", "X = ,").unwrap_err();
        assert!(e.message.starts_with("Lua syntax error in config.lua: ["), "{}", e.message);
        std::fs::write(&p, VALID).unwrap();
        let e = assert_lua_config_saveable(&ps, "Scripts/lib/Config.LUA", "X = ,").unwrap_err();
        assert!(e.message.starts_with("Lua syntax error in Scripts/lib/Config.LUA: "));
        std::fs::write(&p, "X = ,").unwrap();
        assert!(assert_lua_config_saveable(&ps, "config.lua", "Y = ,").is_ok());
        // A string Lua would not load is refused like any other error.
        std::fs::write(&p, VALID).unwrap();
        let e = assert_lua_config_saveable(&ps, "config.lua", "Paths = { \"C:\\Games\" }\n").unwrap_err();
        assert_eq!(e.message, "Lua syntax error in config.lua: [1:15] invalid escape sequence near '\\G'");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_on_disk_that_cannot_be_read_fails_as_node_s_read_did() {
        let d = tempfile::tempdir().unwrap();
        let folder = d.path().join("config.lua");
        std::fs::create_dir(&folder).unwrap();
        let e = assert_lua_config_saveable(&folder.to_string_lossy(), "config.lua", "X = ,").unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (Some("EISDIR"), "EISDIR: illegal operation on a directory, read"));
    }
}
