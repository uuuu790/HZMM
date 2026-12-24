//! ipc/mod-versions.ts — kept versions for one-click rollback. Before an
//! update replaces a mod, its files are copied to
//! `<configDir>/mod-versions/<modId>/<timestamp>/` with a manifest; only the
//! newest [`KEEP_VERSIONS`] per mod stay (paks can be large).
//!
//! Plain file work on paths it is given, so tests drive it in temp folders.
//! The IPC handlers are in nexus.rs.

use crate::error::{Error, Result};
use crate::fsx;
use crate::lenient;
use crate::logger::Logger;
use crate::mods_install::copy_dir_sync;
use crate::mods_order::{is_pak_form_of_mod, PakLocations};
use crate::node_path as np;
use crate::pak::is_base_game_pak;
use crate::path_safety::assert_safe_segment;
use crate::types::{LocalModRef, ModType, ModVersionInfo, NexusInstallReceipt};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::sync::LazyLock;

pub const KEEP_VERSIONS: usize = 2;

static IOSTORE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(ucas|utoc)(\.disabled)?$").unwrap());
static PAK_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak(\.disabled)?$").unwrap());
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+$").unwrap());

fn is_iostore(name: &str) -> bool {
    IOSTORE_FILE.is_match(name)
}

/// Every on-disk form of PAK mod `name` (pak/ucas/utoc, enabled or disabled,
/// load-order prefix or not — the install rotation's identity rule), as full
/// paths. A folder listed twice (case, trailing separator) is read once.
fn pak_forms_on_disk(paks_paths: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    for dir in paks_paths {
        if !seen_dirs.insert(np::resolve1(dir).to_lowercase()) {
            continue;
        }
        let Ok(files) = fsx::read_dir_names(dir) else {
            continue;
        };
        for f in files {
            if is_pak_form_of_mod(&f, name) && !is_base_game_pak(&f, dir) {
                out.push(np::join2(dir, &f));
            }
        }
    }
    out
}

/// The folder of UE4SS mod `name`, when it is there.
fn script_folder(locs: &PakLocations, name: &str) -> Option<String> {
    let dir = np::join2(locs.ue4ss_mods_path?, name);
    fs::metadata(&dir).is_ok_and(|m| m.is_dir()).then_some(dir)
}

/// Every variant of a receipt PAK name on disk — files only: a folder named
/// like the pak is not it, and must never be moved out in its place.
fn find_pak_variants(paks_paths: &[String], name: &str) -> Vec<String> {
    pak_forms_on_disk(paks_paths, name).into_iter().filter(|p| fs::metadata(p).is_ok_and(|m| m.is_file())).collect()
}

fn digit_dirs(dir: &str) -> Option<Vec<String>> {
    fsx::read_dir_names(dir).ok().map(|v| v.into_iter().filter(|d| DIGITS.is_match(d)).collect())
}

fn digits_value(s: &str) -> f64 {
    s.parse::<f64>().unwrap_or(0.0)
}

/// Keep only the newest `keep` snapshots of one mod (folder names are epoch ms).
pub fn prune_mod_versions(log: &Logger, mod_versions_dir: &str, keep: usize) -> usize {
    let Some(mut dirs) = digit_dirs(mod_versions_dir) else {
        return 0;
    };
    dirs.sort_by(|a, b| digits_value(b).total_cmp(&digits_value(a)));
    let mut pruned = 0;
    for d in dirs.iter().skip(keep) {
        match fsx::rm_rf(&np::join2(mod_versions_dir, d)) {
            Ok(()) => pruned += 1,
            Err(e) => log.warn(format!("mod-versions: prune failed for {d}: {}", Error::from(e).message)),
        }
    }
    pruned
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
    pub dir: String,
    pub entries: usize,
}

/// Copy the CURRENT files of a receipt before an update replaces them. None
/// when nothing of it was found. `prune: false` leaves retention to the
/// caller: the update flow prunes only once the install succeeded, so a
/// failed attempt (whose snapshot it deletes again) can't evict an older
/// version's slot.
///
/// All of it or nothing: a part that can't be copied (a full disk) is an
/// error and leaves no snapshot. 1.x kept the rest, which read as a whole
/// version: the update could then delete a renamed pak nothing held a copy
/// of, and a rollback took the new pak out with none to put in its place.
pub fn archive_mod_version(
    log: &Logger,
    locs: &PakLocations,
    retention_root: &str,
    receipt: &NexusInstallReceipt,
    now: i64,
    prune: bool,
) -> Result<Option<Archived>> {
    let mod_dir = np::join2(retention_root, &receipt.mod_id.to_string());
    let snapshot_dir = np::join2(&mod_dir, &now.to_string());
    let count = match copy_version(locs, &snapshot_dir, receipt, now) {
        Ok(count) if count > 0 => count,
        nothing => {
            let _ = fsx::rm_rf(&snapshot_dir);
            return nothing.map(|_| None);
        }
    };
    if prune {
        prune_mod_versions(log, &mod_dir, KEEP_VERSIONS);
    }
    log.info(format!("mod-versions: archived mod {} ({count} entries)", receipt.mod_id));
    Ok(Some(Archived { dir: snapshot_dir, entries: count }))
}

/// The receipt's mods copied into `snapshot_dir`, with their manifest: how
/// many were found.
fn copy_version(locs: &PakLocations, snapshot_dir: &str, receipt: &NexusInstallReceipt, now: i64) -> Result<usize> {
    let mut entries: Vec<Value> = Vec::new();
    for lm in receipt.local_mods.as_deref().unwrap_or_default() {
        if lm.name.is_empty() || assert_safe_segment("modName", &lm.name).is_err() {
            continue;
        }
        match lm.mod_type {
            ModType::Pak => {
                // Every form, so a rollback restores the whole set; one
                // copy per file name, the first folder wins.
                let mut found: IndexMap<String, String> = IndexMap::new();
                for p in pak_forms_on_disk(locs.paks_paths, &lm.name) {
                    found.entry(np::basename(&p).to_lowercase()).or_insert(p);
                }
                if found.is_empty() {
                    continue;
                }
                let files: Vec<String> = found.values().map(|p| np::basename(p)).collect();
                let out_dir = np::join2(snapshot_dir, "paks");
                fsx::mkdir_p(&out_dir)?;
                for p in found.values() {
                    fsx::copy(p, &np::join2(&out_dir, &np::basename(p)))?;
                }
                let filename = files.iter().find(|f| !is_iostore(f)).unwrap_or(&files[0]).clone();
                entries.push(json!({ "kind": "PAK", "filename": filename, "files": files, "name": lm.name }));
            }
            ModType::Ue4ss => {
                let Some(mod_path) = script_folder(locs, &lm.name) else {
                    continue;
                };
                copy_dir_sync(&mod_path, &crate::pjoin!(snapshot_dir, "ue4ss", &lm.name), None)?;
                entries.push(json!({ "kind": "UE4SS", "name": lm.name }));
            }
        }
    }
    let count = entries.len();
    if count == 0 {
        return Ok(0);
    }
    let manifest = json!({
        "type": "mod-version",
        "version": 1,
        "modId": receipt.mod_id,
        "fileId": receipt.file_id,
        "modVersion": receipt.version_str(),
        "savedAt": now,
        "entries": entries,
    });
    fsx::write_bytes(&np::join2(snapshot_dir, "manifest.json"), fsx::json_string(&manifest, 2).as_bytes())?;
    Ok(count)
}

/// The snapshot's manifest, read as `readFileSync(…, 'utf-8')` reads it:
/// bytes that are not UTF-8 become U+FFFD instead of failing the read.
fn read_manifest(snapshot_dir: &str) -> Result<Value> {
    fsx::read_json(np::join2(snapshot_dir, "manifest.json"))
}

/// A manifest's `modVersion` as the version is shown: JS `String(v)` of a
/// truthy text, number or boolean (`2.0` is "2", `true` is "true"); None
/// for a falsy one (`""`, `0`, `false`, null), which is not shown, and for
/// an array or object.
fn version_text(v: Option<&Value>) -> Option<String> {
    match v {
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) if lenient::truthy(v) => {
            Some(lenient::js_string(v))
        }
        _ => None,
    }
}

fn opt_int(v: Option<&Value>) -> Option<i64> {
    match v {
        None | Some(Value::Null) => None,
        Some(x) => {
            let n = lenient::js_number(x);
            n.is_finite().then(|| n.trunc() as i64)
        }
    }
}

fn kind_of(v: Option<&Value>) -> Option<ModType> {
    match v.and_then(Value::as_str) {
        Some("PAK") => Some(ModType::Pak),
        Some("UE4SS") => Some(ModType::Ue4ss),
        _ => None,
    }
}

/// Every kept snapshot: `{ modId: [info…] }`, newest first per mod, mods in
/// ascending id order (the order the TS object's integer keys came in).
pub fn list_mod_versions(retention_root: &str) -> IndexMap<String, Vec<ModVersionInfo>> {
    let mut out = IndexMap::new();
    let Some(mut mod_dirs) = digit_dirs(retention_root) else {
        return out;
    };
    mod_dirs.sort_by(|a, b| digits_value(a).total_cmp(&digits_value(b)));
    for mod_id in mod_dirs {
        let mod_dir = np::join2(retention_root, &mod_id);
        let Some(snaps) = digit_dirs(&mod_dir) else {
            continue;
        };
        let mut versions: Vec<ModVersionInfo> = Vec::new();
        for snap in snaps {
            let dir = np::join2(&mod_dir, &snap);
            let Ok(manifest) = read_manifest(&dir) else {
                continue;
            };
            if !manifest.is_object() {
                continue;
            }
            // The local mods it holds, so the UI offers it only on their
            // cards (a page can have several variants installed).
            let mods: Vec<LocalModRef> = manifest
                .get("entries")
                .and_then(Value::as_array)
                .map(|a| a.as_slice())
                .unwrap_or_default()
                .iter()
                .filter_map(|e| {
                    let kind = kind_of(e.get("kind"))?;
                    let name = e.get("name").and_then(Value::as_str).filter(|n| !n.is_empty())?;
                    Some(LocalModRef { name: name.to_string(), mod_type: kind })
                })
                .collect();
            let saved = manifest.get("savedAt").filter(|v| lenient::truthy(v)).map(lenient::js_number);
            versions.push(ModVersionInfo {
                dir,
                version: version_text(manifest.get("modVersion")),
                file_id: opt_int(manifest.get("fileId")),
                saved_at: saved.filter(|x| x.is_finite()).unwrap_or_else(|| digits_value(&snap)) as i64,
                mods,
                applies_to: None,
            });
        }
        if !versions.is_empty() {
            versions.sort_by(|a, b| b.saved_at.cmp(&a.saved_at));
            out.insert(mod_id, versions);
        }
    }
    out
}

/// Once the install that replaced a snapshot's version succeeded: note which
/// Nexus file that was. Best-effort — without the note the snapshot is
/// matched to its receipt by file names.
pub fn note_snapshot_successor(log: &Logger, snapshot_dir: &str, file_id: Option<i64>) {
    let Some(file_id) = file_id else {
        return;
    };
    let file = np::join2(snapshot_dir, "manifest.json");
    let res: Result<()> = (|| {
        let mut manifest = read_manifest(snapshot_dir)?;
        let Some(obj) = manifest.as_object_mut() else {
            return Err(Error::msg("Cannot set properties of a manifest that is not an object (setting 'supersededBy')"));
        };
        obj.insert("supersededBy".into(), json!(file_id));
        let tmp = format!("{file}.tmp");
        fsx::write_synced(&tmp, fsx::json_string(&manifest, 2).as_bytes())?;
        fsx::rename(&tmp, &file)?;
        Ok(())
    })();
    if let Err(e) = res {
        log.warn(format!("mod-versions: could not note the successor of {snapshot_dir}: {}", e.message));
    }
}

/// One file of a PAK item: its name in the paks folder, and where it is in
/// the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotFile {
    pub filename: String,
    pub src: String,
}

/// One thing a snapshot puts back: a pak (with the .ucas/.utoc saved beside
/// it) or a UE4SS mod folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotItem {
    pub kind: ModType,
    pub name: String,
    /// PAK only: the file name it goes back under (may be `.disabled`).
    pub filename: Option<String>,
    pub src: String,
    /// PAK only: every file that goes back.
    pub files: Vec<SnapshotFile>,
    /// PAK only: saved before a pak's .ucas/.utoc were kept with it (the
    /// manifest lists no `files`), so it can't say whether the pak had any.
    pub pak_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub mod_id: i64,
    pub file_id: Option<i64>,
    pub version: Option<String>,
    pub superseded_by: Option<i64>,
    pub items: Vec<SnapshotItem>,
    /// false when an entry the manifest lists could not be taken: such a
    /// snapshot is not put back — it would take the installed version out for
    /// part of an older one.
    pub complete: bool,
}

fn safe_segment<'v>(label: &str, v: Option<&'v Value>) -> Result<&'v str> {
    match v.and_then(Value::as_str) {
        Some(s) => {
            assert_safe_segment(label, s)?;
            Ok(s)
        }
        None => Err(Error::msg(format!("{label}: must be a non-empty string"))),
    }
}

fn snapshot_item(snapshot_dir: &str, entry: &Value) -> Result<SnapshotItem> {
    let kind = if entry.is_object() { kind_of(entry.get("kind")) } else { None };
    let Some(kind) = kind else {
        return Err(Error::msg("not an entry of a known kind"));
    };
    let name = safe_segment("modName", entry.get("name"))?;
    match kind {
        ModType::Pak => {
            // Everything saved with the pak goes back with it; a manifest from
            // before the .ucas/.utoc were kept names the pak alone.
            let listed = entry.get("files").and_then(Value::as_array);
            let single = [entry.get("filename").cloned().unwrap_or(Value::Null)];
            let names: &[Value] = match listed {
                Some(a) => a,
                None => &single,
            };
            let mut files = Vec::new();
            for f in names {
                let f = safe_segment("filename", Some(f))?;
                if !PAK_FILE.is_match(f) && !(listed.is_some() && is_iostore(f)) {
                    return Err(Error::msg("not a pak file name"));
                }
                if !is_pak_form_of_mod(f, name) {
                    return Err(Error::msg(format!("{f} is not a file of {name}")));
                }
                let src = crate::pjoin!(snapshot_dir, "paks", f);
                if !fsx::stat(&src)?.is_file() {
                    return Err(Error::msg("its file is not in the snapshot"));
                }
                files.push(SnapshotFile { filename: f.to_string(), src });
            }
            if files.is_empty() {
                return Err(Error::msg("it lists no file"));
            }
            let pak = files.iter().find(|f| !is_iostore(&f.filename)).unwrap_or(&files[0]).clone();
            Ok(SnapshotItem {
                kind,
                name: name.to_string(),
                filename: Some(pak.filename),
                src: pak.src,
                files,
                pak_only: listed.is_none(),
            })
        }
        ModType::Ue4ss => {
            let src = crate::pjoin!(snapshot_dir, "ue4ss", name);
            if !fsx::stat(&src)?.is_dir() {
                return Err(Error::msg("its folder is not in the snapshot"));
            }
            Ok(SnapshotItem { kind, name: name.to_string(), filename: None, src, files: vec![], pak_only: false })
        }
    }
}

/// JS `String(entry?.name || entry?.filename)` for the log.
fn entry_label(entry: &Value) -> String {
    let pick = |k: &str| entry.get(k).filter(|v| lenient::truthy(v)).map(lenient::js_string);
    pick("name").or_else(|| pick("filename")).unwrap_or_else(|| "undefined".into())
}

/// A snapshot as it can be put back: every name from the manifest checked
/// again (the folder can be edited by hand), only entries whose files are there.
pub fn read_snapshot(log: &Logger, snapshot_dir: &str) -> Result<Snapshot> {
    let manifest = read_manifest(snapshot_dir)?;
    let mut items = Vec::new();
    let mut complete = true;
    for entry in manifest.get("entries").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or_default() {
        match snapshot_item(snapshot_dir, entry) {
            Ok(item) => items.push(item),
            Err(e) => {
                complete = false;
                log.warn(format!("mod-versions: snapshot entry {} left out: {}", entry_label(entry), e.message));
            }
        }
    }
    Ok(Snapshot {
        mod_id: opt_int(manifest.get("modId")).unwrap_or(0),
        file_id: opt_int(manifest.get("fileId")),
        version: version_text(manifest.get("modVersion")),
        superseded_by: manifest.get("supersededBy").and_then(Value::as_f64).filter(|x| x.is_finite()).map(|x| x as i64),
        items,
        complete,
    })
}

/// What a rollback put back, for the receipt rewrite.
#[derive(Debug, Clone, PartialEq)]
pub struct RolledBack {
    pub mod_id: i64,
    pub file_id: Option<i64>,
    pub version: Option<String>,
    pub local_mods: Vec<LocalModRef>,
}

/// Where a rollback works. (`'c` is the commit callback's own lifetime: a
/// `&mut dyn` can't be shortened to match the borrowed paths.)
pub struct RollbackOptions<'a, 'c> {
    /// A folder on the game's drive and OUTSIDE Content/Paks (the game mounts
    /// every pak below that): the files in transit wait in a folder made here.
    pub staging_root: &'a str,
    /// The version installed now, by its receipt: every on-disk form of its
    /// paks makes way too (a load-order rename, or a new version that renamed
    /// its pak, gave them names the snapshot doesn't cover), and so do its
    /// UE4SS mod folders (1.x left one only the newer version has, and its
    /// script went on running beside the old pak).
    pub current_mods: &'a [LocalModRef],
    /// The caller's record of the change, written while the outgoing files
    /// can still go back: if it fails, the rollback is undone like any other
    /// failure, so the files and the record never disagree.
    pub commit: Option<&'c mut dyn FnMut(&RolledBack) -> Result<()>>,
}

pub(crate) fn rand_hex8() -> String {
    format!("{:08x}", rand::random::<u32>())
}

/// The list of its moves a rollback writes in its folder before the first of
/// them: `old\<i>_<name> ← <its place>` for everything that makes way, and
/// `new\<i>_<name> → <its place>` for each part of the saved version that
/// goes where nothing made way. A rollback cut off on the way (the PC going
/// off, HZMM ended) is undone by hand from it, the same way wherever it
/// stopped: everything still in `old` back to its place, what is there
/// deleted first (a folder put over another would merge with it), and the
/// place on each `→` line whose part is no longer in `new` deleted. A part
/// that goes where something made way has no line: what goes back there
/// replaces it.
pub(crate) const MOVES: &str = "moves.txt";

/// Writes [`MOVES`] (UTF-8 with a BOM, so Notepad shows any path), flushed
/// to the disk before anything moves: a PC going off must not keep the moves
/// and lose their list. Best effort, as the folder's mark is: without the
/// list the rollback goes on as it did in 1.x; only the way back by hand is
/// missing.
fn write_moves(log: &Logger, path: &str, lines: &[String]) {
    let text = format!("\u{FEFF}{}", lines.iter().map(|line| format!("{line}\r\n")).collect::<String>());
    if let Err(e) = fsx::write_synced(path, text.as_bytes()) {
        log.warn(format!("mod-versions: could not write {path}, the list of the rollback's moves: {}", Error::from(e).message));
    }
}

/// Put an archived snapshot in place of the mod's current files — all of it,
/// or nothing. The saved version is first copied whole beside the game; only
/// then is what is installed now moved out of the way (moved, not deleted)
/// and the saved version moved in, after the list of those moves ([`MOVES`])
/// is written. Anything failing on the way — a full disk, a pak the running
/// game holds, a dll it loaded — puts every moved file back and the error
/// comes back: installed version and snapshot both as they were.
pub fn restore_archived_version(
    log: &Logger,
    locs: &PakLocations,
    primary_paks_path: &str,
    snapshot_dir: &str,
    opts: RollbackOptions,
) -> Result<RolledBack> {
    let snapshot = read_snapshot(log, snapshot_dir)?;
    if snapshot.items.is_empty() {
        return Err(Error::msg("This saved version holds nothing that can be put back"));
    }
    if !snapshot.complete {
        return Err(Error::msg("This saved version is incomplete (some of its files are missing) — nothing was changed"));
    }
    if locs.ue4ss_mods_path.is_none() && snapshot.items.iter().any(|i| i.kind == ModType::Ue4ss) {
        return Err(Error::msg("UE4SS Mods folder not found"));
    }
    // A version saved before the .ucas/.utoc were kept can't say whether its
    // pak had them: taking the installed ones out could leave the old pak
    // without its containers, keeping them would pair it with the new ones.
    if snapshot
        .items
        .iter()
        .any(|i| i.pak_only && find_pak_variants(locs.paks_paths, &i.name).iter().any(|p| is_iostore(p)))
    {
        return Err(Error::msg(
            "This snapshot was saved before HZMM kept a pak's .ucas/.utoc files, so it cannot roll back this IoStore mod. Reinstall that version from Nexus instead.",
        ));
    }
    let restored = RolledBack {
        mod_id: snapshot.mod_id,
        file_id: snapshot.file_id,
        version: snapshot.version.clone(),
        local_mods: snapshot.items.iter().map(|i| LocalModRef { name: i.name.clone(), mod_type: i.kind }).collect(),
    };

    let staging = np::join2(opts.staging_root, &format!("_hzmm_rollback_{}", rand_hex8()));
    let incoming_dir = np::join2(&staging, "new");
    let outgoing_dir = np::join2(&staging, "old");
    let mut placed: Vec<String> = Vec::new();
    let mut displaced: Vec<(String, String)> = Vec::new();
    let mut commit = opts.commit;

    let run = (|| -> Result<()> {
        fsx::mkdir_p(&incoming_dir)?;
        fsx::mkdir_p(&outgoing_dir)?;
        // From here until the rollback is over, one cut off (the PC going
        // off, HZMM ended) is told about at the next launch (crate::interrupted).
        crate::interrupted::mark_in_progress(log, &staging);

        // 1. The whole saved version, copied beside the game first. Two
        // receipt names can share a file (Cool / Cool_P → Cool_P.pak): once.
        struct Incoming {
            at: String,
            dest: String,
            kind: ModType,
        }
        let mut incoming: Vec<Incoming> = Vec::new();
        let mut destinations: HashSet<String> = HashSet::new();
        for item in &snapshot.items {
            let sources: Vec<(String, String)> = match item.kind {
                ModType::Pak => {
                    item.files.iter().map(|f| (f.src.clone(), np::join2(primary_paks_path, &f.filename))).collect()
                }
                ModType::Ue4ss => {
                    vec![(item.src.clone(), np::join2(locs.ue4ss_mods_path.unwrap_or_default(), &item.name))]
                }
            };
            for (src, dest) in sources {
                if !destinations.insert(np::resolve1(&dest).to_lowercase()) {
                    continue;
                }
                let at = np::join2(&incoming_dir, &format!("{}_{}", incoming.len(), np::basename(&dest)));
                match item.kind {
                    ModType::Pak => fsx::copy(&src, &at)?,
                    ModType::Ue4ss => copy_dir_sync(&src, &at, None)?,
                }
                incoming.push(Incoming { at, dest, kind: item.kind });
            }
        }

        // 2. What is installed now makes way.
        let mut outgoing: IndexMap<String, String> = IndexMap::new();
        let mut makes_way = |file: &str| {
            outgoing.insert(np::resolve1(file).to_lowercase(), file.to_string());
        };
        let current = opts.current_mods.iter().map(|m| (m.mod_type, &m.name));
        let saved_paks = snapshot.items.iter().filter(|i| i.kind == ModType::Pak).map(|i| (i.kind, &i.name));
        for (kind, name) in current.chain(saved_paks) {
            if name.is_empty() || assert_safe_segment("modName", name).is_err() {
                continue;
            }
            match kind {
                ModType::Pak => find_pak_variants(locs.paks_paths, name).iter().for_each(|file| makes_way(file)),
                ModType::Ue4ss => script_folder(locs, name).iter().for_each(|dir| makes_way(dir)),
            }
        }
        for inc in &incoming {
            let Ok(there) = fs::metadata(&inc.dest) else {
                continue;
            };
            // Where a pak goes only a file makes way, where a mod folder goes
            // only a folder: anything else there is not this mod's to move.
            let fits = match inc.kind {
                ModType::Pak => there.is_file(),
                ModType::Ue4ss => there.is_dir(),
            };
            if !fits {
                let what = if inc.kind == ModType::Pak { "a file" } else { "a folder" };
                return Err(Error::msg(format!(
                    "{} is in the way and is not {what} — nothing was changed",
                    np::basename(&inc.dest)
                )));
            }
            makes_way(&inc.dest);
        }
        // Every move, written down before the first of them (MOVES).
        let moves_out: Vec<(String, String)> = outgoing
            .values()
            .enumerate()
            .map(|(i, from)| (from.clone(), np::join2(&outgoing_dir, &format!("{i}_{}", np::basename(from)))))
            .collect();
        let to_free_places = incoming.iter().filter(|inc| !outgoing.contains_key(&np::resolve1(&inc.dest).to_lowercase()));
        let lines: Vec<String> = moves_out
            .iter()
            .map(|(from, to)| format!("{} ← {from}", np::join2("old", &np::basename(to))))
            .chain(to_free_places.map(|inc| format!("{} → {}", np::join2("new", &np::basename(&inc.at)), inc.dest)))
            .collect();
        write_moves(log, &np::join2(&staging, MOVES), &lines);
        for (from, to) in moves_out {
            fsx::rename(&from, &to)?;
            displaced.push((from, to));
        }

        // 3. The saved version goes in.
        for inc in &incoming {
            fsx::rename(&inc.at, &inc.dest)?;
            placed.push(inc.dest.clone());
        }

        // 4. The caller's record, while everything can still go back.
        if let Some(c) = commit.as_mut() {
            c(&restored)?;
        }
        Ok(())
    })();

    if let Err(err) = run {
        let mut undone = true;
        for dest in placed.iter().rev() {
            if fsx::rm_rf(dest).is_err() {
                undone = false;
            }
        }
        for (from, to) in displaced.iter().rev() {
            if let Err(e) = fsx::rename(to, from) {
                undone = false;
                log.error(format!("mod-versions: could not put {from} back (it is at {to}): {}", Error::from(e).message));
            }
        }
        if !undone {
            // What could not go back has its only copy there: the folder
            // stays, still marked, so the next launch tells of it too.
            return Err(Error::msg(format!(
                "{} — and not every file could be put back: what is missing is in {staging}",
                err.message
            )));
        }
        // Everything went back: the folder holds nothing the player needs.
        crate::interrupted::clear_in_progress(log, &staging);
        let _ = fsx::rm_rf(&staging);
        return Err(err);
    }
    // Done: a folder that can't be removed holds only the version rolled
    // back from, no rollback cut off.
    crate::interrupted::clear_in_progress(log, &staging);
    if let Err(e) = fsx::rm_rf(&staging) {
        log.warn(format!(
            "mod-versions: could not remove {staging} (it holds the version that was rolled back from): {}",
            Error::from(e).message
        ));
    }
    Ok(restored)
}

#[cfg(test)]
#[path = "mod_versions_tests.rs"]
mod tests;
