// Ported from tests/ipc/nexus-source-match.test.js and
// nexus-receipt-update.test.js, plus the config-side functions.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::fault::{self, Op};
use crate::mods_scan::test_game;
use serde_json::json;
use std::cell::Cell;
use std::fs;
use std::rc::Rc;

pub(crate) fn lm(kind: ModType, name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: kind }
}

pub(crate) fn pak(name: &str) -> LocalModRef {
    lm(ModType::Pak, name)
}

pub(crate) fn rec(mod_id: i64, file_id: Option<i64>, version: Option<&str>, lms: Option<Vec<LocalModRef>>) -> NexusInstallReceipt {
    NexusInstallReceipt {
        mod_id,
        file_id,
        installed_at: 0,
        version: Some(version.map(String::from)),
        local_mods: lms,
        ..Default::default()
    }
}

pub(crate) fn file(file_id: i64, group_id: Option<i64>, name: &str) -> NexusModFile {
    NexusModFile { file_id, group_id, name: name.into(), ..Default::default() }
}

pub(crate) fn scanned(filename: &str, kind: ModType, title: &str) -> ScannedMod {
    ScannedMod {
        id: filename.into(),
        filename: filename.into(),
        title: title.into(),
        enabled: true,
        size: 0,
        modified: String::new(),
        kind,
        subtype: None,
        hybrid: None,
        linked_paks: None,
        linked_ue4ss: None,
        path: String::new(),
        custom_name: None,
    }
}

fn ids(list: &[NexusInstallReceipt]) -> Vec<(i64, Option<i64>)> {
    list.iter().map(|r| (r.mod_id, r.file_id)).collect()
}

// --- matchSourcesToMods ---------------------------------------------------

fn source_fixture() -> (Vec<NexusInstallReceipt>, Vec<ScannedMod>) {
    (
        vec![
            rec(10, Some(100), Some("1.2"), Some(vec![pak("CoolPak")])),
            rec(20, Some(200), None, Some(vec![lm(ModType::Ue4ss, "ScriptMod")])),
        ],
        vec![
            scanned("CoolPak.pak", ModType::Pak, "Cool Pak"),
            scanned("ScriptMod", ModType::Ue4ss, "Script Mod"),
            scanned("HandMade.pak", ModType::Pak, "Hand Made"),
        ],
    )
}

fn source(filename: &str, mod_id: i64, file_id: i64, version: Option<&str>, display: &str) -> ModSource {
    ModSource {
        filename: filename.into(),
        mod_id,
        file_id: Some(file_id),
        version: version.map(String::from),
        display_name: display.into(),
    }
}

#[test]
fn maps_enabled_filenames_to_their_receipt_source() {
    let (receipts, mods) = source_fixture();
    let out = match_sources_to_mods(&receipts, &mods, &["CoolPak.pak".into(), "ScriptMod".into()]);
    assert_eq!(
        out,
        vec![
            source("CoolPak.pak", 10, 100, Some("1.2"), "Cool Pak"),
            source("ScriptMod", 20, 200, None, "Script Mod"),
        ]
    );
}

#[test]
fn omits_mods_with_no_receipt_and_normalizes_disabled() {
    let (receipts, mods) = source_fixture();
    assert!(match_sources_to_mods(&receipts, &mods, &["HandMade.pak".into()]).is_empty());
    assert_eq!(
        match_sources_to_mods(&receipts, &mods, &["CoolPak.pak.disabled".into()]),
        vec![source("CoolPak.pak", 10, 100, Some("1.2"), "Cool Pak")]
    );
    assert!(match_sources_to_mods(&[], &mods, &["x".into()]).is_empty());
    assert!(match_sources_to_mods(&receipts, &mods, &[]).is_empty());
}

// --- selectReceiptForUpdate -----------------------------------------------

fn a() -> NexusInstallReceipt {
    rec(42, Some(400), Some("1.0"), Some(vec![pak("CoolA")]))
}
fn b() -> NexusInstallReceipt {
    rec(42, Some(500), Some("1.0"), Some(vec![pak("CoolB")]))
}
fn other() -> NexusInstallReceipt {
    rec(99, Some(1), None, Some(vec![]))
}
fn files() -> Vec<NexusModFile> {
    vec![
        file(400, None, "Variant A"),
        file(401, None, "Variant A"),
        file(500, None, "Variant B"),
        file(501, None, "Variant B"),
        file(700, None, "Variant C"),
    ]
}

#[test]
fn update_target_none_without_receipts() {
    assert_eq!(select_receipt_for_update(&[other()], 42, Some(401), None), None);
    assert_eq!(select_receipt_for_update(&[], 42, Some(401), None), None);
}

#[test]
fn update_target_prefers_the_exact_receipt() {
    let list = [a(), b()];
    assert_eq!(select_receipt_for_update(&list, 42, Some(500), None), Some(1));
    assert_eq!(select_receipt_for_update(&list, 42, Some(500), Some(&files())), Some(1));
}

#[test]
fn update_target_is_the_same_family_never_a_sibling() {
    let list = [a(), b()];
    assert_eq!(select_receipt_for_update(&list, 42, Some(501), Some(&files())), Some(1));
    assert_eq!(select_receipt_for_update(&list, 42, Some(401), Some(&files())), Some(0));
    // A variant nothing installed belongs to is a fresh install.
    assert_eq!(select_receipt_for_update(&[a()], 42, Some(700), Some(&files())), None);
    assert_eq!(select_receipt_for_update(&list, 42, Some(700), Some(&files())), None);
}

#[test]
fn update_target_accepts_a_lone_legacy_receipt() {
    let legacy = rec(42, None, None, Some(vec![]));
    assert_eq!(select_receipt_for_update(&[legacy.clone()], 42, Some(401), Some(&files())), Some(0));
    assert_eq!(select_receipt_for_update(&[legacy.clone()], 42, Some(401), None), Some(0));
    assert_eq!(select_receipt_for_update(&[a(), legacy], 42, Some(700), Some(&files())), None);
}

#[test]
fn update_target_without_metadata() {
    assert_eq!(select_receipt_for_update(&[a()], 42, Some(401), None), Some(0));
    assert_eq!(select_receipt_for_update(&[a(), b()], 42, Some(401), None), None);
    assert_eq!(select_receipt_for_update(&[a(), b()], 42, Some(401), Some(&[])), None);
}

#[test]
fn update_target_by_file_group_when_every_version_is_renamed() {
    // mods/143
    let installed = rec(143, Some(545), None, Some(vec![pak("bailing_4TierVehicleCamera_1.1X_v1.2.1")]));
    let files = [
        file(545, Some(8036034), "bailing 4TierVehicleCamera 1.1X v1.2.1"),
        file(569, Some(8036034), "bailing 4TierVehicleCamera 1.1Z v1.3.0"),
    ];
    assert_eq!(select_receipt_for_update(&[installed], 143, Some(569), Some(&files)), Some(0));
}

#[test]
fn update_target_in_the_incoming_group_never_a_sibling_variant() {
    // mods/34
    let client2x = rec(34, Some(307), None, Some(vec![pak("BoB2x")]));
    let server2x = rec(34, Some(147), None, Some(vec![pak("BoB2xServer")]));
    let files = [
        file(307, Some(301456), "Beast of Burden Enhancement2x"),
        file(147, Some(301462), "Beast of Burden Enhancement2X FOR SERVER"),
        file(555, Some(301462), "Beast of Burden Enhancement 90 FOR SERVER"),
        file(558, Some(301468), "BACKPACK50"),
    ];
    let list = [client2x, server2x];
    assert_eq!(select_receipt_for_update(&list, 34, Some(555), Some(&files)), Some(1));
    assert_eq!(select_receipt_for_update(&list, 34, Some(558), Some(&files)), None);
}

// --- supersedeReceiptIn ---------------------------------------------------

fn new_a() -> NexusInstallReceipt {
    rec(42, Some(401), Some("1.5"), Some(vec![pak("CoolA")]))
}

#[test]
fn supersede_retires_exactly_the_old_receipt() {
    let out = supersede_receipt_in(&[a(), b(), new_a(), other()], 42, Some(400), Some(401), &[]).unwrap();
    assert_eq!(ids(&out), vec![(42, Some(500)), (42, Some(401)), (99, Some(1))]);
}

#[test]
fn supersede_moves_claim_linked_entries() {
    let mut claimed = a();
    claimed.local_mods.as_mut().unwrap().push(pak("CoolAddon"));
    let out = supersede_receipt_in(&[claimed, new_a()], 42, Some(400), Some(401), &[]).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].local_mods, Some(vec![pak("CoolA"), pak("CoolAddon")]));
}

#[test]
fn supersede_needs_both_receipts() {
    assert_eq!(supersede_receipt_in(&[a()], 42, Some(400), Some(401), &[]), None);
    assert_eq!(supersede_receipt_in(&[new_a()], 42, Some(400), Some(401), &[]), None);
    assert_eq!(supersede_receipt_in(&[a(), new_a()], 42, Some(400), Some(400), &[]), None);
}

#[test]
fn supersede_retires_a_legacy_null_receipt() {
    let legacy = rec(42, None, None, Some(vec![]));
    let out = supersede_receipt_in(&[legacy, new_a()], 42, None, Some(401), &[]).unwrap();
    assert_eq!(ids(&out), vec![(42, Some(401))]);
}

#[test]
fn supersede_dedupes_across_load_order_prefixes_and_honors_except() {
    let old = rec(42, Some(400), None, Some(vec![pak("z1_CoolA")]));
    let out = supersede_receipt_in(&[old, new_a()], 42, Some(400), Some(401), &[]).unwrap();
    assert_eq!(out[0].local_mods, Some(vec![pak("CoolA")]));

    let old = rec(42, Some(400), None, Some(vec![pak("CoolA"), pak("Gone")]));
    let out = supersede_receipt_in(&[old, new_a()], 42, Some(400), Some(401), &[pak("gone")]).unwrap();
    assert_eq!(out[0].local_mods, Some(vec![pak("CoolA")]));
}

// --- mergeInstallReceipt --------------------------------------------------

#[test]
fn merge_upserts_by_mod_and_file() {
    let out = merge_install_receipt(&[a(), b()], 42, Some(400), &[pak("CoolA")], Some("2.0"), 123);
    assert_eq!(ids(&out), vec![(42, Some(500)), (42, Some(400))]);
    assert_eq!(out[1].version_str(), Some("2.0"));
    assert_eq!(out[1].installed_at, 123);
}

#[test]
fn merge_absorbs_a_null_receipt_tracking_the_same_files() {
    let null_r = rec(42, None, None, Some(vec![pak("CoolA"), pak("ClaimedAddon")]));
    let out = merge_install_receipt(&[null_r, b()], 42, Some(401), &[pak("CoolA")], None, 2);
    assert_eq!(out.iter().map(|r| r.file_id).collect::<Vec<_>>(), vec![Some(500), Some(401)]);
    assert_eq!(out[1].local_mods, Some(vec![pak("CoolA"), pak("ClaimedAddon")]));
}

#[test]
fn merge_keeps_a_null_receipt_of_other_files() {
    let null_r = rec(42, None, None, Some(vec![pak("Unrelated")]));
    let out = merge_install_receipt(&[null_r], 42, Some(401), &[pak("CoolA")], None, 2);
    assert_eq!(out.iter().map(|r| r.file_id).collect::<Vec<_>>(), vec![None, Some(401)]);
}

#[test]
fn merge_absorption_matches_across_prefixes() {
    let null_r = rec(42, None, None, Some(vec![pak("z1_Cool")]));
    let out = merge_install_receipt(&[null_r], 42, Some(401), &[pak("Cool")], None, 2);
    assert_eq!(ids(&out), vec![(42, Some(401))]);
    assert_eq!(out[0].local_mods, Some(vec![pak("Cool")]));
}

#[test]
fn merge_absorbs_a_pre_local_mods_legacy_receipt() {
    let legacy = rec(42, None, None, None);
    let out = merge_install_receipt(&[legacy], 42, Some(401), &[pak("CoolA")], None, 2);
    assert_eq!(ids(&out), vec![(42, Some(401))]);
}

#[test]
fn a_null_file_install_absorbs_nothing() {
    let null_r = rec(42, None, None, Some(vec![pak("CoolA")]));
    let out = merge_install_receipt(&[null_r], 42, None, &[pak("CoolA")], None, 2);
    assert_eq!(ids(&out), vec![(42, None)]);
    assert_eq!(out[0].installed_at, 2);
    // Written the TS way: version null, localMods an array.
    let v = serde_json::to_value(&out[0]).unwrap();
    assert_eq!(v, json!({ "modId": 42, "fileId": null, "installedAt": 2, "version": null, "localMods": [{ "name": "CoolA", "modType": "PAK" }] }));
}

// --- selectReceiptForRollback ---------------------------------------------

#[test]
fn rollback_target_rules() {
    let list = [a(), b()];
    // 1. the named successor
    assert_eq!(select_receipt_for_rollback(&list, 42, Some(500), &[pak("Old")]).unwrap(), Some(1));
    // 2. the one tracking the snapshot's files (prefix-aware)
    assert_eq!(select_receipt_for_rollback(&list, 42, None, &[pak("z1_CoolB")]).unwrap(), Some(1));
    // a successor that is gone: only the saved files come back
    assert_eq!(select_receipt_for_rollback(&list, 42, Some(999), &[pak("Old")]).unwrap(), None);
    // 3. an old snapshot that doesn't say: a lone receipt
    assert_eq!(select_receipt_for_rollback(&[a()], 42, None, &[pak("Renamed")]).unwrap(), Some(0));
    assert_eq!(select_receipt_for_rollback(&[other()], 42, None, &[pak("x")]).unwrap(), None);
    let e = select_receipt_for_rollback(&list, 42, None, &[pak("Renamed")]).unwrap_err();
    assert!(e.message.starts_with("Several files of this mod page are installed"));
}

// --- mergeLinkIntoReceipts ------------------------------------------------

#[test]
fn link_adds_to_the_right_receipt() {
    // No file chosen: the page's first receipt; a real install's info stays.
    let out = merge_link_into_receipts(&[a()], 42, &pak("Hand"), None, None, 9);
    assert_eq!(out[0].local_mods, Some(vec![pak("CoolA"), pak("Hand")]));
    assert_eq!(out[0].file_id, Some(400));
    // Linking the same mod twice adds it once.
    let again = merge_link_into_receipts(&out, 42, &pak("Hand"), None, None, 9);
    assert_eq!(again, out);
    // A chosen file fills a fileId-less receipt's id and version.
    let legacy = rec(42, None, None, Some(vec![]));
    let out = merge_link_into_receipts(&[legacy], 42, &pak("Hand"), Some(401), Some("1.5"), 9);
    assert_eq!((out[0].file_id, out[0].version_str()), (Some(401), Some("1.5")));
    // ...but never another variant's receipt: a new receipt instead.
    let out = merge_link_into_receipts(&[b()], 42, &pak("Hand"), Some(401), Some("1.5"), 9);
    assert_eq!(ids(&out), vec![(42, Some(500)), (42, Some(401))]);
    assert_eq!(out[1].installed_at, 9);
    assert_eq!(out[1].local_mods, Some(vec![pak("Hand")]));
}

// --- keys / flatten -------------------------------------------------------

#[test]
fn keys_and_flatten() {
    assert_eq!(local_mod_key(&scanned("z1_Cool_P.pak.disabled", ModType::Pak, "")), Some("PAK:z1_Cool".into()));
    assert_eq!(local_mod_key(&scanned("Cool.UTOC", ModType::Pak, "")), Some("PAK:Cool".into()));
    assert_eq!(local_mod_key(&scanned("Lua", ModType::Ue4ss, "")), Some("UE4SS:Lua".into()));
    assert_eq!(local_mod_key(&scanned(".pak", ModType::Pak, "")), None);
    let landed = flatten_landed_mods(&[
        InstalledArchive { name: "a.zip".into(), kind: "zip".into(), mods: vec![pak("A"), pak("")] },
        InstalledArchive { name: "b.zip".into(), kind: "zip".into(), mods: vec![lm(ModType::Ue4ss, "B")] },
    ]);
    assert_eq!(landed, vec![pak("A"), lm(ModType::Ue4ss, "B")]);
}

// --- config side ----------------------------------------------------------

#[test]
fn installed_list_is_pruned_against_the_scan() {
    let t = test_core();
    let g = test_game::make(&t);
    fs::write(crate::pjoin!(&g.mods_dir, "Kept_P.pak"), "x").unwrap();
    let receipts = vec![
        rec(1, Some(10), None, Some(vec![pak("Kept")])),
        rec(2, Some(20), None, Some(vec![pak("Gone")])),
        rec(3, None, None, None),
        rec(4, Some(40), None, Some(vec![])),
    ];
    write_receipts(&t, &receipts).unwrap();
    let got = get_installed_mods(&t).unwrap();
    assert_eq!(got.iter().map(|r| r.mod_id).collect::<Vec<_>>(), vec![1, 3]);
    assert_eq!(read_receipts(&t).len(), 2);

    // Nothing on disk at all: can't verify, nothing pruned.
    fs::remove_file(crate::pjoin!(&g.mods_dir, "Kept_P.pak")).unwrap();
    crate::mods_scan::invalidate_cache(&t);
    write_receipts(&t, &receipts).unwrap();
    assert_eq!(get_installed_mods(&t).unwrap().len(), 4);
    assert_eq!(read_receipts(&t).len(), 4);
}

#[test]
fn record_supersede_forget_round_trip() {
    let t = test_core();
    record_install(&t, 42, Some(400), &[pak("CoolA")], Some("1.0"), 5).unwrap();
    record_install(&t, 42, Some(401), &[pak("CoolA")], Some("1.5"), 6).unwrap();
    supersede_receipt(&t, 42, Some(400), Some(401), &[]).unwrap();
    assert_eq!(ids(&read_receipts(&t)), vec![(42, Some(401))]);
    // Unknown entries in the stored list are left out, not fatal.
    let mut raw = t.config.get_raw("nexusInstalledMods").unwrap();
    raw.as_array_mut().unwrap().push(json!(null));
    raw.as_array_mut().unwrap().push(json!({ "modId": 7, "fileId": 70, "localMods": [], "custom": true }));
    t.config.set("nexusInstalledMods", raw).unwrap();
    let list = read_receipts(&t);
    assert_eq!(ids(&list), vec![(42, Some(401)), (7, Some(70))]);
    assert_eq!(list[1].extra.get("custom"), Some(&json!(true)));
    forget_installed(&t, 42).unwrap();
    assert_eq!(ids(&read_receipts(&t)), vec![(7, Some(70))]);
}

// --- a hand-edited stored list ------------------------------------------------

fn set_stored(t: &TestCore, list: Value) {
    t.config.set("nexusInstalledMods", list).unwrap();
}

fn stored(t: &TestCore) -> Value {
    t.config.get_raw("nexusInstalledMods").unwrap()
}

/// Counts the config saves from here on. `unreadable`: a folder whose
/// listing fails (an antivirus lock, say).
fn watch_saves(unreadable: Option<String>) -> (fault::Guard, Rc<Cell<u32>>) {
    let saves = Rc::new(Cell::new(0));
    let s = saves.clone();
    let unreadable = unreadable.map(|d| d.to_lowercase());
    let guard = fault::set(move |op, a, to| {
        if op == Op::ReadDir && unreadable.as_deref() == Some(a.to_lowercase().as_str()) {
            return fault::os(32);
        }
        if op == Op::Rename && to.is_some_and(|to| to.ends_with("config.json")) {
            s.set(s.get() + 1);
        }
        None
    });
    (guard, saves)
}

/// The stored list in short: an entry's "tag", else its modId.
fn stored_tags(t: &TestCore) -> Vec<String> {
    let list = t.config.get_raw("nexusInstalledMods").unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v.get("tag").and_then(Value::as_str).map(String::from).unwrap_or_else(|| v["modId"].to_string()))
        .collect()
}

#[test]
fn hand_edited_receipts_are_used_and_written_back_as_they_were_stored() {
    let t = test_core();
    // 1.x used these as they were: a version that is a number, an installedAt
    // of null beside a localMods item it skipped, `localMods: null`.
    let x = json!({ "tag": "x", "modId": 5, "fileId": 50, "installedAt": 1, "version": 2, "localMods": [{ "name": "Five", "modType": "PAK" }] });
    let y = json!({ "tag": "y", "modId": 6, "fileId": 60, "installedAt": null, "localMods": [{ "name": "Six", "modType": "PAK" }, null] });
    let z = json!({ "tag": "z", "modId": 44, "fileId": null, "installedAt": 1, "localMods": null });
    // No receipts: a modId, or a fileId, that isn't a number.
    let p = json!({ "tag": "p", "modId": "7", "fileId": 70 });
    let q = json!({ "tag": "q", "modId": 8, "fileId": "80", "localMods": [] });
    set_stored(
        &t,
        json!([
            { "modId": 42, "fileId": 400, "installedAt": 1, "localMods": [{ "name": "CoolA", "modType": "PAK" }] },
            x,
            p,
            { "modId": 43, "fileId": 430, "installedAt": 1, "localMods": [{ "name": "Other", "modType": "PAK" }] },
            y,
            null,
            q,
            z,
        ]),
    );
    let list = read_receipts(&t);
    assert_eq!(ids(&list), vec![(42, Some(400)), (5, Some(50)), (43, Some(430)), (6, Some(60)), (44, None)]);
    assert_eq!((list[1].version_str(), list[3].installed_at, list[3].local_mods.clone()), (None, 0, Some(vec![pak("Six")])));
    assert_eq!(list[4].local_mods, Some(vec![]));

    // An install: `localMods: null` has no files to absorb (1.x kept it),
    // the empty entry goes as 1.x's install dropped it, the rest stays as
    // stored and where it was.
    record_install(&t, 44, Some(440), &[pak("New")], None, 7).unwrap();
    assert_eq!(stored_tags(&t), vec!["42", "x", "p", "43", "y", "q", "z", "44"]);
    let raw = stored(&t);
    assert_eq!((&raw[1], &raw[2], &raw[4], &raw[5], &raw[6]), (&x, &p, &y, &q, &z));

    // A receipt retired in front of them: they keep their place after the
    // receipt before it.
    record_install(&t, 43, Some(431), &[pak("Other")], None, 8).unwrap();
    supersede_receipt(&t, 43, Some(430), Some(431), &[]).unwrap();
    assert_eq!(stored_tags(&t), vec!["42", "x", "p", "y", "q", "z", "44", "43"]);
    // With none before them they come first.
    forget_installed(&t, 42).unwrap();
    assert_eq!(stored_tags(&t), vec!["x", "p", "y", "q", "z", "44", "43"]);
    let raw = stored(&t);
    assert_eq!((&raw[0], &raw[1], &raw[2], &raw[3], &raw[4]), (&x, &p, &y, &q, &z));

    // A link adds to what was stored: the item 1.x skipped stays before the
    // new one, the installedAt of null stays null.
    write_receipts(&t, &merge_link_into_receipts(&read_receipts(&t), 6, &pak("Hand"), None, None, 9)).unwrap();
    assert_eq!(
        stored(&t)[2],
        json!({ "tag": "y", "modId": 6, "fileId": 60, "installedAt": null, "localMods": [{ "name": "Six", "modType": "PAK" }, null, { "name": "Hand", "modType": "PAK" }] })
    );
    // Linked with a file, `localMods: null` takes the list, the file and the
    // version; its installedAt stays.
    write_receipts(&t, &merge_link_into_receipts(&read_receipts(&t), 44, &pak("Zed"), Some(441), Some("1.1"), 9)).unwrap();
    let z_now = json!({ "tag": "z", "modId": 44, "fileId": 441, "installedAt": 1, "localMods": [{ "name": "Zed", "modType": "PAK" }], "version": "1.1" });
    assert_eq!(stored(&t)[4].to_string(), z_now.to_string());
}

#[test]
fn an_install_absorbs_a_hand_edited_file_less_receipt_as_1x_did() {
    let t = test_core();
    // installedAt null: 1.x took the concrete install's place for it like
    // for any other fileId-less receipt of the same files.
    set_stored(&t, json!([{ "modId": 44, "fileId": null, "installedAt": null, "localMods": [{ "name": "A_P.pak", "modType": "PAK" }] }]));
    record_install(&t, 44, Some(570), &[pak("A_P.pak")], None, 7).unwrap();
    assert_eq!(
        stored(&t),
        json!([{ "modId": 44, "fileId": 570, "installedAt": 7, "version": null, "localMods": [{ "name": "A_P.pak", "modType": "PAK" }] }])
    );
    // Only the page's first fileId-less entry is looked at (an empty fileId
    // is one too), the rest stays; a legacy one is absorbed with nothing to
    // carry. The rollback's commit writes the same way.
    set_stored(
        &t,
        json!([
            { "tag": "legacy", "modId": 44, "fileId": null, "installedAt": null },
            { "tag": "second", "modId": 44, "fileId": "", "localMods": [{ "name": "B", "modType": "PAK" }] },
        ]),
    );
    let merged = merge_install_receipt(&read_receipts(&t), 44, Some(570), &[pak("B")], None, 7);
    write_merged_install(&t, &merged).unwrap();
    assert_eq!(stored_tags(&t), vec!["second", "44"]);
    assert_eq!(stored(&t)[0]["fileId"], json!(""));
}

#[test]
fn the_prune_judges_every_stored_entry_by_its_files_as_1x_did() {
    let t = test_core();
    let g = test_game::make(&t);
    fs::write(crate::pjoin!(&g.mods_dir, "Five_P.pak"), "x").unwrap();
    fs::write(crate::pjoin!(&g.mods_dir, "Six_P.pak"), "x").unwrap();
    let here = json!({ "tag": "here", "modId": 5, "installedAt": null, "localMods": [null, { "name": "Five", "modType": "PAK" }] });
    // 1.x's `${lm.modType}:${lm.name}` reads ["PAK"] as PAK.
    let listed = json!({ "tag": "listed", "modId": 6, "fileId": 60, "localMods": [{ "name": "Six", "modType": ["PAK"] }] });
    let legacy = json!({ "tag": "legacy", "modId": "9" });
    set_stored(
        &t,
        json!([
            // A file still on disk keeps it, whatever else is odd about it.
            here,
            listed,
            { "tag": "gone", "modId": 7, "installedAt": null, "localMods": [{ "name": "Seven", "modType": "PAK" }] },
            { "tag": "null", "modId": 7, "installedAt": 1, "localMods": null },
            { "tag": "empty", "modId": "8", "localMods": [] },
            // Nothing to check it by: it stays.
            legacy,
            null,
            { "modId": 10, "fileId": 100, "installedAt": 1, "localMods": [{ "name": "Ten", "modType": "PAK" }] },
        ]),
    );
    let (_g, saves) = watch_saves(None);
    assert_eq!(ids(&get_installed_mods(&t).unwrap()), vec![(5, None), (6, Some(60))]);
    assert_eq!(stored(&t), json!([here, listed, legacy]));
    assert_eq!(saves.get(), 1);
    // Nothing more to prune: nothing is written.
    get_installed_mods(&t).unwrap();
    assert_eq!(saves.get(), 1);
}

#[test]
fn a_partial_scan_keeps_every_receipt_and_writes_nothing() {
    // bugfix-A2-pak-scan.test.js: the UE4SS Mods folder can't be read (an AV
    // lock, say) while a pak is listed.
    let t = test_core();
    let g = test_game::make(&t);
    fs::write(crate::pjoin!(&g.mods_dir, "Pakky_P.pak"), "x").unwrap();
    set_stored(
        &t,
        json!([
            { "modId": 1, "fileId": 10, "installedAt": 1, "localMods": [{ "name": "LuaMod", "modType": "UE4SS" }] },
            { "modId": 2, "fileId": 20, "installedAt": 1, "localMods": [{ "name": "Pakky_P.pak", "modType": "PAK" }] },
        ]),
    );
    let (_g, saves) = watch_saves(Some(g.ue4ss_mods.clone()));
    assert_eq!(get_installed_mods(&t).unwrap().iter().map(|r| r.mod_id).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(saves.get(), 0);
    assert!(crate::test_util::log_text(&t).contains("nexus getInstalledMods: scan was partial, skipping receipt prune"));
}
