//! Port of ipc/saves.ts: world save backups. Finding the worlds wherever the
//! game keeps them, backing every file of a world up, and putting a backup
//! back without leaving the world's save in two places.
//!
//! Where the game keeps a world's files has changed twice, and a world stays
//! the way it was last saved until it is played again:
//!   flat        Save_<world>.sav, <world>_CharPreview.sav, <world>_Foliage.sav
//!   in between  the main save still flat, the rest in <world>\ (CharPreview.sav,
//!               Host_Offline.sav, NodeAIData.sav, the minimap files, ...)
//!   now         everything in <world>\, the main save included
//! The game leaves the old flat CharPreview / Foliage files behind when it
//! moves a world on, and takes the flat main save away.
//!
//! Two things of a world are the game's own safety copies and not part of a
//! backup the player makes: Save_<world>_BK_.sav (the save before the last
//! one) and <world>\_Backup (its rotating backups, about ten times the size of
//! the world). The backup a restore makes first does take the previous save:
//! it holds everything that restore may remove.

use crate::ctx::Core;
use crate::error::{io_code, Error, Result};
use crate::fsx;
use crate::js::locale_compare;
use crate::lenient::truthy;
use crate::logger::Logger;
use crate::node_path as np;
use crate::path_safety::assert_safe_segment;
use crate::types::{BackupInfo, SaveFileInfo, WorldBackup};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::fs;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Non-world save files that must never be taken for world names.
const GLOBAL_SAVE_FILES: [&str; 7] = [
    "CC_Presets.sav",
    "LocalGlobal.sav",
    "SaveCache.sav",
    "DedSave_ResGlobal.sav",
    "SavedSettings.sav",
    "steam_autocloud.vdf",
    "Save_ClanData.sav",
];
const GAME_ROTATION_DIR: &str = "_Backup";
/// What a restore names the file it copies before renaming it onto the save.
const RESTORE_TEMP_SUFFIX: &str = ".hzmm-tmp";

/// A world in the save folder, as the Saves tab lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldInfo {
    pub name: String,
    pub files: Vec<SaveFileInfo>,
    pub total_size: u64,
    /// ISO time of its newest file.
    pub last_modified: String,
}

/// A backup just made.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedBackup {
    pub path: String,
    pub timestamp: String,
    pub worlds: Vec<WorldBackup>,
    pub total_size: u64,
}

/// What `saves:auto-backup` did.
#[derive(Debug, Clone, PartialEq)]
pub enum AutoBackup {
    /// Nothing backed up: `no-save-path`, `unreadable` or `no-worlds`.
    Skipped(&'static str),
    Made { path: String, timestamp: String, worlds: usize, total_size: u64 },
}

/// What `saves:restore-backup` put back.
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    pub worlds: Vec<String>,
    /// The record's `mods`; `[]` when it has none.
    pub mods: Value,
}

fn main_save_name(world: &str) -> String {
    format!("Save_{world}.sav")
}

fn previous_save_name(world: &str) -> String {
    format!("Save_{world}_BK_.sav")
}

fn is_safe_name(name: &str) -> bool {
    assert_safe_segment("name", name).is_ok()
}

/// The game runs on Windows, where Save_Camp.sav and save_camp.sav are one file.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn is_missing(err: &std::io::Error) -> bool {
    matches!(io_code(err), Some("ENOENT" | "ENOTDIR"))
}

fn backups_dir(core: &Core) -> String {
    np::join2(&core.config_dir_str(), "backups")
}

/// What the saves module keeps for the life of its core: whose turn it is.
///
/// Save operations take turns, in the order they were asked for. In 1.x each
/// saves:* handler ran whole on Electron's main thread, so one asked for
/// meanwhile waited for it; here the UI runs each on a thread of a pool. Each
/// of them (list_worlds, backup, auto_backup, list_backups, restore_backup,
/// delete_backup) holds its turn from start to end, a restore's own backup and
/// the pruning included: none sees a backup that another is still making, or
/// a world that another is halfway through putting back.
#[derive(Default)]
pub struct State {
    /// The next ticket to hand out, and the ticket whose turn it is.
    tickets: Mutex<(u64, u64)>,
    passed: Condvar,
}

impl State {
    /// Waits for the caller's turn. The turn passes on when the guard drops,
    /// also when the operation panics.
    fn take(&self) -> Turn<'_> {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        let mine = tickets.0;
        tickets.0 += 1;
        while tickets.1 != mine {
            tickets = self.passed.wait(tickets).unwrap_or_else(PoisonError::into_inner);
        }
        Turn(self)
    }
}

struct Turn<'a>(&'a State);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.tickets.lock().unwrap_or_else(PoisonError::into_inner).1 += 1;
        self.0.passed.notify_all();
    }
}

/// The game's save folder: today's, else the one older builds used.
pub fn save_path(core: &Core) -> Option<String> {
    let local = core.dirs.local_app_data.to_string_lossy();
    if local.is_empty() {
        return None;
    }
    let primary = crate::pjoin!(local, "HumanitZ", "Saved", "SaveGames", "SaveList", "Default");
    if fsx::exists(&primary) {
        return Some(primary);
    }
    let fallback = crate::pjoin!(local, "TSSGame", "Saved", "SaveGames");
    fsx::exists(&fallback).then_some(fallback)
}

/// The folder of one backup, for a path the window sends back for Restore or
/// Delete: a folder directly in the backups folder, named like a backup.
/// "Somewhere inside the backups folder" is not enough: that also holds for
/// the backups folder itself, and deleting that deletes every backup.
fn own_backup_folder(core: &Core, backup_path: &str) -> Option<String> {
    if backup_path.is_empty() {
        return None;
    }
    let backup_dir = np::resolve1(&backups_dir(core));
    let resolved = np::resolve1(backup_path);
    if np::dirname(&resolved).to_lowercase() != backup_dir.to_lowercase() {
        return None;
    }
    let base = np::basename(&resolved);
    let named = base.get(..12).is_some_and(|p| p.eq_ignore_ascii_case("save_backup_") || p.eq_ignore_ascii_case("mods_backup_"));
    if !named {
        return None;
    }
    fs::metadata(&resolved).is_ok_and(|m| m.is_dir()).then_some(resolved)
}

#[derive(PartialEq)]
enum Kind {
    File,
    Dir,
}

/// What an entry of a folder is, a link or junction counting as what it points at.
fn entry_kind(dir: &str, name: &str, ft: &fs::FileType) -> Option<Kind> {
    if ft.is_file() {
        return Some(Kind::File);
    }
    if ft.is_dir() {
        return Some(Kind::Dir);
    }
    if !ft.is_symlink() {
        return None;
    }
    let md = fs::metadata(np::join2(dir, name)).ok()?;
    if md.is_file() {
        Some(Kind::File)
    } else if md.is_dir() {
        Some(Kind::Dir)
    } else {
        None
    }
}

/// The worlds in the save folder, whichever way the game keeps each.
fn find_world_names(save_path: &str) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if is_safe_name(name) && !names.iter().any(|known| same_name(known, name)) {
            names.push(name.to_string());
        }
    };
    for (name, ft) in fsx::read_dir_typed(save_path)? {
        // A world's folder may be a junction (a world moved to another drive).
        match entry_kind(save_path, &name, &ft) {
            Some(Kind::Dir) => {
                if fsx::exists(crate::pjoin!(save_path, name, main_save_name(&name))) {
                    add(&name);
                }
            }
            Some(Kind::File) if !GLOBAL_SAVE_FILES.contains(&name.as_str()) && !name.starts_with("Minimap") => {
                // Save_<world>_BK_.sav is the game's previous save of <world>, not a world.
                if let Some(world) = name.strip_prefix("Save_").and_then(|r| r.strip_suffix(".sav")) {
                    if !world.is_empty() && !world.ends_with("_BK_") {
                        add(world);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(names)
}

/// A file of a world: its path from the save folder ('/' between segments).
struct WorldFile {
    rel: String,
    size: u64,
    mtime_ms: f64,
}

fn file_at(save_path: &str, rel: &str) -> std::io::Result<Option<WorldFile>> {
    let md = fsx::stat(&np::join2(save_path, rel))?;
    let mtime_ms = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    Ok(md.is_file().then(|| WorldFile { rel: rel.to_string(), size: md.len(), mtime_ms }))
}

/// `strict`: a file or folder that is there but can't be read is an error (a
/// backup must not pass for whole without it); otherwise it is left out.
fn unreadable(strict: bool, rel: &str, err: std::io::Error) -> Result<()> {
    if strict && !is_missing(&err) {
        return Err(Error::msg(format!("Could not read {rel}: {}", Error::from(err).message)));
    }
    Ok(())
}

/// Every file of a world that a backup takes, wherever the game keeps it.
/// `with_previous_save`: the game's Save_<world>_BK_.sav too.
fn world_files(save_path: &str, world: &str, with_previous_save: bool, strict: bool) -> Result<Vec<WorldFile>> {
    let mut files = Vec::new();
    let mut flat = vec![main_save_name(world), format!("{world}_CharPreview.sav"), format!("{world}_Foliage.sav")];
    if with_previous_save {
        flat.push(previous_save_name(world));
    }
    for rel in &flat {
        match file_at(save_path, rel) {
            Ok(f) => files.extend(f),
            Err(err) => unreadable(strict, rel, err)?,
        }
    }
    walk_world(save_path, world, world, with_previous_save, strict, &mut files)?;
    Ok(files)
}

/// The world's own folder: all of it but the game's safety copies.
fn walk_world(save_path: &str, world: &str, rel_dir: &str, with_previous_save: bool, strict: bool, files: &mut Vec<WorldFile>) -> Result<()> {
    let entries = match fsx::read_dir_typed(np::join2(save_path, rel_dir)) {
        Ok(e) => e,
        Err(err) => return unreadable(strict, rel_dir, err),
    };
    let top = rel_dir == world;
    for (name, ft) in entries {
        // A restore only puts back plain names, so only those are taken; and
        // not what a restore that was cut off left half written.
        if !is_safe_name(&name) || name.ends_with(RESTORE_TEMP_SUFFIX) {
            continue;
        }
        let rel = format!("{rel_dir}/{name}");
        if ft.is_dir() {
            if !(top && same_name(&name, GAME_ROTATION_DIR)) {
                walk_world(save_path, world, &rel, with_previous_save, strict, files)?;
            }
        } else if ft.is_file() && (with_previous_save || !(top && same_name(&name, &previous_save_name(world)))) {
            match file_at(save_path, &rel) {
                Ok(f) => files.extend(f),
                Err(err) => unreadable(strict, &rel, err)?,
            }
        }
    }
    Ok(())
}

fn has_main_save<'a>(world: &str, mut rels: impl Iterator<Item = &'a str>) -> bool {
    let (flat, in_folder) = (main_save_name(world), format!("{world}/{}", main_save_name(world)));
    rels.any(|rel| same_name(rel, &flat) || same_name(rel, &in_folder))
}

struct BackupEntry {
    name: String,
    files: Vec<WorldFile>,
}

/// A world's files as a backup has them: every one that can be read, or an
/// error naming the first that can't.
fn world_to_back_up(save_path: &str, name: &str) -> Result<BackupEntry> {
    let files = world_files(save_path, name, false, true)?;
    if !has_main_save(name, files.iter().map(|f| f.rel.as_str())) {
        return Err(Error::msg(format!("World save not found: {name}")));
    }
    Ok(BackupEntry { name: name.to_string(), files })
}

/// 'manual': the player's own. 'auto': before a profile is applied.
/// 'before-restore': what a restore is about to replace, the game's previous
/// save included. The last two are the automatic ones ([`prune_auto_backups`]).
#[derive(Clone, Copy, PartialEq)]
enum BackupKind {
    Manual,
    Auto,
    BeforeRestore,
}

/// A backup's backup.json: an object (or, as JS sees it, an array).
fn read_record(backup_path: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(&fsx::read_text(np::join2(backup_path, "backup.json")).ok()?).ok()?;
    matches!(v, Value::Object(_) | Value::Array(_)).then_some(v)
}

struct AutoEntry {
    name: String,
    before_restore: bool,
    seq: f64,
}

/// The automatic backups in `backup_dir`, with what each says about itself
/// (defaults for one without a readable record).
fn automatic_backups(backup_dir: &str) -> Vec<AutoEntry> {
    let Ok(names) = fsx::read_dir_names(backup_dir) else {
        return Vec::new();
    };
    names
        .into_iter()
        .filter(|d| d.starts_with("save_backup_auto_"))
        .map(|name| {
            let record = read_record(&np::join2(backup_dir, &name));
            let field = |k: &str| record.as_ref().and_then(|r| r.get(k));
            let before_restore = field("kind").and_then(Value::as_str) == Some("before-restore");
            let seq = field("seq").and_then(Value::as_f64).unwrap_or(-1.0);
            AutoEntry { name, before_restore, seq }
        })
        .collect()
}

/// A JS number as JSON writes it: integers without a fraction.
fn number_value(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// `new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19)`.
fn backup_timestamp(now: SystemTime) -> String {
    fsx::iso_string(now).replace([':', '.'], "-").chars().take(19).collect()
}

/// Copies the given files of each world into a new folder under backups\.
/// worlds\<world>\ mirrors what the save folder holds of that world, so a
/// restore puts every file back where it came from. backup.json is written
/// last and lists every file with the size of its copy. A backup that fails
/// partway is removed.
fn create_backup(core: &Core, save_path: &str, entries: &[BackupEntry], kind: BackupKind) -> Result<CreatedBackup> {
    let backup_dir = backups_dir(core);
    fsx::mkdir_p(&backup_dir)?;
    let auto = kind != BackupKind::Manual;
    // The order the automatic backups were made in, kept apart from the
    // clock: their names carry the time, and the clock may have been wrong.
    let seq = if auto { automatic_backups(&backup_dir).iter().map(|b| b.seq).fold(0.0, f64::max) + 1.0 } else { 0.0 };
    let now = fsx::now();
    let timestamp = backup_timestamp(now);
    // Two backups in the same second each get a folder of their own.
    let base_name = format!("save_backup_{}{timestamp}", if auto { "auto_" } else { "" });
    let mut backup_path = np::join2(&backup_dir, &base_name);
    let mut n = 2;
    while fsx::exists(&backup_path) {
        backup_path = np::join2(&backup_dir, &format!("{base_name}_{n}"));
        n += 1;
    }
    let made = (|| -> Result<CreatedBackup> {
        let mut worlds = Vec::new();
        let mut total_size = 0u64;
        for entry in entries {
            let mut copied = Vec::new();
            for file in &entry.files {
                let dest = crate::pjoin!(backup_path, "worlds", entry.name, file.rel);
                fsx::mkdir_p(&np::dirname(&dest))?;
                fsx::copy(&np::join2(save_path, &file.rel), &dest)?;
                // The one other copy of what a restore is about to write over.
                if kind == BackupKind::BeforeRestore {
                    fsx::flush(&dest);
                }
                // The size of the copy: the file may have been written since it was listed.
                let size = fsx::stat(&dest)?.len();
                copied.push(SaveFileInfo { filename: file.rel.clone(), size });
                total_size += size;
            }
            worlds.push(WorldBackup { name: entry.name.clone(), files: copied });
        }
        // version 2: files of a world's own folder are in the backup too
        // (version 1 held the flat files only).
        let mut meta = Map::new();
        meta.insert("type".into(), json!("save_backup"));
        meta.insert("version".into(), json!(2));
        if auto {
            meta.insert("auto".into(), json!(true));
            meta.insert("seq".into(), number_value(seq));
        }
        if kind == BackupKind::BeforeRestore {
            meta.insert("kind".into(), json!("before-restore"));
        }
        meta.insert("timestamp".into(), json!(timestamp));
        // When the copies were done; the folder's name has when they began.
        meta.insert("date".into(), json!(fsx::now_iso()));
        meta.insert("savePath".into(), json!(save_path));
        meta.insert("worlds".into(), serde_json::to_value(&worlds)?);
        meta.insert("totalSize".into(), json!(total_size));
        fsx::write_synced(&np::join2(&backup_path, "backup.json"), fsx::json_string(&Value::Object(meta), 2).as_bytes())?;
        Ok(CreatedBackup { path: backup_path.clone(), timestamp: timestamp.clone(), worlds, total_size })
    })();
    if made.is_err() {
        // What is left has no backup.json: a restore refuses it.
        let _ = fsx::rm_rf(&backup_path);
    }
    made
}

/// `copy` is there and as large as `file`: checked before `file` is removed.
fn has_whole_copy(file: &str, copy: &str) -> bool {
    match (fs::metadata(copy), fs::metadata(file)) {
        (Ok(c), Ok(f)) => c.is_file() && c.len() == f.len(),
        _ => false,
    }
}

/// A backup's record, once the backup is seen to be whole: backup.json is
/// written last, so a folder without one was not finished, and every file the
/// record lists has to be there (from version 2 on, with the recorded size).
fn read_whole_backup(backup_path: &str, worlds_dir: &str) -> Result<Value> {
    let record = read_record(backup_path)
        .ok_or_else(|| Error::msg("This backup was not finished (its backup.json is missing or unreadable), so it was not restored"))?;
    let sized = record.get("version").and_then(Value::as_f64).is_some_and(|v| v >= 2.0);
    for world in record.get("worlds").and_then(Value::as_array).into_iter().flatten() {
        let (Some(name), Some(files)) = (world.get("name").and_then(Value::as_str), world.get("files").and_then(Value::as_array)) else {
            continue;
        };
        if !is_safe_name(name) {
            continue;
        }
        for file in files {
            let Some(rel) = file.get("filename").and_then(Value::as_str) else {
                continue;
            };
            if !rel.split('/').all(is_safe_name) {
                continue;
            }
            let size = fs::metadata(crate::pjoin!(worlds_dir, name, rel)).ok().filter(|m| m.is_file()).map(|m| m.len());
            let recorded = file.get("size").and_then(Value::as_f64);
            let short = match size {
                None => true,
                Some(s) => sized && recorded.is_some_and(|r| r != s as f64),
            };
            if short {
                return Err(Error::msg(format!(
                    "This backup is not complete ({name}/{rel} is missing or cut short), so it was not restored"
                )));
            }
        }
    }
    Ok(record)
}

/// Every file under `dir` with a plain name, as `rel/...` paths.
fn collect_plain(dir: &str, rel: &str, into: &mut Vec<String>) -> std::io::Result<()> {
    for (name, ft) in fsx::read_dir_typed(dir)? {
        if !is_safe_name(&name) {
            continue;
        }
        if ft.is_file() {
            into.push(format!("{rel}/{name}"));
        } else if ft.is_dir() {
            collect_plain(&np::join2(dir, &name), &format!("{rel}/{name}"), into)?;
        }
    }
    Ok(())
}

/// The files a backup holds of each world, as paths from the save folder.
/// Names come from disk, but the backup folder can be edited by hand: only
/// flat segments are joined into the save folder, so a backup can't write
/// outside it.
fn read_backup_worlds(worlds_dir: &str) -> Result<Vec<(String, Vec<String>)>> {
    let mut worlds = Vec::new();
    for (name, ft) in fsx::read_dir_typed(worlds_dir)? {
        if !ft.is_dir() || !is_safe_name(&name) {
            continue;
        }
        let world_dir = np::join2(worlds_dir, &name);
        // Flat files go into the folder all worlds share: only this world's
        // own four names, so a backup can't write over another world's save.
        let own_flat = [main_save_name(&name), previous_save_name(&name), format!("{name}_CharPreview.sav"), format!("{name}_Foliage.sav")];
        let mut files = Vec::new();
        for (item, ift) in fsx::read_dir_typed(&world_dir)? {
            if !is_safe_name(&item) {
                continue;
            }
            if ift.is_file() && own_flat.iter().any(|own| same_name(own, &item)) {
                files.push(item.clone());
            }
            // The world's own folder; no other folder is this world's to put back.
            if ift.is_dir() && same_name(&item, &name) {
                collect_plain(&np::join2(&world_dir, &item), &item, &mut files)?;
            }
        }
        if !files.is_empty() {
            worlds.push((name, files));
        }
    }
    Ok(worlds)
}

/// Keeps the newest `keep` automatic backups made before a profile was
/// applied and, apart from those, the newest `keep_before_restore` made before
/// a restore: applying profiles must not push out what a restore set aside.
/// Newest by the order they were made in (the record's seq), then by name (the
/// time) for those from before there was one. The folders in `always_keep`
/// stay whatever their age and count towards their kind's number. Manual
/// backups are untouched. Runs within the turn of the operation that prunes.
fn prune_auto_backups(log: &Logger, backup_dir: &str, keep: usize, always_keep: &[String], keep_before_restore: usize) -> usize {
    let all = automatic_backups(backup_dir);
    let mut pruned = 0;
    for (before_restore, limit) in [(false, keep), (true, keep_before_restore)] {
        let group: Vec<&AutoEntry> = all.iter().filter(|b| b.before_restore == before_restore).collect();
        let staying = group.iter().filter(|b| always_keep.contains(&b.name)).count();
        let mut others: Vec<&AutoEntry> = group.into_iter().filter(|b| !always_keep.contains(&b.name)).collect();
        others.sort_by(|a, b| {
            let d = b.seq - a.seq;
            if d > 0.0 {
                Ordering::Greater
            } else if d < 0.0 {
                Ordering::Less
            } else {
                locale_compare(&b.name, &a.name)
            }
        });
        for b in others.into_iter().skip(limit.saturating_sub(staying)) {
            match fsx::rm_rf(&np::join2(backup_dir, &b.name)) {
                Ok(()) => pruned += 1,
                Err(err) => log.warn(format!("Auto-backup prune failed for {}: {}", b.name, Error::from(err).message)),
            }
        }
    }
    pruned
}

/// `saves:list-worlds`: newest first.
pub fn list_worlds(core: &Core) -> Vec<WorldInfo> {
    let _turn = core.state.saves.take();
    let Some(save_path) = save_path(core) else {
        return Vec::new();
    };
    let Ok(names) = find_world_names(&save_path) else {
        return Vec::new();
    };
    let mut worlds: Vec<(i64, WorldInfo)> = names
        .into_iter()
        .map(|name| {
            let files = world_files(&save_path, &name, false, false).unwrap_or_default();
            let total_size = files.iter().map(|f| f.size).sum();
            let newest = files.iter().map(|f| f.mtime_ms).fold(0.0, f64::max).trunc() as i64;
            let last_modified = fsx::iso_string(UNIX_EPOCH + Duration::from_millis(newest as u64));
            let files = files.into_iter().map(|f| SaveFileInfo { filename: f.rel, size: f.size }).collect();
            (newest, WorldInfo { name, files, total_size, last_modified })
        })
        .collect();
    worlds.sort_by(|a, b| b.0.cmp(&a.0));
    worlds.into_iter().map(|(_, w)| w).collect()
}

/// `saves:backup`: the chosen worlds, every one read in full first (a world
/// that can't be is an error, not a smaller backup).
pub fn backup(core: &Core, world_names: &[String]) -> Result<CreatedBackup> {
    let _turn = core.state.saves.take();
    if world_names.is_empty() {
        return Err(Error::msg("No worlds selected"));
    }
    // Every name checked up front, before any folder is made.
    for name in world_names {
        assert_safe_segment("worldName", name)?;
    }
    let save_path = save_path(core).ok_or_else(|| Error::msg("Save path not found"))?;
    let entries = world_names.iter().map(|name| world_to_back_up(&save_path, name)).collect::<Result<Vec<_>>>()?;
    let backup = create_backup(core, &save_path, &entries, BackupKind::Manual)?;
    core.log.info(format!("Save backup created: {} ({} worlds, {} bytes)", backup.path, backup.worlds.len(), backup.total_size));
    Ok(backup)
}

/// `saves:auto-backup`: the silent safety net before a profile is applied.
/// Every world, marked automatic, the newest five kept. Best effort: nothing
/// to back up is a skipped marker, not an error.
pub fn auto_backup(core: &Core) -> Result<AutoBackup> {
    let _turn = core.state.saves.take();
    let Some(save_path) = save_path(core) else {
        return Ok(AutoBackup::Skipped("no-save-path"));
    };
    let Ok(names) = find_world_names(&save_path) else {
        return Ok(AutoBackup::Skipped("unreadable"));
    };
    if names.is_empty() {
        return Ok(AutoBackup::Skipped("no-worlds"));
    }
    // A world that can't be read in full is left out (and logged) so the others are still backed up.
    let mut entries = Vec::new();
    for name in &names {
        match world_to_back_up(&save_path, name) {
            Ok(entry) => entries.push(entry),
            Err(err) => core.log.warn(format!("Auto save backup: {name} left out: {}", err.message)),
        }
    }
    if entries.is_empty() {
        return Ok(AutoBackup::Skipped("unreadable"));
    }
    let backup = create_backup(core, &save_path, &entries, BackupKind::Auto)?;
    prune_auto_backups(&core.log, &np::dirname(&backup.path), 5, &[np::basename(&backup.path)], 3);
    core.log.info(format!("Auto save backup created: {} ({} worlds, {} bytes)", backup.path, backup.worlds.len(), backup.total_size));
    Ok(AutoBackup::Made { worlds: backup.worlds.len(), path: backup.path, timestamp: backup.timestamp, total_size: backup.total_size })
}

/// `saves:list-backups`, newest first. Which folder a row stands for comes
/// from the folder, never from its backup.json: Restore and Delete act on it.
pub fn list_backups(core: &Core) -> Vec<BackupInfo> {
    let _turn = core.state.saves.take();
    let backup_dir = backups_dir(core);
    if !fsx::exists(&backup_dir) {
        return Vec::new();
    }
    // The startup load waits on this: no backups beats a splash that never ends.
    let names = match fsx::read_dir_names(&backup_dir) {
        Ok(n) => n,
        Err(err) => {
            core.log.warn(format!("Failed to read backups dir: {}", Error::from(err).message));
            return Vec::new();
        }
    };
    let mut infos: Vec<BackupInfo> = names
        .into_iter()
        .filter(|d| d.starts_with("save_backup_") || d.starts_with("mods_backup_"))
        .filter_map(|d| {
            let bp = np::join2(&backup_dir, &d);
            if !fs::metadata(&bp).is_ok_and(|m| m.is_dir()) {
                return None;
            }
            let legacy = d.starts_with("mods_backup_");
            let mut info = BackupInfo { timestamp: d[12..].to_string(), name: d, path: bp.clone(), legacy, extra: Map::new() };
            let meta = fsx::read_text(np::join2(&bp, "backup.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
            if let Some(Value::Object(meta)) = meta {
                for (k, v) in meta {
                    match (k.as_str(), v) {
                        ("name" | "path" | "legacy", _) => {}
                        ("timestamp", Value::String(s)) => info.timestamp = s,
                        ("timestamp", _) => {}
                        (_, v) => {
                            info.extra.insert(k, v);
                        }
                    }
                }
            }
            Some(info)
        })
        .collect();
    infos.sort_by(|a, b| locale_compare(&b.timestamp, &a.timestamp));
    infos
}

struct RestorePlan {
    name: String,
    files: Vec<String>,
    /// What has to leave for the restored main save to be the only one.
    makes_way: Vec<String>,
}

/// The game may have moved a world's main save since the backup, which would
/// leave the world with a main save in two places; which of the two the game
/// loads is not known. So the one this backup does not hold makes way, and
/// the game's previous save beside it. Never something the backup puts back.
fn plan_restore(name: String, files: Vec<String>) -> RestorePlan {
    let holds = |rel: &str| files.iter().any(|f| same_name(f, rel));
    let flat = main_save_name(&name);
    let in_folder = format!("{name}/{flat}");
    let mut makes_way = if holds(&flat) && !holds(&in_folder) {
        vec![in_folder, format!("{name}/{}", previous_save_name(&name))]
    } else if holds(&in_folder) && !holds(&flat) {
        vec![flat, previous_save_name(&name)]
    } else {
        Vec::new()
    };
    makes_way.retain(|rel| !holds(rel));
    RestorePlan { name, files, makes_way }
}

/// A backup of what the restore is about to replace: every file of each world
/// as it is now, and whatever else it will write over or remove.
fn keep_current(core: &Core, save_path: &str, worlds: &[RestorePlan]) -> Result<Option<CreatedBackup>> {
    let mut entries = Vec::new();
    for world in worlds {
        let mut files = world_files(save_path, &world.name, true, true)?;
        for rel in world.files.iter().chain(&world.makes_way) {
            if files.iter().any(|f| same_name(&f.rel, rel)) {
                continue;
            }
            match file_at(save_path, rel) {
                Ok(f) => files.extend(f),
                Err(err) if is_missing(&err) => {}
                Err(err) => return Err(Error::msg(format!("Could not read {rel}: {}", Error::from(err).message))),
            }
        }
        if !files.is_empty() {
            entries.push(BackupEntry { name: world.name.clone(), files });
        }
    }
    if entries.is_empty() {
        return Ok(None);
    }
    create_backup(core, save_path, &entries, BackupKind::BeforeRestore).map(Some)
}

/// Puts each world's files back, then takes away what makes way, each file
/// only once its copy in `kept` is seen to be whole.
fn put_back(
    save_path: &str,
    worlds_dir: &str,
    worlds: &[RestorePlan],
    kept: Option<&CreatedBackup>,
    restored: &mut Vec<String>,
    left_in_place: &mut Vec<String>,
) -> Result<()> {
    for world in worlds {
        for rel in &world.files {
            // Copied beside the live save first, then renamed onto it, so a kill
            // mid-copy can't leave the save cut short, nor the PC going off a
            // save the disk never got. The temp name is this
            // restore's own: nothing already there is written over or removed.
            let dest = np::join2(save_path, rel);
            fsx::mkdir_p(&np::dirname(&dest))?;
            let tmp = format!("{dest}.{:08x}{RESTORE_TEMP_SUFFIX}", rand::random::<u32>());
            let src = crate::pjoin!(worlds_dir, world.name, rel);
            let copied = fsx::copy_excl(&src, &tmp).map(|()| fsx::flush(&tmp));
            if let Err(err) = copied.and_then(|()| fsx::rename(&tmp, &dest)) {
                if io_code(&err) != Some("EEXIST") {
                    let _ = fs::remove_file(&tmp);
                }
                return Err(err.into());
            }
        }
        for rel in &world.makes_way {
            let live = np::join2(save_path, rel);
            if !fsx::exists(&live) {
                continue;
            }
            if kept.is_some_and(|k| has_whole_copy(&live, &crate::pjoin!(k.path, "worlds", world.name, rel))) {
                fsx::rm(&live)?;
            } else {
                left_in_place.push(rel.clone());
            }
        }
        restored.push(world.name.clone());
    }
    Ok(())
}

/// `saves:restore-backup`. `backup_path` comes from the list; it has to be one
/// of the backup folders before anything is read.
pub fn restore_backup(core: &Core, backup_path: &str) -> Result<Restored> {
    let _turn = core.state.saves.take();
    let save_path = save_path(core).ok_or_else(|| Error::msg("Save path not found"))?;
    let backup_dir = backups_dir(core);
    let resolved = own_backup_folder(core, backup_path).ok_or_else(|| Error::msg("Invalid backup path"))?;
    let worlds_dir = np::join2(&resolved, "worlds");
    if !fsx::exists(&worlds_dir) {
        return Err(Error::msg("No worlds directory in backup"));
    }
    let record = read_whole_backup(&resolved, &worlds_dir)?;
    let worlds: Vec<RestorePlan> = read_backup_worlds(&worlds_dir)?.into_iter().map(|(name, files)| plan_restore(name, files)).collect();

    // First, a backup of what those worlds are now: picking the wrong backup
    // must not cost the player a world. Nothing is restored without it.
    let kept = keep_current(core, &save_path, &worlds).map_err(|err| {
        Error::msg(format!("Nothing was restored: the current saves could not be backed up first ({})", err.message))
    })?;
    if let Some(k) = &kept {
        core.log.info(format!("Saves kept before restore: {} ({} worlds, {} bytes)", k.path, k.worlds.len(), k.total_size));
    }

    // From the first file put back to the last that makes way, a restore cut
    // off (the PC going off, HZMM ended) leaves the worlds part old, part
    // restored: its journal tells of it at the next launch. Once it is over,
    // done or stopped with the error below, there is nothing left to tell.
    let world_names: Vec<String> = worlds.iter().map(|w| w.name.clone()).collect();
    crate::interrupted::journal_restore(core, &resolved, kept.as_ref().map(|k| k.path.as_str()), &save_path, &world_names);
    let mut restored = Vec::new();
    let mut left_in_place = Vec::new();
    let put = put_back(&save_path, &worlds_dir, &worlds, kept.as_ref(), &mut restored, &mut left_in_place);
    crate::interrupted::clear_restore_journal(core);
    if let Err(err) = put {
        let place = kept.as_ref().map(|k| format!(" The saves from before it are in the backup {}.", np::basename(&k.path))).unwrap_or_default();
        return Err(Error::msg(format!("The restore stopped partway ({}).{place}", err.message)));
    }
    // Only now: the backup being restored may itself be an automatic one. It
    // stays, and so does the one made above.
    let mut always_keep = vec![np::basename(&resolved)];
    if let Some(k) = &kept {
        always_keep.push(np::basename(&k.path));
    }
    prune_auto_backups(&core.log, &backup_dir, 5, &always_keep, 3);
    if !left_in_place.is_empty() {
        // Its size changed between the backup above and now: something is writing to it.
        return Err(Error::msg(format!(
            "The backup was put back, but {} changed meanwhile and was left where it is, beside the restored save. Close the game, then restore again.",
            left_in_place.join(", ")
        )));
    }
    core.log.info(format!("Save backup restored: {resolved} ({} worlds)", restored.len()));
    let mods = record.get("mods").filter(|m| truthy(m)).cloned().unwrap_or_else(|| json!([]));
    Ok(Restored { worlds: restored, mods })
}

/// `saves:delete-backup`: one backup folder, or nothing (false).
pub fn delete_backup(core: &Core, backup_path: &str) -> Result<bool> {
    let _turn = core.state.saves.take();
    let Some(resolved) = own_backup_folder(core, backup_path) else {
        return Ok(false);
    };
    fsx::rm_rf(&resolved)?;
    core.log.info(format!("Backup deleted: {resolved}"));
    Ok(true)
}

#[cfg(test)]
#[path = "saves_tests.rs"]
mod tests;
