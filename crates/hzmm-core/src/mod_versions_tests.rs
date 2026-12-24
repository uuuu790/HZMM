// Ported from tests/ipc/mod-versions.test.js (the receipt-selection half is in
// nexus_install_tracker_tests.rs and repeated here where it uses snapshots).

use super::*;
use crate::fsx::fault::{self, Op};
use crate::nexus_install_tracker::{merge_link_into_receipts, select_receipt_for_rollback};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

struct Env {
    _tmp: tempfile::TempDir,
    root: String,
    paks_a: String,
    ue4ss: String,
    retention: String,
    paks: Vec<String>,
    log: Logger,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().into_owned();
    let paks_a = np::join2(&root, "Paks");
    let ue4ss = np::join2(&root, "Mods");
    let retention = np::join2(&root, "mod-versions");
    for d in [&paks_a, &ue4ss, &retention] {
        fs::create_dir_all(d).unwrap();
    }
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let log = Logger::new(&tmp.path().join("logs"));
    Env { paks: vec![paks_a.clone()], _tmp: tmp, root, paks_a, ue4ss, retention, log }
}

fn pak(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Pak }
}
fn lua(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Ue4ss }
}

fn receipt(lms: Vec<LocalModRef>) -> NexusInstallReceipt {
    NexusInstallReceipt {
        mod_id: 42,
        file_id: Some(7),
        version: Some(Some("1.0".into())),
        local_mods: Some(lms),
        ..Default::default()
    }
}
fn full_receipt() -> NexusInstallReceipt {
    receipt(vec![pak("Cool"), lua("CoolLua")])
}

fn write(path: &str, s: &str) {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, s).unwrap();
}
fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap()
}
fn names(dir: &str) -> Vec<String> {
    let mut v = fsx::read_dir_names(dir).unwrap();
    v.sort();
    v
}

impl Env {
    fn locs(&self) -> PakLocations<'_> {
        PakLocations { paks_paths: &self.paks, ue4ss_mods_path: Some(&self.ue4ss) }
    }
    fn p(&self, rel: &str) -> String {
        np::join2(&self.paks_a, rel)
    }
    fn u(&self, rel: &str) -> String {
        crate::pjoin!(&self.ue4ss, "CoolLua", rel)
    }
    fn seed(&self) {
        write(&self.p("Cool_P.pak"), "OLD-PAK");
        write(&self.u("Scripts/main.lua"), "OLD-LUA");
        write(&self.u("enabled.txt"), "");
    }
    fn update_to(&self, tag: &str) {
        write(&self.p("Cool_P.pak"), &format!("{tag}-PAK"));
        write(&self.u("Scripts/main.lua"), &format!("{tag}-LUA"));
        write(&self.u("preset.json"), &format!("{tag}-PRESET"));
    }
    fn live(&self) -> (String, String, Option<String>) {
        (read(&self.p("Cool_P.pak")), read(&self.u("Scripts/main.lua")), fs::read_to_string(self.u("preset.json")).ok())
    }
    fn archive(&self, r: &NexusInstallReceipt, now: i64) -> Option<Archived> {
        archive_mod_version(&self.log, &self.locs(), &self.retention, r, now, true).unwrap()
    }
    fn restore(&self, dir: &str, current: &[&str]) -> Result<RolledBack> {
        self.restore_with(&self.locs(), dir, current, None)
    }
    fn restore_with(
        &self,
        locs: &PakLocations,
        dir: &str,
        current: &[&str],
        commit: Option<&mut dyn FnMut(&RolledBack) -> Result<()>>,
    ) -> Result<RolledBack> {
        let current: Vec<LocalModRef> = current.iter().map(|s| pak(s)).collect();
        restore_archived_version(
            &self.log,
            locs,
            &self.paks_a,
            dir,
            RollbackOptions { staging_root: &self.root, current_mods: &current, commit },
        )
    }
    fn staging_left(&self) -> Vec<String> {
        names(&self.root).into_iter().filter(|n| n.starts_with("_hzmm_rollback_")).collect()
    }
    fn snapshots(&self) -> Vec<String> {
        names(&np::join2(&self.retention, "42"))
    }
}

fn new_state() -> (String, String, Option<String>) {
    ("NEW-PAK".into(), "NEW-LUA".into(), Some("NEW-PRESET".into()))
}

// --- mergeLinkIntoReceipts ------------------------------------------------

#[test]
fn link_creates_merges_and_fills_only_what_is_missing() {
    let out = merge_link_into_receipts(&[], 42, &pak("Cool"), Some(7), Some("1.2"), 1000);
    assert_eq!(
        serde_json::to_value(&out).unwrap(),
        json!([{ "modId": 42, "fileId": 7, "installedAt": 1000, "version": "1.2", "localMods": [{ "name": "Cool", "modType": "PAK" }] }])
    );
    let r = vec![NexusInstallReceipt { mod_id: 42, file_id: Some(7), installed_at: 1, version: Some(Some("1.0".into())), local_mods: Some(vec![pak("Cool")]), ..Default::default() }];
    let once = merge_link_into_receipts(&r, 42, &lua("CoolLua"), None, None, 2);
    assert_eq!(once[0].local_mods.as_ref().unwrap().len(), 2);
    let twice = merge_link_into_receipts(&once, 42, &lua("CoolLua"), None, None, 3);
    assert_eq!(twice[0].local_mods.as_ref().unwrap().len(), 2);

    let no_file = vec![NexusInstallReceipt { mod_id: 42, file_id: None, installed_at: 1, version: Some(None), local_mods: Some(vec![]), ..Default::default() }];
    let filled = merge_link_into_receipts(&no_file, 42, &pak("X"), Some(9), Some("2.0"), 0);
    assert_eq!((filled[0].file_id, filled[0].version_str()), (Some(9), Some("2.0")));
    let has_file = vec![NexusInstallReceipt { mod_id: 42, file_id: Some(7), installed_at: 1, version: Some(Some("1.0".into())), local_mods: Some(vec![]), ..Default::default() }];
    let kept = merge_link_into_receipts(&has_file, 42, &pak("X"), Some(9), Some("2.0"), 0);
    assert_eq!((kept[0].file_id, kept[0].version_str()), (Some(7), Some("1.0")));
}

// --- archive / list / restore ---------------------------------------------

#[test]
fn archive_list_restore_roundtrip() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    assert_eq!(archived.entries, 2);
    let listed = list_mod_versions(&e.retention);
    let v = &listed["42"];
    assert_eq!(v.len(), 1);
    assert_eq!((v[0].version.as_deref(), v[0].file_id, v[0].saved_at), (Some("1.0"), Some(7), 1000));
    assert_eq!(v[0].mods, vec![pak("Cool"), lua("CoolLua")]);
    // The manifest as the TS build wrote it, key order and layout included.
    let want = json!({ "type": "mod-version", "version": 1, "modId": 42, "fileId": 7, "modVersion": "1.0", "savedAt": 1000, "entries": [
        { "kind": "PAK", "filename": "Cool_P.pak", "files": ["Cool_P.pak"], "name": "Cool" },
        { "kind": "UE4SS", "name": "CoolLua" },
    ] });
    assert_eq!(read(&np::join2(&archived.dir, "manifest.json")), fsx::json_string(&want, 2));

    write(&e.p("Cool_P.pak"), "NEW-PAK");
    write(&e.u("Scripts/main.lua"), "NEW-LUA");
    let restored = e.restore(&v[0].dir, &[]).unwrap();
    assert_eq!((restored.mod_id, restored.file_id, restored.version.as_deref()), (42, Some(7), Some("1.0")));
    assert_eq!(restored.local_mods.len(), 2);
    assert_eq!(read(&e.p("Cool_P.pak")), "OLD-PAK");
    assert_eq!(read(&e.u("Scripts/main.lua")), "OLD-LUA");
    assert!(e.staging_left().is_empty());
}

#[test]
fn the_disabled_form_survives_archive_and_restore() {
    let e = env();
    write(&e.p("Cool_P.pak.disabled"), "OLD");
    let archived = e.archive(&receipt(vec![pak("Cool")]), 2000).unwrap();
    assert_eq!(archived.entries, 1);
    fs::remove_file(e.p("Cool_P.pak.disabled")).unwrap();
    write(&e.p("Cool_P.pak"), "NEW");
    e.restore(&archived.dir, &[]).unwrap();
    assert!(Path::new(&e.p("Cool_P.pak.disabled")).exists());
    assert!(!Path::new(&e.p("Cool_P.pak")).exists());
}

#[test]
fn keeps_only_the_newest_snapshots_and_prune_can_wait() {
    let e = env();
    e.seed();
    for i in 1..=4 {
        e.archive(&full_receipt(), i * 1000);
    }
    assert_eq!(e.snapshots(), vec!["3000", "4000"]);

    let e = env();
    e.seed();
    e.archive(&full_receipt(), 1000);
    e.archive(&full_receipt(), 2000);
    let a3 = archive_mod_version(&e.log, &e.locs(), &e.retention, &full_receipt(), 3000, false).unwrap().unwrap();
    assert_eq!(e.snapshots(), vec!["1000", "2000", "3000"]);
    fs::remove_dir_all(&a3.dir).unwrap();
    assert_eq!(e.snapshots(), vec!["1000", "2000"]);
    archive_mod_version(&e.log, &e.locs(), &e.retention, &full_receipt(), 4000, false).unwrap();
    prune_mod_versions(&e.log, &np::join2(&e.retention, "42"), KEEP_VERSIONS);
    assert_eq!(e.snapshots(), vec!["2000", "4000"]);
    assert_eq!(prune_mod_versions(&e.log, &np::join2(&e.root, "nope"), KEEP_VERSIONS), 0);
}

#[test]
fn nothing_on_disk_archives_nothing() {
    let e = env();
    assert_eq!(e.archive(&full_receipt(), 5000), None);
    assert!(list_mod_versions(&e.retention).is_empty());
}

#[test]
fn a_part_that_cannot_be_copied_leaves_no_version() {
    // A half copy would read as whole: a rollback to it would take the new
    // pak out and have none to put in its place.
    for part in ["Cool_P.pak", "main.lua", "manifest.json"] {
        let e = env();
        e.seed();
        let _g = fault::set(move |op, a, b| {
            let to = if op == Op::Write { Some(a) } else { b };
            (matches!(op, Op::Copy | Op::Write) && to.is_some_and(|t| t.contains("mod-versions") && np::basename(t) == part))
                .then(|| fault::os(112))
                .flatten()
        });
        let r = archive_mod_version(&e.log, &e.locs(), &e.retention, &full_receipt(), 1000, true);
        assert!(r.unwrap_err().message.contains("ENOSPC"), "{part}");
        assert!(e.snapshots().is_empty(), "{part}");
    }
}

#[test]
fn a_tampered_traversal_name_keeps_the_snapshot_from_being_put_back() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 6000).unwrap();
    let mp = np::join2(&archived.dir, "manifest.json");
    let mut manifest: Value = serde_json::from_str(&read(&mp)).unwrap();
    manifest["entries"].as_array_mut().unwrap().push(json!({ "kind": "UE4SS", "name": "../evil" }));
    fs::write(&mp, manifest.to_string()).unwrap();
    e.update_to("NEW");
    assert!(!read_snapshot(&e.log, &archived.dir).unwrap().complete);
    assert!(e.restore(&archived.dir, &[]).unwrap_err().message.contains("incomplete"));
    assert_eq!(e.live(), new_state());
    assert!(!Path::new(&np::join2(&e.root, "evil")).exists());
    assert!(e.staging_left().is_empty());
}

// --- a rollback is all or nothing -------------------------------------------

#[test]
fn files_the_saved_version_never_had_go_too() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    e.restore(&archived.dir, &[]).unwrap();
    assert_eq!(e.live(), ("OLD-PAK".into(), "OLD-LUA".into(), None));
}

#[test]
fn a_pak_the_game_holds_changes_nothing() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let held = e.p("Cool_P.pak");
    let _g = fault::set(move |op, a, _| if op == Op::Rename && a == held { fault::os(32) } else { None });
    assert!(e.restore(&archived.dir, &[]).unwrap_err().message.contains("EBUSY"));
    assert_eq!(e.live(), new_state());
    assert!(e.staging_left().is_empty());
    assert_eq!(read_snapshot(&e.log, &archived.dir).unwrap().items.len(), 2);
}

#[test]
fn a_mod_folder_that_cannot_move_puts_the_moved_pak_back() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let held = np::join2(&e.ue4ss, "CoolLua");
    let _g = fault::set(move |op, a, _| if op == Op::Rename && a == held { fault::os(5) } else { None });
    assert!(e.restore(&archived.dir, &[]).unwrap_err().message.contains("EPERM"));
    assert_eq!(e.live(), new_state());
    assert!(e.staging_left().is_empty());
}

#[test]
fn a_full_disk_while_copying_touches_nothing_live() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let renames = Rc::new(Cell::new(0));
    let r2 = renames.clone();
    let _g = fault::set(move |op, _, b| match op {
        Op::Rename => {
            r2.set(r2.get() + 1);
            None
        }
        Op::Copy if b.is_some_and(|to| to.contains("_hzmm_rollback_") && to.ends_with("main.lua")) => fault::os(112),
        _ => None,
    });
    assert!(e.restore(&archived.dir, &[]).unwrap_err().message.contains("ENOSPC"));
    assert_eq!(renames.get(), 0);
    assert_eq!(e.live(), new_state());
    assert!(e.staging_left().is_empty());
}

fn fails_moving_the_folder_in(e: &Env) -> fault::Guard {
    let target = np::join2(&e.ue4ss, "CoolLua");
    fault::set(move |op, a, b| {
        if op == Op::Rename && a.contains("\\new\\") && b == Some(target.as_str()) {
            fault::os(998)
        } else {
            None
        }
    })
}

#[test]
fn a_failure_while_moving_in_brings_back_what_moved_out() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let _g = fails_moving_the_folder_in(&e);
    assert!(e.restore(&archived.dir, &[]).unwrap_err().message.contains("EACCES"));
    assert_eq!(e.live(), new_state());
    assert!(e.staging_left().is_empty());
}

#[test]
fn a_saved_pak_that_moved_in_is_taken_out_again_on_failure() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    fs::remove_file(e.p("Cool_P.pak")).unwrap();
    write(&e.p("z1_CoolV2_P.pak"), "NEW-PAK");
    write(&e.u("Scripts/main.lua"), "NEW-LUA");
    let _g = fails_moving_the_folder_in(&e);
    assert!(e.restore(&archived.dir, &["z1_CoolV2"]).unwrap_err().message.contains("EACCES"));
    assert_eq!(names(&e.paks_a), vec!["z1_CoolV2_P.pak"]);
    assert_eq!(read(&e.p("z1_CoolV2_P.pak")), "NEW-PAK");
    assert_eq!(read(&e.u("Scripts/main.lua")), "NEW-LUA");
    assert!(e.staging_left().is_empty());
}

#[test]
fn when_a_moved_file_cannot_go_back_the_folder_stays_and_is_named() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let held = np::join2(&e.ue4ss, "CoolLua");
    let _g = fault::set(move |op, a, _| {
        if op != Op::Rename {
            None
        } else if a == held {
            fault::os(5)
        } else if a.contains("\\old\\") {
            fault::os(32)
        } else {
            None
        }
    });
    let message = e.restore(&archived.dir, &[]).unwrap_err().message;
    let kept = e.staging_left();
    assert_eq!(kept.len(), 1);
    assert!(message.contains("EPERM"), "{message}");
    assert!(message.contains(&np::join2(&e.root, &kept[0])), "{message}");
    assert!(names(&crate::pjoin!(&e.root, &kept[0], "old")).iter().any(|n| n.ends_with("Cool_P.pak")));
    // That folder holds the only copy of what could not go back: it stays
    // marked, so the next launch tells of it too.
    assert!(Path::new(&crate::pjoin!(&e.root, &kept[0], crate::interrupted::IN_PROGRESS)).exists());
}

#[test]
fn a_rollback_whose_folder_cannot_be_removed_is_over_all_the_same() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    // A scanner holds a file that just moved: the folder will not go.
    let _g = fault::set(|op, a, _| {
        if op == Op::Remove && np::basename(a).starts_with("_hzmm_rollback_") {
            fault::os(32)
        } else {
            None
        }
    });
    e.restore(&archived.dir, &[]).unwrap();
    let kept = e.staging_left();
    assert_eq!(kept.len(), 1);
    // It holds the version rolled back from and no mark: no rollback cut off.
    assert!(!names(&crate::pjoin!(&e.root, &kept[0], "old")).is_empty());
    assert!(!Path::new(&crate::pjoin!(&e.root, &kept[0], crate::interrupted::IN_PROGRESS)).exists());
}

#[test]
fn a_rollback_cut_off_keeps_its_mark() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    // HZMM is ended with the saved version in place, before its record is
    // written (here the thread stops instead).
    let mut commit = |_: &RolledBack| -> Result<()> { panic!("HZMM was ended") };
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        e.restore_with(&e.locs(), &archived.dir, &[], Some(&mut commit))
    }));
    assert!(cut.is_err());
    let kept = e.staging_left();
    assert_eq!(kept.len(), 1);
    assert!(Path::new(&crate::pjoin!(&e.root, &kept[0], crate::interrupted::IN_PROGRESS)).exists());
    assert!(!names(&crate::pjoin!(&e.root, &kept[0], "old")).is_empty());
}

#[test]
fn the_current_paks_go_under_whatever_name_they_have_now() {
    let e = env();
    e.seed();
    let archived = e.archive(&receipt(vec![pak("Cool")]), 1000).unwrap();
    fs::remove_file(e.p("Cool_P.pak")).unwrap();
    write(&e.p("z1_CoolV2_P.pak"), "NEW-PAK");
    write(&e.p("CoolExtras_P.pak"), "SIBLING");
    e.restore(&archived.dir, &["z1_CoolV2"]).unwrap();
    assert_eq!(names(&e.paks_a), vec!["CoolExtras_P.pak", "Cool_P.pak"]);
    assert_eq!(read(&e.p("Cool_P.pak")), "OLD-PAK");
    assert_eq!(read(&e.p("CoolExtras_P.pak")), "SIBLING");
}

#[test]
fn refuses_an_empty_snapshot_and_a_ue4ss_half_with_nowhere_to_go() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    let no_ue4ss = PakLocations { paks_paths: &e.paks, ue4ss_mods_path: None };
    assert_eq!(e.restore_with(&no_ue4ss, &archived.dir, &[], None).unwrap_err().message, "UE4SS Mods folder not found");
    assert_eq!(e.live().0, "OLD-PAK");

    let mp = np::join2(&archived.dir, "manifest.json");
    let mut manifest: Value = serde_json::from_str(&read(&mp)).unwrap();
    write(&crate::pjoin!(&archived.dir, "paks", "Cool_P.exe"), "not a pak");
    manifest["entries"] = json!([
        { "kind": "PAK", "name": "Cool", "filename": "Cool_P.exe" },
        { "kind": "PAK", "name": "Gone", "filename": "Gone_P.pak" },
    ]);
    fs::write(&mp, manifest.to_string()).unwrap();
    assert!(e.restore(&archived.dir, &[]).unwrap_err().message.contains("nothing that can be put back"));
    assert_eq!(e.live().0, "OLD-PAK");
    assert!(!Path::new(&e.p("Cool_P.exe")).exists());
    assert!(e.staging_left().is_empty());
}

#[test]
fn a_saved_version_missing_a_file_is_not_put_back() {
    let e = env();
    write(&e.p("CoolA_P.pak"), "OLD-A");
    write(&e.p("CoolB_P.pak"), "OLD-B");
    let archived = e.archive(&receipt(vec![pak("CoolA"), pak("CoolB")]), 1000).unwrap();
    write(&e.p("CoolA_P.pak"), "NEW-A");
    write(&e.p("CoolB_P.pak"), "NEW-B");
    fs::remove_file(crate::pjoin!(&archived.dir, "paks", "CoolB_P.pak")).unwrap();
    assert!(!read_snapshot(&e.log, &archived.dir).unwrap().complete);
    assert!(e.restore(&archived.dir, &["CoolA", "CoolB"]).unwrap_err().message.contains("incomplete"));
    assert_eq!(read(&e.p("CoolA_P.pak")), "NEW-A");
    assert_eq!(read(&e.p("CoolB_P.pak")), "NEW-B");
    assert!(e.staging_left().is_empty());
    // The log says which entry was left out and why, as Node's statSync did.
    let log = fs::read_to_string(e.log.file_path()).unwrap();
    let gone = crate::pjoin!(&archived.dir, "paks", "CoolB_P.pak");
    assert!(
        log.contains(&format!("mod-versions: snapshot entry CoolB left out: ENOENT: no such file or directory, stat '{gone}'")),
        "{log}"
    );
}

#[test]
fn a_whole_snapshot_reads_complete() {
    let e = env();
    e.seed();
    let a = e.archive(&full_receipt(), 1000).unwrap();
    assert!(read_snapshot(&e.log, &a.dir).unwrap().complete);
}

#[test]
fn a_folder_named_like_the_pak_elsewhere_is_left_alone() {
    let e = env();
    e.seed();
    let archived = e.archive(&receipt(vec![pak("Cool")]), 1000).unwrap();
    write(&e.p("Cool_P.pak"), "NEW-PAK");
    let paks_b = np::join2(&e.root, "PaksB");
    write(&crate::pjoin!(&paks_b, "Cool_P.pak", "edited.uasset"), "HOURS OF WORK");
    let both = vec![e.paks_a.clone(), paks_b.clone()];
    let locs = PakLocations { paks_paths: &both, ue4ss_mods_path: Some(&e.ue4ss) };
    e.restore_with(&locs, &archived.dir, &["Cool"], None).unwrap();
    assert_eq!(read(&e.p("Cool_P.pak")), "OLD-PAK");
    assert_eq!(read(&crate::pjoin!(&paks_b, "Cool_P.pak", "edited.uasset")), "HOURS OF WORK");
}

#[test]
fn a_folder_where_the_saved_pak_goes_stops_everything() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    fs::remove_file(e.p("Cool_P.pak")).unwrap();
    write(&crate::pjoin!(&e.paks_a, "Cool_P.pak", "edited.uasset"), "HOURS OF WORK");
    let renames = Rc::new(Cell::new(0));
    let r2 = renames.clone();
    let _g = fault::set(move |op, _, _| {
        if op == Op::Rename {
            r2.set(r2.get() + 1);
        }
        None
    });
    let err = e.restore(&archived.dir, &[]).unwrap_err().message;
    assert_eq!(err, "Cool_P.pak is in the way and is not a file — nothing was changed");
    assert_eq!(renames.get(), 0);
    assert_eq!(read(&crate::pjoin!(&e.paks_a, "Cool_P.pak", "edited.uasset")), "HOURS OF WORK");
    assert_eq!(read(&e.u("Scripts/main.lua")), "NEW-LUA");
    assert!(e.staging_left().is_empty());
}

#[test]
fn commit_runs_with_the_saved_version_in_place() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let mut seen: Option<(RolledBack, (String, String, Option<String>), usize)> = None;
    let mut commit = |done: &RolledBack| -> Result<()> {
        seen = Some((done.clone(), e.live(), e.staging_left().len()));
        Ok(())
    };
    let restored = e.restore_with(&e.locs(), &archived.dir, &[], Some(&mut commit)).unwrap();
    let (done, live, staging) = seen.unwrap();
    assert_eq!(done, restored);
    assert_eq!((done.mod_id, done.file_id, done.version.as_deref()), (42, Some(7), Some("1.0")));
    assert_eq!(live, ("OLD-PAK".into(), "OLD-LUA".into(), None));
    assert_eq!(staging, 1);
    assert!(e.staging_left().is_empty());
}

#[test]
fn a_failing_commit_undoes_the_rollback() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let mut commit = |_: &RolledBack| -> Result<()> { Err(Error::msg("ENOSPC: the receipt could not be written")) };
    let err = e.restore_with(&e.locs(), &archived.dir, &[], Some(&mut commit)).unwrap_err();
    assert!(err.message.contains("ENOSPC"));
    assert_eq!(e.live(), new_state());
    assert!(e.staging_left().is_empty());
    let snap = read_snapshot(&e.log, &archived.dir).unwrap();
    assert!(snap.complete);
    assert_eq!(snap.items.len(), 2);
}

#[test]
fn notes_which_file_replaced_a_snapshot() {
    let e = env();
    e.seed();
    let a = e.archive(&full_receipt(), 1000).unwrap();
    assert_eq!(read_snapshot(&e.log, &a.dir).unwrap().superseded_by, None);
    note_snapshot_successor(&e.log, &a.dir, Some(9));
    let snap = read_snapshot(&e.log, &a.dir).unwrap();
    assert_eq!((snap.mod_id, snap.file_id, snap.version.as_deref(), snap.superseded_by), (42, Some(7), Some("1.0"), Some(9)));
    assert_eq!(snap.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["Cool", "CoolLua"]);
    note_snapshot_successor(&e.log, &np::join2(&e.root, "nope"), Some(9));
}

#[test]
fn a_manifest_with_bytes_that_are_not_utf8_still_lists_and_restores() {
    // A version string another tool saved in an old code page: read as
    // Node reads it (U+FFFD), the snapshot stays listed and goes back.
    let e = env();
    e.seed();
    let a = e.archive(&full_receipt(), 1000).unwrap();
    let mp = np::join2(&a.dir, "manifest.json");
    let text = read(&mp);
    let key = "\"modVersion\": \"1.0";
    let at = text.find(key).unwrap() + key.len();
    let mut bytes = text.into_bytes();
    bytes.insert(at, 0xE9);
    fs::write(&mp, bytes).unwrap();

    let listed = list_mod_versions(&e.retention);
    assert_eq!(listed["42"].len(), 1);
    assert_eq!(listed["42"][0].version.as_deref(), Some("1.0\u{FFFD}"));
    note_snapshot_successor(&e.log, &a.dir, Some(9));
    let snap = read_snapshot(&e.log, &a.dir).unwrap();
    assert!(snap.complete);
    assert_eq!((snap.version.as_deref(), snap.superseded_by), (Some("1.0\u{FFFD}"), Some(9)));
    e.update_to("NEW");
    let restored = e.restore(&a.dir, &[]).unwrap();
    assert_eq!(restored.version.as_deref(), Some("1.0\u{FFFD}"));
    assert_eq!(read(&e.p("Cool_P.pak")), "OLD-PAK");
}

#[test]
fn a_version_that_is_not_text_reads_as_js_showed_it() {
    // The page showed `(v${modVersion})` for a truthy value: a number as JS
    // String() writes it, true as "true"; 0, false and "" not at all.
    let e = env();
    e.seed();
    let a = e.archive(&full_receipt(), 1000).unwrap();
    let mp = np::join2(&a.dir, "manifest.json");
    let original = read(&mp);
    let with = |value: &str| original.replace("\"modVersion\": \"1.0\"", &format!("\"modVersion\": {value}"));
    for (value, shown) in [
        ("2.0", Some("2")),
        ("1.50", Some("1.5")),
        ("1e21", Some("1e+21")),
        ("-0.0", None),
        ("true", Some("true")),
        ("0", None),
        ("false", None),
        ("\"\"", None),
        ("null", None),
        ("[2]", None),
        ("\"2.0\"", Some("2.0")),
    ] {
        fs::write(&mp, with(value)).unwrap();
        assert_eq!(list_mod_versions(&e.retention)["42"][0].version.as_deref(), shown, "{value}");
        assert_eq!(read_snapshot(&e.log, &a.dir).unwrap().version.as_deref(), shown, "{value}");
    }
    fs::write(&mp, with("2.0")).unwrap();
    e.update_to("NEW");
    let restored = e.restore(&a.dir, &[]).unwrap();
    assert_eq!(restored.version.as_deref(), Some("2"));
    assert_eq!(read(&e.p("Cool_P.pak")), "OLD-PAK");
}

#[test]
fn an_old_pak_only_snapshot_will_not_roll_back_an_iostore_mod() {
    let e = env();
    write(&e.p("Cool_P.pak"), "OLD");
    let a = e.archive(&receipt(vec![pak("Cool")]), 1000).unwrap();
    // As a pre-1.7.6 manifest: the pak alone, no `files`.
    let mp = np::join2(&a.dir, "manifest.json");
    let mut manifest: Value = serde_json::from_str(&read(&mp)).unwrap();
    manifest["entries"][0].as_object_mut().unwrap().remove("files");
    fs::write(&mp, manifest.to_string()).unwrap();
    write(&e.p("Cool_P.utoc"), "NEW-TOC");
    assert!(e.restore(&a.dir, &[]).unwrap_err().message.starts_with("This snapshot was saved before HZMM kept a pak's .ucas/.utoc files"));
    // Without containers on disk it goes back as before.
    fs::remove_file(e.p("Cool_P.utoc")).unwrap();
    e.restore(&a.dir, &[]).unwrap();
    assert_eq!(read(&e.p("Cool_P.pak")), "OLD");
}

#[test]
fn iostore_files_are_kept_and_put_back_with_their_pak() {
    let e = env();
    write(&e.p("z1_Cool_P.pak"), "OLD-PAK");
    write(&e.p("z1_Cool_P.ucas"), "OLD-UCAS");
    write(&e.p("z1_Cool_P.utoc"), "OLD-UTOC");
    let a = e.archive(&receipt(vec![pak("Cool")]), 1000).unwrap();
    let snap = read_snapshot(&e.log, &a.dir).unwrap();
    assert_eq!(snap.items[0].filename.as_deref(), Some("z1_Cool_P.pak"));
    assert_eq!(snap.items[0].files.len(), 3);
    for f in ["z1_Cool_P.pak", "z1_Cool_P.ucas", "z1_Cool_P.utoc"] {
        fs::remove_file(e.p(f)).unwrap();
    }
    write(&e.p("Cool_P.pak"), "NEW");
    e.restore(&a.dir, &[]).unwrap();
    assert_eq!(names(&e.paks_a), vec!["z1_Cool_P.pak", "z1_Cool_P.ucas", "z1_Cool_P.utoc"]);
    assert_eq!(read(&e.p("z1_Cool_P.ucas")), "OLD-UCAS");
}

// --- selectReceiptForRollback (mod-versions.test.js's own cases) -------------

#[test]
fn rollback_receipt_selection() {
    let r = |file: i64, name: &str| NexusInstallReceipt {
        mod_id: 42,
        file_id: Some(file),
        local_mods: Some(vec![pak(name)]),
        ..Default::default()
    };
    let (a, b) = (r(1, "CoolA"), r(3, "CoolB"));
    let other = NexusInstallReceipt { mod_id: 7, file_id: Some(1), local_mods: Some(vec![pak("CoolB")]), ..Default::default() };
    let list = [a.clone(), b.clone(), other.clone()];
    assert_eq!(select_receipt_for_rollback(&list, 42, Some(3), &[pak("Unrelated")]).unwrap(), Some(1));
    assert_eq!(select_receipt_for_rollback(&list, 42, None, &[pak("CoolB")]).unwrap(), Some(1));
    let prefixed = r(3, "z1_CoolB");
    assert_eq!(select_receipt_for_rollback(&[a.clone(), prefixed], 42, None, &[pak("CoolB")]).unwrap(), Some(1));
    assert_eq!(select_receipt_for_rollback(&[a.clone(), b.clone()], 42, Some(99), &[pak("CoolB")]).unwrap(), Some(1));
    assert_eq!(select_receipt_for_rollback(&[b.clone(), other.clone()], 42, None, &[pak("OldName")]).unwrap(), Some(0));
    assert_eq!(select_receipt_for_rollback(&[a.clone()], 42, Some(99), &[pak("CoolB")]).unwrap(), None);
    assert_eq!(select_receipt_for_rollback(&[a.clone(), other.clone()], 42, Some(99), &[pak("Renamed")]).unwrap(), None);
    assert_eq!(select_receipt_for_rollback(&[other.clone()], 42, None, &[pak("CoolB")]).unwrap(), None);
    assert!(select_receipt_for_rollback(&[a.clone(), b.clone()], 42, None, &[pak("OldName")])
        .unwrap_err()
        .message
        .contains("cannot be told"));
    let also_b = r(5, "CoolB");
    assert!(select_receipt_for_rollback(&[b, also_b], 42, None, &[pak("CoolB")]).unwrap_err().message.contains("cannot be told"));
}

// --- bugfix-B2-profiles-versions.test.js: gid 16 and gid 28 ------------------

#[test]
fn gid16_a_snapshot_whose_ue4ss_half_is_gone_touches_nothing() {
    let e = env();
    let cpp = |rel: &str| crate::pjoin!(&e.ue4ss, "CppMod", rel);
    let seed = |tag: &str| {
        write(&e.p("Cool_P.pak"), &format!("pak {tag}"));
        write(&cpp("dlls/main.dll"), &format!("dll {tag}"));
        write(&cpp("config.ini"), &format!("ini {tag}"));
    };
    seed("v1");
    let a = e.archive(&receipt(vec![pak("Cool"), lua("CppMod")]), 1000).unwrap();
    fs::remove_dir_all(cpp("")).unwrap();
    seed("v2");
    fs::remove_dir_all(np::join2(&a.dir, "ue4ss")).unwrap();
    assert!(e.restore(&a.dir, &[]).unwrap_err().message.contains("incomplete"));
    assert_eq!((read(&e.p("Cool_P.pak")), read(&cpp("config.ini")), read(&cpp("dlls/main.dll"))), ("pak v2".into(), "ini v2".into(), "dll v2".into()));
    assert!(e.staging_left().is_empty());
}

/// gid 28: a pak with its two IoStore containers, as <base>_P.{pak,ucas,utoc}.
fn seed_io(e: &Env, tag: &str, base: &str) {
    for ext in ["pak", "ucas", "utoc"] {
        write(&e.p(&format!("{base}_P.{ext}")), &format!("{ext} {tag}"));
    }
}
fn contents(e: &Env) -> Vec<String> {
    names(&e.paks_a).into_iter().map(|f| format!("{f}={}", read(&e.p(&f)))).collect()
}
fn clear_paks(e: &Env) {
    for f in names(&e.paks_a) {
        fs::remove_file(e.p(&f)).unwrap();
    }
}
fn io_receipt(names: &[&str]) -> NexusInstallReceipt {
    NexusInstallReceipt { mod_id: 9, file_id: Some(1), local_mods: Some(names.iter().map(|n| pak(n)).collect()), ..Default::default() }
}

#[test]
fn gid28_all_three_files_go_back_and_their_disabled_forms_stay() {
    let e = env();
    seed_io(&e, "v1", "Io");
    e.archive(&io_receipt(&["Io"]), 1000).unwrap();
    seed_io(&e, "v2", "Io");
    let dir = list_mod_versions(&e.retention)["9"][0].dir.clone();
    e.restore(&dir, &[]).unwrap();
    assert_eq!(contents(&e), vec!["Io_P.pak=pak v1", "Io_P.ucas=ucas v1", "Io_P.utoc=utoc v1"]);
    assert!(e.staging_left().is_empty());

    // Every container keeps its .disabled form; a load-order-renamed current set goes.
    let e = env();
    for ext in ["pak", "ucas", "utoc"] {
        write(&e.p(&format!("Io_P.{ext}.disabled")), &format!("{ext} v1"));
    }
    let a = e.archive(&io_receipt(&["Io"]), 1000).unwrap();
    clear_paks(&e);
    seed_io(&e, "v2", "z1_Io");
    e.restore(&a.dir, &[]).unwrap();
    assert_eq!(contents(&e), vec!["Io_P.pak.disabled=pak v1", "Io_P.ucas.disabled=ucas v1", "Io_P.utoc.disabled=utoc v1"]);
}

#[test]
fn gid28_a_manifest_from_before_files_existed_still_restores() {
    let e = env();
    write(&e.p("Io_P.pak"), "pak v1");
    let a = e.archive(&io_receipt(&["Io"]), 1000).unwrap();
    let mp = np::join2(&a.dir, "manifest.json");
    let mut manifest: Value = serde_json::from_str(&read(&mp)).unwrap();
    manifest["entries"][0].as_object_mut().unwrap().remove("files");
    fs::write(&mp, manifest.to_string()).unwrap();
    write(&e.p("Io_P.pak"), "pak v2");
    e.restore(&a.dir, &[]).unwrap();
    assert_eq!(contents(&e), vec!["Io_P.pak=pak v1"]);
}

#[test]
fn gid28_a_prefixed_pak_is_archived_with_its_containers() {
    let e = env();
    seed_io(&e, "v1", "z1_Io");
    let a = e.archive(&io_receipt(&["Io"]), 1000).unwrap();
    let manifest: Value = serde_json::from_str(&read(&np::join2(&a.dir, "manifest.json"))).unwrap();
    assert_eq!(manifest["entries"][0]["filename"], json!("z1_Io_P.pak"));
    let mut files: Vec<String> = serde_json::from_value(manifest["entries"][0]["files"].clone()).unwrap();
    files.sort();
    assert_eq!(files, vec!["z1_Io_P.pak", "z1_Io_P.ucas", "z1_Io_P.utoc"]);
    clear_paks(&e);
    seed_io(&e, "v2", "Io");
    e.restore(&a.dir, &[]).unwrap();
    assert_eq!(contents(&e), vec!["z1_Io_P.pak=pak v1", "z1_Io_P.ucas=ucas v1", "z1_Io_P.utoc=utoc v1"]);
}

#[test]
fn gid28_a_file_two_receipt_names_share_goes_back_once() {
    let e = env();
    write(&e.p("Io_P.pak"), "pak v1");
    let a = e.archive(&io_receipt(&["Io", "Io_P"]), 1000).unwrap();
    write(&e.p("Io_P.pak"), "pak v2");
    e.restore(&a.dir, &[]).unwrap();
    assert_eq!(contents(&e), vec!["Io_P.pak=pak v1"]);
}

#[test]
fn gid28_a_current_version_under_another_name_makes_way_with_all_its_forms() {
    let e = env();
    seed_io(&e, "v1", "Io");
    let a = e.archive(&io_receipt(&["Io"]), 1000).unwrap();
    clear_paks(&e);
    // The newer version ships as IoV2; a load-order rename left a prefixed set as well.
    seed_io(&e, "x", "IoV2");
    seed_io(&e, "y", "z1_IoV2");
    write(&e.p("Other_P.pak"), "keep");
    e.restore(&a.dir, &["IoV2"]).unwrap();
    assert_eq!(contents(&e), vec!["Io_P.pak=pak v1", "Io_P.ucas=ucas v1", "Io_P.utoc=utoc v1", "Other_P.pak=keep"]);
}

// --- after a rollback was cut off (what the next launch's notice tells) ------

/// Everything below `dir`, each file with what it holds.
fn tree(dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    for name in names(dir) {
        let path = np::join2(dir, &name);
        if Path::new(&path).is_dir() {
            out.push(format!("{name}/"));
            out.extend(tree(&path).into_iter().map(|below| format!("{name}/{below}")));
        } else {
            out.push(format!("{name}={}", read(&path)));
        }
    }
    out
}

/// A second folder the game loads paks from (the Paks root, LogicMods).
fn paks_b(e: &Env) -> String {
    np::join2(&e.root, "PaksB")
}

/// Both paks folders, for the rollbacks below to look in.
fn both_paks(e: &Env) -> Vec<String> {
    vec![e.paks_a.clone(), paks_b(e)]
}

/// Every file of the game's mods, with what it holds.
fn game(e: &Env) -> Vec<String> {
    [("Paks", e.paks_a.clone()), ("PaksB", paks_b(e)), ("Mods", e.ue4ss.clone())]
        .into_iter()
        .flat_map(|(label, dir)| tree(&dir).into_iter().map(move |f| format!("{label}/{f}")))
        .collect()
}

/// A version of Cool an update saved, and the newer one it put in that
/// version's place: how the two differ is what a rollback cut off between
/// them has to be undone across.
struct Versions {
    how: &'static str,
    saved: fn(&Env),
    newer: fn(&Env),
    /// The receipt names of the newer version's paks.
    current: &'static [&'static str],
    /// The files and folders a rollback from the newer one moves, out and in.
    moves: usize,
}

/// An IoStore set and its UE4SS half.
fn saved_cool(e: &Env) {
    seed_io(e, "v1", "Cool");
    write(&e.u("Scripts/main.lua"), "OLD-LUA");
}
fn newer_lua(e: &Env) {
    write(&e.u("Scripts/main.lua"), "NEW-LUA");
    write(&e.u("preset.json"), "NEW-PRESET");
}

fn versions() -> Vec<Versions> {
    vec![
        Versions {
            how: "under the same names",
            saved: saved_cool,
            newer: |e| {
                seed_io(e, "v2", "Cool");
                newer_lua(e);
            },
            current: &["Cool"],
            moves: 8,
        },
        Versions {
            how: "renamed",
            saved: saved_cool,
            newer: |e| {
                seed_io(e, "v2", "CoolV2");
                newer_lua(e);
            },
            current: &["CoolV2"],
            moves: 8,
        },
        Versions {
            how: "one pak where the saved one has an IoStore set",
            saved: saved_cool,
            newer: |e| {
                write(&e.p("Cool_P.pak"), "pak v2");
                newer_lua(e);
            },
            current: &["Cool"],
            moves: 6,
        },
        Versions {
            how: "without a file the saved one's folder holds",
            saved: |e| {
                saved_cool(e);
                write(&e.u("Scripts/old.lua"), "OLD-ONLY");
            },
            newer: |e| {
                seed_io(e, "v2", "Cool");
                newer_lua(e);
            },
            current: &["Cool"],
            moves: 8,
        },
        Versions {
            how: "under another load-order prefix",
            saved: |e| {
                seed_io(e, "v1", "z1_Cool");
                write(&e.u("Scripts/main.lua"), "OLD-LUA");
            },
            newer: |e| {
                seed_io(e, "v2", "z2_Cool");
                newer_lua(e);
            },
            current: &["Cool"],
            moves: 8,
        },
        Versions {
            how: "in another paks folder",
            saved: saved_cool,
            newer: |e| {
                for ext in ["pak", "ucas", "utoc"] {
                    write(&crate::pjoin!(paks_b(e), format!("Cool_P.{ext}")), &format!("{ext} v2"));
                }
                newer_lua(e);
            },
            current: &["Cool"],
            moves: 8,
        },
    ]
}

/// `v`'s saved version, saved, and its newer one put in its place: the
/// game's mods with each of them, and the snapshot's folder.
fn saved_and_newer(v: &Versions) -> (Env, Vec<String>, Vec<String>, String) {
    let e = env();
    fs::create_dir_all(paks_b(&e)).unwrap();
    (v.saved)(&e);
    let saved = game(&e);
    let a = e.archive(&full_receipt(), 1000).unwrap();
    clear_paks(&e);
    fs::remove_dir_all(np::join2(&e.ue4ss, "CoolLua")).unwrap();
    (v.newer)(&e);
    let newer = game(&e);
    (e, saved, newer, a.dir)
}

/// A rollback from the newer version (its receipt naming `current`) cut off
/// (HZMM ended; here the thread stops) just before its `cut`-th move, or,
/// when it makes fewer, after all of them, before its record is written.
/// Whether it was cut off at a move, and where, for the assertions' messages.
fn roll_back_cut_off(e: &Env, dir: &str, current: &[&str], cut: usize) -> (bool, String) {
    let moves = Rc::new(Cell::new(0));
    let counted = moves.clone();
    let _ended = fault::set(move |op, _, _| {
        if op == Op::Rename {
            counted.set(counted.get() + 1);
            if counted.get() == cut {
                panic!("HZMM was ended");
            }
        }
        None
    });
    let mut commit = |_: &RolledBack| -> Result<()> { panic!("HZMM was ended") };
    let both = both_paks(e);
    let locs = PakLocations { paks_paths: &both, ue4ss_mods_path: Some(&e.ue4ss) };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.restore_with(&locs, dir, current, Some(&mut commit))));
    assert!(run.is_err());
    if moves.get() == cut {
        (true, format!("cut off before move {cut}"))
    } else {
        (false, format!("cut off after its {} moves, before its record", moves.get()))
    }
}

#[test]
fn rolling_back_again_after_a_rollback_was_cut_off_puts_back_exactly_the_saved_version() {
    for v in versions() {
        // Before each of its moves, and after them before its record.
        for cut in 1..=v.moves + 1 {
            let (e, saved, _, dir) = saved_and_newer(&v);
            let (at_a_move, at) = roll_back_cut_off(&e, &dir, v.current, cut);
            let case = format!("the newer version {}, {at}", v.how);
            assert_eq!(at_a_move, cut <= v.moves, "{case}");
            // The saved version is still kept whole (only a rollback that
            // finished uses it up); the cut-off one's folder stays.
            assert!(read_snapshot(&e.log, &dir).unwrap().complete, "{case}");
            let left = e.staging_left();
            assert_eq!(left.len(), 1, "{case}");
            let leftover = np::join2(&e.root, &left[0]);
            let held = tree(&leftover);

            // Its record was never written: the receipt still names the newer
            // version, whose paks make way again with the rest.
            let mut recorded = None;
            let mut commit = |done: &RolledBack| -> Result<()> {
                recorded = Some((done.file_id, done.version.clone()));
                Ok(())
            };
            let both = both_paks(&e);
            let locs = PakLocations { paks_paths: &both, ue4ss_mods_path: Some(&e.ue4ss) };
            e.restore_with(&locs, &dir, v.current, Some(&mut commit)).unwrap();
            assert_eq!(game(&e), saved, "{case}");
            assert_eq!(recorded, Some((Some(7), Some("1.0".to_string()))), "{case}");
            // The folder the cut-off rollback left was not in the way, and is
            // as it was: the player deletes it.
            assert_eq!(e.staging_left(), left, "{case}");
            assert_eq!(tree(&leftover), held, "{case}");
        }
    }
}

/// Deletes the file or folder at `path`, if anything is there.
fn delete_any(path: &str) {
    if Path::new(path).is_dir() {
        fs::remove_dir_all(path).unwrap();
    } else if Path::new(path).exists() {
        fs::remove_file(path).unwrap();
    }
}

/// What the notice tells the player to do with the list a cut-off rollback
/// left in its folder: everything still in `old` back to the place after its
/// `←`, what is there deleted first; then the place after each `→` whose part
/// is no longer in `new` deleted.
fn undo_by_hand(folder: &str) {
    let list = read(&np::join2(folder, MOVES));
    let list = list.strip_prefix('\u{FEFF}').expect("UTF-8 with a BOM");
    for line in list.split_terminator("\r\n") {
        if let Some((item, place)) = line.split_once(" ← ") {
            let item = np::join2(folder, item);
            if Path::new(&item).exists() {
                delete_any(place);
                fs::rename(&item, place).unwrap();
            }
        } else {
            let (item, place) = line.split_once(" → ").expect("a line with an arrow");
            if !Path::new(&np::join2(folder, item)).exists() {
                delete_any(place);
            }
        }
    }
}

#[test]
fn a_rollback_cut_off_anywhere_is_undone_by_hand_from_its_list_of_moves() {
    for v in versions() {
        for cut in 1..=v.moves + 1 {
            let (e, _, newer, dir) = saved_and_newer(&v);
            let (_, at) = roll_back_cut_off(&e, &dir, v.current, cut);
            // Once anything has moved, the game no longer holds the newer version.
            assert_eq!(game(&e) == newer, cut == 1, "the newer version {}, {at}", v.how);
            undo_by_hand(&np::join2(&e.root, &e.staging_left()[0]));
            // The newer version as it was: all of it, and nothing of the saved one.
            assert_eq!(game(&e), newer, "the newer version {}, {at}", v.how);
        }
    }
}

#[test]
fn a_rollback_writes_its_moves_down_before_the_first() {
    let v = versions().into_iter().find(|v| v.how == "renamed").unwrap();
    let (e, _, newer, dir) = saved_and_newer(&v);
    roll_back_cut_off(&e, &dir, v.current, 1);
    assert_eq!(game(&e), newer);
    let lua = np::join2(&e.ue4ss, "CoolLua");
    // Where the saved CoolLua goes, the newer one makes way: what goes back
    // there replaces it, so that move has no line of its own.
    let lines = [
        format!("old\\0_CoolV2_P.pak ← {}", e.p("CoolV2_P.pak")),
        format!("old\\1_CoolV2_P.ucas ← {}", e.p("CoolV2_P.ucas")),
        format!("old\\2_CoolV2_P.utoc ← {}", e.p("CoolV2_P.utoc")),
        format!("old\\3_CoolLua ← {lua}"),
        format!("new\\0_Cool_P.pak → {}", e.p("Cool_P.pak")),
        format!("new\\1_Cool_P.ucas → {}", e.p("Cool_P.ucas")),
        format!("new\\2_Cool_P.utoc → {}", e.p("Cool_P.utoc")),
    ];
    let folder = np::join2(&e.root, &e.staging_left()[0]);
    assert_eq!(read(&np::join2(&folder, MOVES)), format!("\u{FEFF}{}\r\n", lines.join("\r\n")));
}

#[test]
fn a_list_of_moves_that_cannot_be_written_does_not_stop_the_rollback() {
    let e = env();
    e.seed();
    let archived = e.archive(&full_receipt(), 1000).unwrap();
    e.update_to("NEW");
    let _full = fault::set(|op, a, _| if op == Op::Write && a.ends_with(MOVES) { fault::os(112) } else { None });
    e.restore(&archived.dir, &[]).unwrap();
    assert_eq!(e.live(), ("OLD-PAK".into(), "OLD-LUA".into(), None));
    assert!(e.staging_left().is_empty());
    let log = fs::read_to_string(e.log.file_path()).unwrap();
    assert!(log.contains("the list of the rollback's moves: ENOSPC"), "{log}");
}