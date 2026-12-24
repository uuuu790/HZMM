//! utils/nexus-mod-adapt.ts, utils/nexus-self.ts and the Nexus detail
//! modal's file grouping: what the Nexus pages read off a mod or a file.

use crate::types::{parse_date_ms, NexusModFile, V2ModCard, V2ModDetail};
use serde_json::Value;
use std::collections::BTreeMap;

/// nexusTimeMs: a Nexus mod / file date in epoch ms, 0 when missing or
/// unreadable. V2 sends ISO 8601 strings, V1 sent unix seconds.
pub fn date_ms(ts: &Value) -> f64 {
    match ts {
        Value::String(s) => parse_date_ms(s).unwrap_or(0.0),
        other => {
            let n = crate::lenient::js_number(other);
            if n.is_finite() && n > 0.0 {
                n * 1000.0
            } else {
                0.0
            }
        }
    }
}

/// NexusLinkModal's ` · <date>` after a file's name; empty without a date.
pub fn file_date_suffix(ts: &Value) -> String {
    match date_ms(ts) {
        ms if ms == 0.0 => String::new(),
        ms => format!(" · {}", crate::locale_fmt::short_date(ms as i64)),
    }
}

// HZMM itself is published on Nexus, so it shows up in its own browse list.
// The card stays (to click through to its page), the install buttons go.
// The name match is loose (a "(HZMM)" or version suffix, case) and the author
// check keeps false positives unlikely.
const SELF_MOD_NAME: &str = "humanitz mod manager";
const SELF_MOD_AUTHOR_SUBSTR: &str = "www98";

/// isSelfMod for a mod's name and author handle.
pub fn is_self_mod(name: &str, author: &str) -> bool {
    name.to_lowercase().contains(SELF_MOD_NAME) && author.to_lowercase().contains(SELF_MOD_AUTHOR_SUBSTR)
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

impl V2ModCard {
    /// This card is HZMM's own Nexus page.
    pub fn is_self(&self) -> bool {
        is_self_mod(&self.name, self.author.as_deref().unwrap_or(""))
    }
}

/// adaptV2Mod's fallbacks, read straight off the V2 detail.
impl V2ModDetail {
    /// The banner picture: full resolution first (the banner stretches it, a
    /// thumbnail would be blurry), the thumbnails only when it is missing.
    pub fn banner_url(&self) -> Option<&str> {
        non_empty(self.card.picture_url.as_deref())
            .or_else(|| non_empty(self.thumbnail_large_url.as_deref()))
            .or_else(|| non_empty(self.card.thumbnail_url.as_deref()))
    }

    fn uploader_name(&self) -> Option<&str> {
        non_empty(self.uploader.as_ref().map(|u| u.name.as_str()))
    }

    /// uploaded_by: the uploader, else the author.
    pub fn uploaded_by(&self) -> Option<&str> {
        self.uploader_name().or_else(|| non_empty(self.card.author.as_deref()))
    }

    /// author: the author, else the uploader.
    pub fn author_name(&self) -> Option<&str> {
        non_empty(self.card.author.as_deref()).or_else(|| self.uploader_name())
    }

    /// This mod is HZMM's own Nexus page.
    pub fn is_self(&self) -> bool {
        is_self_mod(&self.card.name, self.author_name().unwrap_or(""))
    }
}

impl NexusModFile {
    /// The size in bytes, from the KB figure when the byte count is missing.
    pub fn display_size_bytes(&self) -> f64 {
        if self.size_in_bytes != 0 {
            self.size_in_bytes as f64
        } else {
            self.size as f64 * 1024.0
        }
    }
}

/// The files tab's sections in display order: Nexus category id and label
/// key (1 Main, 2 Update, 3 Optional, 4 Old, 5 Misc; 6 Deleted and 7
/// Archived are not shown).
pub const FILE_CATEGORY_ORDER: [(i64, &str); 5] = [
    (1, "nexusFilesMain"),
    (3, "nexusFilesOptional"),
    (2, "nexusFilesUpdate"),
    (5, "nexusFilesMisc"),
    (4, "nexusFilesOld"),
];

/// A mod's files by category, newest first in each, Deleted (6) and
/// Archived (7) left out.
pub fn group_files(files: &[NexusModFile]) -> BTreeMap<i64, Vec<&NexusModFile>> {
    let mut groups: BTreeMap<i64, Vec<&NexusModFile>> = BTreeMap::new();
    for f in files.iter().filter(|f| f.category_id != 6 && f.category_id != 7) {
        groups.entry(f.category_id).or_default().push(f);
    }
    for list in groups.values_mut() {
        list.sort_by(|a, b| date_ms(&b.uploaded_timestamp).total_cmp(&date_ms(&a.uploaded_timestamp)));
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Uploader;
    use serde_json::json;

    fn detail(v: Value) -> V2ModDetail {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn banner_prefers_the_full_picture() {
        let d = detail(json!({ "modId": 7, "pictureUrl": "full.jpg", "thumbnailLargeUrl": "thumbL.jpg", "thumbnailUrl": "thumbS.jpg" }));
        assert_eq!(d.banner_url(), Some("full.jpg"));
        assert_eq!(detail(json!({ "modId": 7, "thumbnailLargeUrl": "thumbL.jpg" })).banner_url(), Some("thumbL.jpg"));
        assert_eq!(detail(json!({ "modId": 7, "thumbnailUrl": "thumbS.jpg" })).banner_url(), Some("thumbS.jpg"));
        assert_eq!(detail(json!({ "modId": 7, "pictureUrl": "", "thumbnailUrl": "thumbS.jpg" })).banner_url(), Some("thumbS.jpg"));
        assert_eq!(detail(json!({ "modId": 7 })).banner_url(), None);
    }

    #[test]
    fn maps_the_render_fields() {
        let d = detail(json!({ "modId": 7, "downloads": 10, "endorsements": 3, "updatedAt": "t", "author": "A" }));
        assert_eq!(d.card.mod_id, 7);
        assert_eq!(d.card.downloads, 10);
        assert_eq!(d.card.endorsements, 3);
        assert_eq!(d.author_name(), Some("A"));
        assert_eq!(d.uploaded_by(), Some("A"));
        let mut d = d;
        d.uploader = Some(Uploader { name: "U".into(), member_id: 1 });
        assert_eq!(d.author_name(), Some("A"));
        assert_eq!(d.uploaded_by(), Some("U"));
        d.card.author = None;
        assert_eq!(d.author_name(), Some("U"));
    }

    #[test]
    fn self_mod() {
        assert!(is_self_mod("HumanitZ Mod Manager", "Wwww98"));
        assert!(is_self_mod("HumanitZ Mod Manager (HZMM) 1.7", "www98"));
        assert!(!is_self_mod("HumanitZ Mod Manager", "someone"));
        assert!(!is_self_mod("Better Trade", "Wwww98"));
        let mut d = detail(json!({ "name": "HumanitZ Mod Manager" }));
        assert!(!d.is_self());
        d.uploader = Some(Uploader { name: "Wwww98".into(), member_id: 1 });
        assert!(d.is_self());
        let card: V2ModCard = serde_json::from_value(json!({ "name": "humanitz mod manager", "author": "WWWW98" })).unwrap();
        assert!(card.is_self());
    }

    #[test]
    fn dates() {
        assert_eq!(date_ms(&json!(1715710825)), 1715710825000.0);
        assert_eq!(date_ms(&json!("2026-04-17T15:31:48Z")), 1776439908000.0);
        assert_eq!(date_ms(&json!("junk")), 0.0);
        assert_eq!(date_ms(&json!(null)), 0.0);
        assert_eq!(date_ms(&json!(-5)), 0.0);
        assert_eq!(file_date_suffix(&json!(0)), "");
        assert!(file_date_suffix(&json!(1715710825)).starts_with(" · "));
    }

    #[test]
    fn groups_files_newest_first() {
        let file = |id: i64, cat: i64, ts: Value| NexusModFile { file_id: id, category_id: cat, uploaded_timestamp: ts, ..Default::default() };
        let files = vec![
            file(1, 1, json!(100)),
            file(2, 1, json!("2026-04-17T15:31:48Z")),
            file(3, 6, json!(300)),
            file(4, 4, json!(50)),
            file(5, 7, json!(10)),
            file(6, 1, json!(200)),
        ];
        let groups = group_files(&files);
        assert_eq!(groups.keys().copied().collect::<Vec<_>>(), vec![1, 4]);
        assert_eq!(groups[&1].iter().map(|f| f.file_id).collect::<Vec<_>>(), vec![2, 6, 1]);
        let sized = NexusModFile { size: 2, ..Default::default() };
        assert_eq!(sized.display_size_bytes(), 2048.0);
    }
}
