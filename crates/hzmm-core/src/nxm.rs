//! ipc/nxm.ts — the nxm:// handler: the Nexus website's "Mod Manager
//! Download" button.
//!
//! An nxm link (nxm://humanitz/mods/123/files/456?key=..&expires=..&user_id=..)
//! carries a short-lived signed token that makes the V1 download_link
//! endpoint work for FREE accounts (the plain endpoint is Premium-only), so
//! being the Windows handler for nxm: is the one-click install path for
//! non-Premium players.
//!
//! nxm: is shared by every Nexus game: taking it over also takes it from
//! Vortex / MO2. Registration is opt-in (Settings, default off); links for
//! other games are told to the window and dropped.

use crate::ctx::Core;
use crate::error::Result;
use crate::events::CoreEvent;
use crate::fsx;
use crate::lenient::truthy;
use crate::mods_download::{self, NexusDownloadTarget};
use crate::mods_update_flow::run_update_with_state_restore;
use crate::nexus_install_tracker as tracker;
use crate::nexus_v2::GAME_DOMAIN;
use crate::process;
use crate::sys::Hive;
use crate::types::{InstalledArchive, LocalModRef};
use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::mpsc;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// A validated nxm:// link; key / expires are None when absent or malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NxmLink {
    pub game: String,
    pub mod_id: i64,
    pub file_id: i64,
    pub key: Option<String>,
    pub expires: Option<String>,
}

static GAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]+$").unwrap());
static PATH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/mods/([0-9]{1,10})/files/([0-9]{1,10})/?$").unwrap());
static KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,256}$").unwrap());
static EXPIRES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{1,20}$").unwrap());

/// The trust boundary for links Windows hands over: anything it returns
/// flows into API query strings and install ids, so every malformed shape is
/// None. key / expires are checked here, before they are ever echoed into a
/// query: a bad one is dropped, not passed through.
pub fn parse_nxm_url(url: &str) -> Option<NxmLink> {
    if crate::js::utf16_len(url) > 2048 {
        return None;
    }
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "nxm" {
        return None;
    }
    let game = u.host_str()?.to_lowercase();
    if !GAME_RE.is_match(&game) {
        return None;
    }
    let caps = PATH_RE.captures(u.path())?;
    let mod_id: i64 = caps[1].parse().ok().filter(|&n| n > 0)?;
    let file_id: i64 = caps[2].parse().ok().filter(|&n| n > 0)?;
    let param = |name: &str| u.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let key = param("key").filter(|k| KEY_RE.is_match(k));
    let expires = param("expires").filter(|e| EXPIRES_RE.is_match(e));
    Some(NxmLink { game, mod_id, file_id, key, expires })
}

/// The first nxm:// argument: a clicked link reaches a cold start and a
/// second instance alike as a plain argument.
pub fn find_nxm_url_in_args(args: &[String]) -> Option<String> {
    args.iter().find(|a| a.starts_with("nxm://")).cloned()
}

// ---------------------------------------------------------------------------
// Registration (HKCU\Software\Classes\nxm, as Electron wrote it)
// ---------------------------------------------------------------------------

const CLASS_KEY: &str = "Software\\Classes\\nxm";
const COMMAND_KEY: &str = "Software\\Classes\\nxm\\shell\\open\\command";

fn handler_command(core: &Core) -> String {
    format!("\"{}\" \"%1\"", core.dirs.exe_path.to_string_lossy())
}

pub fn register(core: &Core) -> bool {
    let set = |key: &str, value: &str, data: &str| core.sys.reg_set_string(Hive::CurrentUser, key, value, data).is_ok();
    set(CLASS_KEY, "", "URL:nxm") && set(CLASS_KEY, "URL Protocol", "") && set(COMMAND_KEY, "", &handler_command(core))
}

/// Whether nxm: links open this exe.
pub fn is_default(core: &Core) -> bool {
    core.sys
        .reg_get_string(Hive::CurrentUser, COMMAND_KEY, "")
        .is_some_and(|cmd| cmd.eq_ignore_ascii_case(&handler_command(core)))
}

/// Takes the registration back if it is this exe's; another manager's stays.
pub fn unregister(core: &Core) -> bool {
    !is_default(core) || core.sys.reg_delete_tree(Hive::CurrentUser, CLASS_KEY).is_ok()
}

fn enabled(core: &Core) -> bool {
    core.config.get_raw("nxmHandlerEnabled").is_some_and(|v| truthy(&v))
}

/// At startup, when the player opted in: the entry names an exe path, and a
/// portable exe may have moved since it was written.
pub fn ensure_registration(core: &Core) {
    if enabled(core) && !register(core) {
        core.log.warn("nxm: protocol re-registration failed");
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NxmStatus {
    pub enabled: bool,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
}

/// `nxm:get-status`
pub fn status(core: &Core) -> NxmStatus {
    NxmStatus { enabled: enabled(core), is_default: is_default(core), error: None }
}

/// `nxm:set-enabled`: its own call, not a plain setting, because it changes
/// what Windows does with nxm: links.
pub fn set_enabled(core: &Core, on: bool) -> Result<NxmStatus> {
    if on {
        if !register(core) {
            return Ok(NxmStatus { enabled: false, is_default: is_default(core), error: Some("register-failed") });
        }
    } else {
        unregister(core);
    }
    core.config.set("nxmHandlerEnabled", serde_json::Value::Bool(on))?;
    core.log.info(format!("nxm: handler {}", if on { "enabled" } else { "disabled" }));
    Ok(NxmStatus { enabled: on, is_default: is_default(core), error: None })
}

// ---------------------------------------------------------------------------
// Handling a link
// ---------------------------------------------------------------------------

/// A link clicked while HumanitZ runs: the game keeps the paks it mounted
/// (and UE4SS its dlls) open, so replacing an installed mod fails, and a new
/// one applies only after a restart. The window is asked first, as for every
/// other mod action; no answer within 10 minutes counts as "don't".
struct Question {
    request_id: String,
    mod_id: i64,
    /// Two files of one mod page are two questions: the dialog names the file.
    file_id: i64,
    lock_key: String,
    answer: mpsc::Sender<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameRunningQuestion {
    pub request_id: String,
    pub mod_id: i64,
    pub file_id: i64,
}

const ANSWER_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct State {
    in_flight: Mutex<HashSet<String>>,
    questions: Mutex<Vec<Question>>,
    #[cfg(test)]
    answer_timeout: Mutex<Option<Duration>>,
}

fn answer_timeout(core: &Core) -> Duration {
    #[cfg(test)]
    if let Some(t) = *core.state.nxm.answer_timeout.lock().unwrap() {
        return t;
    }
    let _ = core;
    ANSWER_TIMEOUT
}

fn new_request_id() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn ask(core: &Core, q: &GameRunningQuestion) {
    // The app brings its window out of the tray for this event.
    core.emit(CoreEvent::NxmConfirmGameRunning { request_id: q.request_id.clone(), mod_id: q.mod_id, file_id: q.file_id });
}

fn proceed_despite_running_game(core: &Core, mod_id: i64, file_id: i64, lock_key: &str) -> bool {
    if !process::is_game_running(core) {
        return true;
    }
    let q = GameRunningQuestion { request_id: new_request_id(), mod_id, file_id };
    let (tx, rx) = mpsc::channel();
    core.state.nxm.questions.lock().unwrap().push(Question {
        request_id: q.request_id.clone(),
        mod_id,
        file_id,
        lock_key: lock_key.to_string(),
        answer: tx,
    });
    ask(core, &q);
    match rx.recv_timeout(answer_timeout(core)) {
        Ok(proceed) => proceed,
        Err(_) => {
            let mut questions = core.state.nxm.questions.lock().unwrap();
            match questions.iter().position(|p| p.request_id == q.request_id) {
                Some(i) => {
                    questions.remove(i);
                    false
                }
                // Answered just as the time ran out.
                None => rx.try_recv().unwrap_or(false),
            }
        }
    }
}

/// The same link clicked again while its question waits: ask it again (the
/// window ignores one it already shows). false: no question waits for this
/// link, its download is under way.
fn ask_again(core: &Core, lock_key: &str) -> bool {
    let q = core.state.nxm.questions.lock().unwrap().iter().find(|p| p.lock_key == lock_key).map(|p| GameRunningQuestion {
        request_id: p.request_id.clone(),
        mod_id: p.mod_id,
        file_id: p.file_id,
    });
    match q {
        Some(q) => {
            ask(core, &q);
            true
        }
        None => false,
    }
}

/// `nxm:answer-game-running`; false when no such question waits (answered
/// already, or timed out).
pub fn answer_game_running(core: &Core, request_id: &str, proceed: bool) -> bool {
    let mut questions = core.state.nxm.questions.lock().unwrap();
    let Some(i) = questions.iter().position(|q| q.request_id == request_id) else {
        return false;
    };
    let _ = questions.remove(i).answer.send(proceed);
    true
}

/// `nxm:pending-game-running`: the questions still waiting, for a window that
/// (re)loaded after they were asked.
pub fn pending_game_running(core: &Core) -> Vec<GameRunningQuestion> {
    core.state
        .nxm
        .questions
        .lock()
        .unwrap()
        .iter()
        .map(|q| GameRunningQuestion { request_id: q.request_id.clone(), mod_id: q.mod_id, file_id: q.file_id })
        .collect()
}

/// A link from either launch path: the app's own arguments at a cold start
/// (once the window has loaded) or a second instance's. Blocks while the
/// window is asked and during the install; run it off the UI thread.
pub fn handle_url(core: &Core, url: &str) {
    let Some(link) = parse_nxm_url(url) else {
        core.log.warn("nxm: dropped malformed link");
        return;
    };
    // Windows can still deliver links while the setting is off (an entry that
    // outlived a config reset): the setting decides, not the registry.
    if !enabled(core) {
        core.log.warn("nxm: link received while handler disabled — ignored");
        return;
    }
    if link.game != GAME_DOMAIN {
        core.log.info(format!("nxm: link for other game \"{}\" — ignored", link.game));
        core.emit(CoreEvent::NxmWrongGame { game: link.game });
        return;
    }
    let Some(api_key) = core.config.get_string("nexusApiKey").filter(|k| !k.is_empty()) else {
        core.emit(CoreEvent::NxmInstallFailed { mod_id: link.mod_id, error: "NEXUS_API_KEY_REQUIRED".into() });
        return;
    };
    let lock_key = format!("{}:{}", link.mod_id, link.file_id);
    if !core.state.nxm.in_flight.lock().unwrap().insert(lock_key.clone()) {
        if ask_again(core, &lock_key) {
            core.log.info(format!("nxm: {lock_key} clicked again — its question is shown again"));
        }
        return;
    }
    let _in_flight = InFlight { core, key: &lock_key };
    install_link(core, &link, &api_key, &lock_key);
}

/// Frees the link's lock however its install ends.
struct InFlight<'a> {
    core: &'a Core,
    key: &'a str,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.core.state.nxm.in_flight.lock().unwrap_or_else(|e| e.into_inner()).remove(self.key);
    }
}

fn install_link(core: &Core, link: &NxmLink, api_key: &str, lock_key: &str) {
    let (mod_id, file_id) = (link.mod_id, link.file_id);
    if !proceed_despite_running_game(core, mod_id, file_id, lock_key) {
        core.log.info(format!("nxm: {lock_key} not installed — the game is running and the player chose to wait"));
        return;
    }
    core.emit(CoreEvent::NxmInstallStarted { mod_id, file_id });
    let run = || -> Result<(Vec<LocalModRef>, bool)> {
        let target = NexusDownloadTarget {
            game: link.game.clone(),
            mod_id,
            file_id: Some(file_id),
            key: link.key.clone(),
            expires: link.expires.clone(),
        };
        let resolved = mods_download::resolve_nexus_download_url(core, &target, api_key)?;
        // Through the same keep-state / keep-version wrapper as a Premium
        // update: replacing a tracked receipt is the free-account update path.
        // The receipt is recorded inside the install step, so the restore
        // step's receipt migration covers it too.
        let install = || -> Result<Vec<InstalledArchive>> {
            let result = mods_download::download_and_install_resolved_file(core, &resolved, mod_id, Some(file_id))?;
            // Best-effort: the files already landed.
            let landed = tracker::flatten_landed_mods(&result);
            if let Err(e) =
                core.with_mod_write(|| tracker::record_install(core, mod_id, Some(file_id), &landed, None, fsx::now_ms()))
            {
                core.log.warn(format!("nxm: receipt record failed: {}", e.message));
            }
            Ok(result)
        };
        let run = run_update_with_state_restore(core, mod_id, Some(file_id), install)?;
        Ok((tracker::flatten_landed_mods(&run.result), run.was_update))
    };
    match run() {
        Ok((mods, updated)) => {
            core.log.info(format!("nxm: {} mod {mod_id} file {file_id}", if updated { "updated" } else { "installed" }));
            core.emit(CoreEvent::NxmInstallDone { mod_id, file_id, mods, updated });
        }
        Err(e) => {
            // Network errors name the host only (net.rs cuts URLs out of
            // them), so neither the link's key nor the signed CDN URL gets here.
            core.log.warn(format!("nxm: install failed for {lock_key}: {}", e.message));
            core.emit(CoreEvent::NxmInstallFailed { mod_id, error: e.message });
        }
    }
}

#[cfg(test)]
#[path = "nxm_tests.rs"]
mod tests;
