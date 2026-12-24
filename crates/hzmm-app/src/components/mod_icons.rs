//! constants/modIcons.js: a mod's icon and colours, and its display name.

use crate::icons::{self, IconData};
use hzmm_core::types::{ModType, ScannedMod, Ue4ssSubtype};

pub struct ModIcon {
    pub icon: IconData,
    /// Gradient stops for the round badge (`bg-gradient-to-br` + these).
    pub color: &'static str,
    pub icon_color: &'static str,
}

/// getModIcon: C++ UE4SS mods get their own, the rest go by type.
pub fn mod_icon(m: &ScannedMod) -> ModIcon {
    match (m.kind, m.subtype) {
        (ModType::Ue4ss, Some(Ue4ssSubtype::Cpp)) => ModIcon {
            icon: icons::BINARY,
            color: "from-amber-500/20 to-orange-500/20",
            icon_color: "text-amber-500",
        },
        (ModType::Ue4ss, _) => ModIcon {
            icon: icons::PUZZLE,
            color: "from-emerald-500/20 to-green-500/20",
            icon_color: "text-emerald-500",
        },
        (ModType::Pak, _) => ModIcon {
            icon: icons::PACKAGE,
            color: "from-indigo-500/20 to-blue-500/20",
            icon_color: "text-indigo-500",
        },
    }
}

/// `s` without `suffix`, compared ASCII case-insensitively.
fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = s.len().checked_sub(suffix.len())?;
    (s.is_char_boundary(cut) && s[cut..].eq_ignore_ascii_case(suffix)).then(|| &s[..cut])
}

/// cleanModName: the file name without its archive extension (and a
/// `.disabled` after it), the `_P` pak suffix, or a trailing ` P`.
pub fn clean_mod_name(name: &str) -> String {
    // /\.(pak|zip|rar)(\.disabled)?$/i
    let base = strip_suffix_ci(name, ".disabled").unwrap_or(name);
    let s = [".pak", ".zip", ".rar"].iter().find_map(|ext| strip_suffix_ci(base, ext)).unwrap_or(name);
    // /_P$/
    let s = s.strip_suffix("_P").unwrap_or(s);
    // /\s+P$/
    let s = match s.strip_suffix('P') {
        Some(rest) => {
            let trimmed = rest.trim_end_matches(hzmm_core::js::is_js_whitespace);
            if trimmed.len() < rest.len() {
                trimmed
            } else {
                s
            }
        }
        None => s,
    };
    s.to_string()
}

/// The name a row shows: the player's own name, else the cleaned title or
/// file name (`customName || cleanModName(title || filename)`).
pub fn display_name(m: &ScannedMod) -> String {
    match m.custom_name.as_deref() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => clean_mod_name(title_or_filename(m)),
    }
}

/// `title || filename`.
pub fn title_or_filename(m: &ScannedMod) -> &str {
    if m.title.is_empty() {
        &m.filename
    } else {
        &m.title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_names_like_the_js() {
        assert_eq!(clean_mod_name("MyMod_P.pak"), "MyMod");
        assert_eq!(clean_mod_name("MyMod_P.PAK.disabled"), "MyMod");
        assert_eq!(clean_mod_name("Pack.zip"), "Pack");
        assert_eq!(clean_mod_name("Some Mod P.rar"), "Some Mod");
        assert_eq!(clean_mod_name("Some ModP.rar"), "Some ModP");
        assert_eq!(clean_mod_name("Lua Folder"), "Lua Folder");
        assert_eq!(clean_mod_name("x.zip.pak"), "x.zip");
        assert_eq!(clean_mod_name("x.disabled"), "x.disabled");
        assert_eq!(clean_mod_name("Mod_p.pak"), "Mod_p");
        assert_eq!(clean_mod_name("繁中_P.pak"), "繁中");
    }
}
