//! services/github-release.ts — the latest UE4SS release on GitHub.
//!
//! The answer is kept 10 minutes and shared by concurrent askers (the TS
//! in-flight promise): whoever asked while a request ran gets its outcome,
//! a failure too; a failure is not kept for later askers. An install asks
//! for a fresh one.

use crate::archive::{self, ProgressFn};
use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::net::{self, RequestOptions};
use serde::Deserialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const UE4SS_REPO: &str = "UE4SS-RE/RE-UE4SS";
const REQUEST_TIMEOUT: Duration = Duration::from_millis(10000);
const LATEST_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GithubAsset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GithubRelease {
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub assets: Option<Vec<GithubAsset>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ue4ssRelease {
    pub version: String,
    pub published_at: Option<String>,
    pub name: Option<String>,
    pub download_url: Option<String>,
    pub asset_name: Option<String>,
    pub size: u64,
}

#[derive(Default)]
pub struct State {
    latest: Mutex<Option<(Instant, Ue4ssRelease)>>,
    /// The last request's outcome, a failure included, and when it ended:
    /// the answer for those who waited for that request.
    last_outcome: Mutex<Option<(Instant, Result<Ue4ssRelease>)>>,
    /// Held while a fetch runs, so concurrent askers share it.
    fetch: Mutex<()>,
}

/// GET api.github.com + endpoint; 403 = rate limit; non-2xx = error.
pub fn github_get(core: &Core, endpoint: &str) -> Result<serde_json::Value> {
    let opts = RequestOptions {
        headers: vec![
            ("User-Agent".into(), core.user_agent()),
            ("Accept".into(), "application/vnd.github.v3+json".into()),
        ],
        timeout: REQUEST_TIMEOUT,
        timeout_message: "GitHub API request timed out",
        ..Default::default()
    };
    let res = net::request(core.net.as_ref(), &format!("https://api.github.com{endpoint}"), &opts)?;
    if res.status == 403 {
        return Err(Error::msg("GitHub API rate limit exceeded"));
    }
    if !(200..300).contains(&res.status) {
        return Err(Error::msg(format!("GitHub API error: HTTP {}", res.status)));
    }
    serde_json::from_slice(&res.body).map_err(|_| Error::msg("Failed to parse GitHub response"))
}

fn fetch_latest_release(core: &Core) -> Result<Ue4ssRelease> {
    let v = github_get(core, &format!("/repos/{UE4SS_REPO}/releases?per_page=10"))?;
    let releases: Vec<GithubRelease> = match v {
        serde_json::Value::Array(items) => {
            items.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect()
        }
        _ => Vec::new(),
    };
    if releases.is_empty() {
        return Err(Error::msg("No releases found"));
    }
    let release = releases
        .iter()
        .find(|r| r.tag_name == "experimental-latest")
        .or_else(|| releases.iter().find(|r| !r.prerelease))
        .or(releases.first())
        .filter(|r| !r.tag_name.is_empty())
        .ok_or_else(|| Error::msg("No release found"))?;
    const EXCLUDE: [&str; 4] = ["source", "customgameconfigs", "mapgenbp", "dev"];
    let asset = release.assets.as_ref().and_then(|assets| {
        assets.iter().find(|a| {
            let lower = a.name.to_lowercase();
            lower.ends_with(".zip") && !EXCLUDE.iter().any(|p| lower.contains(p))
        })
    });
    Ok(Ue4ssRelease {
        version: release.tag_name.clone(),
        published_at: release.published_at.clone().filter(|s| !s.is_empty()),
        name: release.name.clone(),
        download_url: asset.map(|a| a.browser_download_url.clone()).filter(|s| !s.is_empty()),
        asset_name: asset.map(|a| a.name.clone()).filter(|s| !s.is_empty()),
        size: asset.map(|a| a.size).unwrap_or(0),
    })
}

pub fn latest_release(core: &Core, fresh: bool) -> Result<Ue4ssRelease> {
    latest_release_asked_at(core, fresh, Instant::now())
}

fn latest_release_asked_at(core: &Core, fresh: bool, asked: Instant) -> Result<Ue4ssRelease> {
    let st = &core.state.github;
    let fresh_enough = |at: Instant| !fresh && at.elapsed() < LATEST_TTL;
    if let Some((at, r)) = st.latest.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        if fresh_enough(at) {
            return Ok(r);
        }
    }
    let _fetching = st.fetch.lock().unwrap_or_else(|e| e.into_inner());
    // A request that ended after this ask was running when it was made (or
    // started while it waited): its outcome is the answer, as the TS
    // in-flight promise gave every caller the same result or error.
    if let Some((at, outcome)) = st.last_outcome.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        if at >= asked {
            return outcome;
        }
    }
    if let Some((at, r)) = st.latest.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        if fresh_enough(at) {
            return Ok(r);
        }
    }
    let outcome = fetch_latest_release(core);
    let done = Instant::now();
    if let Ok(release) = &outcome {
        *st.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some((done, release.clone()));
    }
    *st.last_outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some((done, outcome.clone()));
    outcome
}

/// Warm the memo at startup; errors are reported by the later status call.
pub fn prefetch_latest_release(core: &Core) {
    let _ = latest_release(core, false);
}

pub fn reset_latest_release_memo(core: &Core) {
    *core.state.github.latest.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *core.state.github.last_outcome.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// github.com, then any *.githubusercontent.com CDN host, on every hop.
pub const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &["github.com", "*.githubusercontent.com"];

pub fn download_release(core: &Core, url: &str, dest: &str, on_progress: Option<&ProgressFn<'_>>) -> Result<String> {
    archive::download_file(core, url, dest, on_progress, ALLOWED_DOWNLOAD_HOSTS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::{test_core, TestCore};
    use crate::net::fake::Reply;
    use std::sync::mpsc;
    use std::thread;

    const RELEASES: &str = r#"[
      {"tag_name":"v3.0.1","prerelease":false,"published_at":"2024-01-01T00:00:00Z","assets":[{"name":"UE4SS_v3.0.1.zip","browser_download_url":"https://github.com/x/v3.zip","size":10}]},
      {"tag_name":"experimental-latest","prerelease":true,"published_at":"2025-06-01T00:00:00Z","assets":[
        {"name":"zDEV-UE4SS_v3.0.1-394.zip","browser_download_url":"https://github.com/x/dev.zip","size":1},
        {"name":"UE4SS_v3.0.1-394.zip","browser_download_url":"https://github.com/x/exp.zip","size":20}]}
    ]"#;

    /// The launch prefetch's request held open at GitHub; a status check and
    /// an install ask meanwhile; then that request gets `reply` (later ones
    /// get RELEASES). The three answers: prefetch, status, install.
    fn while_a_request_runs(t: &TestCore, reply: Reply) -> [Result<Ue4ssRelease>; 3] {
        let (open, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let first = Mutex::new(Some(reply));
        t.net.route(move |_| {
            let held = first.lock().unwrap().take();
            match held {
                Some(reply) => {
                    let _ = gate.lock().unwrap().recv();
                    reply
                }
                None => Reply::ok(200, RELEASES),
            }
        });
        thread::scope(|s| {
            let prefetch = s.spawn(|| latest_release(t, false));
            let deadline = Instant::now() + Duration::from_secs(10);
            while t.net.urls().is_empty() {
                assert!(Instant::now() < deadline, "the prefetch never asked GitHub");
                thread::sleep(Duration::from_millis(1));
            }
            let asked = Instant::now();
            let status = s.spawn(move || latest_release_asked_at(t, false, asked));
            let install = s.spawn(move || latest_release_asked_at(t, true, asked));
            open.send(()).unwrap();
            [prefetch, status, install].map(|h| h.join().unwrap())
        })
    }

    #[test]
    fn askers_while_a_request_runs_share_its_answer() {
        let t = test_core();
        for answer in while_a_request_runs(&t, Reply::ok(200, RELEASES)) {
            assert_eq!(answer.unwrap().version, "experimental-latest");
        }
        assert_eq!(t.net.urls().len(), 1);
    }

    #[test]
    fn a_failed_request_is_the_answer_for_its_waiters_but_is_not_kept() {
        let t = test_core();
        for answer in while_a_request_runs(&t, Reply::ok(500, "")) {
            assert_eq!(answer.unwrap_err().message, "GitHub API error: HTTP 500");
        }
        assert_eq!(t.net.urls().len(), 1);
        // The next ask is a request of its own.
        assert_eq!(latest_release(&t, false).unwrap().version, "experimental-latest");
        assert_eq!(t.net.urls().len(), 2);
    }

    #[test]
    fn prefers_experimental_and_skips_dev_assets() {
        let t = test_core();
        t.net.push(Reply::ok(200, RELEASES));
        let r = latest_release(&t, false).unwrap();
        assert_eq!(r.version, "experimental-latest");
        assert_eq!(r.download_url.as_deref(), Some("https://github.com/x/exp.zip"));
        assert_eq!(r.size, 20);
        // Memo: no second request.
        assert_eq!(latest_release(&t, false).unwrap(), r);
        assert_eq!(t.net.urls().len(), 1);
        // fresh asks again.
        t.net.push(Reply::ok(403, ""));
        assert_eq!(latest_release(&t, true).unwrap_err().message, "GitHub API rate limit exceeded");
    }
}
