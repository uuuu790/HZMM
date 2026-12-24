//! components/common/utils.js and the Nexus modals' own size / date
//! helpers: sizes, counts, versions and dates as the pages show them.

use super::nexus_view::date_ms;
use crate::{js, locale_fmt};
use serde_json::Value;

/// formatBytes: `1.5 MB`, at most one decimal (`1 KB`, not `1.0 KB`).
/// Nothing, zero or a negative size is `0 B`; GB is the largest unit (the JS
/// printed "undefined" past it and for sizes under a byte).
pub fn format_bytes(bytes: f64) -> String {
    const SIZES: [&str; 4] = ["B", "KB", "MB", "GB"];
    if !(bytes > 0.0) {
        return "0 B".into();
    }
    let i = (bytes.ln() / 1024f64.ln()).floor().clamp(0.0, 3.0) as usize;
    let rounded: f64 = js::to_fixed_any(bytes / 1024f64.powi(i as i32), 1).parse().unwrap_or(0.0);
    format!("{} {}", js::number_to_string(rounded), SIZES[i])
}

/// The Nexus modals' formatBytes: `1.25 GB`, `3.4 MB`, `512 KB`, `100 B`;
/// `—` when the size is unknown (0).
pub fn format_file_size(n: f64) -> String {
    const KB: f64 = 1024.0;
    if n == 0.0 || n.is_nan() {
        "—".into()
    } else if n >= KB * KB * KB {
        format!("{} GB", js::to_fixed_any(n / (KB * KB * KB), 2))
    } else if n >= KB * KB {
        format!("{} MB", js::to_fixed_any(n / (KB * KB), 1))
    } else if n >= KB {
        format!("{} KB", js::to_fixed_any(n / KB, 0))
    } else {
        format!("{} B", js::number_to_string(n))
    }
}

/// Round first, then pick the precision, so 9,999 reads `10k`, not `10.0k`.
fn compact_count(n: f64, div: f64, unit: &str) -> String {
    let v = n / div;
    let one_decimal = js::math_round(v * 10.0) / 10.0;
    if one_decimal < 10.0 {
        format!("{}{unit}", js::to_fixed_any(one_decimal, 1))
    } else {
        format!("{}{unit}", js::number_to_string(js::math_round(v)))
    }
}

/// formatCount: `1.2k` / `3.4M` / `567`; `—` when there is no number.
pub fn format_count(n: Option<f64>) -> String {
    let Some(n) = n.filter(|n| !n.is_nan()) else { return "—".into() };
    // 999,500+ would round to `1000k`: it is `1.0M` instead.
    if n >= 1_000_000.0 || js::math_round(n / 1000.0) >= 1000.0 {
        compact_count(n, 1_000_000.0, "M")
    } else if n >= 1000.0 {
        compact_count(n, 1000.0, "k")
    } else {
        js::number_to_string(n)
    }
}

/// A release version as the player reads it: one leading `v`, whether or not
/// the tag it came from (`v1.7.4`) already has it.
pub fn version_label(version: &str) -> String {
    let text = js::trim(version);
    if text.is_empty() || text.starts_with(['v', 'V']) {
        text.to_string()
    } else {
        format!("v{text}")
    }
}

/// formatVersionTag: `v` + the version without its own leading v / V.
pub fn format_version_tag(version: &str) -> String {
    let s = js::trim(version);
    if s.is_empty() {
        String::new()
    } else {
        format!("v{}", s.strip_prefix(['v', 'V']).unwrap_or(s))
    }
}

/// `new Date(date).toLocaleString()` for a stored date (an ISO string): the
/// OS short date and time; `—` when unreadable.
pub fn format_local_date_time(date: &Value) -> String {
    match date_ms(date) {
        ms if ms == 0.0 => "—".into(),
        ms => locale_fmt::short_date_time(ms as i64),
    }
}
/// formatDate: unix seconds as the OS short date; `—` for none.
pub fn format_date(unix_seconds: f64) -> String {
    if unix_seconds == 0.0 || unix_seconds.is_nan() {
        return "—".into();
    }
    locale_fmt::short_date((unix_seconds * 1000.0) as i64)
}

/// The Nexus modals' formatDate: a Nexus date (unix seconds or an ISO
/// string) as the OS short date; `—` when missing or unreadable (the JS
/// showed "Invalid Date" for an unreadable string).
pub fn format_nexus_date(ts: &Value) -> String {
    match date_ms(ts) {
        ms if ms == 0.0 => "—".into(),
        ms => locale_fmt::short_date(ms as i64),
    }
}

/// knownPercent: download progress carries 0–100, or -1 when the total size
/// is unknown. None for anything that is not a known percentage (an
/// indeterminate bar, not `-1%`).
pub fn known_percent(p: f64) -> Option<f64> {
    (p.is_finite() && p >= 0.0).then(|| p.min(100.0))
}

/// Backup timestamps are filename-safe ISO (`2026-01-02T03-04-05`, `auto_`
/// in front for auto backups without metadata) → `2026/01/02 03:04:05`.
/// A string without a date comes back as it is.
pub fn format_backup_timestamp(ts: &str, date_only: bool) -> String {
    let Some(m) = re!(r"(\d{4})-(\d{2})-(\d{2})(?:T(\d{2})-(\d{2})-(\d{2}))?").exec(ts) else {
        return ts.to_string();
    };
    let date = format!("{}/{}/{}", m.at(1), m.at(2), m.at(3));
    match m.get(4) {
        Some(h) if !date_only => format!("{date} {h}:{}:{}", m.at(5), m.at(6)),
        _ => date,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn version_labels() {
        // GitHub's tag_name is "v1.7.4": the sidebar pill used to read "vv1.7.4".
        assert_eq!(version_label("v1.7.4"), "v1.7.4");
        assert_eq!(version_label("V2.0.0"), "V2.0.0");
        assert_eq!(version_label("1.7.4"), "v1.7.4");
        assert_eq!(version_label(" 1.7.4 "), "v1.7.4");
        assert_eq!(version_label(""), "");
        assert_eq!(version_label("  "), "");
        assert_eq!(format_version_tag("V1.8.0"), "v1.8.0");
        assert_eq!(format_version_tag("1.8.0"), "v1.8.0");
        assert_eq!(format_version_tag(" "), "");
    }

    #[test]
    fn counts() {
        assert_eq!(format_count(Some(2070424.0)), "2.1M");
        assert_eq!(format_count(Some(4322.0)), "4.3k");
        assert_eq!(format_count(Some(12000000.0)), "12M");
        assert_eq!(format_count(Some(15000.0)), "15k");
        assert_eq!(format_count(Some(9999.0)), "10k");
        assert_eq!(format_count(Some(999950.0)), "1.0M");
        assert_eq!(format_count(Some(9999999.0)), "10M");
        assert_eq!(format_count(Some(50.0)), "50");
        assert_eq!(format_count(Some(f64::NAN)), "—");
        assert_eq!(format_count(None), "—");
    }

    #[test]
    fn dates() {
        let out = format_date(1715710825.0);
        assert!(!out.is_empty() && out != "—");
        assert_eq!(format_date(0.0), "—");
        assert_eq!(format_date(f64::NAN), "—");
        assert_eq!(format_nexus_date(&json!(1715710825)), format_date(1715710825.0));
        assert_ne!(format_nexus_date(&json!("2026-04-17T15:31:48Z")), "—");
        assert_eq!(format_nexus_date(&json!("not a date")), "—");
        assert_eq!(format_nexus_date(&json!(null)), "—");
    }

    #[test]
    fn sizes() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(f64::NAN), "0 B");
        assert_eq!(format_bytes(500.0), "500 B");
        assert_eq!(format_bytes(1024.0), "1 KB");
        assert_eq!(format_bytes(1536.0), "1.5 KB");
        assert_eq!(format_bytes(5.0 * 1024.0 * 1024.0), "5 MB");
        assert_eq!(format_bytes(3.0 * 1024f64.powi(4)), "3072 GB");
        assert_eq!(format_file_size(0.0), "—");
        assert_eq!(format_file_size(100.0), "100 B");
        assert_eq!(format_file_size(2048.0), "2 KB");
        assert_eq!(format_file_size(3.5 * 1024.0 * 1024.0), "3.5 MB");
        assert_eq!(format_file_size(1.25 * 1024f64.powi(3)), "1.25 GB");
    }

    #[test]
    fn percents_and_backup_stamps() {
        assert_eq!(known_percent(42.0), Some(42.0));
        assert_eq!(known_percent(150.0), Some(100.0));
        assert_eq!(known_percent(-1.0), None);
        assert_eq!(known_percent(f64::NAN), None);
        assert_eq!(format_backup_timestamp("2026-01-02T03-04-05", false), "2026/01/02 03:04:05");
        assert_eq!(format_backup_timestamp("auto_2026-01-02T03-04-05", true), "2026/01/02");
        assert_eq!(format_backup_timestamp("2026-01-02", false), "2026/01/02");
        assert_eq!(format_backup_timestamp("manual", false), "manual");
    }
}
