//! constants/i18n: the UI text in seven languages.
//!
//! build.rs turns i18n/*.json (converted from the React build's i18n/*.js,
//! keys and texts unchanged) into one [`Texts`] static per language: `t.key`
//! reads as it did in the JSX, and a missing or misspelt key does not
//! compile. build.rs also refuses a language whose keys differ from zh-TW's
//! or that has an empty text.

include!(concat!(env!("OUT_DIR"), "/i18n.rs"));

/// The texts of a language code; English for a code that isn't one.
pub fn texts(lang: &str) -> &'static Texts {
    ALL.iter().find(|(code, _)| *code == lang).map_or(&EN, |(_, t)| *t)
}

/// Is this one of the UI languages?
pub fn is_language(lang: &str) -> bool {
    ALL.iter().any(|(code, _)| *code == lang)
}

/// A text with its `{name}` placeholders filled in:
/// `fill(t.launchConflictConfirm, &[("n", "3")])`.
pub fn fill(text: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(text.to_string(), |s, (name, value)| s.replace(&format!("{{{name}}}"), value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        let codes: Vec<&str> = ALL.iter().map(|(c, _)| *c).collect();
        assert_eq!(codes, ["zh-TW", "en", "ja", "ko", "ru", "de", "fr"]);
        assert_eq!(texts("ja").dashboard, JA.dashboard);
        assert_eq!(texts("xx").dashboard, EN.dashboard);
        assert!(is_language("zh-TW") && !is_language("zh"));
    }

    #[test]
    fn keys_at_run_time() {
        assert_eq!(EN.get("dashboard"), Some(EN.dashboard));
        assert_eq!(EN.get("type"), Some(EN.r#type));
        assert_eq!(EN.get("noSuchKey"), None);
    }

    #[test]
    fn fills_placeholders() {
        assert_eq!(fill("{n} of {total}", &[("n", "3"), ("total", "9")]), "3 of 9");
        assert_eq!(fill("no placeholders", &[("n", "3")]), "no placeholders");
    }
}
