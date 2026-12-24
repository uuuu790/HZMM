//! hooks/useTheme.js: light / dark and the accent preset.
//!
//! The colours are custom properties on the page root. The page starts with
//! the saved ones (page.rs); a switch hands the new ones to the page script,
//! which opens them as a circle from the clicked swatch (view transition).

use crate::state::persist_setting;
use crate::theme::get_theme;
use dioxus::prelude::*;
use serde_json::json;

pub static IS_DARK: GlobalSignal<bool> = Signal::global(|| false);
pub static THEME_ID: GlobalSignal<String> = Signal::global(|| "ember".to_string());

/// The saved look, read before the window opened (the page already shows it).
pub fn init_theme(dark: bool, theme_id: String) {
    *IS_DARK.write() = dark;
    *THEME_ID.write() = theme_id;
}

pub fn toggle_dark() {
    let next = !*IS_DARK.peek();
    *IS_DARK.write() = next;
    persist_setting("darkMode", json!(next));
    // The caption buttons follow the dark class (Electron recoloured its
    // title bar overlay here).
    document::eval(&format!("document.documentElement.classList.toggle('dark', {next})"));
}

/// Switches the accent preset. `anchor_id`: the element the new colours open
/// from (the swatch clicked); none switches at once.
pub fn change_theme(id: &str, anchor_id: Option<&str>) {
    if *THEME_ID.peek() == id {
        return;
    }
    let vars = get_theme(id).css_vars_json();
    let anchor = anchor_id.map(crate::components::js_string).unwrap_or_else(|| "null".to_string());
    document::eval(&format!("window.hzmm.changeTheme({vars}, {anchor})"));
    *THEME_ID.write() = id.to_string();
    persist_setting("themeId", json!(id));
}
