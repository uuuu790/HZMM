//! The UI, one module per React component file (or a few small ones).

mod caption_glyph;
pub mod common;
pub mod icon;
pub mod layout;
pub mod mod_icons;
pub mod modals;
pub mod tabs;

pub use icon::Icon;

use dioxus::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DOM_ID: AtomicU64 = AtomicU64::new(1);

/// An element id unique to this component instance (React's useId), for the
/// page script and SVG references.
pub fn use_dom_id() -> String {
    use_hook(|| format!("hz{}", NEXT_DOM_ID.fetch_add(1, Ordering::Relaxed)))
}

/// Plays a one-shot CSS animation again on the element with this id (the
/// React code's remove class / reflow / add class).
pub fn restart_animation(id: &str, class: &str) {
    let script = format!("window.hzmm && window.hzmm.restartAnimation({}, {})", js_string(id), js_string(class));
    document::eval(&script);
}

/// Sets a component's signal from work that may outlive the component (an
/// install or a link left running when the dialog closed): nothing once the
/// component is gone, as React's setState on an unmounted component.
pub fn set_if_alive<T: 'static>(mut signal: Signal<T>, value: T) {
    if let Ok(mut slot) = signal.try_write() {
        *slot = value;
    }
}

/// A JS string literal for `s`.
pub fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Runs `on_outside` on every mouse press outside all the elements with these
/// ids (the React code's document mousedown listener with a ref check). The
/// page script drops its listener once the first element is gone.
pub fn use_outside_mousedown(ids: &[&str], mut on_outside: impl FnMut() + 'static) {
    let ids: Vec<String> = ids.iter().map(|id| js_string(id)).collect();
    use_hook(move || {
        spawn(async move {
            let mut watch = document::eval(&format!(
                "window.hzmm.watchOutside([{}], dioxus); await new Promise(() => {{}})",
                ids.join(",")
            ));
            while watch.recv::<bool>().await.is_ok() {
                on_outside();
            }
        })
    });
}

/// Runs `on_escape` on Escape while the element `panel_id` (a dropdown's
/// list) is on the page, and keeps that Escape from closing the dialog
/// around it (the React dropdowns' window capture listener).
pub fn use_panel_escape(panel_id: &str, mut on_escape: impl FnMut() + 'static) {
    let id = js_string(panel_id);
    use_hook(move || {
        spawn(async move {
            let mut watch = document::eval(&format!("window.hzmm.watchPanelEscape({id}, dioxus); await new Promise(() => {{}})"));
            while watch.recv::<bool>().await.is_ok() {
                on_escape();
            }
        })
    });
}

/// The component sources, for the tests that hold them to a rule.
#[cfg(test)]
pub(crate) fn sources() -> Vec<(std::path::PathBuf, String)> {
    let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/components")];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((path, text));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    // When a style string changes, Dioxus reads the old properties, writes the
    // new string and puts back what reads as empty now. A `var()` in a
    // shorthand makes its longhands read as empty, so Dioxus clears them: the
    // two progress bars lost their colour at every other step. The longhand
    // (background-image) keeps it.
    #[test]
    fn a_style_that_changes_has_no_variable_in_a_shorthand() {
        let changing = regex::Regex::new(r#""[^"\n]*\{[^"\n]*""#).unwrap();
        let shorthand = regex::Regex::new(r"(?:^|[\s;}])(background|border(-(top|right|bottom|left|color|width|style|radius))?|margin|padding|inset|font|flex|gap|outline|transition|animation|overflow):[^;]*var\(").unwrap();
        let mut bars = 0;
        for (file, text) in super::sources() {
            for style in changing.find_iter(&text).map(|m| m.as_str().trim_matches('"')).filter(|s| s.contains("var(--")) {
                assert!(!shorthand.is_match(style), "{}: {style}", file.display());
                bars += usize::from(style.contains("background-image: linear-gradient(to right, var(--accent-400)"));
            }
        }
        assert_eq!(bars, 2);
    }
}
