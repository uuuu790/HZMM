//! Node's `path.win32`, ported so path strings come out exactly as the
//! TypeScript build produced them (`..` folded lexically, `/` → `\`, trailing
//! separators, drive-relative quirks). Paths are kept as `String`s at the
//! logic level, like the TS did, and turned into `Path` only at the fs call.
//!
//! All separators, dots and colons are ASCII, so working on UTF-8 bytes gives
//! the same cuts Node made on UTF-16 code units. `relative` is the exception:
//! it compares lower-cased text, and lower-casing changes the UTF-8 length of
//! letters whose UTF-16 length it keeps (Ⱥ, ẞ, the Kelvin sign U+212A), so it
//! works on UTF-16 units.

const BACK: u8 = b'\\';
const FWD: u8 = b'/';
const DOT: u8 = b'.';
const COLON: u8 = b':';

#[inline]
fn is_sep(c: u8) -> bool {
    c == BACK || c == FWD
}

#[inline]
fn is_device_root(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

/// `path.sep` on Windows.
pub const SEP: &str = "\\";

/// The device names Node's path.win32 keeps a path from turning into
/// (upper case; `¹²³` are the superscript digits Windows also reads).
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
    "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "COM\u{b9}", "COM\u{b2}", "COM\u{b3}",
    "LPT\u{b9}", "LPT\u{b2}", "LPT\u{b3}",
];

/// Node's `isWindowsReservedName(path, colonIndex)`: whether the text before
/// the colon at `colon`, upper-cased, is a reserved device name. Node also
/// asks it of paths without a colon (`indexOf` gave -1), where its
/// `slice(0, -1)` drops the last UTF-16 unit instead: half a surrogate pair
/// is left when the last character is outside the BMP, which names no device.
fn is_windows_reserved_name(path: &str, colon: Option<usize>) -> bool {
    let device = match colon {
        Some(i) => &path[..i],
        None => match path.chars().next_back() {
            Some(c) if c.len_utf16() == 2 => return false,
            Some(c) => &path[..path.len() - c.len_utf8()],
            None => "",
        },
    };
    WINDOWS_RESERVED_NAMES.contains(&device.to_uppercase().as_str())
}

/// Node's `normalizeString` (resolves `.` and `..` in a separator-split path).
fn normalize_string(path: &[u8], allow_above_root: bool) -> String {
    let mut res: Vec<u8> = Vec::new();
    let mut last_segment_length: usize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code: u8 = 0;
    let len = path.len();
    let mut i: usize = 0;
    while i <= len {
        if i < len {
            code = path[i];
        } else if is_sep(code) {
            break;
        } else {
            code = FWD;
        }

        if is_sep(code) {
            if last_slash == i as isize - 1 || dots == 1 {
                // NOOP
            } else if dots == 2 {
                let rl = res.len();
                if rl < 2 || last_segment_length != 2 || res[rl - 1] != DOT || res[rl - 2] != DOT {
                    if rl > 2 {
                        match res.iter().rposition(|&b| b == BACK) {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(idx) => {
                                res.truncate(idx);
                                let last = res.iter().rposition(|&b| b == BACK);
                                last_segment_length = match last {
                                    Some(l) => res.len() - 1 - l,
                                    None => res.len(),
                                };
                            }
                        }
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    } else if rl != 0 {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    }
                }
                if allow_above_root {
                    if !res.is_empty() {
                        res.extend_from_slice(b"\\..");
                    } else {
                        res.extend_from_slice(b"..");
                    }
                    last_segment_length = 2;
                }
            } else {
                let seg = &path[(last_slash + 1) as usize..i];
                if !res.is_empty() {
                    res.push(BACK);
                }
                res.extend_from_slice(seg);
                last_segment_length = (i as isize - last_slash - 1) as usize;
            }
            last_slash = i as isize;
            dots = 0;
        } else if code == DOT && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
        i += 1;
    }
    // Segments are cut on ASCII separators only, so this stays valid UTF-8.
    String::from_utf8(res).unwrap_or_default()
}

/// `path.win32.normalize` as Node 24 has it: a device root (`\\?\`, `\\.\`)
/// is a prefix of its own, as in `resolve`, and a relative path that names a
/// drive or a reserved device after a colon comes out behind `.\`, so that
/// Windows can't read the result as a drive or device path (CVE-2024-36139).
pub fn normalize(path: &str) -> String {
    let p = path.as_bytes();
    let len = p.len();
    if len == 0 {
        return ".".into();
    }
    let mut root_end = 0usize;
    let mut device: Option<String> = None;
    let mut is_absolute = false;
    let code = p[0];

    if len == 1 {
        return if code == FWD { "\\".into() } else { path.into() };
    }
    if is_sep(code) {
        is_absolute = true;
        if is_sep(p[1]) {
            let mut j = 2;
            let mut last = j;
            while j < len && !is_sep(p[j]) {
                j += 1;
            }
            if j < len && j != last {
                let first_part = &path[last..j];
                last = j;
                while j < len && is_sep(p[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !is_sep(p[j]) {
                        j += 1;
                    }
                    if first_part == "." || first_part == "?" {
                        // A device root (\\.\PHYSICALDRIVE0, \\?\C:\): the
                        // prefix is the device. One that names a reserved
                        // device before a colon (\\?\COM1:, \\.\COM1:) takes
                        // it into the device, always as \\?\.
                        device = Some(format!("\\\\{first_part}"));
                        root_end = 4;
                        let possible = match path.find(':') {
                            Some(colon) if colon >= 4 => &path[4..=colon],
                            _ => "",
                        };
                        if !possible.is_empty() && is_windows_reserved_name(possible, Some(possible.len() - 1)) {
                            device = Some(format!("\\\\?\\{possible}"));
                            root_end = 4 + possible.len();
                        }
                    } else if j == len {
                        return format!("\\\\{}\\{}\\", first_part, &path[last..]);
                    } else {
                        device = Some(format!("\\\\{}\\{}", first_part, &path[last..j]));
                        root_end = j;
                    }
                }
            }
        } else {
            root_end = 1;
        }
    } else if let Some(colon) = path.find(':').filter(|&colon| colon > 0) {
        if is_device_root(code) && colon == 1 {
            device = Some(path[0..2].to_string());
            root_end = 2;
            if len > 2 && is_sep(p[2]) {
                is_absolute = true;
                root_end = 3;
            }
        } else if is_windows_reserved_name(path, Some(colon)) {
            device = Some(path[..=colon].to_string());
            root_end = colon + 1;
        }
    }

    let mut tail = if root_end < len {
        normalize_string(&p[root_end..], !is_absolute)
    } else {
        String::new()
    };
    if tail.is_empty() && !is_absolute {
        tail = ".".into();
    }
    if !tail.is_empty() && is_sep(p[len - 1]) {
        tail.push('\\');
    }
    if !is_absolute && device.is_none() && path.contains(':') {
        // A relative path whose normalized tail starts with a drive
        // ("a/../C:x"), or that has a colon at its end or before a separator.
        let t = tail.as_bytes();
        if t.len() >= 2 && is_device_root(t[0]) && t[1] == COLON {
            return format!(".\\{tail}");
        }
        if path.match_indices(':').any(|(i, _)| i == len - 1 || is_sep(p[i + 1])) {
            return format!(".\\{tail}");
        }
    }
    if is_windows_reserved_name(path, path.find(':')) {
        return format!(".\\{}{tail}", device.as_deref().unwrap_or(""));
    }
    match device {
        None => {
            if is_absolute {
                format!("\\{tail}")
            } else {
                tail
            }
        }
        Some(d) => {
            if is_absolute {
                format!("{d}\\{tail}")
            } else {
                format!("{d}{tail}")
            }
        }
    }
}

/// `path.win32.join`.
pub fn join<S: AsRef<str>>(parts: &[S]) -> String {
    let mut joined: Option<String> = None;
    let mut first_part: &str = "";
    for part in parts {
        let arg = part.as_ref();
        if !arg.is_empty() {
            match &mut joined {
                None => {
                    joined = Some(arg.to_string());
                    first_part = arg;
                }
                Some(j) => {
                    j.push('\\');
                    j.push_str(arg);
                }
            }
        }
    }
    let Some(mut joined) = joined else {
        return ".".into();
    };
    let fp = first_part.as_bytes();
    let mut needs_replace = true;
    let mut slash_count = 0usize;
    if !fp.is_empty() && is_sep(fp[0]) {
        slash_count += 1;
        let first_len = fp.len();
        if first_len > 1 && is_sep(fp[1]) {
            slash_count += 1;
            if first_len > 2 {
                if is_sep(fp[2]) {
                    slash_count += 1;
                } else {
                    needs_replace = false;
                }
            }
        }
    }
    if needs_replace {
        let jb = joined.as_bytes();
        while slash_count < jb.len() && is_sep(jb[slash_count]) {
            slash_count += 1;
        }
        if slash_count >= 2 {
            joined = format!("\\{}", &joined[slash_count..]);
        }
    }
    // A part (between backslashes) naming a reserved device before a colon
    // ("COM1:"): Node leaves the path unnormalized, `/` turned into `\`.
    if joined.split('\\').any(|part| part.find(':').is_some_and(|colon| is_windows_reserved_name(part, Some(colon)))) {
        return joined.replace('/', "\\");
    }
    normalize(&joined)
}

/// `pjoin!(a, b, ...)` = `path.join(a, b, ...)` for any mix of `&str` / `String`.
#[macro_export]
macro_rules! pjoin {
    ($($x:expr),+ $(,)?) => {
        $crate::node_path::join(&[$(AsRef::<str>::as_ref(&$x)),+])
    };
}

/// Two-part join.
pub fn join2(a: &str, b: &str) -> String {
    join(&[a, b])
}

fn current_dir_string() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "C:\\".into())
}

/// `path.win32.resolve`, but for two things Node reads from the process. A
/// drive-relative path ("D:x") resolves against the working folder when
/// that is on D: and from D:\ when it is on another drive; Node first tries
/// the drive's own working folder, kept in the `=D:` environment variable.
/// And with a UNC working folder, `resolve()`, `resolve("")` and
/// `resolve(".")` normalize it like any other path (a share root gains a
/// trailing backslash), where Node returns process.cwd() as it is. HZMM's
/// paths start from absolute folders, and an archive entry naming another
/// drive ("D:x") is outside the destination either way, so neither shows.
pub fn resolve<S: AsRef<str>>(parts: &[S]) -> String {
    let mut resolved_device = String::new();
    let mut resolved_tail = String::new();
    let mut resolved_absolute = false;

    let mut i: isize = parts.len() as isize - 1;
    while i >= -1 {
        let path: String;
        if i >= 0 {
            let p = parts[i as usize].as_ref();
            if p.is_empty() {
                i -= 1;
                continue;
            }
            path = p.to_string();
        } else if resolved_device.is_empty() {
            path = current_dir_string();
        } else {
            let cwd = current_dir_string();
            let cb = cwd.as_bytes();
            if cb.len() >= 3
                && cwd[0..2].to_lowercase() != resolved_device.to_lowercase()
                && cb[2] == BACK
            {
                path = format!("{resolved_device}\\");
            } else {
                path = cwd;
            }
        }

        let p = path.as_bytes();
        let len = p.len();
        let mut root_end = 0usize;
        let mut device = String::new();
        let mut is_absolute = false;
        let code = p[0];

        if len == 1 {
            if is_sep(code) {
                root_end = 1;
                is_absolute = true;
            }
        } else if is_sep(code) {
            is_absolute = true;
            if is_sep(p[1]) {
                let mut j = 2;
                let mut last = j;
                while j < len && !is_sep(p[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    let first_part = &path[last..j];
                    last = j;
                    while j < len && is_sep(p[j]) {
                        j += 1;
                    }
                    if j < len && j != last {
                        last = j;
                        while j < len && !is_sep(p[j]) {
                            j += 1;
                        }
                        if j == len || j != last {
                            if first_part != "." && first_part != "?" {
                                device = format!("\\\\{}\\{}", first_part, &path[last..j]);
                                root_end = j;
                            } else {
                                // A device root (\\.\PHYSICALDRIVE0, \\?\C:\): the
                                // prefix is the device, everything after it the tail.
                                device = format!("\\\\{first_part}");
                                root_end = 4;
                            }
                        }
                    }
                }
            } else {
                root_end = 1;
            }
        } else if is_device_root(code) && p[1] == COLON {
            device = path[0..2].to_string();
            root_end = 2;
            if len > 2 && is_sep(p[2]) {
                is_absolute = true;
                root_end = 3;
            }
        }

        if !device.is_empty() {
            if !resolved_device.is_empty() {
                if device.to_lowercase() != resolved_device.to_lowercase() {
                    i -= 1;
                    continue;
                }
            } else {
                resolved_device = device;
            }
        }

        if resolved_absolute {
            if !resolved_device.is_empty() {
                break;
            }
        } else {
            resolved_tail = format!("{}\\{}", &path[root_end..], resolved_tail);
            resolved_absolute = is_absolute;
            if is_absolute && !resolved_device.is_empty() {
                break;
            }
        }
        i -= 1;
    }

    let tail = normalize_string(resolved_tail.as_bytes(), !resolved_absolute);
    if resolved_absolute {
        format!("{resolved_device}\\{tail}")
    } else {
        let s = format!("{resolved_device}{tail}");
        if s.is_empty() {
            ".".into()
        } else {
            s
        }
    }
}

/// One-argument resolve.
pub fn resolve1(p: &str) -> String {
    resolve(&[p])
}

/// `path.win32.toNamespacedPath`: the path resolved, with the prefix that
/// has Windows take it as written (trailing dots and spaces kept, no length
/// limit): `\\?\C:\…` for a drive path, `\\?\UNC\server\share\…` for a UNC
/// one; a device path (`\\?\`, `\\.\`) stays as resolved. Node's fs calls
/// hand Windows this form of an absolute path.
pub fn to_namespaced_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let resolved = resolve1(path);
    if resolved.encode_utf16().count() <= 2 {
        return path.to_string();
    }
    let r = resolved.as_bytes();
    if r[0] == BACK {
        if r[1] == BACK && r[2] != b'?' && r[2] != DOT {
            return format!("\\\\?\\UNC\\{}", &resolved[2..]);
        }
    } else if is_device_root(r[0]) && r[1] == COLON && r[2] == BACK {
        return format!("\\\\?\\{resolved}");
    }
    resolved
}

/// `path.win32.isAbsolute`.
pub fn is_absolute(path: &str) -> bool {
    let p = path.as_bytes();
    let len = p.len();
    if len == 0 {
        return false;
    }
    let code = p[0];
    is_sep(code) || (len > 2 && is_device_root(code) && p[1] == COLON && is_sep(p[2]))
}

/// `path.win32.dirname`.
pub fn dirname(path: &str) -> String {
    let p = path.as_bytes();
    let len = p.len();
    if len == 0 {
        return ".".into();
    }
    let mut root_end: isize = -1;
    let mut offset = 0usize;
    let code = p[0];
    if len == 1 {
        return if is_sep(code) { path.into() } else { ".".into() };
    }
    if is_sep(code) {
        root_end = 1;
        offset = 1;
        if is_sep(p[1]) {
            let mut j = 2;
            let mut last = j;
            while j < len && !is_sep(p[j]) {
                j += 1;
            }
            if j < len && j != last {
                last = j;
                while j < len && is_sep(p[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !is_sep(p[j]) {
                        j += 1;
                    }
                    if j == len {
                        return path.into();
                    }
                    if j != last {
                        root_end = (j + 1) as isize;
                        offset = j + 1;
                    }
                }
            }
        }
    } else if is_device_root(code) && p[1] == COLON {
        root_end = if len > 2 && is_sep(p[2]) { 3 } else { 2 };
        offset = root_end as usize;
    }

    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut i = len as isize - 1;
    while i >= offset as isize {
        if is_sep(p[i as usize]) {
            if !matched_slash {
                end = i;
                break;
            }
        } else {
            matched_slash = false;
        }
        i -= 1;
    }
    if end == -1 {
        if root_end == -1 {
            return ".".into();
        }
        end = root_end;
    }
    path[..end as usize].to_string()
}

/// `path.win32.basename(path)`.
pub fn basename(path: &str) -> String {
    let p = path.as_bytes();
    let mut start = 0usize;
    let mut end: isize = -1;
    let mut matched_slash = true;
    if p.len() >= 2 && is_device_root(p[0]) && p[1] == COLON {
        start = 2;
    }
    let mut i = p.len() as isize - 1;
    while i >= start as isize {
        if is_sep(p[i as usize]) {
            if !matched_slash {
                start = (i + 1) as usize;
                break;
            }
        } else if end == -1 {
            matched_slash = false;
            end = i + 1;
        }
        i -= 1;
    }
    if end == -1 {
        return String::new();
    }
    path[start..end as usize].to_string()
}

/// `path.win32.basename(path, suffix)`: drops `suffix` when the name ends with
/// it and is not exactly it (case-sensitive, as Node).
pub fn basename_without(path: &str, suffix: &str) -> String {
    let base = basename(path);
    if !suffix.is_empty() && base != suffix && base.ends_with(suffix) {
        base[..base.len() - suffix.len()].to_string()
    } else {
        base
    }
}

/// `path.win32.extname`.
pub fn extname(path: &str) -> String {
    let p = path.as_bytes();
    let mut start = 0usize;
    let mut start_dot: isize = -1;
    let mut start_part = 0usize;
    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut pre_dot_state = 0i32;
    if p.len() >= 2 && p[1] == COLON && is_device_root(p[0]) {
        start = 2;
        start_part = 2;
    }
    let mut i = p.len() as isize - 1;
    while i >= start as isize {
        let code = p[i as usize];
        if is_sep(code) {
            if !matched_slash {
                start_part = (i + 1) as usize;
                break;
            }
            i -= 1;
            continue;
        }
        if end == -1 {
            matched_slash = false;
            end = i + 1;
        }
        if code == DOT {
            if start_dot == -1 {
                start_dot = i;
            } else if pre_dot_state != 1 {
                pre_dot_state = 1;
            }
        } else if start_dot != -1 {
            pre_dot_state = -1;
        }
        i -= 1;
    }
    if start_dot == -1
        || end == -1
        || pre_dot_state == 0
        || (pre_dot_state == 1 && start_dot == end - 1 && start_dot == start_part as isize + 1)
    {
        return String::new();
    }
    path[start_dot as usize..end as usize].to_string()
}

/// `String.prototype.slice(start, end)` on UTF-16 units: the indices clamped
/// to the string, empty when `start` is not before `end`.
fn slice_units(units: &[u16], start: usize, end: usize) -> String {
    let end = end.min(units.len());
    if start >= end {
        return String::new();
    }
    String::from_utf16_lossy(&units[start..end])
}

/// `path.win32.relative`. Node lower-cases both resolved paths; when that
/// keeps both UTF-16 lengths it compares them unit by unit and cuts the
/// original `to` at the same indices, otherwise (U+0130 İ lower-cases to two
/// units) it compares them a segment at a time (`relative_by_segment`).
pub fn relative(from: &str, to: &str) -> String {
    const BACK_UNIT: u16 = BACK as u16;
    if from == to {
        return String::new();
    }
    let from_orig = resolve1(from);
    let to_orig = resolve1(to);
    if from_orig == to_orig {
        return String::new();
    }
    let from_lower = from_orig.to_lowercase();
    let to_lower = to_orig.to_lowercase();
    if from_lower == to_lower {
        return String::new();
    }
    let f: Vec<u16> = from_lower.encode_utf16().collect();
    let t: Vec<u16> = to_lower.encode_utf16().collect();
    let to_units: Vec<u16> = to_orig.encode_utf16().collect();
    if from_orig.encode_utf16().count() != f.len() || to_units.len() != t.len() {
        return relative_by_segment(&from_orig, &to_orig);
    }

    // Leading backslashes trimmed; trailing ones too (UNC roots only).
    let mut from_start = 0usize;
    while from_start < f.len() && f[from_start] == BACK_UNIT {
        from_start += 1;
    }
    let mut from_end = f.len();
    while from_end > from_start + 1 && f[from_end - 1] == BACK_UNIT {
        from_end -= 1;
    }
    let from_len = from_end - from_start;

    let mut to_start = 0usize;
    while to_start < t.len() && t[to_start] == BACK_UNIT {
        to_start += 1;
    }
    let mut to_end = t.len();
    while to_end > to_start + 1 && t[to_end - 1] == BACK_UNIT {
        to_end -= 1;
    }
    let to_len = to_end - to_start;

    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0usize;
    while i < length {
        let fc = f[from_start + i];
        if fc != t[to_start + i] {
            break;
        } else if fc == BACK_UNIT {
            last_common_sep = i as isize;
        }
        i += 1;
    }

    if i != length {
        if last_common_sep == -1 {
            return to_orig;
        }
    } else {
        if to_len > length {
            if t[to_start + i] == BACK_UNIT {
                return slice_units(&to_units, to_start + i + 1, to_units.len());
            }
            if i == 2 {
                return slice_units(&to_units, to_start + i, to_units.len());
            }
        }
        if from_len > length {
            if f[from_start + i] == BACK_UNIT {
                last_common_sep = i as isize;
            } else if i == 2 {
                last_common_sep = 3;
            }
        }
        if last_common_sep == -1 {
            last_common_sep = 0;
        }
    }
    // From here on last_common_sep is at least 0.
    let last_common_sep = last_common_sep as usize;

    let mut out = String::new();
    let mut k = from_start + last_common_sep + 1;
    while k <= from_end {
        if k == from_end || f[k] == BACK_UNIT {
            out.push_str(if out.is_empty() { ".." } else { "\\.." });
        }
        k += 1;
    }

    let mut ts = to_start + last_common_sep;
    if !out.is_empty() {
        return format!("{out}{}", slice_units(&to_units, ts, to_end));
    }
    if to_units.get(ts) == Some(&BACK_UNIT) {
        ts += 1;
    }
    slice_units(&to_units, ts, to_end)
}

/// Node's `relative` when lower-casing changed a length: the resolved paths
/// split at every backslash, segments compared lower-cased, and the result
/// made of the original segments.
fn relative_by_segment(from_orig: &str, to_orig: &str) -> String {
    let mut from_split: Vec<&str> = from_orig.split('\\').collect();
    let mut to_split: Vec<&str> = to_orig.split('\\').collect();
    if from_split.last() == Some(&"") {
        from_split.pop();
    }
    if to_split.last() == Some(&"") {
        to_split.pop();
    }
    let (from_len, to_len) = (from_split.len(), to_split.len());
    let length = from_len.min(to_len);
    let i = (0..length)
        .find(|&i| from_split[i].to_lowercase() != to_split[i].to_lowercase())
        .unwrap_or(length);
    if i == 0 {
        return to_orig.to_string();
    }
    if i == length {
        if to_len > length {
            return to_split[i..].join("\\");
        }
        if from_len > length {
            return format!("{}..", "..\\".repeat(from_len - 1 - i));
        }
        return String::new();
    }
    format!("{}{}", "..\\".repeat(from_len - i), to_split[i..].join("\\"))
}

/// `path.posix.join` for archive-entry style paths ('/' separators): used where
/// the TS called `path.posix.*`.
pub fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let b = path.as_bytes();
    let is_abs = b[0] == FWD;
    let trailing = b[b.len() - 1] == FWD;
    // Only '/' is a separator for posix.
    let mut res: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if res.last().is_some_and(|l| *l != "..") {
                    res.pop();
                } else if !is_abs {
                    res.push("..");
                }
            }
            s => res.push(s),
        }
    }
    let mut out = res.join("/");
    if out.is_empty() && !is_abs {
        out = ".".into();
    }
    if !out.is_empty() && trailing {
        out.push('/');
    }
    if is_abs {
        format!("/{out}")
    } else {
        out
    }
}

/// `path.posix.basename`.
pub fn posix_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) => trimmed[i + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

/// `path.posix.dirname`: the path up to the last slash before its last
/// segment, so only that one slash of a run goes (`a//b` → `a/`).
pub fn posix_dirname(path: &str) -> String {
    let p = path.as_bytes();
    if p.is_empty() {
        return ".".into();
    }
    let has_root = p[0] == FWD;
    let mut end = None;
    let mut matched_slash = true;
    for (i, &c) in p.iter().enumerate().skip(1).rev() {
        if c == FWD {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if has_root => "/".into(),
        None => ".".into(),
        Some(1) if has_root => "//".into(),
        Some(e) => path[..e].to_string(),
    }
}

/// `path.posix.extname`.
pub fn posix_extname(path: &str) -> String {
    let base = posix_basename(path);
    match base.rfind('.') {
        Some(0) | None => String::new(),
        Some(i) => {
            if base == ".." {
                String::new()
            } else {
                base[i..].to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_cases() {
        assert_eq!(normalize("C:/a/b/../c"), "C:\\a\\c");
        assert_eq!(normalize("C:\\a\\.\\b\\"), "C:\\a\\b\\");
        assert_eq!(normalize("a/../../b"), "..\\b");
        assert_eq!(normalize(""), ".");
        assert_eq!(normalize("/"), "\\");
        assert_eq!(normalize("\\\\server\\share"), "\\\\server\\share\\");
        assert_eq!(normalize("\\\\server\\share\\x\\..\\y"), "\\\\server\\share\\y");
        assert_eq!(normalize("C:"), "C:.");
        assert_eq!(normalize("C:\\"), "C:\\");
        assert_eq!(normalize("C:\\..\\.."), "C:\\");
    }

    #[test]
    fn join_cases() {
        assert_eq!(join(&["C:\\base", "mods", "x.pak"]), "C:\\base\\mods\\x.pak");
        assert_eq!(join(&["C:\\base", "..\\..\\x"]), "C:\\x");
        assert_eq!(join(&["C:\\base", "C:\\Windows"]), "C:\\base\\C:\\Windows");
        assert_eq!(join(&["", ""]), ".");
        assert_eq!(join(&["//server", "share"]), "\\\\server\\share\\");
        assert_eq!(join(&["a", "", "b/"]), "a\\b\\");
    }

    #[test]
    fn resolve_cases() {
        assert_eq!(resolve(&["C:\\base\\mods"]), "C:\\base\\mods");
        assert_eq!(resolve(&["C:\\base\\mods\\"]), "C:\\base\\mods");
        assert_eq!(resolve(&["C:\\base", "a", "..", "b"]), "C:\\base\\b");
        assert_eq!(resolve(&["C:\\base", "D:\\x"]), "D:\\x");
        assert_eq!(resolve(&["C:/base/mods/../../etc"]), "C:\\etc");
        assert_eq!(resolve(&["C:\\"]), "C:\\");
    }

    /// A drive-relative path resolves against the working folder on its own
    /// drive and from the root of any other drive, so on another drive it is
    /// outside the folder it follows (an archive entry named "Q:x").
    #[test]
    fn drive_relative_paths_resolve_from_the_working_folder_or_the_root() {
        let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        let c = cwd.as_bytes();
        if !(c.len() >= 3 && is_device_root(c[0]) && c[1] == COLON && c[2] == BACK) {
            return;
        }
        assert_eq!(resolve1(&format!("{}x", &cwd[..2])), join2(&cwd, "x"));
        let other = if c[0].eq_ignore_ascii_case(&b'Q') { "R:" } else { "Q:" };
        let entry = format!("{other}x");
        let resolved = resolve(&["C:\\base", entry.as_str()]);
        assert_eq!(resolved, format!("{other}\\x"));
        assert!(!crate::path_safety::is_path_within("C:\\base", &resolved));
    }

    #[test]
    fn dirname_basename_extname() {
        assert_eq!(dirname("C:\\a\\b.pak"), "C:\\a");
        assert_eq!(dirname("C:\\a"), "C:\\");
        assert_eq!(dirname("C:\\"), "C:\\");
        assert_eq!(dirname("a"), ".");
        assert_eq!(dirname("a/b/"), "a");
        assert_eq!(basename("C:\\a\\b.pak"), "b.pak");
        assert_eq!(basename("C:\\a\\b\\"), "b");
        assert_eq!(basename("C:"), "");
        assert_eq!(basename_without("x/y.pak", ".pak"), "y");
        assert_eq!(basename_without("x/.pak", ".pak"), ".pak");
        assert_eq!(extname("a.pak"), ".pak");
        assert_eq!(extname("a.pak.disabled"), ".disabled");
        assert_eq!(extname(".hidden"), "");
        assert_eq!(extname("a."), ".");
        assert_eq!(extname("C:\\x\\.."), "");
        assert_eq!(extname("noext"), "");
    }

    #[test]
    fn relative_cases() {
        assert_eq!(relative("C:\\a\\b", "C:\\a\\b\\c\\d"), "c\\d");
        assert_eq!(relative("C:\\a\\b", "C:\\a\\x"), "..\\x");
        assert_eq!(relative("C:\\A\\b", "c:\\a\\B\\x"), "x");
        assert_eq!(relative("C:\\a", "D:\\b"), "D:\\b");
        assert_eq!(relative("C:\\a\\b", "C:\\a\\b"), "");
        assert_eq!(relative("C:\\", "C:\\foo"), "foo");
        assert_eq!(relative("C:\\foo\\bar", "C:\\"), "..\\..");
    }

    /// As with JS toLowerCase, İ is the only letter whose lower case has
    /// another UTF-16 length, so `relative` takes Node's segment-by-segment
    /// branch for exactly the paths Node does.
    #[test]
    fn only_dotted_capital_i_changes_utf16_length_in_lower_case() {
        let changed: Vec<char> = (0..=0x10FFFF)
            .filter_map(char::from_u32)
            .filter(|c| c.to_lowercase().map(char::len_utf16).sum::<usize>() != c.len_utf16())
            .collect();
        assert_eq!(changed, ['\u{130}']);
    }

    /// Expected values from Node 24's path.win32.relative (Electron 42's).
    #[test]
    fn relative_compares_letters_as_node_does() {
        // Lower-cased, these change their UTF-8 length but not their UTF-16
        // one: compared and cut on UTF-16 units, never inside a character.
        assert_eq!(relative("C:\\ⱥ", "C:\\Ⱥ\\ẞ"), "ẞ");
        assert_eq!(relative("C:\\ẞ\\aȺ", "C:\\ẞ\\bȺ\\HZMM Manager.exe"), "..\\bȺ\\HZMM Manager.exe");
        assert_eq!(relative("C:\\ẞ\\aȺ", "C:\\ẞ\\aȺ\\HZMM Manager.exe"), "HZMM Manager.exe");
        assert_eq!(relative("C:\\\u{212A}", "C:\\k\\x"), "x");
        assert_eq!(relative("C:\\ß\\x", "C:\\ẞ\\x\\Ⱥ"), "Ⱥ");
        assert_eq!(relative("C:\\Ä\\x", "C:\\ä\\y"), "..\\y");
        assert_eq!(relative("C:\\", "C:\\Ⱥ"), "Ⱥ");
        assert_eq!(relative("C:\\Ⱥ\\ẞ", "C:\\"), "..\\..");
        assert_eq!(relative("\\\\server\\share\\Ⱥ", "\\\\SERVER\\share\\ⱥ\\x"), "x");
        // Characters outside the BMP are two units each.
        assert_eq!(relative("C:\\𐐀\\a", "C:\\𐐨\\a\\b"), "b");
        assert_eq!(relative("C:\\a", "C:\\𐐀"), "..\\𐐀");
        // İ lower-cases to two units: compared a segment at a time.
        let paks = "D:\\Игры\\HumanitZ\\Content\\Paks";
        assert_eq!(relative(paks, "D:\\Игры\\HumanitZ\\Content\\Paks\\İx"), "İx");
        assert_eq!(relative(paks, "D:\\ИГРЫ\\HumanitZ\\Content\\Paks\\İx\\deep"), "İx\\deep");
        assert_eq!(relative("C:\\İ\\a", "C:\\İ\\b"), "..\\b");
        assert_eq!(relative("C:\\İ\\a\\b", "C:\\İ"), "..\\..");
        assert_eq!(relative("C:\\İ", "D:\\x"), "D:\\x");
        assert_eq!(relative("C:\\İ\\A", "C:\\İ\\a"), "");
        assert_eq!(relative("C:\\", "C:\\İ"), "İ");
        assert_eq!(relative("C:\\İ\\x", "C:\\"), "..\\..");
        assert_eq!(relative("\\\\server\\share\\İ", "\\\\server\\share\\İ\\x"), "x");
    }

    #[test]
    fn absolute() {
        assert!(is_absolute("C:\\x"));
        assert!(is_absolute("C:/x"));
        assert!(is_absolute("\\x"));
        assert!(!is_absolute("C:x"));
        assert!(!is_absolute("x"));
    }

    #[test]
    fn posix() {
        assert_eq!(posix_normalize("a/./b/../c/"), "a/c/");
        assert_eq!(posix_normalize("../a"), "../a");
        assert_eq!(posix_normalize("/../a"), "/a");
        assert_eq!(posix_basename("a/b/c.pak"), "c.pak");
        assert_eq!(posix_dirname("a/b/c.pak"), "a/b");
        assert_eq!(posix_dirname("c.pak"), ".");
        assert_eq!(posix_extname("a/b.lua"), ".lua");
    }

    /// Expected values from Node 24's path.posix.dirname (Electron 42's).
    #[test]
    fn posix_dirname_drops_one_slash_of_a_run() {
        for (path, dir) in [
            ("a//b", "a/"),
            ("a///b", "a//"),
            ("//a", "//"),
            ("//a//b", "//a/"),
            ("/a/b//", "/a"),
            ("a/b//c//", "a/b/"),
            ("x/ue4ss//UE4SS.dll", "x/ue4ss/"),
            ("/", "/"),
            ("//", "/"),
            ("///", "/"),
            ("/a", "/"),
            ("/a/", "/"),
            ("/..", "/"),
            ("a", "."),
            ("a/", "."),
            ("", "."),
            ("..", "."),
        ] {
            assert_eq!(posix_dirname(path), dir, "{path}");
        }
    }

    /// An archive whose entries carry "//" after UE4SS's folder: the bundled
    /// UE4SS is told from the archive's own mod as 1.x told them.
    #[test]
    fn bundled_ue4ss_entries_after_a_double_slash() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let sub = names(&[
            "Win64/dwmapi.dll",
            "Win64/ue4ss//UE4SS.dll",
            "Win64/ue4ss//UE4SS-settings.ini",
            "Win64/ue4ss//Mods/mods.txt",
            "Win64/ue4ss//Mods/BPModLoaderMod/Scripts/main.lua",
            "Win64/ue4ss//Mods/MyMod/Scripts/main.lua",
        ]);
        assert_eq!(crate::archive::find_bundled_ue4ss_entries(&sub), sub[..5].to_vec());
        let flat = names(&[
            "Win64//dwmapi.dll",
            "Win64//UE4SS.dll",
            "Win64//UE4SS-settings.ini",
            "Win64//Mods/mods.txt",
            "Win64//Mods/Keybinds/Scripts/main.lua",
            "Win64//Mods/MyMod/Scripts/main.lua",
        ]);
        assert_eq!(crate::archive::find_bundled_ue4ss_entries(&flat), flat[..5].to_vec());
    }

    /// Expected values from Node 24's path.win32.resolve / relative (Electron
    /// 42's): `\\?\` and `\\.\` are a device of their own, not a UNC server.
    #[test]
    fn resolve_device_roots() {
        for (path, want) in [
            ("\\\\?\\C:\\", "\\\\?\\C:"),
            ("\\\\.\\c:\\", "\\\\.\\c:"),
            ("\\\\?\\C:", "\\\\?\\C:"),
            ("\\\\?\\C:\\x\\", "\\\\?\\C:\\x"),
            ("\\\\?\\C:\\..\\x", "\\\\?\\x"),
            ("\\\\?\\C:\\Games\\..\\..\\x", "\\\\?\\x"),
            ("\\\\?\\\\C:\\x", "\\\\?\\C:\\x"),
            ("//?/C:/Games/HumanitZ", "\\\\?\\C:\\Games\\HumanitZ"),
            ("\\\\?\\UNC\\server\\share\\x", "\\\\?\\UNC\\server\\share\\x"),
            ("\\\\.\\PHYSICALDRIVE0", "\\\\.\\PHYSICALDRIVE0"),
            ("\\\\.\\pipe\\name", "\\\\.\\pipe\\name"),
            // Only "." and "?" make a device: these are UNC servers.
            ("\\\\..\\x\\y", "\\\\..\\x\\y"),
            ("\\\\?x\\y\\z", "\\\\?x\\y\\z"),
        ] {
            assert_eq!(resolve1(path), want, "{path}");
        }
        assert_eq!(resolve(&["\\\\?\\C:\\a", "b"]), "\\\\?\\C:\\a\\b");
        assert_eq!(resolve(&["\\\\?\\C:\\a", "..\\..\\..\\b"]), "\\\\?\\b");
        assert_eq!(resolve(&["C:\\x", "\\\\?\\C:\\y"]), "\\\\?\\C:\\y");
        assert_eq!(resolve(&["\\\\?\\c:\\a", "\\\\?\\C:\\b", "d"]), "\\\\?\\C:\\b\\d");
        assert_eq!(resolve(&["\\\\?\\C:\\a", "\\\\server\\share\\b"]), "\\\\server\\share\\b");
        assert_eq!(resolve(&["\\\\server\\share\\a", "\\\\?\\C:\\b"]), "\\\\?\\C:\\b");

        assert_eq!(relative("\\\\?\\C:\\a\\b", "\\\\?\\C:\\"), "..\\..");
        assert_eq!(relative("\\\\?\\C:\\", "\\\\?\\C:\\a"), "a");
        assert_eq!(relative("\\\\.\\c:\\x", "\\\\.\\c:\\"), "..");
        assert_eq!(relative("\\\\?\\C:\\a", "\\\\?\\C:\\b"), "..\\b");
        assert_eq!(relative("C:\\a", "\\\\?\\C:\\a"), "\\\\?\\C:\\a");
    }

    /// Expected values from Node 24's path.win32.normalize (Electron 42's):
    /// device roots, and the colons and reserved device names a relative
    /// path keeps behind `.\` (CVE-2024-36139).
    #[test]
    fn normalize_device_roots_colons_and_reserved_names() {
        for (path, want) in [
            ("\\\\?\\C:\\a\\..\\..\\b", "\\\\?\\b"),
            ("//?/C:/x/../y", "\\\\?\\C:\\y"),
            ("\\\\?\\C:", "\\\\?\\C:"),
            ("\\\\.\\PHYSICALDRIVE0", "\\\\.\\PHYSICALDRIVE0"),
            ("\\\\?\\UNC\\server\\share\\..\\x", "\\\\?\\UNC\\server\\x"),
            ("\\\\?\\COM1:", "\\\\?\\COM1:\\"),
            ("\\\\.\\COM1:\\x\\..\\y", "\\\\?\\COM1:\\y"),
            ("\\\\?\\", "\\?\\"),
            ("a/../C:x", ".\\C:x"),
            ("a/../../C:/x", ".\\..\\C:\\x"),
            ("./COM1:", ".\\COM1:"),
            ("x/COM1:", ".\\x\\COM1:"),
            ("COM1:", ".\\COM1:."),
            ("com1:x", ".\\com1:x"),
            ("COM1:\\x", ".\\COM1:x"),
            ("LPT1:/a/../b", ".\\LPT1:b"),
            ("COM\u{b9}:", ".\\COM\u{b9}:."),
            // Without a colon Node checks the path less its last UTF-16 unit.
            ("CONx", ".\\CONx"),
            ("nul1", ".\\nul1"),
            ("CON", "CON"),
            ("CON😀", "CON😀"),
            ("con.txt", "con.txt"),
            ("C:x", "C:x"),
            ("x:", "x:."),
            ("x:/y", "x:\\y"),
            ("a:b", "a:b"),
            ("a/b:c", "a\\b:c"),
            ("Ⱥ:x", "Ⱥ:x"),
        ] {
            assert_eq!(normalize(path), want, "{path}");
        }
    }

    /// Expected values from Node 24's path.win32.join and resolve: the two
    /// agree on a device root, and a part naming a reserved device before a
    /// colon leaves the joined path unnormalized.
    #[test]
    fn join_device_roots_colons_and_reserved_names() {
        let cases: &[(&[&str], &str)] = &[
            (&["\\\\?\\C:\\a", "..\\..\\..\\b"], "\\\\?\\b"),
            (&["a", "b:", "c"], ".\\a\\b:\\c"),
            (&["a", "..", "C:x"], ".\\C:x"),
            (&["C:\\a", "COM1:"], "C:\\a\\COM1:"),
            (&["C:\\a\\..", "nul:x"], "C:\\a\\..\\nul:x"),
            (&["a", "COM1:/b/../c"], "a\\COM1:\\b\\..\\c"),
            (&["C:\\x", "x/COM1:/y"], "C:\\x\\x\\COM1:\\y"),
        ];
        for &(parts, want) in cases {
            assert_eq!(join(parts), want, "{parts:?}");
        }
        assert_eq!(resolve(&["\\\\?\\C:\\a", "..\\..\\..\\b"]), join(&["\\\\?\\C:\\a", "..\\..\\..\\b"]));
        assert_eq!(resolve(&["C:\\base", "COM1:"]), "C:\\base\\COM1:");
        assert_eq!(resolve(&["C:\\base", "a/../C:x"]), "C:\\base\\C:x");
    }

    /// Expected values from Node 24's path.win32.toNamespacedPath.
    #[test]
    fn namespaced_paths() {
        for (path, want) in [
            ("C:\\Games\\notes.ini.", "\\\\?\\C:\\Games\\notes.ini."),
            ("C:/Games/x/../notes.ini ", "\\\\?\\C:\\Games\\notes.ini "),
            ("\\\\server\\share\\x.", "\\\\?\\UNC\\server\\share\\x."),
            ("\\\\?\\C:\\x\\..\\y", "\\\\?\\C:\\y"),
            ("\\\\.\\pipe\\x", "\\\\.\\pipe\\x"),
            ("C:\\", "\\\\?\\C:\\"),
            ("C:\\a\\", "\\\\?\\C:\\a"),
            ("", ""),
        ] {
            assert_eq!(to_namespaced_path(path), want, "{path}");
        }
    }
}
