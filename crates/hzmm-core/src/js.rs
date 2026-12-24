//! Small JavaScript behaviors the Electron version relied on, kept exact where
//! the result is shown or stored: String.prototype.trim, slicing by UTF-16
//! units, Number.prototype.toFixed and encodeURIComponent.

/// JS `\s` / trim(): WhiteSpace and LineTerminator code points.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_whitespace)
}

pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `s.slice(0, max)` in UTF-16 units, never splitting a character.
pub fn slice_utf16(s: &str, max: usize) -> &str {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &s[..i];
        }
    }
    s
}

/// `x.toFixed(digits)` for finite x below 1e21: ties round away from zero,
/// on the double's exact decimal value.
pub fn to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() {
        return if x.is_nan() { "NaN".into() } else if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let neg = x < 0.0;
    // 1100 places hold any double's expansion exactly.
    let exact = format!("{:.1100}", x.abs());
    let (int_part, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut digits_vec: Vec<u8> = int_part.bytes().chain(frac.bytes().take(digits)).map(|b| b - b'0').collect();
    let round_up = frac.as_bytes().get(digits).is_some_and(|d| *d >= b'5');
    if round_up {
        let mut i = digits_vec.len();
        loop {
            if i == 0 {
                digits_vec.insert(0, 1);
                break;
            }
            i -= 1;
            if digits_vec[i] == 9 {
                digits_vec[i] = 0;
            } else {
                digits_vec[i] += 1;
                break;
            }
        }
    }
    let int_len = digits_vec.len() - digits;
    let mut out = String::new();
    // A number below zero keeps its sign even when every digit rounds to 0
    // (`(-0.004).toFixed(2)` is "-0.00"); -0 is not below zero ("0.00").
    if neg {
        out.push('-');
    }
    for d in &digits_vec[..int_len] {
        out.push((b'0' + d) as char);
    }
    if digits > 0 {
        out.push('.');
        for d in &digits_vec[int_len..] {
            out.push((b'0' + d) as char);
        }
    }
    out
}

/// encodeURIComponent (input is valid UTF-8, so it never throws).
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `parseInt(s)` with no radix: leading whitespace, a sign, `0x` for hex,
/// then as many digits as there are. None where JS gives NaN (and past i64).
pub fn parse_int(s: &str) -> Option<i64> {
    let t = trim_start(s);
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let (radix, t) = if t.len() >= 2 && (t.starts_with("0x") || t.starts_with("0X")) { (16, &t[2..]) } else { (10, t) };
    let end = t.find(|c: char| !c.is_digit(radix)).unwrap_or(t.len());
    if end == 0 {
        return None;
    }
    let v = i64::from_str_radix(&t[..end], radix).ok()?;
    Some(if neg { -v } else { v })
}

/// decodeURIComponent; None where JS throws (bad escapes, invalid UTF-8).
pub fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// ASCII punctuation and symbols in the order ICU's root collation puts them
/// (all of them before the digits, the digits before the letters).
const PUNCT_ORDER: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// A character's primary weight and whether it is an upper-case letter.
/// None: ignored (control characters).
fn collation_key(c: char) -> Option<(u32, bool)> {
    Some(match c {
        '\t' => (1, false),
        '\n' => (2, false),
        '\u{b}' => (3, false),
        '\u{c}' => (4, false),
        '\r' => (5, false),
        '\u{85}' => (6, false),
        ' ' => (7, false),
        '0'..='9' => (100 + (c as u32 - '0' as u32), false),
        'a'..='z' => (200 + (c as u32 - 'a' as u32), false),
        'A'..='Z' => (200 + (c as u32 - 'A' as u32), true),
        c if c.is_control() => return None,
        c if c.is_ascii() => (10 + PUNCT_ORDER.find(c).unwrap_or(PUNCT_ORDER.len()) as u32, false),
        c => {
            let lower = c.to_lowercase().next().unwrap_or(c);
            (1000 + lower as u32, lower != c)
        }
    })
}

/// `a.localeCompare(b)`: ICU's collation in Chromium's application locale
/// (collator.rs), the order 1.x's window gave mod names. 1.x's main process
/// sorted backup names and timestamps in the regional format's locale, which
/// orders those timestamped names the same. Where Windows has no ICU, the
/// model of ICU's root order ([`root_compare`]). Either way a total order,
/// never a mix of the two.
pub fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    match crate::collator::display_language() {
        Some(collator) => collator.lock().unwrap_or_else(std::sync::PoisonError::into_inner).compare(a, b),
        None => root_compare(a, b),
    }
}

/// `a.localeCompare(b)` as ICU's root collation orders ASCII text: letters
/// before case (`a` < `B`), lower case first when that is all that differs
/// (`a` < `A`), punctuation before digits before letters. Other characters
/// come after the letters, by code point (accents are not folded onto their
/// letter, as ICU would).
pub fn root_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let keys = |s: &str| s.chars().filter_map(collation_key).collect::<Vec<_>>();
    let (ka, kb) = (keys(a), keys(b));
    ka.iter().map(|k| k.0).cmp(kb.iter().map(|k| k.0)).then_with(|| ka.iter().map(|k| k.1).cmp(kb.iter().map(|k| k.1)))
}

/// `String(x)` for a double (Number.prototype.toString): the shortest digits
/// that read back as `x`, plain from 1e-6 up to 1e21, exponent form outside.
pub fn number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    // `{:e}` prints the shortest round-trip digits: "1.2345e3", "5e-7".
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    if k <= n && n <= 21 {
        out.push_str(&digits);
        out.push_str(&"0".repeat((n - k) as usize));
    } else if 0 < n && n <= 21 {
        out.push_str(&digits[..n as usize]);
        out.push('.');
        out.push_str(&digits[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-n) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let e = n - 1;
        out.push('e');
        out.push(if e < 0 { '-' } else { '+' });
        out.push_str(&e.abs().to_string());
    }
    out
}

/// `x.toFixed(digits)` for any double: past 1e21 JS gives `String(x)`.
pub fn to_fixed_any(x: f64, digits: usize) -> String {
    if x.is_finite() && x.abs() >= 1e21 {
        number_to_string(x)
    } else {
        to_fixed(x, digits)
    }
}

/// `Number(s)` for a string: blank is 0, otherwise a decimal numeral (with
/// `Infinity`), `0x` / `0o` / `0b` integers, or NaN.
pub fn number_from_str(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'-' => (-1.0, &t[1..]),
        b'+' => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    let radix = match body.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 10,
    };
    if radix != 10 {
        // No sign allowed in front of a prefixed integer.
        let digits = &body[2..];
        if sign < 0.0 || t.starts_with('+') || digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return f64::NAN;
        }
        return digits.chars().fold(0.0, |acc, c| acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0)));
    }
    // A decimal numeral: digits, one dot, an exponent — nothing Rust adds
    // on top (`inf`, `nan`).
    let b = body.as_bytes();
    let mut i = 0;
    let int_digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    i += int_digits;
    let mut frac_digits = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        frac_digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        i += frac_digits;
    }
    if int_digits + frac_digits == 0 {
        return f64::NAN;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exp_digits == 0 {
            return f64::NAN;
        }
        i += exp_digits;
    }
    if i != b.len() {
        return f64::NAN;
    }
    sign * body.parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseFloat(s)`: leading whitespace, then the longest decimal numeral at
/// the start (a sign, digits, one dot, an exponent that has digits, or
/// `Infinity`); NaN when there is none. `"12px"` is 12, `"1e"` is 1.
pub fn parse_float(s: &str) -> f64 {
    let t = trim_start(s);
    let b = t.as_bytes();
    let (sign, mut i) = match b.first() {
        Some(b'-') => (-1.0, 1),
        Some(b'+') => (1.0, 1),
        _ => (1.0, 0),
    };
    if t[i..].starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let start = i;
    let int_digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    i += int_digits;
    let mut frac_digits = 0;
    if b.get(i) == Some(&b'.') {
        frac_digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if int_digits + frac_digits > 0 {
            i += 1 + frac_digits;
        }
    }
    if int_digits + frac_digits == 0 {
        return f64::NAN;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp_digits = b[j..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exp_digits > 0 {
            i = j + exp_digits;
        }
    }
    sign * t[start..i].parse::<f64>().unwrap_or(f64::NAN)
}

/// `Math.round(x)`: halves round up (toward +∞).
pub fn math_round(x: f64) -> f64 {
    let r = x.floor();
    if x - r >= 0.5 {
        r + 1.0
    } else {
        r
    }
}

/// `Math.max(a, b)`: NaN if either is NaN.
pub fn math_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `Math.min(a, b)`: NaN if either is NaN.
pub fn math_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// `String(v)` for a JSON value: arrays join their items with "," (null as
/// ""), objects are "[object Object]".
pub fn value_to_string(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            a.iter().map(|x| if x.is_null() { String::new() } else { value_to_string(x) }).collect::<Vec<_>>().join(",")
        }
        Value::Object(_) => "[object Object]".into(),
    }
}

/// A property key JS orders as an array index ("0", "42"; not "01" or "-1").
pub fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    (n < u64::from(u32::MAX)).then_some(n as u32)
}

/// `Object.entries(v)` for a JSON object or array, in JS property order:
/// array-index keys first, ascending, then the rest as written. Anything
/// else has no entries.
pub fn object_entries(v: &serde_json::Value) -> Vec<(String, &serde_json::Value)> {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            let mut indexed: Vec<(u32, &String, &Value)> = Vec::new();
            let mut rest: Vec<(String, &Value)> = Vec::new();
            for (k, x) in m {
                match array_index(k) {
                    Some(n) => indexed.push((n, k, x)),
                    None => rest.push((k.clone(), x)),
                }
            }
            indexed.sort_by_key(|(n, _, _)| *n);
            indexed.into_iter().map(|(_, k, x)| (k.clone(), x)).chain(rest).collect()
        }
        Value::Array(a) => a.iter().enumerate().map(|(i, x)| (i.to_string(), x)).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_like_js() {
        assert_eq!(number_to_string(3.0), "3");
        assert_eq!(number_to_string(-2.5), "-2.5");
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(number_to_string(123456789012345680000.0), "123456789012345680000");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(0.000001), "0.000001");
        assert_eq!(number_to_string(1.5e-10), "1.5e-10");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(to_fixed_any(1e21, 1), "1e+21");
        assert_eq!(to_fixed_any(3.0, 1), "3.0");
    }

    #[test]
    fn number_from_str_matches_js() {
        assert_eq!(number_from_str(" 12 "), 12.0);
        assert_eq!(number_from_str(""), 0.0);
        assert_eq!(number_from_str("-.5"), -0.5);
        assert_eq!(number_from_str("5."), 5.0);
        assert_eq!(number_from_str("1e3"), 1000.0);
        assert_eq!(number_from_str("0x10"), 16.0);
        assert_eq!(number_from_str("-Infinity"), f64::NEG_INFINITY);
        assert!(number_from_str("1e999").is_infinite());
        for bad in ["inf", "nan", "1,5", "ten", "-0x10", "1e", ".", "1_0"] {
            assert!(number_from_str(bad).is_nan(), "{bad}");
        }
        assert_eq!(math_round(-2.5), -2.0);
        assert_eq!(math_round(2.5), 3.0);
        assert_eq!(math_round(0.49999999999999994), 0.0);
        assert!(math_max(f64::NAN, 1.0).is_nan());
    }

    #[test]
    fn parse_float_reads_the_number_at_the_start() {
        assert_eq!(parse_float(" 12px"), 12.0);
        assert_eq!(parse_float("-.5e1x"), -5.0);
        assert_eq!(parse_float("1."), 1.0);
        assert_eq!(parse_float("1.e2"), 100.0);
        assert_eq!(parse_float("1e"), 1.0);
        assert_eq!(parse_float("1e+"), 1.0);
        assert_eq!(parse_float("+3, H = 4"), 3.0);
        assert_eq!(parse_float("Infinityx"), f64::INFINITY);
        for bad in ["", "x1", ".", "-", "+.e5", "inf", "0x"] {
            let n = parse_float(bad);
            assert!(n.is_nan() || (bad == "0x" && n == 0.0), "{bad}");
        }
    }

    #[test]
    fn values_and_keys_like_js() {
        use serde_json::json;
        assert_eq!(value_to_string(&json!([1, null, "a", [2, 3]])), "1,,a,2,3");
        assert_eq!(value_to_string(&json!({"a": 1})), "[object Object]");
        assert_eq!(value_to_string(&json!(3.0)), "3");
        let v: serde_json::Value = serde_json::from_str(r#"{"b": 1, "10": 2, "a": 3, "2": 4, "01": 5}"#).unwrap();
        let keys: Vec<String> = object_entries(&v).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["2", "10", "b", "a", "01"]);
    }

    #[test]
    fn root_compare_orders_ascii_like_icu() {
        use std::cmp::Ordering::*;
        assert_eq!(root_compare("a", "B"), Less);
        assert_eq!(root_compare("a", "A"), Less);
        assert_eq!(root_compare("A", "a"), Greater);
        assert_eq!(root_compare("a_", "a-"), Less);
        assert_eq!(root_compare("a-", "a1"), Less);
        assert_eq!(root_compare("file10", "file2"), Less);
        assert_eq!(root_compare("Zeta", "alpha"), Greater);
        assert_eq!(root_compare("ab", "abc"), Less);
        assert_eq!(root_compare("same", "same"), Equal);
        assert_eq!(root_compare("2026-11-02T08-00-00", "2026-11-01T08-00-00_2"), Greater);
    }

    #[test]
    fn locale_compare_orders_as_every_locale_does() {
        // Only what no locale's rules change, which is what the backup names
        // count on: on a player's PC Chromium's application locale (from the
        // Windows display languages) picks the rules (Danish puts `A` before
        // `a`, Thai skips punctuation).
        use std::cmp::Ordering::*;
        assert_eq!(locale_compare("a", "B"), Less);
        assert_eq!(locale_compare("Zeta", "alpha"), Greater);
        assert_eq!(locale_compare("file10", "file2"), Less);
        assert_eq!(locale_compare("ab", "abc"), Less);
        assert_eq!(locale_compare("same", "same"), Equal);
        assert_eq!(locale_compare("2026-11-02T08-00-00", "2026-11-01T08-00-00_2"), Greater);
    }

    #[test]
    fn parse_int_matches_js() {
        assert_eq!(parse_int("789"), Some(789));
        assert_eq!(parse_int("  12abc"), Some(12));
        assert_eq!(parse_int("-5"), Some(-5));
        assert_eq!(parse_int("0x1A"), Some(26));
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int(""), None);
        assert_eq!(parse_int("1e3"), Some(1));
    }

    #[test]
    fn to_fixed_matches_js() {
        assert_eq!(to_fixed(1.25, 1), "1.3");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.05, 1), "1.1"); // 1.05 is 1.0500000000000000444…
        assert_eq!(to_fixed(1.005, 2), "1.00"); // 1.00499999999999989…
        assert_eq!(to_fixed(9.96, 1), "10.0");
        assert_eq!(to_fixed(2.0, 1), "2.0");
        assert_eq!(to_fixed(512.4, 0), "512");
        assert_eq!(to_fixed(-1.25, 1), "-1.3");
        // Below zero keeps the sign, also when every digit rounds to 0; -0 doesn't.
        assert_eq!(to_fixed(-0.04, 1), "-0.0");
        assert_eq!(to_fixed(-0.004, 2), "-0.00");
        assert_eq!(to_fixed(-0.0, 1), "0.0");
        assert_eq!(to_fixed(0.04, 1), "0.0");
    }

    #[test]
    fn trims_and_slices_like_js() {
        assert_eq!(trim("\u{feff}\u{3000} x \n"), "x");
        assert_eq!(trim("\u{85}x"), "\u{85}x");
        assert_eq!(slice_utf16("a😀b", 2), "a");
        assert_eq!(slice_utf16("a😀b", 3), "a😀");
        assert_eq!(utf16_len("a😀b"), 4);
    }

    #[test]
    fn decodes_uri_components() {
        assert_eq!(decode_uri_component("a%20b%E4%B8%AD").as_deref(), Some("a b中"));
        assert_eq!(decode_uri_component("%zz"), None);
        assert_eq!(decode_uri_component("%E4"), None);
        assert_eq!(decode_uri_component("%4"), None);
    }

    #[test]
    fn encodes_uri_components() {
        assert_eq!(encode_uri_component("{\"v\":\"1 2\"}"), "%7B%22v%22%3A%221%202%22%7D");
        assert_eq!(encode_uri_component("中!'()*-._~"), "%E4%B8%AD!'()*-._~");
    }
}
