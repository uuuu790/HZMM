//! utils/bbcode.ts — BBCode + HTML → sanitized HTML for Nexus Mods
//! descriptions.
//!
//! Nexus returns a description as raw BBCode mixed with HTML the author
//! pasted (`<div style="text-align:center">`, `<font color="red">`, tables).
//! 1. Decode the HTML entities Nexus's editor added, then turn BBCode tags
//!    into HTML, leaving existing HTML alone.
//! 2. Newlines → `<br>`; a typed row of `*****` becomes a line, a big line of
//!    its own a heading, code in a sentence stays in it; no `<br>` hugs a
//!    block tag.
//! 3. Sanitize the whole thing (html_sanitize, standing in for DOMPurify).
//!
//! Every step goes through the text once, so a long page takes no longer than
//! its length asks for: hence [`replace_pairs`] and the loops where one pattern
//! would do.
//!
//! The page is set to be read, not to look like nexusmods.com (1.x did): an
//! author's size and colour go out as `--size` and `--color`, and the styles
//! (`.nexus-description`) say what they look like in either theme.

use super::html_sanitize;
use super::jsre::{Caps, Re};
use crate::js;

const MAX_NEST_DEPTH: usize = 20;

/// Only http(s) and mailto for BBCode-produced links; a bare domain gets
/// https://. The sanitizer checks HTML-sourced links the same way.
pub(crate) fn safe_url(url: &str) -> String {
    if url.is_empty() {
        return "#".into();
    }
    let trimmed = js::trim(url);
    if re!(r"^(https?:|mailto:)", "i").test(trimmed) {
        return trimmed.to_string();
    }
    if re!(r"^[a-z0-9.-]+\.[a-z]{2,}", "i").test(trimmed) {
        return format!("https://{trimmed}");
    }
    "#".into()
}

pub(crate) fn extract_youtube_id(raw: &str) -> Option<String> {
    let s = js::trim(raw);
    // No address is this long.
    if s.len() > 2000 {
        return None;
    }
    if let Some(m) = re!(r"(?:youtube\.com\/(?:watch\?(?:[^&]*&)*v=|embed\/|v\/)|youtu\.be\/)([a-zA-Z0-9_-]{11})").exec(s) {
        return Some(m.at(1).to_string());
    }
    re!(r"^[a-zA-Z0-9_-]{11}$").test(s).then(|| s.to_string())
}

/// `parseInt(s, 10)`; None where JS gives NaN.
fn parse_int10(s: &str) -> Option<f64> {
    let t = js::trim_start(s);
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits = &t[..t.bytes().take_while(u8::is_ascii_digit).count()];
    let v: f64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

/// [size=1..7] as a step the styles know; anything unreadable (or 0) is 4.
fn size_step(n: &str) -> u8 {
    parse_int10(n).filter(|v| *v != 0.0).unwrap_or(4.0).clamp(1.0, 7.0) as u8
}

/// A [color=…] token against a strict CSS-color allow-list before it reaches
/// the style attribute: hex, rgb()/hsl() with digits only, a number or
/// percentage, or a plain keyword.
fn is_safe_css_color(value: &str) -> bool {
    let c = js::trim(value);
    if c.is_empty() {
        return false;
    }
    re!(r"^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$", "i").test(c)
        || re!(r"^(?:rgb|hsl)a?\([0-9.,%\s/]+\)$", "i").test(c)
        || re!(r"^[0-9]+%?$").test(c)
        || re!(r"^[a-z]+$", "i").test(c)
}

/// The numeric entity starting at `units[i]`: `&#` and decimal digits, or
/// with `hex` `&#x` / `&#X` and hex digits, then `;`. Its value (None past
/// u64: out of range either way) and where it ends.
fn numeric_entity_at(units: &[u16], i: usize, hex: bool) -> Option<(Option<u64>, usize)> {
    let ascii = |k: usize| units.get(k).and_then(|u| u8::try_from(*u).ok()).filter(u8::is_ascii);
    if ascii(i) != Some(b'&') || ascii(i + 1) != Some(b'#') {
        return None;
    }
    let mut start = i + 2;
    if hex {
        if !matches!(ascii(start), Some(b'x' | b'X')) {
            return None;
        }
        start += 1;
    }
    let radix = if hex { 16 } else { 10 };
    let mut end = start;
    let mut value = Some(0u64);
    while let Some(d) = ascii(end).and_then(|b| char::from(b).to_digit(radix)) {
        value = value.and_then(|v| v.checked_mul(u64::from(radix))?.checked_add(u64::from(d)));
        end += 1;
    }
    (end > start && ascii(end) == Some(b';')).then_some((value, end + 1))
}

/// `s.replace(/&#(\d+);/g, …)` (or the hex form) over a string's UTF-16
/// units, with String.fromCodePoint for each entity, or the entity's own text
/// for a code point that doesn't exist (a bogus `&#9999999999;` must not
/// break the render). An entity for half of a surrogate pair gives that half
/// alone, as it did in the JS string, so the two halves written as two
/// entities make their character again.
fn decode_numeric_entities(units: &[u16], hex: bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        match numeric_entity_at(units, i, hex) {
            Some((code, end)) => {
                match code.and_then(|c| u32::try_from(c).ok()).filter(|c| (1..=0x10FFFF).contains(c)) {
                    Some(c) => match char::from_u32(c) {
                        Some(ch) => out.extend_from_slice(ch.encode_utf16(&mut [0; 2])),
                        // A surrogate code point: one unit.
                        None => out.push(c as u16),
                    },
                    None => out.extend_from_slice(&units[i..end]),
                }
                i = end;
            }
            None => {
                out.push(units[i]);
                i += 1;
            }
        }
    }
    out
}

/// Nexus's editor HTML-encodes what the author typed (its site decodes at
/// render time), so `&lt;br /&gt;` and `&#92;` arrive encoded. `&amp;` goes
/// last so a double-encoded `&amp;lt;` stays `&lt;`. The decimal entities go
/// before the hex ones, so `&#38;#x41;` is `A`; a surrogate half no entity
/// pairs up shows as U+FFFD, as it would on the page.
pub(crate) fn decode_html_entities(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let s = re!(r"&lt;", "i").replace_all(s, "<");
    let s = re!(r"&gt;", "i").replace_all(&s, ">");
    let s = re!(r"&quot;", "i").replace_all(&s, "\"");
    let s = re!(r"&apos;", "i").replace_all(&s, "'");
    let s = re!(r"&nbsp;", "i").replace_all(&s, "\u{a0}");
    let units: Vec<u16> = s.encode_utf16().collect();
    let units = decode_numeric_entities(&decode_numeric_entities(&units, false), true);
    re!(r"&amp;", "i").replace_all(&String::from_utf16_lossy(&units), "&")
}

/// `s` up to its last `]`, which every opening tag ends with, and the rest.
fn split_after_tags(s: &str) -> (&str, &str) {
    s.split_at(s.rfind(']').map_or(0, |i| i + 1))
}

/// `s.replace(/<open>([\s\S]*?)<close>/gi, …)`: `with` gets the opening tag
/// and what lies between it and the next closing one.
fn replace_pairs(s: &str, open: &Re, close: &str, with: impl Fn(&Caps, &str) -> String) -> String {
    let (tags, _) = split_after_tags(s);
    let mut out = String::with_capacity(s.len());
    let mut from = 0;
    while let Some(c) = open.exec_from(tags, from) {
        let rest = &s[c.end()..];
        // One that is never closed: nor is any after it.
        let Some(len) = rest.as_bytes().windows(close.len()).position(|w| w.eq_ignore_ascii_case(close.as_bytes())) else {
            break;
        };
        out.push_str(&s[from..c.start()]);
        out.push_str(&with(&c, &rest[..len]));
        from = c.end() + len + close.len();
    }
    out.push_str(&s[from..]);
    out
}

/// The simple paired tags.
fn wrap(s: &str, open: &Re, close: &str, before: &str, after: &str) -> String {
    replace_pairs(s, open, close, |_, body| format!("{before}{body}{after}"))
}

fn img(url: &str) -> String {
    let u = safe_url(url);
    if u == "#" {
        String::new()
    } else {
        format!("<img src=\"{u}\" alt=\"\" loading=\"lazy\">")
    }
}

/// Without the blank space and line breaks around it.
fn trim_breaks(html: &str) -> &str {
    let mut html = js::trim(html);
    while let Some(c) = re!(r"^<br\s*\/?>", "i").exec(html) {
        html = js::trim_start(&html[c.end()..]);
    }
    while let Some(at) = html.rfind('<').filter(|&at| re!(r"^<br\s*\/?>$", "i").test(&html[at..])) {
        html = js::trim_end(&html[..at]);
    }
    html
}

/// `html.replace(/(?:<br>\s*)+$/, '')`.
fn without_end_breaks(mut html: &str) -> &str {
    while let Some(rest) = js::trim_end(html).strip_suffix("<br>") {
        html = rest;
    }
    html
}

/// What lies between the `[*]`s. Nexus's editor breaks the line after the
/// `[list]`, and nothing but a line break is no item (1.x began every list
/// with an empty one).
fn list_items(body: &str) -> String {
    body.split("[*]").map(trim_breaks).filter(|i| !i.is_empty()).map(|i| format!("<li>{i}</li>")).collect()
}

/// The tags a line of text ends at.
const BLOCKS: &[&str] = &[
    "article", "blockquote", "br", "center", "details", "div", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "li",
    "ol", "p", "pre", "section", "summary", "table", "tbody", "td", "th", "thead", "tr", "ul",
];

/// A piece of HTML: a tag (its name in lower case, whether it closes) or the
/// text up to the next one. As in HTML a `<` begins a tag only before a
/// letter, or before a `/` and a letter: a typed `<-----` is text.
struct Piece<'t> {
    source: &'t str,
    tag: Option<(String, bool)>,
}

fn pieces(html: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut from = 0;
    for c in re!(r"<(\/?)([a-z][a-z0-9]*)(?![a-z0-9])[^<>]*>", "i").find_all(html) {
        if from < c.start() {
            out.push(Piece { source: &html[from..c.start()], tag: None });
        }
        out.push(Piece { source: &html[c.start()..c.end()], tag: Some((c.at(2).to_lowercase(), !c.at(1).is_empty())) });
        from = c.end();
    }
    if from < html.len() {
        out.push(Piece { source: &html[from..], tag: None });
    }
    out
}

/// A row an author typed as a divider: `*****`, `─────`, the top or bottom of
/// a drawn box.
fn is_divider(text: &str) -> bool {
    const ROW: &str = "*_-‐‑‒–—―─━═=~#+•▬▁▔¯‾┄┅┈┉╌╍╔╗╚╝╭╮╰╯┌┐└┘";
    let mut drawn = 0;
    text.chars().all(|c| js::is_js_whitespace(c) || (ROW.contains(c) && { drawn += 1; true })) && drawn >= 8
}

/// One line's pieces: a divider becomes `<hr>`; a line all of it big ([size]
/// 5 and up, or a bold 4) becomes a heading, whose size the styles know.
fn push_line(line: &[Piece], out: &mut String) {
    // The open tags, innermost last: whether each sets a size, and the size
    // and weight of the text in it. Whether a tag closes what is open decides
    // if the line stands on its own.
    struct Open<'t> {
        name: &'t str,
        sets_size: bool,
        size: u8,
        bold: bool,
    }
    let mut open: Vec<Open> = Vec::new();
    let mut whole = true;
    let mut text = String::new();
    let (mut biggest, mut all_big) = (0, true);
    // Which pieces set a size (they go when the line becomes a heading).
    let mut sizes = vec![false; line.len()];
    for (i, piece) in line.iter().enumerate() {
        match &piece.tag {
            None => {
                text.push_str(piece.source);
                if js::trim(piece.source).is_empty() {
                    continue;
                }
                let (size, bold) = open.last().map_or((0, false), |o| (o.size, o.bold));
                all_big &= size >= 5 || (size == 4 && bold);
                biggest = biggest.max(size);
            }
            // A picture is no text: neither a divider nor a heading.
            Some((name, _)) if name == "img" => whole = false,
            Some((name, false)) => {
                let size = piece.source.strip_prefix("<span style=\"--size:").and_then(|s| s.chars().next()?.to_digit(10));
                sizes[i] = size.is_some();
                let (outer_size, outer_bold) = open.last().map_or((0, false), |o| (o.size, o.bold));
                open.push(Open {
                    name,
                    sets_size: size.is_some(),
                    size: size.map_or(outer_size, |s| s as u8),
                    bold: outer_bold || matches!(name.as_str(), "strong" | "b"),
                });
            }
            Some((name, true)) => match open.pop() {
                Some(opened) if opened.name == name.as_str() => sizes[i] = opened.sets_size,
                _ => whole = false,
            },
        }
    }
    let whole = whole && open.is_empty();
    let text = js::trim(&text);
    if is_divider(text) {
        // Tags that reach past the line stay.
        let mut drawn = false;
        for piece in line {
            if piece.tag.is_some() {
                if !whole {
                    out.push_str(piece.source);
                }
            } else if !drawn && !js::trim(piece.source).is_empty() {
                drawn = true;
                out.push_str("<hr>");
            }
        }
        return;
    }
    let heading = (whole && all_big && !text.is_empty() && text.chars().count() <= 100).then_some(match biggest {
        4 => "h4",
        5 => "h3",
        _ => "h2",
    });
    if let Some(tag) = heading {
        out.push_str(&format!("<{tag}>"));
    }
    for (piece, is_size) in line.iter().zip(sizes) {
        if heading.is_none() || !is_size {
            out.push_str(piece.source);
        }
    }
    if let Some(tag) = heading {
        out.push_str(&format!("</{tag}>"));
    }
}

/// A [code] of one line that is part of a sentence goes back into it: Nexus's
/// editor puts every code on a line of its own, which cuts a sentence around
/// each file it names. One after a colon, or alone, stays a block.
fn code_in_line(html: &str) -> String {
    const OPENING: &str = "(（[「『“‘";
    const CLOSING: &str = ".,:;!?)）]。，：；、！？」』”’…";
    let all = pieces(html);
    let mut shown: Vec<&str> = all.iter().map(|p| p.source).collect();
    let is = |i: usize, name: &str, closes: bool| all.get(i).and_then(|p| p.tag.as_ref()).is_some_and(|t| t.0 == name && t.1 == closes);
    let is_block = |i: usize| all[i].tag.as_ref().is_some_and(|(name, _)| BLOCKS.contains(&name.as_str()));
    let mut i = 0;
    while i < all.len() {
        if !is(i, "pre", false) {
            i += 1;
            continue;
        }
        // Never closed: the rest stays as it is.
        let Some(close) = (i..all.len()).find(|&j| is(j, "pre", true)) else { break };
        let open = std::mem::replace(&mut i, close + 1);
        if !is(open + 1, "code", false) || (open + 1..close).any(is_block) {
            continue;
        }
        // The last letter before it, and the line breaks between the two.
        let (mut before, mut apart, mut breaks) = (None, false, Vec::new());
        for j in (0..open).rev() {
            if is(j, "br", false) {
                breaks.push(j);
            } else if is_block(j) {
                break;
            } else if all[j].tag.is_none() {
                before = js::trim(all[j].source).chars().last();
                apart |= all[j].source.ends_with(js::is_js_whitespace);
                if before.is_some() {
                    break;
                }
            }
        }
        // The rest of its line.
        let rest: String = all[close + 1..].iter().take_while(|p| !p.tag.as_ref().is_some_and(|(name, _)| BLOCKS.contains(&name.as_str()))).filter(|p| p.tag.is_none()).map(|p| p.source).collect();
        let rest = if js::trim(&rest).is_empty() { "" } else { rest.as_str() };
        let next = rest.chars().next();
        let spaced = next.is_some_and(|c| js::is_js_whitespace(c) || CLOSING.contains(c));
        let goes_on = spaced || next.is_some_and(char::is_lowercase);
        let starts_anew = next.is_some_and(|c| c.is_alphanumeric() && !c.is_lowercase());
        // `x = 30` → 10 seconds: one of several such rows.
        let row = js::trim(rest).starts_with(['→', '=', '-', '–']) || (next.is_some_and(js::is_js_whitespace) && js::trim(rest).starts_with('—'));
        let mid_sentence = before.is_some_and(|c| c.is_alphanumeric() || OPENING.contains(c) || ",，、—&+/\"'".contains(c));
        let joins = !breaks.is_empty() && mid_sentence && !row && (goes_on || (breaks.len() == 1 && !starts_anew));
        if !(joins || goes_on || (breaks.is_empty() && before.is_some())) {
            continue;
        }
        shown[open] = "";
        shown[close] = if next.is_some_and(char::is_lowercase) || (joins && next.is_some() && !spaced) { " " } else { "" };
        if joins {
            for j in breaks {
                shown[j] = "";
            }
            if !apart && !before.is_some_and(|c| OPENING.contains(c)) {
                shown[open] = " ";
            }
        }
    }
    shown.concat()
}

/// Every line outside code through push_line.
fn tidy_lines(html: &str) -> String {
    let all = pieces(html);
    let mut out = String::with_capacity(html.len());
    let (mut from, mut code) = (0, 0usize);
    for (i, piece) in all.iter().enumerate() {
        let Some((name, closes)) = piece.tag.as_ref().filter(|(name, _)| BLOCKS.contains(&name.as_str())) else { continue };
        if code == 0 {
            push_line(&all[from..i], &mut out);
        } else {
            out.extend(all[from..i].iter().map(|p| p.source));
        }
        out.push_str(piece.source);
        from = i + 1;
        if name == "pre" {
            code = if *closes { code.saturating_sub(1) } else { code + 1 };
        }
    }
    push_line(&all[from..], &mut out);
    out
}

pub(crate) fn bbcode_to_raw_html(input: &str) -> String {
    let mut s = decode_html_entities(input);
    // Nexus sends every line break as a newline and a <br />. Together they
    // are one (1.x made two of them: a blank line after every line).
    s = re!(r"\r?\n<br\s*\/?>", "i").replace_all(&s, "\n");

    // Self-closing / standalone BBCode.
    s = re!(r"\[br\]", "i").replace_all(&s, "<br>");
    s = re!(r"\[hr\]", "i").replace_all(&s, "<hr>");
    s = re!(r"\[line\]", "i").replace_all(&s, "<hr>");

    for _ in 0..MAX_NEST_DEPTH {
        let before = s.clone();

        // Simple paired tags.
        s = wrap(&s, re!(r"\[b\]", "i"), "[/b]", "<strong>", "</strong>");
        s = wrap(&s, re!(r"\[i\]", "i"), "[/i]", "<em>", "</em>");
        s = wrap(&s, re!(r"\[u\]", "i"), "[/u]", "<u>", "</u>");
        s = wrap(&s, re!(r"\[s\]", "i"), "[/s]", "<del>", "</del>");
        s = wrap(&s, re!(r"\[center\]", "i"), "[/center]", "<div style=\"text-align:center\">", "</div>");
        s = wrap(&s, re!(r"\[right\]", "i"), "[/right]", "<div style=\"text-align:right\">", "</div>");
        s = wrap(&s, re!(r"\[left\]", "i"), "[/left]", "<div style=\"text-align:left\">", "</div>");
        s = wrap(&s, re!(r"\[heading\]", "i"), "[/heading]", "<h3>", "</h3>");
        s = wrap(&s, re!(r"\[h1\]", "i"), "[/h1]", "<h2>", "</h2>");
        s = wrap(&s, re!(r"\[h2\]", "i"), "[/h2]", "<h3>", "</h3>");
        s = wrap(&s, re!(r"\[h3\]", "i"), "[/h3]", "<h4>", "</h4>");
        s = wrap(&s, re!(r"\[quote(?:=[^\]]*)?\]", "i"), "[/quote]", "<blockquote>", "</blockquote>");
        s = wrap(&s, re!(r"\[code\]", "i"), "[/code]", "<pre><code>", "</code></pre>");
        s = wrap(&s, re!(r"\[pre\]", "i"), "[/pre]", "<pre>", "</pre>");
        s = replace_pairs(&s, re!(r"\[spoiler(?:=([^\]]+))?\]", "i"), "[/spoiler]", |c, body| {
            let label = c.get(1).filter(|l| !l.is_empty()).unwrap_or("Spoiler");
            format!("<details><summary>{label}</summary>{body}</details>")
        });

        s = replace_pairs(&s, re!(r"\[color=([#a-z0-9()\s,%.-]+)\]", "i"), "[/color]", |c, body| {
            if is_safe_css_color(c.at(1)) {
                format!("<span style=\"--color:{}\">{body}</span>", js::trim(c.at(1)))
            } else {
                body.to_string()
            }
        });

        s = replace_pairs(&s, re!(r"\[size=(\d+)\]", "i"), "[/size]", |c, body| {
            format!("<span style=\"--size:{}\">{body}</span>", size_step(c.at(1)))
        });

        s = replace_pairs(&s, re!(r#"\[font=([a-z0-9\s,'"-]+)\]"#, "i"), "[/font]", |c, body| {
            format!("<span style=\"font-family:{}\">{body}</span>", js::trim(c.at(1)))
        });

        s = replace_pairs(&s, re!(r"\[url=([^\]]+)\]", "i"), "[/url]", |c, body| {
            format!("<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{body}</a>", safe_url(c.at(1)))
        });

        s = replace_pairs(&s, re!(r"\[url\]", "i"), "[/url]", |_, body| {
            format!("<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{body}</a>", safe_url(body))
        });

        // [email=addr]label[/email] links to addr; bare [email]addr[/email] to its text.
        s = replace_pairs(&s, re!(r"\[email(?:=([^\]]*))?\]", "i"), "[/email]", |c, text| {
            let addr = c.get(1).filter(|v| !v.is_empty()).unwrap_or(text);
            let addr: String = js::trim(addr).chars().filter(|ch| !matches!(ch, '"' | '<' | '>')).collect();
            format!("<a href=\"mailto:{addr}\">{text}</a>")
        });

        // [img=URL]...[/img] and a standalone [img=URL], the attribute form
        // Nexus authors use; then the bare [img]URL[/img].
        s = replace_pairs(&s, re!(r"\[img=([^\]]+)\]", "i"), "[/img]", |c, _| img(c.at(1)));
        let (tags, rest) = split_after_tags(&s);
        s = re!(r"\[img=([^\]]+)\]", "i").replace_all_with(tags, |c| img(c.at(1))) + rest;
        s = replace_pairs(&s, re!(r"\[img(?:\s[^\]]*)?\]", "i"), "[/img]", |_, body| img(body));

        // No embedded frames: [youtube] becomes a plain link.
        s = replace_pairs(&s, re!(r"\[youtube\]", "i"), "[/youtube]", |_, body| match extract_youtube_id(body) {
            Some(id) => {
                let url = format!("https://www.youtube.com/watch?v={id}");
                format!("<a href=\"{url}\" target=\"_blank\" rel=\"noopener noreferrer\">▶ YouTube: {url}</a>")
            }
            None => String::new(),
        });

        // [table] of [tr], [th] and [td], the editor's line breaks between
        // them left out (1.x showed these tags as text).
        s = replace_pairs(&s, re!(r"\[table\]", "i"), "[/table]", |_, body| {
            let (mut rows, mut from) = (String::from("<table>"), 0);
            for tag in re!(r"\[(\/?t[rhd])\]", "i").find_all(body) {
                rows.push_str(trim_breaks(&body[from..tag.start()]));
                rows.push_str(&format!("<{}>", tag.at(1).to_lowercase()));
                from = tag.end();
            }
            rows + trim_breaks(&body[from..]) + "</table>"
        });

        // Redundant [/*] item closers.
        s = re!(r"\[\/\*\]", "i").replace_all(&s, "");

        // Innermost list first: a body may not hold another [list] opener, so
        // a nested list becomes HTML before its parent splits on [*].
        s = re!(r"\[list(=1)?\]((?:(?!\[list[\]=])[\s\S])*?)\[\/list\]", "i").replace_all_with(&s, |c| {
            let tag = if c.get(1).is_some_and(|o| !o.is_empty()) { "ol" } else { "ul" };
            format!("<{tag}>{}</{tag}>", list_items(c.at(2)))
        });

        if s == before {
            break;
        }
    }

    // Bare [*] items without a [list]: one run of [*]-led segments → one <ul>.
    // An item runs to the next [*], but not past a blank line or a
    // <br><br> paragraph break. After the loop: inside it, this would wrap an
    // outer list's items before that [list] converts.
    s = re!(
        r"\[\*\](?:(?!\n\s*\n|<br\s*\/?>\s*<br\s*\/?>)[^[]|\[(?!\*\]))*(?:\[\*\](?:(?!\n\s*\n|<br\s*\/?>\s*<br\s*\/?>)[^[]|\[(?!\*\]))*)*",
        "i"
    )
    .replace_all_with(&s, |c| {
        let items = list_items(c.as_str());
        if items.is_empty() {
            c.as_str().to_string()
        } else {
            format!("<ul>{items}</ul>")
        }
    });

    // Newline → <br>, then no <br> hugging a block-level tag.
    s = s.replace("\r\n", "\n").replace('\n', "<br>");
    // <br />, <br/> → <br> so the rules below see them too.
    s = re!(r"<br\s*\/?>", "i").replace_all(&s, "<br>");
    s = tidy_lines(&code_in_line(&s));
    // Lines and headings bring their own space, and one line is enough.
    let (mut out, mut from) = (String::with_capacity(s.len()), 0);
    for tag in re!(r"<(?:hr|h[1-6])\b", "i").find_all(&s) {
        out.push_str(without_end_breaks(&s[from..tag.start()]));
        from = tag.start();
    }
    s = out + &s[from..];
    s = re!(r"(<hr>|<\/h[1-6]>)(?:\s*<br>)+", "i").replace_all_with(&s, |c| c.at(1).to_string());
    s = re!(r"<hr>(?:\s*<hr>)+", "i").replace_all(&s, "<hr>");
    s = re!(
        r"<br>\s*(<(?:\/)?(?:blockquote|ul|ol|li|pre|h[1-6]|details|summary|hr|div|p|table|thead|tbody|tr|td|th|center|section|article|header|footer)\b)",
        "i"
    )
    .replace_all_with(&s, |c| c.at(1).to_string());
    s = re!(
        r"(<\/(?:blockquote|ul|ol|li|pre|h[1-6]|details|summary|hr|div|p|table|thead|tbody|tr|td|th|center|section|article|header|footer)>)\s*<br>",
        "i"
    )
    .replace_all_with(&s, |c| c.at(1).to_string());

    // Authors stack 3-5 <br>s for space: at most one blank line, and none
    // (nor a line) at either end.
    s = re!(r"(?:<br>\s*){3,}", "i").replace_all(&s, "<br><br>");
    let mut shown = js::trim(&s);
    while let Some(c) = re!(r"^<[bh]r>", "i").exec(shown) {
        shown = js::trim_start(&shown[c.end()..]);
    }
    while let Some(at) = shown.rfind('<').filter(|&at| re!(r"^<[bh]r>$", "i").test(&shown[at..])) {
        shown = js::trim_end(&shown[..at]);
    }
    shown.to_string()
}

/// bbcodeToHtml: a Nexus description, ready to show.
pub fn bbcode_to_html(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    html_sanitize::description(&bbcode_to_raw_html(input))
}

/// What Nexus says of a file, as lines of text: it comes escaped (`&#92;` for
/// a backslash), with a `<br />` for a line break, and has no other markup.
pub fn plain_lines(input: &str) -> String {
    let text = decode_html_entities(input);
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    // Blank lines around a <br /> are the same break as it.
    let mut part = |part: &str, end: &str| {
        out.push_str(&part.split('\n').map(js::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n"));
        out.push_str(end);
    };
    for c in re!(r"<br\s*\/?>", "i").find_all(&text) {
        part(&text[from..c.start()], "\n");
        from = c.end();
    }
    part(&text[from..], "");
    js::trim(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_entities() {
        assert_eq!(decode_html_entities("&lt;br /&gt;"), "<br />");
        assert_eq!(decode_html_entities("&quot;hi&quot;"), "\"hi\"");
        assert_eq!(decode_html_entities("a&apos;b"), "a'b");
        assert_eq!(decode_html_entities("C:&#92;foo"), "C:\\foo");
        assert_eq!(decode_html_entities("&#128512;"), "😀");
        assert_eq!(decode_html_entities("&#x5C;"), "\\");
        assert_eq!(decode_html_entities("&#X5c;"), "\\");
        assert_eq!(decode_html_entities("a&nbsp;b"), "a\u{a0}b");
        // &amp; last: one layer stays encoded.
        assert_eq!(decode_html_entities("&amp;lt;"), "&lt;");
        assert_eq!(decode_html_entities("&amp;amp;"), "&amp;");
        assert_eq!(decode_html_entities("plain text"), "plain text");
        assert_eq!(
            decode_html_entities("Extract here! &lt;br /&gt;*:&#92;SteamLibrary&#92;steamapps"),
            "Extract here! <br />*:\\SteamLibrary\\steamapps"
        );
    }

    #[test]
    fn out_of_range_numeric_entities_stay_as_text() {
        assert_eq!(decode_html_entities("&#9999999999;"), "&#9999999999;");
        assert_eq!(decode_html_entities("&#x1FFFFFF;"), "&#x1FFFFFF;");
        assert_eq!(decode_html_entities("&#99999999999999999999999999;"), "&#99999999999999999999999999;");
        assert_eq!(decode_html_entities("&#0;"), "&#0;");
        assert_eq!(decode_html_entities("&#1114111;"), "\u{10FFFF}");
        assert_eq!(decode_html_entities("&#x10FFFF;"), "\u{10FFFF}");
        assert_eq!(decode_html_entities("&#12a;&#x;"), "&#12a;&#x;");
        assert_eq!(decode_html_entities("&#0000000000000000000000065;&#x0000000000000000041;"), "AA");
    }

    #[test]
    fn surrogate_pairs_written_as_two_entities_make_one_character() {
        assert_eq!(decode_html_entities("&#55357;&#56832;"), "😀");
        assert_eq!(decode_html_entities("&#xD83D;&#xDE00;"), "😀");
        assert_eq!(decode_html_entities("&#55357;&#xDE00;"), "😀");
        assert_eq!(decode_html_entities("&#xd83d;&#56832;!"), "😀!");
        // A half without its other half.
        assert_eq!(decode_html_entities("&#55357;"), "\u{FFFD}");
        assert_eq!(decode_html_entities("&#56832;&#55357;"), "\u{FFFD}\u{FFFD}");
        assert_eq!(decode_html_entities("&#55357;x&#56832;"), "\u{FFFD}x\u{FFFD}");
        assert_eq!(decode_html_entities("&#55357;😀"), "\u{FFFD}😀");
        // Decimal before hex: a decoded `&` can start a hex entity.
        assert_eq!(decode_html_entities("&#38;#x41;"), "A");
        assert_eq!(decode_html_entities("&#x26;#65;"), "&#65;");
        assert!(bbcode_to_html("[b]&#55357;&#56832;[/b]").contains("<strong>😀</strong>"));
    }

    #[test]
    fn safe_urls() {
        assert_eq!(safe_url("https://example.com"), "https://example.com");
        assert_eq!(safe_url("http://example.com"), "http://example.com");
        assert_eq!(safe_url("mailto:a@b.com"), "mailto:a@b.com");
        assert_eq!(safe_url("javascript:alert(1)"), "#");
        assert_eq!(safe_url("JavaScript:alert(1)"), "#");
        assert_eq!(safe_url("data:text/html,<script>"), "#");
        assert_eq!(safe_url("file:///c:/secret"), "#");
        assert_eq!(safe_url("example.com/foo"), "https://example.com/foo");
        assert_eq!(safe_url(""), "#");
    }

    #[test]
    fn youtube_ids() {
        assert_eq!(extract_youtube_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_youtube_id("https://youtu.be/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_youtube_id("https://www.youtube.com/embed/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_youtube_id("dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_youtube_id("hello"), None);
        assert_eq!(extract_youtube_id(""), None);
    }

    #[test]
    fn sizes() {
        for n in 1..=7u8 {
            assert_eq!(size_step(&n.to_string()), n);
        }
        assert_eq!(size_step("99"), 7);
        assert_eq!((size_step("0"), size_step("garbage")), (4, 4));
        assert_eq!(bbcode_to_raw_html("a [size=2]b[/size]"), "a <span style=\"--size:2\">b</span>");
    }

    #[test]
    fn paired_tags() {
        assert_eq!(bbcode_to_raw_html("[b]bold[/b]"), "<strong>bold</strong>");
        assert_eq!(bbcode_to_raw_html("[i]italic[/i]"), "<em>italic</em>");
        assert_eq!(bbcode_to_raw_html("[u]under[/u]"), "<u>under</u>");
        let nested = bbcode_to_raw_html("[b][i]both[/i][/b]");
        assert!(nested.find("<strong>").unwrap() < nested.find("<em>").unwrap());
        assert!(bbcode_to_raw_html("[B]x[/B]").contains("<strong>x</strong>"));
    }

    #[test]
    fn links_and_images() {
        let out = bbcode_to_raw_html("[url=https://example.com]link[/url]");
        assert!(out.contains("href=\"https://example.com\"") && out.contains("target=\"_blank\"") && out.contains(">link<"));
        let bad = bbcode_to_raw_html("[url=javascript:alert(1)]click[/url]");
        assert!(bad.contains("href=\"#\"") && !bad.contains("javascript:"));
        let image = bbcode_to_raw_html("[img]https://x.com/a.png[/img]");
        assert!(image.contains("<img") && image.contains("loading=\"lazy\"") && image.contains("src=\"https://x.com/a.png\""));
        assert_eq!(bbcode_to_raw_html("[img]javascript:1[/img]"), "");
        let attr = bbcode_to_raw_html("[img=https://x.com/a.png][/img]");
        assert!(attr.contains("src=\"https://x.com/a.png\"") && !attr.contains("[img="));
        let standalone = bbcode_to_raw_html("[img=https://x.com/b.png]");
        assert!(standalone.contains("src=\"https://x.com/b.png\"") && !standalone.contains("[img="));
        assert_eq!(bbcode_to_raw_html("[img=javascript:alert(1)][/img]"), "");
        let yt = bbcode_to_raw_html("[youtube]dQw4w9WgXcQ[/youtube]");
        assert!(yt.contains("href=\"https://www.youtube.com/watch?v=dQw4w9WgXcQ\"") && !yt.contains("<iframe"));
        assert_eq!(bbcode_to_raw_html("[email]a@b.c[/email]"), "<a href=\"mailto:a@b.c\">a@b.c</a>");
        assert_eq!(bbcode_to_raw_html("[email=\"x<y>\"]me[/email]"), "<a href=\"mailto:xy\">me</a>");
    }

    #[test]
    fn lists() {
        assert!(bbcode_to_raw_html("[list][*]one[*]two[/list]").contains("<ul><li>one</li><li>two</li></ul>"));
        assert!(bbcode_to_raw_html("[list=1][*]one[*]two[/list]").contains("<ol><li>one</li><li>two</li></ol>"));
        assert!(bbcode_to_raw_html("[list][*]one[/*][*]two[/*][/list]").contains("<ul><li>one</li><li>two</li></ul>"));
        assert!(bbcode_to_raw_html("[list=1][*]one[/*][*]two[/*][/list]").contains("<ol><li>one</li><li>two</li></ol>"));
        assert!(bbcode_to_raw_html("[*]one[/*][*]two[/*]").contains("<ul><li>one</li><li>two</li></ul>"));
        assert!(!bbcode_to_raw_html("[list][*]a[/*][/list]").contains("[/*]"));
        assert!(!bbcode_to_raw_html("[*]a[/*]").contains("[/*]"));
        // Nested: the inner list converts first.
        assert_eq!(
            bbcode_to_raw_html("[list][*]a[list][*]b[/list][*]c[/list]"),
            "<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>"
        );
        // A bare run stops at a blank line (and the <br> after </ul> goes).
        assert_eq!(bbcode_to_raw_html("[*]a\n\nafter"), "<ul><li>a</li></ul><br>after");
    }

    #[test]
    fn a_line_break_is_no_list_item() {
        // How Nexus's editor writes every list.
        assert_eq!(
            bbcode_to_raw_html("[list]\n<br />[*]one[/*]\n<br />[*]two\n<br />\n<br />[/list]"),
            "<ul><li>one</li><li>two</li></ul>"
        );
        assert_eq!(bbcode_to_raw_html("[list=1]\n<br />\n<br />[*]one\n<br />more[/list]"), "<ol><li>one<br>more</li></ol>");
        assert_eq!(bbcode_to_raw_html("[list]Needs:[*]one[/list]"), "<ul><li>Needs:</li><li>one</li></ul>");
    }

    #[test]
    fn tables() {
        assert_eq!(
            bbcode_to_raw_html("[table][tr][th]Used[/th]\n<br />[th]Lasts[/th]\n<br />[/tr]\n<br />[TR][td]10%[/td]\n<br />[td][b]60[/b] s[/td]\n<br />[/tr]\n<br />[/table]After"),
            "<table><tr><th>Used</th><th>Lasts</th></tr><tr><td>10%</td><td><strong>60</strong> s</td></tr></table>After"
        );
        assert_eq!(bbcode_to_raw_html("[tr] alone"), "[tr] alone");
    }

    #[test]
    fn code_goes_back_into_its_sentence() {
        let html = bbcode_to_raw_html;
        // As typed in one line.
        assert_eq!(html("Delete [b][code]a.pak[/code][/b] (or [code]b.pak[/code])."), "Delete <strong><code>a.pak</code></strong> (or <code>b.pak</code>).");
        assert_eq!(html("[code]a.pak[/code] is the one"), "<code>a.pak</code> is the one");
        // As Nexus's editor saves it.
        assert_eq!(
            html("Put the\n[code]a.pak[/code] file into:\n[code]Paks\\[/code]3. Start the game (\n[code]b.exe[/code])."),
            "Put the <code>a.pak</code> file into:<pre><code>Paks\\</code></pre>3. Start the game (<code>b.exe</code>)."
        );
        assert_eq!(
            html("[list][*][color=red]Copy [/color]\n\n[code]a.pak[/code][color=red]into the [/color]\n\n[code]~mods[/code][color=red]folder.[/color][/list]"),
            "<ul><li><span style=\"--color:red\">Copy </span><code>a.pak</code> <span style=\"--color:red\">into the </span><code>~mods</code> <span style=\"--color:red\">folder.</span></li></ul>"
        );
        assert_eq!(html("將\n[code]a.pak[/code]\u{a0}放入\u{a0}\n[code]Paks[/code]；"), "將 <code>a.pak</code>\u{a0}放入\u{a0}<code>Paks</code>；");
        assert_eq!(html("Change the line to\n[code]Mod : 0[/code]\nDone"), "Change the line to <code>Mod : 0</code><br>Done");
        // Rows of their own.
        assert_eq!(html("Up to 20 minutes\n[code]x = 30[/code] → 5 minutes"), "Up to 20 minutes<br><code>x = 30</code> → 5 minutes");
        // A block: alone, after a colon, before another line, of several lines.
        assert_eq!(html("[code]a[/code][code]b[/code]\n\n[code]c[/code]New line"), "<pre><code>a</code></pre><pre><code>b</code></pre><pre><code>c</code></pre>New line");
        assert_eq!(html("See\n\n[code]a[/code]\nDone"), "See<br><pre><code>a</code></pre>Done");
        assert_eq!(html("Add [code]a\nb[/code] here"), "Add <pre><code>a<br>b</code></pre> here");
        assert_eq!(html("as is <pre>a</pre> b <pre><code>c"), "as is <pre>a</pre> b <pre><code>c");
    }

    #[test]
    fn a_typed_row_becomes_a_line() {
        assert_eq!(bbcode_to_raw_html("a\n**********\n\n\nb"), "a<hr>b");
        assert_eq!(bbcode_to_raw_html("[list][*]a[/list]────────────\nb"), "<ul><li>a</li></ul><hr>b");
        assert_eq!(bbcode_to_raw_html("a\n[center][b][color=#fff]________ ________[/color][/b][/center]\nb"), "a<div style=\"text-align:center\"><hr></div>b");
        assert_eq!(bbcode_to_raw_html("a\n╔══════════╗\nTitle\n╚══════════╝\nb"), "a<hr>Title<hr>b");
        // One is enough, and none at either end.
        assert_eq!(bbcode_to_raw_html("---------\na\n[line]\n=========\n\n[hr]b\n[line]"), "a<hr>b");
        // A colour that goes on past the row stays.
        assert_eq!(bbcode_to_raw_html("a\n[color=red]--------\nb[/color]"), "a<br><span style=\"--color:red\"><hr>b</span>");
        // Too short, or not alone on its line, or in code.
        for kept in ["a<br>- - -<br>b", "a<br>dll <--------------<br>b", "-------- a", "a<pre>----------<br>b</pre>c"] {
            assert_eq!(bbcode_to_raw_html(kept), kept);
        }
    }

    #[test]
    fn a_big_line_is_a_heading() {
        assert_eq!(bbcode_to_raw_html("a\n\n[size=4][b]Install[/b][/size]\n\nb"), "a<h4>Install</h4>b".replace("Install", "<strong>Install</strong>"));
        assert_eq!(bbcode_to_raw_html("[b][size=5]Two[/size][/b]"), "<h3><strong>Two</strong></h3>");
        assert_eq!(
            bbcode_to_raw_html("[center][color=#f6ad55][size=6]Name[/size][/color]\nline[/center]"),
            "<div style=\"text-align:center\"><h2><span style=\"--color:#f6ad55\">Name</span></h2>line</div>"
        );
        // Only part of the line, plain text in size 4, a paragraph, a picture.
        let part = bbcode_to_raw_html("[size=5]Big[/size] and small");
        assert_eq!(part, "<span style=\"--size:5\">Big</span> and small");
        assert!(!bbcode_to_raw_html("[size=4]Works with 1.1.[/size]").contains("<h"));
        assert!(!bbcode_to_raw_html(&format!("[size=5]{}[/size]", "word ".repeat(30))).contains("<h"));
        assert!(!bbcode_to_raw_html("[size=5]a[img]https://x.com/a.png[/img][/size]").contains("<h"));
        assert!(!bbcode_to_raw_html("[size=5]one\ntwo[/size]").contains("<h"));
        // What the sanitizer lets through is what the styles look for.
        assert_eq!(bbcode_to_html("x [size=5]y[/size] [color=red]z[/color]"), "x <span style=\"--size:5\">y</span> <span style=\"--color:red\">z</span>");
    }

    #[test]
    fn colors_spoilers_quotes_code() {
        assert_eq!(bbcode_to_raw_html("[color=red]x[/color]"), "<span style=\"--color:red\">x</span>");
        assert_eq!(bbcode_to_raw_html("[color=#ff0000]x[/color]"), "<span style=\"--color:#ff0000\">x</span>");
        assert_eq!(bbcode_to_raw_html("[color=rgb(255,0,0)]x[/color]"), "<span style=\"--color:rgb(255,0,0)\">x</span>");
        assert_eq!(bbcode_to_raw_html("[color=a)expression(1)]x[/color]"), "x");
        let spoiler = bbcode_to_raw_html("[spoiler]hidden[/spoiler]");
        assert!(spoiler.contains("<details>") && spoiler.contains("<summary>Spoiler</summary>") && spoiler.contains("hidden"));
        assert!(bbcode_to_raw_html("[spoiler=Click me]body[/spoiler]").contains("<summary>Click me</summary>"));
        assert!(bbcode_to_raw_html("[quote]said[/quote]").contains("<blockquote>said</blockquote>"));
        assert!(bbcode_to_raw_html("[code]let x = 1[/code]").contains("<pre><code>let x = 1</code></pre>"));
    }

    #[test]
    fn line_breaks() {
        assert!(bbcode_to_raw_html("line one\nline two").contains("line one<br>line two"));
        let out = bbcode_to_raw_html("before\n[quote]q[/quote]\nafter");
        assert!(!re!(r"<br>\s*<blockquote").test(&out), "{out}");
        assert!(!re!(r"<\/blockquote>\s*<br>").test(&out), "{out}");
        assert_eq!(bbcode_to_raw_html("a\n\n\n\nb<br/><br /><BR>c"), "a<br><br>b<br><br>c");
        // As Nexus sends them.
        assert_eq!(bbcode_to_raw_html("a\n<br />b\r\n<br />\r\n<br />c\n&lt;br /&gt;d"), "a<br>b<br><br>c<br>d");
        assert_eq!(bbcode_to_raw_html("[code]a\n<br />b[/code]"), "<pre><code>a<br>b</code></pre>");
    }

    #[test]
    fn full_pipeline_strips_code() {
        let out = bbcode_to_html("hello <script>alert(1)</script> world");
        assert!(!out.contains("<script") && !out.contains("alert(") && out.contains("hello") && out.contains("world"));
        let out = bbcode_to_html("before<iframe src=\"https://evil.com\"></iframe>after");
        assert!(!out.contains("<iframe") && out.contains("before") && out.contains("after"));
        let out = bbcode_to_html("<img src=\"https://x.com/a.png\" onerror=\"alert(1)\">");
        assert!(!out.to_lowercase().contains("onerror") && !out.to_lowercase().contains("alert"));
        assert!(!bbcode_to_html("<a href=\"javascript:alert(1)\">click</a>").contains("javascript:"));
    }

    #[test]
    fn full_pipeline_keeps_layout() {
        let out = bbcode_to_html("<div style=\"text-align:center; color:red\">x</div>");
        assert!(out.contains("<div") && out.to_lowercase().contains("text-align"));
        assert!(bbcode_to_html("<center>centered</center>").to_lowercase().contains("<center>"));
        let out = bbcode_to_html("<h1>Big</h1><h4>Smaller</h4>");
        assert!(out.contains("<h1>") && out.contains("<h4>"));
        assert!(bbcode_to_html("<font color=\"red\" size=\"5\">x</font>").contains('x'));
        let out = bbcode_to_html("<table><tr><td>cell</td></tr></table>");
        assert!(out.contains("<table>") && out.contains("<td>"));
        let out = bbcode_to_html("line one<br />line two");
        assert!(out.contains("<br") && !out.contains("&lt;br"));
    }

    #[test]
    fn realistic_descriptions() {
        let out = bbcode_to_html(
            "Check out [b]HZMM[/b]<br /><br />One-click install here: <a href=\"https://github.com/uuuu790/HZMM\">GitHub</a>.",
        );
        assert!(out.contains("<strong>HZMM</strong>"), "{out}");
        assert!(out.contains("<br") && !out.contains("&lt;br"), "{out}");
        assert!(out.contains("href=\"https://github.com/uuuu790/HZMM\""), "{out}");
        let out = bbcode_to_html("<div style=\"text-align:center\"><h2>🔥 Key Features</h2></div>");
        assert!(out.contains("🔥 Key Features") && out.to_lowercase().contains("text-align") && out.contains("<h2>"));
        let out = bbcode_to_html("[b]<font color=\"red\">Warning</font>[/b]");
        assert!(out.contains("<strong>") && out.contains("Warning"));
    }

    #[test]
    fn a_files_text_is_lines() {
        let sent = "Into the Game Folder! (aka &quot;Extract here&quot;)\n<br />\n<br />*:&#92;SteamLibrary&#92;steamapps<br />Voices &amp; music ";
        assert_eq!(plain_lines(sent), "Into the Game Folder! (aka \"Extract here\")\n\n*:\\SteamLibrary\\steamapps\nVoices & music");
        assert_eq!(plain_lines("<br />"), "");
    }

    #[test]
    fn no_page_takes_long() {
        // Long pages of one piece, over and over.
        let many = |piece: &str| piece.repeat(20_000 / piece.len());
        for page in [
            many(" ") + "x",
            many("\n") + "x",
            "<".to_string() + &many("a"),
            many("<i>x"),
            many("[b]"),
            many("[quote="),
            many("[img="),
            "[table]".to_string() + &many(" ") + "x[/table]",
            "[color=rgb(".to_string() + &many(" ") + "x]a[/color]",
            "[youtube]".to_string() + &many("youtube.com/watch?") + "[/youtube]",
        ] {
            let started = std::time::Instant::now();
            bbcode_to_raw_html(&page);
            plain_lines(&page);
            let took = started.elapsed().as_secs_f64();
            assert!(took < 10.0, "{}…: {took:.1} s", &page[..20]);
        }
    }

    #[test]
    fn edge_cases() {
        assert_eq!(bbcode_to_html(""), "");
        let out = bbcode_to_html("[b]a[i]b[/b]c[/i]");
        assert!(!out.is_empty() && out.len() < 1000);
        let html = bbcode_to_html("[h1]Title[/h1][h2]Sub[/h2][h3]Small[/h3]");
        assert!(!html.contains("[h1]") && !html.contains("[/h3]"));
        for word in ["Title", "Sub", "Small"] {
            let found = re!(r"<h[1-6][^>]*>([^<]*)<\/h[1-6]>").find_all(&html).iter().any(|c| c.at(1) == word);
            assert!(found, "{word}: {html}");
        }
    }
}
