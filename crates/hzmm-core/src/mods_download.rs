//! ipc/mods-download.ts — install from a URL: Nexus mod pages (through the V1
//! API, which needs the player's key) and direct GitHub / Nexus CDN links,
//! plus the shared "download a resolved Nexus file and install it" tail.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::js;
use crate::lenient;
use crate::mods_install::install_mods;
use crate::net::{self, RequestOptions};
use crate::node_path as np;
use crate::types::InstalledArchive;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use std::time::Duration;

/// Hosts mods may be downloaded from — exact names only, no wildcard
/// subdomains. download_file applies the same list to every redirect hop, so
/// legitimate redirect TARGETS are listed too: github.com asset links go to
/// objects./release-assets.githubusercontent.com, source archives to
/// codeload.github.com. nexus-cdn.com serves free / supporter downloads (the
/// nxm:// key+expires flow) and the newer Premium location.
pub const ALLOWED_MOD_HOSTS: &[&str] = &[
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "cf-files.nexusmods.com",
    "amsterdam.nexusmods.com",
    "chicago.nexusmods.com",
    "la.nexusmods.com",
    "london.nexusmods.com",
    "miami.nexusmods.com",
    "paris.nexusmods.com",
    "prague.nexusmods.com",
    "singapore.nexusmods.com",
    "files.nexus-cdn.com",
    "supporter-files.nexus-cdn.com",
    "premium-files.nexus-cdn.com",
];

pub fn is_allowed_mod_url(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    match url::Url::parse(url) {
        Ok(u) => u.scheme() == "https" && u.host_str().is_some_and(|h| ALLOWED_MOD_HOSTS.contains(&h)),
        Err(_) => false,
    }
}

/// A parsed nexusmods.com mod page URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NexusUrlInfo {
    pub game: String,
    pub mod_id: i64,
    pub file_id: Option<i64>,
}

static NEXUS_MOD_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/([^/]+)/mods/([0-9]+)").unwrap());

/// `https://(www.)nexusmods.com/{game}/mods/{modId}[?…file_id={fileId}]`.
/// The host is checked on the parsed URL, so a crafted
/// `https://evil.com/?x=nexusmods.com/foo/mods/1` can't trip the Nexus flow.
pub fn parse_nexus_url(url: &str) -> Option<NexusUrlInfo> {
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    if host != "nexusmods.com" && host != "www.nexusmods.com" {
        return None;
    }
    let caps = NEXUS_MOD_PATH.captures(u.path())?;
    let mod_id = js::parse_int(&caps[2])?;
    let file_id = u
        .query_pairs()
        .find(|(k, _)| k == "file_id")
        .and_then(|(_, v)| if v.is_empty() { None } else { js::parse_int(&v) });
    Some(NexusUrlInfo { game: caps[1].to_string(), mod_id, file_id })
}

const NEXUS_V1_TIMEOUT: Duration = Duration::from_millis(10000);

/// One V1 API call with the player's key; the parsed JSON body. The error
/// messages are for the player; callers classify on [`Error::status`].
pub fn nexus_api_request(core: &Core, endpoint: &str, api_key: &str) -> Result<Value> {
    let res = net::request(
        core.net.as_ref(),
        &format!("https://api.nexusmods.com/v1{endpoint}"),
        &RequestOptions {
            headers: vec![("apikey".into(), api_key.into()), ("User-Agent".into(), core.user_agent())],
            timeout: NEXUS_V1_TIMEOUT,
            timeout_message: "Nexus V1 API request timed out",
            ..Default::default()
        },
    )?;
    if res.status == 200 {
        return serde_json::from_str(&res.text()).map_err(|_| Error::msg("Invalid API response"));
    }
    let msg = match res.status {
        401 => "Invalid Nexus Mods API key".to_string(),
        403 => "Nexus Mods API: Premium account required for API downloads".to_string(),
        s => format!("Nexus API error: HTTP {s}"),
    };
    Err(Error::msg(msg).with_status(res.status))
}

/// What resolve_nexus_download_url needs: a mod page, plus the key/expires
/// pair of an nxm:// link when there is one.
#[derive(Debug, Clone, Default)]
pub struct NexusDownloadTarget {
    pub game: String,
    pub mod_id: i64,
    pub file_id: Option<i64>,
    pub key: Option<String>,
    pub expires: Option<String>,
}

/// A resolved CDN link. `file_id` is the file actually resolved (the latest
/// main file when the target named none); `version` is known only then.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedDownload {
    pub url: String,
    pub name: String,
    /// The file's real uploaded name (newer CDN paths are GUIDs without an
    /// extension, so the URL alone can't name the download).
    pub file_name: Option<String>,
    pub file_id: i64,
    pub version: Option<String>,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).filter(|x| lenient::truthy(x)).map(lenient::js_string)
}

pub fn resolve_nexus_download_url(core: &Core, target: &NexusDownloadTarget, api_key: &str) -> Result<ResolvedDownload> {
    let base = format!("/games/{}/mods/{}", target.game, target.mod_id);
    let mut file_name: Option<String> = None;
    let mut version: Option<String> = None;
    let file_id = match target.file_id.filter(|&f| f != 0) {
        None => {
            let data = nexus_api_request(core, &format!("{base}/files.json"), api_key)?;
            let files: Vec<Value> = data.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
            // 1 = Main files; with none, any file.
            let main: Vec<Value> = files.iter().filter(|f| f.get("category_id").and_then(Value::as_i64) == Some(1)).cloned().collect();
            let mut all = if main.is_empty() { files } else { main };
            if all.is_empty() {
                return Err(Error::msg("No files found for this mod"));
            }
            let ts = |f: &Value| {
                let x = f.get("uploaded_timestamp").map(lenient::js_number).unwrap_or(0.0);
                if x.is_nan() {
                    0.0
                } else {
                    x
                }
            };
            all.sort_by(|a, b| ts(b).total_cmp(&ts(a)));
            let latest = &all[0];
            let id = latest.get("file_id").map(lenient::js_number).filter(|x| x.is_finite()).unwrap_or(0.0) as i64;
            file_name = str_field(latest, "file_name");
            version = str_field(latest, "version");
            core.log.info(format!("Nexus: resolved latest file_id={id} for mod {}", target.mod_id));
            id
        }
        Some(id) => {
            // Best-effort only: the installer finds the format from the
            // bytes, so a wrong extension is survivable; a blocked install isn't.
            match nexus_api_request(core, &format!("{base}/files/{id}.json"), api_key) {
                Ok(data) => file_name = str_field(&data, "file_name"),
                Err(e) => core
                    .log
                    .warn(format!("Nexus: file metadata fetch failed for {}:{id}: {}", target.mod_id, e.message)),
            }
            id
        }
    };
    // key/expires (from an nxm:// link) make this endpoint work for free
    // accounts; without them it is Premium-only.
    let query = match (target.key.as_deref().filter(|k| !k.is_empty()), target.expires.as_deref().filter(|e| !e.is_empty())) {
        (Some(k), Some(e)) => format!("?key={}&expires={}", js::encode_uri_component(k), js::encode_uri_component(e)),
        _ => String::new(),
    };
    let links = nexus_api_request(core, &format!("{base}/files/{file_id}/download_link.json{query}"), api_key)?;
    let first = links.as_array().and_then(|a| a.first()).ok_or_else(|| Error::msg("No download links returned from Nexus API"))?;
    Ok(ResolvedDownload {
        url: first.get("URI").map(lenient::js_string).unwrap_or_default(),
        name: str_field(first, "name").unwrap_or_else(|| format!("nexus_mod_{}_{file_id}", target.mod_id)),
        file_name,
        file_id,
        version,
    })
}

static ARCHIVE_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(zip|rar|7z|pak)$").unwrap());

/// JS `.replace(/[^\w.-]/g, '_')`: one `_` per UTF-16 unit.
fn sanitize_name(name: &str) -> String {
    let base = np::basename(&name.replace('\\', "/"));
    let mut out = String::with_capacity(base.len());
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            out.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                out.push('_');
            }
        }
    }
    out
}

/// The temp file name for a download. The real name matters (a pak's `_P`
/// suffix decides its load order); the extension only has to be plausible —
/// the installer picks the extractor from the bytes. In order: the CDN URL's
/// basename when it has an archive extension, the uploaded name from the API
/// (GUID CDN paths), `<fallback>.zip`. API and fallback names are reduced to
/// `[A-Za-z0-9._-]` so an odd upstream name can't leave the temp folder.
pub fn resolve_download_filename(url: &str, api_file_name: Option<&str>, fallback_base: &str) -> String {
    let from_url = url::Url::parse(url).map(|u| np::basename(u.path())).unwrap_or_default();
    if ARCHIVE_EXT.is_match(&from_url) {
        return from_url;
    }
    let from_api = sanitize_name(api_file_name.unwrap_or(""));
    if ARCHIVE_EXT.is_match(&from_api) {
        return from_api;
    }
    let safe = sanitize_name(fallback_base);
    format!("{}.zip", if safe.is_empty() { "mod_download" } else { &safe })
}

fn host_of(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
}

/// Download into its own temp folder (so concurrent installs never share a
/// path and cleanup removes only its own), install, and remove the folder
/// whatever happened. Nothing is installed once HZMM began closing, even
/// from a download that had just ended.
fn download_into_temp_and_install(core: &Core, url: &str, temp_dir: &str, filename: &str) -> Result<Vec<InstalledArchive>> {
    let temp_path = np::join2(temp_dir, filename);
    fsx::mkdir_p(temp_dir)?;
    let progress = |p: i32| core.emit(CoreEvent::DownloadProgress(p));
    let result = crate::archive::download_file(core, url, &temp_path, Some(&progress), ALLOWED_MOD_HOSTS)
        .and_then(|_| crate::archive::fail_if_downloads_stopped(core))
        .and_then(|()| install_mods(core, std::slice::from_ref(&temp_path)));
    let _ = fsx::rm_rf(temp_dir);
    result
}

/// The shared tail of nexus install-file / update-file and the nxm:// handler:
/// an already resolved CDN link, checked against the host list again (it
/// comes from the API, but a poisoned link must not fetch from anywhere),
/// downloaded and installed. Receipts are the callers' business.
pub fn download_and_install_resolved_file(
    core: &Core,
    resolved: &ResolvedDownload,
    mod_id: i64,
    file_id: Option<i64>,
) -> Result<Vec<InstalledArchive>> {
    let fid = file_id.map_or_else(|| "null".to_string(), |f| f.to_string());
    if !is_allowed_mod_url(&resolved.url) {
        // Only the host: the full URL carries a signed token.
        let host = host_of(&resolved.url);
        let shown = if host.is_empty() { String::new() } else { format!(" (\"{host}\")") };
        return Err(Error::msg(format!("Resolved download URL is not from an allowed Nexus CDN host{shown}")));
    }
    let fallback = if resolved.name.is_empty() { format!("nexus_mod_{mod_id}_{fid}") } else { resolved.name.clone() };
    let filename = resolve_download_filename(&resolved.url, resolved.file_name.as_deref(), &fallback);
    let temp_dir = crate::pjoin!(core.config_dir_str(), "temp", format!("dl_{mod_id}_{fid}_{}", fsx::now_ms()));
    download_into_temp_and_install(core, &resolved.url, &temp_dir, &filename)
}

/// The install-from-URL box: a Nexus mod page (needs the API key) or a direct
/// GitHub / Nexus CDN link.
pub fn download_and_install_from_url(core: &Core, url: &str) -> Result<Vec<InstalledArchive>> {
    if url.is_empty() || (!url.starts_with("https://") && !url.starts_with("http://")) {
        return Err(Error::msg("Invalid URL"));
    }
    let mut url = url.to_string();
    let mut nexus_file_name: Option<String> = None;
    if let Some(info) = parse_nexus_url(&url) {
        let api_key = core.config.get_string("nexusApiKey").filter(|k| !k.is_empty());
        let Some(api_key) = api_key else {
            return Err(Error::msg("NEXUS_API_KEY_REQUIRED"));
        };
        let file = info.file_id.filter(|&f| f != 0).map_or_else(|| "latest".to_string(), |f| f.to_string());
        core.log.info(format!("Nexus download: game={}, mod={}, file={file}", info.game, info.mod_id));
        let target = NexusDownloadTarget { game: info.game, mod_id: info.mod_id, file_id: info.file_id, key: None, expires: None };
        let resolved = resolve_nexus_download_url(core, &target, &api_key)?;
        url = resolved.url;
        nexus_file_name = resolved.file_name;
        // Only the host is logged: the link's signed token must not reach the
        // log file (the UI can read it).
        core.log.info(format!("Nexus resolved download from host: {}", host_of(&url)));
    }
    if !is_allowed_mod_url(&url) {
        return Err(Error::msg("Download URL is not from an allowed source. Supported: Nexus Mods, GitHub."));
    }
    let filename = resolve_download_filename(&url, nexus_file_name.as_deref(), "mod_download");
    let temp_dir = crate::pjoin!(core.config_dir_str(), "temp", format!("dl_{}", fsx::now_ms()));
    download_into_temp_and_install(core, &url, &temp_dir, &filename)
}

/// Remove download temp folders a crash or power loss left behind (often a
/// large partial file). Run once at startup, when nothing can be downloading.
pub fn cleanup_stale_download_temp(core: &Core) {
    let temp_root = crate::pjoin!(core.config_dir_str(), "temp");
    if fsx::exists(&temp_root) {
        if let Err(e) = fsx::rm_rf(&temp_root) {
            core.log.warn(format!("Failed to sweep stale download temp: {}", Error::from(e).message));
        }
    }
}

#[cfg(test)]
#[path = "mods_download_tests.rs"]
mod tests;
