// Ported from tests/ipc/nexus-update-checker.test.js, plus check_updates
// against a fake V2 endpoint.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::mods_scan::test_game;
use crate::nexus_v2::fake;
use crate::types::{parse_date_ms, LocalModRef, ModType};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn f(file_id: i64, name: &str, version: &str, category_id: i64, uploaded: Value) -> NexusModFile {
    NexusModFile {
        file_id,
        name: name.into(),
        version: version.into(),
        category_id,
        uploaded_timestamp: uploaded,
        ..Default::default()
    }
}
fn grouped(mut file: NexusModFile, group: i64, category_name: &str) -> NexusModFile {
    file.group_id = Some(group);
    file.category_name = category_name.into();
    file
}
fn iso(s: &str) -> Value {
    json!(s)
}
/// V2 sends unix seconds.
fn secs(s: &str) -> Value {
    json!((parse_date_ms(s).unwrap() / 1000.0) as i64)
}
fn rec(file_id: Option<i64>) -> NexusInstallReceipt {
    NexusInstallReceipt { mod_id: 1, file_id, ..Default::default() }
}
fn rec_v(file_id: Option<i64>, version: &str) -> NexusInstallReceipt {
    NexusInstallReceipt { version: Some(Some(version.into())), ..rec(file_id) }
}

fn old_main() -> NexusModFile {
    f(100, "", "1.0", 1, iso("2024-01-01T00:00:00Z"))
}
fn new_main() -> NexusModFile {
    f(200, "", "1.5", 1, iso("2024-06-01T00:00:00Z"))
}
fn optional() -> NexusModFile {
    let mut o = f(300, "", "9.9", 4, iso("2024-12-01T00:00:00Z"));
    o.category_name = "Optional".into();
    o
}

#[test]
fn a_specific_file_against_newer_main_files() {
    let v = evaluate_outdated(&rec(Some(100)), &[old_main(), new_main()]);
    assert_eq!(v, OutdatedVerdict { outdated: true, latest_file_id: Some(200), latest_version: Some("1.5".into()), current_version: Some("1.0".into()) });
    let v = evaluate_outdated(&rec(Some(200)), &[old_main(), new_main()]);
    assert!(!v.outdated);
    assert_eq!(v.current_version.as_deref(), Some("1.5"));
    let v = evaluate_outdated(&rec(Some(200)), &[old_main(), new_main(), optional()]);
    assert!(!v.outdated);
    assert_eq!(v.latest_file_id, Some(200));
    // Gone from the list: no successor guessed.
    let v = evaluate_outdated(&rec_v(Some(50), "0.9"), &[old_main(), new_main()]);
    assert!(!v.outdated);
    assert_eq!(v.current_version.as_deref(), Some("0.9"));
}

#[test]
fn variants_on_one_page_are_not_each_others_updates() {
    let mine = f(10, "Backpack50", "1.0", 1, iso("2024-01-01T00:00:00Z"));
    let other = f(20, "Beast of Burden", "1.0", 1, iso("2024-09-01T00:00:00Z"));
    assert!(!evaluate_outdated(&rec(Some(10)), &[mine.clone(), other]).outdated);
    let updated = f(30, "Backpack50", "1.1", 1, iso("2024-09-01T00:00:00Z"));
    let other = f(20, "Beast of Burden", "2.0", 1, iso("2024-12-01T00:00:00Z"));
    let v = evaluate_outdated(&rec(Some(10)), &[mine, updated, other]);
    assert!(v.outdated);
    assert_eq!(v.latest_file_id, Some(30));
}

#[test]
fn a_file_less_receipt_against_its_install_date() {
    let at = |s: &str| NexusInstallReceipt { installed_at: parse_date_ms(s).unwrap() as i64, ..rec(None) };
    let v = evaluate_outdated(&at("2024-03-01T00:00:00Z"), &[old_main(), new_main()]);
    assert!(v.outdated);
    assert_eq!(v.latest_version.as_deref(), Some("1.5"));
    assert!(!evaluate_outdated(&at("2024-07-01T00:00:00Z"), &[old_main(), new_main()]).outdated);
}

fn vehicle_cam() -> Vec<NexusModFile> {
    vec![
        grouped(f(472, "Bailing 4 TierVehicleCamera 1.1EB03 V1.0.0", "1", 7, secs("2026-09-27T08:05:00Z")), 8036034, "ARCHIVED"),
        grouped(f(515, "bailing 4TierVehicleCamera 1.1Spooky v1.1.0", "2", 7, secs("2026-10-20T05:03:00Z")), 8036034, "ARCHIVED"),
        grouped(f(540, "bailing 4TierVehicleCamera 1.1X v1.2.0", "3", 7, secs("2026-10-31T01:53:00Z")), 8036034, "ARCHIVED"),
        grouped(f(545, "bailing 4TierVehicleCamera 1.1X v1.2.1", "4", 4, secs("2026-11-04T11:37:00Z")), 8036034, "OLD_VERSION"),
        grouped(f(569, "bailing 4TierVehicleCamera 1.1Z v1.3.0", "5", 1, secs("2026-11-12T09:15:00Z")), 8036034, "MAIN"),
    ]
}

fn backpack_page() -> Vec<NexusModFile> {
    vec![
        grouped(f(307, "Beast of Burden Enhancement2x", "1.03.B", 1, secs("2026-04-05T00:00:00Z")), 301456, "MAIN"),
        grouped(f(308, "Beast of Burden Enhancement3x", "1.03.B", 1, secs("2026-04-05T00:00:00Z")), 301459, "MAIN"),
        grouped(f(147, "Beast of Burden Enhancement2X FOR SERVER", "1.0-1", 4, secs("2026-02-13T00:00:00Z")), 301462, "OLD_VERSION"),
        grouped(f(321, "Beast of Burden Enhancement 90 FOR SERVER", "1.03.B", 7, secs("2026-04-08T00:00:00Z")), 301462, "ARCHIVED"),
        grouped(f(555, "Beast of Burden Enhancement 90 FOR SERVER", "1.1C", 3, secs("2026-11-10T00:00:00Z")), 301462, "OPTIONAL"),
        grouped(f(558, "BACKPACK50", "1.1C", 1, secs("2026-11-10T00:00:00Z")), 301468, "MAIN"),
    ]
}

#[test]
fn nexus_file_groups_follow_renamed_versions() {
    let v = evaluate_outdated(&rec(Some(545)), &vehicle_cam());
    assert_eq!(v, OutdatedVerdict { outdated: true, latest_file_id: Some(569), latest_version: Some("5".into()), current_version: Some("4".into()) });
    let v = evaluate_outdated(&rec(Some(540)), &vehicle_cam());
    assert!(v.outdated);
    assert_eq!(v.latest_file_id, Some(569));
    assert!(!evaluate_outdated(&rec(Some(569)), &vehicle_cam()).outdated);

    let v = evaluate_outdated(&rec(Some(307)), &backpack_page());
    assert!(!v.outdated);
    assert_eq!(v.latest_file_id, Some(307));
    let v = evaluate_outdated(&rec(Some(147)), &backpack_page());
    assert!(v.outdated);
    assert_eq!((v.latest_file_id, v.latest_version.as_deref()), (Some(555), Some("1.1C")));
}

#[test]
fn withdrawn_uploads_are_never_the_update_but_same_name_reuploads_are() {
    let mine = grouped(f(1, "X v1", "1", 4, secs("2026-01-01T00:00:00Z")), 9, "");
    let pulled = grouped(f(2, "X v2", "2", 7, secs("2026-02-01T00:00:00Z")), 9, "ARCHIVED");
    assert!(!evaluate_outdated(&rec(Some(1)), &[mine, pulled]).outdated);
    let v1 = grouped(f(10, "Cool Mod", "1.0", 4, secs("2026-01-01T00:00:00Z")), 100, "");
    let v2 = grouped(f(11, "Cool Mod", "2.0", 1, secs("2026-03-01T00:00:00Z")), 200, "");
    let v = evaluate_outdated(&rec(Some(10)), &[v1, v2]);
    assert!(v.outdated);
    assert_eq!(v.latest_file_id, Some(11));
}

/// mods/152: the author twice went on under a new file, which Nexus connects
/// to nothing, and withdrew the old ones.
fn character_cam() -> Vec<NexusModFile> {
    vec![
        grouped(f(485, "Bailing CharacterCamera 1.1EB03 V1.0.1 P", "1", 7, secs("2026-09-29T09:01:00Z")), 8048088, "ARCHIVED"),
        grouped(f(514, "Bailing CharacterCamera 1.1Spooky V1.1.0", "2", 7, secs("2026-10-20T02:28:00Z")), 8048088, "ARCHIVED"),
        grouped(f(516, "Bailing CharacterCamera 1.1A Spooky V1.1.1", "1", 4, secs("2026-10-20T06:15:00Z")), 8196111, "OLD_VERSION"),
        grouped(f(541, "Bailing CharacterCamera 1.1X Spooky V1.1.3", "3", 7, secs("2026-10-31T01:56:00Z")), 8196111, "ARCHIVED"),
        grouped(f(568, "Bailing CharacterCamera 1.1Z V1.1.4", "4", 1, secs("2026-11-12T09:10:00Z")), 8196111, "MAIN"),
    ]
}

#[test]
fn a_file_withdrawn_with_all_its_versions_is_updated_to_the_one_that_followed() {
    for (installed, version) in [(485, "1"), (514, "2"), (516, "1"), (541, "3")] {
        let v = evaluate_outdated(&rec(Some(installed)), &character_cam());
        let want = OutdatedVerdict { outdated: true, latest_file_id: Some(568), latest_version: Some("4".into()), current_version: Some(version.into()) };
        assert_eq!(v, want, "{installed}");
    }
    assert!(!evaluate_outdated(&rec(Some(568)), &character_cam()).outdated);
}

#[test]
fn edge_cases() {
    assert!(!evaluate_outdated(&rec(Some(100)), &[]).outdated);
    let a = f(1, "", "a", 4, iso("2024-01-01T00:00:00Z"));
    let b = f(2, "", "b", 4, iso("2024-06-01T00:00:00Z"));
    let v = evaluate_outdated(&rec(Some(1)), &[a, b]);
    assert!(v.outdated);
    assert_eq!(v.latest_file_id, Some(2));
}

// --- check_updates ------------------------------------------------------------

type Files = Arc<Mutex<HashMap<i64, Option<Vec<NexusModFile>>>>>;

/// A fake V2 serving `files` per mod id (None = that mod's lookup fails).
fn serve(t: &TestCore, files: &[(i64, Option<Vec<NexusModFile>>)]) -> Files {
    let map: Files = Arc::new(Mutex::new(files.iter().cloned().collect()));
    let m2 = map.clone();
    t.net.route(move |s| {
        let m = m2.lock().unwrap();
        fake::answer(s, &|id| m.get(&id).cloned().flatten()).unwrap()
    });
    map
}

fn pak(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Pak }
}

fn store(t: &TestCore, v: Value) {
    t.config.set("nexusInstalledMods", v).unwrap();
}

#[test]
fn no_receipts_stores_an_empty_check() {
    let t = test_core();
    let p = check_updates(&t, false).unwrap();
    assert!(p.results.is_empty());
    assert_eq!(cached(&t).unwrap(), p);
    assert!(t.net.urls().is_empty());
}

#[test]
fn results_name_the_files_on_disk_and_the_throttle_holds() {
    let t = test_core();
    let g = test_game::make(&t);
    std::fs::write(crate::pjoin!(&g.mods_dir, "Cool_P.pak.disabled"), "x").unwrap();
    store(&t, json!([{ "modId": 5, "fileId": 100, "installedAt": 1, "localMods": [{ "name": "Cool", "modType": "PAK" }] }]));
    serve(&t, &[(5, Some(vec![old_main(), new_main()]))]);
    let p = check_updates(&t, false).unwrap();
    assert_eq!(
        p.results,
        vec![UpdateCheckResult {
            mod_id: 5,
            outdated: true,
            affected_filenames: vec!["Cool_P.pak.disabled".into()],
            latest_file_id: Some(Some(200)),
            latest_version: Some(Some("1.5".into())),
            current_version: Some(Some("1.0".into())),
            error: None,
        }]
    );
    let calls = t.net.urls().len();
    // Within 6 hours the stored result is the answer; a forced check asks again.
    assert_eq!(check_updates(&t, false).unwrap(), p);
    assert_eq!(t.net.urls().len(), calls);
    check_updates(&t, true).unwrap();
    assert_eq!(t.net.urls().len(), calls + 1);
}

#[test]
fn a_hand_edited_receipt_is_checked_as_1x_read_it() {
    // A date for installedAt (1.x's toTime read it), a version that is a
    // number (no version), an item that names no mod beside one that does.
    let t = test_core();
    let g = test_game::make(&t);
    std::fs::write(crate::pjoin!(&g.mods_dir, "Cool_P.pak"), "x").unwrap();
    store(
        &t,
        json!([{ "modId": 5, "fileId": null, "installedAt": "2024-03-01T00:00:00Z", "version": 3, "localMods": [{ "name": "Old" }, { "name": "Cool", "modType": "PAK" }] }]),
    );
    serve(&t, &[(5, Some(vec![old_main(), new_main()]))]);
    let p = check_updates(&t, true).unwrap();
    assert_eq!(
        p.results,
        vec![UpdateCheckResult {
            mod_id: 5,
            outdated: true,
            affected_filenames: vec!["Cool_P.pak".into()],
            latest_file_id: Some(Some(200)),
            latest_version: Some(Some("1.5".into())),
            current_version: Some(None),
            error: None,
        }]
    );
    // Installed after the newest upload: up to date.
    store(&t, json!([{ "modId": 5, "installedAt": "2024-07-01T00:00:00Z", "localMods": [] }]));
    assert!(!check_updates(&t, true).unwrap().results[0].outdated);
}

#[test]
fn an_outage_keeps_the_last_good_result() {
    let t = test_core();
    store(&t, json!([{ "modId": 5, "fileId": 100, "localMods": [] }]));
    let files = serve(&t, &[(5, Some(vec![old_main(), new_main()]))]);
    let good = check_updates(&t, true).unwrap();
    files.lock().unwrap().insert(5, None);
    assert_eq!(check_updates(&t, true).unwrap(), good);
    assert!(crate::test_util::log_text(&t).contains("Update check failed for mod 5: V2 HTTP 503"));

    // With nothing stored before, the errors are the result.
    let t = test_core();
    store(&t, json!([{ "modId": 5, "fileId": 100, "localMods": [] }]));
    serve(&t, &[(5, None)]);
    let p = check_updates(&t, true).unwrap();
    assert_eq!(p.results.len(), 1);
    assert!(p.results[0].error.as_deref().unwrap().starts_with("V2 HTTP 503"));
    assert!(!p.results[0].outdated);
}

#[test]
fn a_receipt_whose_update_is_already_installed_is_retired() {
    let t = test_core();
    // 400 was updated to 401, but the old receipt was never retired.
    store(
        &t,
        json!([
            { "modId": 42, "fileId": 400, "installedAt": 1, "localMods": [{ "name": "CoolAddon", "modType": "PAK" }] },
            { "modId": 42, "fileId": 401, "installedAt": 2, "localMods": [{ "name": "CoolA", "modType": "PAK" }] },
        ]),
    );
    let files = vec![
        f(400, "Variant A", "1.0", 1, iso("2024-01-01T00:00:00Z")),
        f(401, "Variant A", "1.5", 1, iso("2024-06-01T00:00:00Z")),
    ];
    serve(&t, &[(42, Some(files))]);
    let p = check_updates(&t, true).unwrap();
    assert_eq!(p.results.len(), 1);
    assert_eq!((p.results[0].latest_file_id, p.results[0].outdated), (Some(Some(401)), false));
    let left = read_receipts(&t);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].file_id, Some(401));
    // The claim the old receipt carried moved over.
    assert_eq!(left[0].local_mods, Some(vec![pak("CoolA"), pak("CoolAddon")]));
    assert!(crate::test_util::log_text(&t).contains("Update check: retired 1 superseded receipt(s)"));
}

#[test]
fn a_mod_the_player_has_beside_a_withdrawn_one_is_not_taken_for_its_update() {
    let receipt = |id: i64, name: &str| json!({ "modId": 152, "fileId": id, "installedAt": 1, "localMods": [{ "name": name, "modType": "PAK" }] });
    let check = |receipts: Value| {
        let t = test_core();
        store(&t, receipts);
        serve(&t, &[(152, Some(character_cam()))]);
        let found = check_updates(&t, true).unwrap().results;
        // Neither is retired for the other.
        assert_eq!(read_receipts(&t).len(), found.len());
        found.into_iter().map(|r| (r.latest_file_id.flatten(), r.outdated)).collect::<Vec<_>>()
    };
    assert_eq!(check(json!([receipt(514, "Old")])), [(Some(568), true)]);
    assert_eq!(check(json!([receipt(514, "Old"), receipt(568, "New")])), [(Some(514), false), (Some(568), false)]);
    assert_eq!(check(json!([receipt(541, "New"), receipt(514, "Old")])), [(Some(568), true), (Some(514), false)]);
}

#[test]
fn a_file_less_receipt_ignores_sibling_variants_installed_on_their_own() {
    let t = test_core();
    store(
        &t,
        json!([
            { "modId": 34, "fileId": null, "installedAt": 2_000_000_000_000_i64, "localMods": [{ "name": "BoB2x", "modType": "PAK" }] },
            { "modId": 34, "fileId": 558, "installedAt": 1, "localMods": [{ "name": "Backpack50", "modType": "PAK" }] },
        ]),
    );
    // The page's newest main file is the sibling's (558): without the filter
    // the file-less receipt would read as outdated by it… and be "retired".
    let mut page = backpack_page();
    page.iter_mut().for_each(|x| {
        if x.file_id == 558 {
            x.uploaded_timestamp = secs("2033-06-01T00:00:00Z");
        }
    });
    serve(&t, &[(34, Some(page))]);
    let p = check_updates(&t, true).unwrap();
    assert_eq!(read_receipts(&t).len(), 2);
    // Judged against its own variants only: their newest main file predates it.
    assert_eq!((p.results[0].latest_file_id, p.results[0].outdated), (Some(Some(307)), false));
    assert_eq!((p.results[1].latest_file_id, p.results[1].outdated), (Some(Some(558)), false));
}
