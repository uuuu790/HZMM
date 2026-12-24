//! Port of ipc/ue4ss.ts: whether UE4SS is installed (and in which layout),
//! installing / updating / repairing it from GitHub or from a zip the player
//! picked, without losing the player's settings, mods or Mods registry.
//!
//! The file dialog of `ue4ss:install-from-file` lives in the UI: it asks
//! [`binaries_path`] first (no game folder: `GAME_PATH_NOT_FOUND`, no dialog)
//! and hands the chosen zip to [`install_from_file`].

use crate::archive;
use crate::ctx::Core;
use crate::error::{io_code, Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::github_release;
use crate::logger::Logger;
use crate::mods_registry::{merge_mods_json, merge_mods_txt};
use crate::node_path as np;
use crate::path_safety::resolve_within;
use crate::types::{Ue4ssMissing, Ue4ssState, Ue4ssStatus, Ue4ssStructure};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// The proxy dlls a UE4SS release may ship (which one depends on its version).
const UE4SS_PROXY_DLLS: [&str; 4] = ["dwmapi.dll", "xinput1_3.dll", "d3d11.dll", "dsound.dll"];
const BACKUP_DIR_NAME: &str = "_hzmm_ue4ss_backup";
/// Where Mods folders go that an earlier install left in the other layout's
/// place, when the mods in use need it ([`take_mods_along`]).
const UNUSED_MODS_PREFIX: &str = "_hzmm_ue4ss_unused_mods-";
const LAYOUTS: [Ue4ssStructure; 2] = [Ue4ssStructure::Legacy, Ue4ssStructure::Experimental];
/// The Mods registry, in either layout. The player's Mods folder is never
/// moved aside, so the release's stock mods.txt / mods.json would land
/// straight over the player's, switching off every mod enabled only there.
const UE4SS_REGISTRY_RELATIVE_PATHS: [&str; 4] =
    ["ue4ss\\Mods\\mods.txt", "ue4ss\\Mods\\mods.json", "Mods\\mods.txt", "Mods\\mods.json"];
/// The player's registry, kept on disk beside it from before the extract
/// until the merged file is written: the extract replaces the live file with
/// the release's, so a copy only in memory would be lost with a crash or a
/// failed write. A copy found there at the start is from a deploy that didn't
/// finish, and is the player's (the live file may be stock).
const REGISTRY_KEPT_SUFFIX: &str = ".hzmm-before";

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

/// Where a layout keeps UE4SS's own files, under Win64. Experimental: the
/// proxy dll in Win64, the rest in Win64\ue4ss. Legacy (3.0.1): all of it in
/// Win64.
fn core_file(layout: Ue4ssStructure) -> &'static str {
    match layout {
        Ue4ssStructure::Experimental => "ue4ss\\UE4SS.dll",
        Ue4ssStructure::Legacy => "UE4SS.dll",
    }
}

/// The player's to edit (graphics API, console toggles, custom keybinds).
fn settings_file(layout: Ue4ssStructure) -> &'static str {
    match layout {
        Ue4ssStructure::Experimental => "ue4ss\\UE4SS-settings.ini",
        Ue4ssStructure::Legacy => "UE4SS-settings.ini",
    }
}

fn mods_folder(layout: Ue4ssStructure) -> &'static str {
    match layout {
        Ue4ssStructure::Experimental => "ue4ss\\Mods",
        Ue4ssStructure::Legacy => "Mods",
    }
}

/// The layout UE4SS is installed in. Every layout ships UE4SS.dll, whatever
/// its proxy; a proxy name alone proves nothing (ReShade, DXVK and ASI
/// loaders drop d3d11.dll / dsound.dll).
fn installed_layout(bin: &str) -> Option<Ue4ssStructure> {
    [Ue4ssStructure::Experimental, Ue4ssStructure::Legacy].into_iter().find(|l| exists(&np::join2(bin, core_file(*l))))
}

/// The game's Win64 folder, where UE4SS goes.
pub fn binaries_path(core: &Core) -> Option<String> {
    let game_path = core.game_path()?;
    [crate::pjoin!(game_path, "HumanitZ", "Binaries", "Win64"), crate::pjoin!(game_path, "Binaries", "Win64")]
        .into_iter()
        .find(|p| exists(p))
}

/// `ue4ss:local-status`: what the disk says, without asking GitHub. The
/// window's start-up waits on this one only (on a network that drops the
/// request to GitHub instead of refusing it, waiting for [`status`] held the
/// splash for the request's whole timeout).
pub fn local_status(core: &Core) -> Ue4ssStatus {
    let uninstalled = || Ue4ssStatus {
        status: Ue4ssState::Uninstalled,
        version: None,
        published_at: None,
        structure: None,
        missing: None,
        latest_version: None,
    };
    let Some(bin) = binaries_path(core) else {
        return uninstalled();
    };
    let Some(structure) = installed_layout(&bin) else {
        return uninstalled();
    };
    let version = core.config.get_string("ue4ssVersion");
    // published_at of the release installed. Older HZMM builds didn't record
    // it, so it may be null: `status` then takes the install for current.
    let published_at = Some(core.config.get_string("ue4ssPublishedAt"));
    // UE4SS.dll there but its Mods folder gone, or the shared Lua libraries
    // in it (UEHelpers ...): most Lua mods then fail to load. A reinstall
    // brings them back and keeps the player's mods and settings. Looked for
    // in today's layout: a flat install was put in by hand.
    let mut status = Ue4ssState::Installed;
    let mut missing = None;
    if structure == Ue4ssStructure::Experimental {
        let mods = np::join2(&bin, mods_folder(structure));
        missing = if !exists(&mods) {
            Some(Ue4ssMissing::Mods)
        } else if !exists(&np::join2(&mods, "shared")) {
            Some(Ue4ssMissing::Shared)
        } else {
            None
        };
        if missing.is_some() {
            status = Ue4ssState::Repair;
        }
    }
    Ue4ssStatus { status, version, published_at, structure: Some(structure), missing, latest_version: None }
}

/// `ue4ss:status`: [`local_status`] compared with the latest release. GitHub
/// failing leaves the local answer.
pub fn status(core: &Core) -> Ue4ssStatus {
    let local = local_status(core);
    let latest = match github_release::latest_release(core, false) {
        Ok(l) => l,
        Err(err) => {
            core.log.warn(format!("UE4SS status check failed: {}", err.message));
            return local;
        }
    };
    let update = local.status == Ue4ssState::Installed
        && match local.version.as_deref() {
            // Installed from a zip the player picked: no comparable version,
            // and "update" would push them back into the download that failed.
            Some("manual") => false,
            // Not installed through HZMM: offered as an update (a reinstall).
            None | Some("") => true,
            Some(v) if v != latest.version => true,
            // 'experimental-latest' keeps one tag forever: a newer build only
            // shows in published_at. Only when one was recorded at install time
            // (older HZMM builds didn't: no nagging on every start).
            Some(_) => match (local.published_at.clone().flatten(), latest.published_at.as_deref()) {
                (Some(mine), Some(theirs)) => !mine.is_empty() && !theirs.is_empty() && mine != theirs,
                _ => false,
            },
        };
    Ue4ssStatus {
        status: if update { Ue4ssState::Update } else { local.status },
        latest_version: Some(latest.version),
        ..local
    }
}

/// Where a zip keeps UE4SS, by its entry names: experimental (ue4ss/UE4SS.dll,
/// the proxy dll beside that folder) or legacy (UE4SS.dll at the top). None
/// when UE4SS is not at the top of the zip (a release somebody zipped again
/// inside a folder, a mod pack that brings UE4SS along, something else):
/// extracted over Win64 it lands where the game never loads it, while the
/// player's working UE4SS has made way for it.
pub fn ue4ss_zip_layout(entry_names: &[String]) -> Option<Ue4ssStructure> {
    let names: HashSet<String> =
        entry_names.iter().map(|n| archive::canon_entry(&n.replace('\\', "/")).to_lowercase()).collect();
    if names.contains("ue4ss/ue4ss.dll") {
        Some(Ue4ssStructure::Experimental)
    } else if names.contains("ue4ss.dll") {
        Some(Ue4ssStructure::Legacy)
    } else {
        None
    }
}

/// UE4SS as the game loads it: its core dll, and beside the game's exe the
/// proxy dll that loads it. A zip that brings the core without a proxy leaves
/// the game without UE4SS once the old proxy has made way for it.
fn has_ue4ss_core(install_path: &str) -> bool {
    let is_file = |rel: &str| fs::metadata(np::join2(install_path, rel)).is_ok_and(|m| m.is_file());
    LAYOUTS.iter().any(|l| is_file(core_file(*l))) && UE4SS_PROXY_DLLS.iter().any(|n| is_file(n))
}

// --- moving the old install aside, and back -----------------------------------------

/// Move (not delete) the installed UE4SS core files into `backup_dir`, so a
/// failed extract can roll back to a working install instead of a half-deleted
/// one. The player's Mods folder stays, whatever its spelling: Windows names
/// are case-insensitive, and a "mods" folder moved aside would be deleted with
/// the backup, every mod in it. The backup sits beside the install (same
/// volume, so no EXDEV). Each move is recorded as it happens, so a rename that
/// fails partway still leaves the earlier ones for [`restore_ue4ss_backup`].
fn rotate_ue4ss_to_backup(bin: &str, backup_dir: &str, moved: &mut Vec<(String, String)>) -> Result<()> {
    let mut stash = |from: String, key: &str| -> Result<()> {
        let to = np::join2(backup_dir, key);
        fsx::mkdir_p(&np::dirname(&to))?;
        fsx::rename(&from, &to)?;
        moved.push((from, to));
        Ok(())
    };
    for file in ["dwmapi.dll", "UE4SS.dll", "UE4SS-settings.ini"] {
        let path = np::join2(bin, file);
        if exists(&path) {
            stash(path, file)?;
        }
    }
    // The experimental layout's ue4ss folder: all of it but the Mods folder.
    let sub = np::join2(bin, "ue4ss");
    if exists(&sub) {
        for entry in fsx::read_dir_names(&sub)? {
            if entry.to_lowercase() == "mods" {
                continue;
            }
            stash(np::join2(&sub, &entry), &np::join2("ue4ss", &entry))?;
        }
    }
    Ok(())
}

/// Put moved core files back after a failed extract. Returns how many could
/// not be put back: their only copy is then still in the backup folder.
fn restore_ue4ss_backup(log: &Logger, moved: &[(String, String)]) -> usize {
    let mut failed = 0;
    for (from, to) in moved {
        let back = (|| -> std::io::Result<()> {
            if exists(from) {
                if fsx::stat(from)?.is_dir() {
                    fsx::rm_rf(from)?;
                } else {
                    fsx::unlink(from)?;
                }
            }
            fsx::mkdir_p(&np::dirname(from))?;
            fsx::rename(to, from)
        })();
        if let Err(err) = back {
            failed += 1;
            log.warn(format!("UE4SS rollback failed for {from}: {}", Error::from(err).message));
        }
    }
    failed
}

/// Before a release of the other layout than the installed UE4SS's is
/// extracted: the player's Mods folder goes where that release reads it, and
/// from there on it is an install like any other. Left where it was, every
/// mod in it would stop loading and be gone from HZMM's list. Mods already
/// there are an earlier install's, which nothing loads: kept aside. Each move
/// is recorded for [`put_mods_back`]. True when the layout changes.
fn take_mods_along(log: &Logger, bin: &str, to: Ue4ssStructure, moved: &mut Vec<(String, String)>) -> Result<bool> {
    let Some(from) = installed_layout(bin).filter(|from| *from != to) else {
        return Ok(false);
    };
    let live = np::join2(bin, mods_folder(from));
    if !exists(&live) {
        return Ok(true);
    }
    let goes = np::join2(bin, mods_folder(to));
    if exists(&goes) {
        let aside = np::join2(bin, &format!("{UNUSED_MODS_PREFIX}{}", fsx::now_ms()));
        fsx::rename(&goes, &aside)?;
        log.info(format!("Mods of an earlier UE4SS install, not in use, were in {goes}: kept in {aside}"));
        moved.push((goes.clone(), aside));
    }
    fsx::mkdir_p(&np::dirname(&goes))?;
    fsx::rename(&live, &goes)?;
    log.info(format!("UE4SS changes its layout: the Mods folder goes from {live} to {goes}"));
    moved.push((live, goes));
    Ok(true)
}

/// Undoes [`take_mods_along`], the last move first. Nothing is written over:
/// where a folder can't go back, the mods stay in the one the log names.
fn put_mods_back(log: &Logger, moved: &[(String, String)]) {
    for (from, to) in moved.iter().rev() {
        if let Err(err) = fsx::rename(to, from) {
            log.error(format!("The Mods folder {to} could not go back to {from}: {}", Error::from(err).message));
        }
    }
}

fn holds_any_file(dir: &str) -> bool {
    let Ok(names) = fsx::read_dir_names(dir) else {
        return true; // can't tell: treat it as holding something
    };
    names.iter().any(|name| {
        let full = np::join2(dir, name);
        match fsx::lstat(&full) {
            Ok(m) if m.is_dir() => holds_any_file(&full),
            Ok(_) => true,
            Err(_) => true,
        }
    })
}

/// A copy of the UE4SS-settings.ini a recovery is about to replace, kept in
/// HZMM's folder in case it was edited since (not beside it: the deploy
/// replaces everything in ue4ss\ but Mods).
fn keep_replaced_settings(core: &Core, live: &str) -> Result<()> {
    let dir = np::join2(&core.config_dir_str(), "ue4ss-settings-replaced");
    fsx::mkdir_p(&dir)?;
    let kept = np::join2(&dir, &format!("UE4SS-settings-{}.ini", fsx::now_ms()));
    fsx::copy(live, &kept)?;
    core.log.info(format!("Kept the UE4SS-settings.ini it replaced at {kept}"));
    Ok(())
}

/// Move back, at any depth, whatever of a backup is missing from the live
/// install. Where both have a file the live one stays, except
/// UE4SS-settings.ini: the backup holds the player's, the live one may be a
/// release's stock copy.
fn merge_backup_into(core: &Core, from_dir: &str, live_dir: &str) -> Result<()> {
    for name in fsx::read_dir_names(from_dir)? {
        let from = np::join2(from_dir, &name);
        let live = np::join2(live_dir, &name);
        let merged = (|| -> Result<()> {
            if !exists(&live) {
                fsx::mkdir_p(live_dir)?;
                fsx::rename(&from, &live)?;
                core.log.info(format!("Recovered from an earlier UE4SS deploy's backup: {live}"));
            } else if fsx::lstat(&from)?.is_dir() {
                if fsx::stat(&live)?.is_dir() {
                    merge_backup_into(core, &from, &live)?;
                }
            } else if name.eq_ignore_ascii_case("UE4SS-settings.ini") {
                keep_replaced_settings(core, &live)?;
                fsx::rename(&from, &live)?;
                core.log.info(format!("Recovered the player's UE4SS-settings.ini from an earlier deploy's backup: {live}"));
            }
            Ok(())
        })();
        if let Err(err) = merged {
            core.log.warn(format!("Could not recover {from} from the UE4SS backup: {}", err.message));
        }
    }
    Ok(())
}

/// Where a deploy that landed puts the release it replaced when that can't be
/// deleted yet: a DLL the running game has loaded can be moved but not
/// deleted. Nothing in it is the player's (their settings went back first), so
/// the next deploy deletes it instead of merging it back as a rollback's
/// leftover.
const SUPERSEDED_PREFIX: &str = "_hzmm_ue4ss_superseded-";

/// The deploy has landed and the player's settings are back: the backup folder
/// holds only the release it replaced. Not deleting it must not fail the
/// deploy (the registry merge after it would be skipped). 1.x failed here.
fn discard_replaced(core: &Core, install_path: &str, backup_dir: &str) {
    let Err(e) = fsx::rm_rf(backup_dir) else {
        return;
    };
    let why = Error::from(e).message;
    let aside = np::join2(install_path, &format!("{SUPERSEDED_PREFIX}{}", fsx::now_ms()));
    match fsx::rename(backup_dir, &aside) {
        Ok(()) => core.log.warn(format!(
            "The UE4SS files this install replaced could not be deleted yet ({why}) — moved to {aside}, deleted on the next install or repair"
        )),
        Err(e) => core.log.warn(format!(
            "The UE4SS files this install replaced could not be deleted yet ({why}) and stay in {backup_dir}: {}",
            Error::from(e).message
        )),
    }
}

/// Deletes what discard_replaced moved aside; one still held waits for the next time.
fn sweep_replaced(core: &Core, install_path: &str) {
    let Ok(names) = fsx::read_dir_names(install_path) else {
        return;
    };
    for name in names {
        let Some(stamp) = name.strip_prefix(SUPERSEDED_PREFIX) else {
            continue;
        };
        if stamp.is_empty() || !stamp.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let dir = np::join2(install_path, &name);
        if let Err(e) = fsx::rm_rf(&dir) {
            core.log.warn(format!("Could not delete {dir}: {}", Error::from(e).message));
        }
    }
}

/// A backup folder left by a deploy whose rollback didn't complete (or that
/// was killed midway) may hold the player's only copy of a core file, of
/// UE4SS-settings.ini, or of mods: merged back before the next deploy, which
/// would otherwise delete the folder. Whatever stays in it (the live copy
/// won) may still be the player's: kept under a dated name, never deleted.
fn recover_stale_ue4ss_backup(core: &Core, bin: &str, backup_dir: &str) -> Result<()> {
    if !exists(backup_dir) {
        return Ok(());
    }
    merge_backup_into(core, backup_dir, bin)?;
    if !holds_any_file(backup_dir) {
        fsx::rm_rf(backup_dir)?;
        return Ok(());
    }
    let kept = format!("{backup_dir}-{}", fsx::now_ms());
    fsx::rename(backup_dir, &kept)?;
    core.log.warn(format!("An earlier UE4SS backup still holds files the install has newer copies of — kept at {kept}"));
    Ok(())
}

// --- the player's settings and Mods registry ------------------------------------------

struct SavedFile<T> {
    rel: &'static str,
    content: T,
}

/// The player's settings files. One that is there and can't be read stops the
/// install (nothing has moved yet): it would be moved aside with the rest and
/// deleted with the backup, and nothing could put it back.
fn snapshot_user_settings(install_path: &str) -> Result<Vec<SavedFile<Vec<u8>>>> {
    let mut saved = Vec::new();
    for rel in LAYOUTS.map(settings_file) {
        let full = np::join2(install_path, rel);
        if exists(&full) {
            saved.push(SavedFile { rel, content: fsx::read_bytes(&full)? });
        }
    }
    Ok(saved)
}

/// Writes the saved settings back (the target re-derived under the install
/// folder). Returns how many could not be.
fn restore_user_settings(log: &Logger, install_path: &str, saved: &[SavedFile<Vec<u8>>]) -> usize {
    let mut failed = 0;
    for file in saved {
        let written = (|| -> Result<String> {
            let full = resolve_within(install_path, &[file.rel])?;
            fsx::mkdir_p(&np::dirname(&full))?;
            fsx::write_synced(&full, &file.content)?;
            Ok(full)
        })();
        match written {
            Ok(full) => log.info(format!("Preserved UE4SS-settings.ini at {full}")),
            Err(err) => {
                failed += 1;
                log.warn(format!("Failed to restore UE4SS-settings.ini: {}", err.message));
            }
        }
    }
    failed
}

/// Through a temp file and a rename, so a write that fails (disk full) leaves
/// the file as it was instead of cut short.
fn write_file_atomic(full: &str, text: &str) -> std::io::Result<()> {
    let tmp = format!("{full}.hzmm-tmp");
    let written = fsx::write_synced(&tmp, text.as_bytes()).and_then(|()| fsx::rename(&tmp, full));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn read_if_there(file: &str) -> std::io::Result<Option<String>> {
    match fsx::read_bytes(file) {
        Ok(bytes) => Ok(Some(match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })),
        Err(err) if io_code(&err) == Some("ENOENT") => Ok(None),
        Err(err) => Err(err),
    }
}

/// The player's registry files into `saved`, each kept beside it. A file that
/// is there but can't be read (a scanner holding it), or a copy that can't be
/// written, is an error: the deploy must not go on and overwrite entries it
/// couldn't save.
fn snapshot_mods_registry(install_path: &str, saved: &mut Vec<SavedFile<String>>) -> Result<()> {
    for rel in UE4SS_REGISTRY_RELATIVE_PATHS {
        let full = np::join2(install_path, rel);
        let kept = format!("{full}{REGISTRY_KEPT_SUFFIX}");
        let content = match read_if_there(&kept)? {
            Some(c) => c,
            None => {
                let Some(c) = read_if_there(&full)? else {
                    continue;
                };
                write_file_atomic(&kept, &c)?;
                c
            }
        };
        saved.push(SavedFile { rel, content });
    }
    Ok(())
}

/// After a deploy: the stock file merged with the player's. After a failed
/// one: the player's file as it was. Each kept copy goes once its file is
/// written; returns the files that couldn't be (their kept copy stays, and
/// the next deploy picks it up).
fn restore_mods_registry(log: &Logger, install_path: &str, saved: &[SavedFile<String>], merge: bool) -> Vec<String> {
    let mut failed = Vec::new();
    for file in saved {
        let kept = (|| -> Result<()> {
            let full = resolve_within(install_path, &[file.rel])?;
            let stock = read_if_there(&full)?;
            let next = match &stock {
                // The release didn't touch it.
                Some(s) if *s == file.content => s.clone(),
                Some(s) if merge => {
                    if file.rel.ends_with(".json") {
                        merge_mods_json(&file.content, s)
                    } else {
                        merge_mods_txt(&file.content, s)
                    }
                }
                _ => file.content.clone(),
            };
            if stock.as_ref() != Some(&next) {
                fsx::mkdir_p(&np::dirname(&full))?;
                write_file_atomic(&full, &next)?;
                log.info(format!("Kept the player's entries in {}", file.rel));
            }
            // The kept copy is a file: a folder by that name is refused and
            // left as it is.
            fsx::rm(&format!("{full}{REGISTRY_KEPT_SUFFIX}"))?;
            Ok(())
        })();
        if let Err(err) = kept {
            failed.push(file.rel.to_string());
            log.warn(format!(
                "Failed to keep the player's {} (a copy stays as {}{REGISTRY_KEPT_SUFFIX}): {}",
                file.rel, file.rel, err.message
            ));
        }
    }
    failed
}

// --- deploying ------------------------------------------------------------------------

/// Settings and registry saved, the old core files moved aside, the zip
/// extracted, the settings put back and the registry merged. Shared by the
/// GitHub download and the player's own zip. Returns the registry files whose
/// merge couldn't be written (UE4SS itself is in place; the player's entries
/// wait in their kept copy).
pub fn deploy_zip(core: &Core, install_path: &str, zip_path: &str) -> Result<Vec<String>> {
    // Anything that doesn't hold UE4SS where a release does is refused before
    // the working install moves aside for it. Reading the entry table writes nothing.
    let names = archive::extract_zip(zip_path, None)?.entry_names.unwrap_or_default();
    let layout = ue4ss_zip_layout(&names).ok_or_else(|| Error::msg("INVALID_UE4SS_ZIP"))?;

    // Originals an earlier deploy couldn't put back go back first, so the
    // snapshots below see them (and the backup folder's removal can't take them).
    let backup_dir = np::join2(install_path, BACKUP_DIR_NAME);
    sweep_replaced(core, install_path);
    recover_stale_ue4ss_backup(core, install_path, &backup_dir)?;

    // Saved before the move and the extract: the settings file is moved aside
    // with the rest, and the archive's stock one lands in its place.
    let mut saved_settings = snapshot_user_settings(install_path)?;
    let mut saved_registry = Vec::new();

    fsx::rm_rf(&backup_dir)?;
    fsx::mkdir_p(&backup_dir)?;
    let mut mods_moved = Vec::new();
    let mut rotated = Vec::new();
    let mut new_layout = false;
    let deployed = (|| -> Result<()> {
        new_layout = take_mods_along(&core.log, install_path, layout, &mut mods_moved)?;
        snapshot_mods_registry(install_path, &mut saved_registry)?;
        rotate_ue4ss_to_backup(install_path, &backup_dir, &mut rotated)?;
        archive::extract_zip_raw(zip_path, install_path)?;
        // Whatever the zip held: unless UE4SS is now where the game loads it,
        // the working copy that was moved aside comes back.
        if !has_ue4ss_core(install_path) {
            return Err(Error::msg("INVALID_UE4SS_ZIP"));
        }
        Ok(())
    })();
    if let Err(err) = deployed {
        if new_layout {
            // Whatever has its UE4SS.dll there counts as installed.
            let _ = fs::remove_file(np::join2(install_path, core_file(layout)));
        }
        let not_restored = restore_ue4ss_backup(&core.log, &rotated);
        restore_mods_registry(&core.log, install_path, &saved_registry, false);
        put_mods_back(&core.log, &mods_moved);
        // Anything not put back still has its only copy there: the folder
        // stays (the next deploy recovers from it).
        if not_restored == 0 {
            let _ = fsx::rm_rf(&backup_dir);
        } else {
            core.log.error(format!("UE4SS rollback incomplete — originals kept at {backup_dir}"));
        }
        return Err(err);
    }
    if new_layout {
        saved_settings.retain(|file| file.rel != settings_file(layout));
        saved_settings.iter_mut().for_each(|file| file.rel = settings_file(layout));
    }
    // The player's settings over the release's, before the backup folder
    // goes: it holds the player's own file, and if that can't be written back
    // now the folder is the copy that is left. It stays then, and the next
    // install or repair puts the file back first.
    if restore_user_settings(&core.log, install_path, &saved_settings) == 0 {
        discard_replaced(core, install_path, &backup_dir);
    } else {
        core.log.warn(format!(
            "The player's UE4SS-settings.ini could not be written back — it stays in {backup_dir} for the next install or repair"
        ));
    }
    Ok(restore_mods_registry(&core.log, install_path, &saved_registry, true))
}

fn registry_not_kept_error(not_kept: &[String]) -> Error {
    Error::msg(format!("UE4SS_REGISTRY_KEPT_ASIDE: {}", not_kept.join(", ")))
}

/// `ue4ss:install` and `ue4ss:update`: the latest release from GitHub.
/// Returns the version installed.
pub fn install(core: &Core) -> Result<String> {
    do_install(core).inspect_err(|e| core.log.error(format!("UE4SS deploy failed: {}", e.message)))
}

fn do_install(core: &Core) -> Result<String> {
    let install_path = binaries_path(core).ok_or_else(|| Error::msg("GAME_PATH_NOT_FOUND"))?;
    let release = github_release::latest_release(core, true)?;
    let url = release.download_url.clone().ok_or_else(|| Error::msg("No download URL found"))?;
    let temp_zip = np::join2(&core.config_dir_str(), "ue4ss_temp.zip");
    let done = (|| -> Result<String> {
        let progress = |p: i32| core.emit(CoreEvent::Ue4ssProgress(p));
        github_release::download_release(core, &url, &temp_zip, Some(&progress))?;
        // Nothing is deployed once HZMM began closing, even from a download
        // that had just ended.
        archive::fail_if_downloads_stopped(core)?;
        let not_kept = deploy_zip(core, &install_path, &temp_zip)?;
        // published_at is what shows a fresh build of the rolling
        // 'experimental-latest' tag (whose version never changes).
        core.config.set("ue4ssVersion", json!(release.version))?;
        core.config.set("ue4ssPublishedAt", json!(release.published_at.as_deref().filter(|s| !s.is_empty())))?;
        core.log.info(format!("UE4SS deployed: version {}", release.version));
        if !not_kept.is_empty() {
            return Err(registry_not_kept_error(&not_kept));
        }
        Ok(release.version.clone())
    })();
    if exists(&temp_zip) {
        let _ = fs::remove_file(&temp_zip);
    }
    done
}

/// `ue4ss:install-from-file`: for players whose HZMM can't reach GitHub
/// (blocked CDN, a proxy it can't use), a release zip they downloaded
/// themselves. Same move-aside / extract / rollback as the online install.
/// Records the version as 'manual': a hand-picked zip has no version to trust,
/// and `status` then neither nags "update" (the download that needs is what
/// failed for these players) nor claims a real version.
pub fn install_from_file(core: &Core, zip_path: &str) -> Result<String> {
    do_install_from_file(core, zip_path)
        .inspect_err(|e| core.log.error(format!("UE4SS local-zip deploy failed: {}", e.message)))
}

fn do_install_from_file(core: &Core, zip_path: &str) -> Result<String> {
    let install_path = binaries_path(core).ok_or_else(|| Error::msg("GAME_PATH_NOT_FOUND"))?;
    let not_kept = deploy_zip(core, &install_path, zip_path)?;
    core.config.set("ue4ssVersion", json!("manual"))?;
    core.config.set("ue4ssPublishedAt", Value::Null)?;
    core.log.info(format!("UE4SS deployed from local zip: {zip_path}"));
    if !not_kept.is_empty() {
        return Err(registry_not_kept_error(&not_kept));
    }
    Ok("manual".into())
}

#[cfg(test)]
#[path = "ue4ss_tests.rs"]
mod tests;
