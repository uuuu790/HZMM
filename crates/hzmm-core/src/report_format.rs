//! services/report-format.ts — problem reports, the pure half: masking
//! personal bits, the exact JSON that is sent, and the readable text a player
//! saves or previews. Collecting and sending live in `report`.

use crate::js;
use crate::types::{ReportSection, ReportSectionKey, ReportSource};
use indexmap::IndexMap;
use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::LazyLock;

pub const REPORT_NOTE_MAX: usize = 4000;
pub const REPORT_NEXUS_NAME_MAX: usize = 64;
/// Gzipped body cap; the inbox refuses anything larger.
pub const REPORT_MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Default)]
pub struct MaskContext {
    pub homedir: String,
    pub username: String,
    pub hostname: String,
    /// Exact strings that must never leave the machine (the Nexus API key).
    pub secrets: Vec<String>,
}

/// Replace every match of `re` that `accept(text, start, end)` allows, the
/// way a JS global regex with lookarounds scans: after a refused candidate
/// the search resumes one character later, after a replacement at its end.
fn replace_checked(
    text: &str,
    re: &Regex,
    accept: impl Fn(&str, usize, usize) -> Option<usize>,
    replacement: impl Fn(&str, usize, usize) -> String,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut pos = 0;
    while pos <= text.len() {
        let Some(m) = re.find_at(text, pos) else {
            break;
        };
        match accept(text, m.start(), m.end()) {
            Some(end) => {
                out.push_str(&text[copied..m.start()]);
                out.push_str(&replacement(text, m.start(), end));
                copied = end;
                pos = if end > m.start() { end } else { end + 1 };
            }
            None => {
                let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
                pos = m.start() + step;
            }
        }
    }
    out.push_str(&text[copied.min(text.len())..]);
    out
}

static USERS_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[A-Za-z]:[\\/]+Users[\\/]+").unwrap());
static SHARED_PROFILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:Public|Default|All Users)(?:[\\/]|$)").unwrap());

fn is_name_char(c: char) -> bool {
    !matches!(c, '\\' | '/' | '\r' | '\n' | '"' | '\'' | '<' | '>' | '|' | ':' | '*' | '?')
}

/// A Unicode letter or number as the TS's `[\p{L}\p{N}]` with the `iu` flags
/// matches it. `char::is_alphanumeric` also counts combining vowel signs and
/// circled letters, which would leave a name next to them unmasked.
fn is_letter_or_number(c: char) -> bool {
    static LETTER_OR_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\p{L}\p{N}]$").unwrap());
    LETTER_OR_NUMBER.is_match(c.encode_utf8(&mut [0; 4]))
}

/// Each http(s) URL's query, from its `?` on, as `?<hidden>`: signed
/// download links carry their key, token and expiry there.
fn hide_url_queries(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in crate::net::url_spans(text) {
        match text[start..end].find('?') {
            Some(q) => {
                out.push_str(&text[last..start + q]);
                out.push_str("?<hidden>");
            }
            None => out.push_str(&text[last..end]),
        }
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

pub fn has_non_ascii(s: &str) -> bool {
    s.chars().any(|c| !(' '..='~').contains(&c))
}

/// Masks a report section collected on this machine: the personal bits as
/// [`mask_names_and_secrets`] masks them, and the query of any http(s) URL
/// as `?<hidden>`.
pub fn mask_personal(text: &str, ctx: &MaskContext) -> String {
    // Queries first: a `<hidden>` written inside one would end the URL there.
    mask_names_and_secrets(&hide_url_queries(text), ctx)
}

/// TS maskPersonal: masks the Windows user name, the computer name and any
/// secret out of `text`: the profile folder becomes %USERPROFILE%, other
/// profile folders under X:\Users\ become <user>, the bare names <user> /
/// <computer>.
fn mask_names_and_secrets(text: &str, ctx: &MaskContext) -> String {
    let mut out = text.to_string();
    for secret in &ctx.secrets {
        if js::utf16_len(secret) >= 8 {
            out = out.replace(secret.as_str(), "<hidden>");
        }
    }
    if !ctx.homedir.is_empty() {
        let mut variants = vec![ctx.homedir.clone()];
        let slashed = ctx.homedir.replace('\\', "/");
        if slashed != ctx.homedir {
            variants.push(slashed);
        }
        for v in variants {
            let re = Regex::new(&format!("(?i){}", regex::escape(&v))).unwrap();
            out = re.replace_all(&out, "%USERPROFILE%").into_owned();
        }
    }
    // Other accounts' folders and 8.3 short names (C:\Users\JOHNSM~1\…); the
    // shared Public / Default folders say nothing about the player.
    out = replace_checked(
        &out,
        &USERS_DIR,
        |t, _start, end| {
            if SHARED_PROFILE.is_match(&t[end..]) {
                return None;
            }
            let name_len: usize = t[end..].chars().take_while(|c| is_name_char(*c)).map(char::len_utf8).sum();
            (name_len > 0).then_some(end + name_len)
        },
        |t, start, end| {
            let prefix_end = USERS_DIR.find_at(t, start).map_or(end, |m| m.end());
            format!("{}<user>", &t[start..prefix_end])
        },
    );
    // Bare names need some length to be told apart from ordinary words; two
    // CJK characters (a common user name) already are. Letters and digits
    // make it part of another word; an underscore does not.
    for (word, token) in [(&ctx.username, "<user>"), (&ctx.hostname, "<computer>")] {
        let len = js::utf16_len(word);
        if word.is_empty() || !(len >= 3 || (len == 2 && has_non_ascii(word))) {
            continue;
        }
        let re = Regex::new(&format!("(?i){}", regex::escape(word))).unwrap();
        out = replace_checked(
            &out,
            &re,
            |t, start, end| {
                let before_ok = t[..start].chars().next_back().is_none_or(|c| !is_letter_or_number(c));
                let after_ok = t[end..].chars().next().is_none_or(|c| !is_letter_or_number(c));
                (before_ok && after_ok).then_some(end)
            },
            |_, _, _| token.to_string(),
        );
    }
    out
}

/// `label: value` lines; a missing or empty value reads as "unknown".
pub fn kv_lines(rows: &[(&str, Option<String>)]) -> String {
    rows.iter()
        .map(|(label, value)| match value.as_deref() {
            Some(v) if !v.is_empty() => format!("{label}: {v}"),
            _ => format!("{label}: unknown"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_size(bytes: f64) -> String {
    if !bytes.is_finite() || bytes < 0.0 {
        return "unknown".into();
    }
    if bytes < 1024.0 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{} {}", js::to_fixed(value, if value < 10.0 { 1 } else { 0 }), units[unit])
}

#[derive(Debug, Clone, Default)]
pub struct FolderEnv {
    pub home: String,
    pub temp: String,
    pub program_files: Vec<String>,
    pub windir: String,
    pub one_drive: Vec<String>,
}

fn norm(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn under(child: &str, parent: &str) -> bool {
    if parent.is_empty() {
        return false;
    }
    let c = norm(child);
    let p = norm(parent);
    c == p || c.starts_with(&format!("{p}\\"))
}

/// What kind of folder `exe_path` sits in — the kind, never the path itself.
pub fn folder_kind(exe_path: &str, env: &FolderEnv) -> String {
    let p = exe_path.replace('/', "\\");
    if p.starts_with("\\\\") {
        return "a network share".into();
    }
    if under(&p, &env.temp) {
        return "the Temp folder (often: run straight from inside a zip)".into();
    }
    if env.one_drive.iter().any(|d| under(&p, d)) {
        return "a OneDrive folder".into();
    }
    for sub in ["Downloads", "Desktop", "Documents"] {
        if under(&p, &format!("{}\\{sub}", env.home)) {
            return format!("the {sub} folder");
        }
    }
    if under(&p, &env.home) {
        return "the user profile folder".into();
    }
    if env.program_files.iter().any(|d| under(&p, d)) {
        return "Program Files".into();
    }
    if under(&p, &env.windir) {
        return "the Windows folder".into();
    }
    let parts: Vec<&str> = p.split('\\').filter(|s| !s.is_empty()).collect();
    let drive = parts
        .first()
        .filter(|d| d.len() == 2 && d.as_bytes()[0].is_ascii_alphabetic() && d.as_bytes()[1] == b':')
        .map(|d| d.to_uppercase());
    match drive {
        Some(d) if parts.len() <= 2 => format!("the root of drive {d}"),
        Some(d) => format!("a folder on drive {d}"),
        None => "another folder".into(),
    }
}

/// Windows Security Center productState: real-time protection and definitions.
pub fn describe_av_state(state: Option<i64>) -> String {
    let Some(state) = state else {
        return "state unknown".into();
    };
    let s = state as i32;
    let on = (s >> 12) & 1 == 1;
    let stale = (s >> 4) & 1 == 1;
    format!(
        "{}, definitions {} (0x{:06x})",
        if on { "on" } else { "off" },
        if stale { "out of date" } else { "up to date" },
        state
    )
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportPayload {
    pub format: u32,
    pub app: &'static str,
    pub version: String,
    pub created_at: String,
    pub source: ReportSource,
    pub language: String,
    /// What the player wrote, with their names, profile folder and key
    /// masked; the links in it stay as written.
    pub note: String,
    /// Optional, so the author can answer on Nexus; sent as typed.
    pub nexus_name: String,
    pub sections: IndexMap<ReportSectionKey, String>,
}

pub struct PayloadInput<'a> {
    pub version: &'a str,
    pub created_at: &'a str,
    pub source: ReportSource,
    pub language: &'a str,
    pub sections: &'a [ReportSection],
    pub include: &'a [String],
    pub note: &'a str,
    pub nexus_name: &'a str,
    pub mask: &'a MaskContext,
}

/// The report exactly as it is sent: the sections the player kept ticked,
/// plus their note.
pub fn build_payload(input: &PayloadInput) -> ReportPayload {
    let wanted: HashSet<&str> = input.include.iter().map(String::as_str).collect();
    let mut sections = IndexMap::new();
    for s in input.sections {
        if wanted.contains(s.key.as_str()) {
            sections.insert(s.key, s.text.clone());
        }
    }
    let note = js::slice_utf16(js::trim(input.note), REPORT_NOTE_MAX);
    let nexus_name = js::slice_utf16(js::trim(input.nexus_name), REPORT_NEXUS_NAME_MAX);
    ReportPayload {
        format: 1,
        app: "HZMM Manager",
        version: input.version.to_string(),
        created_at: input.created_at.to_string(),
        source: input.source,
        language: input.language.to_string(),
        // The player's own links keep their queries (a video's `watch?v=`, a
        // mod page's `?tab=files`), as 1.x sent them: the signed links HZMM
        // itself uses never show up in its errors (net.rs names hosts only).
        note: mask_names_and_secrets(note, input.mask),
        nexus_name: nexus_name.to_string(),
        sections,
    }
}

pub fn is_empty_payload(p: &ReportPayload) -> bool {
    p.note.is_empty() && p.sections.is_empty()
}

/// One line for the author's notification: version, source, the first line
/// of the error or note.
pub fn report_summary(p: &ReportPayload) -> String {
    let src = p.sections.get(&ReportSectionKey::Context).filter(|s| !s.is_empty()).unwrap_or(&p.note);
    let first = src.split('\n').map(|l| js::trim(l.strip_suffix('\r').unwrap_or(l))).find(|l| !l.is_empty()).unwrap_or("");
    let json = serde_json::json!({ "v": p.version, "src": p.source, "msg": js::slice_utf16(first, 160) });
    js::encode_uri_component(&json.to_string())
}

/// The report as readable text — what a player saves, or previews before a
/// startup-error send.
pub fn render_report_text(
    p: &ReportPayload,
    section_title: impl Fn(ReportSectionKey) -> String,
    note_title: &str,
    nexus_title: &str,
) -> String {
    let source = serde_json::to_value(p.source).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    let mut out = vec![
        "HZMM Manager problem report".to_string(),
        kv_lines(&[
            ("Version", Some(p.version.clone())),
            ("Created", Some(p.created_at.clone())),
            ("Source", Some(source)),
            ("Language", Some(p.language.clone())),
        ]),
    ];
    if !p.note.is_empty() {
        out.push(format!("== {note_title} ==\n{}", p.note));
    }
    if !p.nexus_name.is_empty() {
        out.push(format!("{nexus_title}: {}", p.nexus_name));
    }
    for key in ReportSectionKey::ORDER {
        if let Some(text) = p.sections.get(&key) {
            out.push(format!("== {} ==\n{text}", section_title(key)));
        }
    }
    out.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask() -> MaskContext {
        MaskContext {
            homedir: "C:\\Users\\Jane Doe".into(),
            username: "Jane Doe".into(),
            hostname: "JANE-PC".into(),
            secrets: vec!["nexus-api-key-1234567890".into()],
        }
    }

    #[test]
    fn masks_profile_folders() {
        let m = mask();
        assert_eq!(
            mask_personal("C:\\Users\\Jane Doe\\AppData\\Local\\Temp\\ns1.tmp", &m),
            "%USERPROFILE%\\AppData\\Local\\Temp\\ns1.tmp"
        );
        assert_eq!(
            mask_personal("c:/users/jane doe/Downloads/HZMM Manager.exe", &m),
            "%USERPROFILE%/Downloads/HZMM Manager.exe"
        );
        assert_eq!(mask_personal("C:\\Users\\JANEDO~1\\AppData", &m), "C:\\Users\\<user>\\AppData");
        assert_eq!(mask_personal("D:\\Users\\someone\\x", &m), "D:\\Users\\<user>\\x");
        assert_eq!(mask_personal("C:\\Users\\Public\\Documents", &m), "C:\\Users\\Public\\Documents");
    }

    #[test]
    fn masks_bare_names_as_whole_words() {
        let m = mask();
        assert_eq!(mask_personal("signed in as Jane Doe on JANE-PC", &m), "signed in as <user> on <computer>");
        assert_eq!(mask_personal("JANE-PCX stays", &m), "JANE-PCX stays");
        let m = MaskContext { username: "Morgan".into(), homedir: "C:\\Users\\Morgan".into(), ..mask() };
        assert_eq!(
            mask_personal("Mod install failed: pack_Morgan_v2.zip (type: hybrid): UE4SS Mods folder not found", &m),
            "Mod install failed: pack_<user>_v2.zip (type: hybrid): UE4SS Mods folder not found"
        );
        assert_eq!(
            mask_personal("morgan_pack.zip and pack-MORGAN.zip and x_JANE-PC_y", &m),
            "<user>_pack.zip and pack-<user>.zip and x_<computer>_y"
        );
        assert_eq!(
            mask_personal("Morgana.zip, Morgan2.zip and xMorgan.zip stay", &m),
            "Morgana.zip, Morgan2.zip and xMorgan.zip stay"
        );
        let m = MaskContext { homedir: "C:\\Users\\小明".into(), username: "小明".into(), hostname: "".into(), secrets: vec![] };
        assert_eq!(mask_personal("C:\\Users\\小明\\Desktop and 小明", &m), "%USERPROFILE%\\Desktop and <user>");
        assert_eq!(mask_personal("apikey=nexus-api-key-1234567890&x=1", &mask()), "apikey=<hidden>&x=1");
        let m = MaskContext { homedir: "C:\\Users\\al".into(), username: "al".into(), hostname: "pc".into(), secrets: vec!["short".into()] };
        assert_eq!(mask_personal("total pc short", &m), "total pc short");
    }

    #[test]
    fn a_name_joins_a_word_only_through_letters_and_numbers() {
        // As the TS's [\p{L}\p{N}] with the `iu` flags: a vowel sign (Thai
        // U+0E39, Devanagari U+093E) or a circled letter next to the name
        // doesn't make it part of a word.
        let m = MaskContext { username: "สมชาย".into(), ..Default::default() };
        assert_eq!(mask_personal("ครูสมชาย", &m), "ครู<user>");
        let m = MaskContext { username: "Morgan".into(), ..Default::default() };
        assert_eq!(mask_personal("Morgan\u{93E} and Morgan\u{24D0}", &m), "<user>\u{93E} and <user>\u{24D0}");
        // The iota subscript folds to a letter, and superscript two is a number.
        assert_eq!(mask_personal("Morgan\u{345} Morgan\u{B2}", &m), "Morgan\u{345} Morgan\u{B2}");
    }

    #[test]
    fn hides_the_query_of_every_url() {
        let m = mask();
        assert_eq!(
            mask_personal("GET https://cf-files.nexusmods.com/f/62/x.zip?md5=abc&expires=1700000000&user_id=42 failed", &m),
            "GET https://cf-files.nexusmods.com/f/62/x.zip?<hidden> failed"
        );
        // In brackets and sentences; a key inside a query goes with it.
        assert_eq!(
            mask_personal("(see http://api.example/v1?key=nexus-api-key-1234567890). Then https://github.com/a/b.", &m),
            "(see http://api.example/v1?<hidden>). Then https://github.com/a/b."
        );
        // Masking again changes nothing more.
        let once = mask_personal("url=\"https://x.example/a?b=1#c\" and HTTPS://Y.EXAMPLE/?q", &m);
        assert_eq!(once, "url=\"https://x.example/a?<hidden>\" and HTTPS://Y.EXAMPLE/?<hidden>");
        assert_eq!(mask_personal(&once, &m), once);
        // Without a query a URL stays as it is.
        assert_eq!(mask_personal("https://example.com/path#frag", &m), "https://example.com/path#frag");
    }

    #[test]
    fn the_players_note_keeps_its_links() {
        let p = payload(
            &[],
            "Video: https://www.youtube.com/watch?v=abc123XYZ_0 and the file \
             https://www.nexusmods.com/humanitz/mods/62?tab=files&file_id=368 (from C:\\Users\\Jane Doe\\Desktop, \
             key nexus-api-key-1234567890)",
            "",
        );
        assert_eq!(
            p.note,
            "Video: https://www.youtube.com/watch?v=abc123XYZ_0 and the file \
             https://www.nexusmods.com/humanitz/mods/62?tab=files&file_id=368 (from %USERPROFILE%\\Desktop, key <hidden>)"
        );
        // A collected section hides the same query.
        assert_eq!(
            mask_personal("https://www.youtube.com/watch?v=abc123XYZ_0", &mask()),
            "https://www.youtube.com/watch?<hidden>"
        );
    }

    #[test]
    fn folder_kinds() {
        let env = FolderEnv {
            home: "C:\\Users\\Jane".into(),
            temp: "C:\\Users\\Jane\\AppData\\Local\\Temp".into(),
            program_files: vec!["C:\\Program Files".into(), "C:\\Program Files (x86)".into()],
            windir: "C:\\Windows".into(),
            one_drive: vec!["C:\\Users\\Jane\\OneDrive".into()],
        };
        for (p, kind) in [
            ("C:\\Users\\Jane\\Downloads\\HZMM Manager.exe", "the Downloads folder"),
            ("C:\\Users\\Jane\\Desktop\\HZMM\\HZMM Manager.exe", "the Desktop folder"),
            ("C:\\Users\\Jane\\OneDrive\\Desktop\\HZMM Manager.exe", "a OneDrive folder"),
            (
                "C:\\Users\\Jane\\AppData\\Local\\Temp\\Temp1_HZMM.zip\\HZMM Manager.exe",
                "the Temp folder (often: run straight from inside a zip)",
            ),
            ("C:\\Users\\Jane\\Games\\HZMM Manager.exe", "the user profile folder"),
            ("C:\\Program Files\\HZMM\\HZMM Manager.exe", "Program Files"),
            ("D:\\HZMM Manager.exe", "the root of drive D:"),
            ("e:\\Games\\HZMM\\HZMM Manager.exe", "a folder on drive E:"),
            ("\\\\nas\\share\\HZMM Manager.exe", "a network share"),
            ("C:\\Users\\Janet\\Downloads\\x.exe", "a folder on drive C:"),
        ] {
            assert_eq!(folder_kind(p, &env), kind, "{p}");
        }
    }

    #[test]
    fn small_formatters() {
        assert_eq!(describe_av_state(Some(397568)), "on, definitions up to date (0x061100)");
        assert_eq!(describe_av_state(Some(393472)), "off, definitions up to date (0x060100)");
        assert_eq!(describe_av_state(Some(266256)), "on, definitions out of date (0x041010)");
        assert_eq!(describe_av_state(None), "state unknown");
        assert_eq!(
            kv_lines(&[("A", Some("1".into())), ("B", None), ("C", Some(String::new()))]),
            "A: 1\nB: unknown\nC: unknown"
        );
        assert_eq!(format_size(512.0), "512 B");
        assert_eq!(format_size(2048.0), "2.0 KB");
        assert_eq!(format_size(5.0 * 1024f64.powi(3)), "5.0 GB");
        assert_eq!(format_size(1280.0), "1.3 KB");
        assert!(!has_non_ascii("C:\\Users\\Jane"));
        assert!(has_non_ascii("C:\\Users\\小明"));
    }

    fn sections() -> Vec<ReportSection> {
        ReportSectionKey::ORDER.iter().map(|k| ReportSection { key: *k, text: format!("{} text", k.as_str()) }).collect()
    }

    fn payload(include: &[&str], note: &str, nexus: &str) -> ReportPayload {
        let s = sections();
        let inc: Vec<String> = include.iter().map(|s| s.to_string()).collect();
        let m = mask();
        build_payload(&PayloadInput {
            version: "1.8.0",
            created_at: "2026-11-27T12:00:00+08:00",
            source: ReportSource::Settings,
            language: "zh-TW",
            sections: &s,
            include: &inc,
            note,
            nexus_name: nexus,
            mask: &m,
        })
    }

    #[test]
    fn payload_rules() {
        let p = payload(&["app", "log", "bogus"], "", "");
        assert_eq!(p.sections.keys().map(|k| k.as_str()).collect::<Vec<_>>(), vec!["app", "log"]);
        let p = payload(&[], "  it broke in C:\\Users\\Jane Doe\\Desktop  ", "  Jane_Nexus  ");
        assert_eq!(p.note, "it broke in %USERPROFILE%\\Desktop");
        assert_eq!(p.nexus_name, "Jane_Nexus");
        let p = payload(&[], &"x".repeat(5000), &"n".repeat(100));
        assert_eq!(p.note.len(), 4000);
        assert_eq!(p.nexus_name.len(), 64);
        assert!(is_empty_payload(&payload(&[], "", "")));
        let json = serde_json::to_string(&payload(&["context"], "n", "")).unwrap();
        assert!(json.starts_with(
            "{\"format\":1,\"app\":\"HZMM Manager\",\"version\":\"1.8.0\",\"createdAt\":\"2026-11-27T12:00:00+08:00\",\"source\":\"settings\",\"language\":\"zh-TW\",\"note\":\"n\",\"nexusName\":\"\",\"sections\":{\"context\":"
        ));
    }

    #[test]
    fn summary_and_text() {
        let mut p = payload(&["context"], "my note", "");
        p.sections.insert(ReportSectionKey::Context, "\n  Install failed: boom\nstack…".into());
        let decode = |s: &str| -> serde_json::Value {
            let bytes: Vec<u8> = {
                let mut out = Vec::new();
                let b = s.as_bytes();
                let mut i = 0;
                while i < b.len() {
                    if b[i] == b'%' {
                        out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                        i += 3;
                    } else {
                        out.push(b[i]);
                        i += 1;
                    }
                }
                out
            };
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(
            decode(&report_summary(&p)),
            serde_json::json!({ "v": "1.8.0", "src": "settings", "msg": "Install failed: boom" })
        );
        p.sections.shift_remove(&ReportSectionKey::Context);
        assert_eq!(decode(&report_summary(&p))["msg"], "my note");

        let p = payload(&["context", "mods"], "what I saw", "Jane");
        let text = render_report_text(&p, |k| format!("T-{}", k.as_str()), "Note", "Nexus");
        assert!(text.contains("== Note ==\nwhat I saw"));
        assert!(text.contains("Nexus: Jane"));
        assert!(text.contains("== T-context ==\ncontext text"));
        assert!(text.contains("== T-mods ==\nmods text"));
        assert!(!text.contains("T-log"));
        assert!(text.find("T-context").unwrap() < text.find("T-mods").unwrap());
    }
}
