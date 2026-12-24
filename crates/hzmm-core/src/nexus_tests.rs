// Ported from tests/ipc/bugfix-C-nexus.test.js and nexus-rollback.test.js:
// the real handlers against a fake Nexus (V1, V2, and a CDN serving real zips
// that the real installer lands) and a temp game folder.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::fault::{self, Op};
use crate::mod_versions::{archive_mod_version, note_snapshot_successor};
use crate::mods_scan::test_game::{self, Game};
use crate::net::fake::{Reply, Seen};
use crate::nexus_update_checker::evaluate_outdated;
use crate::test_util::{log_text, zip_bytes};
use crate::types::parse_date_ms;
use crate::ui_logic::profiles::{classify_profile_mods, mod_is_in_profile, profile_members, profile_with_landed};
use serde_json::json;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, MutexGuard};

type Validator = Box<dyn Fn(&str) -> Reply + Send>;

#[derive(Default)]
struct Fake {
    /// users/validate.json's reply, per API key.
    validate: Option<Validator>,
    /// V1 files.json per mod.
    v1_files: HashMap<i64, Value>,
    /// V2 modFiles per mod.
    mod_files: HashMap<i64, Vec<NexusModFile>>,
    /// File ids whose metadata and download link answer 404.
    delisted: HashSet<i64>,
    /// file id → (pak base name, content): what its zip on the CDN holds.
    packages: HashMap<i64, (String, String)>,
    /// file id → the script folder beside that pak, and its main.lua.
    scripts: HashMap<i64, (String, String)>,
    /// The V1 URLs asked.
    calls: Vec<String>,
}

static V1_FILES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/mods/([0-9]+)/files\.json$").unwrap());
static V1_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/mods/([0-9]+)/files/([0-9]+)/download_link\.json$").unwrap());
static V1_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/mods/([0-9]+)/files/([0-9]+)\.json$").unwrap());
static CDN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https://cf-files\.nexusmods\.com/f([0-9]+)\.zip$").unwrap());

fn num(caps: &regex::Captures, i: usize) -> i64 {
    caps[i].parse().unwrap()
}

fn route(fake: &Mutex<Fake>, s: &Seen) -> Reply {
    let files_of = |id: i64| Some(fake.lock().unwrap().mod_files.get(&id).cloned().unwrap_or_default());
    if let Some(r) = crate::nexus_v2::fake::answer(s, &files_of) {
        return r;
    }
    let mut f = fake.lock().unwrap();
    if let Some(c) = CDN.captures(s.url) {
        let Some((name, content)) = f.packages.get(&num(&c, 1)) else {
            return Reply::ok(404, "");
        };
        let mut files = vec![(format!("{name}_P.pak"), content.as_bytes())];
        if let Some((folder, lua)) = f.scripts.get(&num(&c, 1)) {
            files.push((format!("{folder}/Scripts/main.lua"), lua.as_bytes()));
        }
        let zip = zip_bytes(&files.iter().map(|(name, bytes)| (name.as_str(), *bytes)).collect::<Vec<_>>());
        return Reply::with_headers(200, &[("content-type", "application/zip")], zip);
    }
    let Some(p) = s.url.strip_prefix("https://api.nexusmods.com/v1") else {
        return Reply::ok(404, "");
    };
    f.calls.push(s.url.to_string());
    let p = p.split('?').next().unwrap_or_default();
    if p == "/users/validate.json" {
        return (f.validate.as_ref().unwrap())(s.header("apikey").unwrap_or_default());
    }
    if let Some(c) = V1_FILES.captures(p) {
        return Reply::json(&json!({ "files": f.v1_files.get(&num(&c, 1)).cloned().unwrap_or(json!([])) }));
    }
    if let Some(c) = V1_LINK.captures(p) {
        let fid = num(&c, 2);
        if f.delisted.contains(&fid) {
            return Reply::json_status(404, &json!({ "message": "not found" }));
        }
        return Reply::json(&json!([{ "URI": format!("https://cf-files.nexusmods.com/f{fid}.zip"), "name": "CF" }]));
    }
    if let Some(c) = V1_FILE.captures(p) {
        let fid = num(&c, 2);
        if f.delisted.contains(&fid) {
            return Reply::json_status(404, &json!({}));
        }
        return Reply::json(&json!({ "file_name": format!("f{fid}.zip") }));
    }
    Reply::json_status(404, &json!({}))
}

struct Env {
    t: TestCore,
    g: Game,
    fake: Arc<Mutex<Fake>>,
}

fn env() -> Env {
    let t = test_core();
    let g = test_game::make(&t);
    t.config.set("nexusApiKey", json!("key-a")).unwrap();
    let fake = Arc::new(Mutex::new(Fake::default()));
    fake.lock().unwrap().validate = Some(Box::new(|_| Reply::json(&json!({ "is_premium": true, "name": "user" }))));
    let f2 = fake.clone();
    t.net.route(move |s| route(&f2, s));
    Env { t, g, fake }
}

type Brief = (Option<i64>, Option<String>, Vec<String>);

fn b(file_id: i64, version: &str, names: &[&str]) -> Brief {
    (Some(file_id), Some(version.to_string()), names.iter().map(|n| n.to_string()).collect())
}
fn pak_ref(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Pak }
}
fn lua_ref(name: &str) -> LocalModRef {
    LocalModRef { name: name.into(), mod_type: ModType::Ue4ss }
}
fn v2(file_id: i64, name: &str, version: &str, date: &str) -> NexusModFile {
    NexusModFile {
        file_id,
        name: name.into(),
        version: version.into(),
        category_id: 1,
        category_name: "MAIN".into(),
        uploaded_timestamp: json!(date),
        ..Default::default()
    }
}
fn sorted(dir: &str) -> Vec<String> {
    let mut v = fsx::read_dir_names(dir).unwrap_or_default();
    v.sort();
    v
}
fn write(path: &str, s: &str) {
    fs::create_dir_all(np::dirname(path)).unwrap();
    fs::write(path, s).unwrap();
}

impl Env {
    fn f(&self) -> MutexGuard<'_, Fake> {
        self.fake.lock().unwrap()
    }
    fn package(&self, file_id: i64, name: &str, content: &str) {
        self.f().packages.insert(file_id, (name.into(), content.into()));
    }
    fn set_validate(&self, v: impl Fn(&str) -> Reply + Send + 'static) {
        self.f().validate = Some(Box::new(v));
    }
    fn pak(&self, name: &str) -> String {
        np::join2(&self.g.mods_dir, name)
    }
    fn read_pak(&self, name: &str) -> String {
        fs::read_to_string(self.pak(name)).unwrap()
    }
    fn paks(&self) -> Vec<String> {
        sorted(&self.g.mods_dir)
    }
    fn receipts(&self) -> Vec<NexusInstallReceipt> {
        tracker::read_receipts(&self.t)
    }
    fn raw_receipts(&self) -> Option<Value> {
        self.t.config.get_raw(RECEIPTS_KEY)
    }
    fn brief(&self) -> Vec<Brief> {
        self.receipts()
            .into_iter()
            .map(|r| {
                let v = r.version_str().map(String::from);
                (r.file_id, v, r.local_mods.unwrap_or_default().into_iter().map(|lm| lm.name).collect())
            })
            .collect()
    }
    fn file_ids(&self) -> Vec<Option<i64>> {
        self.receipts().iter().map(|r| r.file_id).collect()
    }
    fn versions(&self, mod_id: i64) -> Vec<ModVersionInfo> {
        list_mod_versions(&self.t).get(&mod_id.to_string()).cloned().unwrap_or_default()
    }
    fn snapshot_dir(&self, mod_id: i64) -> String {
        self.versions(mod_id)[0].dir.clone()
    }
    fn snapshots(&self, mod_id: i64) -> Vec<String> {
        sorted(&np::join2(&retention_root(&self.t), &mod_id.to_string()))
    }
    /// What a rollback left in the game folder (it stages beside the game).
    fn left_in_game(&self) -> Vec<String> {
        sorted(&self.t.game_path().unwrap()).into_iter().filter(|n| n.starts_with("_hzmm_")).collect()
    }
    fn mods_updated_sent(&self) -> bool {
        self.t.take_events().contains(&CoreEvent::ModsUpdated)
    }
    fn set_receipts(&self, v: Value) {
        self.t.config.set(RECEIPTS_KEY, v).unwrap();
    }
}

/// Fail every config save (a full disk) until the guard drops; `once` lets
/// the second one through.
fn failing_config_saves(once: bool) -> fault::Guard {
    let fired = Rc::new(Cell::new(false));
    fault::set(move |op, _, to| {
        if op == Op::Rename && to.is_some_and(|t| t.ends_with("config.json")) && !(once && fired.get()) {
            fired.set(true);
            return fault::os(112);
        }
        None
    })
}

// --- validate (gids 33, 103, 38) ---------------------------------------------------

#[test]
fn validate_tells_a_wrong_key_from_a_network_failure() {
    let e = env();
    e.set_validate(|_| Reply::json_status(401, &json!({ "message": "nope" })));
    assert_eq!(validate(&e.t), Validation::Invalid { error: "Invalid Nexus Mods API key".into() });
    e.set_validate(|_| Reply::json_status(403, &json!({ "message": "nope" })));
    assert!(matches!(validate(&e.t), Validation::Invalid { .. }));
    e.set_validate(|_| Reply::json_status(500, &json!({})));
    assert_eq!(validate(&e.t), Validation::Network { error: "Nexus API error: HTTP 500".into() });
    assert!(log_text(&e.t).contains("nexus:validate failed: Nexus API error: HTTP 500"));
    e.t.config.set("nexusApiKey", json!("")).unwrap();
    assert_eq!(validate(&e.t), Validation::NoKey);
}

#[test]
fn validate_is_cached_per_key() {
    let e = env();
    e.set_validate(|key| {
        Reply::json(&if key == "key-a" { json!({ "is_premium": false, "name": "free" }) } else { json!({ "is_premium": true, "name": "premium", "profile_url": "https://p" }) })
    });
    assert_eq!(validate(&e.t), Validation::NotPremium { name: Some("free".into()) });
    e.t.config.set("nexusApiKey", json!("key-b")).unwrap();
    let premium = Validation::Premium { name: Some("premium".into()), profile_url: Some("https://p".into()) };
    assert_eq!(validate(&e.t), premium);
    // The same key again: served from the cache.
    assert_eq!(validate(&e.t), premium);
    assert_eq!(e.f().calls.iter().filter(|u| u.contains("/users/validate.json")).count(), 2);
}

// --- the catalogue -----------------------------------------------------------------

#[test]
fn catalogue_reads_are_cached_and_checked() {
    let e = env();
    assert_eq!(search_mods(&e.t, "   "), Ok(V2ModsPage::default()));
    assert_eq!(get_mod_detail(&e.t, 0), Err(FetchError::InvalidId));
    assert_eq!(get_mod_files(&e.t, -3), Err(FetchError::InvalidId));
    assert!(e.t.net.urls().is_empty());
    e.f().mod_files.insert(5, vec![v2(1, "A", "1", "2024-01-01T00:00:00Z")]);
    assert_eq!(get_mod_files(&e.t, 5).unwrap().len(), 1);
    assert_eq!(get_mod_files(&e.t, 5).unwrap().len(), 1);
    assert_eq!(e.t.net.urls().len(), 1);
    clear_cache(&e.t, Some("files:"));
    get_mod_files(&e.t, 5).unwrap();
    assert_eq!(e.t.net.urls().len(), 2);
    // The fake answers `mod` with null: no such mod, and nothing cached for it.
    assert_eq!(get_mod_detail(&e.t, 5), Ok(None));
    assert_eq!(get_mod_detail(&e.t, 5), Ok(None));
    assert_eq!(e.t.net.urls().len(), 4);
}

// --- installs ----------------------------------------------------------------------

#[test]
fn install_mod_returns_the_install_when_the_receipt_save_fails_after_files_landed() {
    let e = env();
    e.f().v1_files.insert(5, json!([{ "file_id": 31, "category_id": 1, "uploaded_timestamp": 100, "file_name": "f31.zip" }]));
    e.package(31, "BeastOfBurden", "bob v1.1");
    let _disk_full = failing_config_saves(false);
    let result = install_mod(&e.t, 5).unwrap();
    assert_eq!(result, vec![pak_ref("BeastOfBurden")]);
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.1");
    assert!(log_text(&e.t).contains("install-mod 5: receipt record failed: ENOSPC"));
}

#[test]
fn ids_are_checked_and_one_install_per_file_runs_at_a_time() {
    let e = env();
    assert_eq!(install_mod(&e.t, 0).unwrap_err().message, "Invalid mod id");
    assert_eq!(install_file(&e.t, 5, 0, None, false).unwrap_err().message, "Invalid file id");
    assert_eq!(update_file(&e.t, -1, 3, None).unwrap_err().message, "Invalid mod id");
    let set = &e.t.state.nexus.install_in_flight;
    let held = claim(set, "5:30".to_string(), "busy").unwrap();
    assert_eq!(install_file(&e.t, 5, 30, None, false).unwrap_err().message, "Install already in progress for this file");
    assert_eq!(update_file(&e.t, 5, 30, None).unwrap_err().message, "Install already in progress for this file");
    drop(held);
    assert!(set.lock().unwrap().is_empty());
    e.t.config.set("nexusApiKey", json!("")).unwrap();
    assert_eq!(install_file(&e.t, 5, 30, None, false).unwrap_err().message, "NEXUS_API_KEY_REQUIRED");
    assert!(set.lock().unwrap().is_empty());
}

#[test]
fn a_fallback_records_the_file_that_actually_landed() {
    let e = env();
    e.f().delisted.insert(99);
    e.f().v1_files.insert(
        5,
        json!([
            { "file_id": 30, "category_id": 1, "uploaded_timestamp": 100, "file_name": "f30.zip", "version": "1.0" },
            { "file_id": 31, "category_id": 1, "uploaded_timestamp": 200, "file_name": "f31.zip", "version": "1.1" },
        ]),
    );
    e.package(31, "BeastOfBurden", "bob v1.1");
    let res = install_file(&e.t, 5, 99, Some("0.9"), true).unwrap();
    assert!(res.fell_back_to_latest);
    assert_eq!(e.brief(), vec![b(31, "1.1", &["BeastOfBurden"])]);
    assert!(log_text(&e.t).contains("install-file 5:99 resolve failed, falling back to latest: Nexus API error: HTTP 404"));

    // ...so later uploads are flagged.
    e.f().mod_files.insert(
        5,
        vec![
            v2(30, "Beast of Burden", "1.0", "2024-01-01T00:00:00Z"),
            v2(31, "Beast of Burden", "1.1", "2024-02-01T00:00:00Z"),
            v2(32, "Beast of Burden", "1.2", "2024-03-01T00:00:00Z"),
        ],
    );
    let p = check_updates(&e.t, true).unwrap();
    assert_eq!(p.results.len(), 1);
    let r = &p.results[0];
    assert_eq!((r.outdated, r.latest_file_id, r.current_version.clone()), (true, Some(Some(32)), Some(Some("1.1".into()))));

    // Without a fallback the pinned file and version are recorded.
    let e = env();
    e.package(30, "BeastOfBurden", "bob v1.0");
    let res = install_file(&e.t, 5, 30, Some("1.0"), true).unwrap();
    assert!(!res.fell_back_to_latest);
    assert_eq!(e.brief(), vec![b(30, "1.0", &["BeastOfBurden"])]);
}

#[test]
fn a_mod_downloaded_for_a_profile_belongs_to_it() {
    let installed = |e: &Env| -> Vec<String> { mods_scan::scan_mods(&e.t).into_iter().map(|m| m.filename).collect() };

    // The pak was made to win where the profile was made; here it comes under its own name.
    let e = env();
    e.package(30, "BeastOfBurden", "bob v1.0");
    let source = json!({ "filename": "z1_BeastOfBurden_P.pak", "modId": 5, "fileId": 30, "version": "1.0", "displayName": "Bob" });
    let profile = json!({ "enabledModFilenames": ["z1_BeastOfBurden_P.pak"], "nexusSources": [source] });
    assert_eq!(classify_profile_mods(&profile, &installed(&e), true).auto, vec![source.clone()]);
    let got = install_source(&e.t, &source).unwrap();
    assert!(!got.fell_back_to_latest);
    assert_eq!(profile_with_landed(&profile, "z1_BeastOfBurden_P.pak", &got.landed), None);
    assert!(classify_profile_mods(&profile, &installed(&e), true).missing.is_empty());
    assert!(mod_is_in_profile(&profile_members(&profile, &installed(&e)), "BeastOfBurden_P.pak"));

    // The file it was made with is gone; the latest has its version in the pak's name.
    let e = env();
    e.f().delisted.insert(99);
    e.f().v1_files.insert(5, json!([{ "file_id": 31, "category_id": 1, "uploaded_timestamp": 200, "file_name": "f31.zip", "version": "1.1" }]));
    e.package(31, "Beast_v1.1", "bob v1.1");
    let source = json!({ "filename": "Beast_v0.9_P.pak", "modId": 5, "fileId": 99, "version": "0.9", "displayName": "Bob" });
    let profile = json!({ "enabledModFilenames": ["Beast_v0.9_P.pak"], "nexusSources": [source] });
    let got = install_source(&e.t, &source).unwrap();
    assert!(got.fell_back_to_latest);
    let profile = profile_with_landed(&profile, "Beast_v0.9_P.pak", &got.landed).unwrap();
    assert!(classify_profile_mods(&profile, &installed(&e), true).missing.is_empty());
    assert!(mod_is_in_profile(&profile_members(&profile, &installed(&e)), "Beast_v1.1_P.pak"));
    let now = &profile["nexusSources"][0];
    assert_eq!((&now["filename"], &now["modId"], &now["fileId"], &now["version"]), (&json!("Beast_v1.1_P.pak"), &json!(5), &json!(31), &json!("1.1")));

    // Without a file id: the page's latest main file, recorded as what it is.
    let e = env();
    e.f().v1_files.insert(5, json!([{ "file_id": 31, "category_id": 1, "uploaded_timestamp": 200, "file_name": "f31.zip", "version": "1.1" }]));
    e.package(31, "BeastOfBurden", "bob v1.1");
    let got = install_source(&e.t, &json!({ "filename": "BeastOfBurden_P.pak", "modId": 5, "fileId": null, "version": null })).unwrap();
    assert_eq!((got.landed[0].filename.as_str(), got.landed[0].file_id), ("BeastOfBurden_P.pak", Some(31)));
    assert_eq!(install_source(&e.t, &json!({ "filename": "X.pak", "modId": 0 })).unwrap_err().message, "Invalid mod id");
}

#[test]
fn link_mod_ties_a_file_to_a_page() {
    let e = env();
    link_mod(&e.t, 5, "z1_Cool_P.pak.disabled", Some(30), Some("1.0")).unwrap();
    link_mod(&e.t, 6, "CoolLua", None, None).unwrap();
    assert_eq!(e.brief()[0], b(30, "1.0", &["z1_Cool"]));
    assert_eq!(e.receipts()[1].local_mods, Some(vec![lua_ref("CoolLua")]));
    assert!(log_text(&e.t).contains("Nexus link: z1_Cool_P.pak.disabled → mod 5 (file 30)"));
    assert_eq!(link_mod(&e.t, 0, "X.pak", None, None).unwrap_err().message, "Invalid mod id");
    assert_eq!(link_mod(&e.t, 5, "X.pak", Some(0), None).unwrap_err().message, "Invalid file id");
    assert!(link_mod(&e.t, 5, "..\\X.pak", None, None).is_err());
    assert_eq!(e.receipts().len(), 2);
}

// --- update and rollback through the handlers (gids 31, 32, 37) ---------------------

/// Mod 5 hosts two variants: Backpack50 (file 10) and Beast of Burden (30 → 31).
fn two_variants_and_update(e: &Env) {
    e.f().mod_files.insert(
        5,
        vec![
            v2(10, "Backpack50", "1.0", "2024-01-01T00:00:00Z"),
            v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"),
            v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z"),
        ],
    );
    e.package(10, "Backpack50", "bp v1.0");
    e.package(30, "BeastOfBurden", "bob v1.0");
    e.package(31, "BeastOfBurden", "bob v1.1");
    install_file(&e.t, 5, 10, Some("1.0"), false).unwrap();
    install_file(&e.t, 5, 30, Some("1.0"), false).unwrap();
    update_file(&e.t, 5, 31, Some("1.1")).unwrap();
}

/// A single-variant page (optionally with Backpack50 beside it) whose 1.1
/// upload renamed the pak: 30 lands BeastOfBurden, 31 BeastOfBurdenV2. The
/// update retires the old pak (kept for rollback only).
fn install_and_update_renamed(e: &Env, with_sibling: bool) {
    let mut files = vec![v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z")];
    if with_sibling {
        files.insert(0, v2(10, "Backpack50", "1.0", "2024-01-01T00:00:00Z"));
    }
    e.f().mod_files.insert(5, files);
    e.package(10, "Backpack50", "bp v1.0");
    e.package(30, "BeastOfBurden", "bob v1.0");
    e.package(31, "BeastOfBurdenV2", "bob v1.1");
    if with_sibling {
        install_file(&e.t, 5, 10, Some("1.0"), false).unwrap();
    }
    install_file(&e.t, 5, 30, Some("1.0"), false).unwrap();
    update_file(&e.t, 5, 31, Some("1.1")).unwrap();
    assert_eq!(e.brief().last().unwrap(), &b(31, "1.1", &["BeastOfBurdenV2"]));
    let mut want = if with_sibling { vec!["Backpack50_P.pak".to_string()] } else { vec![] };
    want.push("BeastOfBurdenV2_P.pak".into());
    assert_eq!(e.paks(), want);
}

fn outdated_and_latest(p: &UpdateCheckPayload) -> Vec<(bool, Option<i64>)> {
    p.results.iter().map(|r| (r.outdated, r.latest_file_id.flatten())).collect()
}

#[test]
fn rolls_back_only_the_snapshots_variant_and_retires_the_newer_receipt() {
    let e = env();
    two_variants_and_update(&e);
    assert_eq!(e.brief(), vec![b(10, "1.0", &["Backpack50"]), b(31, "1.1", &["BeastOfBurden"])]);
    let snaps = e.versions(5);
    assert_eq!(snaps.iter().map(|s| (s.file_id, s.version.clone())).collect::<Vec<_>>(), vec![(Some(30), Some("1.0".into()))]);

    assert_eq!(rollback_mod(&e.t, 5, &snaps[0].dir).unwrap(), Some("1.0".into()));
    assert_eq!(e.read_pak("Backpack50_P.pak"), "bp v1.0");
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.0");
    assert_eq!(e.brief(), vec![b(10, "1.0", &["Backpack50"]), b(30, "1.0", &["BeastOfBurden"])]);
    // The forced re-check after the rollback brings the update badge back.
    let p = check_updates(&e.t, true).unwrap();
    assert_eq!(outdated_and_latest(&p), vec![(false, Some(10)), (true, Some(31))]);
    assert_eq!(e.file_ids(), vec![Some(10), Some(30)]);
}

#[test]
fn a_single_variant_rollback_leaves_one_receipt() {
    let e = env();
    e.f().mod_files.insert(5, vec![v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z")]);
    e.package(30, "BeastOfBurden", "bob v1.0");
    e.package(31, "BeastOfBurden", "bob v1.1");
    install_file(&e.t, 5, 30, Some("1.0"), false).unwrap();
    update_file(&e.t, 5, 31, Some("1.1")).unwrap();
    rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
    assert_eq!(e.brief(), vec![b(30, "1.0", &["BeastOfBurden"])]);
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.0");
}

#[test]
fn a_restore_that_fails_its_up_front_check_deletes_nothing() {
    let e = env();
    two_variants_and_update(&e);
    let dir = e.snapshot_dir(5);
    // The snapshot's pak is gone (cleaned up, quarantined).
    for f in sorted(&np::join2(&dir, "paks")) {
        fs::remove_file(crate::pjoin!(&dir, "paks", f)).unwrap();
    }
    assert!(rollback_mod(&e.t, 5, &dir).unwrap_err().message.contains("holds nothing that can be put back"));
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.1");
    assert_eq!(e.read_pak("Backpack50_P.pak"), "bp v1.0");
    assert_eq!(e.file_ids(), vec![Some(10), Some(31)]);
    assert!(Path::new(&dir).exists());
}

#[test]
fn a_move_that_fails_mid_restore_puts_every_file_that_made_way_back() {
    let e = env();
    install_and_update_renamed(&e, false);
    let dir = e.snapshot_dir(5);
    // The saved pak can't be moved in: that fails only after the current pak made way.
    let target = e.pak("BeastOfBurden_P.pak").to_lowercase();
    let current = e.pak("BeastOfBurdenV2_P.pak");
    let made_way = Rc::new(Cell::new(None));
    let seen = made_way.clone();
    let guard = fault::set(move |op, _, to| {
        if op == Op::Rename && to.is_some_and(|t| np::resolve1(t).to_lowercase() == target) {
            seen.set(Some(!Path::new(&current).exists()));
            return fault::os(998);
        }
        None
    });
    assert!(rollback_mod(&e.t, 5, &dir).unwrap_err().message.contains("EACCES"));
    drop(guard);
    assert_eq!(made_way.get(), Some(true));
    assert_eq!(e.paks(), vec!["BeastOfBurdenV2_P.pak"]);
    assert_eq!(e.read_pak("BeastOfBurdenV2_P.pak"), "bob v1.1");
    assert_eq!(e.brief(), vec![b(31, "1.1", &["BeastOfBurdenV2"])]);
    // The saved version is still there to try again with; nothing is left in the game folder.
    assert!(Path::new(&crate::pjoin!(&dir, "paks", "BeastOfBurden_P.pak")).exists());
    assert!(e.left_in_game().is_empty());
}

#[test]
fn removes_the_pak_the_newer_version_renamed_to_and_stops_tracking_it() {
    let e = env();
    install_and_update_renamed(&e, false);
    rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
    assert_eq!(e.paks(), vec!["BeastOfBurden_P.pak"]);
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.0");
    assert_eq!(e.brief(), vec![b(30, "1.0", &["BeastOfBurden"])]);
    assert_eq!(outdated_and_latest(&check_updates(&e.t, true).unwrap()), vec![(true, Some(31))]);

    // On a page with a sibling variant installed, the sibling stays.
    let e = env();
    install_and_update_renamed(&e, true);
    rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
    assert_eq!(e.paks(), vec!["Backpack50_P.pak", "BeastOfBurden_P.pak"]);
    assert_eq!(e.read_pak("Backpack50_P.pak"), "bp v1.0");
    assert_eq!(e.brief(), vec![b(10, "1.0", &["Backpack50"]), b(30, "1.0", &["BeastOfBurden"])]);
}

#[test]
fn never_clears_a_pak_a_sibling_receipt_also_tracks() {
    let e = env();
    two_variants_and_update(&e);
    // Receipt 31 also claims the sibling's pak (a link carried over, say).
    let mut raw = e.raw_receipts().unwrap();
    raw[1]["localMods"].as_array_mut().unwrap().push(json!({ "modType": "PAK", "name": "Backpack50" }));
    e.set_receipts(raw);
    rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
    assert_eq!(e.read_pak("Backpack50_P.pak"), "bp v1.0");
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.0");
}

#[test]
fn a_rolled_back_quick_install_is_flagged_outdated_again() {
    let e = env();
    e.f().v1_files.insert(5, json!([{ "file_id": 30, "category_id": 1, "uploaded_timestamp": 100, "file_name": "f30.zip", "version": "1.0" }]));
    e.package(30, "BeastOfBurden", "bob v1.0");
    e.package(31, "BeastOfBurden", "bob v1.1");
    install_mod(&e.t, 5).unwrap();
    // As 1.x recorded it: without the file it was.
    let mut raw = e.raw_receipts().unwrap();
    raw[0]["fileId"] = Value::Null;
    raw[0]["version"] = Value::Null;
    raw[0]["installedAt"] = json!(parse_date_ms("2024-02-15T00:00:00Z").unwrap() as i64);
    e.set_receipts(raw);
    e.f().mod_files.insert(5, vec![v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z")]);
    update_file(&e.t, 5, 31, Some("1.1")).unwrap();
    assert_eq!(e.versions(5).iter().map(|s| s.file_id).collect::<Vec<_>>(), vec![None]);

    rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
    assert_eq!(e.read_pak("BeastOfBurden_P.pak"), "bob v1.0");
    let r = e.receipts();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].file_id, r[0].installed_at, r[0].local_mods.clone()), (None, 0, Some(vec![pak_ref("BeastOfBurden")])));
    assert_eq!(outdated_and_latest(&check_updates(&e.t, true).unwrap()), vec![(true, Some(31))]);
}

#[test]
fn a_same_file_reinstall_keeps_the_snapshots_and_still_restores_state() {
    let e = env();
    two_variants_and_update(&e);
    let ids = |e: &Env| e.versions(5).iter().map(|s| (s.file_id, s.version.clone())).collect::<Vec<_>>();
    let before = ids(&e);
    assert_eq!(before, vec![(Some(30), Some("1.0".into()))]);
    let run = run_update_with_state_restore(&e.t, 5, Some(31), || -> Result<()> {
        fs::write(e.pak("BeastOfBurden_P.pak"), "bob v1.1")?;
        Ok(())
    })
    .unwrap();
    assert!(!run.was_update);
    assert_eq!(ids(&e), before);

    fs::rename(e.pak("BeastOfBurden_P.pak"), e.pak("BeastOfBurden_P.pak.disabled")).unwrap();
    let run = run_update_with_state_restore(&e.t, 5, Some(31), || -> Result<()> {
        fs::remove_file(e.pak("BeastOfBurden_P.pak.disabled"))?;
        fs::write(e.pak("BeastOfBurden_P.pak"), "bob v1.1")?;
        Ok(())
    })
    .unwrap();
    assert_eq!(run.restored.unwrap().enabled_restored, 1);
    assert!(Path::new(&e.pak("BeastOfBurden_P.pak.disabled")).exists());
}

// --- what the player set, through every way in ----------------------------------------

/// The pak's custom name and place in a profile, by its file name.
fn name_it(e: &Env, file: &str) {
    e.t.config.set("modCustomNames", json!({ file: "Donkey" })).unwrap();
    e.t.config.set("profiles", json!([{ "name": "Main", "enabledModFilenames": [file, "Other_P.pak"] }])).unwrap();
}

/// The file name the custom name and the profile are kept under.
fn named(e: &Env) -> (Vec<String>, Vec<String>) {
    let names = e.t.config.get_raw("modCustomNames").unwrap();
    let profiles = e.t.config.get_raw("profiles").unwrap();
    let list = |v: &Value| v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    (names.as_object().unwrap().keys().cloned().collect(), list(&profiles[0]["enabledModFilenames"]))
}

fn kept_under(file: &str) -> (Vec<String>, Vec<String>) {
    (vec![file.to_string()], vec![file.to_string(), "Other_P.pak".to_string()])
}

#[test]
fn installing_from_the_mods_page_over_an_installed_version_is_an_update() {
    // The version picker and the details dialog install a file, a card the
    // page's latest one.
    for from_card in [false, true] {
        let e = env();
        e.f().mod_files.insert(5, vec![v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z")]);
        e.f().v1_files.insert(5, json!([{ "file_id": 30, "category_id": 1, "uploaded_timestamp": 100, "file_name": "f30.zip", "version": "1.0" }]));
        e.package(30, "BeastOfBurden", "bob v1.0");
        e.package(31, "BeastOfBurden", "bob v1.1");
        let install = |file_id: i64, version: &str| {
            if from_card {
                install_mod(&e.t, 5).unwrap();
            } else {
                install_file(&e.t, 5, file_id, Some(version), false).unwrap();
            }
        };
        install(30, "1.0");
        assert_eq!(e.brief(), vec![b(30, "1.0", &["BeastOfBurden"])], "card: {from_card}");

        // Made to win, named, in a profile, and off for now.
        fs::rename(e.pak("BeastOfBurden_P.pak"), e.pak("z1_BeastOfBurden_P.pak.disabled")).unwrap();
        e.set_receipts(json!([{ "modId": 5, "fileId": 30, "installedAt": 1, "version": "1.0", "localMods": [{ "modType": "PAK", "name": "z1_BeastOfBurden" }] }]));
        name_it(&e, "z1_BeastOfBurden_P.pak");
        e.f().v1_files.insert(5, json!([{ "file_id": 31, "category_id": 1, "uploaded_timestamp": 200, "file_name": "f31.zip", "version": "1.1" }]));
        e.t.take_events();
        install(31, "1.1");
        assert_eq!(e.paks(), vec!["z1_BeastOfBurden_P.pak.disabled"], "card: {from_card}");
        assert_eq!(e.read_pak("z1_BeastOfBurden_P.pak.disabled"), "bob v1.1");
        assert_eq!(named(&e), kept_under("z1_BeastOfBurden_P.pak"));
        assert_eq!(e.brief(), vec![b(31, "1.1", &["z1_BeastOfBurden"])], "card: {from_card}");
        // The version it replaced can be had back.
        assert_eq!(e.versions(5).iter().map(|s| s.file_id).collect::<Vec<_>>(), vec![Some(30)]);
        // The Library is told once the mod is as the player had it.
        assert_eq!(e.t.take_events().last(), Some(&CoreEvent::ModsUpdated));

        // Once more: a reinstall, which leaves no version to go back to.
        install(31, "1.1");
        assert_eq!(e.paks(), vec!["z1_BeastOfBurden_P.pak.disabled"], "card: {from_card}");
        assert_eq!(e.versions(5).len(), 1);
        assert_eq!(e.brief(), vec![b(31, "1.1", &["z1_BeastOfBurden"])], "card: {from_card}");
    }
}

#[test]
fn a_rollback_gives_the_old_pak_its_name_and_profiles_back() {
    // The newer version renamed the pak; since then it may have been made to win.
    for won in [false, true] {
        let e = env();
        e.f().mod_files.insert(5, vec![v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z")]);
        e.package(30, "BeastOfBurden_v1.0", "bob v1.0");
        e.package(31, "BeastOfBurden_v1.1", "bob v1.1");
        install_file(&e.t, 5, 30, Some("1.0"), false).unwrap();
        name_it(&e, "BeastOfBurden_v1.0_P.pak");
        update_file(&e.t, 5, 31, Some("1.1")).unwrap();
        assert_eq!(named(&e), kept_under("BeastOfBurden_v1.1_P.pak"));
        if won {
            let game = e.t.game_path().unwrap();
            let paks = steam::all_paks_paths(&game);
            let locs = PakLocations { paks_paths: &paks, ue4ss_mods_path: None };
            crate::mods_order::rename_pak_everywhere(&e.t, &locs, "BeastOfBurden_v1.1_P.pak", "z1_BeastOfBurden_v1.1_P.pak").unwrap();
            assert_eq!(named(&e), kept_under("z1_BeastOfBurden_v1.1_P.pak"));
        }
        rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
        assert_eq!(e.paks(), vec!["BeastOfBurden_v1.0_P.pak"]);
        assert_eq!(named(&e), kept_under("BeastOfBurden_v1.0_P.pak"), "won: {won}");
        assert_eq!(e.brief(), vec![b(30, "1.0", &["BeastOfBurden_v1.0"])]);
    }

    // Under the same name, one made to win after the update, too.
    let e = env();
    e.f().mod_files.insert(5, vec![v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z")]);
    e.package(30, "BeastOfBurden", "bob v1.0");
    e.package(31, "BeastOfBurden", "bob v1.1");
    install_file(&e.t, 5, 30, Some("1.0"), false).unwrap();
    update_file(&e.t, 5, 31, Some("1.1")).unwrap();
    fs::rename(e.pak("BeastOfBurden_P.pak"), e.pak("z1_BeastOfBurden_P.pak")).unwrap();
    name_it(&e, "z1_BeastOfBurden_P.pak");
    rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
    assert_eq!(e.paks(), vec!["BeastOfBurden_P.pak"]);
    assert_eq!(named(&e), kept_under("BeastOfBurden_P.pak"));
}

/// Mod 5, whose 2.0 came with its script folder under a new name (mods/89 on
/// Nexus did that): 1.0 installed, then named and put in a profile by the player.
fn script_folder_to_be_renamed() -> Env {
    let e = env();
    e.f().mod_files.insert(5, vec![v2(30, "Better Trade", "1.0", "2024-02-01T00:00:00Z"), v2(31, "Better Trade", "2.0", "2024-03-01T00:00:00Z")]);
    for (file, folder, v) in [(30, "BetterTradeUI", "v1"), (31, "BetterTradeUIv2", "v2")] {
        e.package(file, "BetterTrade", v);
        e.f().scripts.insert(file, (folder.into(), v.into()));
    }
    write(&np::join2(&e.g.ue4ss_mods, "mods.txt"), "Mine : 1\r\n");
    e.put_lua("Mine", "mine");
    install_file(&e.t, 5, 30, Some("1.0"), false).unwrap();
    name_it(&e, "BetterTradeUI");
    e
}

/// The script folders there, each with whether UE4SS loads it, and the names mods.txt lists.
fn scripts(e: &Env) -> (Vec<(String, bool)>, Vec<String>) {
    let mods = &e.g.ue4ss_mods;
    let on = |name: &String| crate::mods_registry::is_ue4ss_mod_enabled(mods, name, None);
    let folders = sorted(mods).into_iter().filter(|n| fs::metadata(np::join2(mods, n)).unwrap().is_dir());
    let list = fs::read_to_string(np::join2(mods, "mods.txt")).unwrap();
    (
        folders.map(|n| (n.clone(), on(&n))).collect(),
        list.lines().filter_map(|l| l.split_once(" : ")).map(|(name, _)| name.to_string()).collect(),
    )
}

#[test]
fn a_script_folder_under_a_new_name_replaces_the_old_one_and_a_rollback_undoes_that() {
    for on in [true, false] {
        let e = script_folder_to_be_renamed();
        let there = |name: &str, list: &[&str]| {
            (vec![(name.to_string(), on), ("Mine".to_string(), true)], list.iter().map(|n| n.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(scripts(&e).0[0], ("BetterTradeUI".to_string(), true));
        // Off, the script takes its pak along.
        let pak = if on { "BetterTrade_P.pak" } else { "BetterTrade_P.pak.disabled" };
        if !on {
            crate::mods::toggle(&e.t, "BetterTradeUI").unwrap();
        }
        // Two of them would both change the same thing in the game.
        update_file(&e.t, 5, 31, Some("2.0")).unwrap();
        assert_eq!(scripts(&e), there("BetterTradeUIv2", &["Mine", "BetterTradeUIv2"]));
        assert_eq!((e.paks(), e.read_pak(pak), e.read_lua("BetterTradeUIv2")), (vec![pak.to_string()], "v2".into(), "v2".into()));
        assert_eq!(named(&e), kept_under("BetterTradeUIv2"));
        assert_eq!(e.brief(), vec![b(31, "2.0", &["BetterTrade", "BetterTradeUIv2"])]);
        assert!(e.left_in_game().is_empty());

        rollback_mod(&e.t, 5, &e.snapshot_dir(5)).unwrap();
        // (UE4SS's list takes in only a mod that is on.)
        let list: &[&str] = if on { &["Mine", "BetterTradeUI"] } else { &["Mine"] };
        assert_eq!(scripts(&e), there("BetterTradeUI", list));
        assert_eq!((e.paks(), e.read_pak(pak), e.read_lua("BetterTradeUI")), (vec![pak.to_string()], "v1".into(), "v1".into()));
        assert_eq!(named(&e), kept_under("BetterTradeUI"));
        assert_eq!(e.brief(), vec![b(30, "1.0", &["BetterTrade", "BetterTradeUI"])]);
        assert!(e.left_in_game().is_empty());
    }
}

#[test]
fn a_rollback_takes_a_script_folder_only_the_newer_version_has_with_it() {
    let e = env();
    let saved = {
        fs::write(e.pak("Cool_P.pak"), "V1-PAK").unwrap();
        let saved = e.archive(&receipt(42, 7, "1.0", vec![pak_ref("Cool")]));
        fs::write(e.pak("Cool_P.pak"), "V2-PAK").unwrap();
        note_snapshot_successor(&e.t.log, &saved, Some(9));
        saved
    };
    // 2.0 brought a script; "Shared" is another file's of the page.
    e.put_lua("CoolLua", "V2-LUA");
    e.put_lua("Shared", "SHARED");
    write(&np::join2(&e.g.ue4ss_mods, "mods.txt"), "CoolLua : 1\r\nShared : 1\r\n");
    e.set_receipts(json!([
        { "modId": 42, "fileId": 9, "version": "2.0", "installedAt": 5, "localMods": [
            { "modType": "PAK", "name": "Cool" }, { "modType": "UE4SS", "name": "CoolLua" }, { "modType": "UE4SS", "name": "Shared" }] },
        { "modId": 42, "fileId": 4, "version": "1.0", "installedAt": 5, "localMods": [{ "modType": "UE4SS", "name": "Shared" }] },
    ]));
    rollback_mod(&e.t, 42, &saved).unwrap();
    assert_eq!(e.read_pak("Cool_P.pak"), "V1-PAK");
    assert_eq!(scripts(&e), (vec![("Shared".to_string(), true)], vec!["Shared".to_string()]));
    assert_eq!(e.by_file(), vec![(Some(4), vec!["Shared".to_string()]), (Some(7), vec!["Cool".to_string()])]);
    assert!(e.left_in_game().is_empty());
}

// --- links on pages with several files (gid 39) -------------------------------------

#[test]
fn a_link_keeps_its_chosen_file_in_its_own_receipt() {
    let rec = |file_id: Option<i64>, at: i64, version: Option<&str>, names: &[&str]| NexusInstallReceipt {
        mod_id: 5,
        file_id,
        installed_at: at,
        version: Some(version.map(String::from)),
        local_mods: Some(names.iter().map(|n| pak_ref(n)).collect()),
        ..Default::default()
    };
    let a = rec(Some(10), 1, Some("1.0"), &["Backpack50"]);
    let bob = pak_ref("BeastOfBurden");
    let out = tracker::merge_link_into_receipts(&[a.clone()], 5, &bob, Some(30), Some("1.0"), 5);
    assert_eq!(out, vec![a.clone(), rec(Some(30), 5, Some("1.0"), &["BeastOfBurden"])]);
    let files = [
        v2(10, "Backpack50", "1.0", "2024-01-01T00:00:00Z"),
        v2(30, "Beast of Burden", "1.0", "2024-02-01T00:00:00Z"),
        v2(31, "Beast of Burden", "1.1", "2024-03-01T00:00:00Z"),
    ];
    let v = evaluate_outdated(&out[1], &files);
    assert_eq!((v.outdated, v.latest_file_id), (true, Some(31)));
    assert!(!evaluate_outdated(&out[0], &files).outdated);

    // The receipt for the same file is joined…
    let same = rec(Some(30), 1, Some("1.0"), &["BeastExtra"]);
    let merged = tracker::merge_link_into_receipts(&[a, same], 5, &bob, Some(30), None, 9);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[1].local_mods, Some(vec![pak_ref("BeastExtra"), bob.clone()]));
    // …never a fileId-less receipt tracking other files.
    let null_other = rec(None, 1, None, &["Backpack50"]);
    let out = tracker::merge_link_into_receipts(&[null_other.clone()], 5, &bob, Some(30), None, 7);
    assert_eq!(out, vec![null_other, rec(Some(30), 7, None, &["BeastOfBurden"])]);
}

// --- the stale-successor sweep and file-less receipts (gid 40) ----------------------

#[test]
fn the_sweep_never_folds_a_file_less_receipt_into_another_variant() {
    let e = env();
    let at = parse_date_ms("2024-02-01T00:00:00Z").unwrap() as i64;
    let null_a = json!({ "modId": 5, "fileId": null, "installedAt": at, "version": null, "localMods": [{ "modType": "PAK", "name": "Backpack50" }] });
    let concrete_b = json!({ "modId": 5, "fileId": 20, "installedAt": at, "version": "1.0", "localMods": [{ "modType": "PAK", "name": "BeastOfBurden" }] });
    e.set_receipts(json!([null_a, concrete_b]));
    let before = e.raw_receipts();
    e.f().mod_files.insert(5, vec![v2(10, "Backpack50", "1.0", "2024-01-01T00:00:00Z"), v2(20, "Beast of Burden", "1.0", "2024-03-01T00:00:00Z")]);
    let p = check_updates(&e.t, true).unwrap();
    assert_eq!(e.raw_receipts(), before);
    assert_eq!(outdated_and_latest(&p), vec![(false, Some(10)), (false, Some(20))]);
    // Backpack50's own update is still seen.
    e.f().mod_files.get_mut(&5).unwrap().push(v2(11, "Backpack50", "1.1", "2024-04-01T00:00:00Z"));
    let p = check_updates(&e.t, true).unwrap();
    assert_eq!(outdated_and_latest(&p), vec![(true, Some(11)), (false, Some(20))]);
    assert_eq!(e.receipts().len(), 2);

    // A file-less receipt whose files the successor tracks is still retired.
    let e = env();
    let null_b = json!({ "modId": 5, "fileId": null, "installedAt": at, "version": null, "localMods": [{ "modType": "PAK", "name": "BeastOfBurden" }] });
    e.set_receipts(json!([null_b, concrete_b]));
    e.f().mod_files.insert(5, vec![v2(20, "Beast of Burden", "1.0", "2024-03-01T00:00:00Z")]);
    check_updates(&e.t, true).unwrap();
    assert_eq!(e.brief(), vec![b(20, "1.0", &["BeastOfBurden"])]);
}

// --- nexus-rollback.test.js ----------------------------------------------------------

impl Env {
    fn lua_main(&self, name: &str) -> String {
        crate::pjoin!(&self.g.ue4ss_mods, name, "Scripts", "main.lua")
    }
    fn put_lua(&self, name: &str, text: &str) {
        write(&self.lua_main(name), text);
    }
    fn read_lua(&self, name: &str) -> String {
        fs::read_to_string(self.lua_main(name)).unwrap()
    }
    fn archive(&self, r: &NexusInstallReceipt) -> String {
        let paks = [self.g.mods_dir.clone()];
        let locs = PakLocations { paks_paths: &paks, ue4ss_mods_path: Some(&self.g.ue4ss_mods) };
        archive_mod_version(&self.t.log, &locs, &retention_root(&self.t), r, 1000, true).unwrap().unwrap().dir
    }
    fn by_file(&self) -> Vec<(Option<i64>, Vec<String>)> {
        let mut v: Vec<_> = self.brief().into_iter().map(|(f, _, names)| (f, names)).collect();
        v.sort();
        v
    }
}

fn receipt(mod_id: i64, file_id: i64, version: &str, lms: Vec<LocalModRef>) -> NexusInstallReceipt {
    NexusInstallReceipt { mod_id, file_id: Some(file_id), version: Some(Some(version.into())), local_mods: Some(lms), ..Default::default() }
}

/// Mod 42: a pak and a Lua folder, v1.0 (file 7) updated to v2.0 (file 9).
/// The folder of the kept v1.0.
fn updated_hybrid(e: &Env, note_successor: bool) -> String {
    fs::write(e.pak("Cool_P.pak"), "V1-PAK").unwrap();
    e.put_lua("CoolLua", "V1-LUA");
    let v1 = receipt(42, 7, "1.0", vec![pak_ref("Cool"), lua_ref("CoolLua")]);
    let saved = e.archive(&v1);
    fs::write(e.pak("Cool_P.pak"), "V2-PAK").unwrap();
    e.put_lua("CoolLua", "V2-LUA");
    if note_successor {
        note_snapshot_successor(&e.t.log, &saved, Some(9));
    }
    e.set_receipts(json!([{ "modId": 42, "fileId": 9, "version": "2.0", "localMods": [
        { "modType": "PAK", "name": "Cool" }, { "modType": "UE4SS", "name": "CoolLua" }], "installedAt": 5 }]));
    saved
}

/// One page, two files side by side: A (file 1), and B, updated from file 2
/// to file 3. Rolling B back must leave A alone.
fn two_files_of_one_page(e: &Env, note_successor: bool) -> String {
    fs::write(e.pak("PageA_P.pak"), "A").unwrap();
    fs::write(e.pak("PageB_P.pak"), "B-V1").unwrap();
    let saved = e.archive(&receipt(42, 2, "1.0", vec![pak_ref("PageB")]));
    fs::write(e.pak("PageB_P.pak"), "B-V2").unwrap();
    if note_successor {
        note_snapshot_successor(&e.t.log, &saved, Some(3));
    }
    // A's receipt is the page's first, as it is after B's update appended its own.
    e.set_receipts(json!([
        { "modId": 42, "fileId": 1, "version": "1.0", "installedAt": 1, "localMods": [{ "modType": "PAK", "name": "PageA" }] },
        { "modId": 42, "fileId": 3, "version": "2.0", "installedAt": 3, "localMods": [{ "modType": "PAK", "name": "PageB" }] },
    ]));
    saved
}

fn ab_by_file() -> Vec<(Option<i64>, Vec<String>)> {
    vec![(Some(1), vec!["PageA".to_string()]), (Some(2), vec!["PageB".to_string()])]
}

#[test]
fn rollback_puts_the_kept_version_back_rewrites_the_receipt_and_uses_the_snapshot_up() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    assert_eq!(rollback_mod(&e.t, 42, &saved).unwrap(), Some("1.0".into()));
    assert_eq!(e.read_pak("Cool_P.pak"), "V1-PAK");
    assert_eq!(e.read_lua("CoolLua"), "V1-LUA");
    let r = e.receipts();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].mod_id, r[0].file_id, r[0].version_str()), (42, Some(7), Some("1.0")));
    assert_eq!(r[0].local_mods, Some(vec![pak_ref("Cool"), lua_ref("CoolLua")]));
    assert!(!Path::new(&saved).exists());
    assert!(e.left_in_game().is_empty());
    assert!(e.mods_updated_sent());
    assert!(log_text(&e.t).contains("Nexus rollback: mod 42 → v1.0"));
}

#[test]
fn a_file_the_game_holds_fails_the_whole_rollback_until_it_is_closed() {
    for (code, os) in [("EBUSY", 32), ("EPERM", 5)] {
        let e = env();
        let saved = updated_hybrid(&e, true);
        let before = e.raw_receipts();
        let _ = e.t.take_events();
        // EBUSY: the game holds the pak; EPERM: it has a file of the mod folder loaded.
        let locked = if code == "EBUSY" { e.pak("Cool_P.pak") } else { crate::pjoin!(&e.g.ue4ss_mods, "CoolLua") }.to_lowercase();
        let guard = fault::set(move |op, from, _| {
            (op == Op::Rename && np::resolve1(from).to_lowercase() == locked).then(|| fault::os(os)).flatten()
        });
        assert!(rollback_mod(&e.t, 42, &saved).unwrap_err().message.contains(code), "{code}");
        assert_eq!((e.read_pak("Cool_P.pak"), e.read_lua("CoolLua")), ("V2-PAK".into(), "V2-LUA".into()), "{code}");
        assert_eq!(e.raw_receipts(), before);
        assert_eq!(e.snapshots(42), vec!["1000"]);
        assert!(Path::new(&crate::pjoin!(&saved, "paks", "Cool_P.pak")).exists());
        assert!(e.left_in_game().is_empty());
        assert!(!e.mods_updated_sent());
        // Once the game is closed the same rollback goes through.
        drop(guard);
        rollback_mod(&e.t, 42, &saved).unwrap();
        assert_eq!(e.read_pak("Cool_P.pak"), "V1-PAK");
    }
}

#[test]
fn a_full_disk_while_the_kept_version_is_copied_touches_nothing() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    let _g = fault::set(|op, _, to| (op == Op::Copy && to.is_some_and(|t| t.contains("_hzmm_rollback_"))).then(|| fault::os(112)).flatten());
    assert!(rollback_mod(&e.t, 42, &saved).unwrap_err().message.contains("ENOSPC"));
    assert_eq!((e.read_pak("Cool_P.pak"), e.read_lua("CoolLua")), ("V2-PAK".into(), "V2-LUA".into()));
    assert_eq!(e.snapshots(42), vec!["1000"]);
    assert_eq!(e.receipts()[0].file_id, Some(9));
    assert!(e.left_in_game().is_empty());
}

#[test]
fn two_files_of_one_page_only_its_own_is_rolled_back() {
    for note in [true, false] {
        let e = env();
        let saved = two_files_of_one_page(&e, note);
        rollback_mod(&e.t, 42, &saved).unwrap();
        assert_eq!(e.read_pak("PageA_P.pak"), "A");
        assert_eq!(e.read_pak("PageB_P.pak"), "B-V1");
        assert_eq!(e.by_file(), ab_by_file(), "note successor: {note}");
    }
}

#[test]
fn refuses_when_it_cannot_tell_which_installed_file_the_kept_version_belongs_to() {
    let e = env();
    let saved = two_files_of_one_page(&e, false);
    // B's new version came under a new pak name: the names no longer say which receipt it is.
    fs::rename(e.pak("PageB_P.pak"), e.pak("PageB2_P.pak")).unwrap();
    let mut raw = e.raw_receipts().unwrap();
    raw[1]["localMods"] = json!([{ "modType": "PAK", "name": "PageB2" }]);
    e.set_receipts(raw);
    let before = e.raw_receipts();
    assert!(rollback_mod(&e.t, 42, &saved).unwrap_err().message.contains("cannot be told"));
    assert_eq!(e.paks(), vec!["PageA_P.pak", "PageB2_P.pak"]);
    assert_eq!(e.raw_receipts(), before);
    assert_eq!(e.snapshots(42), vec!["1000"]);
}

#[test]
fn takes_out_a_current_pak_under_another_name() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    // The newer version shipped its pak renamed, and the player made it win a conflict.
    fs::rename(e.pak("Cool_P.pak"), e.pak("z1_CoolV2_P.pak")).unwrap();
    let mut raw = e.raw_receipts().unwrap();
    raw[0]["localMods"] = json!([{ "modType": "PAK", "name": "z1_CoolV2" }, { "modType": "UE4SS", "name": "CoolLua" }]);
    e.set_receipts(raw);
    rollback_mod(&e.t, 42, &saved).unwrap();
    assert_eq!(e.paks(), vec!["Cool_P.pak"]);
    assert_eq!(e.read_pak("Cool_P.pak"), "V1-PAK");
}

#[test]
fn a_receipt_that_cannot_be_written_undoes_the_rollback() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    let before = e.raw_receipts();
    let _ = e.t.take_events();
    let guard = failing_config_saves(true);
    assert!(rollback_mod(&e.t, 42, &saved).unwrap_err().message.contains("ENOSPC"));
    drop(guard);
    assert_eq!((e.read_pak("Cool_P.pak"), e.read_lua("CoolLua")), ("V2-PAK".into(), "V2-LUA".into()));
    // The receipts in memory are the ones from before, not the half-written new ones.
    assert_eq!(e.raw_receipts(), before);
    assert_eq!((e.receipts()[0].file_id, e.receipts()[0].version_str().map(String::from)), (Some(9), Some("2.0".into())));
    assert_eq!(e.snapshots(42), vec!["1000"]);
    assert!(e.left_in_game().is_empty());
    assert!(!e.mods_updated_sent());
    // With room on the disk again the same rollback goes through.
    rollback_mod(&e.t, 42, &saved).unwrap();
    assert_eq!(e.read_pak("Cool_P.pak"), "V1-PAK");
}

#[test]
fn a_kept_version_missing_a_file_is_refused() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    let before = e.raw_receipts();
    fs::remove_file(crate::pjoin!(&saved, "paks", "Cool_P.pak")).unwrap();
    assert!(rollback_mod(&e.t, 42, &saved).unwrap_err().message.contains("incomplete"));
    assert_eq!((e.read_pak("Cool_P.pak"), e.read_lua("CoolLua")), ("V2-PAK".into(), "V2-LUA".into()));
    assert_eq!(e.raw_receipts(), before);
    assert_eq!(e.snapshots(42), vec!["1000"]);
    assert!(e.left_in_game().is_empty());
}

#[test]
fn when_the_replacing_file_is_gone_a_sibling_file_of_the_page_stays() {
    let e = env();
    let saved = two_files_of_one_page(&e, true);
    // The player removed B: its pak and receipt are gone, A is all that is left.
    fs::remove_file(e.pak("PageB_P.pak")).unwrap();
    let raw = e.raw_receipts().unwrap();
    e.set_receipts(json!([raw[0]]));
    rollback_mod(&e.t, 42, &saved).unwrap();
    assert_eq!(e.read_pak("PageA_P.pak"), "A");
    assert_eq!(e.read_pak("PageB_P.pak"), "B-V1");
    assert_eq!(e.by_file(), ab_by_file());
}

#[test]
fn refuses_a_snapshot_outside_this_mods_own() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    assert_eq!(rollback_mod(&e.t, 43, &saved).unwrap_err().message, "Invalid snapshot path");
    let up = np::join(&[saved.as_str(), "..", "..", ".."]);
    assert_eq!(rollback_mod(&e.t, 42, &up).unwrap_err().message, "Invalid snapshot path");
    assert_eq!(rollback_mod(&e.t, 42, "").unwrap_err().message, "Invalid snapshot");
    assert_eq!(rollback_mod(&e.t, 0, &saved).unwrap_err().message, "Invalid mod id");
    assert_eq!(e.read_pak("Cool_P.pak"), "V2-PAK");
}

// Which Library rows a kept version is offered on (appliesTo). It used to be
// every row of the page: pressed on file A's row, it rolled file B back.

#[test]
fn a_hybrid_is_offered_on_its_pak_row_and_its_mod_folder_row() {
    let e = env();
    let saved = updated_hybrid(&e, true);
    let list = e.versions(42);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].dir.as_str(), list[0].version.as_deref(), list[0].file_id), (saved.as_str(), Some("1.0"), Some(7)));
    let mut rows = list[0].applies_to.clone().unwrap();
    rows.sort();
    assert_eq!(rows, vec!["CoolLua", "Cool_P.pak"]);
}

#[test]
fn two_files_of_one_page_offer_only_the_rows_of_the_file_it_belongs_to() {
    for note in [true, false] {
        let e = env();
        two_files_of_one_page(&e, note);
        assert_eq!(e.versions(42)[0].applies_to, Some(vec!["PageB_P.pak".to_string()]), "note successor: {note}");
    }
    // A row switched off is still the same row.
    let e = env();
    two_files_of_one_page(&e, true);
    fs::rename(e.pak("PageB_P.pak"), e.pak("PageB_P.pak.disabled")).unwrap();
    assert_eq!(e.versions(42)[0].applies_to, Some(vec!["PageB_P.pak".to_string()]));
}

#[test]
fn no_row_when_the_replacing_file_is_gone_untellable_or_the_snapshot_incomplete() {
    let e = env();
    let saved = two_files_of_one_page(&e, true);
    let raw = e.raw_receipts().unwrap();
    let (a, b_rec) = (raw[0].clone(), raw[1].clone());
    e.set_receipts(json!([a]));
    assert_eq!(e.versions(42)[0].applies_to, Some(vec![]));

    // Two receipts and nothing that says which: the rollback would refuse.
    let mp = np::join2(&saved, "manifest.json");
    let mut manifest: Value = serde_json::from_str(&fs::read_to_string(&mp).unwrap()).unwrap();
    manifest["supersededBy"] = Value::Null;
    fs::write(&mp, manifest.to_string()).unwrap();
    let mut b2 = b_rec.clone();
    b2["localMods"] = json!([{ "modType": "PAK", "name": "PageB2" }]);
    e.set_receipts(json!([a, b2]));
    assert_eq!(e.versions(42)[0].applies_to, Some(vec![]));

    e.set_receipts(json!([a, b_rec]));
    assert_eq!(e.versions(42)[0].applies_to, Some(vec!["PageB_P.pak".to_string()]));
    fs::remove_file(crate::pjoin!(&saved, "paks", "PageB_P.pak")).unwrap();
    assert_eq!(e.versions(42)[0].applies_to, Some(vec![]));
}

#[test]
fn profile_sources_name_the_receipt_of_each_enabled_file() {
    let e = env();
    fs::write(e.pak("Cool_P.pak"), "x").unwrap();
    fs::write(e.pak("Mine_P.pak"), "x").unwrap();
    e.set_receipts(json!([{ "modId": 9, "fileId": 4, "version": "2", "installedAt": 1, "localMods": [{ "modType": "PAK", "name": "Cool" }] }]));
    let sources = resolve_nexus_sources(&e.t, &["Cool_P.pak".into(), "Mine_P.pak".into()]);
    assert_eq!(sources.len(), 1);
    assert_eq!((sources[0].filename.as_str(), sources[0].mod_id, sources[0].file_id), ("Cool_P.pak", 9, Some(4)));
}
