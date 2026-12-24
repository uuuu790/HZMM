//! ipc/nexus-file-family.ts — which Nexus files are versions of the SAME
//! file. The update checker (is there a newer version of what's installed?)
//! and the update flow (which receipt does an incoming file replace?) must
//! agree, or the checker would offer an update the flow installs as a
//! separate mod.
//!
//! Nexus records it itself: a version uploaded as an update of a file keeps
//! that file's `group_id`. Authors may rename every upload, so the name alone
//! misses those; same-name stays as a second signal for authors who upload
//! each version as a new file under an unchanged name. On a multi-variant page
//! each variant is its own group with its own name, so neither crosses over.
//! A file withdrawn with all of its versions may still have a successor
//! neither signal shows ([`successor_of_withdrawn`]; 1.x had no such rule).

use crate::types::NexusModFile;

pub fn is_same_file_family(a: Option<&NexusModFile>, b: Option<&NexusModFile>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    if a.group_id.is_some() && a.group_id == b.group_id {
        return true;
    }
    a.name == b.name
}

/// A main file of its page.
pub fn is_main(f: &NexusModFile) -> bool {
    f.category_id == 1 || f.category_name.to_lowercase().contains("main")
}

/// Archived / deleted uploads (V2 category 7 / 6) are withdrawn from the
/// files tab: never offered as the version to update to.
pub fn is_retired_file(f: Option<&NexusModFile>) -> bool {
    let Some(f) = f else {
        return false;
    };
    let cat = f.category_name.to_lowercase();
    f.category_id == 6 || f.category_id == 7 || cat.contains("archiv") || cat.contains("delet")
}

/// The first run of letters and digits in a file's name, lowercase.
fn first_word(name: &str) -> String {
    let word: String = name.chars().skip_while(|c| !c.is_alphanumeric()).take_while(|c| c.is_alphanumeric()).collect();
    word.to_lowercase()
}

/// The file an author went on with after withdrawing `old` and every other
/// version of it: put up as a new file under a new name, which Nexus
/// connects to nothing (mods/152 did so twice), so whoever had `old` was
/// never told of a newer one. It is the page's main file, if there is just
/// one, went up after `old`, and its name starts with the same word. None
/// while anything of `old`'s own family is still up, and for a page of
/// several main files: any of them may be a different variant. (Of the 132
/// HumanitZ pages on 2026-12-23, 9 had such files, 45 of them, and in each
/// case the main file was what the author had gone on with.)
pub fn successor_of_withdrawn<'a>(old: &NexusModFile, files: &'a [NexusModFile]) -> Option<&'a NexusModFile> {
    if !is_retired_file(Some(old)) || files.iter().any(|f| is_same_file_family(Some(f), Some(old)) && !is_retired_file(Some(f))) {
        return None;
    }
    let mut main = files.iter().filter(|f| is_main(f));
    let (Some(only), None) = (main.next(), main.next()) else {
        return None;
    };
    let word = first_word(&old.name);
    (only.uploaded_ms() > old.uploaded_ms() && !word.is_empty() && first_word(&only.name) == word).then_some(only)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: i64, group: Option<i64>, name: &str) -> NexusModFile {
        NexusModFile { file_id: id, group_id: group, name: name.into(), ..Default::default() }
    }

    #[test]
    fn group_or_name() {
        let a = file(1, Some(9), "Cam v1");
        assert!(is_same_file_family(Some(&a), Some(&file(2, Some(9), "Cam v2"))));
        assert!(is_same_file_family(Some(&a), Some(&file(3, Some(8), "Cam v1"))));
        assert!(!is_same_file_family(Some(&a), Some(&file(4, Some(8), "Other"))));
        assert!(!is_same_file_family(Some(&file(5, None, "x")), Some(&file(6, None, "y"))));
        assert!(!is_same_file_family(None, Some(&a)));
    }

    #[test]
    fn retired() {
        let mut f = file(1, None, "x");
        f.category_id = 7;
        assert!(is_retired_file(Some(&f)));
        f.category_id = 4;
        f.category_name = "ARCHIVED".into();
        assert!(is_retired_file(Some(&f)));
        f.category_name = "OLD_VERSION".into();
        assert!(!is_retired_file(Some(&f)));
        assert!(!is_retired_file(None));
    }

    fn upload(id: i64, group: i64, name: &str, category_id: i64, day: i64) -> NexusModFile {
        NexusModFile { category_id, uploaded_timestamp: serde_json::json!(1_790_000_000 + day * 86_400), ..file(id, Some(group), name) }
    }

    /// mods/152 as Nexus lists it.
    fn character_cam() -> Vec<NexusModFile> {
        vec![
            upload(473, 8036121, "Bailing CharacterCamera 1.1EB V1.0.0 P", 7, 0),
            upload(484, 8036160, "Bailing CharacterCamera 1.1EB03 V1.0.1 P", 7, 2),
            upload(485, 8048088, "Bailing CharacterCamera 1.1EB03 V1.0.1 P", 7, 3),
            upload(514, 8048088, "Bailing CharacterCamera 1.1Spooky V1.1.0", 7, 23),
            upload(516, 8196111, "Bailing CharacterCamera 1.1A Spooky V1.1.1", 4, 24),
            upload(541, 8196111, "Bailing CharacterCamera 1.1X Spooky V1.1.3", 7, 34),
            upload(568, 8196111, "Bailing CharacterCamera 1.1Z V1.1.4", 1, 46),
        ]
    }

    #[test]
    fn a_file_withdrawn_with_all_its_versions_is_followed_by_the_page_s_only_main_file() {
        let files = character_cam();
        let next = |id: i64| successor_of_withdrawn(files.iter().find(|f| f.file_id == id).unwrap(), &files).map(|f| f.file_id);
        assert_eq!([473, 484, 485, 514].map(next), [Some(568); 4]);
        // Of its own family there are files up: that is where its update is.
        assert_eq!([516, 541, 568].map(next), [None; 3]);
    }

    #[test]
    fn no_successor_is_guessed_where_it_could_be_another_variant() {
        let old = upload(1, 10, "Backpack 50", 7, 0);
        let main = |id, name| upload(id, 20 + id, name, 1, 5);
        let next = |files: &[NexusModFile]| successor_of_withdrawn(&old, files).map(|f| f.file_id);
        assert_eq!(next(&[old.clone(), main(2, "BACKPACK_60")]), Some(2));
        assert_eq!(next(&[old.clone(), main(2, "Backpack 60"), main(3, "Backpack 90")]), None);
        assert_eq!(next(&[old.clone(), main(2, "Beast of Burden")]), None);
        assert_eq!(next(&[old.clone(), upload(2, 22, "Backpack 60", 3, 5)]), None);
        // Up before the withdrawn one.
        assert_eq!(next(&[old.clone(), upload(2, 22, "Backpack 60", 1, -5)]), None);
        // Names without a letter or digit have no word in common.
        let nameless = upload(1, 10, "--", 7, 0);
        assert!(successor_of_withdrawn(&nameless, &[nameless.clone(), upload(2, 22, "??", 1, 5)]).is_none());
        // Still up: not withdrawn.
        let up = upload(1, 10, "Backpack 50", 4, 0);
        assert!(successor_of_withdrawn(&up, &[up.clone(), main(2, "Backpack 60")]).is_none());
    }
}
