// Ported from tests/ipc/saves.test.js. Real folders throughout; the save
// folder below is laid out like a real one that has worlds of all three ages.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::clock;
use crate::fsx::fault::{self, Op};
use crate::interrupted::{self, Leftover};
use crate::test_util::log_text;
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;

const COMPANIONS: [&str; 6] = ["CharPreview.sav", "FoliageData.sav", "Host_Offline.sav", "MinimapPOE.sav", "MinimapRender.exr", "NodeAIData.sav"];
const DEFAULT_TIME: &str = "2026-10-27T12:05:00Z";

fn system_time(iso: &str) -> SystemTime {
    chrono::DateTime::parse_from_rfc3339(iso).unwrap().with_timezone(&chrono::Utc).into()
}

/// Every file under dir, as sorted '/'-separated paths.
fn tree(dir: &str) -> Vec<String> {
    fn walk(d: &Path, rel: &str, out: &mut Vec<String>) {
        for e in fs::read_dir(d).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), &r, out);
            } else {
                out.push(r);
            }
        }
    }
    let mut out = Vec::new();
    if Path::new(dir).exists() {
        walk(Path::new(dir), "", &mut out);
    }
    out.sort();
    out
}

fn read_in(base: &str, rel: &str) -> String {
    fs::read_to_string(np::join2(base, rel)).unwrap()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn new_files() -> Vec<String> {
    let mut v = vec!["new_CharPreview.sav".to_string(), "new_Foliage.sav".to_string(), "new/Save_new.sav".to_string()];
    v.extend(COMPANIONS.iter().map(|f| format!("new/{f}")));
    sorted(v)
}

fn mid_files() -> Vec<String> {
    let mut v = vec!["Save_mid.sav".to_string(), "mid_CharPreview.sav".to_string()];
    v.extend(COMPANIONS.iter().map(|f| format!("mid/{f}")));
    sorted(v)
}

const OLD_FILES: [&str; 3] = ["Save_old.sav", "old_CharPreview.sav", "old_Foliage.sav"];

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

struct Env {
    t: TestCore,
    save: String,
    backups: String,
}

fn env() -> Env {
    let t = test_core();
    let local = t.dirs.local_app_data.to_string_lossy().into_owned();
    let save = crate::pjoin!(local, "HumanitZ", "Saved", "SaveGames", "SaveList", "Default");
    fs::create_dir_all(&save).unwrap();
    let backups = np::join2(&t.config_dir_str(), "backups");
    Env { t, save, backups }
}

impl Env {
    /// Writes a file under the save folder; rel uses '/'.
    fn put_at(&self, rel: &str, content: &str, time: &str) -> String {
        let file = np::join2(&self.save, rel);
        fs::create_dir_all(np::dirname(&file)).unwrap();
        fs::write(&file, content).unwrap();
        let t = filetime::FileTime::from_system_time(system_time(time));
        filetime::set_file_times(&file, t, t).unwrap();
        file
    }
    fn put(&self, rel: &str, content: &str) -> String {
        self.put_at(rel, content, DEFAULT_TIME)
    }
    fn read(&self, rel: &str) -> String {
        read_in(&self.save, rel)
    }
    fn exists(&self, rel: &str) -> bool {
        Path::new(&np::join2(&self.save, rel)).exists()
    }
    fn backup_names(&self) -> Vec<String> {
        sorted(fsx::read_dir_names(&self.backups).unwrap_or_default())
    }
    fn auto_backups(&self) -> Vec<String> {
        self.backup_names().into_iter().filter(|n| n.starts_with("save_backup_auto_")).collect()
    }
    fn manual_backups(&self) -> Vec<String> {
        self.backup_names().into_iter().filter(|n| n.starts_with("save_backup_") && !n.starts_with("save_backup_auto_")).collect()
    }
    fn in_backups(&self, name: &str) -> String {
        np::join2(&self.backups, name)
    }
    fn meta_of(&self, name: &str) -> Value {
        serde_json::from_str(&fs::read_to_string(crate::pjoin!(self.backups, name, "backup.json")).unwrap()).unwrap()
    }
    fn kind_of(&self, name: &str) -> Option<String> {
        let text = fs::read_to_string(crate::pjoin!(self.backups, name, "backup.json")).ok()?;
        serde_json::from_str::<Value>(&text).ok()?.get("kind")?.as_str().map(String::from)
    }
    fn before_restore(&self) -> Vec<String> {
        self.auto_backups().into_iter().filter(|n| self.kind_of(n).as_deref() == Some("before-restore")).collect()
    }
    fn temps(&self) -> Vec<String> {
        tree(&self.save).into_iter().filter(|f| f.ends_with(".hzmm-tmp")).collect()
    }
    fn log_lines(&self, level: &str) -> Vec<String> {
        let tag = format!("] [{level}] ");
        log_text(&self.t).lines().filter_map(|l| l.split_once(&tag).map(|(_, m)| m.to_string())).collect()
    }
    fn warnings(&self) -> Vec<String> {
        self.log_lines("WARN")
    }
    fn backup(&self, worlds: &[&str]) -> Result<CreatedBackup> {
        backup(&self.t, &names(worlds))
    }
    fn restore(&self, path: &str) -> Result<Restored> {
        restore_backup(&self.t, path)
    }
    fn remove_local_app_data(&self) {
        fs::remove_dir_all(&self.t.dirs.local_app_data).unwrap();
    }

    /// "old": everything flat, the way the game kept worlds at first.
    fn make_old(&self) {
        let t = "2026-04-02T06:06:00Z";
        self.put_at("Save_old.sav", "OLD main", t);
        self.put_at("old_CharPreview.sav", "OLD preview", t);
        self.put_at("old_Foliage.sav", "OLD foliage", t);
    }
    /// "mid": the main save (and the previous save) still flat, the rest in
    /// the world's folder; a flat CharPreview from before is left behind.
    fn make_mid(&self) {
        self.put_at("Save_mid.sav", "MID main", "2026-08-28T13:18:00Z");
        self.put_at("Save_mid_BK_.sav", "MID previous save", "2026-08-28T13:17:00Z");
        self.put_at("mid_CharPreview.sav", "MID old flat preview", "2026-03-30T07:31:00Z");
        for f in COMPANIONS {
            self.put_at(&format!("mid/{f}"), &format!("MID {f}"), "2026-08-28T13:18:00Z");
        }
    }
    /// "new": everything in the world's folder, with the game's own safety copies.
    fn make_new(&self) {
        self.put_at("new/Save_new.sav", "NEW main", "2026-10-27T12:05:00Z");
        self.put_at("new/Save_new_BK_.sav", "NEW previous save", "2026-10-27T12:03:00Z");
        for f in COMPANIONS {
            self.put_at(&format!("new/{f}"), &format!("NEW {f}"), "2026-10-27T12:05:00Z");
        }
        for n in ["0", "1", "10"] {
            self.put_at(&format!("new/_Backup/{n}/Save_new.sav"), &format!("NEW rotation {n}"), "2026-10-27T11:00:00Z");
            self.put_at(&format!("new/_Backup/{n}/Host_Offline.sav"), &format!("NEW rotation {n} host"), "2026-10-27T11:00:00Z");
        }
        self.put_at("new_CharPreview.sav", "NEW old flat preview", "2026-06-02T10:58:00Z");
        self.put_at("new_Foliage.sav", "NEW old flat foliage", "2026-06-02T10:58:00Z");
    }
    /// Things in a save folder that are not worlds.
    fn make_not_worlds(&self) {
        self.put("CC_Presets.sav", "CC_Presets.sav");
        self.put("Save_ClanData.sav", "Save_ClanData.sav");
        self.put("Save_gone_BK_.sav", "a previous save whose world is gone");
        self.put("empty/CharPreview.sav", "a folder without a main save");
        self.put("notes/readme.txt", "notes/readme.txt");
        self.put("Minimap_01FC64FA.sav", "Minimap_01FC64FA.sav");
    }

    /// A backup folder made by hand: files per world, and its backup.json
    /// (None: no record at all; the given fields go over the defaults).
    fn make_backup(&self, dir_name: &str, worlds: &[(&str, &[(&str, &str)])], meta: Option<Value>) -> String {
        let dir = self.in_backups(dir_name);
        let mut listed = Vec::new();
        for (world, files) in worlds {
            let mut recorded = Vec::new();
            for (rel, content) in *files {
                let file = crate::pjoin!(dir, "worlds", world, rel);
                fs::create_dir_all(np::dirname(&file)).unwrap();
                fs::write(&file, content).unwrap();
                recorded.push(json!({ "filename": rel, "size": content.len() }));
            }
            listed.push(json!({ "name": world, "files": recorded }));
        }
        if let Some(meta) = meta {
            fs::create_dir_all(&dir).unwrap();
            let stamp = dir_name.strip_prefix("save_backup_").unwrap_or(dir_name);
            let stamp = stamp.strip_prefix("auto_").unwrap_or(stamp);
            let mut record = json!({
                "type": "save_backup", "version": 2, "timestamp": stamp, "date": "2026-11-28T19:27:00.000Z",
                "savePath": self.save, "worlds": listed, "totalSize": 0,
            });
            for (k, v) in meta.as_object().unwrap() {
                record[k] = v.clone();
            }
            fs::write(np::join2(&dir, "backup.json"), record.to_string()).unwrap();
        }
        dir
    }
    /// A backup the way HZMM up to 1.7.4 wrote it: the three flat files only.
    fn make_version1_backup(&self, world: &str, stamp: &str) -> String {
        let files: Vec<(String, String)> = [format!("Save_{world}.sav"), format!("{world}_CharPreview.sav"), format!("{world}_Foliage.sav")]
            .into_iter()
            .map(|f| (f.clone(), format!("BACKED UP {f}")))
            .collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        self.make_backup(&format!("save_backup_{stamp}"), &[(world, refs.as_slice())], Some(json!({ "version": 1, "mods": ["SomeMod_P.pak"] })))
    }
    fn v1(&self, world: &str) -> String {
        self.make_version1_backup(world, "2026-11-28T19-27-00")
    }
}

/// Fail every copy whose source or target `pick` names, with `code`.
fn failing_copies(pick: impl Fn(&str, &str) -> bool + 'static, code: i32) -> fault::Guard {
    fault::set(move |op, from, to| (op == Op::Copy && pick(from, to.unwrap_or_default())).then(|| fault::os(code)).flatten())
}

/// The folder of `world` is there but cannot be listed.
fn folder_cannot_be_read(e: &Env, world: &str) -> fault::Guard {
    let dir = np::join2(&e.save, world);
    fault::set(move |op, path, _| (op == Op::ReadDir && path == dir).then(|| fault::os(998)).flatten())
}

// --- saves:list-worlds -------------------------------------------------------------

#[test]
fn finds_a_world_in_each_of_the_three_layouts_newest_first() {
    let e = env();
    e.make_old();
    e.make_mid();
    e.make_new();
    e.make_not_worlds();
    let worlds = list_worlds(&e.t);
    assert_eq!(worlds.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), vec!["new", "mid", "old"]);
    assert_eq!(
        worlds.iter().map(|w| w.last_modified.as_str()).collect::<Vec<_>>(),
        vec!["2026-10-27T12:05:00.000Z", "2026-08-28T13:18:00.000Z", "2026-04-02T06:06:00.000Z"]
    );
}

#[test]
fn a_world_is_its_flat_files_and_its_own_folder_without_the_games_copies() {
    let e = env();
    e.make_old();
    e.make_mid();
    e.make_new();
    let worlds = list_worlds(&e.t);
    let files_of = |name: &str| sorted(worlds.iter().find(|w| w.name == name).unwrap().files.iter().map(|f| f.filename.clone()).collect());
    assert_eq!(files_of("new"), new_files());
    assert_eq!(files_of("mid"), mid_files());
    assert_eq!(files_of("old"), names(&OLD_FILES));
    for w in &worlds {
        assert_eq!(w.total_size, w.files.iter().map(|f| f.size).sum::<u64>());
        for f in &w.files {
            assert_eq!(f.size, fs::metadata(np::join2(&e.save, &f.filename)).unwrap().len());
        }
    }
}

#[test]
fn worlds_kept_only_in_folders_are_found_and_no_save_folder_lists_nothing() {
    let e = env();
    e.make_new();
    assert_eq!(list_worlds(&e.t).iter().map(|w| w.name.clone()).collect::<Vec<_>>(), vec!["new"]);
    let e = env();
    assert!(list_worlds(&e.t).is_empty());
    e.remove_local_app_data();
    assert!(list_worlds(&e.t).is_empty());
}

// --- saves:backup ------------------------------------------------------------------

#[test]
fn copies_every_file_of_the_chosen_worlds_and_records_what_it_holds() {
    let e = env();
    e.make_old();
    e.make_mid();
    e.make_new();
    e.make_not_worlds();
    let result = e.backup(&["new", "mid"]).unwrap();

    assert_eq!(e.manual_backups().len(), 1);
    assert!(e.auto_backups().is_empty());
    let name = e.manual_backups()[0].clone();
    assert_eq!(result.path, e.in_backups(&name));
    let mut want = vec!["backup.json".to_string()];
    want.extend(mid_files().iter().map(|f| format!("worlds/mid/{f}")));
    want.extend(new_files().iter().map(|f| format!("worlds/new/{f}")));
    assert_eq!(tree(&result.path), sorted(want));
    assert_eq!(read_in(&result.path, "worlds/new/new/Save_new.sav"), "NEW main");
    assert_eq!(read_in(&result.path, "worlds/new/new/Host_Offline.sav"), "NEW Host_Offline.sav");
    assert_eq!(read_in(&result.path, "worlds/mid/Save_mid.sav"), "MID main");
    assert_eq!(read_in(&result.path, "worlds/mid/mid/NodeAIData.sav"), "MID NodeAIData.sav");

    let meta = e.meta_of(&name);
    assert_eq!((meta["type"].as_str(), meta["version"].as_i64()), (Some("save_backup"), Some(2)));
    assert_eq!(meta["savePath"].as_str(), Some(e.save.as_str()));
    assert_eq!(meta["timestamp"].as_str(), Some(result.timestamp.as_str()));
    assert!(meta.get("auto").is_none());
    let worlds = meta["worlds"].as_array().unwrap();
    assert_eq!(worlds.iter().map(|w| w["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["new", "mid"]);
    assert_eq!(sorted(worlds[0]["files"].as_array().unwrap().iter().map(|f| f["filename"].as_str().unwrap().to_string()).collect()), new_files());
    let size_of = |files: Vec<String>| files.iter().map(|f| fs::metadata(np::join2(&e.save, f)).unwrap().len()).sum::<u64>();
    assert_eq!(meta["totalSize"].as_u64(), Some(size_of(new_files()) + size_of(mid_files())));
    assert_eq!(meta["totalSize"].as_u64(), Some(result.total_size));
    assert_eq!(serde_json::to_value(&result.worlds).unwrap(), meta["worlds"]);
    // The save folder itself is only read.
    assert_eq!(e.read("new/Save_new_BK_.sav"), "NEW previous save");
    assert!(e.exists("new/_Backup/10/Save_new.sav"));
}

#[test]
fn a_chosen_world_whose_save_is_gone_fails_naming_it() {
    let e = env();
    e.make_old();
    assert_eq!(e.backup(&["old", "vanished"]).unwrap_err().message, "World save not found: vanished");
    assert!(e.backup_names().is_empty());
    assert!(list_backups(&e.t).is_empty());
}

#[test]
fn a_copy_that_fails_partway_leaves_no_backup_behind() {
    let e = env();
    e.make_new();
    let copies = Rc::new(Cell::new(0));
    let seen = copies.clone();
    let _g = fault::set(move |op, _, _| {
        if op != Op::Copy {
            return None;
        }
        seen.set(seen.get() + 1);
        (seen.get() == 4).then(|| fault::os(112)).flatten()
    });
    assert!(e.backup(&["new"]).unwrap_err().message.starts_with("ENOSPC"));
    assert_eq!(copies.get(), 4);
    assert!(e.backup_names().is_empty());
}

#[test]
fn names_that_are_not_plain_names_are_refused_before_anything_is_made() {
    let e = env();
    e.make_old();
    for bad in [&["..\\old"][..], &["old/.."], &["old", ""], &[]] {
        assert!(e.backup(bad).is_err(), "{bad:?}");
    }
    assert!(!Path::new(&e.backups).exists());
}

#[test]
fn two_backups_in_the_same_second_get_a_folder_each() {
    let e = env();
    e.make_old();
    let first = {
        let _c = clock::pin("2026-12-01T10:00:00.250Z");
        e.backup(&["old"]).unwrap()
    };
    let second = {
        let _c = clock::pin("2026-12-01T10:00:00.900Z");
        e.backup(&["old"]).unwrap()
    };
    assert_eq!(e.manual_backups(), vec!["save_backup_2026-12-01T10-00-00", "save_backup_2026-12-01T10-00-00_2"]);
    assert_ne!(second.path, first.path);
    assert_eq!(sorted(list_backups(&e.t).into_iter().map(|b| b.name).collect()), e.manual_backups());
    for b in e.manual_backups() {
        assert_eq!(read_in(&e.in_backups(&b), "worlds/old/Save_old.sav"), "OLD main");
    }
}

#[test]
fn a_backup_is_named_for_when_it_began_and_dated_when_its_copies_were_done() {
    let e = env();
    e.make_old();
    let _c = clock::pin("2026-12-01T10:00:00.250Z");
    let mut later = None;
    let g = fault::set(move |op, _, _| {
        // Copying a large world takes a while.
        if op == Op::Copy && later.is_none() {
            later = Some(clock::pin("2026-12-01T10:00:07.500Z"));
        }
        None
    });
    let backup = e.backup(&["old"]).unwrap();
    drop(g);
    let name = np::basename(&backup.path);
    assert_eq!((name.as_str(), backup.timestamp.as_str()), ("save_backup_2026-12-01T10-00-00", "2026-12-01T10-00-00"));
    let meta = e.meta_of(&name);
    assert_eq!(meta["timestamp"], "2026-12-01T10-00-00");
    assert_eq!(meta["date"], "2026-12-01T10:00:07.500Z");
    assert_eq!(list_backups(&e.t)[0].extra["date"], "2026-12-01T10:00:07.500Z");
}

// --- saves:auto-backup -------------------------------------------------------------

#[test]
fn backs_up_every_world_whichever_way_it_is_kept_marked_automatic() {
    let e = env();
    e.make_old();
    e.make_mid();
    e.make_new();
    e.make_not_worlds();
    let result = auto_backup(&e.t).unwrap();
    assert_eq!(e.auto_backups().len(), 1);
    assert!(e.manual_backups().is_empty());
    let name = e.auto_backups()[0].clone();
    let AutoBackup::Made { path, worlds, .. } = result else { panic!("skipped") };
    assert_eq!((path, worlds), (e.in_backups(&name), 3));
    let meta = e.meta_of(&name);
    assert_eq!((meta["type"].as_str(), meta["version"].as_i64(), meta["auto"].as_bool()), (Some("save_backup"), Some(2), Some(true)));
    let world_names = sorted(meta["worlds"].as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap().to_string()).collect());
    assert_eq!(world_names, vec!["mid", "new", "old"]);
    let mut want: Vec<String> = mid_files().iter().map(|f| format!("mid/{f}")).collect();
    want.extend(new_files().iter().map(|f| format!("new/{f}")));
    want.extend(OLD_FILES.iter().map(|f| format!("old/{f}")));
    assert_eq!(tree(&crate::pjoin!(e.backups, name, "worlds")), sorted(want));
}

#[test]
fn worlds_kept_only_in_folders_are_backed_up_not_skipped() {
    let e = env();
    e.make_new();
    assert!(matches!(auto_backup(&e.t).unwrap(), AutoBackup::Made { worlds: 1, .. }));
    assert_eq!(read_in(&e.in_backups(&e.auto_backups()[0]), "worlds/new/new/Save_new.sav"), "NEW main");
}

#[test]
fn keeps_the_newest_five_automatic_backups_and_never_a_manual_one() {
    let e = env();
    e.make_old();
    for day in 1..=6 {
        fs::create_dir_all(e.in_backups(&format!("save_backup_auto_2026-11-0{day}T08-00-00"))).unwrap();
    }
    fs::create_dir_all(e.in_backups("save_backup_2026-01-01T08-00-00")).unwrap();
    let _c = clock::pin("2026-12-15T00:00:00Z");
    auto_backup(&e.t).unwrap();
    assert_eq!(e.auto_backups().len(), 5);
    let want: Vec<String> = [3, 4, 5, 6].iter().map(|d| format!("save_backup_auto_2026-11-0{d}T08-00-00")).collect();
    assert_eq!(e.auto_backups()[..4].to_vec(), want);
    assert_eq!(e.manual_backups(), vec!["save_backup_2026-01-01T08-00-00"]);
}

#[test]
fn the_new_automatic_backup_stays_however_far_ahead_the_clock_once_was() {
    let e = env();
    e.make_old();
    for day in 1..=5 {
        fs::create_dir_all(e.in_backups(&format!("save_backup_auto_2031-01-0{day}T08-00-00"))).unwrap();
    }
    let _c = clock::pin("2026-12-15T00:00:00Z");
    let AutoBackup::Made { path, .. } = auto_backup(&e.t).unwrap() else { panic!("skipped") };
    assert_eq!(e.auto_backups().len(), 5);
    assert_eq!(read_in(&path, "worlds/old/Save_old.sav"), "OLD main");
    assert!(!Path::new(&e.in_backups("save_backup_auto_2031-01-01T08-00-00")).exists());

    // Records with a sequence number so large the next one is no larger.
    let e = env();
    e.make_old();
    for day in 1..=5 {
        let dir = e.in_backups(&format!("save_backup_auto_2031-01-0{day}T08-00-00"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(np::join2(&dir, "backup.json"), r#"{"type":"save_backup","version":2,"auto":true,"seq":1e300,"worlds":[]}"#).unwrap();
    }
    let AutoBackup::Made { path, .. } = auto_backup(&e.t).unwrap() else { panic!("skipped") };
    assert_eq!(e.auto_backups().len(), 5);
    assert_eq!(read_in(&path, "worlds/old/Save_old.sav"), "OLD main");
}

#[test]
fn nothing_to_back_up_is_a_skipped_marker_never_an_error() {
    let e = env();
    e.make_not_worlds();
    assert_eq!(auto_backup(&e.t).unwrap(), AutoBackup::Skipped("no-worlds"));
    e.remove_local_app_data();
    assert_eq!(auto_backup(&e.t).unwrap(), AutoBackup::Skipped("no-save-path"));
    assert!(e.backup_names().is_empty());
}

// --- saves:restore-backup ----------------------------------------------------------

#[test]
fn a_backup_goes_back_file_by_file_and_what_it_replaces_is_kept_first() {
    let e = env();
    e.make_mid();
    e.make_new();
    e.make_old();
    let backup = e.backup(&["new", "mid"]).unwrap();
    // The player plays on: every file of both worlds changes.
    for f in new_files().iter().chain(&mid_files()) {
        e.put_at(f, &format!("LATER {f}"), "2026-11-30T20:00:00Z");
    }
    e.put_at("new/Save_new_BK_.sav", "LATER previous save", "2026-11-30T19:58:00Z");

    let result = e.restore(&backup.path).unwrap();

    assert_eq!(sorted(result.worlds.clone()), vec!["mid", "new"]);
    assert_eq!(result.mods, json!([]));
    assert_eq!(e.read("new/Save_new.sav"), "NEW main");
    for f in COMPANIONS {
        assert_eq!(e.read(&format!("new/{f}")), format!("NEW {f}"));
        assert_eq!(e.read(&format!("mid/{f}")), format!("MID {f}"));
    }
    assert_eq!(e.read("Save_mid.sav"), "MID main");
    // No temp files, nothing else touched.
    assert!(e.temps().is_empty());
    assert_eq!(e.read("Save_old.sav"), "OLD main");
    // The save is where it was, so the game's own copies beside it stay as they are.
    assert_eq!(e.read("new/Save_new_BK_.sav"), "LATER previous save");
    assert_eq!(e.read("Save_mid_BK_.sav"), "MID previous save");
    assert_eq!(e.read("new/_Backup/10/Save_new.sav"), "NEW rotation 10");

    // What was there before the restore.
    assert_eq!(e.auto_backups().len(), 1);
    let kept = e.in_backups(&e.auto_backups()[0]);
    let meta = e.meta_of(&e.auto_backups()[0]);
    assert_eq!(
        (meta["version"].as_i64(), meta["auto"].as_bool(), meta["kind"].as_str(), meta["seq"].as_i64()),
        (Some(2), Some(true), Some("before-restore"), Some(1))
    );
    let world_names = sorted(meta["worlds"].as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap().to_string()).collect());
    assert_eq!(world_names, vec!["mid", "new"]);
    assert_eq!(read_in(&kept, "worlds/new/new/Save_new.sav"), "LATER new/Save_new.sav");
    assert_eq!(read_in(&kept, "worlds/mid/Save_mid.sav"), "LATER Save_mid.sav");
    assert_eq!(read_in(&kept, "worlds/mid/mid/Host_Offline.sav"), "LATER mid/Host_Offline.sav");
    // This one backup also holds the game's previous saves: all a restore may remove.
    assert_eq!(read_in(&kept, "worlds/new/new/Save_new_BK_.sav"), "LATER previous save");
    assert_eq!(read_in(&kept, "worlds/mid/Save_mid_BK_.sav"), "MID previous save");
    assert!(e.log_lines("INFO").iter().any(|m| m.starts_with("Saves kept before restore: ")));
    // A restore that finished leaves nothing to tell at the next launch.
    assert!(interrupted::check(&e.t).is_empty());
}

#[test]
fn a_flat_1_7_4_backup_of_a_world_now_in_its_folder_makes_the_folders_save_make_way() {
    let e = env();
    e.make_new();
    let backup = e.v1("new");

    let result = e.restore(&backup).unwrap();

    assert_eq!((result.worlds.clone(), result.mods.clone()), (names(&["new"]), json!(["SomeMod_P.pak"])));
    assert_eq!(e.read("Save_new.sav"), "BACKED UP Save_new.sav");
    assert_eq!(e.read("new_CharPreview.sav"), "BACKED UP new_CharPreview.sav");
    assert_eq!(e.read("new_Foliage.sav"), "BACKED UP new_Foliage.sav");
    // One main save only: the newer one in the folder is gone, and the previous save beside it.
    assert!(!e.exists("new/Save_new.sav"));
    assert!(!e.exists("new/Save_new_BK_.sav"));
    // The rest of the folder, which that backup never held, is left alone.
    for f in COMPANIONS {
        assert_eq!(e.read(&format!("new/{f}")), format!("NEW {f}"));
    }
    assert_eq!(e.read("new/_Backup/0/Save_new.sav"), "NEW rotation 0");
    // ...and the state that made way is in the automatic backup.
    assert_eq!(e.auto_backups().len(), 1);
    let kept = e.in_backups(&e.auto_backups()[0]);
    assert_eq!(read_in(&kept, "worlds/new/new/Save_new.sav"), "NEW main");
    assert_eq!(read_in(&kept, "worlds/new/new/Save_new_BK_.sav"), "NEW previous save");
    let mut want: Vec<String> = new_files().iter().map(|f| format!("new/{f}")).collect();
    want.push("new/new/Save_new_BK_.sav".into());
    assert_eq!(tree(&np::join2(&kept, "worlds")), sorted(want));
    assert!(e.warnings().is_empty());

    // That automatic backup puts the folder's save back: the flat one makes way in turn.
    e.put("Save_new_BK_.sav", "a previous save beside the flat one");
    e.restore(&kept).unwrap();
    assert_eq!(e.read("new/Save_new.sav"), "NEW main");
    assert_eq!(e.read("new/Save_new_BK_.sav"), "NEW previous save");
    assert!(!e.exists("Save_new.sav"));
    assert!(!e.exists("Save_new_BK_.sav"));
    for f in COMPANIONS {
        assert_eq!(e.read(&format!("new/{f}")), format!("NEW {f}"));
    }
    assert_eq!(e.read("new_CharPreview.sav"), "NEW old flat preview");
    let made_first = e.auto_backups().into_iter().map(|n| e.in_backups(&n)).find(|p| *p != kept).unwrap();
    assert_eq!(read_in(&made_first, "worlds/new/Save_new.sav"), "BACKED UP Save_new.sav");
    assert_eq!(read_in(&made_first, "worlds/new/Save_new_BK_.sav"), "a previous save beside the flat one");
}

#[test]
fn a_flat_1_7_4_backup_of_a_flat_world_is_written_over_in_place() {
    let e = env();
    e.make_old();
    e.restore(&e.v1("old")).unwrap();
    assert_eq!(OLD_FILES.map(|f| e.read(f)), OLD_FILES.map(|f| format!("BACKED UP {f}")));
    assert_eq!(tree(&e.save), sorted(names(&OLD_FILES)));
    assert_eq!(read_in(&e.in_backups(&e.auto_backups()[0]), "worlds/old/Save_old.sav"), "OLD main");
}

#[test]
fn what_makes_way_is_never_what_the_backup_puts_back() {
    // A backup that holds the main save in both places goes back as it is.
    let e = env();
    e.make_new();
    let backup = e.make_backup(
        "save_backup_2026-11-29T10-00-00",
        &[("new", &[("Save_new.sav", "BACKED UP flat"), ("new/Save_new.sav", "BACKED UP in folder")])],
        Some(json!({})),
    );
    e.restore(&backup).unwrap();
    assert_eq!(e.read("Save_new.sav"), "BACKED UP flat");
    assert_eq!(e.read("new/Save_new.sav"), "BACKED UP in folder");
    assert_eq!(e.read("new/Save_new_BK_.sav"), "NEW previous save");

    // The flat main save and a previous save in the folder: both this backup's.
    let e = env();
    e.make_new();
    let backup = e.make_backup(
        "save_backup_2026-11-29T10-00-00",
        &[("new", &[("Save_new.sav", "BACKED UP flat"), ("new/Save_new_BK_.sav", "BACKED UP previous save")])],
        Some(json!({})),
    );
    e.restore(&backup).unwrap();
    assert_eq!(e.read("Save_new.sav"), "BACKED UP flat");
    assert_eq!(e.read("new/Save_new_BK_.sav"), "BACKED UP previous save");
    assert!(!e.exists("new/Save_new.sav"));
}

#[test]
fn what_is_left_of_a_world_whose_main_save_is_gone_is_kept_first_too() {
    let e = env();
    e.make_new();
    e.make_old();
    let backup = e.backup(&["new", "old"]).unwrap();
    fs::remove_file(crate::pjoin!(e.save, "new", "Save_new.sav")).unwrap();
    e.put("Save_new_BK_.sav", "all that is left, flat");
    e.put("Save_old.sav", "LATER old main");

    let result = e.restore(&backup.path).unwrap();

    assert_eq!(sorted(result.worlds), vec!["new", "old"]);
    assert_eq!(e.read("new/Save_new.sav"), "NEW main");
    assert_eq!(e.read("Save_old.sav"), "OLD main");
    assert_eq!(e.auto_backups().len(), 1);
    let kept = e.in_backups(&e.auto_backups()[0]);
    assert_eq!(read_in(&kept, "worlds/new/Save_new_BK_.sav"), "all that is left, flat");
    assert_eq!(read_in(&kept, "worlds/new/new/Save_new_BK_.sav"), "NEW previous save");
    assert_eq!(read_in(&kept, "worlds/old/Save_old.sav"), "LATER old main");
    // The flat previous save was in the other place from the restored save: it made way, its copy kept.
    assert!(!e.exists("Save_new_BK_.sav"));
    assert_eq!(e.read("new/Save_new_BK_.sav"), "NEW previous save");
    assert!(e.warnings().is_empty());

    // A previous save that is all there is of a world is kept before a backup writes over it.
    let e = env();
    e.put("new/Save_new_BK_.sav", "the only survivor");
    let backup = e.make_backup(
        "save_backup_auto_2026-11-29T10-00-00",
        &[("new", &[("new/Save_new.sav", "BACKED UP main"), ("new/Save_new_BK_.sav", "BACKED UP previous save")])],
        Some(json!({ "auto": true, "kind": "before-restore", "seq": 1 })),
    );
    e.restore(&backup).unwrap();
    assert_eq!(e.read("new/Save_new_BK_.sav"), "BACKED UP previous save");
    let made_first = e.auto_backups().into_iter().map(|n| e.in_backups(&n)).find(|p| *p != backup).unwrap();
    assert_eq!(read_in(&made_first, "worlds/new/new/Save_new_BK_.sav"), "the only survivor");
}

#[test]
fn names_in_other_letter_case_are_the_same_save() {
    // A backup whose world is spelled otherwise than the save on disk: that save is kept first all the same.
    let e = env();
    e.put("Save_Camp.sav", "LATER main, spelled Camp");
    e.restore(&e.v1("CAMP")).unwrap();
    assert_eq!(e.read("Save_Camp.sav"), "BACKED UP Save_CAMP.sav");
    let camp = fsx::read_dir_names(&e.save).unwrap().into_iter().filter(|n| n.eq_ignore_ascii_case("save_camp.sav")).count();
    assert_eq!(camp, 1);
    assert_eq!(e.auto_backups().len(), 1);
    assert_eq!(read_in(&e.in_backups(&e.auto_backups()[0]), "worlds/CAMP/Save_CAMP.sav"), "LATER main, spelled Camp");

    // A main save spelled otherwise in the backup is still the main save: it does not make way for itself.
    let e = env();
    e.make_new();
    let backup = e.make_backup("save_backup_2026-11-29T10-00-00", &[("new", &[("new/save_NEW.sav", "BACKED UP in folder")])], Some(json!({})));
    e.restore(&backup).unwrap();
    assert_eq!(e.read("new/Save_new.sav"), "BACKED UP in folder");
    assert_eq!(e.read("new/Save_new_BK_.sav"), "NEW previous save");

    // A save found flat and a folder of the same name in other letter case are one world.
    let e = env();
    e.put("Save_Camp.sav", "CAMP main");
    e.put("camp/Save_camp.sav", "CAMP main in its folder");
    e.put("camp/Host_Offline.sav", "CAMP host");
    assert_eq!(list_worlds(&e.t).len(), 1);
}

#[test]
fn a_world_whose_folder_is_a_junction_to_another_drive() {
    let e = env();
    let elsewhere = crate::pjoin!(e.t.root_str(), "other drive", "new");
    e.make_new();
    fs::create_dir_all(np::dirname(&elsewhere)).unwrap();
    let link = np::join2(&e.save, "new");
    fs::rename(&link, &elsewhere).unwrap();
    crate::test_util::make_junction(&link, &elsewhere);

    assert_eq!(list_worlds(&e.t).iter().map(|w| w.name.clone()).collect::<Vec<_>>(), vec!["new"]);
    let backup = e.backup(&["new"]).unwrap();
    assert_eq!(read_in(&backup.path, "worlds/new/new/Save_new.sav"), "NEW main");
    fs::write(np::join2(&elsewhere, "Save_new.sav"), "LATER main").unwrap();

    e.restore(&backup.path).unwrap();

    assert_eq!(read_in(&elsewhere, "Save_new.sav"), "NEW main");
    assert_eq!(read_in(&e.in_backups(&e.auto_backups()[0]), "worlds/new/new/Save_new.sav"), "LATER main");
    fs::remove_dir(&link).unwrap();
}

#[test]
fn nothing_of_the_backups_worlds_there_now_restores_without_an_automatic_backup() {
    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    fs::remove_dir_all(np::join2(&e.save, "new")).unwrap();
    fs::remove_file(np::join2(&e.save, "new_CharPreview.sav")).unwrap();
    fs::remove_file(np::join2(&e.save, "new_Foliage.sav")).unwrap();
    e.restore(&backup.path).unwrap();
    assert_eq!(tree(&e.save), new_files());
    assert!(e.auto_backups().is_empty());
}

#[test]
fn the_current_saves_cannot_be_backed_up_first_so_nothing_is_restored() {
    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    e.put("new/Save_new.sav", "LATER main");
    let before: Vec<(String, String)> = tree(&e.save).into_iter().map(|f| (f.clone(), e.read(&f))).collect();
    let autos = np::join2(&e.backups, "save_backup_auto_");
    let g = failing_copies(move |_, to| to.starts_with(&autos), 112);
    let err = e.restore(&backup.path).unwrap_err().message;
    drop(g);
    assert!(err.starts_with("Nothing was restored: the current saves could not be backed up first (ENOSPC"), "{err}");
    assert_eq!(tree(&e.save).into_iter().map(|f| (f.clone(), e.read(&f))).collect::<Vec<_>>(), before);
    assert!(e.auto_backups().is_empty());

    // A folder of the world that cannot be read: its files could not be kept first.
    let g = folder_cannot_be_read(&e, "new");
    let err = e.restore(&backup.path).unwrap_err().message;
    drop(g);
    assert!(err.starts_with("Nothing was restored: the current saves could not be backed up first (Could not read new: EACCES"), "{err}");
    assert_eq!(e.read("new/Save_new.sav"), "LATER main");
    assert!(e.auto_backups().is_empty());
}

#[test]
fn a_copy_that_fails_partway_names_the_backup_with_the_saves_from_before() {
    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    e.put("new/Save_new.sav", "LATER main");
    let save = e.save.clone();
    let into_saves = Rc::new(Cell::new(0));
    let _g = fault::set(move |op, _, to| {
        let to = to?;
        if op != Op::Copy || !to.starts_with(&save) {
            return None;
        }
        into_saves.set(into_saves.get() + 1);
        if into_saves.get() != 3 {
            return None;
        }
        // The disk fills up with the temp file half written.
        fs::write(to, "half a file").unwrap();
        fault::os(112)
    });
    let err = e.restore(&backup.path).unwrap_err().message;
    assert_eq!(e.auto_backups().len(), 1);
    assert!(err.starts_with("The restore stopped partway (ENOSPC"), "{err}");
    assert!(err.ends_with(&format!(" The saves from before it are in the backup {}.", e.auto_backups()[0])), "{err}");
    assert_eq!(read_in(&e.in_backups(&e.auto_backups()[0]), "worlds/new/new/Save_new.sav"), "LATER main");
    assert!(e.temps().is_empty());
    // The error told the player: the next launch has nothing more to tell.
    assert!(interrupted::check(&e.t).is_empty());
}

#[test]
fn a_restore_cut_off_between_two_files_is_told_at_the_next_launch() {
    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    let backed_up = saves_of(&e);
    play_on(&e, "LATER", "2026-11-30T20:00:00Z");
    // HZMM is ended with two files of the world put back, before the third
    // is begun (here the thread stops instead): no half-written copy shows it.
    let save = e.save.clone();
    let mut into_saves = 0;
    let g = fault::set(move |op, _, to| {
        if op == Op::Copy && to.is_some_and(|to| to.starts_with(&save)) {
            into_saves += 1;
            if into_saves == 3 {
                panic!("HZMM was ended");
            }
        }
        None
    });
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.restore(&backup.path)));
    drop(g);
    assert!(cut.is_err());
    assert!(e.temps().is_empty());
    let now = saves_of(&e);
    assert_eq!(now.iter().filter(|f| backed_up.contains(f)).count(), 2, "{now:?}");

    assert_eq!(interrupted::check(&e.t), vec![Leftover { kind: interrupted::Kind::Restore, path: np::join2(&e.save, "new") }]);
    // Told once; restoring the same backup again, as the notice says, makes the world whole.
    assert!(interrupted::check(&e.t).is_empty());
    e.restore(&backup.path).unwrap();
    assert_eq!(saves_of(&e), backed_up);
}

#[cfg(windows)]
#[test]
fn a_save_that_makes_way_but_is_held_stops_the_restore_naming_the_call() {
    use std::os::windows::fs::OpenOptionsExt;
    let e = env();
    e.make_new();
    let backup = e.v1("new");
    // The game has the folder's save open: it can be read (and kept first), not removed.
    let live = crate::pjoin!(e.save, "new", "Save_new.sav");
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(&live).unwrap();
    let err = e.restore(&backup).unwrap_err().message;
    drop(held);
    assert_eq!(
        err,
        format!(
            "The restore stopped partway (EBUSY: resource busy or locked, rm '{live}'). The saves from before it are in the backup {}.",
            e.auto_backups()[0]
        )
    );
    assert_eq!(e.read("Save_new.sav"), "BACKED UP Save_new.sav");
    assert_eq!(e.read("new/Save_new.sav"), "NEW main");
    assert!(interrupted::check(&e.t).is_empty());
}

#[test]
fn a_file_the_game_holds_is_named_with_the_call_the_way_node_named_it() {
    // Never Windows' own text: it comes in the player's language and names no file.
    let e = env();
    e.make_old();
    let _c = clock::pin("2026-12-01T10:00:00.250Z");
    let save = np::join2(&e.save, "Save_old.sav");
    let g = failing_copies(|from, _| from.ends_with("Save_old.sav"), 32);
    let err = e.backup(&["old"]).unwrap_err();
    drop(g);
    let copy = crate::pjoin!(e.backups, "save_backup_2026-12-01T10-00-00", "worlds", "old", "Save_old.sav");
    assert_eq!((err.code, err.message), (Some("EBUSY"), format!("EBUSY: resource busy or locked, copyfile '{save}' -> '{copy}'")));
    assert!(e.backup_names().is_empty());

    let backup = e.backup(&["old"]).unwrap();
    let held = save.clone();
    let g = fault::set(move |op, _, to| (op == Op::Rename && to == Some(held.as_str())).then(|| fault::os(32)).flatten());
    let err = e.restore(&backup.path).unwrap_err().message;
    drop(g);
    assert_eq!(e.auto_backups().len(), 1);
    let (head, tail) = (
        format!("The restore stopped partway (EBUSY: resource busy or locked, rename '{save}."),
        format!("{RESTORE_TEMP_SUFFIX}' -> '{save}'). The saves from before it are in the backup {}.", e.auto_backups()[0]),
    );
    assert!(err.starts_with(&head) && err.ends_with(&tail), "{err}");
    assert!(e.temps().is_empty());
}

#[test]
fn a_players_own_file_beside_a_save_is_never_written_over_or_removed() {
    let e = env();
    e.make_old();
    e.put("Save_old.sav.tmp", "a copy the player kept");
    e.restore(&e.v1("old")).unwrap();
    assert_eq!(e.read("Save_old.sav"), "BACKED UP Save_old.sav");
    assert_eq!(e.read("Save_old.sav.tmp"), "a copy the player kept");
    // ...nor when the restore fails.
    let save = e.save.clone();
    let _g = failing_copies(move |_, to| to.starts_with(&save), 32);
    let err = e.restore(&e.make_version1_backup("old", "2026-11-29T08-00-00")).unwrap_err().message;
    assert!(err.starts_with("The restore stopped partway"), "{err}");
    assert_eq!(e.read("Save_old.sav.tmp"), "a copy the player kept");
}

#[test]
fn a_save_that_changed_while_the_restore_ran_stays_and_the_restore_says_so() {
    let e = env();
    e.make_new();
    let backup = e.v1("new");
    let live = crate::pjoin!(e.save, "new", "Save_new.sav");
    let _g = fault::set(move |op, from, to| {
        let to = to?;
        if op != Op::Copy || !to.contains("save_backup_auto_") || !to.ends_with("new\\Save_new.sav") {
            return None;
        }
        fs::copy(from, to).unwrap();
        // The game writes to the folder's save right after it was copied into the automatic backup.
        fs::write(&live, "NEW main, written on by the game").unwrap();
        Some(fault::Outcome::Skip)
    });
    let err = e.restore(&backup).unwrap_err().message;
    assert_eq!(
        err,
        "The backup was put back, but new/Save_new.sav changed meanwhile and was left where it is, beside the restored save. Close the game, then restore again."
    );
    assert_eq!(e.read("Save_new.sav"), "BACKED UP Save_new.sav");
    assert_eq!(e.read("new/Save_new.sav"), "NEW main, written on by the game");
    assert!(!e.exists("new/Save_new_BK_.sav"));
    assert_eq!(read_in(&e.in_backups(&e.auto_backups()[0]), "worlds/new/new/Save_new.sav"), "NEW main");
}

#[test]
fn an_unfinished_or_incomplete_backup_is_refused_before_anything_is_touched() {
    let e = env();
    e.make_old();
    let backup = e.make_backup("save_backup_2026-11-29T10-00-00", &[("old", &[("old_CharPreview.sav", "copied before the process ended")])], None);
    let unfinished = "This backup was not finished (its backup.json is missing or unreadable), so it was not restored";
    assert_eq!(e.restore(&backup).unwrap_err().message, unfinished);
    assert_eq!(e.read("old_CharPreview.sav"), "OLD preview");
    assert!(e.auto_backups().is_empty());
    fs::write(np::join2(&backup, "backup.json"), r#"{ "type": "save_backup", "worl"#).unwrap();
    assert_eq!(e.restore(&backup).unwrap_err().message, unfinished);

    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    e.put("new/Save_new.sav", "LATER main");
    let main = crate::pjoin!(backup.path, "worlds", "new", "new", "Save_new.sav");
    let incomplete = "This backup is not complete (new/new/Save_new.sav is missing or cut short), so it was not restored";
    fs::write(&main, "NEW m").unwrap(); // cut short
    assert_eq!(e.restore(&backup.path).unwrap_err().message, incomplete);
    fs::remove_file(&main).unwrap();
    assert_eq!(e.restore(&backup.path).unwrap_err().message, incomplete);
    assert_eq!(e.read("new/Save_new.sav"), "LATER main");
    assert!(e.auto_backups().is_empty());
}

#[test]
fn a_1_7_4_backup_recorded_sizes_before_it_copied() {
    let e = env();
    e.make_old();
    let backup = e.v1("old");
    let record_path = np::join2(&backup, "backup.json");
    let mut record: Value = serde_json::from_str(&fs::read_to_string(&record_path).unwrap()).unwrap();
    let size = record["worlds"][0]["files"][0]["size"].as_i64().unwrap();
    record["worlds"][0]["files"][0]["size"] = json!(size + 100);
    fs::write(&record_path, record.to_string()).unwrap();
    e.restore(&backup).unwrap();
    assert_eq!(e.read("Save_old.sav"), "BACKED UP Save_old.sav");

    fs::remove_file(crate::pjoin!(backup, "worlds", "old", "Save_old.sav")).unwrap();
    assert_eq!(
        e.restore(&backup).unwrap_err().message,
        "This backup is not complete (old/Save_old.sav is missing or cut short), so it was not restored"
    );
}

#[test]
fn a_restored_automatic_backup_stays_when_the_others_are_trimmed() {
    let e = env();
    e.make_old();
    for day in 2..=7 {
        fs::create_dir_all(e.in_backups(&format!("save_backup_auto_2026-11-0{day}T08-00-00"))).unwrap();
    }
    let files: Vec<(String, String)> = OLD_FILES.iter().map(|f| (f.to_string(), format!("BACKED UP {f}"))).collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let oldest = e.make_backup("save_backup_auto_2026-11-01T08-00-00", &[("old", refs.as_slice())], Some(json!({ "version": 1, "auto": true })));

    e.restore(&oldest).unwrap();

    assert_eq!(OLD_FILES.map(|f| e.read(f)), OLD_FILES.map(|f| format!("BACKED UP {f}")));
    // Of the backups made before a profile was applied: the one restored, and the four newest of the rest.
    let set_aside = e.before_restore();
    let profile_ones: Vec<String> = e.auto_backups().into_iter().filter(|n| !set_aside.contains(n)).collect();
    let want: Vec<String> = [1, 4, 5, 6, 7].iter().map(|d| format!("save_backup_auto_2026-11-0{d}T08-00-00")).collect();
    assert_eq!(profile_ones, want);
    // ...and apart from those, the one this restore made.
    assert_eq!(set_aside.len(), 1);
    assert_eq!(read_in(&e.in_backups(&set_aside[0]), "worlds/old/Save_old.sav"), "OLD main");
}

#[test]
fn what_a_restore_set_aside_is_not_pushed_out_by_profile_backups() {
    let e = env();
    e.make_old();
    let backup = e.backup(&["old"]).unwrap();
    e.put("Save_old.sav", "LATER main");
    e.restore(&backup.path).unwrap();
    let set_aside = e.before_restore();
    assert_eq!(set_aside.len(), 1);
    for n in 1..=7 {
        let _c = clock::pin(&format!("2026-12-02T10:0{n}:00Z"));
        auto_backup(&e.t).unwrap();
    }
    assert_eq!(e.before_restore(), set_aside);
    assert_eq!(read_in(&e.in_backups(&set_aside[0]), "worlds/old/Save_old.sav"), "LATER main");
    assert_eq!(e.auto_backups().iter().filter(|n| !set_aside.contains(n)).count(), 5);
}

#[test]
fn only_the_three_newest_set_aside_are_kept_by_the_order_they_were_made_in() {
    let e = env();
    e.make_old();
    let backup = e.backup(&["old"]).unwrap();
    // Three restores while the clock is years ahead, then two with it put right.
    let times = ["2031-01-01T08:00:00Z", "2031-01-02T08:00:00Z", "2031-01-03T08:00:00Z", "2026-12-02T08:00:00Z", "2026-12-02T09:00:00Z"];
    let mut made: Vec<String> = Vec::new();
    for (n, time) in times.iter().enumerate() {
        let _c = clock::pin(time);
        e.put("Save_old.sav", &format!("state {}", n + 1));
        e.restore(&backup.path).unwrap();
        made.push(e.before_restore().into_iter().find(|name| !made.contains(name)).unwrap());
    }
    // The first two made are gone, although their names are "newer" than the last two.
    assert_eq!(sorted(e.before_restore()), sorted(made[2..].to_vec()));
    let states: Vec<String> = made[2..].iter().map(|n| read_in(&e.in_backups(n), "worlds/old/Save_old.sav")).collect();
    assert_eq!(states, vec!["state 3", "state 4", "state 5"]);
    assert_eq!(made[2..].iter().map(|n| e.meta_of(n)["seq"].as_i64().unwrap()).collect::<Vec<_>>(), vec![3, 4, 5]);
}

#[test]
fn an_absurd_sequence_number_cannot_make_what_this_restore_set_aside_go() {
    let e = env();
    e.make_old();
    let backup = e.backup(&["old"]).unwrap();
    e.put("Save_old.sav", "LATER main");
    for day in 1..=3 {
        let content = format!("set aside in 2031, {day}");
        e.make_backup(
            &format!("save_backup_auto_2031-01-0{day}T08-00-00"),
            &[("old", &[("Save_old.sav", content.as_str())])],
            Some(json!({ "auto": true, "kind": "before-restore", "seq": 1e300 })),
        );
    }
    e.restore(&backup.path).unwrap();
    let now: Vec<String> = e.before_restore().into_iter().filter(|n| !n.starts_with("save_backup_auto_2031-")).collect();
    assert_eq!(now.len(), 1);
    assert_eq!(read_in(&e.in_backups(&now[0]), "worlds/old/Save_old.sav"), "LATER main");
    assert_eq!(e.before_restore().len(), 3);
}

#[test]
fn a_hand_edited_backup_puts_back_only_this_worlds_own_files_by_plain_names() {
    let e = env();
    e.make_old();
    e.put("Save_other.sav", "OTHER main");
    let backup = e.make_backup(
        "save_backup_2026-11-28T19-27-00",
        &[(
            "old",
            &[
                ("Save_old.sav", "BACKED UP main"),
                ("old/Host_Offline.sav", "BACKED UP host"),
                ("old/deeper/extra.sav", "BACKED UP extra"),
                ("Save_other.sav", "another world's main save"),
                ("other/Save_other.sav", "another world's folder"),
                ("notes.txt", "not a save of this world"),
                ("bad..name.sav", "not a plain name"),
            ],
        )],
        Some(json!({})),
    );
    fs::write(crate::pjoin!(backup, "worlds", "not-a-folder.sav"), "x").unwrap();

    let result = e.restore(&backup).unwrap();

    assert_eq!(result.worlds, names(&["old"]));
    assert_eq!(e.read("Save_old.sav"), "BACKED UP main");
    assert_eq!(e.read("old/Host_Offline.sav"), "BACKED UP host");
    assert_eq!(e.read("old/deeper/extra.sav"), "BACKED UP extra");
    assert_eq!(e.read("Save_other.sav"), "OTHER main");
    for gone in ["other", "notes.txt", "bad..name.sav", "not-a-folder.sav"] {
        assert!(!e.exists(gone), "{gone}");
    }
}

#[test]
fn a_path_outside_the_backups_folder_or_not_a_backup_is_refused() {
    let e = env();
    e.make_old();
    let outside = np::join2(&e.t.root_str(), "elsewhere");
    fs::create_dir_all(crate::pjoin!(outside, "worlds", "old")).unwrap();
    fs::write(crate::pjoin!(outside, "worlds", "old", "Save_old.sav"), "from outside").unwrap();
    assert_eq!(e.restore(&outside).unwrap_err().message, "Invalid backup path");
    let up = crate::pjoin!(e.backups, "..", "..", "..", "elsewhere");
    assert_eq!(e.restore(&up).unwrap_err().message, "Invalid backup path");
    fs::create_dir_all(e.in_backups("save_backup_empty")).unwrap();
    assert_eq!(e.restore(&e.in_backups("save_backup_empty")).unwrap_err().message, "No worlds directory in backup");
    assert_eq!(e.read("Save_old.sav"), "OLD main");
    assert!(e.auto_backups().is_empty());
}

// --- which folder a backup row stands for (review 2026-12-03, finding 1) -----------

/// Two backups of a world, the second with a record that names another folder as its own.
fn two_backups_one_lying(e: &Env, claimed: impl Fn(&CreatedBackup) -> String) -> (CreatedBackup, CreatedBackup) {
    e.make_old();
    let first = {
        let _c = clock::pin("2026-12-01T10:00:00Z");
        e.backup(&["old"]).unwrap()
    };
    e.put("Save_old.sav", "OLD main, later");
    let second = {
        let _c = clock::pin("2026-12-01T10:00:05Z");
        e.backup(&["old"]).unwrap()
    };
    let record = np::join2(&second.path, "backup.json");
    let mut v: Value = serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
    v["path"] = json!(claimed(&first));
    v["name"] = json!("something else");
    v["legacy"] = json!(true);
    fs::write(&record, v.to_string()).unwrap();
    (first, second)
}

#[test]
fn the_list_gives_each_row_its_own_folder_whatever_its_record_says() {
    let e = env();
    let (first, second) = two_backups_one_lying(&e, |_| e.backups.clone());
    let rows = list_backups(&e.t);
    assert_eq!(sorted(rows.iter().map(|r| r.path.clone()).collect()), sorted(vec![first.path, second.path]));
    assert_eq!(sorted(rows.iter().map(|r| r.name.clone()).collect()), e.manual_backups());
    assert!(rows.iter().all(|r| !r.legacy));
    // The rest of the record still comes through.
    assert!(rows.iter().all(|r| r.extra.get("version") == Some(&json!(2)) && r.extra.get("worlds").is_some_and(Value::is_array)));
}

#[test]
fn deleting_the_row_whose_record_names_another_folder_deletes_that_row_only() {
    for claim in [0, 1] {
        let e = env();
        let (first, second) = two_backups_one_lying(&e, |first| if claim == 0 { e.backups.clone() } else { first.path.clone() });
        let row = list_backups(&e.t).into_iter().find(|r| r.path == second.path).unwrap();
        assert!(delete_backup(&e.t, &row.path).unwrap());
        assert_eq!(e.manual_backups(), vec![np::basename(&first.path)]);
        assert_eq!(read_in(&first.path, "worlds/old/Save_old.sav"), "OLD main");
    }
}

#[test]
fn delete_only_ever_takes_one_backup_folder() {
    let e = env();
    e.make_old();
    let backup = e.backup(&["old"]).unwrap();
    fs::create_dir_all(e.in_backups("notes")).unwrap();
    fs::write(e.in_backups("save_backup_a_file.zip"), "a file the player keeps here").unwrap();
    let refused = [
        e.in_backups("save_backup_a_file.zip"),
        e.backups.clone(),
        format!("{}\\", e.backups),
        np::join2(&backup.path, ".."),
        np::join2(&backup.path, "worlds"),
        crate::pjoin!(backup.path, "worlds", "old"),
        np::join2(&backup.path, "backup.json"),
        e.in_backups("notes"),
        e.in_backups("save_backup_never_made"),
        e.t.config_dir_str(),
        e.t.root_str(),
        String::new(),
    ];
    for target in &refused {
        assert!(!delete_backup(&e.t, target).unwrap(), "{target}");
    }
    assert_eq!(e.manual_backups(), vec![np::basename(&backup.path), "save_backup_a_file.zip".into()]);
    let mut want = vec!["backup.json".to_string()];
    want.extend(OLD_FILES.iter().map(|f| format!("worlds/old/{f}")));
    assert_eq!(tree(&backup.path), sorted(want));
    assert!(Path::new(&e.in_backups("notes")).exists());
    // The folder itself, however the path is spelled.
    assert!(delete_backup(&e.t, &backup.path.to_uppercase()).unwrap());
    assert_eq!(e.manual_backups(), vec!["save_backup_a_file.zip"]);
}

#[test]
fn a_backup_holding_a_read_only_file_is_deleted_whole() {
    // A read-only file in it does not keep the backup the player deletes
    // from going.
    let e = env();
    e.make_old();
    let backup = e.backup(&["old"]).unwrap();
    let file = crate::pjoin!(backup.path, "worlds", "old", "Save_old.sav");
    let mut perms = fs::metadata(&file).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&file, perms).unwrap();
    assert!(delete_backup(&e.t, &backup.path).unwrap());
    assert!(!Path::new(&backup.path).exists());
}

#[test]
fn restore_takes_one_backup_folder_too() {
    let e = env();
    e.make_old();
    let backup = e.backup(&["old"]).unwrap();
    // A whole backup planted inside another one's folder.
    let nested = np::join2(&backup.path, "save_backup_nested");
    let copy = np::join2(&e.t.root_str(), "copy-of-backup");
    crate::mods_install::copy_dir_sync(&backup.path, &copy, None).unwrap();
    fs::rename(&copy, &nested).unwrap();
    e.put("Save_old.sav", "OLD main, later");
    for target in [e.backups.clone(), nested, np::join2(&backup.path, "worlds")] {
        assert_eq!(e.restore(&target).unwrap_err().message, "Invalid backup path", "{target}");
    }
    assert_eq!(e.read("Save_old.sav"), "OLD main, later");
    assert!(e.auto_backups().is_empty());
}

// --- worlds that are awkward on disk -----------------------------------------------

#[test]
fn a_world_whose_folder_cannot_be_read_is_listed_but_not_backed_up() {
    let e = env();
    e.make_mid();
    e.make_old();
    let _g = folder_cannot_be_read(&e, "mid");
    assert_eq!(sorted(list_worlds(&e.t).into_iter().map(|w| w.name).collect()), vec!["mid", "old"]);
    let err = e.backup(&["old", "mid"]).unwrap_err().message;
    assert!(err.starts_with("Could not read mid: EACCES"), "{err}");
    assert!(e.backup_names().is_empty());
}

#[test]
fn the_automatic_backup_leaves_out_a_world_it_cannot_read_in_full() {
    let e = env();
    e.make_mid();
    e.make_old();
    let g = folder_cannot_be_read(&e, "mid");
    assert!(matches!(auto_backup(&e.t).unwrap(), AutoBackup::Made { worlds: 1, .. }));
    drop(g);
    let meta = e.meta_of(&e.auto_backups()[0]);
    assert_eq!(meta["worlds"].as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["old"]);
    let warnings = e.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].starts_with("Auto save backup: mid left out: Could not read mid: EACCES"), "{warnings:?}");

    // ...and when it can read none of them in full: a skipped marker, no backup.
    let e = env();
    e.make_mid();
    let _g = folder_cannot_be_read(&e, "mid");
    assert_eq!(auto_backup(&e.t).unwrap(), AutoBackup::Skipped("unreadable"));
    assert!(e.backup_names().is_empty());
}

#[test]
fn a_backup_records_the_size_of_each_copy() {
    let e = env();
    e.make_old();
    let written = "OLD main, and what the game wrote since";
    let g = fault::set(move |op, from, to| {
        // The game finished writing the save between the listing and the copy.
        if op == Op::Copy && from.ends_with("Save_old.sav") {
            fs::write(to?, written).unwrap();
            return Some(fault::Outcome::Skip);
        }
        None
    });
    let backup = e.backup(&["old"]).unwrap();
    drop(g);
    let meta = e.meta_of(&np::basename(&backup.path));
    let files = meta["worlds"][0]["files"].as_array().unwrap();
    let recorded = files.iter().find(|f| f["filename"] == "Save_old.sav").unwrap()["size"].as_u64();
    assert_eq!(recorded, Some(written.len() as u64));
    assert_eq!(backup.total_size, files.iter().map(|f| f["size"].as_u64().unwrap()).sum::<u64>());
    // ...and a restore takes it for whole.
    e.put("Save_old.sav", "LATER main");
    e.restore(&backup.path).unwrap();
    assert_eq!(e.read("Save_old.sav"), written);
}

#[test]
fn a_temp_file_a_cut_off_restore_left_is_not_taken_into_a_backup() {
    let e = env();
    e.make_new();
    e.put("new/Save_new.sav.1a2b3c4d.hzmm-tmp", "half a file");
    let backup = e.backup(&["new"]).unwrap();
    let worlds = tree(&np::join2(&backup.path, "worlds"));
    assert_eq!(worlds, new_files().iter().map(|f| format!("new/{f}")).collect::<Vec<_>>());
}

// --- prune_auto_backups (from game-vanilla.test.js) --------------------------------

#[test]
fn pruning_keeps_the_newest_automatic_backups_and_never_a_manual_one() {
    let e = env();
    for i in 1..=7 {
        fs::create_dir_all(e.in_backups(&format!("save_backup_auto_2026-07-0{i}T00-00-00"))).unwrap();
    }
    fs::create_dir_all(e.in_backups("save_backup_2026-07-01T00-00-00")).unwrap();
    assert_eq!(prune_auto_backups(&e.t.log, &e.backups, 5, &[], 3), 2);
    assert_eq!(e.manual_backups(), vec!["save_backup_2026-07-01T00-00-00"]);
    assert_eq!(e.auto_backups().len(), 5);
    // The two oldest are the ones that went.
    for gone in ["save_backup_auto_2026-07-01T00-00-00", "save_backup_auto_2026-07-02T00-00-00"] {
        assert!(!e.backup_names().contains(&gone.to_string()), "{gone}");
    }
}

#[test]
fn pruning_a_backups_folder_that_is_not_there_prunes_nothing() {
    let e = env();
    assert_eq!(prune_auto_backups(&e.t.log, &np::join2(&e.t.root_str(), "nope"), 5, &[], 3), 0);
}

// --- one operation at a time, as on 1.x's main thread ------------------------------

/// How long the first of two operations holds still while the second is asked for.
const HOLD: Duration = Duration::from_millis(500);

/// Runs `first` on one thread. Before its `nth` copy to a place `into`
/// accepts, asks for `second` on another thread and holds `first` there for
/// up to HOLD. Returns whether `second` was done by then, and what each returned.
fn overlapping<A: Send, B: Send>(
    nth: usize,
    into: impl Fn(&str) -> bool + Send + 'static,
    first: impl FnOnce() -> A + Send,
    second: impl FnOnce() -> B + Send,
) -> (bool, A, B) {
    let (reached, reached_rx) = mpsc::channel::<()>();
    let (done, done_rx) = mpsc::channel::<()>();
    thread::scope(|s| {
        let a = s.spawn(move || {
            let overlapped = Rc::new(Cell::new(false));
            let seen = overlapped.clone();
            let mut copies = 0;
            let _g = fault::set(move |op, _, to| {
                if op == Op::Copy && to.is_some_and(&into) {
                    copies += 1;
                    if copies == nth {
                        let _ = reached.send(());
                        seen.set(done_rx.recv_timeout(HOLD).is_ok());
                    }
                }
                None
            });
            let result = first();
            (overlapped.get(), result)
        });
        let b = s.spawn(move || {
            reached_rx.recv().expect("the first operation never came to the copy picked");
            let result = second();
            let _ = done.send(());
            result
        });
        let (overlapped, first_result) = a.join().unwrap();
        (overlapped, first_result, b.join().unwrap())
    })
}

/// What the save folder holds of the world "new", file by file.
fn saves_of(e: &Env) -> Vec<String> {
    new_files().iter().map(|f| e.read(f)).collect()
}

/// The player plays on: every file of the world "new" is written again, marked `tag`.
fn play_on(e: &Env, tag: &str, time: &str) {
    for f in new_files() {
        e.put_at(&f, &format!("{tag} {f}"), time);
    }
}

/// What `play_on` wrote, file by file.
fn tagged(tag: &str) -> Vec<String> {
    new_files().iter().map(|f| format!("{tag} {f}")).collect()
}

/// What a backup folder holds of the world "new", file by file.
fn kept_of(dir: &str) -> Vec<String> {
    new_files().iter().map(|f| read_in(dir, &format!("worlds/new/{f}"))).collect()
}

#[test]
fn an_automatic_backup_asked_for_while_a_restore_keeps_the_saves_waits_for_it() {
    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    let backed_up = saves_of(&e);
    // Five from profiles applied before: as many as a profile apply keeps.
    for n in 1..=5 {
        e.make_backup(
            &format!("save_backup_auto_2026-11-0{n}T08-00-00"),
            &[("new", &[("new/Save_new.sav", "an earlier profile's")])],
            Some(json!({ "auto": true, "seq": n })),
        );
    }
    play_on(&e, "LATER", "2026-11-30T20:00:00Z");
    // The restore holds still with one file of the current saves kept.
    let backups = e.backups.clone();
    let (overlapped, restored, auto) =
        overlapping(2, move |to| to.starts_with(&backups), || e.restore(&backup.path), || auto_backup(&e.t));

    assert!(!overlapped, "the automatic backup ran while the restore did");
    restored.unwrap();
    assert_eq!(saves_of(&e), backed_up);
    // What the restore replaced is kept whole: the automatic backup's pruning came after it.
    let set_aside = e.before_restore();
    assert_eq!(set_aside.len(), 1);
    let kept = e.in_backups(&set_aside[0]);
    read_whole_backup(&kept, &np::join2(&kept, "worlds")).unwrap();
    assert_eq!(kept_of(&kept), tagged("LATER"));
    // ...and the automatic backup holds the restored saves.
    let AutoBackup::Made { path, .. } = auto.unwrap() else { panic!("skipped") };
    assert_eq!(kept_of(&path), backed_up);
}

#[test]
fn a_restore_asked_for_while_another_puts_its_backup_back_waits_for_it() {
    let e = env();
    e.make_new();
    let first = e.backup(&["new"]).unwrap();
    let first_saves = saves_of(&e);
    play_on(&e, "SECOND", "2026-11-29T20:00:00Z");
    let second = e.backup(&["new"]).unwrap();
    play_on(&e, "LATER", "2026-11-30T20:00:00Z");
    // The first restore holds still with one file put back.
    let (overlapped, a, b) =
        overlapping(2, |to| to.ends_with(RESTORE_TEMP_SUFFIX), || e.restore(&first.path), || e.restore(&second.path));

    assert!(!overlapped, "the second restore ran while the first did");
    a.unwrap();
    b.unwrap();
    // One after the other: the world is the second backup's, every file of it.
    assert_eq!(saves_of(&e), tagged("SECOND"));
    // Each restore kept whole what it replaced.
    let mut set_aside = e.before_restore();
    set_aside.sort_by_key(|n| e.meta_of(n)["seq"].as_i64());
    assert_eq!(set_aside.len(), 2);
    assert_eq!(kept_of(&e.in_backups(&set_aside[0])), tagged("LATER"));
    assert_eq!(kept_of(&e.in_backups(&set_aside[1])), first_saves);
}

#[test]
fn deleting_the_backup_being_restored_waits_for_the_restore() {
    let e = env();
    e.make_new();
    let backup = e.backup(&["new"]).unwrap();
    let backed_up = saves_of(&e);
    play_on(&e, "LATER", "2026-11-30T20:00:00Z");
    let (overlapped, restored, deleted) =
        overlapping(2, |to| to.ends_with(RESTORE_TEMP_SUFFIX), || e.restore(&backup.path), || delete_backup(&e.t, &backup.path));

    assert!(!overlapped, "the backup was deleted while it was put back");
    restored.unwrap();
    assert_eq!(saves_of(&e), backed_up);
    assert!(deleted.unwrap());
    assert!(!Path::new(&backup.path).exists());
}

#[test]
fn the_list_asked_for_while_a_backup_is_made_waits_and_shows_it_whole() {
    let e = env();
    e.make_new();
    let backups = e.backups.clone();
    let (overlapped, made, rows) =
        overlapping(2, move |to| to.starts_with(&backups), || e.backup(&["new"]), || list_backups(&e.t));

    assert!(!overlapped, "the list was read while the backup was made");
    let made = made.unwrap();
    assert_eq!(rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), vec![made.path.as_str()]);
    assert_eq!(rows[0].extra.get("worlds"), Some(&serde_json::to_value(&made.worlds).unwrap()));
}

#[test]
fn save_operations_take_turns_in_the_order_they_were_asked_for() {
    let (turns, order) = (State::default(), Mutex::new(Vec::new()));
    let (turns, order) = (&turns, &order);
    thread::scope(|s| {
        let running = turns.take();
        for n in 1..=3 {
            s.spawn(move || {
                let _turn = turns.take();
                order.lock().unwrap().push(n);
            });
            // The next one is asked for once this one waits with its ticket.
            while turns.tickets.lock().unwrap().0 <= n {
                thread::sleep(Duration::from_millis(1));
            }
        }
        drop(running);
    });
    assert_eq!(*order.lock().unwrap(), vec![1, 2, 3]);
}

#[test]
fn each_core_takes_turns_of_its_own() {
    let (a, b) = (env(), env());
    b.make_old();
    let b = &b;
    thread::scope(|s| {
        // An operation of one core holds its turn; one of another core goes ahead.
        let held = a.t.state.saves.take();
        let (done, finished) = mpsc::channel();
        s.spawn(move || {
            let _ = done.send(list_worlds(&b.t).len());
        });
        let listed = finished.recv_timeout(Duration::from_secs(10));
        drop(held);
        assert_eq!(listed, Ok(1), "an operation waited for another core's turn");
    });
}

#[test]
fn a_turn_passes_on_when_its_operation_panics() {
    let turns = State::default();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _turn = turns.take();
        panic!("an operation that fails hard");
    }));
    assert!(failed.is_err());
    // The next ticket is served: the operation after it does not wait for ever.
    assert_eq!(*turns.tickets.lock().unwrap(), (1, 1));
    drop(turns.take());
}