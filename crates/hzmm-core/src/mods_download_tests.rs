// Ported from tests/ipc/mods-download.test.js and mods-allowed-hosts.test.js,
// plus the V1 resolve / download flow against a fake Nexus.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::mods_scan::test_game;
use crate::net::fake::Reply;
use crate::test_util::{log_text, zip_bytes};
use crate::types::{LocalModRef, ModType};
use serde_json::json;
use std::fs;
use std::path::Path;

fn info(game: &str, mod_id: i64, file_id: Option<i64>) -> Option<NexusUrlInfo> {
    Some(NexusUrlInfo { game: game.into(), mod_id, file_id })
}

#[test]
fn parses_nexus_mod_urls() {
    assert_eq!(parse_nexus_url("https://www.nexusmods.com/humanitz/mods/123"), info("humanitz", 123, None));
    assert_eq!(
        parse_nexus_url("https://www.nexusmods.com/humanitz/mods/456?tab=files&file_id=789"),
        info("humanitz", 456, Some(789))
    );
    assert_eq!(
        parse_nexus_url("https://nexusmods.com/skyrimspecialedition/mods/999"),
        info("skyrimspecialedition", 999, None)
    );
    assert_eq!(
        parse_nexus_url("https://www.nexusmods.com/humanitz/mods/42?tab=description&file_id=100&foo=bar"),
        info("humanitz", 42, Some(100))
    );
    assert_eq!(parse_nexus_url("https://github.com/some/repo"), None);
    assert_eq!(parse_nexus_url("https://www.nexusmods.com/humanitz"), None);
    assert_eq!(parse_nexus_url("https://www.nexusmods.com/humanitz/mods/"), None);
    assert_eq!(parse_nexus_url(""), None);
    assert_eq!(parse_nexus_url("not a url"), None);
    assert_eq!(parse_nexus_url("https://evil.com/?x=nexusmods.com/foo/mods/1"), None);
    assert_eq!(parse_nexus_url("http://www.nexusmods.com/humanitz/mods/1"), None);
}

#[test]
fn download_file_names() {
    let cases: [(&str, Option<&str>, &str, &str); 7] = [
        ("https://cf-files.nexusmods.com/cdn/5743/SomeMod-1-0.rar?md5=x", Some("Other.zip"), "fb", "SomeMod-1-0.rar"),
        ("https://la.nexusmods.com/prod/Mod-90-1.7z?token=y", None, "fb", "Mod-90-1.7z"),
        ("https://cf-files.nexusmods.com/prod/0d/fc/70/0dfc7031-560c?sig=z", Some("Big Backpack-34-1-0.7z"), "fb", "Big_Backpack-34-1-0.7z"),
        ("https://cf-files.nexusmods.com/prod/aa/bb/guid", Some("CoolMod_P.pak"), "fb", "CoolMod_P.pak"),
        ("https://cf-files.nexusmods.com/prod/aa/bb/guid", None, "nexus_mod_34_100", "nexus_mod_34_100.zip"),
        ("https://cf-files.nexusmods.com/prod/aa/bb/guid", Some("..\\..\\evil.zip"), "fb", "evil.zip"),
        ("not a url", Some("Mod.rar"), "fb", "Mod.rar"),
    ];
    for (url, api, fb, want) in cases {
        assert_eq!(resolve_download_filename(url, api, fb), want, "{url}");
    }
    // One `_` per UTF-16 unit, like the JS replace; an empty fallback.
    assert_eq!(resolve_download_filename("https://x/guid", Some("模組😀.7z"), "fb"), "____.7z");
    assert_eq!(resolve_download_filename("https://x/guid", None, ""), "mod_download.zip");
}

#[test]
fn allowed_hosts_are_exact() {
    assert!(ALLOWED_MOD_HOSTS.contains(&"github.com"));
    assert!(ALLOWED_MOD_HOSTS.contains(&"objects.githubusercontent.com"));
    assert!(ALLOWED_MOD_HOSTS.contains(&"cf-files.nexusmods.com"));
    assert!(!ALLOWED_MOD_HOSTS.contains(&"nexusmods.com"));
    let legit = [
        "https://github.com/UE4SS-RE/RE-UE4SS/releases/download/experimental-latest/UE4SS.zip",
        "https://objects.githubusercontent.com/github-production-release-asset-2e65be/abc/def.zip",
        "https://codeload.github.com/user/repo/zip/refs/heads/main",
        "https://release-assets.githubusercontent.com/github-production-release-asset/abc/def.zip",
        "https://cf-files.nexusmods.com/cdn/1234/abc.zip",
        "https://amsterdam.nexusmods.com/some/path.zip",
        "https://chicago.nexusmods.com/any/path",
        "https://la.nexusmods.com/file.rar",
        "https://london.nexusmods.com/file.pak",
        "https://miami.nexusmods.com/x",
        "https://paris.nexusmods.com/x",
        "https://prague.nexusmods.com/x",
        "https://singapore.nexusmods.com/x",
        "https://files.nexus-cdn.com/1234/file.zip?md5=abc&expires=123",
        "https://supporter-files.nexus-cdn.com/1234/file.zip?md5=abc&expires=123",
        "https://premium-files.nexus-cdn.com/1234/file.zip",
    ];
    for u in legit {
        assert!(is_allowed_mod_url(u), "{u}");
    }
    let attacks = [
        "https://nexusmods.com/evil.zip",
        "https://forum.nexusmods.com/evil.zip",
        "https://evil.nexusmods.com/mod.zip",
        "https://cf-files.nexusmods.com.evil.com/fake.zip",
        "https://nexusmods.com.attacker.net/fake.zip",
        "https://nexus-cdn.com/evil.zip",
        "https://evil.nexus-cdn.com/mod.zip",
        "https://supporter-files.nexus-cdn.com.evil.com/fake.zip",
        "https://gist.github.com/user/abc/raw/mod.zip",
        "https://raw.githubusercontent.com/evil/repo/main/mod.zip",
        "http://github.com/owner/repo/releases/download/v1/mod.zip",
        "file:///C:/windows/system32/evil.zip",
        "data:application/zip;base64,ABC=",
        "javascript:alert(1)",
        "https://github.com@evil.com/mod.zip",
        "",
        "not a url",
        "://missing-scheme.com",
    ];
    for u in attacks {
        assert!(!is_allowed_mod_url(u), "{u}");
    }
}

// --- the V1 API -------------------------------------------------------------

const API: &str = "https://api.nexusmods.com/v1/games/humanitz/mods/34";

fn target(file_id: Option<i64>) -> NexusDownloadTarget {
    NexusDownloadTarget { game: "humanitz".into(), mod_id: 34, file_id, key: None, expires: None }
}

#[test]
fn latest_main_file_is_resolved_and_the_key_is_sent() {
    let t = test_core();
    t.net.push(Reply::json(&json!({ "files": [
        { "file_id": 1, "category_id": 1, "uploaded_timestamp": 100, "file_name": "Old.zip", "version": "1" },
        { "file_id": 2, "category_id": 4, "uploaded_timestamp": 900, "file_name": "Optional.zip" },
        { "file_id": 3, "category_id": 1, "uploaded_timestamp": 500, "file_name": "New.7z", "version": "2" },
    ] })));
    t.net.push(Reply::json(&json!([{ "URI": "https://cf-files.nexusmods.com/x/New.7z", "name": "Paris" }])));
    let r = resolve_nexus_download_url(&t, &target(None), "KEY").unwrap();
    assert_eq!(
        r,
        ResolvedDownload {
            url: "https://cf-files.nexusmods.com/x/New.7z".into(),
            name: "Paris".into(),
            file_name: Some("New.7z".into()),
            file_id: 3,
            version: Some("2".into()),
        }
    );
    assert_eq!(t.net.urls(), vec![format!("{API}/files.json"), format!("{API}/files/3/download_link.json")]);
    let seen = t.net.seen.lock().unwrap();
    assert_eq!(crate::net::header(&seen[0].2, "apikey"), Some("KEY"));
    assert_eq!(crate::net::header(&seen[0].2, "User-Agent"), Some("HZMM/2.0.0"));
    drop(seen);
    assert!(log_text(&t).contains("Nexus: resolved latest file_id=3 for mod 34"));
}

#[test]
fn a_named_file_reads_its_name_best_effort_and_passes_nxm_key() {
    let t = test_core();
    t.net.push(Reply::ok(500, "boom"));
    t.net.push(Reply::json(&json!([{ "URI": "https://files.nexus-cdn.com/guid" }])));
    let mut tg = target(Some(77));
    tg.key = Some("a b/c".into());
    tg.expires = Some("123".into());
    let r = resolve_nexus_download_url(&t, &tg, "KEY").unwrap();
    assert_eq!((r.file_id, r.file_name.as_deref(), r.name.as_str()), (77, None, "nexus_mod_34_77"));
    assert_eq!(t.net.urls()[1], format!("{API}/files/77/download_link.json?key=a%20b%2Fc&expires=123"));
    assert!(log_text(&t).contains("Nexus: file metadata fetch failed for 34:77: Nexus API error: HTTP 500"));
}

#[test]
fn api_refusals_carry_their_status() {
    let t = test_core();
    for (status, msg) in [
        (401, "Invalid Nexus Mods API key"),
        (403, "Nexus Mods API: Premium account required for API downloads"),
        (429, "Nexus API error: HTTP 429"),
    ] {
        t.net.push(Reply::ok(status, ""));
        let e = nexus_api_request(&t, "/x.json", "KEY").unwrap_err();
        assert_eq!((e.message.as_str(), e.status()), (msg, Some(status)));
    }
    t.net.push(Reply::ok(200, "not json"));
    assert_eq!(nexus_api_request(&t, "/x.json", "KEY").unwrap_err().message, "Invalid API response");
    t.net.push(Reply::json(&json!({ "files": [] })));
    assert_eq!(resolve_nexus_download_url(&t, &target(None), "K").unwrap_err().message, "No files found for this mod");
    t.net.push(Reply::json(&json!({ "file_name": "A.zip" })));
    t.net.push(Reply::json(&json!([])));
    assert_eq!(
        resolve_nexus_download_url(&t, &target(Some(5)), "K").unwrap_err().message,
        "No download links returned from Nexus API"
    );
}

// --- downloading and installing -----------------------------------------------

fn serve_zip(t: &TestCore, url: &'static str, bytes: Vec<u8>) {
    t.net.route(move |s| {
        if s.url == url {
            let len = bytes.len().to_string();
            Reply::with_headers(200, &[("content-type", "application/zip"), ("content-length", len.as_str())], bytes.clone())
        } else {
            Reply::ok(404, "")
        }
    });
}

#[test]
fn a_github_link_is_downloaded_installed_and_its_temp_removed() {
    let t = test_core();
    let g = test_game::make(&t);
    let url = "https://github.com/u/r/releases/download/v1/Cool.zip";
    serve_zip(&t, url, zip_bytes(&[("Cool_P.pak", b"PAK")]));
    let out = download_and_install_from_url(&t, url).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].mods, vec![LocalModRef { name: "Cool".into(), mod_type: ModType::Pak }]);
    assert_eq!(fs::read_to_string(np::join2(&g.mods_dir, "Cool_P.pak")).unwrap(), "PAK");
    let temp = crate::pjoin!(t.config_dir_str(), "temp");
    assert!(fsx::read_dir_names(&temp).map(|v| v.is_empty()).unwrap_or(true));
    assert!(t.take_events().contains(&CoreEvent::DownloadProgress(100)));
}

#[test]
fn a_download_that_ends_as_hzmm_closes_installs_nothing() {
    let t = test_core();
    let g = test_game::make(&t);
    let url = "https://github.com/u/r/releases/download/v1/Cool.zip";
    serve_zip(&t, url, zip_bytes(&[("Cool_P.pak", b"PAK")]));
    // The whole file came, and HZMM began closing (quitting, or the end of
    // the Windows session) as it ended.
    t.net.stop_downloads();
    assert_eq!(download_and_install_from_url(&t, url).unwrap_err().message, crate::net::DOWNLOAD_STOPPED);
    assert_eq!(t.net.urls(), vec![url]);
    assert!(!Path::new(&np::join2(&g.mods_dir, "Cool_P.pak")).exists());
    let temp = crate::pjoin!(t.config_dir_str(), "temp");
    assert!(fsx::read_dir_names(&temp).map(|v| v.is_empty()).unwrap_or(true));
}

#[test]
fn url_box_refusals() {
    let t = test_core();
    assert_eq!(download_and_install_from_url(&t, "ftp://x/y.zip").unwrap_err().message, "Invalid URL");
    assert_eq!(
        download_and_install_from_url(&t, "https://www.nexusmods.com/humanitz/mods/34").unwrap_err().message,
        "NEXUS_API_KEY_REQUIRED"
    );
    for u in ["http://github.com/a.zip", "https://example.com/a.zip"] {
        assert_eq!(
            download_and_install_from_url(&t, u).unwrap_err().message,
            "Download URL is not from an allowed source. Supported: Nexus Mods, GitHub."
        );
    }
    assert!(t.net.urls().is_empty());
}

#[test]
fn a_nexus_page_resolves_through_the_api_without_logging_the_token() {
    let t = test_core();
    let g = test_game::make(&t);
    t.config.set("nexusApiKey", json!("KEY")).unwrap();
    let cdn = "https://cf-files.nexusmods.com/prod/aa/bb/guid?token=SECRET";
    let zip = zip_bytes(&[("Cam_P.pak", b"CAM")]);
    t.net.route(move |s| match s.url {
        u if u.ends_with("/files.json") => Reply::json(&json!({ "files": [{ "file_id": 9, "category_id": 1, "file_name": "Cam-34-1.zip" }] })),
        u if u.ends_with("/files/9/download_link.json") => Reply::json(&json!([{ "URI": cdn, "name": "Paris" }])),
        u if u == cdn => Reply::with_headers(200, &[("content-type", "application/octet-stream")], zip.clone()),
        _ => Reply::ok(404, ""),
    });
    download_and_install_from_url(&t, "https://www.nexusmods.com/humanitz/mods/34").unwrap();
    assert!(Path::new(&np::join2(&g.mods_dir, "Cam_P.pak")).exists());
    let log = log_text(&t);
    assert!(log.contains("Nexus download: game=humanitz, mod=34, file=latest"));
    assert!(log.contains("Nexus resolved download from host: cf-files.nexusmods.com"));
    assert!(!log.contains("SECRET"));
}

#[test]
fn a_resolved_link_off_the_cdn_list_is_refused_by_host() {
    let t = test_core();
    let r = ResolvedDownload { url: "https://evil.example/x.zip?sig=1".into(), ..Default::default() };
    assert_eq!(
        download_and_install_resolved_file(&t, &r, 34, Some(9)).unwrap_err().message,
        "Resolved download URL is not from an allowed Nexus CDN host (\"evil.example\")"
    );
    let r = ResolvedDownload { url: "garbage".into(), ..Default::default() };
    assert_eq!(
        download_and_install_resolved_file(&t, &r, 34, None).unwrap_err().message,
        "Resolved download URL is not from an allowed Nexus CDN host"
    );
}

#[test]
fn a_failed_download_leaves_no_temp_and_the_sweep_clears_leftovers() {
    let t = test_core();
    test_game::make(&t);
    t.net.route(|_| Reply::ok(404, ""));
    let r = ResolvedDownload { url: "https://cf-files.nexusmods.com/x.zip".into(), ..Default::default() };
    assert_eq!(download_and_install_resolved_file(&t, &r, 1, Some(2)).unwrap_err().message, "Download failed with HTTP 404");
    let temp = crate::pjoin!(t.config_dir_str(), "temp");
    assert!(fsx::read_dir_names(&temp).unwrap().is_empty());
    fs::create_dir_all(crate::pjoin!(&temp, "dl_1", "x")).unwrap();
    cleanup_stale_download_temp(&t);
    assert!(!Path::new(&temp).exists());
}

#[test]
fn a_temp_folder_that_cannot_be_made_fails_as_node_s_mkdir_did() {
    let t = test_core();
    test_game::make(&t);
    // A file where the download temp folders go: nothing is fetched.
    let temp = crate::pjoin!(t.config_dir_str(), "temp");
    fs::write(&temp, "a file in the way").unwrap();
    let _clock = fsx::clock::pin("2026-12-01T10:00:00.250Z");
    let r = ResolvedDownload { url: "https://cf-files.nexusmods.com/x.zip".into(), ..Default::default() };
    let e = download_and_install_resolved_file(&t, &r, 1, Some(2)).unwrap_err();
    let dir = np::join2(&temp, &format!("dl_1_2_{}", fsx::now_ms()));
    assert_eq!((e.code, e.message), (Some("ENOTDIR"), format!("ENOTDIR: not a directory, mkdir '{dir}'")));
    assert!(t.net.urls().is_empty());
}
