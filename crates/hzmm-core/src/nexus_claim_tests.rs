use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::mods_scan::test_game::{self, Game};
use crate::net::fake::Reply;
use crate::nexus_v2::fake;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const MAIN: i64 = 1;
const OLD: i64 = 4;

fn upload(file_id: i64, name: &str, version: &str, category_id: i64, uploaded: i64) -> NexusModFile {
    NexusModFile {
        file_id,
        name: name.into(),
        version: version.into(),
        category_id,
        uploaded_timestamp: json!(uploaded),
        ..Default::default()
    }
}

/// What the fake Nexus has: the uploads of each page, the hidden pages, and
/// what the uploads hold as (mod, upload, path, size).
#[derive(Default, Clone)]
struct Nexus {
    pages: Vec<(i64, Vec<NexusModFile>)>,
    hidden: Vec<i64>,
    holds: Vec<(i64, i64, &'static str, u64)>,
    down: bool,
}

fn serve(t: &TestCore, nexus: Nexus) -> Arc<Mutex<Nexus>> {
    let shared = Arc::new(Mutex::new(nexus));
    let served = shared.clone();
    t.net.route(move |s| {
        let n = served.lock().unwrap().clone();
        if n.down {
            return Reply::json_status(503, &json!({}));
        }
        let body = s.json();
        let query = body["query"].as_str().unwrap();
        let any = |f: &dyn Fn(&Value) -> bool| body["variables"]["filter"]["filter"][0]["filter"].as_array().unwrap().iter().any(f);
        if query.contains("UploadContents") {
            let asked = |path: &str, size: u64| {
                let name = path.rsplit('/').next().unwrap().to_lowercase();
                any(&|f| {
                    f["fileNameWildcard"][0]["value"].as_str().unwrap().to_lowercase() == name
                        && f["fileSize"][0]["value"] == size.to_string().as_str()
                })
            };
            let nodes: Vec<Value> = n
                .holds
                .iter()
                .filter(|(_, _, path, size)| asked(path, *size))
                .map(|(m, f, path, size)| json!({ "modId": m, "fileId": f, "filePath": path, "fileSize": size.to_string() }))
                .collect();
            return Reply::json(&json!({ "data": { "modFileContents": { "totalCount": nodes.len(), "nodes": nodes } } }));
        }
        if query.contains("PublicPages") {
            let nodes: Vec<Value> = n
                .pages
                .iter()
                .filter(|(id, _)| !n.hidden.contains(id) && any(&|f| f["modId"][0]["value"] == id.to_string().as_str()))
                .map(|(id, _)| json!({ "modId": id }))
                .collect();
            return Reply::json(&json!({ "data": { "mods": { "nodes": nodes } } }));
        }
        fake::answer(s, &|id| Some(n.pages.iter().find(|(p, _)| *p == id).map(|(_, f)| f.clone()).unwrap_or_default())).unwrap()
    });
    shared
}

fn put(dir: &str, path: &str, size: usize) {
    let file = np::join2(dir, path);
    std::fs::create_dir_all(np::dirname(&file)).unwrap();
    std::fs::write(file, vec![b'x'; size]).unwrap();
}

/// The receipts as (mod, upload, version, its mods).
fn receipts(t: &TestCore) -> Vec<(i64, Option<i64>, String, Vec<String>)> {
    tracker::read_receipts(t)
        .into_iter()
        .map(|r| {
            let mods = r.local_mods.iter().flatten().map(|m| m.name.clone()).collect();
            (r.mod_id, r.file_id, r.version_str().unwrap_or_default().to_string(), mods)
        })
        .collect()
}

fn row(mod_id: i64, file_id: i64, version: &str, mods: &[&str]) -> (i64, Option<i64>, String, Vec<String>) {
    (mod_id, Some(file_id), version.into(), mods.iter().map(|m| m.to_string()).collect())
}

fn game(t: &TestCore) -> Game {
    let g = test_game::make(t);
    // Two mods of one upload, a pak that is off and one with a load-order name.
    put(&g.mods_dir, "Truck50_P.pak.disabled", 50);
    put(&g.mods_dir, "z1_Truck90_P.pak", 90);
    // A pak and its scripts: the pak is the same in three versions.
    put(&g.mods_dir, "Solar_P.pak", 70);
    put(&g.ue4ss_mods, "Solar/Scripts/main.lua", 7);
    // The player's own.
    put(&g.mods_dir, "Mine_P.pak", 33);
    g
}

fn nexus() -> Nexus {
    Nexus {
        pages: vec![
            (27, vec![upload(1, "Truck 50", "1.0", OLD, 100), upload(2, "Truck 50", "1.1", MAIN, 200), upload(3, "Truck 90", "1.1", MAIN, 201)]),
            (193, vec![upload(5, "Solar", "1", OLD, 300), upload(6, "Solar", "2", OLD, 400), upload(7, "Solar", "3", MAIN, 500)]),
        ],
        holds: vec![
            (27, 1, "truck50_P.pak", 49),
            (27, 2, "truck50_P.pak", 50),
            (27, 3, "Paks/~mods/Truck90_P.pak", 90),
            (193, 5, "~mods/Solar_P.pak", 70),
            (193, 6, "~mods/Solar_P.pak", 70),
            (193, 7, "~mods/Solar_P.pak", 70),
            (193, 5, "Mods/Solar/Scripts/main.lua", 6),
            (193, 6, "Mods/Solar/scripts/main.lua", 7),
            (193, 7, "Mods/Solar/scripts/main.lua", 8),
            // Another mod's main file of the same size.
            (40, 9, "Mods/OtherSolar/scripts/main.lua", 7),
        ],
        ..Default::default()
    }
}

#[test]
fn mods_installed_by_hand_get_the_receipt_of_their_upload() {
    let t = test_core();
    game(&t);
    serve(&t, nexus());
    assert_eq!(claim_mods(&t), 4);
    // Solar's pak alone could be any version: its script says which.
    let mut found = receipts(&t);
    found.sort();
    assert_eq!(found, [row(27, 2, "1.1", &["Truck50"]), row(27, 3, "1.1", &["z1_Truck90"]), row(193, 6, "2", &["Solar", "Solar"])]);
    // Nothing new to look for: Nexus isn't asked again.
    let calls = t.net.urls().len();
    assert_eq!(claim_mods(&t), 0);
    assert_eq!(t.net.urls().len(), calls);
}

#[test]
fn a_file_two_pages_have_is_left_to_the_player_unless_one_is_hidden() {
    let t = test_core();
    let g = test_game::make(&t);
    put(&g.mods_dir, "Truck50_P.pak", 50);
    let mut n = nexus();
    n.pages.push((99, vec![upload(20, "All trucks", "1.0", MAIN, 900)]));
    n.holds.push((99, 20, "Truck50_P.pak", 50));
    let served = serve(&t, n);
    assert_eq!(claim_mods(&t), 0);
    assert_eq!(receipts(&t), []);

    // Looked for again after a restart.
    t.state.nexus.looked_for.lock().unwrap().clear();
    served.lock().unwrap().hidden.push(99);
    assert_eq!(claim_mods(&t), 1);
    assert_eq!(receipts(&t), [row(27, 2, "1.1", &["Truck50"])]);
}

#[test]
fn a_mod_with_a_receipt_is_not_looked_for_and_a_failed_look_is_repeated() {
    let t = test_core();
    let g = test_game::make(&t);
    put(&g.mods_dir, "z1_Truck50_P.pak", 50);
    let served = serve(&t, Nexus { down: true, ..nexus() });
    let linked = json!([{ "modId": 5, "fileId": null, "installedAt": 1, "localMods": [{ "name": "Truck50", "modType": "PAK" }] }]);
    t.config.set("nexusInstalledMods", linked).unwrap();
    assert_eq!(claim_mods(&t), 0);
    assert!(t.net.urls().is_empty());

    t.config.set("nexusInstalledMods", json!([])).unwrap();
    assert_eq!(claim_mods(&t), 0);
    assert_eq!(t.net.urls().len(), 1);
    served.lock().unwrap().down = false;
    assert_eq!(claim_mods(&t), 1);
}

#[test]
fn what_a_download_s_name_says() {
    let read = |name: &str| Download::read(name).map(|d| (d.what, d.mod_ids, d.uploaded.start));
    let some = |what: &str, ids: &[i64], at: i64| Some((what.to_string(), ids.to_vec(), at));
    assert_eq!(read("50x_Stack_1.0.2_By_AL-14-1-0-2-1771216711.zip"), some("50x_Stack_1.0.2_By_AL-14-1-0-2", &[14, 1, 2], 1771216711));
    assert_eq!(read("Pack-2-34-1-03-B-1775625629 (1).rar"), some("Pack-2-34-1-03-B", &[2, 34, 1, 3], 1775625629));
    let solar = some("HZ002 SolarPower V1.1 193 3", &[193, 3], 1795831320);
    assert_eq!(read("HZ002 SolarPower V1.1 193 3 2026-11-28T02-02Z CD735GEFU.zip"), solar);
    assert_eq!(read("HZ002 SolarPower V1.1 193 3 2026-11-28T02-02Z CD735GEFU (2).zip"), solar);
    let ours = read("HZ002_SolarPower_V1.1_193_3_2026-11-28T02-02Z_CD735GEFU.zip");
    assert_eq!(ours, some("HZ002_SolarPower_V1.1_193_3", &[193, 3], 1795831320));
    assert_eq!(read("Truck 50 27 1.1C 2026-11-10T15-19Z x-_1.7z"), some("Truck 50 27 1.1C", &[27, 50], 1794323940));
    for other in ["BetterTrade.zip", "Truck50_P.pak", "Backup-2026-11-28.zip", "Cool-1.2.zip"] {
        assert_eq!(read(other), None, "{other}");
    }
}

fn imported(name: &str, mods: &[(&str, ModType)]) -> InstalledArchive {
    let mods = mods.iter().map(|(name, mod_type)| LocalModRef { name: name.to_string(), mod_type: *mod_type }).collect();
    InstalledArchive { name: name.into(), kind: "pak".into(), mods }
}

#[test]
fn an_imported_download_is_the_upload_its_name_says() {
    let t = test_core();
    // Two files went up in the same minute, and mod 50 (a number in the name)
    // has nothing of that time.
    let at = 1795831320;
    let pages = vec![
        (27, vec![upload(1, "Truck 50", "1.0", OLD, 100), upload(2, "Truck 50", "1.1C", MAIN, at + 9), upload(3, "Truck 90", "1.1C", MAIN, at + 15)]),
        (50, vec![upload(8, "Fifty", "1", MAIN, 100)]),
        (14, vec![upload(170, "Stack", "1.0.2", MAIN, 1771216712)]),
    ];
    serve(&t, Nexus { pages, ..Default::default() });
    let had = json!([
        { "modId": 27, "fileId": 1, "installedAt": 1, "localMods": [{ "name": "Truck50", "modType": "PAK" }] },
        { "modId": 61, "fileId": 4, "installedAt": 1, "localMods": [{ "name": "z2_Stack", "modType": "PAK" }, { "name": "Kept", "modType": "PAK" }] },
        { "modId": 7, "fileId": null, "installedAt": 1 },
    ]);
    t.config.set("nexusInstalledMods", had).unwrap();
    let archives = [
        imported("Truck 50 27 1.1C 2026-11-28T02-02Z CD735GEFU.zip", &[("Truck50", ModType::Pak)]),
        imported("Stack-14-1-0-2-1771216711.zip", &[("Stack", ModType::Pak)]),
        imported("Mine.zip", &[("Mine", ModType::Pak)]),
        imported("Empty-14-1-0-2-1771216711.zip", &[]),
    ];
    assert_eq!(claim_archives(&t, &archives), 2);
    // Neither mod is still said to come from what it came from before.
    let mut found = receipts(&t);
    found.sort();
    assert_eq!(
        found,
        [(7, None, String::new(), vec![]), row(14, 170, "1.0.2", &["Stack"]), row(27, 2, "1.1C", &["Truck50"]), row(61, 4, "", &["Kept"])]
    );
}
