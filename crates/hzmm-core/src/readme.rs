//! services/readme-utils.ts — README normalization shared by install (caching a
//! PAK mod's readme) and read time.

pub const MAX_README_CHARS: usize = 5000;

pub fn strip_bom(content: &str) -> &str {
    content.strip_prefix('\u{FEFF}').unwrap_or(content)
}

/// Cut to MAX_README_CHARS UTF-16 units without splitting a surrogate pair
/// (the TS stepped back one unit when the cut landed on a high surrogate).
pub fn safe_truncate(content: &str) -> String {
    let mut units = 0usize;
    for (idx, ch) in content.char_indices() {
        let w = ch.len_utf16();
        if units + w > MAX_README_CHARS {
            return content[..idx].to_string();
        }
        units += w;
    }
    content.to_string()
}

pub fn normalize_readme(input: &str) -> String {
    safe_truncate(strip_bom(input))
}

pub fn normalize_readme_bytes(input: &[u8]) -> String {
    normalize_readme(&String::from_utf8_lossy(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_and_truncation() {
        assert_eq!(normalize_readme("\u{FEFF}# Title"), "# Title");
        let long = "a".repeat(6000);
        assert_eq!(normalize_readme(&long).len(), 5000);
        // 4999 'a' then an astral char (2 units): it must be dropped whole.
        let s = format!("{}😀tail", "a".repeat(4999));
        assert_eq!(normalize_readme(&s), "a".repeat(4999));
        let s = format!("{}😀tail", "a".repeat(4998));
        assert_eq!(normalize_readme(&s), format!("{}😀", "a".repeat(4998)));
    }
}
