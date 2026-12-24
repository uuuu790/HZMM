//! The renderer's pure logic (src/renderer/src/utils, hooks/*-utils): what
//! the pages compute without drawing anything. Lives in the core so it is
//! tested without a window; the Dioxus app calls it.

/// A JavaScript regular expression compiled once: `re!(r"^\s*")` or
/// `re!(r"^x$", "m")`. See [`jsre`].
macro_rules! re {
    ($pat:literal) => {
        re!($pat, "")
    };
    ($pat:literal, $flags:literal) => {{
        static RE: std::sync::LazyLock<$crate::ui_logic::jsre::Re> =
            std::sync::LazyLock::new(|| $crate::ui_logic::jsre::Re::new($pat, $flags));
        &*RE
    }};
}

pub mod jsre;

pub mod bbcode;
pub mod config_parser;
pub mod config_search;
pub mod config_view;
pub mod error_text;
pub mod format;
pub mod html_sanitize;
pub mod keybind;
pub mod nexus_view;
pub mod profiles;
pub mod readonly_preview;
pub mod safe_expr;
pub mod widget_helpers;
pub mod zoom;

#[cfg(test)]
mod tests;
