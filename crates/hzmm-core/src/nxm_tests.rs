// Ported from tests/ipc/nxm.test.js, nxm-game-running.test.js and
// nxm-register.test.js. The install runs for real: a fake Nexus (V1 links,
// the V2 file list, a CDN serving zips) and a temp game folder.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::mods_scan::test_game::{self, Game};
use crate::mods_update_flow::retention_root;
use crate::net::fake::{Reply, Seen};
use crate::net::TransportError;
use crate::node_path as np;
use crate::nexus_install_tracker::read_receipts;
use crate::sys::System;
use crate::test_util::{log_text, zip_bytes};
use crate::types::{ModType, NexusModFile};
use serde_json::json;
use std::fs;
use std::thread;
use std::time::Instant;

// --- parsing ----------------------------------------------------------------

fn link(game: &str, mod_id: i64, file_id: i64, key: Option<&str>, expires: Option<&str>) -> Option<NxmLink> {
    Some(NxmLink { game: game.into(), mod_id, file_id, key: key.map(String::from), expires: expires.map(String::from) })
}

#[test]
fn parses_a_free_account_link_with_key_and_expiry() {
    assert_eq!(
        parse_nxm_url("nxm://humanitz/mods/123/files/456?key=abc-DEF_123&expires=1750000000&user_id=42"),
        link("humanitz", 123, 456, Some("abc-DEF_123"), Some("1750000000"))
    );
}

#[test]
fn parses_a_premium_link_without_key_or_expiry() {
    assert_eq!(parse_nxm_url("nxm://humanitz/mods/9/files/10"), link("humanitz", 9, 10, None, None));
}

#[test]
fn accepts_a_trailing_slash_and_lowercases_the_game() {
    assert_eq!(parse_nxm_url("nxm://HumanitZ/mods/1/files/2/").map(|l| l.game).as_deref(), Some("humanitz"));
}

#[test]
fn parses_links_for_other_games_too() {
    // The handler, not the parser, turns them away.
    let game = parse_nxm_url("nxm://skyrimspecialedition/mods/1/files/2").map(|l| l.game);
    assert_eq!(game.as_deref(), Some("skyrimspecialedition"));
}

#[test]
fn malformed_links_are_none() {
    for (label, url) in [
        ("wrong scheme", "https://humanitz/mods/1/files/2"),
        ("no host", "nxm:///mods/1/files/2"),
        ("host with dots (URL smuggling)", "nxm://humanitz.evil.com/mods/1/files/2"),
        ("missing files segment", "nxm://humanitz/mods/123"),
        ("non-numeric mod id", "nxm://humanitz/mods/abc/files/2"),
        ("non-numeric file id", "nxm://humanitz/mods/1/files/x"),
        ("zero mod id", "nxm://humanitz/mods/0/files/2"),
        ("zero file id", "nxm://humanitz/mods/1/files/0"),
        ("extra path segments", "nxm://humanitz/mods/1/files/2/extra"),
        ("id overflow (>10 digits)", "nxm://humanitz/mods/99999999999/files/2"),
        ("not a url", "definitely not a url"),
        ("empty string", ""),
    ] {
        assert_eq!(parse_nxm_url(url), None, "{label}");
    }
    assert_eq!(parse_nxm_url(&format!("nxm://humanitz/mods/1/files/2?key={}", "a".repeat(3000))), None, "oversized");
}

#[test]
fn a_key_or_expiry_off_the_whitelist_is_dropped_not_passed_through() {
    let bad_key = parse_nxm_url("nxm://humanitz/mods/1/files/2?key=abc%26injected%3D1&expires=123").unwrap();
    assert_eq!((bad_key.key, bad_key.expires.as_deref()), (None, Some("123")));
    assert_eq!(parse_nxm_url("nxm://humanitz/mods/1/files/2?key=ok&expires=12x3").unwrap().expires, None);
    let oversized = parse_nxm_url(&format!("nxm://humanitz/mods/1/files/2?key={}&expires=1", "a".repeat(300))).unwrap();
    assert_eq!(oversized.key, None);
}

#[test]
fn finds_the_link_among_the_arguments() {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        find_nxm_url_in_args(&args(&["C:\\app.exe", "--flag", "nxm://humanitz/mods/1/files/2"])).as_deref(),
        Some("nxm://humanitz/mods/1/files/2")
    );
    assert_eq!(find_nxm_url_in_args(&args(&["C:\\app.exe"])), None);
    assert_eq!(find_nxm_url_in_args(&[]), None);
}

// --- registration -------------------------------------------------------------

fn reg(t: &TestCore, key: &str, value: &str) -> Option<String> {
    t.sys.reg_get_string(Hive::CurrentUser, key, value)
}

fn our_command(t: &TestCore) -> String {
    format!("\"{}\" \"%1\"", t.dirs.exe_path.to_string_lossy())
}

fn st(enabled: bool, is_default: bool) -> NxmStatus {
    NxmStatus { enabled, is_default, error: None }
}

#[test]
fn turning_it_on_makes_this_exe_the_nxm_handler_and_off_takes_it_back() {
    let t = test_core();
    assert_eq!(status(&t), st(false, false));

    assert_eq!(set_enabled(&t, true).unwrap(), st(true, true));
    // What Electron's setAsDefaultProtocolClient wrote, so 1.x and 2.x agree.
    assert_eq!(reg(&t, CLASS_KEY, "").as_deref(), Some("URL:nxm"));
    assert_eq!(reg(&t, CLASS_KEY, "URL Protocol").as_deref(), Some(""));
    assert_eq!(reg(&t, COMMAND_KEY, ""), Some(our_command(&t)));
    assert_eq!(t.config.get_raw("nxmHandlerEnabled"), Some(json!(true)));
    assert_eq!(serde_json::to_value(status(&t)).unwrap(), json!({ "enabled": true, "isDefault": true }));

    assert_eq!(set_enabled(&t, false).unwrap(), st(false, false));
    assert!(t.sys.registry.lock().unwrap().is_empty());
    assert_eq!(t.config.get_raw("nxmHandlerEnabled"), Some(json!(false)));
    let log = log_text(&t);
    assert!(log.contains("nxm: handler enabled"));
    assert!(log.contains("nxm: handler disabled"));
}

#[test]
fn turning_it_off_leaves_another_managers_registration_alone() {
    let t = test_core();
    let vortex = "\"C:\\Program Files\\Black Tree Gaming Ltd\\Vortex\\Vortex.exe\" -d \"%1\"";
    t.sys.reg_set_string(Hive::CurrentUser, COMMAND_KEY, "", vortex).unwrap();
    t.config.set("nxmHandlerEnabled", json!(true)).unwrap();
    assert_eq!(status(&t), st(true, false));
    set_enabled(&t, false).unwrap();
    assert_eq!(reg(&t, COMMAND_KEY, "").as_deref(), Some(vortex));
}

#[test]
fn a_failed_registration_leaves_the_setting_off() {
    let t = test_core();
    *t.sys.reg_write_error.lock().unwrap() = Some("Access is denied.".into());
    let s = set_enabled(&t, true).unwrap();
    assert_eq!(s, NxmStatus { enabled: false, is_default: false, error: Some("register-failed") });
    assert_eq!(serde_json::to_value(&s).unwrap()["error"], json!("register-failed"));
    assert_eq!(t.config.get_raw("nxmHandlerEnabled"), None);
}

#[test]
fn startup_points_the_registration_at_where_the_exe_is_now() {
    // A portable exe moved since the player turned the handler on.
    let t = test_core();
    let moved_from = "\"D:\\Old\\HZMM Manager.exe\" \"%1\"";
    t.sys.reg_set_string(Hive::CurrentUser, COMMAND_KEY, "", moved_from).unwrap();
    ensure_registration(&t);
    assert_eq!(reg(&t, COMMAND_KEY, "").as_deref(), Some(moved_from), "off: the entry is not touched");

    t.config.set("nxmHandlerEnabled", json!(true)).unwrap();
    ensure_registration(&t);
    assert_eq!(reg(&t, COMMAND_KEY, ""), Some(our_command(&t)));
    assert!(status(&t).is_default);

    *t.sys.reg_write_error.lock().unwrap() = Some("Access is denied.".into());
    ensure_registration(&t);
    assert!(log_text(&t).contains("nxm: protocol re-registration failed"));
}

// --- handling a link ------------------------------------------------------------

const LINK: &str = "nxm://humanitz/mods/62/files/368?key=abc&expires=1999999999";

static V1_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/mods/62/files/([0-9]+)\.json$").unwrap());
static V1_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/mods/62/files/([0-9]+)/download_link\.json(\?|$)").unwrap());
static CDN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https://cf-files\.nexusmods\.com/f([0-9]+)\.zip$").unwrap());

fn v2(file_id: i64, version: &str, date: &str) -> NexusModFile {
    NexusModFile {
        file_id,
        name: "Cam".into(),
        version: version.into(),
        category_id: 1,
        category_name: "MAIN".into(),
        uploaded_timestamp: json!(date),
        ..Default::default()
    }
}

/// Mod 62 hosts Cam 1.0 (file 300) and Cam 1.1 (file 368), each a zip
/// holding Cam_P.pak. `refuse_link`: download_link answers 403.
fn nexus(s: &Seen, refuse_link: bool) -> Reply {
    let files = |id: i64| (id == 62).then(|| vec![v2(300, "1.0", "2024-01-01T00:00:00Z"), v2(368, "1.1", "2024-02-01T00:00:00Z")]);
    if let Some(r) = crate::nexus_v2::fake::answer(s, &files) {
        return r;
    }
    if let Some(c) = CDN.captures(s.url) {
        let content = match &c[1] {
            "300" => "cam 1.0",
            "368" => "cam 1.1",
            _ => return Reply::ok(404, ""),
        };
        return Reply::with_headers(200, &[("content-type", "application/zip")], zip_bytes(&[("Cam_P.pak", content.as_bytes())]));
    }
    if let Some(c) = V1_LINK.captures(s.url) {
        if refuse_link {
            return Reply::json_status(403, &json!({ "message": "Forbidden" }));
        }
        return Reply::json(&json!([{ "URI": format!("https://cf-files.nexusmods.com/f{}.zip", &c[1]), "name": "CF" }]));
    }
    if let Some(c) = V1_FILE.captures(s.url) {
        return Reply::json(&json!({ "file_name": format!("f{}.zip", &c[1]) }));
    }
    Reply::ok(404, "")
}

struct Env {
    t: TestCore,
    g: Game,
}

fn env_with(refuse_link: bool) -> Env {
    let t = test_core();
    let g = test_game::make(&t);
    t.config.set("nxmHandlerEnabled", json!(true)).unwrap();
    t.config.set("nexusApiKey", json!("test-key")).unwrap();
    t.net.route(move |s| nexus(s, refuse_link));
    Env { t, g }
}

fn env() -> Env {
    env_with(false)
}

impl Env {
    fn game_running(&self) {
        self.t.sys.running.lock().unwrap().push("HumanitZ-Win64-Shipping.exe".into());
    }
    /// The nxm events sent since the last call.
    fn nxm_events(&self) -> Vec<CoreEvent> {
        self.t
            .take_events()
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    CoreEvent::NxmInstallStarted { .. }
                        | CoreEvent::NxmInstallDone { .. }
                        | CoreEvent::NxmInstallFailed { .. }
                        | CoreEvent::NxmWrongGame { .. }
                        | CoreEvent::NxmConfirmGameRunning { .. }
                )
            })
            .collect()
    }
    fn downloads(&self) -> usize {
        self.t.net.urls().iter().filter(|u| CDN.is_match(u)).count()
    }
    fn paks(&self) -> Vec<String> {
        let mut v = fsx::read_dir_names(&self.g.mods_dir).unwrap_or_default();
        v.sort();
        v
    }
    fn pak(&self, name: &str) -> String {
        fs::read_to_string(np::join2(&self.g.mods_dir, name)).unwrap()
    }
}

fn started(file_id: i64) -> CoreEvent {
    CoreEvent::NxmInstallStarted { mod_id: 62, file_id }
}

fn done(file_id: i64, updated: bool) -> CoreEvent {
    let mods = vec![LocalModRef { name: "Cam".into(), mod_type: ModType::Pak }];
    CoreEvent::NxmInstallDone { mod_id: 62, file_id, mods, updated }
}

fn confirm(q: &GameRunningQuestion) -> CoreEvent {
    CoreEvent::NxmConfirmGameRunning { request_id: q.request_id.clone(), mod_id: q.mod_id, file_id: q.file_id }
}

fn wait_for_question(t: &TestCore) -> GameRunningQuestion {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(q) = pending_game_running(t).into_iter().next() {
            return q;
        }
        assert!(Instant::now() < deadline, "the window was never asked");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_link_installs_without_asking_when_the_game_is_not_running() {
    let e = env();
    handle_url(&e.t, LINK);
    assert_eq!(e.nxm_events(), vec![started(368), done(368, false)]);
    assert_eq!(e.paks(), vec!["Cam_P.pak"]);
    assert_eq!(e.pak("Cam_P.pak"), "cam 1.1");
    // The link's key and expiry make download_link work for a free account.
    let asked = "https://api.nexusmods.com/v1/games/humanitz/mods/62/files/368/download_link.json?key=abc&expires=1999999999";
    assert!(e.t.net.urls().iter().any(|u| u == asked));
    // Recorded, so the update checker follows it.
    let receipts = read_receipts(&e.t);
    assert_eq!(receipts.iter().map(|r| (r.mod_id, r.file_id)).collect::<Vec<_>>(), vec![(62, Some(368))]);
    assert!(log_text(&e.t).contains("nxm: installed mod 62 file 368"));
}

#[test]
fn while_the_game_runs_it_asks_first_and_installs_nothing_when_the_player_cancels() {
    let e = env();
    e.game_running();
    let q = thread::scope(|s| {
        let clicked = s.spawn(|| handle_url(&e.t, LINK));
        let q = wait_for_question(&e.t);
        // Names the mod and the file: two files of one page are two questions.
        assert_eq!((q.mod_id, q.file_id), (62, 368));
        assert!(e.t.net.urls().is_empty());
        assert!(answer_game_running(&e.t, &q.request_id, false));
        clicked.join().unwrap();
        q
    });
    // (The app brings its window out of the tray for the question.)
    assert_eq!(e.nxm_events(), vec![confirm(&q)]);
    assert!(e.t.net.urls().is_empty());
    assert!(e.paks().is_empty());
    assert!(log_text(&e.t).contains("nxm: 62:368 not installed — the game is running and the player chose to wait"));
}

#[test]
fn while_the_game_runs_it_installs_once_the_player_confirms() {
    let e = env();
    e.game_running();
    let q = thread::scope(|s| {
        let clicked = s.spawn(|| handle_url(&e.t, LINK));
        let q = wait_for_question(&e.t);
        assert!(answer_game_running(&e.t, &q.request_id, true));
        clicked.join().unwrap();
        q
    });
    assert_eq!(e.nxm_events(), vec![confirm(&q), started(368), done(368, false)]);
    assert_eq!(e.paks(), vec!["Cam_P.pak"]);
}

#[test]
fn the_same_link_clicked_again_asks_again_and_still_installs_once() {
    let e = env();
    e.game_running();
    let q = thread::scope(|s| {
        let clicked = s.spawn(|| handle_url(&e.t, LINK));
        let q = wait_for_question(&e.t);
        // Returns at once: the first click's install is the one waiting.
        handle_url(&e.t, LINK);
        assert_eq!(pending_game_running(&e.t).len(), 1);
        assert!(answer_game_running(&e.t, &q.request_id, true));
        clicked.join().unwrap();
        q
    });
    assert_eq!(e.nxm_events(), vec![confirm(&q), confirm(&q), started(368), done(368, false)]);
    assert_eq!(e.downloads(), 1);
    assert!(log_text(&e.t).contains("nxm: 62:368 clicked again — its question is shown again"));
}

#[test]
fn a_window_that_reloaded_gets_the_open_questions() {
    let e = env();
    e.game_running();
    thread::scope(|s| {
        let clicked = s.spawn(|| handle_url(&e.t, LINK));
        let q = wait_for_question(&e.t);
        let uuid = Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").unwrap();
        assert!(uuid.is_match(&q.request_id), "{}", q.request_id);
        assert_eq!(
            serde_json::to_value(pending_game_running(&e.t)).unwrap(),
            json!([{ "requestId": q.request_id, "modId": 62, "fileId": 368 }])
        );
        assert!(answer_game_running(&e.t, &q.request_id, false));
        clicked.join().unwrap();
    });
    assert!(pending_game_running(&e.t).is_empty());
}

#[test]
fn no_answer_within_the_time_limit_counts_as_dont() {
    assert_eq!(ANSWER_TIMEOUT, Duration::from_secs(10 * 60));
    let e = env();
    e.game_running();
    *e.t.state.nxm.answer_timeout.lock().unwrap() = Some(Duration::from_millis(30));
    handle_url(&e.t, LINK);
    let events = e.nxm_events();
    let [CoreEvent::NxmConfirmGameRunning { request_id, mod_id: 62, file_id: 368 }] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert!(e.t.net.urls().is_empty());
    assert!(pending_game_running(&e.t).is_empty());
    // A late answer finds nothing to settle.
    assert!(!answer_game_running(&e.t, request_id, true));
    // The link is free to be clicked again.
    e.t.sys.running.lock().unwrap().clear();
    handle_url(&e.t, LINK);
    assert_eq!(e.paks(), vec!["Cam_P.pak"]);
}

#[test]
fn answers_that_match_no_open_question_are_refused() {
    let t = test_core();
    assert!(!answer_game_running(&t, "not-a-request", true));
}

#[test]
fn a_link_without_an_api_key_tells_the_window_and_installs_nothing() {
    // The window turns the code into "set your Nexus API key first", with a
    // button to the key in Settings.
    let e = env();
    e.t.config.remove("nexusApiKey").unwrap();
    handle_url(&e.t, LINK);
    assert_eq!(e.nxm_events(), vec![CoreEvent::NxmInstallFailed { mod_id: 62, error: "NEXUS_API_KEY_REQUIRED".into() }]);
    assert!(e.t.net.urls().is_empty());
}

#[test]
fn links_are_dropped_when_malformed_for_another_game_or_while_off() {
    let e = env();
    handle_url(&e.t, "nxm://humanitz/mods/0/files/2");
    handle_url(&e.t, "nxm://skyrimspecialedition/mods/1/files/2");
    assert_eq!(e.nxm_events(), vec![CoreEvent::NxmWrongGame { game: "skyrimspecialedition".into() }]);
    // Windows can still deliver links while the setting is off.
    e.t.config.set("nxmHandlerEnabled", json!(false)).unwrap();
    handle_url(&e.t, LINK);
    assert!(e.nxm_events().is_empty());
    assert!(e.t.net.urls().is_empty());
    let log = log_text(&e.t);
    assert!(log.contains("nxm: dropped malformed link"));
    assert!(log.contains("nxm: link for other game \"skyrimspecialedition\" — ignored"));
    assert!(log.contains("nxm: link received while handler disabled — ignored"));
}

#[test]
fn a_failed_install_tells_the_window_without_logging_the_key() {
    let e = env_with(true);
    handle_url(&e.t, "nxm://humanitz/mods/62/files/368?key=SECRETKEY&expires=1999999999");
    let msg = "Nexus Mods API: Premium account required for API downloads";
    assert_eq!(e.nxm_events(), vec![started(368), CoreEvent::NxmInstallFailed { mod_id: 62, error: msg.into() }]);
    let log = log_text(&e.t);
    assert!(log.contains(&format!("nxm: install failed for 62:368: {msg}")));
    assert!(!log.contains("SECRETKEY"));
    assert!(e.paks().is_empty());
    assert!(e.t.state.nxm.in_flight.lock().unwrap().is_empty());
}

/// A network failure as reqwest words it on its own, with the whole URL.
fn reset(s: &Seen) -> Reply {
    Reply::Err(TransportError::Other(format!("error sending request for url ({}): connection reset", s.url)))
}

/// The failure the window got for an install that failed.
fn failure(e: &Env) -> String {
    match e.nxm_events().last() {
        Some(CoreEvent::NxmInstallFailed { error, .. }) => error.clone(),
        other => panic!("no failure: {other:?}"),
    }
}

#[test]
fn a_network_failure_names_the_host_not_the_links_key_or_the_signed_url() {
    // Resolving the link: its key and expiry are in the query.
    let e = env();
    e.t.net.route(|s| if V1_LINK.is_match(s.url) { reset(s) } else { nexus(s, false) });
    handle_url(&e.t, "nxm://humanitz/mods/62/files/368?key=SECRETKEY&expires=1999999999");
    let error = failure(&e);
    assert_eq!(error, "error sending request for url (api.nexusmods.com): connection reset");
    let log = log_text(&e.t);
    assert!(log.contains(&format!("nxm: install failed for 62:368: {error}")));
    assert!(!log.contains("SECRETKEY") && !log.contains("download_link"), "{log}");

    // Downloading: the CDN link is signed.
    let e = env();
    let signed = "https://cf-files.nexusmods.com/f368.zip?md5=SIGNATURE&expires=1999999999&user_id=42";
    e.t.net.route(move |s| match s.url {
        u if u.starts_with("https://cf-files.nexusmods.com/") => reset(s),
        u if V1_LINK.is_match(u) => Reply::json(&json!([{ "URI": signed, "name": "CF" }])),
        _ => nexus(s, false),
    });
    handle_url(&e.t, LINK);
    let error = failure(&e);
    assert_eq!(error, "Download failed: error sending request for url (cf-files.nexusmods.com): connection reset");
    let log = log_text(&e.t);
    assert!(log.contains(&error));
    assert!(!log.contains("SIGNATURE") && !log.contains("user_id"), "{log}");
    assert!(e.paks().is_empty());
}

#[test]
fn a_link_for_a_newer_file_updates_the_installed_one_in_place() {
    // The free-account update path: the same keep-state / keep-version
    // wrapper as the Premium one-click update.
    let e = env();
    handle_url(&e.t, "nxm://humanitz/mods/62/files/300?key=abc&expires=1999999999");
    assert_eq!(e.nxm_events(), vec![started(300), done(300, false)]);
    // The player turned it off; the update keeps it off.
    fs::rename(np::join2(&e.g.mods_dir, "Cam_P.pak"), np::join2(&e.g.mods_dir, "Cam_P.pak.disabled")).unwrap();

    handle_url(&e.t, LINK);
    assert_eq!(e.nxm_events(), vec![started(368), done(368, true)]);
    assert_eq!(e.paks(), vec!["Cam_P.pak.disabled"]);
    assert_eq!(e.pak("Cam_P.pak.disabled"), "cam 1.1");
    let receipts = read_receipts(&e.t);
    assert_eq!(receipts.iter().map(|r| r.file_id).collect::<Vec<_>>(), vec![Some(368)]);
    // 1.0 is kept for a rollback.
    assert_eq!(fsx::read_dir_names(&np::join2(&retention_root(&e.t), "62")).unwrap().len(), 1);
    assert!(log_text(&e.t).contains("nxm: updated mod 62 file 368"));
}
