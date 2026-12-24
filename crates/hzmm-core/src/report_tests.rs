// Ported from tests/ipc/report.test.js: what the player reviews is what gets
// sent, unticked parts and personal bits never leave the machine, and every
// failure says so instead of pretending the report went out.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::net::fake::Reply;
use crate::net::TransportError;
use crate::sys::Display;
use crate::test_util::log_text;
use flate2::read::GzDecoder;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::io::Read;

const API_KEY: &str = "nexus-api-key-SECRET-0123456789";
const USER: &str = "playerone";
const HOST: &str = "GAMING-RIG";
const ALL: [&str; 8] = ["context", "app", "hw", "disk", "av", "game", "mods", "log"];

/// The Windows query (PowerShell) answers for a fixed machine.
fn probe_json() -> String {
    json!({
        "caption": "Microsoft Windows 11 Pro", "displayVersion": "24H2", "build": "26100.4061",
        "gpu": [{ "name": "NVIDIA GeForce RTX 4070", "driver": "32.0.15.6094" }],
        "av": [{ "name": "Bitdefender Antivirus", "state": 266240 }, { "name": "Windows Defender", "state": 393472 }],
    })
    .to_string()
}

struct Env {
    t: TestCore,
    home: String,
}

fn env() -> Env {
    let t = test_core();
    let root = t.root_str();
    let paks = crate::pjoin!(root, "game", "HumanitZ", "Content", "Paks");
    fs::create_dir_all(np::join2(&paks, "~mods")).unwrap();
    fs::write(crate::pjoin!(paks, "~mods", "BetterTrade_P.pak"), vec![0u8; 2048]).unwrap();
    fs::write(np::join2(&paks, "Old_P.pak.disabled"), vec![0u8; 10]).unwrap();
    fs::write(np::join2(&paks, "pakchunk0-WindowsNoEditor.pak"), vec![0u8; 10]).unwrap();
    t.config.set("nexusApiKey", json!(API_KEY)).unwrap();
    t.config.set("gamePath", json!(np::join2(&root, "game"))).unwrap();
    t.config.set("lang", json!("zh-TW")).unwrap();
    *t.sys.machine.lock().unwrap() = Machine {
        user_name: USER.into(),
        host_name: HOST.into(),
        os_name: "Windows 11 Pro".into(),
        os_release: "10.0.26100".into(),
        cpu_model: Some("AMD Ryzen 7 7800X3D 8-Core Processor".into()),
        cpu_threads: 16,
        total_memory: 32 << 30,
        free_memory: 20 << 30,
        displays: vec![
            Display { width: 1920, height: 1080, scale: 1.5, primary: true },
            Display { width: 1920, height: 1080, scale: 1.0, primary: false },
        ],
        system_locale: "zh-TW".into(),
        preferred_languages: vec!["zh-TW".into(), "en-US".into()],
    };
    *t.sys.powershell.lock().unwrap() = Some(probe_json());
    let home = t.dirs.home_dir.to_string_lossy().into_owned();
    t.log.info("HZMM Manager started — version 2.0.0");
    t.log.info(format!("Using game at {home}\\Games\\HumanitZ"));
    t.log.warn(format!("request failed for key={API_KEY}"));
    t.log.info(format!("Signed in to Windows as {USER} on {HOST}"));
    t.net.route(|_| Reply::ok(201, r#"{"id":"AB12-CD34"}"#));
    Env { t, home }
}

fn keys(p: &ReportPreview) -> Vec<&str> {
    p.sections.iter().map(|s| s.key.as_str()).collect()
}

fn texts(p: &ReportPreview) -> HashMap<&str, &str> {
    p.sections.iter().map(|s| (s.key.as_str(), s.text.as_str())).collect()
}

fn parts(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn sent_payload(t: &TestCore) -> Value {
    let body = t.net.bodies.lock().unwrap().last().cloned().flatten().unwrap();
    let mut json = String::new();
    GzDecoder::new(&body[..]).read_to_string(&mut json).unwrap();
    serde_json::from_str(&json).unwrap()
}

// --- report:collect -------------------------------------------------------------

#[test]
fn collect_gathers_every_part_in_order_with_the_error_first() {
    let e = env();
    let preview = collect(&e.t, ReportSource::ErrorToast, Some("Install failed: boom"));
    assert_eq!(preview.token.len(), 36);
    assert_eq!(keys(&preview), ALL);
    let text = texts(&preview);
    assert_eq!(text["context"], "Install failed: boom");
    assert!(text["app"].contains("HZMM: 2.0.0 (portable)"), "{}", text["app"]);
    assert!(text["app"].contains("Microsoft Windows 11 Pro 24H2 (build 26100.4061)"));
    assert!(text["app"].contains("Windows language: zh-TW (preferred: zh-TW, en-US)"));
    assert!(text["hw"].contains("AMD Ryzen 7 7800X3D 8-Core Processor (16 threads)"), "{}", text["hw"]);
    assert!(text["hw"].contains("NVIDIA GeForce RTX 4070, driver 32.0.15.6094"));
    assert!(text["hw"].contains("1920x1080 at 150% (primary); 1920x1080 at 100%"));
    assert!(text["hw"].contains("RAM: 32 GB total, 20 GB free"));
    assert!(text["av"].contains("Bitdefender Antivirus: on, definitions up to date"));
    assert!(text["av"].contains("Windows Defender: off"));
    assert!(text["game"].contains("Paks/~mods"), "{}", text["game"]);
    assert!(text["mods"].contains("[on ] PAK    Paks/~mods/BetterTrade_P.pak (2.0 KB)"), "{}", text["mods"]);
    assert!(text["mods"].contains("[off] PAK    Paks/Old_P.pak.disabled"));
    assert!(!text["mods"].contains("pakchunk0"));
    assert!(text["log"].contains("HZMM Manager started"));
    assert_eq!(*e.t.sys.powershell_runs.lock().unwrap(), 1);
}

#[test]
fn collect_leaves_out_the_error_part_when_nothing_prompted_the_report() {
    let e = env();
    let preview = collect(&e.t, ReportSource::Settings, Some("   "));
    assert_eq!(keys(&preview), ALL[1..]);
}

#[test]
fn collect_masks_the_profile_folder_the_user_and_computer_names_and_the_api_key() {
    let e = env();
    let preview = collect(&e.t, ReportSource::ErrorToast, Some(&format!("Install failed in {}\\Downloads", e.home)));
    let all = preview.sections.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n");
    assert!(!all.contains(API_KEY));
    assert!(!all.to_lowercase().contains(&e.home.to_lowercase()));
    assert!(!all.contains(USER) && !all.contains(HOST));
    assert!(all.contains("%USERPROFILE%\\Games\\HumanitZ"));
    assert!(all.contains("Install failed in %USERPROFILE%\\Downloads"));
    assert!(all.contains("key=<hidden>"));
    assert!(all.contains("Signed in to Windows as <user> on <computer>"));
}

#[test]
fn collect_hides_the_query_of_every_url_in_the_error_and_the_log() {
    let e = env();
    e.t.log.warn("Download failed: https://cf-files.nexusmods.com/f/62/Cam.zip?md5=SIGNATURE&expires=1700000000&user_id=4242 (attempt 1)");
    let error = "Install failed: https://api.nexusmods.com/v1/games/humanitz/mods/62/files/368/download_link.json?key=LINKKEY&expires=1700000000";
    let preview = collect(&e.t, ReportSource::ErrorToast, Some(error));
    let text = texts(&preview);
    assert!(text["log"].contains("https://cf-files.nexusmods.com/f/62/Cam.zip?<hidden> (attempt 1)"), "{}", text["log"]);
    assert!(
        text["context"].contains("api.nexusmods.com/v1/games/humanitz/mods/62/files/368/download_link.json?<hidden>"),
        "{}",
        text["context"]
    );
    let all = preview.sections.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n");
    for leak in ["SIGNATURE", "user_id", "LINKKEY", "expires="] {
        assert!(!all.contains(leak), "{leak}");
    }
}

#[test]
fn collect_says_what_it_could_not_read_instead_of_failing_the_whole_report() {
    let e = env();
    e.t.config.remove("gamePath").unwrap();
    let preview = collect(&e.t, ReportSource::Settings, None);
    let text = texts(&preview);
    assert_eq!(text["game"], "Game folder: not set");
    assert!(text["mods"].contains("no mods scanned"));
}

#[test]
fn without_the_windows_query_the_report_says_so_and_goes_on() {
    let e = env();
    *e.t.sys.powershell.lock().unwrap() = None;
    let preview = collect(&e.t, ReportSource::Settings, None);
    let text = texts(&preview);
    assert!(text["app"].contains("Windows: Windows 11 Pro (10.0.26100), "), "{}", text["app"]);
    assert!(!text["hw"].contains("GPU: NVIDIA"));
    assert_eq!(text["av"], "Could not query Windows Security Center.");
    assert!(log_text(&e.t).contains("Report: system query failed: no PowerShell answer scripted"));
}

#[test]
fn a_long_error_is_cut_to_the_reports_limit() {
    let e = env();
    let long = "x".repeat(CONTEXT_MAX + 50);
    let preview = collect(&e.t, ReportSource::ErrorToast, Some(&long));
    assert_eq!(texts(&preview)["context"].len(), CONTEXT_MAX);
}

#[test]
fn the_webview_version_the_app_tells_is_in_the_report() {
    let e = env();
    assert!(texts(&collect(&e.t, ReportSource::Settings, None))["app"].contains("WebView2: unknown"));
    set_webview_version(&e.t, "131.0.2903.70");
    assert!(texts(&collect(&e.t, ReportSource::Settings, None))["app"].contains("WebView2: 131.0.2903.70"));
}

#[test]
fn where_hzmm_and_the_temp_folder_are_is_told_by_kind_and_drive() {
    let e = env();
    let text = texts(&collect(&e.t, ReportSource::Settings, None))["disk"].to_string();
    let drive = drive_of(&e.t.dirs.temp_dir.to_string_lossy());
    assert!(text.contains(&format!("Temp folder: drive {drive}, ")), "{text}");
    assert!(text.contains(" free of "), "{text}");
    assert!(text.contains("HZMM is in: a folder on drive "), "{text}");
    assert_eq!(drive_of("C:\\Users\\x\\Temp"), "C:");
    assert_eq!(drive_of("\\\\nas\\share\\temp"), "\\\\nas\\share");
    assert_eq!(drive_of("relative\\temp"), "");
}

#[test]
fn the_game_folder_is_told_by_kind_never_by_path() {
    assert_eq!(game_folder_kind("C:\\Program Files (x86)\\Steam\\steamapps\\common\\HumanitZ"), "Steam's default library (Program Files (x86))");
    assert_eq!(game_folder_kind("d:/SteamLibrary/steamapps/common/HumanitZ"), "a Steam library on drive D:");
    assert_eq!(game_folder_kind("E:\\Games\\HumanitZ"), "not a Steam library (drive E:)");
    assert_eq!(game_folder_kind("\\\\nas\\games\\HumanitZ"), "not a Steam library");
}

// --- report:send ----------------------------------------------------------------

#[test]
fn send_posts_exactly_the_ticked_parts_and_the_note_gzipped_and_returns_the_inbox_id() {
    let e = env();
    let preview = collect(&e.t, ReportSource::ErrorToast, Some("Install failed: boom"));
    let note = format!("  It crashed in {}\\Desktop  ", e.home);
    let id = send(&e.t, &preview.token, &parts(&["context", "app", "log"]), &note, " Jane ").unwrap();
    assert_eq!(id, "AB12-CD34");

    let seen = e.t.net.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let (method, url, headers) = &seen[0];
    assert_eq!((method.as_str(), url.as_str()), ("POST", endpoint().as_str()));
    assert_eq!(net::header(headers, "content-type"), Some("application/gzip"));
    let summary = percent_encoding::percent_decode_str(net::header(headers, "x-hzmm-summary").unwrap()).decode_utf8().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&summary).unwrap(),
        json!({ "v": "2.0.0", "src": "error-toast", "msg": "Install failed: boom" })
    );
    let payload = sent_payload(&e.t);
    let sent: Vec<&str> = payload["sections"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(sent, ["context", "app", "log"]);
    assert_eq!(payload["note"], "It crashed in %USERPROFILE%\\Desktop");
    assert_eq!(payload["nexusName"], "Jane");
    assert_eq!(payload["version"], "2.0.0");
    assert_eq!(payload["source"], "error-toast");
    assert!(!payload.to_string().contains(API_KEY));
    assert!(log_text(&e.t).contains("Problem report sent: AB12-CD34 ("));
}

#[test]
fn send_keeps_the_links_the_player_wrote_in_the_note() {
    let e = env();
    e.t.log.warn("Download failed: https://cf-files.nexusmods.com/f/62/Cam.zip?md5=SIGNATURE&expires=1700000000");
    let preview = collect(&e.t, ReportSource::Settings, None);
    let note = format!(
        "Recorded it: https://www.youtube.com/watch?v=abc123XYZ_0 (the file: \
         https://www.nexusmods.com/humanitz/mods/62?tab=files&file_id=368), saved in {}\\Videos",
        e.home
    );
    send(&e.t, &preview.token, &parts(&["log"]), &note, "").unwrap();
    let payload = sent_payload(&e.t);
    assert_eq!(
        payload["note"],
        "Recorded it: https://www.youtube.com/watch?v=abc123XYZ_0 (the file: \
         https://www.nexusmods.com/humanitz/mods/62?tab=files&file_id=368), saved in %USERPROFILE%\\Videos"
    );
    // What HZMM collected still has its URL queries hidden.
    let log = payload["sections"]["log"].as_str().unwrap();
    assert!(log.contains("https://cf-files.nexusmods.com/f/62/Cam.zip?<hidden>"), "{log}");
    assert!(!log.contains("SIGNATURE"), "{log}");
}

#[test]
fn the_window_cannot_claim_the_startup_error_source() {
    let e = env();
    let preview = collect(&e.t, ReportSource::StartupError, None);
    send(&e.t, &preview.token, &parts(&["app"]), "", "").unwrap();
    assert_eq!(sent_payload(&e.t)["source"], "settings");
}

#[test]
fn a_sent_report_cannot_be_sent_twice() {
    let e = env();
    let preview = collect(&e.t, ReportSource::Settings, None);
    send(&e.t, &preview.token, &parts(&["app"]), "", "").unwrap();
    assert!(send(&e.t, &preview.token, &parts(&["app"]), "", "").unwrap_err().message.contains("expired"));
    assert!(send(&e.t, "no-such-token", &parts(&["app"]), "", "").unwrap_err().message.contains("expired"));
}

#[test]
fn the_oldest_of_six_open_reports_expires() {
    let e = env();
    let tokens: Vec<String> = (0..6).map(|_| collect(&e.t, ReportSource::Settings, None).token).collect();
    assert!(send(&e.t, &tokens[0], &parts(&["app"]), "", "").unwrap_err().message.contains("expired"));
    assert_eq!(send(&e.t, &tokens[1], &parts(&["app"]), "", "").unwrap(), "AB12-CD34");
    assert_eq!(send(&e.t, &tokens[5], &parts(&["app"]), "", "").unwrap(), "AB12-CD34");
}

#[test]
fn an_empty_report_is_refused_without_touching_the_network() {
    let e = env();
    let preview = collect(&e.t, ReportSource::Settings, None);
    let err = send(&e.t, &preview.token, &[], "   ", "Jane").unwrap_err();
    assert!(err.message.contains("Nothing to send"), "{}", err.message);
    assert!(e.t.net.urls().is_empty());
}

#[test]
fn a_refused_report_says_why_and_stays_open_for_another_try() {
    let e = env();
    let preview = collect(&e.t, ReportSource::Settings, None);
    let try_send = || send(&e.t, &preview.token, &parts(&["app"]), "x", "");
    e.t.net.push(Reply::ok(500, "oops"));
    assert!(try_send().unwrap_err().message.contains("HTTP 500"));
    e.t.net.push(Reply::ok(429, ""));
    assert!(try_send().unwrap_err().message.contains("busy"));
    e.t.net.push(Reply::ok(201, r#"{"id":"not an id"}"#));
    assert!(try_send().unwrap_err().message.contains("HTTP 201"));
    e.t.net.push(Reply::Err(TransportError::Timeout));
    assert_eq!(try_send().unwrap_err().message, "The report server did not answer in time");
    e.t.net.push(Reply::ok(201, r#"{"id":"ZZ99-YY88"}"#));
    assert_eq!(try_send().unwrap(), "ZZ99-YY88");
    assert!(log_text(&e.t).contains(&format!("Problem report refused: HTTP 500 from {}", endpoint())));
}

// --- report:save ----------------------------------------------------------------

#[test]
fn save_writes_the_same_report_as_readable_text_with_a_bom_for_notepad() {
    let e = env();
    let preview = collect(&e.t, ReportSource::ErrorToast, Some("Install failed: boom"));
    let path = crate::pjoin!(e.t.root_str(), "saved", "report.txt");
    save_to(&e.t, &preview.token, &parts(&["context", "mods"]), "my note", "", &path).unwrap();
    let raw = fs::read_to_string(&path).unwrap();
    assert!(raw.starts_with('\u{FEFF}'));
    assert!(raw.contains("== 錯誤內容 ==\nInstall failed: boom"));
    assert!(raw.contains("== 已安裝的模組 =="));
    assert!(raw.contains("== 狀況說明 ==\nmy note"));
    assert!(!raw.contains("HZMM 記錄檔"));
    assert!(e.t.net.urls().is_empty());
    assert!(log_text(&e.t).contains("Problem report saved to a file"));
    let name = save_file_name(&e.t, &preview.token).unwrap();
    assert!(Regex::new(r"^HZMM-report-\d{8}-\d{6}\.txt$").unwrap().is_match(&name), "{name}");
}

#[test]
fn a_save_that_cannot_be_written_fails_as_node_s_write_did() {
    let e = env();
    let preview = collect(&e.t, ReportSource::ErrorToast, Some("Install failed: boom"));
    // The player picked a folder's name.
    let path = np::join2(&e.t.root_str(), "report.txt");
    fs::create_dir(&path).unwrap();
    let err = save_to(&e.t, &preview.token, &parts(&["context"]), "", "", &path).unwrap_err();
    assert_eq!(err.message, format!("EISDIR: illegal operation on a directory, open '{path}'"));
    assert!(std::path::Path::new(&path).is_dir());
}

// --- startup failure (native boxes) ---------------------------------------------

fn stack(home: &str) -> String {
    format!("Error: boom\n    at start ({home}\\AppData\\Local\\Temp\\x.js:1:1)")
}

/// Runs the startup flow; each box gets the next answer, then its cancel button.
fn startup(e: &Env, log_path: &str, answers: &[usize]) -> Vec<MessageBox> {
    let mut queue: VecDeque<usize> = answers.iter().copied().collect();
    let mut shown = Vec::new();
    offer_startup_failure_report(&e.t, &stack(&e.home), log_path, &mut |b: &MessageBox| {
        shown.push(b.clone());
        queue.pop_front().unwrap_or(b.cancel_id)
    });
    shown
}

fn report_files(e: &Env) -> Vec<String> {
    crate::fsx::read_dir_names(&np::join2(&e.t.config_dir_str(), "reports")).unwrap_or_default()
}

#[test]
fn closing_the_error_box_sends_nothing() {
    let e = env();
    let shown = startup(&e, "C:\\log.txt", &[1]);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].kind, BoxKind::Error);
    assert_eq!(shown[0].buttons, ["傳送回報", "關閉"]);
    assert!(shown[0].detail.contains("Error: boom"));
    assert!(shown[0].detail.ends_with("\n\nC:\\log.txt"));
    assert!(e.t.net.urls().is_empty());
    assert!(report_files(&e).is_empty());
}

#[test]
fn view_contents_opens_the_whole_report_then_asks_again() {
    let e = env();
    let shown = startup(&e, "", &[0, 1, 2]);
    let (confirm, again) = (&shown[1], &shown[2]);
    assert_eq!(confirm.buttons, ["傳送回報", "查看內容", "取消"]);
    assert!(confirm.detail.contains("錯誤內容\nHZMM 與 Windows"));
    assert!(confirm.detail.contains("按「查看內容」"));
    let opened = e.t.sys.opened_paths.lock().unwrap().clone();
    assert_eq!(opened.len(), 1);
    let text = fs::read_to_string(&opened[0]).unwrap();
    assert!(text.contains("== 錯誤內容 ==\nError: boom"));
    assert!(text.contains("== HZMM 記錄檔（最近 1000 行） =="));
    assert!(!text.contains(API_KEY));
    assert_eq!(again.message, confirm.message);
    assert!(e.t.net.urls().is_empty());
}

#[test]
fn send_from_the_startup_box_sends_the_report_and_cleans_up_its_file() {
    let e = env();
    let shown = startup(&e, "", &[0, 0, 0]);
    let done = shown.last().unwrap();
    assert_eq!((done.kind, done.message.as_str()), (BoxKind::Info, "回報已送出"));
    assert!(done.detail.contains("AB12-CD34"));
    let payload = sent_payload(&e.t);
    assert_eq!(payload["source"], "startup-error");
    let context = payload["sections"]["context"].as_str().unwrap();
    assert!(context.contains("%USERPROFILE%"));
    assert!(!context.to_lowercase().contains(&e.home.to_lowercase()));
    let sent: Vec<&str> = payload["sections"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(sent, ALL);
    assert!(report_files(&e).is_empty());
}

#[test]
fn cancel_on_the_confirm_box_sends_nothing() {
    let e = env();
    let shown = startup(&e, "", &[0, 2]);
    assert_eq!(shown.len(), 2);
    assert!(e.t.net.urls().is_empty());
}

#[test]
fn a_failed_send_says_why_and_where_the_saved_report_is() {
    let e = env();
    e.t.net.push(Reply::ok(503, ""));
    let shown = startup(&e, "", &[0, 0, 0]);
    let last = shown.last().unwrap();
    assert_eq!((last.kind, last.message.as_str()), (BoxKind::Warning, "回報沒有送出"));
    assert!(last.detail.contains("HTTP 503"));
    let files = report_files(&e);
    assert_eq!(files.len(), 1);
    assert!(files[0].starts_with("HZMM-startup-report-"));
    let saved = crate::pjoin!(e.t.config_dir_str(), "reports", files[0]);
    assert!(last.detail.contains(&saved));
}

#[test]
fn without_a_report_file_the_confirm_box_offers_no_view() {
    let e = env();
    let reports = np::join2(&e.t.config_dir_str(), "reports");
    fs::write(&reports, "a file in the way").unwrap();
    let shown = startup(&e, "", &[0, 1]);
    assert_eq!(shown[1].buttons, ["傳送回報", "取消"]);
    assert!(!shown[1].detail.contains("查看內容"));
    let log = log_text(&e.t);
    assert!(log.contains(&format!("Could not write the report file: EEXIST: file already exists, mkdir '{reports}'")), "{log}");
    assert!(e.t.net.urls().is_empty());
}

#[test]
fn fill_leaves_unknown_placeholders_alone() {
    assert_eq!(fill("{id} and {other}", &[("id", "AB12-CD34")]), "AB12-CD34 and {other}");
}

// --- the real Windows query --------------------------------------------------------

#[cfg(windows)]
#[test]
fn the_windows_query_runs_and_answers_json() {
    use crate::sys::System;
    let out = crate::sys::RealSystem.run_powershell(&probe_script(), PROBE_TIMEOUT).unwrap();
    let v: Value = serde_json::from_str(js::trim(&out)).unwrap();
    assert!(v["caption"].as_str().is_some_and(|c| c.contains("Windows")), "{out}");
    assert!(v["build"].as_str().is_some_and(|b| b.contains('.')), "{out}");
}

#[cfg(windows)]
#[test]
fn this_pc_answers_the_machine_questions() {
    use crate::sys::System;
    let m = crate::sys::RealSystem.machine();
    assert!(!m.user_name.is_empty() && !m.host_name.is_empty());
    assert!(m.os_name.starts_with("Windows") && m.os_release.starts_with("10."), "{m:?}");
    assert!(m.cpu_threads > 0 && m.total_memory > 0 && m.free_memory > 0);
    assert!(m.displays.iter().all(|d| d.width > 0 && d.height > 0 && d.scale >= 1.0), "{m:?}");
}
