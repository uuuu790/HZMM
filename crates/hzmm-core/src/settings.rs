//! ipc/settings.ts — settings reads/writes and the shell openers.
//! (The file dialogs are the UI's: rfd, with `main_text` filter names.)

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::node_path as np;
use crate::path_safety::is_executable_ext;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Keys the page may write. `gamePath` is deliberately missing: it is the
/// trust anchor every path is built from and is written only by
/// `game::set_path`, which validates it.
pub const ALLOWED_SETTINGS_KEYS: [&str; 11] = [
    "themeId",
    "darkMode",
    "minimizeToTray",
    "nexusApiKey",
    "ue4ssVersion",
    "windowState",
    "profiles",
    "activeProfileId",
    "nexusInstalledMods",
    "skipInstallPreview",
    "uiZoom",
];

/// `settings:get` — any key; missing → `default`.
pub fn get(core: &Core, key: &str, default: Value) -> Value {
    core.config.get_raw(key).unwrap_or(default)
}

/// `settings:set` — only the keys above.
pub fn set(core: &Core, key: &str, value: Value) -> Result<()> {
    if !ALLOWED_SETTINGS_KEYS.contains(&key) {
        return Err(Error::msg(format!("Setting key not allowed: {key}")));
    }
    core.config.set(key, value)
}

static MAILTO_ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^[^\s\x{FEFF}\p{Cc}@\\/<>"]+@[^\s\x{FEFF}\p{Cc}@\\/<>"]+$"#).unwrap()
});
const MAILTO_FIELDS: [&str; 4] = ["subject", "body", "cc", "bcc"];

/// A mailto: with address(es) and the standard header fields only (some mail
/// clients honour extras such as attach=<local file>).
fn is_plain_mailto(u: &reqwest::Url) -> bool {
    if u.fragment().is_some_and(|f| !f.is_empty()) {
        return false;
    }
    let Some(to) = crate::js::decode_uri_component(u.path()) else {
        return false;
    };
    if !to.split(',').all(|a| MAILTO_ADDRESS.is_match(crate::js::trim(a))) {
        return false;
    }
    u.query_pairs().all(|(k, _)| MAILTO_FIELDS.contains(&k.to_lowercase().as_str()))
}

/// Whether `shell:open-external` would open `url`: http(s), or a plain mailto.
pub fn is_openable_external(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" | "http" => true,
        "mailto" => is_plain_mailto(&parsed),
        _ => false,
    }
}

/// The host of an http or https URL, the pages Electron's window-open handler
/// sent to the browser; None for anything else, a relative URL included.
pub fn web_url_host(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "https" | "http").then(|| parsed.host_str().unwrap_or_default().to_string())
}

/// `shell:open-external` — failures are logged, never raised.
pub fn open_external(core: &Core, url: &str) {
    if !is_openable_external(url) {
        return;
    }
    if let Err(e) = core.sys.open_external(url) {
        core.log.warn(&format!("openExternal failed: {}", e.message));
    }
}

/// `shell:open-path` — only inside the game folder or HZMM's config folder.
/// Executables are shown in their folder instead of run. None = refused;
/// Some("") = opened; Some(text) = the shell's error.
pub fn open_path(core: &Core, file_path: &str) -> Option<String> {
    let resolved = np::resolve1(file_path);
    let allowed: Vec<String> = [core.game_path(), Some(core.config_dir_str())]
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .map(|p| np::resolve1(&p))
        .collect();
    let ok = allowed.iter().any(|dir| resolved == *dir || resolved.starts_with(&format!("{dir}{}", np::SEP)));
    if !ok {
        return None;
    }
    if is_executable_ext(&resolved) {
        core.sys.show_item_in_folder(&resolved);
        return Some(String::new());
    }
    Some(match core.sys.open_path(&resolved) {
        Ok(()) => String::new(),
        Err(e) => e.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;

    #[test]
    fn only_allowed_keys_are_written() {
        let t = test_core();
        assert!(set(&t, "themeId", Value::String("ocean".into())).is_ok());
        assert_eq!(get(&t, "themeId", Value::Null), Value::String("ocean".into()));
        assert_eq!(set(&t, "gamePath", Value::String("C:\\x".into())).unwrap_err().message, "Setting key not allowed: gamePath");
        assert_eq!(get(&t, "missing", Value::Bool(true)), Value::Bool(true));
    }

    #[test]
    fn external_urls() {
        assert!(is_openable_external("https://www.nexusmods.com/humanitz/mods/82"));
        assert!(is_openable_external("http://example.com"));
        assert!(is_openable_external("mailto:a@b.com?subject=Hi&body=x"));
        assert!(is_openable_external("mailto:a@b.com,c@d.org"));
        assert!(!is_openable_external("mailto:a@b.com?attach=C:\\x"));
        assert!(!is_openable_external("mailto:a@b.com#x"));
        assert!(!is_openable_external("mailto:a/b@c.com"));
        assert!(!is_openable_external("file:///C:/Windows/notepad.exe"));
        assert!(!is_openable_external("javascript:alert(1)"));
        assert!(!is_openable_external("not a url"));
    }

    #[test]
    fn web_url_hosts() {
        assert_eq!(web_url_host("https://www.nexusmods.com/humanitz/mods/82").as_deref(), Some("www.nexusmods.com"));
        assert_eq!(web_url_host("HTTP://Example.COM:8080/x").as_deref(), Some("example.com"));
        assert_eq!(web_url_host("http://dioxus.index.html/docs/readme.md").as_deref(), Some("dioxus.index.html"));
        assert_eq!(web_url_host("mailto:a@b.com"), None);
        assert_eq!(web_url_host("file:///C:/Windows/notepad.exe"), None);
        assert_eq!(web_url_host("about:blank"), None);
        // Relative: no page to resolve it against.
        assert_eq!(web_url_host("docs/readme.md"), None);
        assert_eq!(web_url_host("//example.com/x"), None);
        assert_eq!(web_url_host("#install"), None);
        assert_eq!(web_url_host(""), None);
    }

    #[test]
    fn open_path_stays_inside() {
        let t = test_core();
        let game = crate::pjoin!(t.root_str(), "game");
        std::fs::create_dir_all(&game).unwrap();
        t.config.set("gamePath", Value::String(game.clone())).unwrap();
        assert_eq!(open_path(&t, "C:\\Windows\\notepad.exe"), None);
        assert_eq!(open_path(&t, &crate::pjoin!(game, "..", "x.txt")), None);
        assert_eq!(open_path(&t, &crate::pjoin!(game, "Mods", "a.txt")), Some(String::new()));
        assert_eq!(t.sys.opened_paths.lock().unwrap().len(), 1);
        assert_eq!(open_path(&t, &crate::pjoin!(game, "evil.bat")), Some(String::new()));
        assert_eq!(t.sys.shown.lock().unwrap().len(), 1);
    }
}
