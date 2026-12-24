//! ipc/mods-install.ts — installing mod archives and paks into the game.
//!
//! Every install moves the copy it replaces aside first and puts it back
//! when anything fails (`with_rollback`), so a failed update never leaves the
//! player with neither the old nor the new version. What the player changed
//! about that copy goes over to the new one: its settings files
//! (`PlayersSettings`) and the name it wins a conflict under (`PakNames`).

use crate::archive::{self, finally_rm, ArchiveAnalysis, ArchiveFormat, ArchiveType, Ue4ssModDir};
use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::interrupted;
use crate::logger::Logger;
use crate::mod_versions::MOVES;
use crate::mods_config::{is_config_file_name, resolve_mod_config_path};
use crate::mods_order::{
    is_pak_form_of_mod, migrate_pak_filename_stores, pak_filename_on_disk, rename_pak_everywhere, strip_order_prefix, PakLocations,
    ORDER_PREFIX_RE,
};
use crate::mods_registry::{read_ue4ss_enabled_names, sync_ue4ss_mod_registry};
use crate::mods_scan;
use crate::mods_update_state::{read_configs, write_config, SavedConfigs};
use crate::node_path as np;
use crate::pak::is_base_game_pak;
use crate::path_safety::assert_safe_segment;
use crate::readme::{normalize_readme_bytes, MAX_README_CHARS};
use crate::steam;
use crate::types::{InstalledArchive, LocalModRef, ModType, Ue4ssMissing};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

const NEED_UE4SS: &str = "UE4SS Mods folder not found. Please install UE4SS first.";
/// Nothing in the archive HZMM knows how to install (errorArchiveNoMod).
pub const ARCHIVE_NO_MOD: &str = "ARCHIVE_NO_MOD";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    Pak,
    Ue4ss,
}

/// A file or folder moved aside, and (from rotation) for which mod.
#[derive(Debug, Clone)]
pub struct MovedFile {
    pub from: String,
    pub to: String,
    pub kind: Option<MoveKind>,
    pub mod_name: Option<String>,
}

static PAK_FILE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|ucas|utoc)$").unwrap());

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

/// Copy a folder; `skip_file` leaves out files by name, at any depth.
pub fn copy_dir_sync(src: &str, dest: &str, skip_file: Option<&dyn Fn(&str) -> bool>) -> Result<()> {
    fsx::mkdir_p(dest)?;
    for entry in fsx::read_dir_names(src)? {
        let from = np::join2(src, &entry);
        let to = np::join2(dest, &entry);
        if fsx::stat(&from)?.is_dir() {
            copy_dir_sync(&from, &to, skip_file)?;
        } else if !skip_file.is_some_and(|f| f(&entry)) {
            fsx::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Copy into `to` every file of `from` that `to` lacks.
fn copy_missing_into(from: &str, to: &str) -> Result<()> {
    fsx::mkdir_p(to)?;
    for entry in fsx::read_dir_names(from)? {
        let src = np::join2(from, &entry);
        let dest = np::join2(to, &entry);
        if fsx::stat(&src)?.is_dir() {
            copy_missing_into(&src, &dest)?;
        } else if !exists(&dest) {
            fsx::copy(&src, &dest)?;
        }
    }
    Ok(())
}

/// A rename, or across drives (EXDEV) a copy and a delete that ends like
/// one: `src` is at `dest`, or it fails with `src` as it was and nothing at
/// `dest`. A folder that was copied whole and then would not go (a dll the
/// running game has loaded) is put back together from the copy; when even
/// that fails the whole copy stays and the error says where (copy_kept_at).
///
/// `leave_source`: for moving a backup home — once the copy is whole the
/// files are home, and a source that won't go is only a leftover.
pub fn move_across_volume(log: &Logger, src: &str, dest: &str, leave_source: bool) -> Result<()> {
    match fsx::rename(src, dest) {
        Ok(()) => return Ok(()),
        Err(e) => {
            let err = Error::from(e);
            if !err.is_code("EXDEV") {
                return Err(err);
            }
        }
    }
    let is_dir = fsx::stat(src)?.is_dir();
    let copied = if is_dir { copy_dir_sync(src, dest, None) } else { fsx::copy(src, dest).map_err(Error::from) };
    if let Err(err) = copied {
        // A partial copy (disk full) is not a backup of anything.
        let _ = fsx::rm_rf(dest);
        return Err(err);
    }
    let removed = if is_dir { fsx::rm_rf(src) } else { fsx::unlink(src) };
    let Err(e) = removed else {
        return Ok(());
    };
    let mut err = Error::from(e);
    if leave_source {
        log.warn(format!("Moved {src} to {dest}, but the source could not be removed: {}", err.message));
        return Ok(());
    }
    let back = (|| -> Result<()> {
        if is_dir {
            copy_missing_into(dest, src)?;
        }
        fsx::rm_rf(dest)?;
        Ok(())
    })();
    if let Err(back_err) = back {
        err.extra_mut().copy_kept_at = Some(dest.to_string());
        log.error(format!(
            "Could not put {src} back together after a failed move (a whole copy is at {dest}): {}",
            back_err.message
        ));
    }
    Err(err)
}

/// _hzmm_link.json is HZMM's own record of a hybrid's paks, so one shipped
/// inside an archive is never kept.
const LINK_FILE: &str = "_hzmm_link.json";

/// Whether a file written under this name is the link file, as Windows reads
/// names.
fn is_link_file(name: &str) -> bool {
    let name = name.split(':').next().unwrap_or(name);
    name.trim_end_matches(['.', ' ']).to_lowercase() == LINK_FILE
}

/// Copy the archive's UE4SS mod folders from the extract into the Mods
/// folder; a mod at the archive root leaves its paks out. A folder missing
/// from the extract fails: its live copy was already rotated aside.
fn copy_ue4ss_mod_dirs(temp_dir: &str, dirs: &[Ue4ssModDir], mods_path: &str) -> Result<usize> {
    for d in dirs {
        let src = if d.dir.is_empty() { temp_dir.to_string() } else { np::join2(temp_dir, &d.dir) };
        if !exists(&src) {
            return Err(Error::msg(format!("UE4SS mod folder \"{}\" missing from the extracted archive", d.name)));
        }
        let at_root = d.dir.is_empty();
        let skip = move |f: &str| is_link_file(f) || (at_root && PAK_FILE_RE.is_match(f));
        copy_dir_sync(&src, &np::join2(mods_path, &d.name), Some(&skip))?;
    }
    Ok(dirs.len())
}

/// Same-basename paks from different archive folders land as 'Cool_P (2).pak';
/// those copies belong to the mod as well.
static COLLISION_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i) \([0-9]+\)(\.(?:pak|ucas|utoc)(?:\.disabled)?)$").unwrap());

fn is_pak_file_of_mod(filename: &str, mod_name: &str) -> bool {
    is_pak_form_of_mod(filename, mod_name) || is_pak_form_of_mod(&COLLISION_SUFFIX_RE.replace(filename, "${1}"), mod_name)
}

/// Per-install state: whether the Mods folder had to be recreated.
#[derive(Default)]
struct Run {
    mods_folder_recreated: Cell<bool>,
}

/// UE4SS installed but its Mods folder gone: recreate it where that UE4SS
/// reads mods. None = no UE4SS at all.
fn ensure_ue4ss_mods_path(log: &Logger, run: &Run, game_path: &str) -> Result<Option<String>> {
    if let Some(p) = steam::ue4ss_mods_path(game_path) {
        return Ok(Some(p));
    }
    let Some(core_dir) = steam::ue4ss_core_dir(game_path) else {
        return Ok(None);
    };
    let mods = np::join2(&core_dir, "Mods");
    fsx::mkdir_p(&mods)?;
    // Repair (a reinstall) is offered in today's layout only.
    if np::basename(&core_dir).to_lowercase() == "ue4ss" {
        run.mods_folder_recreated.set(true);
    }
    log.warn(format!("UE4SS Mods folder was missing — recreated: {mods}"));
    Ok(Some(mods))
}

/// An archive entry's path under `root`; None for names that would leave it.
fn entry_path(root: &str, entry: &str) -> Option<String> {
    let canon = archive::canon_entry(entry);
    let parts: Vec<&str> = canon.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    let mut all = vec![root];
    all.extend(parts);
    Some(np::join(&all))
}

/// Delete a bundled UE4SS's files from an extracted tree (files only: a
/// folder in that list may also hold the mod). A file that can't be deleted
/// fails the install.
fn prune_bundled_ue4ss(root: &str, entries: &[String]) -> Result<()> {
    for entry in entries {
        let Some(file) = entry_path(root, entry) else {
            continue;
        };
        let is_file = match fsx::lstat(&file) {
            Ok(m) => m.is_file(),
            Err(e) => {
                let err = Error::from(e);
                if err.is_code("ENOENT") {
                    continue;
                }
                return Err(err);
            }
        };
        if is_file {
            fsx::rm_rf_retry(&file, 5, 100)?;
        }
    }
    Ok(())
}

/// Drop any link file among the files an archive put under `root`.
fn remove_shipped_links(root: &str, entry_names: &[String]) -> Result<()> {
    for entry in entry_names {
        if entry.ends_with('/') || !is_link_file(&np::posix_basename(entry)) {
            continue;
        }
        let Some(file) = entry_path(root, entry).map(|f| np::join2(&np::dirname(&f), LINK_FILE)) else {
            continue;
        };
        let is_file = match fsx::lstat(&file) {
            Ok(m) => m.is_file(),
            Err(_) => continue,
        };
        if is_file {
            fsx::rm_rf(&file)?;
        }
    }
    Ok(())
}

/// The child folder of `dir` named `name` (any case).
fn child_dir_ci(dir: &str, name: &str) -> Option<String> {
    let entries = fsx::read_dir_names(dir).ok()?;
    let hit = entries.into_iter().find(|e| e.to_lowercase() == name)?;
    let full = np::join2(dir, &hit);
    fsx::lstat(&full).ok().filter(|m| m.is_dir()).map(|_| full)
}

/// The UE4SS Mods folders of an extracted game-layout tree.
fn find_pack_mods_dirs(root: &str) -> Vec<String> {
    let mut win64 = Some(root.to_string());
    for seg in ["humanitz", "binaries", "win64"] {
        win64 = win64.and_then(|w| child_dir_ci(&w, seg));
    }
    let Some(win64) = win64 else {
        return Vec::new();
    };
    let ue4ss = child_dir_ci(&win64, "ue4ss");
    [ue4ss.and_then(|u| child_dir_ci(&u, "mods")), child_dir_ci(&win64, "mods")].into_iter().flatten().collect()
}

fn resolved_key(p: &str) -> String {
    np::resolve1(p).to_lowercase()
}

/// Whether `dir` holds a file other than those in `skip_files`.
fn holds_a_file(dir: &str, skip_files: &HashSet<String>) -> Result<bool> {
    for e in fsx::read_dir_names(dir)? {
        let full = np::join2(dir, &e);
        let st = fsx::lstat(&full)?;
        if (st.is_file() && !skip_files.contains(&resolved_key(&full))) || (st.is_dir() && holds_a_file(&full, skip_files)?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The mod folders in a pack's Mods folder: every subfolder that still holds
/// a file of its own.
fn list_pack_mod_folders(mods_dir: &str, skip_files: &HashSet<String>) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for name in fsx::read_dir_names(mods_dir)? {
        let path = np::join2(mods_dir, &name);
        if fsx::lstat(&path)?.is_dir() && holds_a_file(&path, skip_files)? {
            out.push((name, path));
        }
    }
    Ok(out)
}

/// Copy an extracted tree in file by file, leaving out `skip_dirs` and
/// `skip_files` (resolved, lowercased). `keep_empty_dirs` makes every folder
/// it enters — a mod may ship an empty one it writes into later.
fn copy_tree_into(
    src: &str,
    dest: &str,
    skip_dirs: &HashSet<String>,
    skip_files: &HashSet<String>,
    keep_empty_dirs: bool,
) -> Result<()> {
    if keep_empty_dirs {
        fsx::mkdir_p(dest)?;
    }
    for entry in fsx::read_dir_names(src)? {
        let from = np::join2(src, &entry);
        let key = resolved_key(&from);
        let st = fsx::lstat(&from)?;
        if st.is_dir() {
            if !skip_dirs.contains(&key) {
                copy_tree_into(&from, &np::join2(dest, &entry), skip_dirs, skip_files, keep_empty_dirs)?;
            }
        } else if st.is_file() && !skip_files.contains(&key) {
            fsx::mkdir_p(dest)?;
            fsx::copy(&from, &np::join2(dest, &entry))?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum Extractor {
    Zip,
    Rar,
    SevenZ,
}

impl Extractor {
    fn for_format(f: ArchiveFormat) -> Option<Extractor> {
        match f {
            ArchiveFormat::Zip => Some(Extractor::Zip),
            ArchiveFormat::Rar => Some(Extractor::Rar),
            ArchiveFormat::SevenZ => Some(Extractor::SevenZ),
            ArchiveFormat::Unknown => None,
        }
    }

    fn run(self, core: &Core, file: &str, dest: Option<&str>) -> Result<ArchiveAnalysis> {
        match self {
            Extractor::Zip => archive::extract_zip(file, dest),
            Extractor::Rar => archive::extract_rar(file, dest),
            Extractor::SevenZ => archive::extract_7z(core, file, dest),
        }
    }
}

fn format_name(f: ArchiveFormat) -> &'static str {
    match f {
        ArchiveFormat::Zip => "zip",
        ArchiveFormat::Rar => "rar",
        ArchiveFormat::SevenZ => "7z",
        ArchiveFormat::Unknown => "unknown",
    }
}

/// Install an archive meant for the game folder through a temp folder, with
/// UE4SS installed: the player's UE4SS stays as it is. A bundled UE4SS is
/// dropped; the pack's UE4SS mods go to the Mods folder the player's UE4SS
/// reads, whatever layout the pack was built for; everything else lands
/// where the pack's layout puts it.
fn install_archive_staged(
    core: &Core,
    run: &Run,
    ex: Extractor,
    file_path: &str,
    game_path: &str,
    bundled: &[String],
    entry_names: &[String],
) -> Result<()> {
    let temp = np::join2(game_path, "_hzmm_install_temp");
    let r = (|| -> Result<()> {
        // Stale leftovers from a crashed install would otherwise land in the game.
        fsx::rm_rf(&temp)?;
        ex.run(core, file_path, Some(&temp))?;
        prune_bundled_ue4ss(&temp, bundled)?;
        remove_shipped_links(&temp, entry_names)?;
        // Bundled files are kept out of every copy below, should one outlive the prune.
        let bundled_files: HashSet<String> =
            bundled.iter().filter_map(|e| entry_path(&temp, e)).map(|p| resolved_key(&p)).collect();
        let pack_mods_dirs = find_pack_mods_dirs(&temp);
        // A pack carrying a mod for both layouts: the player's layout's copy wins.
        let player_flat = np::basename(&steam::ue4ss_core_dir(game_path).unwrap_or_default()).to_lowercase() != "ue4ss";
        let matches_player = |dir: &str| (np::basename(&np::dirname(dir)).to_lowercase() == "ue4ss") != player_flat;
        let mut ordered = pack_mods_dirs.clone();
        ordered.sort_by_key(|d| matches_player(d));
        let mut mod_folders: IndexMap<String, (String, String)> = IndexMap::new();
        for dir in &ordered {
            for (name, path) in list_pack_mod_folders(dir, &bundled_files)? {
                mod_folders.insert(name.to_lowercase(), (name, path));
            }
        }
        if !mod_folders.is_empty() {
            let mods_path = ensure_ue4ss_mods_path(&core.log, run, game_path)?.ok_or_else(|| Error::msg(NEED_UE4SS))?;
            for (name, path) in mod_folders.values() {
                copy_tree_into(path, &np::join2(&mods_path, name), &HashSet::new(), &bundled_files, true)?;
            }
        }
        let skip_dirs: HashSet<String> = pack_mods_dirs.iter().map(|d| resolved_key(d)).collect();
        copy_tree_into(&temp, game_path, &skip_dirs, &bundled_files, false)
    })();
    finally_rm(r, &temp)
}

/// Adds `<item> ← <its place>` to the list (mod_versions::MOVES) in an
/// install's backup folder, on the disk before the item moves there: how the
/// player puts what an install cut off had moved aside back by hand. Best
/// effort, as the list of a rollback is.
fn note_move(log: &Logger, backup_root: &str, item: &str, place: &str) {
    let path = np::join2(backup_root, MOVES);
    let noted = (|| -> io::Result<()> {
        let mut list = fsx::open_write(&path, true)?;
        let bom = if list.metadata()?.len() == 0 { "\u{FEFF}" } else { "" };
        list.write_all(format!("{bom}{item} ← {place}\r\n").as_bytes())?;
        list.sync_all()
    })();
    if let Err(e) = noted {
        log.warn(format!("Could not note in {path} where {item} was: {}", Error::from(e).message));
    }
}

/// Move one file or folder of a mod into the backup folder as `item`.
fn move_aside(
    log: &Logger,
    from: String,
    backup_root: &str,
    item: &str,
    (kind, mod_name): (MoveKind, &str),
    moved: &mut Vec<MovedFile>,
) -> Result<()> {
    note_move(log, backup_root, item, &from);
    let to = np::join2(backup_root, item);
    move_across_volume(log, &from, &to, false)?;
    moved.push(MovedFile { from, to, kind: Some(kind), mod_name: Some(mod_name.to_string()) });
    Ok(())
}

/// Move (not delete) the mods' files into a backup folder. Each move is
/// recorded in `moved` as soon as it succeeded, so a failure partway still
/// leaves the moved entries for the rollback to restore.
pub fn rotate_mods_to_backup(
    core: &Core,
    game_path: &str,
    mods: &[LocalModRef],
    backup_root: &str,
    moved: &mut Vec<MovedFile>,
) -> Result<()> {
    let all_paks_paths = steam::all_paks_paths(game_path);
    let ue4ss_mods_path = steam::ue4ss_mods_path(game_path);
    let mut counter = 0usize;
    let mut next = || {
        counter += 1;
        counter - 1
    };
    for m in mods {
        // Defense in depth: the name reaches a destructive move.
        if assert_safe_segment("modName", &m.name).is_err() {
            core.log.warn(format!("Skipping mod with unsafe name during rollback rotation: {}", m.name));
            continue;
        }
        match m.mod_type {
            ModType::Pak => {
                // Prefix-aware: the outgoing file may carry a load-order prefix.
                for pp in &all_paks_paths {
                    let Ok(names) = fsx::read_dir_names(pp) else {
                        continue;
                    };
                    for f in names {
                        // The game's own paks stay where they are.
                        if !is_pak_file_of_mod(&f, &m.name) || is_base_game_pak(&f, pp) {
                            continue;
                        }
                        let item = format!("{}_{f}", next());
                        move_aside(&core.log, np::join2(pp, &f), backup_root, &item, (MoveKind::Pak, &m.name), moved)?;
                    }
                }
            }
            ModType::Ue4ss => {
                let Some(mods_path) = &ue4ss_mods_path else {
                    continue;
                };
                let mod_dir = np::join2(mods_path, &m.name);
                if exists(&mod_dir) {
                    let item = format!("{}_ue4ss_{}", next(), m.name);
                    move_aside(&core.log, mod_dir, backup_root, &item, (MoveKind::Ue4ss, &m.name), moved)?;
                }
            }
        }
    }
    Ok(())
}

/// Remove (partial) files a failed extract wrote for the archive's paks,
/// leaving the paths the restore owns.
fn remove_landed_pak_partials(game_path: &str, mods: &[LocalModRef], moved: &[MovedFile]) {
    let moved_from: HashSet<String> = moved.iter().map(|m| m.from.to_lowercase()).collect();
    let pak_mods: Vec<&LocalModRef> = mods
        .iter()
        .filter(|m| m.mod_type == ModType::Pak && assert_safe_segment("modName", &m.name).is_ok())
        .collect();
    if pak_mods.is_empty() {
        return;
    }
    for pp in steam::all_paks_paths(game_path) {
        let Ok(names) = fsx::read_dir_names(&pp) else {
            continue;
        };
        for f in names {
            if !pak_mods.iter().any(|m| is_pak_file_of_mod(&f, &m.name)) || is_base_game_pak(&f, &pp) {
                continue;
            }
            let fp = np::join2(&pp, &f);
            if moved_from.contains(&fp.to_lowercase()) {
                continue;
            }
            let _ = fsx::unlink(&fp);
        }
    }
}

/// Every place a UE4SS mod folder of these names could sit that exists now.
fn existing_ue4ss_mod_dirs(game_path: &str, mods: &[LocalModRef]) -> HashSet<String> {
    let win64 = crate::pjoin!(game_path, "HumanitZ", "Binaries", "Win64");
    let mut roots: Vec<String> = Vec::new();
    if let Some(p) = steam::ue4ss_mods_path(game_path) {
        roots.push(p);
    }
    roots.push(crate::pjoin!(win64, "ue4ss", "Mods"));
    roots.push(np::join2(&win64, "Mods"));
    roots.push(crate::pjoin!(game_path, "ue4ss", "Mods"));
    roots.push(np::join2(game_path, "Mods"));
    let mut found = HashSet::new();
    for m in mods {
        if m.mod_type != ModType::Ue4ss || assert_safe_segment("modName", &m.name).is_err() {
            continue;
        }
        for root in &roots {
            let dir = np::join2(root, &m.name);
            if exists(&dir) {
                found.insert(resolved_key(&dir));
            }
        }
    }
    found
}

#[derive(Debug, Clone)]
pub struct Landing {
    pub mod_name: String,
    pub dest: String,
}

/// What an install writes, as far as its rollback needs to know.
#[derive(Debug, Clone, Default)]
pub struct InstallPlan {
    /// Each pak-family file the archive puts down, where it lands, and its mod.
    pub landings: Vec<Landing>,
    /// The UE4SS mod folders a game-layout archive extracted whole writes into.
    pub ue4ss_dests: Vec<Landing>,
}

static P_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_P$").unwrap());

/// The mod a pak-family file belongs to, as the archive analysis names it.
fn pak_mod_name(file: &str) -> String {
    let base = np::basename(file);
    let no_ext = PAK_FILE_RE.replace(&base, "");
    P_SUFFIX.replace(&no_ext, "").into_owned()
}

/// Whether the engine mounts a file there: anywhere under Content/Paks.
fn is_mounted_pak(game_path: &str, file: &str) -> bool {
    let f = resolved_key(file);
    [crate::pjoin!(game_path, "HumanitZ", "Content", "Paks"), crate::pjoin!(game_path, "Content", "Paks")]
        .iter()
        .any(|root| f.starts_with(&format!("{}{}", resolved_key(root), np::SEP)))
}

static PACK_MOD_DIR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(HumanitZ/Binaries/Win64/(?:ue4ss/)?Mods)/([^/]+)/").unwrap());

/// The UE4SS mod folders a game-layout archive extracted as a whole writes into.
fn pack_ue4ss_dests(game_path: &str, entry_names: &[String], mods: &[LocalModRef]) -> Vec<Landing> {
    let mut out: IndexMap<String, Landing> = IndexMap::new();
    for m in mods {
        if m.mod_type != ModType::Ue4ss || assert_safe_segment("modName", &m.name).is_err() {
            continue;
        }
        for n in entry_names {
            let canon = archive::canon_entry(n);
            let Some(c) = PACK_MOD_DIR_RE.captures(&canon) else {
                continue;
            };
            if c[2].to_lowercase() != m.name.to_lowercase() {
                continue;
            }
            if let Some(dest) = entry_path(game_path, &format!("{}/{}", &c[1], &c[2])) {
                out.insert(resolved_key(&dest), Landing { mod_name: m.name.clone(), dest });
            }
        }
    }
    out.into_values().collect()
}

/// Move aside what the install will write over that rotation by name doesn't
/// see; recorded like the rest, so a failure puts them back.
fn rotate_plan_destinations(log: &Logger, plan: &InstallPlan, backup_root: &str, moved: &mut Vec<MovedFile>) -> Result<()> {
    let mut counter = 0usize;
    let mut stash = |from: &str, kind: MoveKind, mod_name: &str, moved: &mut Vec<MovedFile>| -> Result<()> {
        if !exists(from) {
            return Ok(());
        }
        let label = if kind == MoveKind::Pak { "pak" } else { "ue4ss" };
        let item = format!("plan{counter}_{label}_{}", np::basename(from));
        counter += 1;
        move_aside(log, from.to_string(), backup_root, &item, (kind, mod_name), moved)
    };
    for l in &plan.landings {
        stash(&l.dest, MoveKind::Pak, &l.mod_name, moved)?;
    }
    for d in &plan.ue4ss_dests {
        stash(&d.dest, MoveKind::Ue4ss, &d.mod_name, moved)?;
    }
    Ok(())
}

/// Remove what a failed install created from nothing; what existed before
/// (`before`) is the player's and stays.
fn remove_landed_partials(
    game_path: &str,
    mods: &[LocalModRef],
    moved: &[MovedFile],
    before: &HashSet<String>,
    plan: &InstallPlan,
) {
    let moved_from: HashSet<String> = moved.iter().map(|m| resolved_key(&m.from)).collect();
    let is_new = |p: &str| {
        let k = resolved_key(p);
        !moved_from.contains(&k) && !before.contains(&k)
    };
    let mut dirs: Vec<String> = plan.ue4ss_dests.iter().map(|d| d.dest.clone()).collect();
    if let Some(mods_path) = steam::ue4ss_mods_path(game_path) {
        for m in mods {
            if m.mod_type != ModType::Ue4ss || assert_safe_segment("modName", &m.name).is_err() {
                continue;
            }
            dirs.push(np::join2(&mods_path, &m.name));
        }
    }
    for dir in dirs {
        if is_new(&dir) {
            let _ = fsx::rm_rf(&dir);
        }
    }
    // A landing is a file: a folder found there is left as it is.
    for l in &plan.landings {
        if is_new(&l.dest) {
            let _ = fsx::rm(&l.dest);
        }
    }
}

/// What existed before the install, of everything remove_landed_partials may remove.
fn existing_before_install(game_path: &str, mods: &[LocalModRef], plan: &InstallPlan) -> HashSet<String> {
    let mut found = existing_ue4ss_mod_dirs(game_path, mods);
    for p in plan.ue4ss_dests.iter().chain(plan.landings.iter()).map(|x| &x.dest) {
        if exists(p) {
            found.insert(resolved_key(p));
        }
    }
    found
}

static PAK_OR_DISABLED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak(\.disabled)?$").unwrap());

/// The mods whose working copy was moved aside but whose replacement is not
/// where the game loads it.
fn find_missing_replacements(game_path: &str, mods: &[LocalModRef], moved: &[MovedFile], plan: &InstallPlan) -> Vec<String> {
    let rotated = |kind: MoveKind| -> HashSet<String> {
        moved
            .iter()
            .filter(|m| m.kind == Some(kind))
            .filter_map(|m| m.mod_name.as_ref())
            .filter(|n| !n.is_empty())
            .map(|n| n.to_lowercase())
            .collect()
    };
    let rotated_paks = rotated(MoveKind::Pak);
    let rotated_ue4ss = rotated(MoveKind::Ue4ss);
    let ue4ss_mods_path = steam::ue4ss_mods_path(game_path);
    let mut missing: IndexSet<String> = IndexSet::new();
    for m in mods {
        let key = m.name.to_lowercase();
        if m.mod_type == ModType::Pak && rotated_paks.contains(&key) {
            let mine: Vec<&Landing> = plan.landings.iter().filter(|l| l.mod_name.to_lowercase() == key).collect();
            let landed = if !mine.is_empty() {
                mine.iter().all(|l| exists(&l.dest) && is_mounted_pak(game_path, &l.dest))
            } else {
                steam::all_paks_paths(game_path).iter().any(|pp| {
                    fsx::read_dir_names(pp)
                        .unwrap_or_default()
                        .iter()
                        .any(|f| PAK_OR_DISABLED_RE.is_match(f) && is_pak_form_of_mod(f, &m.name))
                })
            };
            if !landed {
                missing.insert(m.name.clone());
            }
        } else if m.mod_type == ModType::Ue4ss && rotated_ue4ss.contains(&key) {
            let ok = ue4ss_mods_path
                .as_ref()
                .map(|p| np::join2(p, &m.name))
                .is_some_and(|dir| exists(&dir) && mods_scan::is_ue4ss_mod(&dir));
            if !ok {
                missing.insert(m.name.clone());
            }
        }
    }
    missing.into_iter().collect()
}

/// Put backed-up originals back (removing partial leftovers first). Returns
/// the entries that failed to restore: their only copy is still in the backup.
fn restore_from_backup(log: &Logger, moved: &[MovedFile]) -> Vec<MovedFile> {
    let mut failed = Vec::new();
    for m in moved {
        let r = (|| -> Result<()> {
            if exists(&m.from) {
                if fsx::stat(&m.from)?.is_dir() {
                    fsx::rm_rf(&m.from)?;
                } else {
                    fsx::unlink(&m.from)?;
                }
            }
            move_across_volume(log, &m.to, &m.from, true)
        })();
        if let Err(e) = r {
            log.error(format!("Rollback failed for {}: {}", m.from, e.message));
            failed.push(MovedFile { from: m.from.clone(), to: m.to.clone(), kind: None, mod_name: None });
        }
    }
    failed
}

/// Run `work` with all of `mods`' files moved aside. Success drops the
/// backup; a failure (or a replacement that did not land where the game
/// loads it: INSTALL_INCOMPLETE) restores the originals and fails.
///
/// The backup folder is marked as a change under way (crate::interrupted)
/// until the install is done, or has failed with every original back. One
/// cut off by the end of HZMM, or kept because an original could not go
/// back, stays marked: the next launch tells the player where those files
/// are.
pub fn with_rollback<T>(
    core: &Core,
    game_path: &str,
    mods: &[LocalModRef],
    plan: &InstallPlan,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if mods.is_empty() {
        return work();
    }
    let backup_root = crate::pjoin!(
        core.config_dir_str(),
        "install-rollback",
        format!("{}-{}", fsx::now_ms(), fsx::rand_base36(6))
    );
    fsx::mkdir_p(&backup_root)?;
    interrupted::mark_in_progress(&core.log, &backup_root);
    let mut moved: Vec<MovedFile> = Vec::new();
    let before = existing_before_install(game_path, mods, plan);
    // Partial cleanup is only safe once rotation completed: before that, a file
    // at a landed name may be the original a failed rotation left in place.
    let mut rotated = false;
    let attempt = (|| -> Result<T> {
        rotate_mods_to_backup(core, game_path, mods, &backup_root, &mut moved)?;
        rotate_plan_destinations(&core.log, plan, &backup_root, &mut moved)?;
        rotated = true;
        let result = work()?;
        let missing = find_missing_replacements(game_path, mods, &moved, plan);
        if !missing.is_empty() {
            return Err(Error::msg(format!("INSTALL_INCOMPLETE: {}", missing.join(", "))));
        }
        Ok(result)
    })();
    match attempt {
        Ok(result) => {
            // The install has landed: a backup that can't be deleted must not
            // turn it into a rollback, nor be told about as an install that
            // was cut off. cleanup_stale_rollback sweeps it later.
            interrupted::clear_in_progress(&core.log, &backup_root);
            if let Err(e) = fsx::rm_rf_retry(&backup_root, 3, 100) {
                core.log.warn(format!("Could not remove install backup {backup_root}: {}", Error::from(e).message));
            }
            Ok(result)
        }
        Err(mut err) => {
            if rotated {
                remove_landed_pak_partials(game_path, mods, &moved);
                remove_landed_partials(game_path, mods, &moved, &before, plan);
            }
            let failed = restore_from_backup(&core.log, &moved);
            let stranded = err.extra.as_ref().is_some_and(|x| x.copy_kept_at.is_some());
            if failed.is_empty() && !stranded {
                // Every original is back: the folder holds nothing the player needs.
                interrupted::clear_in_progress(&core.log, &backup_root);
                let _ = fsx::rm_rf(&backup_root);
            } else {
                // The folder holds the only copy of what could not go back,
                // and the error the player sees does not say where (an EBUSY
                // one is reworded whole): it stays marked, so the next launch
                // tells them.
                err.extra_mut().backup_retained = Some(backup_root.clone());
                core.log.error(format!("Install rollback incomplete — originals preserved at {backup_root}"));
            }
            Err(err)
        }
    }
}

/// On startup: log leftover install-rollback folders (they may hold a mod's
/// only copy) and sweep those older than a week.
pub fn cleanup_stale_rollback(core: &Core) {
    let root = np::join2(&core.config_dir_str(), "install-rollback");
    let r = (|| -> Result<()> {
        if !exists(&root) {
            return Ok(());
        }
        const WEEK_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;
        for name in fsx::read_dir_names(&root)? {
            let dir = np::join2(&root, &name);
            let Ok(meta) = fs::metadata(&dir) else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let age = fsx::now_ms() as f64 - fsx::mtime_ms(&dir).unwrap_or(0.0);
            if age > WEEK_MS {
                let _ = fsx::rm_rf(&dir);
                core.log.info(format!("Swept abandoned install-rollback dir (>7d): {dir}"));
            } else {
                core.log.warn(format!("Leftover install-rollback dir may hold recoverable mod files: {dir}"));
            }
        }
        Ok(())
    })();
    if let Err(e) = r {
        core.log.warn(format!("Failed to scan install-rollback: {}", e.message));
    }
}

/// A loose pak and what belongs to it: an IoStore mod is a .pak, a .ucas and
/// a .utoc of one name, and the game loads nothing from the first alone.
pub(crate) fn pak_parts(pak: &str) -> Vec<String> {
    let stem = &pak[..pak.len() - np::extname(pak).len()];
    let containers = [".ucas", ".utoc"].map(|ext| format!("{stem}{ext}"));
    std::iter::once(pak.to_string()).chain(containers.into_iter().filter(|p| exists(p))).collect()
}

/// The files a player picked or dropped, with the .ucas / .utoc files among
/// them given as the pak beside them, which brings them along.
pub fn whole_paks(paths: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for path in paths {
        let ext = np::extname(&path);
        let pak = matches!(ext.to_lowercase().as_str(), ".ucas" | ".utoc").then(|| format!("{}.pak", &path[..path.len() - ext.len()]));
        let path = pak.filter(|p| exists(p)).unwrap_or(path);
        if !out.iter().any(|p| p.to_lowercase() == path.to_lowercase()) {
            out.push(path);
        }
    }
    out
}

/// Install archives / paks. Paths must be absolute .zip/.rar/.7z/.pak; the
/// write phase holds the mod write lock.
pub fn install_mods(core: &Core, file_paths: &[String]) -> Result<Vec<InstalledArchive>> {
    if file_paths.is_empty() {
        return Err(Error::msg("No files provided to install"));
    }
    for fp in file_paths {
        if !np::is_absolute(fp) {
            return Err(Error::msg(format!("Invalid file path: {fp}")));
        }
        let ext = np::extname(fp).to_lowercase();
        if !matches!(ext.as_str(), ".zip" | ".rar" | ".7z" | ".pak") {
            return Err(Error::msg(format!("Unsupported file type: {}", np::basename(fp))));
        }
    }
    core.with_mod_write(|| install_mods_locked(core, file_paths))
}

fn install_mods_locked(core: &Core, file_paths: &[String]) -> Result<Vec<InstalledArchive>> {
    let game_path = core.game_path().ok_or_else(|| Error::msg("Game path not set"))?;
    // None when the folder set as the game's is not a HumanitZ install.
    let paks_path = steam::paks_path(&game_path).ok_or_else(|| Error::msg("GAME_FOLDER_INVALID"))?;
    let run = Run::default();
    let mut installed: Vec<InstalledArchive> = Vec::new();
    let mut thrown: Option<Error> = None;
    let mut current_file = String::new();
    let mut current_type = String::new();
    for fp in file_paths {
        current_file = np::basename(fp);
        match install_one(core, &run, &game_path, &paks_path, fp, &mut current_type) {
            Ok(a) => installed.push(a),
            Err(e) => {
                thrown = Some(e);
                break;
            }
        }
    }
    if let Some(err) = &thrown {
        // The player only sees a toast; a problem report's log needs the file.
        let typ = if current_type.is_empty() { String::new() } else { format!(" (type: {current_type})") };
        core.log.warn(format!("Mod install failed: {current_file}{typ}: {}", err.message));
    }
    // Always refresh and notify, even on partial failure.
    mods_scan::invalidate_cache(core);
    core.emit(CoreEvent::ModsUpdated);
    if run.mods_folder_recreated.get() {
        core.emit(CoreEvent::Ue4ssNeedsRepair { missing: Ue4ssMissing::Mods });
    }
    if let Some(mut err) = thrown {
        err.extra_mut().installed = Some(installed);
        return Err(err);
    }
    Ok(installed)
}

static PAK_NAME_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|pak\.disabled)$").unwrap());

/// How far apart the files of one install may be dated.
const ONE_INSTALL: Duration = Duration::from_secs(5);

/// The settings the player has in the script mods an archive replaces, kept
/// to go over the new version's.
///
/// Only files that did not come with the installed version: an untouched
/// settings file is the new version's to bring, with the options it added.
/// Everything HZMM installs is dated the moment of the install, so a file
/// dated otherwise than the mod's code was edited since, saved by the mod,
/// or put there by the player. (A mod copied in by hand has its author's
/// dates: more is kept than the player changed, never less.)
struct PlayersSettings(Vec<(String, SavedConfigs)>);

impl PlayersSettings {
    fn of(log: &Logger, game_path: &str, mods: &[LocalModRef]) -> PlayersSettings {
        let Some(mods_path) = steam::ue4ss_mods_path(game_path) else {
            return PlayersSettings(Vec::new());
        };
        let mut kept = Vec::new();
        for m in mods {
            if m.mod_type != ModType::Ue4ss || assert_safe_segment("modName", &m.name).is_err() {
                continue;
            }
            let dir = np::join2(&mods_path, &m.name);
            if !exists(&dir) {
                continue;
            }
            let installed = installed_at(&dir);
            let settings = read_configs(log, &dir, &|meta| match (installed, meta.modified()) {
                (Some(at), Ok(modified)) => modified.duration_since(at).unwrap_or_else(|e| e.duration()) > ONE_INSTALL,
                _ => true,
            });
            if !settings.is_empty() {
                kept.push((m.name.clone(), settings));
            }
        }
        PlayersSettings(kept)
    }

    /// Over the version that has just landed. A file that can't be written
    /// fails the install, while the old version can still go back whole.
    fn put_back(&self, log: &Logger, game_path: &str) -> Result<()> {
        let Some(mods_path) = steam::ue4ss_mods_path(game_path) else {
            return Ok(());
        };
        for (name, settings) in &self.0 {
            if !exists(&np::join2(&mods_path, name)) {
                continue;
            }
            for (rel, config) in settings {
                write_config(&resolve_mod_config_path(&mods_path, name, rel)?, config)?;
            }
            let files: Vec<&str> = settings.keys().map(String::as_str).collect();
            log.info(format!("Kept the changed settings of {name}: {}", files.join(", ")));
        }
        Ok(())
    }
}

/// When the script mod in `dir` was installed: the date of its oldest code
/// file (the player may have edited one since).
fn installed_at(dir: &str) -> Option<SystemTime> {
    let is_code = |file: &str| {
        let name = np::basename(file).to_lowercase();
        (name.ends_with(".lua") || name.ends_with(".dll")) && !is_config_file_name(&name)
    };
    let files = walk_files(dir).ok()?;
    files.iter().filter(|f| is_code(f)).filter_map(|f| fs::metadata(f).ok()?.modified().ok()).min()
}

/// The file names the paks an install replaces had. A pak's custom name, its
/// places in profiles and its receipt are kept by that name, and the prefix
/// that made it win a conflict is part of it, so it goes over to the new
/// version (which comes under the archive's own name).
struct PakNames(Vec<(String, String)>);

impl PakNames {
    fn of(game_path: &str, mods: &[LocalModRef]) -> PakNames {
        let paks_paths = steam::all_paks_paths(game_path);
        let paks = mods.iter().filter(|m| m.mod_type == ModType::Pak);
        PakNames(paks.filter_map(|m| Some((m.name.clone(), pak_filename_on_disk(&paks_paths, &m.name)?))).collect())
    }

    /// Give the paks that landed the names they had, and return `mods` as
    /// they are on disk now. Best effort: the install itself is done.
    fn put_back(&self, core: &Core, game_path: &str, plan: &InstallPlan, mods: &[LocalModRef]) -> Vec<LocalModRef> {
        let paks_paths = steam::all_paks_paths(game_path);
        let ue4ss = steam::ue4ss_mods_path(game_path);
        let locs = PakLocations { paks_paths: &paks_paths, ue4ss_mods_path: ue4ss.as_deref() };
        let mut mods = mods.to_vec();
        for (name, old) in &self.0 {
            let is_its_pak = |l: &&Landing| l.mod_name == *name && l.dest.to_lowercase().ends_with(".pak") && exists(&l.dest);
            let Some(landed) = plan.landings.iter().find(is_its_pak) else {
                continue;
            };
            let mut now = np::basename(&landed.dest);
            // A prefix the author gave it belongs to the name.
            let without = strip_order_prefix(old);
            if without != *old && is_pak_form_of_mod(&without, name) {
                let prefix = ORDER_PREFIX_RE.find(old).map(|m| m.as_str()).unwrap_or_default();
                let wins = format!("{prefix}{now}");
                if let Err(e) = rename_pak_everywhere(core, &locs, &now, &wins) {
                    core.log.warn(format!("Load order: {now} could not be named {wins} again: {}", e.message));
                }
                if exists(&np::join2(&np::dirname(&landed.dest), &wins)) {
                    now = wins;
                }
            }
            if let Err(e) = migrate_pak_filename_stores(core, ue4ss.as_deref(), old, &now) {
                core.log.warn(format!("The settings moved from {old} to {now} were not saved: {}", e.message));
            }
            for m in mods.iter_mut().filter(|m| m.mod_type == ModType::Pak && m.name == *name) {
                m.name = pak_mod_name(&now);
            }
        }
        mods
    }
}

fn install_one(
    core: &Core,
    run: &Run,
    game_path: &str,
    paks_path: &str,
    fp: &str,
    current_type: &mut String,
) -> Result<InstalledArchive> {
    let ext = np::extname(fp).to_lowercase();
    let base = np::basename(fp);
    *current_type = if ext == ".pak" { "pak-only".into() } else { String::new() };

    if ext == ".pak" {
        let name = P_SUFFIX.replace(&PAK_NAME_EXT.replace(&base, ""), "").into_owned();
        let pak_mods = vec![LocalModRef { name: name.clone(), mod_type: ModType::Pak }];
        let parts = pak_parts(fp);
        let landing = |part: &String| Landing { mod_name: name.clone(), dest: np::join2(paks_path, &np::basename(part)) };
        let plan = InstallPlan { landings: parts.iter().map(landing).collect(), ue4ss_dests: Vec::new() };
        let names = PakNames::of(game_path, &pak_mods);
        with_rollback(core, game_path, &pak_mods, &plan, || {
            parts.iter().try_for_each(|part| archive::copy_file(part, paks_path).map(|_| ()))
        })?;
        let mods = names.put_back(core, game_path, &plan, &pak_mods);
        core.log.info(format!("Mod installed: {base} (type: pak-only)"));
        return Ok(InstalledArchive { name: base, kind: "pak-only".into(), mods });
    }

    // The extension is advisory: Nexus's CDN can serve a RAR or 7z as "mod.zip".
    let format = archive::detect_archive_format(fp);
    let ex = Extractor::for_format(format).ok_or_else(|| {
        Error::msg(format!(
            "{base} is not a valid zip/rar/7z archive — the download may be corrupted or in an unsupported format"
        ))
    })?;

    let analysis = ex.run(core, fp, None)?;
    let kind = analysis.kind;
    *current_type = kind.as_str().to_string();
    let game_layout = analysis.game_layout();
    let archive_mods = analysis.mods.clone();
    let bundled = analysis.bundled_ue4ss_entries.clone();
    let entry_names = analysis.entry_names.clone().unwrap_or_default();
    let player_has_ue4ss = steam::ue4ss_core_dir(game_path).is_some();
    // A tool, documents, archives in an archive: in the game folder they
    // would do nothing, and be told about as an installed mod.
    if !analysis.installable() {
        return Err(Error::msg(ARCHIVE_NO_MOD));
    }
    if !bundled.is_empty() {
        // UE4SS and no mod of its own: never over the player's UE4SS, and
        // outside the game layout there's no telling where it would go.
        if archive_mods.is_empty() && (player_has_ue4ss || !game_layout) {
            return Err(Error::msg("ARCHIVE_ONLY_UE4SS"));
        }
        // The mod needs the UE4SS it bundles; only a game-layout pack brings it in place.
        if !player_has_ue4ss && !game_layout {
            return Err(Error::msg(NEED_UE4SS));
        }
    }
    // Its own folders would hold the mod, but nothing would run it.
    if kind == ArchiveType::Ue4ssMod && game_layout && bundled.is_empty() && steam::ue4ss_mods_path(game_path).is_none() && !player_has_ue4ss {
        return Err(Error::msg(NEED_UE4SS));
    }
    // With UE4SS installed, an archive meant for the game folder that carries
    // UE4SS or UE4SS mods goes in through a temp folder.
    let staged = player_has_ue4ss && (!bundled.is_empty() || archive_mods.iter().any(|m| m.mod_type == ModType::Ue4ss));
    let extract_game_tree = || -> Result<()> {
        if staged {
            return install_archive_staged(core, run, ex, fp, game_path, &bundled, &entry_names);
        }
        ex.run(core, fp, Some(game_path))?;
        remove_shipped_links(game_path, &entry_names)
    };

    // Where the archive's pak-family files land, and the mod folders an
    // archive extracted whole writes into.
    let to_paks_folder = kind == ArchiveType::PakOnly || (kind == ArchiveType::Hybrid && !game_layout);
    let plan = InstallPlan {
        landings: analysis
            .pak_files
            .iter()
            .filter_map(|entry| {
                let dest =
                    if to_paks_folder { Some(archive::pak_landing(paks_path, entry)) } else { entry_path(game_path, entry) };
                dest.map(|dest| Landing { mod_name: pak_mod_name(entry), dest })
            })
            .collect(),
        ue4ss_dests: if !staged && game_layout {
            pack_ue4ss_dests(game_path, &entry_names, &archive_mods)
        } else {
            Vec::new()
        },
    };

    let settings = PlayersSettings::of(&core.log, game_path, &archive_mods);
    let names = PakNames::of(game_path, &archive_mods);
    with_rollback(core, game_path, &archive_mods, &plan, || -> Result<()> {
        match kind {
            ArchiveType::PakOnly => {
                ex.run(core, fp, Some(paks_path))?;
            }
            ArchiveType::Hybrid => {
                let mut pak_names: Vec<String> = analysis.pak_files.iter().map(|p| np::basename(p)).collect();
                let ue4ss_mods_path: Option<String>;
                if game_layout {
                    if !player_has_ue4ss && bundled.is_empty() {
                        return Err(Error::msg(NEED_UE4SS));
                    }
                    extract_game_tree()?;
                    ue4ss_mods_path = steam::ue4ss_mods_path(game_path);
                    // The link names only paks that landed where the engine mounts them.
                    let mut seen = IndexSet::new();
                    for l in &plan.landings {
                        if is_mounted_pak(game_path, &l.dest) {
                            seen.insert(np::basename(&l.dest));
                        }
                    }
                    pak_names = seen.into_iter().collect();
                } else {
                    let mods_path =
                        ensure_ue4ss_mods_path(&core.log, run, game_path)?.ok_or_else(|| Error::msg(NEED_UE4SS))?;
                    ue4ss_mods_path = Some(mods_path.clone());
                    let temp = np::join2(game_path, "_hzmm_hybrid_temp");
                    let r = (|| -> Result<()> {
                        fsx::rm_rf(&temp)?;
                        ex.run(core, fp, Some(&temp))?;
                        // A bundled UE4SS here would be copied into Mods as a "mod".
                        prune_bundled_ue4ss(&temp, &bundled)?;
                        for f in walk_files(&temp)? {
                            // Any case, as the analysis matched them.
                            if PAK_FILE_RE.is_match(&f) {
                                let to = archive::pak_landing(paks_path, f.strip_prefix(&temp).unwrap_or(&f));
                                fsx::mkdir_p(&np::dirname(&to))?;
                                fsx::copy(&f, &to)?;
                            }
                        }
                        if copy_ue4ss_mod_dirs(&temp, &analysis.ue4ss_mod_dirs, &mods_path)? == 0 {
                            core.log.warn(format!("No UE4SS mod folder found in hybrid archive {base}"));
                        }
                        Ok(())
                    })();
                    finally_rm(r, &temp)?;
                }
                // Covers lua and cppmod folders, so remove/toggle on the UE4SS
                // side carries the paired paks along.
                if let Some(mods_path) = &ue4ss_mods_path {
                    for m in &archive_mods {
                        if m.mod_type != ModType::Ue4ss {
                            continue;
                        }
                        let dest_dir = np::join2(mods_path, &m.name);
                        if exists(&dest_dir) {
                            let link = serde_json::json!({ "pakFiles": pak_names });
                            fsx::write_bytes(&np::join2(&dest_dir, LINK_FILE), fsx::json_string(&link, 0).as_bytes())?;
                            core.log.info(format!("Hybrid link saved: {} ↔ {}", m.name, pak_names.join(", ")));
                        }
                    }
                }
            }
            ArchiveType::Ue4ssMod if !game_layout => {
                let mods_path = ensure_ue4ss_mods_path(&core.log, run, game_path)?.ok_or_else(|| Error::msg(NEED_UE4SS))?;
                let temp = np::join2(game_path, "_hzmm_ue4ss_temp");
                let r = (|| -> Result<()> {
                    fsx::rm_rf(&temp)?;
                    ex.run(core, fp, Some(&temp))?;
                    prune_bundled_ue4ss(&temp, &bundled)?;
                    // Nothing copied would otherwise be reported as a success.
                    if copy_ue4ss_mod_dirs(&temp, &analysis.ue4ss_mod_dirs, &mods_path)? == 0 {
                        return Err(Error::msg("No UE4SS mod folder found in archive"));
                    }
                    Ok(())
                })();
                finally_rm(r, &temp)?;
            }
            // game-structure / a ue4ss-mod in the game layout / complex: into the game folder.
            _ => extract_game_tree()?,
        }
        settings.put_back(&core.log, game_path)
    })?;
    let mods = names.put_back(core, game_path, &plan, &archive_mods);

    // Keep the archive's readme for its mods, in place of the one saved
    // before. That one stays when none can be read here (a loose pak, a RAR
    // or 7z, a zip without one): 1.x dropped it with the files it replaced.
    if !analysis.readme_files.is_empty() && !archive_mods.is_empty() {
        let r = (|| -> Result<()> {
            let readmes_dir = np::join2(&core.config_dir_str(), "readmes");
            fsx::mkdir_p(&readmes_dir)?;
            let readme = &analysis.readme_files[0];
            if format == ArchiveFormat::Zip {
                // Only the head is kept: UTF-8 needs at most 4 bytes a unit, plus a BOM.
                if let Some(buf) = archive::read_zip_entry_head(fp, readme, MAX_README_CHARS * 4 + 3)? {
                    let content = normalize_readme_bytes(&buf);
                    for m in &archive_mods {
                        fsx::write_bytes(&np::join2(&readmes_dir, &format!("{}.txt", m.name)), content.as_bytes())?;
                        core.log.info(format!("Readme saved for mod: {}", m.name));
                    }
                }
            } else {
                core.log.info(format!("Readme found in {} but extraction not yet supported", format_name(format)));
            }
            Ok(())
        })();
        if let Err(e) = r {
            core.log.warn(format!("Failed to extract readme: {}", e.message));
        }
    }

    // Register the installed UE4SS mods (only folders that exist). One that
    // no registry lists and that came without an enabled.txt gets one, or
    // UE4SS would never load it.
    if let Some(mods_path) = steam::ue4ss_mods_path(game_path) {
        for m in &archive_mods {
            if m.mod_type == ModType::Ue4ss && exists(&np::join2(&mods_path, &m.name)) {
                sync_ue4ss_mod_registry(&mods_path, &m.name, true, &core.log);
            }
        }
        let registry = read_ue4ss_enabled_names(&mods_path);
        for m in &archive_mods {
            if m.mod_type != ModType::Ue4ss || registry.contains(&m.name) {
                continue;
            }
            let mod_dir = np::join2(&mods_path, &m.name);
            let enabled_file = np::join2(&mod_dir, "enabled.txt");
            if exists(&mod_dir) && !exists(&enabled_file) {
                if let Err(e) = fsx::write_bytes(&enabled_file, b"") {
                    core.log.warn(format!("Could not enable {}: {}", m.name, Error::from(e).message));
                }
            }
        }
    }

    core.log.info(format!("Mod installed: {base} (type: {})", kind.as_str()));
    Ok(InstalledArchive { name: base, kind: kind.as_str().to_string(), mods })
}

fn walk_files(dir: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in fsx::read_dir_names(dir)? {
        let full = np::join2(dir, &entry);
        if fsx::stat(&full)?.is_dir() {
            out.extend(walk_files(&full)?);
        } else {
            out.push(full);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "mods_install_tests.rs"]
mod tests;
