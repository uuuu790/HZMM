//! ipc/nexus.ts — what the UI asks of Nexus Mods. Glue over:
//!   - nexus_v2: the public GraphQL API (list / search / detail / files)
//!   - nexus_cache: the in-memory TTL cache
//!   - nexus_install_tracker: the "installed from Nexus" receipts
//!   - mods_download: the V1 calls that need the player's key (Premium
//!     check, download links) and download + install
//!   - mods_update_flow / mod_versions: updating in place and rolling back
//!
//! V2 serves everything public (no key, the full catalogue); V1 stays only
//! for `users/validate.json` (is the account Premium?) and
//! `download_link.json` (Premium-only: the CDN link to download from).

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::js;
use crate::lenient;
use crate::mod_versions::{self, read_snapshot, restore_archived_version, RolledBack, RollbackOptions};
use crate::mods_download::{self, nexus_api_request, NexusDownloadTarget};
use crate::mods_order::{migrate_folder_stores, migrate_pak_filename_stores, pak_filename_on_disk, strip_order_prefix, PakLocations};
use crate::mods_registry::{is_ue4ss_mod_enabled, remove_from_ue4ss_mod_registry, set_ue4ss_mod_enabled};
use crate::mods_renamed_update::{pair_renamed_folders, pair_renamed_paks};
use crate::mods_scan;
use crate::mods_update_flow::{retention_root, run_update_with_state_restore};
use crate::nexus_cache::{ttl, Cache};
use crate::nexus_install_tracker as tracker;
use crate::nexus_update_checker;
use crate::nexus_v2::{self, GAME_DOMAIN};
use crate::node_path as np;
use crate::path_safety::{assert_safe_segment, is_path_within};
use crate::steam;
use crate::types::{
    LocalModRef, ModSource, ModType, ModVersionInfo, NexusInstallReceipt, NexusModFile, RestoreSummary, UpdateCheckPayload,
    V2ModDetail, V2ModsPage,
};
use crate::ui_logic::profiles::positive_int;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::hash::Hash;
use std::sync::{LazyLock, Mutex};

const RECEIPTS_KEY: &str = "nexusInstalledMods";

/// The cache and the in-flight guards (module state in nexus.ts).
#[derive(Default)]
pub struct State {
    cache: Cache,
    /// install_mod: one per mod page at a time (a double click must not
    /// download and install the same mod twice).
    install_mod_in_flight: Mutex<HashSet<i64>>,
    /// install_file / update_file: one per `modId:fileId` at a time.
    install_in_flight: Mutex<HashSet<String>>,
    /// nexus_claim: what it looked for on Nexus since HZMM started.
    pub(crate) looked_for: Mutex<HashSet<(String, u64)>>,
    /// One update check at a time: the answer of one begun before a mod got
    /// its receipt must not come after, and replace, the one with that mod.
    checking: Mutex<()>,
}

/// Holds a key in an in-flight set until dropped.
struct InFlight<'a, K: Eq + Hash> {
    set: &'a Mutex<HashSet<K>>,
    key: Option<K>,
}

impl<K: Eq + Hash> Drop for InFlight<'_, K> {
    fn drop(&mut self) {
        if let Some(k) = self.key.take() {
            self.set.lock().unwrap_or_else(|e| e.into_inner()).remove(&k);
        }
    }
}

fn claim<'a, K: Eq + Hash + Clone>(set: &'a Mutex<HashSet<K>>, key: K, busy: &str) -> Result<InFlight<'a, K>> {
    if !set.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()) {
        return Err(Error::msg(busy));
    }
    Ok(InFlight { set, key: Some(key) })
}

fn api_key(core: &Core) -> Option<String> {
    core.config.get_string("nexusApiKey").filter(|k| !k.is_empty())
}

// --- the account ---------------------------------------------------------------

/// What `users/validate.json` said about the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Validation {
    /// A Premium account: downloads through the API work.
    Premium { name: Option<String>, profile_url: Option<String> },
    /// No key is set.
    NoKey,
    NotPremium { name: Option<String> },
    /// 401 / 403: the key itself is wrong.
    Invalid { error: String },
    /// Anything else (offline, Nexus down): worth trying again later.
    Network { error: String },
}

#[derive(Clone)]
struct Account {
    is_premium: bool,
    name: Option<String>,
    profile_url: Option<String>,
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).filter(|x| !x.is_null()).map(lenient::js_string)
}

pub fn validate(core: &Core) -> Validation {
    let Some(key) = api_key(core) else {
        return Validation::NoKey;
    };
    // Cached per key: a changed key must not reuse the old account's verdict.
    let cache_key = format!("validate:{}", &hex::encode(Sha256::digest(key.as_bytes()))[..16]);
    let cache = &core.state.nexus.cache;
    let account = match cache.get::<Account>(&cache_key) {
        Some(hit) => hit,
        None => match nexus_api_request(core, "/users/validate.json", &key) {
            Ok(v) => {
                let a = Account {
                    is_premium: v.get("is_premium").is_some_and(lenient::truthy),
                    name: opt_str(&v, "name"),
                    profile_url: opt_str(&v, "profile_url"),
                };
                cache.set(&cache_key, a.clone(), ttl::VALIDATE);
                a
            }
            Err(e) => {
                core.log.warn(format!("nexus:validate failed: {}", e.message));
                return match e.status() {
                    Some(401 | 403) => Validation::Invalid { error: e.message },
                    _ => Validation::Network { error: e.message },
                };
            }
        },
    };
    if !account.is_premium {
        return Validation::NotPremium { name: account.name };
    }
    Validation::Premium { name: account.name, profile_url: account.profile_url }
}

// --- the catalogue (V2, cached) -------------------------------------------------

/// Why a read call has no data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The id was not a positive integer: nothing was asked.
    InvalidId,
    /// The request failed; the message is for the player.
    Network(String),
}

pub type Fetched<T> = std::result::Result<T, FetchError>;

/// cache → fetch → cache, with one network-error shape. `keep` says whether
/// a value counts as data (JS: a cached `null` is a miss).
fn cached_fetch<T: Clone + Send + Sync + 'static>(
    core: &Core,
    key: &str,
    ttl_ms: i64,
    label: &str,
    keep: fn(&T) -> bool,
    fetch: impl FnOnce() -> Result<T>,
) -> Fetched<T> {
    let cache = &core.state.nexus.cache;
    if let Some(hit) = cache.get::<T>(key).filter(keep) {
        return Ok(hit);
    }
    match fetch() {
        Ok(data) => {
            cache.set(key, data.clone(), ttl_ms);
            Ok(data)
        }
        Err(e) => {
            core.log.warn(format!("{label} failed: {}", e.message));
            Err(FetchError::Network(e.message))
        }
    }
}

fn always<T>(_: &T) -> bool {
    true
}

/// `sort`: a nexus_v2::sort_input key (anything else → trending).
pub fn list_mods(core: &Core, sort: Option<&str>) -> Fetched<V2ModsPage> {
    let sort = sort.filter(|s| !s.is_empty());
    let key = format!("list:{}", sort.unwrap_or("trending"));
    cached_fetch(core, &key, ttl::LIST, "V2 list mods", always, || nexus_v2::list_mods(core, sort))
}

/// A real keyword search (Nexus stems the query). Blank → nothing, no request.
pub fn search_mods(core: &Core, keyword: &str) -> Fetched<V2ModsPage> {
    let q = js::trim(keyword);
    if q.is_empty() {
        return Ok(V2ModsPage::default());
    }
    let q = js::slice_utf16(q, 100);
    let key = format!("search:{}", q.to_lowercase());
    cached_fetch(core, &key, ttl::SEARCH, "V2 search", always, || nexus_v2::search_mods(core, q))
}

/// None when Nexus has no such mod.
pub fn get_mod_detail(core: &Core, mod_id: i64) -> Fetched<Option<V2ModDetail>> {
    if mod_id <= 0 {
        return Err(FetchError::InvalidId);
    }
    let label = format!("V2 mod detail {mod_id}");
    cached_fetch(core, &format!("detail:{mod_id}"), ttl::DETAIL, &label, Option::is_some, || nexus_v2::get_mod(core, mod_id))
}

pub fn get_mod_files(core: &Core, mod_id: i64) -> Fetched<Vec<NexusModFile>> {
    if mod_id <= 0 {
        return Err(FetchError::InvalidId);
    }
    let label = format!("V2 mod files {mod_id}");
    cached_fetch(core, &format!("files:{mod_id}"), ttl::FILES, &label, always, || nexus_v2::get_mod_files(core, mod_id))
}

/// Drop cached answers whose key starts with `prefix` (`list:`, `detail:5`…);
/// all of them without one.
pub fn clear_cache(core: &Core, prefix: Option<&str>) {
    core.state.nexus.cache.clear(prefix);
}

// --- what is installed ------------------------------------------------------------

/// The receipts, checked against the disk — under the write lock, so the
/// scan never sees an install halfway (which would prune its receipt).
pub fn get_installed_mods(core: &Core) -> Result<Vec<NexusInstallReceipt>> {
    core.with_mod_write(|| tracker::get_installed_mods(core))
}

pub fn forget_installed(core: &Core, mod_id: i64) -> Result<()> {
    core.with_mod_write(|| tracker::forget_installed(core, mod_id))
}

/// Record an install. Best-effort: the files already landed, so a failed
/// write must not fail the install — nor, in the update flow, set off the
/// failed-install cleanup that would delete the old version's last copy.
fn record_landed(core: &Core, mod_id: i64, file_id: Option<i64>, landed: &[LocalModRef], version: Option<&str>, what: &str) {
    if let Err(e) = core.with_mod_write(|| tracker::record_install(core, mod_id, file_id, landed, version, fsx::now_ms())) {
        core.log.warn(format!("{what}: receipt record failed: {}", e.message));
    }
}

fn page_file(mod_id: i64, file_id: Option<i64>) -> NexusDownloadTarget {
    NexusDownloadTarget { game: GAME_DOMAIN.into(), mod_id, file_id, key: None, expires: None }
}

/// Install a mod page's latest main file (V1: needs a Premium key). Over an
/// installed version of it, an update like any other.
pub fn install_mod(core: &Core, mod_id: i64) -> Result<Vec<LocalModRef>> {
    if mod_id <= 0 {
        return Err(Error::msg("Invalid mod id"));
    }
    let _busy = claim(&core.state.nexus.install_mod_in_flight, mod_id, "Install already in progress for this mod")?;
    let key = api_key(core).ok_or_else(|| Error::msg("NEXUS_API_KEY_REQUIRED"))?;
    let latest = mods_download::resolve_nexus_download_url(core, &page_file(mod_id, None), &key)?;
    let file_id = Some(latest.file_id).filter(|id| *id > 0);
    let _file = file_id.map(|id| claim_file(core, mod_id, id)).transpose()?;
    let run = run_update_with_state_restore(core, mod_id, file_id, || {
        let result = mods_download::download_and_install_resolved_file(core, &latest, mod_id, file_id)?;
        let landed = tracker::flatten_landed_mods(&result);
        record_landed(core, mod_id, file_id, &landed, latest.version.as_deref(), &format!("install-mod {mod_id}"));
        Ok(landed)
    })?;
    Ok(run.result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFileResult {
    /// The pinned file was gone and the page's latest main file came instead
    /// (only when the caller allowed it): the UI warns about the drift.
    pub fell_back_to_latest: bool,
    pub mods: Vec<LocalModRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateFileResult {
    pub fell_back_to_latest: bool,
    pub mods: Vec<LocalModRef>,
    /// None when putting the player's state back failed.
    pub restored: Option<RestoreSummary>,
}

/// install_file / update_file's shared core: resolve the CDN link (falling
/// back to the latest main file when allowed), download, install, record.
fn perform_install_file(
    core: &Core,
    mod_id: i64,
    file_id: i64,
    version: Option<&str>,
    fallback_to_latest: bool,
) -> Result<InstallFileResult> {
    let key = api_key(core).ok_or_else(|| Error::msg("NEXUS_API_KEY_REQUIRED"))?;
    let mut fell_back = false;
    let resolved = match mods_download::resolve_nexus_download_url(core, &page_file(mod_id, Some(file_id)), &key) {
        Ok(r) => r,
        // The pinned file may have been delisted; a profile auto-install
        // opts in to the page's latest main file instead.
        Err(e) if fallback_to_latest => {
            core.log.warn(format!("install-file {mod_id}:{file_id} resolve failed, falling back to latest: {}", e.message));
            let r = mods_download::resolve_nexus_download_url(core, &page_file(mod_id, None), &key)?;
            fell_back = true;
            r
        }
        Err(e) => return Err(e),
    };
    let result = mods_download::download_and_install_resolved_file(core, &resolved, mod_id, Some(file_id))?;
    let landed = tracker::flatten_landed_mods(&result);
    // After a fallback the receipt names the file that really landed, not
    // the delisted one (update checks could never match it).
    let (rec_file, rec_version) =
        if fell_back { (resolved.file_id, resolved.version.clone()) } else { (file_id, version.map(String::from)) };
    record_landed(core, mod_id, Some(rec_file), &landed, rec_version.as_deref(), &format!("install-file {mod_id}:{file_id}"));
    Ok(InstallFileResult { fell_back_to_latest: fell_back, mods: landed })
}

fn check_ids(mod_id: i64, file_id: i64) -> Result<()> {
    if mod_id <= 0 {
        return Err(Error::msg("Invalid mod id"));
    }
    if file_id <= 0 {
        return Err(Error::msg("Invalid file id"));
    }
    Ok(())
}

/// Install one file of a mod page (V1 download_link: Premium only). Over an
/// installed version of that file it is an update like any other
/// ([`update_file`]) — but not for a profile's missing mod
/// (`fallback_to_latest`): that one replaces nothing, and which file will
/// land isn't known beforehand.
pub fn install_file(core: &Core, mod_id: i64, file_id: i64, version: Option<&str>, fallback_to_latest: bool) -> Result<InstallFileResult> {
    if !fallback_to_latest {
        let done = update_file(core, mod_id, file_id, version)?;
        return Ok(InstallFileResult { fell_back_to_latest: done.fell_back_to_latest, mods: done.mods });
    }
    check_ids(mod_id, file_id)?;
    let _busy = claim_file(core, mod_id, file_id)?;
    perform_install_file(core, mod_id, file_id, version, true)
}

/// What a profile's missing mod came as ([`install_source`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SourceInstall {
    /// The file the profile was made with is gone: the page's latest came.
    pub fell_back_to_latest: bool,
    /// The mods that landed, as sources a profile keeps.
    pub landed: Vec<ModSource>,
}

/// Install a profile's missing mod from its Nexus source (an entry of
/// `nexusSources`). One without a file id (from a "not sure" link, or a
/// one-click install in 1.x) means the page's latest main file.
pub fn install_source(core: &Core, source: &Value) -> Result<SourceInstall> {
    let mod_id = positive_int(source.get("modId")).ok_or_else(|| Error::msg("Invalid mod id"))?;
    let version = source.get("version").and_then(Value::as_str).filter(|v| !v.is_empty());
    let done = match positive_int(source.get("fileId")) {
        Some(file_id) => install_file(core, mod_id, file_id, version, true)?,
        None => InstallFileResult { fell_back_to_latest: true, mods: install_mod(core, mod_id)? },
    };
    let paks_paths = core.game_path().map(|g| steam::all_paks_paths(&g)).unwrap_or_default();
    let names: Vec<String> = done
        .mods
        .iter()
        .filter_map(|m| match m.mod_type {
            ModType::Pak => pak_filename_on_disk(&paks_paths, &m.name),
            ModType::Ue4ss => Some(m.name.clone()),
        })
        .collect();
    Ok(SourceInstall { fell_back_to_latest: done.fell_back_to_latest, landed: resolve_nexus_sources(core, &names) })
}

/// One install of a file at a time, whichever button it is asked for with.
fn claim_file(core: &Core, mod_id: i64, file_id: i64) -> Result<InFlight<'_, String>> {
    claim(&core.state.nexus.install_in_flight, format!("{mod_id}:{file_id}"), "Install already in progress for this file")
}

/// Update an installed mod IN PLACE: the player's on/off, edited configs and
/// load-order prefix survive, and the outgoing version is kept for rollback
/// (mods_update_flow, shared with the nxm:// handler).
pub fn update_file(core: &Core, mod_id: i64, file_id: i64, version: Option<&str>) -> Result<UpdateFileResult> {
    check_ids(mod_id, file_id)?;
    let _busy = claim_file(core, mod_id, file_id)?;
    let run = run_update_with_state_restore(core, mod_id, Some(file_id), || perform_install_file(core, mod_id, file_id, version, false))?;
    Ok(UpdateFileResult { fell_back_to_latest: run.result.fell_back_to_latest, mods: run.result.mods, restored: run.restored })
}

static PAK_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak(\.disabled)?$").unwrap());

/// Tie a hand-installed mod to a Nexus page so the update checker covers it.
/// File and version are optional: a link without them is still told about
/// uploads made after it.
pub fn link_mod(core: &Core, mod_id: i64, filename: &str, file_id: Option<i64>, version: Option<&str>) -> Result<()> {
    if mod_id <= 0 {
        return Err(Error::msg("Invalid mod id"));
    }
    assert_safe_segment("filename", filename)?;
    if file_id.is_some_and(|f| f <= 0) {
        return Err(Error::msg("Invalid file id"));
    }
    // Receipts store the base name, as local_mod_key does.
    let local_mod = if PAK_FILE.is_match(filename) {
        LocalModRef { name: tracker::pak_receipt_name(filename), mod_type: ModType::Pak }
    } else {
        LocalModRef { name: filename.to_string(), mod_type: ModType::Ue4ss }
    };
    core.with_mod_write(|| {
        let receipts = tracker::read_receipts(core);
        tracker::write_receipts(core, &tracker::merge_link_into_receipts(&receipts, mod_id, &local_mod, file_id, version, fsx::now_ms()))
    })?;
    let file = file_id.map(|f| format!(" (file {f})")).unwrap_or_default();
    core.log.info(format!("Nexus link: {filename} → mod {mod_id}{file}"));
    Ok(())
}

// --- kept versions and rollback ----------------------------------------------------

fn snapshot_mods(items: &[mod_versions::SnapshotItem]) -> Vec<LocalModRef> {
    items.iter().map(|i| LocalModRef { name: i.name.clone(), mod_type: i.kind }).collect()
}

/// The file names a rollback changes: each pak in place now under another
/// name than the kept one it makes way for (the newer version renamed it, or
/// the player made it win a conflict since).
fn paks_renamed_back(paks_paths: &[String], in_place: &[LocalModRef], items: &[mod_versions::SnapshotItem]) -> Vec<(String, String)> {
    let renamed = pair_renamed_paks(in_place, &snapshot_mods(items));
    items
        .iter()
        .filter_map(|item| {
            let kept = item.filename.as_deref().filter(|_| item.kind == ModType::Pak)?;
            let kept = kept.strip_suffix(".disabled").unwrap_or(kept);
            let known_as = renamed.iter().find(|p| p.to == item.name).map_or(&item.name, |p| &p.from);
            let now = pak_filename_on_disk(paks_paths, &strip_order_prefix(known_as))?;
            (now != kept).then(|| (now, kept.to_string()))
        })
        .collect()
}

/// The kept versions, `{modId: [..]}` newest first, each with the Library
/// rows it can be rolled back from (`applies_to`): a page can have several
/// files installed, and "Roll back" belongs on the rows of the file that
/// replaced the version — settled the way the rollback itself settles it.
pub fn list_mod_versions(core: &Core) -> IndexMap<String, Vec<ModVersionInfo>> {
    let mut versions = mod_versions::list_mod_versions(&retention_root(core));
    let receipts = tracker::read_receipts(core);
    // The Library's own list when it is current (this runs with each refresh).
    let mods = if mods_scan::is_cache_valid(core) { mods_scan::cached_mods(core) } else { mods_scan::scan_mods(core) };
    let filenames: Vec<String> = mods.iter().map(|m| m.filename.clone()).collect();
    for (mod_id, list) in versions.iter_mut() {
        let mod_id: i64 = mod_id.parse().unwrap_or(0);
        for info in list.iter_mut() {
            info.applies_to = Some(Vec::new());
            // Unreadable, incomplete, or not tellable which file it belongs
            // to: no row offers it.
            let Ok(snapshot) = read_snapshot(&core.log, &info.dir) else {
                continue;
            };
            if !snapshot.complete || snapshot.items.is_empty() {
                continue;
            }
            let Ok(Some(current)) = tracker::select_receipt_for_rollback(&receipts, mod_id, snapshot.superseded_by, &snapshot_mods(&snapshot.items))
            else {
                continue;
            };
            let sources = tracker::match_sources_to_mods(&receipts[current..=current], &mods, &filenames);
            info.applies_to = Some(sources.into_iter().map(|s| s.filename).collect());
        }
    }
    versions
}

/// Put a kept version in place of what is installed. The receipt is
/// rewritten to the kept file / version (so the update badge comes back —
/// rightly) and the snapshot is used up. All or nothing: on any failure the
/// files, the receipt and the snapshot stay as they were. The new version.
pub fn rollback_mod(core: &Core, mod_id: i64, snapshot_dir: &str) -> Result<Option<String>> {
    core.with_mod_write(|| rollback_locked(core, mod_id, snapshot_dir))
}

fn rollback_locked(core: &Core, mod_id: i64, snapshot_dir: &str) -> Result<Option<String>> {
    if mod_id <= 0 {
        return Err(Error::msg("Invalid mod id"));
    }
    if snapshot_dir.is_empty() {
        return Err(Error::msg("Invalid snapshot"));
    }
    let resolved = np::resolve1(snapshot_dir);
    if !is_path_within(&np::join2(&retention_root(core), &mod_id.to_string()), &resolved) {
        return Err(Error::msg("Invalid snapshot path"));
    }
    let game = core.game_path().ok_or_else(|| Error::msg("Game path not set"))?;
    let primary = steam::paks_path(&game).ok_or_else(|| Error::msg("GAME_FOLDER_INVALID"))?;
    let paks_paths = steam::all_paks_paths(&game);
    let ue4ss = steam::ue4ss_mods_path(&game);
    let locs = PakLocations { paks_paths: &paks_paths, ue4ss_mods_path: ue4ss.as_deref() };

    // The files of the version installed NOW make way with the rest (a
    // load-order rename may have given its paks names the kept entries don't
    // cover). Which receipt that is gets settled before anything is touched.
    let raw_before = core.config.get_raw(RECEIPTS_KEY);
    let receipts = tracker::read_receipts(core);
    let snapshot = read_snapshot(&core.log, &resolved)?;
    let kept = snapshot_mods(&snapshot.items);
    let current = tracker::select_receipt_for_rollback(&receipts, mod_id, snapshot.superseded_by, &kept)?;
    // A name a sibling file's receipt tracks too, which the kept version
    // doesn't put back, is the sibling's mod (a link carried over onto this
    // receipt, say): it stays — nothing holds a copy of it.
    let tracked_by_sibling = |lm: &LocalModRef| {
        receipts.iter().enumerate().any(|(i, r)| {
            Some(i) != current && r.mod_id == mod_id && r.local_mods.as_ref().is_some_and(|lms| lms.iter().any(|x| tracker::same_local_mod(x, lm)))
        })
    };
    let in_place = current.and_then(|i| receipts[i].local_mods.clone()).unwrap_or_default();
    let puts_back = |lm: &LocalModRef| kept.iter().any(|mine| tracker::same_local_mod(mine, lm));
    let current_mods: Vec<LocalModRef> = in_place.iter().filter(|lm| puts_back(lm) || !tracked_by_sibling(lm)).cloned().collect();
    let renamed_back = paks_renamed_back(&paks_paths, &in_place, &snapshot.items);
    let folders_back = pair_renamed_folders(&in_place, &kept);
    // The script folders that come in where none is now, on or off as the one
    // each takes the place of (on where there is none, as an install has it).
    let scripts_in: Vec<(&str, bool)> = ue4ss.as_deref().map_or(Vec::new(), |mods| {
        let scripts = kept.iter().filter(|lm| lm.mod_type == ModType::Ue4ss && !fsx::exists(&np::join2(mods, &lm.name)));
        let was_on = |name: &str| {
            let replaced = folders_back.iter().find(|p| p.to == name);
            replaced.is_none_or(|p| is_ue4ss_mod_enabled(mods, &p.from, None))
        };
        scripts.map(|lm| (lm.name.as_str(), was_on(&lm.name))).collect()
    });
    let others: Vec<NexusInstallReceipt> =
        receipts.iter().enumerate().filter(|(i, _)| Some(*i) != current).map(|(_, r)| r.clone()).collect();

    // The receipt is written as the rollback's last step, while the files of
    // the version rolled back from can still go back if the write fails.
    let mut commit = |done: &RolledBack| -> Result<()> {
        // A receipt without a fileId (a quick install's) is judged by its
        // install date. The files put back predate the update that kept
        // them: an unknown-old date, as "now" would hide the newer upload.
        let installed_at = if done.file_id.is_none() { 0 } else { fsx::now_ms() };
        let next = tracker::merge_install_receipt(&others, mod_id, done.file_id, &done.local_mods, done.version.as_deref(), installed_at);
        if let Err(e) = tracker::write_merged_install(core, &next) {
            // The store takes the new value before it writes the file: the
            // receipts go back to what they were, like the files do.
            let _ = match &raw_before {
                Some(v) => core.config.set(RECEIPTS_KEY, v.clone()),
                None => core.config.remove(RECEIPTS_KEY),
            };
            return Err(e);
        }
        Ok(())
    };
    let restored = restore_archived_version(
        &core.log,
        &locs,
        &primary,
        &resolved,
        RollbackOptions { staging_root: &game, current_mods: &current_mods, commit: Some(&mut commit) },
    )?;
    // What is kept by a pak's file name (its custom name, its places in
    // profiles) goes along, as it did when the update renamed the pak.
    for (now, kept) in &renamed_back {
        if let Err(e) = migrate_pak_filename_stores(core, ue4ss.as_deref(), now, kept) {
            core.log.warn(format!("Nexus rollback: the settings moved from {now} to {kept} were not saved: {}", e.message));
        }
    }
    for p in &folders_back {
        if let Err(e) = migrate_folder_stores(core, &p.from, &p.to) {
            core.log.warn(format!("Nexus rollback: the settings moved from {} to {} were not saved: {}", p.from, p.to, e.message));
        }
    }
    // UE4SS's lists of mods follow the folders.
    if let Some(mods) = ue4ss.as_deref() {
        for lm in current_mods.iter().filter(|lm| lm.mod_type == ModType::Ue4ss && !fsx::exists(&np::join2(mods, &lm.name))) {
            remove_from_ue4ss_mod_registry(mods, &lm.name, &core.log);
        }
        for (name, on) in scripts_in {
            if let Err(e) = set_ue4ss_mod_enabled(mods, name, on, &core.log) {
                core.log.warn(format!("Nexus rollback: {}", e.message));
            }
        }
    }
    // Used up (updating keeps whatever it replaces again). Best-effort.
    let _ = fsx::rm_rf(&resolved);
    mods_scan::invalidate_cache(core);
    core.emit(CoreEvent::ModsUpdated);
    let shown = restored.version.as_deref().filter(|v| !v.is_empty()).unwrap_or("?");
    core.log.info(format!("Nexus rollback: mod {mod_id} → v{shown}"));
    Ok(restored.version)
}

// --- updates and profile sources ----------------------------------------------------

/// Installed-mod update check (V2, keyless): throttled and cached unless
/// `force`. Not under the write lock: it only reads and asks the network.
pub fn check_updates(core: &Core, force: bool) -> Result<UpdateCheckPayload> {
    let _one = core.state.nexus.checking.lock().unwrap_or_else(|e| e.into_inner());
    nexus_update_checker::check_updates(core, force)
}

/// Where each of a profile's enabled files came from, so an exported profile
/// can carry its Nexus sources. Hand-installed mods are left out.
pub fn resolve_nexus_sources(core: &Core, enabled_mod_filenames: &[String]) -> Vec<ModSource> {
    let receipts = tracker::read_receipts(core);
    let mods = mods_scan::scan_mods(core);
    tracker::match_sources_to_mods(&receipts, &mods, enabled_mod_filenames)
}

#[cfg(test)]
#[path = "nexus_tests.rs"]
mod tests;
