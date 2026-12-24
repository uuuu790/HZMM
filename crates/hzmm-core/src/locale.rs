//! ipc/locale.ts — the UI language: the saved preference, else the OS's.

use crate::ctx::Core;
use crate::events::CoreEvent;
use crate::types::SupportedLocale;

pub const SUPPORTED_LOCALES: [SupportedLocale; 7] = [
    SupportedLocale { code: "zh-TW", name: "繁體中文" },
    SupportedLocale { code: "en", name: "English" },
    SupportedLocale { code: "ja", name: "日本語" },
    SupportedLocale { code: "ko", name: "한국어" },
    SupportedLocale { code: "ru", name: "Русский" },
    SupportedLocale { code: "de", name: "Deutsch" },
    SupportedLocale { code: "fr", name: "Français" },
];
const DEFAULT_LOCALE: &str = "en";

pub fn is_supported(code: &str) -> bool {
    SUPPORTED_LOCALES.iter().any(|l| l.code == code)
}

/// A Windows tag for Hong Kong / Macau / Traditional-script Chinese read as
/// zh-TW. The system's ui_locale is Chromium's locale already (zh-HK and
/// zh-MO are zh-TW there), on which this changes nothing.
fn chromium_like(os_locale: &str) -> String {
    let lower = os_locale.to_lowercase();
    let mut parts = lower.split('-');
    if parts.next() == Some("zh") {
        let rest: Vec<&str> = parts.collect();
        if rest.iter().any(|p| matches!(*p, "tw" | "hk" | "mo" | "hant")) {
            return "zh-TW".into();
        }
    }
    os_locale.to_string()
}

/// The supported locale closest to an OS locale ("fr-CA" → "fr").
pub fn detect_locale_from(os_locale: &str) -> String {
    let os_locale = chromium_like(os_locale);
    if is_supported(&os_locale) {
        return os_locale;
    }
    let lang = os_locale.split('-').next().unwrap_or("");
    if lang == "zh" {
        let lower = os_locale.to_lowercase();
        if lower == "zh" || lower.starts_with("zh-hant") {
            return "zh-TW".into();
        }
        // Simplified Chinese is not offered.
        return DEFAULT_LOCALE.into();
    }
    SUPPORTED_LOCALES
        .iter()
        .find(|l| l.code.split('-').next() == Some(lang))
        .map(|l| l.code.to_string())
        .unwrap_or_else(|| DEFAULT_LOCALE.into())
}

pub fn detect_locale(core: &Core) -> String {
    detect_locale_from(&core.sys.ui_locale())
}

/// The UI language: the saved preference, else the OS locale.
pub fn current_locale(core: &Core) -> String {
    match core.config.get_string("lang") {
        Some(saved) if is_supported(&saved) => saved,
        _ => detect_locale(core),
    }
}

/// `locale:set-preference`; false for an unknown code.
pub fn set_preference(core: &Core, code: &str) -> bool {
    if !is_supported(code) {
        return false;
    }
    if let Err(e) = core.config.set("lang", serde_json::Value::String(code.into())) {
        core.log.warn(&format!("Saving the language failed: {}", e.message));
    }
    core.log.info(&format!("Language changed to: {code}"));
    core.emit(CoreEvent::LocaleChanged(code.to_string()));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;

    #[test]
    fn detects_like_electron() {
        for (os, want) in [
            ("zh-TW", "zh-TW"),
            ("zh-HK", "zh-TW"),
            ("zh-Hant-MO", "zh-TW"),
            ("zh", "zh-TW"),
            ("zh-CN", "en"),
            ("zh-Hans-SG", "en"),
            ("en-US", "en"),
            ("fr-CA", "fr"),
            ("de-AT", "de"),
            ("ja-JP", "ja"),
            ("pt-BR", "en"),
            ("", "en"),
        ] {
            assert_eq!(detect_locale_from(os), want, "{os}");
        }
    }

    /// What 1.x's detectLocale made of app.getLocale()'s answers, which the
    /// system's ui_locale gives.
    #[test]
    fn detects_from_chromiums_locales_as_1x_did() {
        for (chromium, want) in [
            ("zh-TW", "zh-TW"),
            ("zh-CN", "en"),
            ("de", "de"),
            ("fr", "fr"),
            ("ja", "ja"),
            ("ko", "ko"),
            ("ru", "ru"),
            ("en-US", "en"),
            ("en-GB", "en"),
            ("es-419", "en"),
            ("pt-BR", "en"),
        ] {
            assert_eq!(detect_locale_from(chromium), want, "{chromium}");
        }
    }

    #[test]
    fn preference_wins_and_is_validated() {
        let t = test_core();
        *t.sys.locale.lock().unwrap() = "ko-KR".into();
        assert_eq!(current_locale(&t), "ko");
        assert!(!set_preference(&t, "xx"));
        assert!(set_preference(&t, "de"));
        assert_eq!(current_locale(&t), "de");
        assert_eq!(t.take_events(), vec![CoreEvent::LocaleChanged("de".into())]);
    }
}
