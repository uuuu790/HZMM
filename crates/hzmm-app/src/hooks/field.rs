//! Text fields whose text the app holds (React's controlled inputs).
//!
//! Dioxus writes the app's text back into its field a frame or more after an
//! edit, and again with every other render. By then the player may have
//! typed on: the older text would come back over the newer one, losing
//! letters, sending the caret to the end and breaking off an IME's
//! composition. So both sides count a field's edits, the app those it has
//! seen and the page those it has made, and the page (assets/hzmm.js) leaves
//! a text alone that is from before its last edit. Sliders and the colour
//! picker are fields too: their thumb would jump back under the pointer.

use dioxus::prelude::*;

/// One field's edits as the app has seen them. In its element:
///
/// ```ignore
/// input {
///     "data-edits": field.edits(), // before `value`: written in this order
///     value: "{text}",
///     oninput: move |e| text.set(field.text(&e)),
/// }
/// ```
#[derive(Clone, Copy)]
pub struct Field(CopyValue<u32>);

/// A field of this component (one per element with a `value`).
pub fn use_field() -> Field {
    use_hook(|| Field(CopyValue::new(0)))
}

impl Field {
    pub fn edits(self) -> String {
        self.0.peek().to_string()
    }

    /// The text an edit left in the field; counts the edit.
    pub fn text(mut self, e: &FormEvent) -> String {
        *self.0.write() += 1;
        e.value()
    }
}

#[cfg(test)]
mod tests {
    /// The element's own lines: from its `input {` to the `}` at its indent.
    fn element<'a>(lines: &'a [&'a str], start: usize) -> &'a [&'a str] {
        let indent = |l: &str| l.len() - l.trim_start().len();
        let end = (start + 1..lines.len()).find(|&i| lines[i].trim() == "}" && indent(lines[i]) == indent(lines[start])).unwrap();
        &lines[start..end]
    }

    // A field without the count loses letters typed quickly, which no other
    // test shows.
    #[test]
    fn every_field_with_a_value_counts_its_edits() {
        let mut fields = 0;
        for (file, text) in crate::components::sources() {
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if !matches!(line.trim(), "input {" | "textarea {") {
                    continue;
                }
                let own = element(&lines, i);
                let at = |start: &str| own.iter().position(|l| l.trim_start().starts_with(start));
                let Some(value) = at("value:") else { continue };
                fields += 1;
                let place = format!("{}:{}", file.display(), i + 1);
                assert!(at("\"data-edits\":").is_some_and(|edits| edits < value), "no data-edits before value: {place}");
                assert!(own.iter().any(|l| l.contains(".text(&e)")), "its oninput doesn't count: {place}");
            }
        }
        assert!(fields >= 14, "{fields}");
    }
}
