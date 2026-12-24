//! Dates and counts as the pages print them: what `toLocaleDateString()` and
//! `toLocaleString()` gave 1.x's window, which printed in Chromium's
//! application locale (collator.rs: the Windows display language), not in the
//! regional format. A Chinese Windows with the US regional format shows
//! `2026/1/2`, not `1/2/2026`. Windows' own ICU makes them from the same
//! locale data as Chromium's; where Windows has none, its NLS formats of that
//! locale stand in.

use crate::collator::display_locale;
use crate::icu;
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use std::ffi::{c_char, c_void, CString};
use std::sync::{Mutex, OnceLock};

type OpenPatternsFn = unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void;
type ClosePatternsFn = unsafe extern "C" fn(*mut c_void);
type BestPatternFn = unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32;
type OpenDateFn = unsafe extern "C" fn(i32, i32, *const c_char, *const u16, i32, *const u16, i32, *mut i32) -> *mut c_void;
type CloseDateFn = unsafe extern "C" fn(*mut c_void);
type FormatDateFn = unsafe extern "C" fn(*const c_void, f64, *mut u16, i32, *mut c_void, *mut i32) -> i32;
type OpenNumberFn = unsafe extern "C" fn(*const u16, i32, *const c_char, *mut i32) -> *mut c_void;
type OpenResultFn = unsafe extern "C" fn(*mut i32) -> *mut c_void;
type FormatIntFn = unsafe extern "C" fn(*const c_void, i64, *mut c_void, *mut i32);
type ResultTextFn = unsafe extern "C" fn(*const c_void, *mut u16, i32, *mut i32) -> i32;

/// udat.h's UDAT_PATTERN: the pattern given, not a style.
const UDAT_PATTERN: i32 = -2;

/// `$name` from Windows' ICU as the function type `$t` its header gives it.
macro_rules! icu_fn {
    ($name:literal, $t:ty) => {
        // SAFETY: the export has the signature of the C API's header.
        unsafe { std::mem::transmute::<icu::Proc, $t>(icu::export($name)?) }
    };
}

/// The text a C API call writes into the buffer it is given.
fn text_of(write: impl FnOnce(*mut u16, i32, *mut i32) -> i32) -> Option<String> {
    let mut buf = [0u16; 128];
    let mut status = 0;
    let len = write(buf.as_mut_ptr(), buf.len() as i32, &mut status);
    let len = usize::try_from(len).ok().filter(|&len| status <= 0 && len > 0 && len <= buf.len())?;
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// A date format of one locale, open for good.
struct DateFormat {
    raw: *mut c_void,
    format: FormatDateFn,
}

impl DateFormat {
    /// The locale's own way to write the fields of a skeleton (`yMd`), as
    /// Intl.DateTimeFormat picks it.
    fn open(locale: &str, skeleton: &str) -> Option<DateFormat> {
        let open_patterns = icu_fn!(c"udatpg_open", OpenPatternsFn);
        let close_patterns = icu_fn!(c"udatpg_close", ClosePatternsFn);
        let best_pattern = icu_fn!(c"udatpg_getBestPattern", BestPatternFn);
        let open = icu_fn!(c"udat_open", OpenDateFn);
        let format = icu_fn!(c"udat_format", FormatDateFn);
        let id = CString::new(locale.replace('-', "_")).ok()?;
        let skeleton: Vec<u16> = skeleton.encode_utf16().collect();
        let mut status = 0;
        // SAFETY: a NUL-terminated locale ID and a status to write to.
        let patterns = unsafe { open_patterns(id.as_ptr(), &mut status) };
        if patterns.is_null() {
            return None;
        }
        let mut pattern = [0u16; 128];
        let mut found = 0;
        // Above zero is a failure, below zero a warning (a fallback locale).
        if status <= 0 {
            // SAFETY: an open generator and two buffers of the lengths given.
            found = unsafe {
                best_pattern(patterns, skeleton.as_ptr(), skeleton.len() as i32, pattern.as_mut_ptr(), pattern.len() as i32, &mut status)
            };
        }
        // SAFETY: opened above, closed once.
        unsafe { close_patterns(patterns) };
        if status > 0 || !(1..=pattern.len() as i32).contains(&found) {
            return None;
        }
        // The times given are already the local clock's.
        let zone: Vec<u16> = "GMT".encode_utf16().collect();
        let mut status = 0;
        // SAFETY: a NUL-terminated locale ID and buffers of the lengths given.
        let raw = unsafe {
            open(UDAT_PATTERN, UDAT_PATTERN, id.as_ptr(), zone.as_ptr(), zone.len() as i32, pattern.as_ptr(), found, &mut status)
        };
        if raw.is_null() {
            return None;
        }
        if status > 0 {
            if let Some(close) = icu::export(c"udat_close") {
                // SAFETY: udat_close, for the format opened above.
                unsafe { std::mem::transmute::<icu::Proc, CloseDateFn>(close)(raw) };
            }
            return None;
        }
        Some(DateFormat { raw, format })
    }

    /// The clock time `at` shows, in this format.
    fn text(&self, at: &DateTime<Local>) -> Option<String> {
        let clock = at.naive_local().and_utc().timestamp_millis() as f64;
        // SAFETY: an open format and a buffer of the length given.
        let text = text_of(|buf, len, status| unsafe { (self.format)(self.raw, clock, buf, len, std::ptr::null_mut(), status) })?;
        // V8 prints CLDR's narrow no-break space (before AM / PM) as a space.
        Some(text.replace('\u{202f}', " "))
    }
}

/// How one locale writes dates and counts.
struct Formats {
    date: Option<DateFormat>,
    date_time: Option<DateFormat>,
}

// SAFETY: ICU's formats aren't tied to the thread that opened them; the
// shared ones are used behind a Mutex.
unsafe impl Send for Formats {}

impl Formats {
    fn open(locale: &str) -> Formats {
        Formats { date: DateFormat::open(locale, "yMd"), date_time: DateFormat::open(locale, "yMdjms") }
    }
}

/// The window's formats, opened on first use.
fn formats() -> std::sync::MutexGuard<'static, Formats> {
    static FORMATS: OnceLock<Mutex<Formats>> = OnceLock::new();
    FORMATS.get_or_init(|| Mutex::new(Formats::open(display_locale()))).lock().unwrap_or_else(|e| e.into_inner())
}

/// The local time of a Unix time in ms; None when chrono can't place it.
fn local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

/// `new Date(ms).toLocaleDateString()`; "" for a time that can't be placed.
pub fn short_date(ms: i64) -> String {
    let Some(at) = local(ms) else { return String::new() };
    let text = formats().date.as_ref().and_then(|f| f.text(&at));
    text.or_else(|| nls::date(&at)).unwrap_or_else(|| format!("{}/{}/{}", at.month(), at.day(), at.year()))
}

/// `new Date(ms).toLocaleString()`; "" for a time that can't be placed.
pub fn short_date_time(ms: i64) -> String {
    let Some(at) = local(ms) else { return String::new() };
    if let Some(text) = formats().date_time.as_ref().and_then(|f| f.text(&at)) {
        return text;
    }
    let time = nls::time(&at).unwrap_or_else(|| format!("{:02}:{:02}:{:02}", at.hour(), at.minute(), at.second()));
    format!("{} {time}", short_date(ms))
}

/// Windows' own formats (NLS) of the window's locale.
#[cfg(windows)]
mod nls {
    use super::*;
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE};

    /// `year` as SYSTEMTIME's wYear, for the years GetDateFormatEx and
    /// GetTimeFormatEx take (1601..=30827); other years have no text here
    /// (`as u16` would turn 70000 into a valid-looking 4464).
    pub(super) fn system_year(year: i32) -> Option<u16> {
        u16::try_from(year).ok().filter(|y| (1601..=30827).contains(y))
    }

    fn system_time(at: &DateTime<Local>) -> Option<SYSTEMTIME> {
        Some(SYSTEMTIME {
            wYear: system_year(at.year())?,
            wMonth: at.month() as u16,
            wDayOfWeek: at.weekday().num_days_from_sunday() as u16,
            wDay: at.day() as u16,
            wHour: at.hour() as u16,
            wMinute: at.minute() as u16,
            wSecond: at.second() as u16,
            wMilliseconds: 0,
        })
    }

    pub(super) fn locale_name() -> Vec<u16> {
        display_locale().encode_utf16().chain([0]).collect()
    }

    fn text(buf: &[u16], len: i32) -> Option<String> {
        (len > 1).then(|| String::from_utf16_lossy(&buf[..(len - 1) as usize]))
    }

    pub(super) fn date(at: &DateTime<Local>) -> Option<String> {
        let st = system_time(at)?;
        let name = locale_name();
        let mut buf = [0u16; 128];
        // SAFETY: a NUL-terminated name, a valid time and a buffer of the length given.
        let n = unsafe {
            GetDateFormatEx(name.as_ptr(), DATE_SHORTDATE, &st, std::ptr::null(), buf.as_mut_ptr(), buf.len() as i32, std::ptr::null())
        };
        text(&buf, n)
    }

    pub(super) fn time(at: &DateTime<Local>) -> Option<String> {
        let st = system_time(at)?;
        let name = locale_name();
        let mut buf = [0u16; 128];
        // SAFETY: as in `date`.
        let n = unsafe { GetTimeFormatEx(name.as_ptr(), 0, &st, std::ptr::null(), buf.as_mut_ptr(), buf.len() as i32) };
        text(&buf, n)
    }
}

#[cfg(not(windows))]
mod nls {
    use super::*;
    pub(super) fn date(_at: &DateTime<Local>) -> Option<String> {
        None
    }
    pub(super) fn time(_at: &DateTime<Local>) -> Option<String> {
        None
    }
}

/// `n.toLocaleString()` for a whole number: its digits grouped as the
/// window's locale groups them (`1,234,567`).
pub fn group_thousands(n: i64) -> String {
    count_text(display_locale(), n).unwrap_or_else(|| group_with(n, &thousands_separator()))
}

/// ICU's number format for a locale: None where Windows has none (its C API
/// is newer than the date formats').
fn count_text(locale: &str, n: i64) -> Option<String> {
    let open = icu_fn!(c"unumf_openForSkeletonAndLocale", OpenNumberFn);
    let close = icu_fn!(c"unumf_close", ClosePatternsFn);
    let open_result = icu_fn!(c"unumf_openResult", OpenResultFn);
    let close_result = icu_fn!(c"unumf_closeResult", ClosePatternsFn);
    let format = icu_fn!(c"unumf_formatInt", FormatIntFn);
    let result_text = icu_fn!(c"unumf_resultToString", ResultTextFn);
    let id = CString::new(locale.replace('-', "_")).ok()?;
    let mut status = 0;
    // SAFETY: an empty skeleton, a NUL-terminated locale ID; what opened is
    // closed once; the calls do nothing after a failure (ICU's status rule).
    unsafe {
        let formatter = open([0u16].as_ptr(), 0, id.as_ptr(), &mut status);
        let result = open_result(&mut status);
        format(formatter, n, result, &mut status);
        let text = if status > 0 { None } else { text_of(|buf, len, status| result_text(result, buf, len, status)) };
        close_result(result);
        close(formatter);
        text
    }
}

fn thousands_separator() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_STHOUSAND};
        let name = nls::locale_name();
        let mut buf = [0u16; 8];
        // SAFETY: a NUL-terminated name and a buffer of the length given.
        let n = unsafe { GetLocaleInfoEx(name.as_ptr(), LOCALE_STHOUSAND, buf.as_mut_ptr(), buf.len() as i32) };
        if n > 1 {
            return String::from_utf16_lossy(&buf[..(n - 1) as usize]);
        }
    }
    ",".to_string()
}

fn group_with(n: i64, separator: &str) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 * separator.len() + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push_str(separator);
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_digits_by_three() {
        assert_eq!(group_with(0, ","), "0");
        assert_eq!(group_with(999, ","), "999");
        assert_eq!(group_with(1000, ","), "1,000");
        assert_eq!(group_with(1234567, ","), "1,234,567");
        assert_eq!(group_with(-1234, "."), "-1.234");
        assert_eq!(group_thousands(1234567), "1,234,567");
    }

    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(year, month, day, hour, minute, second).unwrap()
    }

    /// What Electron 42's toLocaleDateString(), toLocaleString() and a
    /// number's toLocaleString() give for the languages HZMM speaks (and
    /// two more), taken from 1.x's window: 2026-01-02 03:04:05,
    /// 2025-11-23 18:45:09, 1234567.
    #[test]
    fn each_language_writes_dates_and_counts_as_1x_did() {
        for (locale, early, late, count) in [
            ("zh-TW", ("2026/1/2", "2026/1/2 上午3:04:05"), ("2025/11/23", "2025/11/23 下午6:45:09"), "1,234,567"),
            ("en-US", ("1/2/2026", "1/2/2026, 3:04:05 AM"), ("11/23/2025", "11/23/2025, 6:45:09 PM"), "1,234,567"),
            ("en-GB", ("02/01/2026", "02/01/2026, 03:04:05"), ("23/11/2025", "23/11/2025, 18:45:09"), "1,234,567"),
            ("ja", ("2026/1/2", "2026/1/2 3:04:05"), ("2025/11/23", "2025/11/23 18:45:09"), "1,234,567"),
            ("ko", ("2026. 1. 2.", "2026. 1. 2. 오전 3:04:05"), ("2025. 11. 23.", "2025. 11. 23. 오후 6:45:09"), "1,234,567"),
            ("ru", ("02.01.2026", "02.01.2026, 03:04:05"), ("23.11.2025", "23.11.2025, 18:45:09"), "1\u{a0}234\u{a0}567"),
            ("de", ("2.1.2026", "2.1.2026, 03:04:05"), ("23.11.2025", "23.11.2025, 18:45:09"), "1.234.567"),
            ("fr", ("02/01/2026", "02/01/2026 03:04:05"), ("23/11/2025", "23/11/2025 18:45:09"), "1\u{202f}234\u{202f}567"),
            ("zh-CN", ("2026/1/2", "2026/1/2 03:04:05"), ("2025/11/23", "2025/11/23 18:45:09"), "1,234,567"),
        ] {
            let formats = Formats::open(locale);
            let (Some(date), Some(date_time)) = (formats.date, formats.date_time) else {
                assert!(icu::export(c"udat_open").is_none(), "ICU is there but {locale} didn't open");
                return;
            };
            for (time, want) in [(at(2026, 1, 2, 3, 4, 5), early), (at(2025, 11, 23, 18, 45, 9), late)] {
                assert_eq!(date.text(&time).as_deref(), Some(want.0), "{locale}");
                assert_eq!(date_time.text(&time).as_deref(), Some(want.1), "{locale}");
            }
            if let Some(text) = count_text(locale, 1234567) {
                assert_eq!(text, count, "{locale}");
            }
        }
    }

    /// This crate's tests print in en-US, whatever the regional format.
    #[test]
    fn dates_follow_the_windows_locale_not_the_regional_format() {
        let ms = at(2026, 1, 2, 3, 4, 5).timestamp_millis();
        assert_eq!(short_date(ms), "1/2/2026");
        assert!(short_date_time(ms).starts_with("1/2/2026") && short_date_time(ms).contains("3:04:05"), "{}", short_date_time(ms));
        assert_eq!(short_date(i64::MAX), "");
        assert_eq!(short_date_time(i64::MAX), "");
    }

    /// Far years keep their own number, with ICU and with the fallback
    /// (`as u16` would have printed 70000 as 4464 and 67137 as 1601).
    #[test]
    fn far_years_keep_their_year() {
        // 70000-07-01 and 67137-07-01, 00:00 UTC: the same year in any time zone.
        for (ms, year) in [(2_146_835_145_600_000, "70000"), (2_056_487_529_600_000, "67137")] {
            let date = short_date(ms);
            assert!(date.contains(year), "{date}");
            let date_time = short_date_time(ms);
            assert!(date_time.contains(year), "{date_time}");
            #[cfg(windows)]
            assert_eq!(nls::date(&local(ms).unwrap()), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_own_formats_stand_in() {
        let time = at(2026, 1, 2, 3, 4, 5);
        assert_eq!(nls::date(&time).as_deref(), Some("1/2/2026"));
        assert!(nls::time(&time).unwrap().contains("3:04:05"));
        assert_eq!(thousands_separator(), ",");
        assert_eq!(nls::system_year(1601), Some(1601));
        assert_eq!(nls::system_year(2026), Some(2026));
        assert_eq!(nls::system_year(30827), Some(30827));
        for year in [1600, 30828, 65536, 70000, 67137, 0, -1] {
            assert_eq!(nls::system_year(year), None, "{year}");
        }
    }
}
