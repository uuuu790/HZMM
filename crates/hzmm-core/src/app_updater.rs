//! services/app-updater.ts — HZMM's own updates from its GitHub releases.
//!
//! A release carries one `.exe` asset and a `SHA256: <64 hex>` line in its
//! notes; the download is refused without that line or when it differs.

use crate::archive::{self, ProgressFn};
use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::github_release::GithubRelease;
use crate::net::{self, RequestOptions};
use crate::node_path as np;
use crate::types::UpdateCheckInfo;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

pub const REPO: &str = "uuuu790/HZMM";
const REQUEST_TIMEOUT: Duration = Duration::from_millis(10000);
/// Matched exactly on every redirect hop; GitHub rotates release-asset
/// redirects between objects. and release-assets., so both are listed.
pub const ALLOWED_DOWNLOAD_HOSTS: [&str; 3] =
    ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
const ALLOWED_API_HOSTS: [&str; 4] =
    ["api.github.com", "github.com", "objects.githubusercontent.com", "codeload.github.com"];

#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedUpdate {
    pub path: String,
    pub hash: String,
}

/// The SHA-256 checked at download time, so install can re-check the file
/// just before it replaces the running exe.
#[derive(Default)]
pub struct State {
    last_verified: Mutex<Option<VerifiedUpdate>>,
}

fn github_get(core: &Core, endpoint: &str) -> Result<serde_json::Value> {
    let opts = RequestOptions {
        headers: vec![
            ("User-Agent".into(), core.user_agent()),
            ("Accept".into(), "application/vnd.github.v3+json".into()),
        ],
        timeout: REQUEST_TIMEOUT,
        timeout_message: "GitHub API request timed out",
        allowed_redirect_hosts: &ALLOWED_API_HOSTS,
        max_redirects: 5,
        ..Default::default()
    };
    let res = net::request(core.net.as_ref(), &format!("https://api.github.com{endpoint}"), &opts)?;
    if !(200..300).contains(&res.status) {
        return Err(Error::msg(format!("GitHub API error: HTTP {}", res.status)));
    }
    serde_json::from_slice(&res.body).map_err(|_| Error::msg("Failed to parse GitHub response"))
}

fn version_parts(v: &str) -> Vec<f64> {
    let v = v.strip_prefix('v').unwrap_or(v);
    let core = v.split('-').next().unwrap_or("");
    core.split('.')
        .map(|p| {
            let p = crate::js::trim(p);
            if p.is_empty() {
                0.0
            } else {
                p.parse::<f64>().ok().filter(|n| !n.is_nan()).unwrap_or(0.0)
            }
        })
        .collect()
}

/// Whether `latest` is newer than `current` (pre-release suffixes ignored).
pub fn compare_versions(current: &str, latest: &str) -> bool {
    let a = version_parts(current);
    let b = version_parts(latest);
    for i in 0..a.len().max(b.len()) {
        let av = a.get(i).copied().unwrap_or(0.0);
        let bv = b.get(i).copied().unwrap_or(0.0);
        if bv > av {
            return true;
        }
        if bv < av {
            return false;
        }
    }
    false
}

/// https only; github.com only under this repo's release downloads; the CDN
/// redirect targets by host.
pub fn is_allowed_download_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let host = parsed.host_str().unwrap_or("");
    if host == "github.com" {
        return parsed.path().starts_with(&format!("/{REPO}/releases/download/"));
    }
    ALLOWED_DOWNLOAD_HOSTS.contains(&host)
}

/// The file read as fs.createReadStream read it, failing as Node reported
/// it: the open names the file, a read does not.
pub fn compute_file_hash(path: &str) -> Result<String> {
    let mut f = std::fs::File::open(path).map_err(|e| {
        // Windows won't open a folder as a file (access denied). Node opened
        // it, and the first read failed: EISDIR, `read`.
        if e.kind() == std::io::ErrorKind::PermissionDenied && std::path::Path::new(path).is_dir() {
            return crate::error::is_a_directory("read", None);
        }
        crate::error::fs_op_error(e, "open", Some(path), None)
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| crate::error::fs_op_error(e, "read", None, None))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

static SHA_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"SHA256:\s*([a-fA-F0-9]{64})").unwrap());

pub fn check_for_update(core: &Core) -> Result<UpdateCheckInfo> {
    let current = core.app_version.clone();
    core.log.info(&format!("Checking for updates... current version: {current}"));
    let v = github_get(core, &format!("/repos/{REPO}/releases/latest"))?;
    let release: Option<GithubRelease> = serde_json::from_value(v).ok();
    let Some(release) = release.filter(|r| !r.tag_name.is_empty()) else {
        return Err(Error::msg("No release found"));
    };
    let latest = release.tag_name.clone();
    let has_update = compare_versions(&current, &latest);
    let asset = release
        .assets
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|a| a.name.to_lowercase().ends_with(".exe"));
    let body = release.body.clone().unwrap_or_default();
    let expected_hash = SHA_LINE.captures(&body).map(|c| c[1].to_lowercase());
    let info = UpdateCheckInfo {
        has_update,
        current_version: current.clone(),
        latest_version: latest.clone(),
        download_url: asset.map(|a| a.browser_download_url.clone()).filter(|u| !u.is_empty()),
        expected_hash,
        changelog: body,
        error: None,
    };
    if has_update {
        core.log.info(&format!("Update available: {latest}"));
    } else {
        core.log.info(&format!("Already up to date: {current}"));
    }
    Ok(info)
}

pub fn verified_update(core: &Core) -> Option<VerifiedUpdate> {
    core.state.app_update.last_verified.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn update_dest_path(core: &Core) -> String {
    np::join2(&core.config_dir_str(), "hzmm-update.exe")
}

pub fn download_update(
    core: &Core,
    url: &str,
    expected_hash: Option<&str>,
    on_progress: Option<&ProgressFn<'_>>,
) -> Result<String> {
    if !is_allowed_download_url(url) {
        return Err(Error::msg("Update URL is not from an allowed source"));
    }
    let dest = update_dest_path(core);
    if std::path::Path::new(&dest).exists() {
        crate::fsx::unlink(&dest)?;
    }
    core.log.info(&format!("Downloading update from: {url}"));
    archive::download_file(core, url, &dest, on_progress, &ALLOWED_DOWNLOAD_HOSTS)?;
    let Some(expected) = expected_hash.filter(|h| !h.is_empty()) else {
        let _ = std::fs::remove_file(&dest);
        return Err(Error::msg("Update integrity check failed: release notes missing SHA256 hash"));
    };
    let actual = compute_file_hash(&dest)?;
    if actual != expected.to_lowercase() {
        crate::fsx::unlink(&dest)?;
        return Err(Error::msg(format!(
            "Update integrity check failed (expected {}..., got {}...)",
            crate::js::slice_utf16(expected, 16),
            &actual[..16]
        )));
    }
    core.log.info(&format!("Update integrity verified: SHA256 {}...", &actual[..16]));
    *core.state.app_update.last_verified.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(VerifiedUpdate { path: dest.clone(), hash: actual });
    core.log.info(&format!("Update downloaded to: {dest}"));
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::net::fake::Reply;

    #[test]
    fn versions() {
        assert!(compare_versions("1.7.9", "v2.0.0"));
        assert!(compare_versions("2.0.0", "2.0.1"));
        assert!(!compare_versions("2.0.0", "2.0.0-beta"));
        assert!(!compare_versions("2.0.1", "2.0.0"));
        assert!(compare_versions("1.9", "1.10"));
        assert!(!compare_versions("2.0", "2.0.0"));
    }

    #[test]
    fn download_urls() {
        assert!(is_allowed_download_url("https://github.com/uuuu790/HZMM/releases/download/v2.0.0/HZMM.Manager.exe"));
        assert!(!is_allowed_download_url("https://github.com/evil/HZMM/releases/download/v2.0.0/x.exe"));
        assert!(!is_allowed_download_url("http://github.com/uuuu790/HZMM/releases/download/v2.0.0/x.exe"));
        assert!(is_allowed_download_url("https://release-assets.githubusercontent.com/abc"));
        assert!(!is_allowed_download_url("https://evil.githubusercontent.com/abc"));
        assert!(!is_allowed_download_url("not a url"));
    }

    fn release_json(body: &str) -> String {
        serde_json::json!({
            "tag_name": "v2.0.0",
            "body": body,
            "assets": [
                { "name": "source.zip", "browser_download_url": "https://github.com/x.zip" },
                { "name": "HZMM.Manager.EXE", "browser_download_url": "https://github.com/uuuu790/HZMM/releases/download/v2.0.0/HZMM.Manager.exe" }
            ]
        })
        .to_string()
    }

    #[test]
    fn check_reads_the_release() {
        let t = test_core();
        let hash = "A".repeat(64);
        t.net.push(Reply::ok(200, release_json(&format!("Notes\nSHA256: {hash}\n"))));
        let info = check_for_update(&t).unwrap();
        assert!(!info.has_update || info.latest_version == "v2.0.0");
        assert_eq!(info.expected_hash.as_deref(), Some("a".repeat(64).as_str()));
        assert!(info.download_url.unwrap().ends_with("HZMM.Manager.exe"));
        assert_eq!(t.net.urls()[0], "https://api.github.com/repos/uuuu790/HZMM/releases/latest");
        t.net.push(Reply::ok(200, "null"));
        assert_eq!(check_for_update(&t).unwrap_err().message, "No release found");
    }

    #[test]
    fn download_verifies_the_hash() {
        let t = test_core();
        let url = "https://github.com/uuuu790/HZMM/releases/download/v2.0.0/HZMM.Manager.exe";
        let good = hex::encode(Sha256::digest(b"new exe"));
        t.net.push(Reply::ok(200, "new exe"));
        let dest = download_update(&t, url, Some(&good.to_uppercase()), None).unwrap();
        assert_eq!(verified_update(&t).unwrap(), VerifiedUpdate { path: dest.clone(), hash: good.clone() });

        t.net.push(Reply::ok(200, "tampered"));
        let e = download_update(&t, url, Some(&good), None).unwrap_err();
        assert!(e.message.starts_with(&format!("Update integrity check failed (expected {}..., got ", &good[..16])));
        assert!(!std::path::Path::new(&dest).exists());

        t.net.push(Reply::ok(200, "new exe"));
        let e = download_update(&t, url, None, None).unwrap_err();
        assert_eq!(e.message, "Update integrity check failed: release notes missing SHA256 hash");
        assert_eq!(
            download_update(&t, "https://example.com/x.exe", Some(&good), None).unwrap_err().message,
            "Update URL is not from an allowed source"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_hashed_fails_as_node_s_read_stream_did() {
        let t = test_core();
        let gone = np::join2(&t.root_str(), "gone.exe");
        let e = compute_file_hash(&gone).unwrap_err();
        assert_eq!((e.code, e.message), (Some("ENOENT"), format!("ENOENT: no such file or directory, open '{gone}'")));
        let folder = np::join2(&t.root_str(), "folder.exe");
        std::fs::create_dir(&folder).unwrap();
        let e = compute_file_hash(&folder).unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (Some("EISDIR"), "EISDIR: illegal operation on a directory, read"));
    }

    #[cfg(windows)]
    #[test]
    fn a_read_only_download_left_from_before_is_replaced() {
        // fs.unlinkSync deleted a read-only file too.
        let t = test_core();
        let dest = update_dest_path(&t);
        std::fs::create_dir_all(np::dirname(&dest)).unwrap();
        std::fs::write(&dest, "old download").unwrap();
        let mut perms = std::fs::metadata(&dest).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&dest, perms).unwrap();
        let good = hex::encode(Sha256::digest(b"new exe"));
        t.net.push(Reply::ok(200, "new exe"));
        let url = "https://github.com/uuuu790/HZMM/releases/download/v2.0.0/HZMM.Manager.exe";
        assert_eq!(download_update(&t, url, Some(&good), None).unwrap(), dest);
        assert_eq!(std::fs::read(&dest).unwrap(), b"new exe");
    }
}
