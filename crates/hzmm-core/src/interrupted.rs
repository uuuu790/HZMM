//! What a change HZMM didn't get to finish left behind: the PC went off,
//! HZMM was ended from Task Manager, or quitting or the end of the Windows
//! session outwaited it. Those changes keep what they move aside until they
//! are done, so it isn't lost, but the player has to learn where it is.
//! Looked for once at launch, before any new change can start, for the
//! window to tell.
//!
//! An install marks its folder ([`mark_in_progress`]) before it moves
//! anything of the player's into it, and clears the mark once it needs
//! nothing from the folder: the install is done, or it failed and put every
//! original back. A folder still marked is told about: one cut off, and one
//! a failed install keeps because an original could not go back (its error
//! does not say where that is). One kept only because it could not be
//! deleted is not. A rollback folder that holds the mark is read the same
//! way.
//!
//! - [`Kind::Rollback`]: mod_versions' folder in the game folder whose `old`
//!   folder holds anything, what the rollback had moved out of the game,
//!   while its `new` folder still holds part of the saved version (it was
//!   stopped before all of it went in) or the folder is marked. One whose
//!   saved version all went in, kept only because it could not be deleted,
//!   is not: its `old` holds the version rolled back from, which must not
//!   go back.
//! - [`Kind::Install`]: mods_install's folder in install-rollback, still
//!   marked, holding the files the install had moved aside (startup sweeps
//!   those older than a week).
//! - [`Kind::Restore`]: each world of a save restore whose journal
//!   ([`journal_restore`]) is still there, so that world may be only partly
//!   restored. A copy a restore was writing beside a save is removed when
//!   found (the backup still has the file); with no journal to tell of the
//!   restore, the copy does.
//! - [`Kind::Backup`]: a save backup whose backup.json (written last) is
//!   missing or cut short; a restore refuses it.

use crate::ctx::Core;
use crate::error::Error;
use crate::fsx;
use crate::logger::Logger;
use crate::mod_versions::MOVES;
use crate::node_path as np;
use serde_json::{json, Value};
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rollback,
    Install,
    Restore,
    Backup,
}

/// One thing left behind: the folder; for a restore, each world it was
/// putting back (its place in the save folder), or without a journal the
/// save file it was writing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub kind: Kind,
    pub path: String,
}

/// mod_versions' folder in the game folder is named so.
const ROLLBACK_PREFIX: &str = "_hzmm_rollback_";
/// saves.rs first writes a file it puts back as `<file>.<8 hex digits>` and this.
const RESTORE_TEMP_SUFFIX: &str = ".hzmm-tmp";
/// How deep a save folder's files go (a world's own folder, and the folders in it).
const SAVE_DEPTH: usize = 4;
/// The file a change keeps in its folder from before it moves anything of
/// the player's there until it needs nothing from the folder.
pub const IN_PROGRESS: &str = ".hzmm-in-progress";
/// The journal a save restore keeps in the settings folder while it puts a
/// backup back.
const RESTORE_JOURNAL: &str = "restore-in-progress.json";

/// Marks `dir` (made already) as the folder of a change that is under way,
/// before the change moves anything of the player's into it. Best effort:
/// the change goes on without the mark, as it did in 1.x; what it leaves
/// would just not be told about at the next launch.
pub fn mark_in_progress(log: &Logger, dir: &str) {
    if let Err(e) = fsx::write_bytes(&np::join2(dir, IN_PROGRESS), b"") {
        log.warn(format!("Could not mark {dir} as a change under way: {}", Error::from(e).message));
    }
}

/// The change working in `dir` is over and needs nothing from the folder:
/// done, or failed with all it had moved put back. Whatever stays in the
/// folder is no leftover any more.
pub fn clear_in_progress(log: &Logger, dir: &str) {
    if let Err(e) = fsx::rm(&np::join2(dir, IN_PROGRESS)) {
        log.warn(format!("Could not clear the mark of a change under way in {dir}: {}", Error::from(e).message));
    }
}

fn restore_journal(core: &Core) -> String {
    np::join2(&core.config_dir_str(), RESTORE_JOURNAL)
}

/// Before a save restore puts back the first file of `worlds` from `backup`
/// into `save_path`; `kept` is the backup it made of them first. Written
/// whole or not at all. Best effort, as [`mark_in_progress`].
pub fn journal_restore(core: &Core, backup: &str, kept: Option<&str>, save_path: &str, worlds: &[String]) {
    let record = json!({ "backup": backup, "kept": kept, "savePath": save_path, "worlds": worlds });
    if let Err(e) = fsx::atomic_write(&restore_journal(core), fsx::json_string(&record, 2).as_bytes()) {
        core.log.warn(format!("Could not write the journal of a save restore: {}", e.message));
    }
}

/// The save restore is over: done, or stopped with an error that told the player.
pub fn clear_restore_journal(core: &Core) {
    if let Err(e) = fsx::rm(&restore_journal(core)) {
        core.log.warn(format!("Could not remove the journal of a save restore: {}", Error::from(e).message));
    }
}

/// At launch, after startup::on_launch (which sweeps the install folders
/// older than a week), before any change can start. Each find is logged.
pub fn check(core: &Core) -> Vec<Leftover> {
    let mut found = Vec::new();
    if let Some(game) = core.game_path() {
        found.extend(rollbacks(&game));
    }
    let config = core.config_dir_str();
    found.extend(installs(&np::join2(&config, "install-rollback")));
    // The copies a restore was writing go either way; they tell of the
    // restore only when its journal is not there to.
    let copies = crate::saves::save_path(core).map(|saves| restores(&core.log, &saves)).unwrap_or_default();
    found.extend(journaled_restore(core).unwrap_or(copies));
    found.extend(backups(&np::join2(&config, "backups")));
    for left in &found {
        core.log.warn(format!("Left by a change that did not finish ({:?}): {}", left.kind, left.path));
    }
    found
}

/// The folders in `dir`, by name (links and junctions aren't followed).
fn folders_in(dir: &str) -> Vec<String> {
    let mut names: Vec<String> =
        fsx::read_dir_typed(dir).map(|entries| entries.into_iter().filter(|(_, ft)| ft.is_dir()).map(|(name, _)| name).collect()).unwrap_or_default();
    names.sort();
    names
}

/// Whether `dir` still holds the mark: its change was cut off, or kept
/// something of the player's there.
fn in_progress(dir: &str) -> bool {
    fs::symlink_metadata(np::join2(dir, IN_PROGRESS)).is_ok()
}

/// Whether `dir` holds anything but the mark of a change under way and the
/// list of its moves (each noted before it is made).
fn holds_anything(dir: &str) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| entries.flatten().any(|entry| entry.file_name() != IN_PROGRESS && entry.file_name() != MOVES))
}

/// Rollback folders that had moved installed files out (into `old`) and
/// were stopped before the saved version was all in (part of it is still in
/// `new`), or that are still marked. One that hadn't moved anything out
/// holds only copies of the saved version, which the archive still has; one
/// whose saved version is all in holds in `old` only what it rolled back
/// from.
fn rollbacks(game: &str) -> Vec<Leftover> {
    folders_in(game)
        .into_iter()
        .filter(|name| name.starts_with(ROLLBACK_PREFIX))
        .map(|name| np::join2(game, &name))
        .filter(|dir| holds_anything(&np::join2(dir, "old")) && (in_progress(dir) || holds_anything(&np::join2(dir, "new"))))
        .map(|path| Leftover { kind: Kind::Rollback, path })
        .collect()
}

/// Install folders still marked, holding files the install had moved aside.
fn installs(root: &str) -> Vec<Leftover> {
    folders_in(root)
        .into_iter()
        .map(|name| np::join2(root, &name))
        .filter(|dir| in_progress(dir) && holds_anything(dir))
        .map(|path| Leftover { kind: Kind::Install, path })
        .collect()
}

/// The worlds a save restore that did not finish was putting back, from its
/// journal (None: no journal). The journal is removed once read, so a
/// restore is told about once.
fn journaled_restore(core: &Core) -> Option<Vec<Leftover>> {
    let journal = restore_journal(core);
    let text = fsx::read_text(&journal).ok()?;
    let record = serde_json::from_str::<Value>(text.strip_prefix('\u{FEFF}').unwrap_or(&text)).unwrap_or(Value::Null);
    let field = |key: &str| record.get(key).and_then(Value::as_str);
    core.log.warn(format!(
        "A save restore did not finish: it was putting back {}; the saves from before it are in {}",
        field("backup").unwrap_or("a backup its journal does not name"),
        field("kept").unwrap_or("no backup (none of its worlds was there)")
    ));
    // Named by their place in the save folder; a journal that names none
    // still tells of the restore.
    let save_path = field("savePath")
        .map(str::to_string)
        .or_else(|| crate::saves::save_path(core))
        .unwrap_or_else(|| journal.clone());
    let worlds = record.get("worlds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    let mut found: Vec<Leftover> = worlds.map(|world| Leftover { kind: Kind::Restore, path: np::join2(&save_path, world) }).collect();
    if found.is_empty() {
        found.push(Leftover { kind: Kind::Restore, path: save_path });
    }
    if let Err(e) = fsx::rm(&journal) {
        core.log.warn(format!("Could not remove the journal of a save restore: {}", Error::from(e).message));
    }
    Some(found)
}

/// The copies restores were writing: each is removed once found (the backup
/// holds the file), so a restore is told about once.
fn restores(log: &Logger, saves: &str) -> Vec<Leftover> {
    let mut temps = Vec::new();
    find_restore_temps(saves, SAVE_DEPTH, &mut temps);
    temps
        .into_iter()
        .map(|(temp, file)| {
            match fs::remove_file(&temp) {
                Ok(()) => log.info(format!("Removed the copy a save restore that did not finish was writing: {temp}")),
                // Node's text, naming the call and the copy (`EBUSY: resource
                // busy or locked, unlink '<copy>'`), never Windows' own.
                Err(e) => log.warn(format!(
                    "Could not remove the copy a save restore that did not finish was writing: {}",
                    Error::from(crate::error::fs_op_error(e, "unlink", Some(&temp), None)).message
                )),
            }
            Leftover { kind: Kind::Restore, path: file }
        })
        .collect()
}

/// (the copy, the save file it was to become) for each copy below `dir`.
fn find_restore_temps(dir: &str, depth: usize, out: &mut Vec<(String, String)>) {
    let Ok(mut entries) = fsx::read_dir_typed(dir) else { return };
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, ft) in entries {
        let path = np::join2(dir, &name);
        if ft.is_dir() {
            if depth > 1 {
                find_restore_temps(&path, depth - 1, out);
            }
        } else if ft.is_file() {
            if let Some(file) = restored_name(&name) {
                out.push((path, np::join2(dir, file)));
            }
        }
    }
}

/// `<file>.<8 hex digits>.hzmm-tmp` → `<file>`.
fn restored_name(name: &str) -> Option<&str> {
    let (file, hex) = name.strip_suffix(RESTORE_TEMP_SUFFIX)?.rsplit_once('.')?;
    (!file.is_empty() && hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(file)
}

/// Save backups without a whole backup.json. 1.x's mods_backup_ folders,
/// from before there was one, aren't save backups.
fn backups(dir: &str) -> Vec<Leftover> {
    folders_in(dir)
        .into_iter()
        .filter(|name| name.starts_with("save_backup_"))
        .map(|name| np::join2(dir, &name))
        .filter(|backup| !has_record(backup))
        .map(|path| Leftover { kind: Kind::Backup, path })
        .collect()
}

/// backup.json reads as a record (saves.rs: an object, or as JS sees it an array).
fn has_record(backup: &str) -> bool {
    fsx::read_text(np::join2(backup, "backup.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(text.strip_prefix('\u{FEFF}').unwrap_or(&text)).ok())
        .is_some_and(|v| matches!(v, Value::Object(_) | Value::Array(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use serde_json::json;

    fn write(path: &str, text: &str) {
        fs::create_dir_all(np::dirname(path)).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_clean_launch_finds_nothing() {
        let t = test_core();
        assert!(check(&t).is_empty());
    }

    /// The saves of the test core's game, where save_path finds them.
    fn save_folder(t: &crate::ctx::testing::TestCore) -> String {
        crate::pjoin!(t.dirs.local_app_data.to_string_lossy(), "HumanitZ", "Saved", "SaveGames", "SaveList", "Default")
    }

    #[test]
    fn finds_what_changes_that_did_not_finish_left() {
        let t = test_core();
        let root = t.root_str();
        // The game folder: a rollback stopped with the installed pak moved
        // out and the saved one not in yet, one stopped before it moved
        // anything, one still marked once everything had moved, and one that
        // was done but whose folder could not be deleted.
        let game = crate::pjoin!(root, "game");
        let cut_off = crate::pjoin!(game, "_hzmm_rollback_0badf00d");
        write(&crate::pjoin!(cut_off, "old", "0_Cool_P.pak"), "pak");
        write(&crate::pjoin!(cut_off, "new", "0_Cool_P.pak"), "saved pak");
        let not_yet = crate::pjoin!(game, "_hzmm_rollback_12345678");
        write(&crate::pjoin!(not_yet, "new", "0_Cool_P.pak"), "pak");
        fs::create_dir_all(crate::pjoin!(not_yet, "old")).unwrap();
        let all_moved = crate::pjoin!(game, "_hzmm_rollback_5ca1ab1e");
        write(&crate::pjoin!(all_moved, "old", "0_Cool_P.pak"), "pak");
        fs::create_dir_all(crate::pjoin!(all_moved, "new")).unwrap();
        mark_in_progress(&t.log, &all_moved);
        let done = crate::pjoin!(game, "_hzmm_rollback_9abcdef0");
        write(&crate::pjoin!(done, "old", "0_Cool_P.pak"), "the version rolled back from");
        fs::create_dir_all(crate::pjoin!(done, "new")).unwrap();
        fs::create_dir_all(crate::pjoin!(game, "TSSGame", "Content", "Paks")).unwrap();
        t.config.set("gamePath", json!(game)).unwrap();
        // An install that had moved a mod's files aside, one stopped before,
        // and one that was over but whose folder could not be deleted.
        let config = t.config_dir_str();
        let install = crate::pjoin!(config, "install-rollback", "1767225600000-a1b2c3");
        write(&crate::pjoin!(install, "plan0_pak_Cool_P.pak"), "pak");
        mark_in_progress(&t.log, &install);
        let install_not_yet = crate::pjoin!(config, "install-rollback", "1767225600001-d4e5f6");
        write(&crate::pjoin!(install_not_yet, "moves.txt"), "0_Cool_P.pak ← C:\\game\\Cool_P.pak");
        mark_in_progress(&t.log, &install_not_yet);
        write(&crate::pjoin!(config, "install-rollback", "1767225600002-g7h8i9", "0_Cool_P.pak"), "the version replaced");
        // A restore cut off while writing a world's file, and files that
        // only look like such a copy. No journal: the copy tells of it.
        let saves = save_folder(&t);
        write(&crate::pjoin!(saves, "World1", "Save_World1.sav"), "old");
        let temp = crate::pjoin!(saves, "World1", "Save_World1.sav.0a1b2c3d.hzmm-tmp");
        write(&temp, "half");
        write(&crate::pjoin!(saves, "notes.hzmm-tmp"), "x");
        write(&crate::pjoin!(saves, "Save_World1.sav.xyz.hzmm-tmp"), "x");
        // Backups: whole, never finished, a record cut short, and 1.x's old
        // kind without one.
        let backups = crate::pjoin!(config, "backups");
        write(&crate::pjoin!(backups, "save_backup_2026-01-01T10-00-00", "backup.json"), r#"{"type":"save_backup","version":2}"#);
        write(&crate::pjoin!(backups, "save_backup_2026-01-02T10-00-00", "worlds", "World1", "Save_World1.sav"), "sav");
        write(&crate::pjoin!(backups, "save_backup_auto_2026-01-03T10-00-00", "backup.json"), r#"{"type":"save_ba"#);
        write(&crate::pjoin!(backups, "mods_backup_2025-12-01", "Cool_P.pak"), "pak");

        assert_eq!(
            check(&t),
            vec![
                Leftover { kind: Kind::Rollback, path: cut_off.clone() },
                Leftover { kind: Kind::Rollback, path: all_moved.clone() },
                Leftover { kind: Kind::Install, path: install.clone() },
                Leftover { kind: Kind::Restore, path: crate::pjoin!(saves, "World1", "Save_World1.sav") },
                Leftover { kind: Kind::Backup, path: crate::pjoin!(backups, "save_backup_2026-01-02T10-00-00") },
                Leftover { kind: Kind::Backup, path: crate::pjoin!(backups, "save_backup_auto_2026-01-03T10-00-00") },
            ]
        );
        // Only the restore's copy went; the save beside it, and everything
        // that holds the player's files, stays where it is.
        assert!(!fsx::exists(&temp));
        assert!(fsx::exists(crate::pjoin!(saves, "World1", "Save_World1.sav")));
        assert!(fsx::exists(crate::pjoin!(saves, "notes.hzmm-tmp")));
        assert!(fsx::exists(crate::pjoin!(cut_off, "old", "0_Cool_P.pak")));
        assert!(fsx::exists(crate::pjoin!(install, "plan0_pak_Cool_P.pak")));
        assert!(fsx::exists(crate::pjoin!(backups, "save_backup_2026-01-02T10-00-00", "worlds")));
        // Told about once: the next launch no longer finds the restore.
        assert_eq!(check(&t).iter().filter(|l| l.kind == Kind::Restore).count(), 0);
        assert!(t.log.read_recent(50).iter().any(|l| l.contains("[WARN] Left by a change that did not finish (Rollback): ")));

        // Once an install or a rollback is over its folder is no leftover,
        // whatever is left in it. One stopped before its saved version was
        // all in is told by what it holds.
        clear_in_progress(&t.log, &install);
        clear_in_progress(&t.log, &all_moved);
        assert_eq!(check(&t).iter().map(|l| l.kind).collect::<Vec<_>>(), vec![Kind::Rollback, Kind::Backup, Kind::Backup]);
        assert!(fsx::exists(crate::pjoin!(install, "plan0_pak_Cool_P.pak")));
        assert!(fsx::exists(crate::pjoin!(all_moved, "old", "0_Cool_P.pak")));
        // Clearing a folder that holds no mark is no failure.
        clear_in_progress(&t.log, &install);
        assert!(!t.log.read_recent(100).iter().any(|l| l.contains("Could not")));
    }

    /// A game whose installed Cool_P.pak ("NEW-PAK") has the version before
    /// it ("OLD-PAK") saved, for a rollback to go back to.
    struct SavedVersion {
        t: crate::ctx::testing::TestCore,
        game: String,
        paks: String,
        pak: String,
        saved: String,
    }

    fn saved_version() -> SavedVersion {
        use crate::mod_versions::archive_mod_version;
        use crate::mods_order::PakLocations;
        use crate::types::{LocalModRef, ModType, NexusInstallReceipt};

        let t = test_core();
        let game = crate::pjoin!(t.root_str(), "game");
        let paks = crate::pjoin!(game, "HumanitZ", "Content", "Paks", "~mods");
        let pak = np::join2(&paks, "Cool_P.pak");
        write(&pak, "OLD-PAK");
        t.config.set("gamePath", json!(game)).unwrap();
        let paks_paths = vec![paks.clone()];
        let locs = PakLocations { paks_paths: &paks_paths, ue4ss_mods_path: None };
        let receipt = NexusInstallReceipt {
            mod_id: 42,
            file_id: Some(7),
            local_mods: Some(vec![LocalModRef { name: "Cool".into(), mod_type: ModType::Pak }]),
            ..Default::default()
        };
        let retention = np::join2(&t.config_dir_str(), "mod-versions");
        let saved = archive_mod_version(&t.log, &locs, &retention, &receipt, 1000, true).unwrap().unwrap().dir;
        write(&pak, "NEW-PAK");
        SavedVersion { t, game, paks, pak, saved }
    }

    impl SavedVersion {
        fn roll_back(&self) -> crate::error::Result<crate::mod_versions::RolledBack> {
            use crate::mod_versions::{restore_archived_version, RollbackOptions};
            let paks_paths = vec![self.paks.clone()];
            let locs = crate::mods_order::PakLocations { paks_paths: &paks_paths, ue4ss_mods_path: None };
            let opts = RollbackOptions { staging_root: &self.game, current_mods: &[], commit: None };
            restore_archived_version(&self.t.log, &locs, &self.paks, &self.saved, opts)
        }

        /// The folder the rollback left in the game folder.
        fn staging(&self) -> String {
            let name = folders_in(&self.game).into_iter().find(|name| name.starts_with(ROLLBACK_PREFIX)).unwrap();
            np::join2(&self.game, &name)
        }
    }

    #[test]
    fn a_rollback_cut_off_between_its_moves_is_told_at_the_next_launch() {
        use crate::fsx::fault::{self, Op};
        let v = saved_version();
        // HZMM is ended once the installed pak has made way, before the saved
        // one goes in (here the thread stops instead).
        let ended = fault::set(|op, from, _| {
            if op == Op::Rename && np::basename(&np::dirname(from)) == "new" {
                panic!("HZMM was ended");
            }
            None
        });
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| v.roll_back()));
        drop(ended);
        assert!(cut.is_err());

        // The mod is out of the game; its only copy is where the notice points.
        assert!(!fsx::exists(&v.pak));
        let staging = v.staging();
        assert_eq!(fs::read_to_string(crate::pjoin!(staging, "old", "0_Cool_P.pak")).unwrap(), "NEW-PAK");
        assert_eq!(check(&v.t), vec![Leftover { kind: Kind::Rollback, path: staging }]);
    }

    #[test]
    fn a_rollback_that_was_done_is_not_told_when_its_folder_stays() {
        use crate::fsx::fault::{self, Op};
        let v = saved_version();
        // A scanner holds the pak that just moved: the folder will not go.
        let held = fault::set(|op, path, _| {
            if op == Op::Remove && np::basename(path).starts_with(ROLLBACK_PREFIX) {
                return fault::os(32);
            }
            None
        });
        let done = v.roll_back();
        drop(held);
        done.unwrap();
        assert_eq!(fs::read_to_string(&v.pak).unwrap(), "OLD-PAK");
        // What stays is the version rolled back from: putting it back would
        // undo the rollback, so there is nothing to tell.
        let staging = v.staging();
        assert_eq!(fs::read_to_string(crate::pjoin!(staging, "old", "0_Cool_P.pak")).unwrap(), "NEW-PAK");
        assert!(check(&v.t).is_empty());
        // Had part of the saved version still been waiting in it, the same
        // folder would be a rollback stopped between its moves.
        write(&crate::pjoin!(staging, "new", "1_Cool_P.ucas"), "saved");
        assert_eq!(check(&v.t), vec![Leftover { kind: Kind::Rollback, path: staging }]);
    }

    #[test]
    fn a_restore_whose_journal_is_there_is_told_by_its_worlds_once() {
        let t = test_core();
        let saves = save_folder(&t);
        let backups = crate::pjoin!(t.config_dir_str(), "backups");
        let (backup, kept) =
            (crate::pjoin!(backups, "save_backup_2026-01-01T10-00-00"), crate::pjoin!(backups, "save_backup_auto_2026-01-02T10-00-00"));
        // Cut off between two files of World2: no copy shows it, the journal does.
        write(&crate::pjoin!(saves, "World1", "Save_World1.sav"), "restored");
        write(&crate::pjoin!(saves, "World2", "Save_World2.sav"), "not yet");
        journal_restore(&t, &backup, Some(&kept), &saves, &["World1".to_string(), "World2".to_string()]);
        // A copy cut short beside one of them is that same restore's.
        let temp = crate::pjoin!(saves, "World2", "Save_World2.sav.0a1b2c3d.hzmm-tmp");
        write(&temp, "half");

        assert_eq!(
            check(&t),
            vec![
                Leftover { kind: Kind::Restore, path: crate::pjoin!(saves, "World1") },
                Leftover { kind: Kind::Restore, path: crate::pjoin!(saves, "World2") },
            ]
        );
        assert!(!fsx::exists(&temp));
        assert!(!fsx::exists(restore_journal(&t)));
        let log = t.log.read_recent(50);
        assert!(log.iter().any(|l| l.contains(&format!("it was putting back {backup}; the saves from before it are in {kept}"))), "{log:?}");
        // Told about once.
        assert!(check(&t).is_empty());

        // A restore that is over leaves nothing to tell, also when it kept no backup first.
        journal_restore(&t, &backup, None, &saves, &["World1".to_string()]);
        clear_restore_journal(&t);
        assert!(check(&t).is_empty());
        // A journal that names no world still tells of the restore.
        write(&restore_journal(&t), "{}");
        assert_eq!(check(&t), vec![Leftover { kind: Kind::Restore, path: saves }]);
    }

    #[test]
    fn restore_copies_are_told_by_their_whole_name() {
        assert_eq!(restored_name("Save_World1.sav.0a1b2c3d.hzmm-tmp"), Some("Save_World1.sav"));
        assert_eq!(restored_name("Save_World1.sav.0A1B2C3D.hzmm-tmp"), Some("Save_World1.sav"));
        assert_eq!(restored_name("Save_World1.sav.0a1b2c3.hzmm-tmp"), None);
        assert_eq!(restored_name("Save_World1.sav.0a1b2c3g.hzmm-tmp"), None);
        assert_eq!(restored_name(".0a1b2c3d.hzmm-tmp"), None);
        assert_eq!(restored_name("notes.hzmm-tmp"), None);
        assert_eq!(restored_name("Save_World1.sav"), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_restore_copy_that_will_not_go_is_logged_as_node_tells_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = test_core();
        let saves = save_folder(&t);
        let save = crate::pjoin!(saves, "World1", "Save_World1.sav");
        write(&save, "old");
        let temp = crate::pjoin!(saves, "World1", "Save_World1.sav.0a1b2c3d.hzmm-tmp");
        write(&temp, "half");
        // Held with no sharing, as a scanner or a sync client can hold it.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&temp).unwrap();
        assert_eq!(check(&t), vec![Leftover { kind: Kind::Restore, path: save }]);
        drop(held);
        assert!(fsx::exists(&temp));
        let warn = format!("[WARN] Could not remove the copy a save restore that did not finish was writing: EBUSY: resource busy or locked, unlink '{temp}'");
        let log = t.log.read_recent(50);
        assert!(log.iter().any(|l| l.ends_with(&warn)), "{log:?}");
    }
}
