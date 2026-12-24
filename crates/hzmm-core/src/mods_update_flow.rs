//! ipc/mods-update-flow.ts — update a mod IN PLACE: capture the player's
//! state the reinstall would wipe (on/off, edited UE4SS configs, load-order
//! prefix), keep the outgoing version for one-click rollback, run the
//! install, then put the state back. Used by nexus update-file and by the
//! nxm:// handler when the incoming file belongs to an installed mod, so the
//! free-account website flow updates exactly like the Premium button.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::mod_versions::{archive_mod_version, note_snapshot_successor, prune_mod_versions, Archived, KEEP_VERSIONS};
use crate::mods_order::{rename_pak_everywhere, PakLocations};
use crate::mods_renamed_update::{pair_renamed_folders, pair_renamed_paks, retire_renamed_folders, retire_renamed_paks};
use crate::mods_scan::invalidate_cache;
use crate::mods_update_state::{capture_mod_state, restore_mod_state};
use crate::nexus_install_tracker::{read_receipts, select_receipt_for_update, supersede_receipt};
use crate::nexus_v2;
use crate::node_path as np;
use crate::steam;
use crate::types::{NexusModFile, RestoreSummary};

pub struct UpdateRunResult<R> {
    pub result: R,
    /// None when putting the state back failed.
    pub restored: Option<RestoreSummary>,
    /// false for a fresh install / fresh variant (no receipt matched) and
    /// for a reinstall of the same file.
    pub was_update: bool,
}

/// Where the outgoing versions are kept: `<config>/mod-versions`.
pub fn retention_root(core: &Core) -> String {
    np::join2(&core.config_dir_str(), "mod-versions")
}

/// Wrap `install` (download + install the new file, recording its own
/// receipt) with the capture / keep-version / restore steps. `new_file_id`
/// names the incoming file so the right receipt is chosen on a page with
/// several files, and the receipt it replaces can be retired afterwards.
/// `install` runs WITHOUT the mod-write lock (it takes it itself).
pub fn run_update_with_state_restore<R>(
    core: &Core,
    mod_id: i64,
    new_file_id: Option<i64>,
    install: impl FnOnce() -> Result<R>,
) -> Result<UpdateRunResult<R>> {
    let game = core.game_path().ok_or_else(|| Error::msg("Game path not set"))?;

    let receipts = read_receipts(core);
    let has_candidates = receipts.iter().any(|r| r.mod_id == mod_id);
    let mut idx = receipts.iter().position(|r| r.mod_id == mod_id && r.file_id == new_file_id);
    // Is the choice CONFIRMED (the exact file, or a file list that holds the
    // incoming file, so the family rule really applied)? The lone-receipt
    // guess without metadata may take a fresh variant for an update:
    // snapshotting a sibling is harmless, but retiring receipts and pruning
    // kept versions are not, so both wait for `confident`.
    let mut confident = idx.is_some();
    if idx.is_none() && has_candidates {
        // One file-list lookup so the family rule picks the receipt the
        // incoming file really replaces, never a sibling variant.
        let mod_files: Option<Vec<NexusModFile>> = match nexus_v2::get_mod_files(core, mod_id) {
            Ok(files) => Some(files),
            Err(e) => {
                core.log.warn(format!("update-flow: file list unavailable for receipt selection: {}", e.message));
                None
            }
        };
        confident = matches!((&mod_files, new_file_id), (Some(files), Some(id)) if files.iter().any(|f| f.file_id == id));
        idx = select_receipt_for_update(&receipts, mod_id, new_file_id, mod_files.as_deref());
    }
    let receipt = idx.map(|i| receipts[i].clone());
    // Downloading the installed file again is a reinstall: its "previous
    // version" would duplicate what is installed and evict a real rollback
    // slot. The player's state is still captured and put back.
    let same_file = receipt.as_ref().is_some_and(|r| new_file_id.is_some() && r.file_id == new_file_id);

    let paks_paths = steam::all_paks_paths(&game);
    let ue4ss = steam::ue4ss_mods_path(&game);
    let locs = PakLocations { paks_paths: &paks_paths, ue4ss_mods_path: ue4ss.as_deref() };
    let retention = retention_root(core);

    // Under the write lock, so the capture sees a settled disk (never a
    // toggle or install halfway).
    let (archived, mut prev_state) = core.with_mod_write(|| {
        // Keep the outgoing version BEFORE the install rotates it away;
        // pruning waits until the install succeeded.
        let mut archived: Option<Archived> = None;
        if let Some(r) = receipt.as_ref().filter(|_| !same_file) {
            match archive_mod_version(&core.log, &locs, &retention, r, fsx::now_ms(), false) {
                Ok(a) => archived = a,
                Err(e) => core.log.warn(format!("update-flow: version archive failed: {}", e.message)),
            }
        }
        let lms = receipt.as_ref().and_then(|r| r.local_mods.clone()).unwrap_or_default();
        (archived, capture_mod_state(&core.log, &locs, &lms))
    });

    let result = match install() {
        Ok(r) => r,
        Err(e) => {
            // The failed attempt replaced nothing: the snapshot duplicates
            // what is still installed, and kept it would evict an older
            // version's rollback slot. (Rare trade-off: when the install had
            // fully landed and only a bookkeeping step after it failed, this
            // was the old version's last copy.)
            if let Some(a) = &archived {
                let _ = fsx::rm_rf(&a.dir);
            }
            return Err(e);
        }
    };

    // The script folders that went, which the new receipt must not take over.
    let mut folders_gone = Vec::new();
    if let Some(r) = &receipt {
        // A new version whose pak or script folder has a NEW name would leave
        // the old one loaded beside it (the installer only rotates forms of
        // the incoming name). Retired only for a confirmed update of a concrete file whose
        // outgoing version was kept — before the receipt is superseded (so the
        // old entry isn't carried onto the new receipt) and before the
        // restore (so the re-pointed state lands on the new pak).
        if confident && archived.is_some() && r.file_id.is_some() && r.file_id != new_file_id {
            let after = read_receipts(core);
            let fresh = after.iter().find(|x| x.mod_id == mod_id && x.file_id == new_file_id);
            let old = r.local_mods.as_deref().unwrap_or_default();
            let new = fresh.and_then(|f| f.local_mods.as_deref()).unwrap_or_default();
            let (paks, folders) = (pair_renamed_paks(old, new), pair_renamed_folders(old, new));
            core.with_mod_write(|| {
                retire_renamed_paks(core, &locs, &paks, &mut prev_state);
                if let Some(mods) = steam::ue4ss_mods_path(&game) {
                    folders_gone = retire_renamed_folders(core, &mods, &folders, &mut prev_state);
                }
            });
        }
    }

    // On a confirmed match the snapshot is a real previous version (apply
    // retention) and the replaced receipt is retired, so its file stops
    // reading as outdated. An unconfirmed lone match skips both: the update
    // checker's stale-successor sweep (or a later confirmed update) cleans up.
    core.with_mod_write(|| -> Result<()> {
        if let (Some(a), true) = (&archived, confident) {
            // Which file took this version's place: a rollback then takes
            // that file's paks out, not a sibling file's.
            note_snapshot_successor(&core.log, &a.dir, new_file_id);
            prune_mod_versions(&core.log, &np::join2(&retention, &mod_id.to_string()), KEEP_VERSIONS);
        }
        if let Some(r) = receipt.as_ref().filter(|r| r.file_id != new_file_id && confident) {
            supersede_receipt(core, mod_id, r.file_id, new_file_id, &folders_gone)?;
        }
        Ok(())
    })?;

    // Best-effort: the update itself succeeded; the restore logs per entry.
    let restored = core.with_mod_write(|| {
        // Re-applies a load-order prefix the reinstall dropped, moving the
        // filename-keyed stores along with the file.
        let rename = |old: &str, new: &str| rename_pak_everywhere(core, &locs, old, new).map(|_| ());
        restore_mod_state(&core.log, &locs, &prev_state, Some(&rename))
    });
    invalidate_cache(core);
    // The install told of the mod as it landed; this is how it stays.
    core.emit(CoreEvent::ModsUpdated);
    Ok(UpdateRunResult { result, restored: Some(restored), was_update: receipt.is_some() && !same_file })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::{test_core, TestCore};
    use crate::mods_scan::test_game;
    use crate::nexus_install_tracker::record_install;
    use crate::nexus_v2::fake;
    use crate::types::{LocalModRef, ModType};
    use serde_json::{json, Value};
    use std::fs;

    // mods/143: the author renames the pak every version; both files share a group.
    const OLD: &str = "bailing_4TierVehicleCamera_1.1X_v1.2.1";
    const NEW: &str = "bailing_4TierVehicleCamera_1.1Z_v1.3.0";

    fn file(file_id: i64, group: i64, name: &str, category_id: i64) -> NexusModFile {
        NexusModFile { file_id, group_id: Some(group), name: name.into(), category_id, ..Default::default() }
    }
    fn files_143() -> Vec<NexusModFile> {
        vec![
            file(545, 8036034, "bailing 4TierVehicleCamera 1.1X v1.2.1", 4),
            file(569, 8036034, "bailing 4TierVehicleCamera 1.1Z v1.3.0", 1),
        ]
    }
    /// A fake V2 serving `files` for every mod (None = the lookup fails).
    fn serve(t: &TestCore, files: Option<Vec<NexusModFile>>) {
        t.net.route(move |s| fake::answer(s, &|_| files.clone()).unwrap());
    }
    fn sorted(dir: &str) -> Vec<String> {
        let mut v = fsx::read_dir_names(dir).unwrap();
        v.sort();
        v
    }
    /// What the real install step does with such an archive: land the new
    /// pak (always enabled) and record its receipt.
    fn install_new<'a>(t: &'a TestCore, mods: &'a str, mod_id: i64, fid: i64, name: &'a str) -> impl FnOnce() -> Result<()> + 'a {
        move || {
            fs::write(np::join2(mods, &format!("{name}_P.pak")), "new").unwrap();
            record_install(t, mod_id, Some(fid), &[LocalModRef { name: name.into(), mod_type: ModType::Pak }], None, fsx::now_ms())
        }
    }
    fn snapshots(t: &TestCore, mod_id: i64) -> Vec<String> {
        sorted(&np::join2(&retention_root(t), &mod_id.to_string()))
    }
    fn manifest(t: &TestCore, mod_id: i64, snap: &str) -> Value {
        let p = crate::pjoin!(retention_root(t), mod_id.to_string(), snap, "manifest.json");
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn a_renamed_pak_replaces_the_old_one_and_keeps_the_players_off() {
        let t = test_core();
        let g = test_game::make(&t);
        fs::write(np::join2(&g.mods_dir, &format!("{OLD}_P.pak.disabled")), "old").unwrap();
        t.config
            .set("nexusInstalledMods", json!([{ "modId": 143, "fileId": 545, "installedAt": 1, "version": "4", "localMods": [{ "modType": "PAK", "name": OLD }] }]))
            .unwrap();
        t.config.set("profiles", json!([{ "id": "p", "name": "Main", "enabledModFilenames": [format!("{OLD}_P.pak")] }])).unwrap();
        serve(&t, Some(files_143()));

        let run = run_update_with_state_restore(&t, 143, Some(569), install_new(&t, &g.mods_dir, 143, 569, NEW)).unwrap();
        assert!(run.was_update);
        assert_eq!(sorted(&g.mods_dir), vec![format!("{NEW}_P.pak.disabled")]);
        let receipts = read_receipts(&t);
        assert_eq!(receipts.iter().map(|r| r.file_id).collect::<Vec<_>>(), vec![Some(569)]);
        assert_eq!(receipts[0].local_mods, Some(vec![LocalModRef { name: NEW.into(), mod_type: ModType::Pak }]));
        assert_eq!(t.config.get_raw("profiles").unwrap()[0]["enabledModFilenames"], json!([format!("{NEW}_P.pak")]));
        // The outgoing version stays available for rollback, naming its successor.
        let snaps = snapshots(&t, 143);
        assert_eq!(snaps.len(), 1);
        let paks = crate::pjoin!(retention_root(&t), "143", &snaps[0], "paks");
        assert_eq!(sorted(&paks), vec![format!("{OLD}_P.pak.disabled")]);
        let m = manifest(&t, 143, &snaps[0]);
        assert_eq!((m["modId"].clone(), m["fileId"].clone(), m["supersededBy"].clone()), (json!(143), json!(545), json!(569)));
    }

    #[test]
    fn a_withdrawn_file_is_replaced_by_the_one_that_followed_it() {
        // mods/152: 514 and all its versions withdrawn, 568 in a family of its own.
        let day = |mut f: NexusModFile, day: i64| {
            f.uploaded_timestamp = json!(1_790_000_000 + day * 86_400);
            f
        };
        let files = vec![
            day(file(514, 8048088, "Bailing CharacterCamera 1.1Spooky V1.1.0", 7), 0),
            day(file(541, 8196111, "Bailing CharacterCamera 1.1X Spooky V1.1.3", 7), 11),
            day(file(568, 8196111, "Bailing CharacterCamera 1.1Z V1.1.4", 1), 23),
        ];
        let (old, new) = ("bailing_CharacterCamera_1.1Spooky", "bailing_CharacterCamera_1.1Z");
        let receipt = |fid: i64, name: &str| json!({ "modId": 152, "fileId": fid, "installedAt": 1, "localMods": [{ "modType": "PAK", "name": name }] });
        let run = |receipts: Value, paks: &[&str]| {
            let t = test_core();
            let g = test_game::make(&t);
            for pak in paks {
                fs::write(np::join2(&g.mods_dir, &format!("{pak}_P.pak")), "old").unwrap();
            }
            t.config.set("nexusInstalledMods", receipts).unwrap();
            serve(&t, Some(files.clone()));
            let run = run_update_with_state_restore(&t, 152, Some(568), install_new(&t, &g.mods_dir, 152, 568, new)).unwrap();
            let ids: Vec<_> = read_receipts(&t).iter().map(|r| r.file_id.unwrap()).collect();
            (run.was_update, sorted(&g.mods_dir), ids, snapshots(&t, 152).len())
        };
        let new_pak = format!("{new}_P.pak");
        assert_eq!(run(json!([receipt(514, old)]), &[old]), (true, vec![new_pak.clone()], vec![568], 1));
        // With a version of 568's own there, that one makes way and 514 stays.
        let both = json!([receipt(514, old), receipt(541, "cam_v3")]);
        assert_eq!(run(both, &[old, "cam_v3"]), (true, vec![format!("{old}_P.pak"), new_pak], vec![514, 568], 1));
    }

    #[test]
    fn a_hand_edited_receipt_is_updated_like_any_other() {
        // 1.x used it as it was: an installedAt of null, a version that is a
        // number, a localMods item that names no mod.
        let t = test_core();
        let g = test_game::make(&t);
        fs::write(np::join2(&g.mods_dir, &format!("{OLD}_P.pak.disabled")), "old").unwrap();
        t.config
            .set(
                "nexusInstalledMods",
                json!([{ "modId": 143, "fileId": 545, "installedAt": null, "version": 4, "localMods": [null, { "modType": "PAK", "name": OLD }] }]),
            )
            .unwrap();
        serve(&t, Some(files_143()));

        let run = run_update_with_state_restore(&t, 143, Some(569), install_new(&t, &g.mods_dir, 143, 569, NEW)).unwrap();
        assert!(run.was_update);
        // The old pak made way, the player's off came along, the outgoing
        // version was kept and its receipt retired.
        assert_eq!(sorted(&g.mods_dir), vec![format!("{NEW}_P.pak.disabled")]);
        assert_eq!(read_receipts(&t).iter().map(|r| r.file_id).collect::<Vec<_>>(), vec![Some(569)]);
        assert_eq!(snapshots(&t, 143).len(), 1);
    }

    #[test]
    fn a_different_variant_leaves_the_installed_one_alone() {
        let t = test_core();
        let g = test_game::make(&t);
        fs::write(np::join2(&g.mods_dir, "BoB2x_P.pak"), "client").unwrap();
        t.config
            .set("nexusInstalledMods", json!([{ "modId": 34, "fileId": 307, "installedAt": 1, "localMods": [{ "modType": "PAK", "name": "BoB2x" }] }]))
            .unwrap();
        serve(&t, Some(vec![file(307, 301456, "Beast of Burden Enhancement2x", 1), file(558, 301468, "BACKPACK50", 1)]));
        let run = run_update_with_state_restore(&t, 34, Some(558), install_new(&t, &g.mods_dir, 34, 558, "BACKPACK50")).unwrap();
        assert!(!run.was_update);
        assert_eq!(sorted(&g.mods_dir), vec!["BACKPACK50_P.pak", "BoB2x_P.pak"]);
    }

    #[test]
    fn without_the_file_list_nothing_is_removed_and_no_successor_is_claimed() {
        let t = test_core();
        let g = test_game::make(&t);
        fs::write(np::join2(&g.mods_dir, &format!("{OLD}_P.pak")), "old").unwrap();
        t.config
            .set("nexusInstalledMods", json!([{ "modId": 143, "fileId": 545, "installedAt": 1, "localMods": [{ "modType": "PAK", "name": OLD }] }]))
            .unwrap();
        serve(&t, None);
        run_update_with_state_restore(&t, 143, Some(569), install_new(&t, &g.mods_dir, 143, 569, NEW)).unwrap();
        let mut want = vec![format!("{NEW}_P.pak"), format!("{OLD}_P.pak")];
        want.sort();
        assert_eq!(sorted(&g.mods_dir), want);
        let snaps = snapshots(&t, 143);
        assert!(manifest(&t, 143, &snaps[0]).get("supersededBy").is_none());
        assert!(crate::test_util::log_text(&t).contains("update-flow: file list unavailable for receipt selection: V2 HTTP 503"));
        // Unconfirmed: the old receipt stays for the update checker's sweep.
        assert_eq!(read_receipts(&t).iter().map(|r| r.file_id).collect::<Vec<_>>(), vec![Some(545), Some(569)]);
    }

    #[test]
    fn a_failed_install_drops_its_snapshot_and_passes_the_error_on() {
        let t = test_core();
        let g = test_game::make(&t);
        fs::write(np::join2(&g.mods_dir, "Cool_P.pak"), "old").unwrap();
        t.config
            .set("nexusInstalledMods", json!([{ "modId": 7, "fileId": 1, "installedAt": 1, "localMods": [{ "modType": "PAK", "name": "Cool" }] }]))
            .unwrap();
        serve(&t, Some(vec![file(1, 9, "Cool", 1), file(2, 9, "Cool", 1)]));
        let err = run_update_with_state_restore(&t, 7, Some(2), || -> Result<()> { Err(Error::msg("download failed")) }).err().unwrap();
        assert_eq!(err.message, "download failed");
        assert!(snapshots(&t, 7).is_empty());
        assert_eq!(fs::read_to_string(np::join2(&g.mods_dir, "Cool_P.pak")).unwrap(), "old");
        assert_eq!(read_receipts(&t).len(), 1);
    }

    #[test]
    fn needs_a_game_path() {
        let t = test_core();
        let err = run_update_with_state_restore(&t, 1, Some(1), || -> Result<()> { Ok(()) }).err().unwrap();
        assert_eq!(err.message, "Game path not set");
    }
}
