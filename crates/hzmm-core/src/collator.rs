//! ICU collation: the order of String.prototype.localeCompare, which 1.x's
//! window got from Chromium's ICU in Chromium's application locale (the
//! first Windows display language Electron ships a locale for). 1.x's main
//! process sorted the backup lists in the regional format's locale instead;
//! HZMM's own backup names and timestamps sort the same in every locale.
//! js::locale_compare orders with Windows' own ICU (icu.rs), and with its
//! model of ICU's root order where Windows has none.

use crate::icu;
use std::cmp::Ordering;
use std::ffi::{c_char, c_void, CString};
use std::sync::{Mutex, OnceLock};

// ucol.h: UColAttribute and UColAttributeValue.
const UCOL_NORMALIZATION_MODE: i32 = 4;
const UCOL_STRENGTH: i32 = 5;
const UCOL_TERTIARY: i32 = 2;
const UCOL_ON: i32 = 17;

type OpenFn = unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type SetAttributeFn = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32);
type StrcollFn = unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32;

/// ICU's collation functions (ucol.h).
struct Api {
    open: OpenFn,
    close: CloseFn,
    set_attribute: SetAttributeFn,
    strcoll: StrcollFn,
}

/// Windows' ICU, looked up once; None where Windows has none.
fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: each export has the signature ucol.h gives it.
        unsafe {
            Some(Api {
                open: std::mem::transmute::<icu::Proc, OpenFn>(icu::export(c"ucol_open")?),
                close: std::mem::transmute::<icu::Proc, CloseFn>(icu::export(c"ucol_close")?),
                set_attribute: std::mem::transmute::<icu::Proc, SetAttributeFn>(icu::export(c"ucol_setAttribute")?),
                strcoll: std::mem::transmute::<icu::Proc, StrcollFn>(icu::export(c"ucol_strcoll")?),
            })
        }
    })
    .as_ref()
}

/// An ICU collator set up as V8 sets up the one behind localeCompare: the
/// locale's own rules at tertiary strength (accents and case count, after the
/// letters), with normalization on.
pub struct Collator {
    api: &'static Api,
    raw: *mut c_void,
}

// SAFETY: a UCollator isn't tied to the thread that opened it; the shared one
// is used behind a Mutex.
unsafe impl Send for Collator {}

impl Collator {
    /// ICU's collator for a locale ("zh-TW", "en-US"); a locale ICU doesn't
    /// know gets the root order. None where Windows has no ICU.
    pub fn open(locale: &str) -> Option<Collator> {
        let api = api()?;
        // ICU locale IDs separate their parts with `_`.
        let id = CString::new(locale.replace('-', "_")).ok()?;
        let mut status = 0;
        // SAFETY: a NUL-terminated ID and a status to write to.
        let raw = unsafe { (api.open)(id.as_ptr(), &mut status) };
        if raw.is_null() {
            return None;
        }
        let collator = Collator { api, raw };
        // Above zero is a failure, below zero a warning (a fallback locale).
        if status > 0 {
            return None;
        }
        for (attribute, value) in [(UCOL_STRENGTH, UCOL_TERTIARY), (UCOL_NORMALIZATION_MODE, UCOL_ON)] {
            let mut status = 0;
            // SAFETY: an open collator, an attribute and a value from ucol.h.
            unsafe { (api.set_attribute)(raw, attribute, value, &mut status) };
            if status > 0 {
                return None;
            }
        }
        Some(collator)
    }

    /// `ucol_strcoll`: a total order (it agrees with ICU's sort keys).
    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
        let len = |s: &[u16]| i32::try_from(s.len()).unwrap_or(i32::MAX);
        // SAFETY: an open collator and two buffers of the lengths given.
        let result = unsafe { (self.api.strcoll)(self.raw, a.as_ptr(), len(&a), b.as_ptr(), len(&b)) };
        result.cmp(&0)
    }
}

impl Drop for Collator {
    fn drop(&mut self) {
        // SAFETY: opened by ucol_open, closed once.
        unsafe { (self.api.close)(self.raw) }
    }
}

/// The collator for Chromium's application locale ([`application_locale`]
/// of the Windows display languages, the one 1.x's window sorted in),
/// opened on first use. None where Windows has no ICU.
pub fn display_language() -> Option<&'static Mutex<Collator>> {
    static COLLATOR: OnceLock<Option<Mutex<Collator>>> = OnceLock::new();
    COLLATOR.get_or_init(|| Collator::open(display_locale()).map(Mutex::new)).as_ref()
}

/// The locale 1.x's window sorted, dated and counted in: Chromium's
/// application locale on this Windows. This crate's unit tests get en-US
/// instead, so what they check comes out the same on every machine; other
/// crates' tests get the machine's, and check only what every locale gives.
pub(crate) fn display_locale() -> &'static str {
    if cfg!(test) {
        return "en-US";
    }
    chromium_application_locale()
}

/// Chromium's application locale on this Windows, what Electron's
/// app.getLocale() gave 1.x: [`application_locale`] of the thread's
/// preferred UI languages.
pub fn chromium_application_locale() -> &'static str {
    application_locale(&preferred_ui_languages())
}

/// The locales Electron ships (its locales\*.pak): Chromium makes only these
/// its application locale.
const CHROMIUM_LOCALES: &[&str] = &[
    "af", "am", "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "en-GB", "en-US", "es", "es-419", "et", "fa", "fi",
    "fil", "fr", "gu", "he", "hi", "hr", "hu", "id", "it", "ja", "kn", "ko", "lt", "lv", "ml", "mr", "ms", "nb",
    "nl", "pl", "pt-BR", "pt-PT", "ro", "ru", "sk", "sl", "sr", "sv", "sw", "ta", "te", "th", "tr", "uk", "ur",
    "vi", "zh-CN", "zh-TW",
];

/// Chromium's application locale for a list of Windows UI languages
/// (l10n_util::GetApplicationLocale): the first language that resolves to a
/// locale Electron ships ([`resolve_locale`]), else en-US.
fn application_locale<S: AsRef<str>>(languages: &[S]) -> &'static str {
    languages.iter().find_map(|language| resolve_locale(language.as_ref())).unwrap_or("en-US")
}

/// The shipped locale `locale` names, compared without case as Chromium's
/// check for its .pak file is.
fn shipped(locale: &str) -> Option<&'static str> {
    CHROMIUM_LOCALES.iter().copied().find(|shipped| shipped.eq_ignore_ascii_case(locale))
}

/// The locale Chromium makes of one language tag (l10n_util's
/// CheckAndResolveLocale on the tag ICU canonicalized): the tag itself when
/// it ships; else its language with the region Chromium picks for es, pt,
/// zh and en, where everything after the language counts as the region (so
/// zh-Hant-TW is zh-CN); else Chromium's alias for the language. A tag with
/// a variant (ca-ES-valencia) resolves to nothing.
fn resolve_locale(tag: &str) -> Option<&'static str> {
    let mut subtags = tag.split(['-', '_']).map(str::to_ascii_lowercase);
    let language = subtags.next().filter(|language| !language.is_empty())?;
    // ICU's replacements for deprecated and overlong language codes.
    let language = match language.as_str() {
        "in" => "id",
        "iw" => "he",
        "mo" => "ro",
        "prs" => "fa",
        "sh" => "sr",
        "tl" => "fil",
        other => other,
    }
    .to_string();
    // After the language ICU reads a script (four letters), then a region
    // (two letters or three digits); anything else is a variant.
    let (mut script, mut region): (Option<String>, Option<String>) = (None, None);
    for subtag in subtags {
        let letters = subtag.bytes().all(|b| b.is_ascii_alphabetic());
        let digits = subtag.bytes().all(|b| b.is_ascii_digit());
        if script.is_none() && region.is_none() && subtag.len() == 4 && letters {
            script = Some(subtag);
        } else if region.is_none() && ((subtag.len() == 2 && letters) || (subtag.len() == 3 && digits)) {
            region = Some(subtag);
        } else {
            return None;
        }
    }
    let rest = [script, region].into_iter().flatten().collect::<Vec<_>>().join("-");
    if rest.is_empty() {
        if let Some(locale) = shipped(&language) {
            return Some(locale);
        }
    } else {
        if let Some(locale) = shipped(&format!("{language}-{rest}")) {
            return Some(locale);
        }
        let with_region = match (language.as_str(), rest.as_str()) {
            ("es", "es") => "es",
            ("es", _) => "es-419",
            ("pt", _) => "pt-PT",
            ("zh", "hk" | "mo") => "zh-TW",
            ("zh", _) => "zh-CN",
            ("en", "lr" | "ph") => "en-US",
            ("en", _) => "en-GB",
            (other, _) => other,
        };
        if let Some(locale) = shipped(with_region) {
            return Some(locale);
        }
    }
    // Chromium's aliases for codes Google Update uses (its iw and tl ones
    // never apply: ICU has made those he and fil above).
    let alias = match language.as_str() {
        "en" => "en-US",
        "no" => "nb",
        "pt" => "pt-BR",
        "zh" => "zh-CN",
        _ => return None,
    };
    shipped(alias)
}

/// The thread's preferred UI languages as Chromium reads them at start
/// (base::win::i18n::GetThreadPreferredUILanguageList): the user's display
/// languages, then their fallbacks and the system's ("zh-TW", "zh-Hant",
/// "zh", "en-US", "en").
#[cfg(windows)]
fn preferred_ui_languages() -> Vec<String> {
    use windows_sys::Win32::Globalization::{
        GetThreadPreferredUILanguages, MUI_LANGUAGE_NAME, MUI_MERGE_SYSTEM_FALLBACK, MUI_MERGE_USER_FALLBACK,
    };
    let flags = MUI_MERGE_SYSTEM_FALLBACK | MUI_MERGE_USER_FALLBACK | MUI_LANGUAGE_NAME;
    let (mut count, mut len) = (0u32, 0u32);
    // SAFETY: a size query, then a buffer of the size it gave.
    unsafe {
        if GetThreadPreferredUILanguages(flags, &mut count, std::ptr::null_mut(), &mut len) == 0 || len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; len as usize];
        if GetThreadPreferredUILanguages(flags, &mut count, buf.as_mut_ptr(), &mut len) == 0 {
            return Vec::new();
        }
        // A double-null-terminated list.
        buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

#[cfg(not(windows))]
fn preferred_ui_languages() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::root_compare;
    use std::cmp::Ordering::*;

    /// None on a Windows without ICU: nothing to compare with there.
    fn open(locale: &str) -> Option<Collator> {
        let collator = Collator::open(locale);
        assert!(collator.is_some() || api().is_none(), "ICU is there but {locale} didn't open");
        collator
    }

    fn sorted<'a>(c: &Collator, names: &[&'a str]) -> Vec<&'a str> {
        let mut names = names.to_vec();
        names.sort_by(|a, b| c.compare(a, b));
        names
    }

    #[test]
    fn orders_each_locale_as_icu_does() {
        let Some(en) = open("en-US") else { return };
        // Accented letters sort with their letter; case and accents count
        // only after the letters.
        assert_eq!(
            sorted(&en, &["Zombie Spawner", "Élite Weapons", "Extra Loot", "écran"]),
            ["écran", "Élite Weapons", "Extra Loot", "Zombie Spawner"]
        );
        assert_eq!(sorted(&en, &["cafz", "café", "Cafe", "cafe"]), ["cafe", "Cafe", "café", "cafz"]);
        assert_eq!(en.compare("same", "same"), Equal);
        assert_eq!(en.compare("", "a"), Less);
        // Full-width letters and ideographic punctuation are not sorted after z.
        assert_eq!(en.compare("Ａlpha", "Beta"), Less);
        assert_eq!(en.compare("【New】 Beta", "Alpha"), Less);
        let de = open("de-DE").unwrap();
        assert_eq!(de.compare("Bärenfalle", "Bazooka"), Less);
        // Hiragana and katakana sort together, in kana order.
        let ja = open("ja-JP").unwrap();
        assert_eq!(ja.compare("アイテム", "いいね"), Less);
        // Traditional Chinese by stroke count (車 7, 武 8, 背 9), and before
        // Latin letters, which root puts first.
        let zh = open("zh-TW").unwrap();
        assert_eq!(sorted(&zh, &["背包擴充", "武器平衡", "車輛欄位"]), ["車輛欄位", "武器平衡", "背包擴充"]);
        assert_eq!(zh.compare("背包擴充", "Alpha"), Less);
        assert_eq!(en.compare("背包擴充", "Alpha"), Greater);
        // Its pinyin rules put a vowel with a tone mark ahead of the bare
        // one, which only the accents tell apart.
        assert_eq!(zh.compare("café", "cafe"), Less);
        assert_eq!(en.compare("café", "cafe"), Greater);
        // A locale ICU doesn't know gets the root order.
        let unknown = open("xx").unwrap();
        assert_eq!(unknown.compare("Élite", "Extra"), Less);
    }

    #[test]
    fn the_root_model_orders_ascii_as_icu_does() {
        let Some(icu) = open("en-US") else { return };
        let chars: Vec<char> = (0x20u8..0x7f).map(char::from).chain(['\t', '\n', '\u{b}', '\u{c}', '\r', '\u{1}', '\u{7f}']).collect();
        let mut words: Vec<String> = chars.iter().map(char::to_string).collect();
        for x in ['a', 'A', 'b', 'Z', '0', '9', '-', '_', ' ', '.', '\'', '$'] {
            for y in &chars {
                words.push(format!("{x}{y}"));
                words.push(format!("{y}{x}"));
            }
        }
        // Both are total orders: agreeing on each neighbour in one's order
        // makes the other's the same.
        words.sort_by(|a, b| root_compare(a, b));
        for pair in words.windows(2) {
            assert_eq!(icu.compare(&pair[0], &pair[1]), root_compare(&pair[0], &pair[1]), "{:?} {:?}", pair[0], pair[1]);
        }
    }

    #[test]
    fn loads_icu_where_windows_has_it() {
        let dll = std::env::var("SystemRoot").map(|root| std::path::Path::new(&root).join("System32").join("icu.dll"));
        if dll.is_ok_and(|dll| dll.exists()) {
            assert!(api().is_some());
        }
        assert_eq!(display_language().is_some(), api().is_some());
    }

    /// Expected values from Electron 42's app.getLocale() (Chromium's
    /// l10n_util, with its 55 locales) for each tag as the first language.
    #[test]
    fn each_language_resolves_as_chromium_resolves_it() {
        for (tag, want) in [
            ("zh-TW", Some("zh-TW")),
            ("zh-HK", Some("zh-TW")),
            ("zh-MO", Some("zh-TW")),
            ("zh_HK", Some("zh-TW")),
            ("zh-SG", Some("zh-CN")),
            ("zh-Hant-TW", Some("zh-CN")),
            ("zh-Hant-MO", Some("zh-CN")),
            ("zh-Hant", Some("zh-CN")),
            ("zh", Some("zh-CN")),
            ("sr-Latn-RS", Some("sr")),
            ("sr-Cyrl-BA", Some("sr")),
            ("sh-RS", Some("sr")),
            ("es", Some("es")),
            ("es-ES", Some("es")),
            ("ES-es", Some("es")),
            ("es-MX", Some("es-419")),
            ("es-Latn-ES", Some("es-419")),
            ("pt", Some("pt-BR")),
            ("pt-BR", Some("pt-BR")),
            ("pt-AO", Some("pt-PT")),
            ("pt-Latn-BR", Some("pt-PT")),
            ("en", Some("en-US")),
            ("EN_us", Some("en-US")),
            ("en-PH", Some("en-US")),
            ("en-LR", Some("en-US")),
            ("en-AU", Some("en-GB")),
            ("en-IE", Some("en-GB")),
            ("en-PR", Some("en-GB")),
            ("en-001", Some("en-GB")),
            ("en-Latn-US", Some("en-GB")),
            ("en-Latn", Some("en-GB")),
            ("nb-NO", Some("nb")),
            ("no", Some("nb")),
            ("no-NO", Some("nb")),
            ("iw-IL", Some("he")),
            ("in-ID", Some("id")),
            ("in", Some("id")),
            ("tl", Some("fil")),
            ("fil-Latn-PH", Some("fil")),
            ("mo-MD", Some("ro")),
            ("prs-AF", Some("fa")),
            ("ca-ES", Some("ca")),
            ("de-CH", Some("de")),
            ("fr-CA", Some("fr")),
            ("ms-BN", Some("ms")),
            ("bn-IN", Some("bn")),
            ("ca-ES-valencia", None),
            ("de-DE-1996", None),
            ("en-US-POSIX", None),
            ("nn-NO", None),
            ("is-IS", None),
            ("az-Latn-AZ", None),
            ("eu-ES", None),
            ("ka-GE", None),
            ("ji", None),
            ("und", None),
            ("x-test", None),
            ("", None),
        ] {
            assert_eq!(resolve_locale(tag), want, "{tag}");
        }
        // Every English other than en-US, en-PH and en-LR is en-GB.
        for region in ["CA", "IN", "NZ", "ZA", "SG", "HK", "MY", "JM", "VI", "GU", "AS", "UM", "DE", "150"] {
            assert_eq!(resolve_locale(&format!("en-{region}")), Some("en-GB"), "en-{region}");
        }
    }

    /// The first of the display languages and their fallbacks that resolves,
    /// else en-US.
    #[test]
    fn application_locale_is_the_first_language_chromium_ships() {
        assert_eq!(application_locale(&["zh-TW", "zh-Hant", "zh", "en-US", "en"]), "zh-TW");
        assert_eq!(application_locale(&["is-IS", "is", "en-US", "en"]), "en-US");
        assert_eq!(application_locale(&["is-IS", "de-DE"]), "de");
        assert_eq!(application_locale(&["ca-ES-valencia", "ca-ES", "ca"]), "ca");
        assert_eq!(application_locale(&["nn-NO", "nb-NO"]), "nb");
        assert_eq!(application_locale(&["is-IS"]), "en-US");
        assert_eq!(application_locale::<&str>(&[]), "en-US");
        // Every locale it gives is one Electron ships.
        assert!(CHROMIUM_LOCALES.iter().all(|locale| resolve_locale(locale) == Some(*locale)));
    }

    #[cfg(windows)]
    #[test]
    fn this_windows_has_an_application_locale_electron_ships() {
        // Windows always lists at least its own UI language.
        assert!(!preferred_ui_languages().is_empty());
        assert!(CHROMIUM_LOCALES.contains(&chromium_application_locale()));
    }

    /// An Icelandic Windows sorts as 1.x did, in en-US: accents after the
    /// letters and ä with a, not Icelandic's own letters.
    #[test]
    fn a_language_chromium_does_not_ship_sorts_in_its_fallback() {
        let Some(icelandic) = open("is-IS") else { return };
        let fallback = open(application_locale(&["is-IS", "en-US"])).unwrap();
        assert_eq!(icelandic.compare("Élite", "Extra"), Greater);
        assert_eq!(icelandic.compare("ä", "z"), Greater);
        assert_eq!(fallback.compare("Élite", "Extra"), Less);
        assert_eq!(fallback.compare("ä", "z"), Less);
    }

    /// 1.x sorted the backup lists in its main process, in the regional
    /// format's locale; 2.0 sorts them in Chromium's application locale, or
    /// with the root model. HZMM's own names and timestamps (digits, `-`,
    /// `_`, `T`, `auto_`) come out in the same order in every one of them.
    #[test]
    fn backup_names_sort_the_same_in_every_locale() {
        // pruneAutoBackups' folder names (a second backup in the same second
        // gets _2, _3, ...).
        let names = [
            "save_backup_auto_2026-11-02T08-00-00_2",
            "save_backup_auto_2025-12-31T09-05-00",
            "save_backup_auto_2026-11-02T08-00-00",
            "save_backup_auto_2026-11-02T08-00-00_10",
            "save_backup_auto_2026-01-10T10-00-00",
            "save_backup_auto_2026-11-01T23-59-59",
        ];
        let names_in_order = [
            "save_backup_auto_2025-12-31T09-05-00",
            "save_backup_auto_2026-01-10T10-00-00",
            "save_backup_auto_2026-11-01T23-59-59",
            "save_backup_auto_2026-11-02T08-00-00",
            "save_backup_auto_2026-11-02T08-00-00_10",
            "save_backup_auto_2026-11-02T08-00-00_2",
        ];
        // saves:list-backups' timestamps: backup.json's, or what follows
        // save_backup_ / mods_backup_ in a folder name.
        let timestamps = [
            "auto_2026-11-02T08-00-00",
            "2026-11-02T08-00-00_2",
            "2025-12-01",
            "2026-11-01T23-59-59",
            "auto_2026-11-01T23-59-59_10",
            "2026-11-02T08-00-00",
            "2025-12-31T09-05-00",
        ];
        let timestamps_in_order = [
            "2025-12-01",
            "2025-12-31T09-05-00",
            "2026-11-01T23-59-59",
            "2026-11-02T08-00-00",
            "2026-11-02T08-00-00_2",
            "auto_2026-11-01T23-59-59_10",
            "auto_2026-11-02T08-00-00",
        ];
        let model = |list: &[&'static str]| {
            let mut list = list.to_vec();
            list.sort_by(|a, b| root_compare(a, b));
            list
        };
        assert_eq!(model(&names), names_in_order);
        assert_eq!(model(&timestamps), timestamps_in_order);
        if api().is_none() {
            return;
        }
        // Regional formats Electron ships no locale for, locales with
        // tailored letters, case or punctuation, and alternative sort orders
        // (German phone book, traditional Spanish, Chinese stroke, ...).
        let others = [
            "is-IS", "fo-FO", "nn-NO", "se-NO", "kl-GL", "da-DK", "sv-FI", "fi-FI", "et-EE", "lv-LV", "lt-LT",
            "hu-HU", "cs-CZ", "sk-SK", "pl-PL", "hr-HR", "bs-Latn-BA", "sl-SI", "sq-AL", "mk-MK", "be-BY", "mt-MT",
            "tr-TR", "az-Latn-AZ", "kk-KZ", "ky-KG", "uz-Latn-UZ", "tk-TM", "ka-GE", "hy-AM", "eu-ES", "gl-ES",
            "cy-GB", "ga-IE", "br-FR", "lb-LU", "fy-NL", "ca-ES-valencia", "eo", "ha-Latn-NG", "yo-NG", "ig-NG",
            "wo-SN", "om-ET", "ti-ET", "zu-ZA", "xh-ZA", "ln-CD", "chr-Cher-US", "haw-US", "mi-NZ", "to-TO",
            "ps-AF", "ckb-IQ", "ug-CN", "dv-MV", "si-LK", "ne-NP", "or-IN", "as-IN", "kok-IN", "pa-IN", "lo-LA",
            "km-KH", "my-MM", "mn-MN", "bo-CN", "ii-CN", "yue-HK", "zh-HK", "zh-SG", "ja-JP", "ko-KR",
            "de@collation=phonebook", "es@collation=traditional", "zh@collation=stroke", "zh@collation=zhuyin",
            "zh@collation=pinyin", "ja@collation=unihan", "ko@collation=unihan",
        ];
        for locale in CHROMIUM_LOCALES.iter().chain(&others) {
            let collator = open(locale).unwrap();
            assert_eq!(sorted(&collator, &names), names_in_order, "{locale}");
            assert_eq!(sorted(&collator, &timestamps), timestamps_in_order, "{locale}");
        }
    }

    #[test]
    fn this_crates_tests_sort_in_en_us_whatever_the_machines_language() {
        if api().is_none() {
            return;
        }
        // A Chinese display language would put the accented one first.
        assert_eq!(crate::js::locale_compare("cafe", "café"), Less);
    }
}
