//! ipc/nexus-update-checker.ts — is there a newer version of what was
//! installed from Nexus? For every receipt the keyless V2 API is asked for the
//! mod's files; results are throttled and cached in config so a startup check
//! doesn't hit the API on every launch.

use crate::ctx::Core;
use crate::error::Result;
use crate::fsx;
use crate::mods_scan;
use crate::nexus_file_family::{is_main, is_retired_file, is_same_file_family, successor_of_withdrawn};
use crate::nexus_install_tracker::{local_mod_key, read_receipts, same_local_mod, supersede_receipt_in, write_receipts};
use crate::nexus_v2;
use crate::types::{nexus_time_ms, NexusInstallReceipt, NexusModFile, OutdatedVerdict, UpdateCheckPayload, UpdateCheckResult};
use std::collections::{HashMap, HashSet};

/// Only re-ask the API when the cached result is older than this; a manual
/// re-check forces past it.
pub const UPDATE_CHECK_THROTTLE_MS: i64 = 6 * 60 * 60 * 1000;

const CACHE_KEY: &str = "nexusUpdateCheck";

/// A receipt's install time in ms (a seconds value is tolerated, like toTime).
fn receipt_time(installed_at: i64) -> f64 {
    let x = installed_at as f64;
    if x < 1e12 {
        x * 1000.0
    } else {
        x
    }
}

/// The newest upload of `pool` (stable: the first of equal dates).
fn newest<'a>(pool: &[&'a NexusModFile]) -> Option<&'a NexusModFile> {
    let mut sorted = pool.to_vec();
    sorted.sort_by(|a, b| nexus_time_ms(&b.uploaded_timestamp).total_cmp(&nexus_time_ms(&a.uploaded_timestamp)));
    sorted.first().copied()
}

/// The page's newest main file (the whole list when nothing is tagged main).
fn latest_main_file(files: &[NexusModFile]) -> Option<&NexusModFile> {
    let main: Vec<&NexusModFile> = files.iter().filter(|f| is_main(f)).collect();
    let pool: Vec<&NexusModFile> = if main.is_empty() { files.iter().collect() } else { main };
    newest(&pool)
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// Is a receipt outdated, given that mod's files.
pub fn evaluate_outdated(receipt: &NexusInstallReceipt, files: &[NexusModFile]) -> OutdatedVerdict {
    let receipt_version = receipt.version_str().and_then(non_empty);
    let Some(latest) = latest_main_file(files) else {
        return OutdatedVerdict { outdated: false, latest_file_id: None, latest_version: None, current_version: receipt_version };
    };
    let latest_date = latest.uploaded_ms();
    let latest_version = non_empty(&latest.version);
    if let Some(fid) = receipt.file_id {
        let current = files.iter().find(|f| f.file_id == fid);
        let current_version = current.and_then(|c| non_empty(&c.version)).or(receipt_version);
        let Some(current) = current else {
            // Delisted / archived away: its successor can't be told, so no
            // false "update" for a file that was simply removed.
            return OutdatedVerdict { outdated: false, latest_file_id: Some(latest.file_id), latest_version, current_version };
        };
        // A page can host many INDEPENDENT files (variants): the update to
        // THIS one is the newest upload in its family, never the page's
        // newest main file. Withdrawn uploads are never offered.
        let live: Vec<&NexusModFile> = files
            .iter()
            .filter(|f| is_same_file_family(Some(f), Some(current)))
            .filter(|f| f.file_id == current.file_id || !is_retired_file(Some(f)))
            .collect();
        let main_live: Vec<&NexusModFile> = live.iter().copied().filter(|f| is_main(f)).collect();
        let pool = if main_live.is_empty() { live } else { main_live };
        let best = successor_of_withdrawn(current, files).or_else(|| newest(&pool)).unwrap_or(current);
        let outdated = best.file_id != fid && best.uploaded_ms() > current.uploaded_ms();
        return OutdatedVerdict {
            outdated,
            latest_file_id: Some(best.file_id),
            latest_version: non_empty(&best.version),
            current_version,
        };
    }
    // Installed "the latest" at installedAt: outdated once a newer main file is up.
    OutdatedVerdict {
        outdated: latest_date > receipt_time(receipt.installed_at),
        latest_file_id: Some(latest.file_id),
        latest_version,
        current_version: receipt_version,
    }
}

/// Whether concrete receipt `o` stands for the same install as file-less
/// receipt `null_r` (merge_install_receipt's absorb rule).
fn null_receipt_covered_by(null_r: &NexusInstallReceipt, o: &NexusInstallReceipt) -> bool {
    match (&null_r.local_mods, &o.local_mods) {
        (None, _) => true,
        (Some(mine), Some(theirs)) => mine.iter().any(|lm| theirs.iter().any(|x| same_local_mod(x, lm))),
        (Some(_), None) => false,
    }
}

fn cached(core: &Core) -> Option<UpdateCheckPayload> {
    core.config.get_raw(CACHE_KEY).and_then(|v| serde_json::from_value(v).ok())
}

/// Check every receipt (one mod at a time, to stay clear of rate limits) and
/// store the verdicts. Within the throttle the cached result comes back.
pub fn check_updates(core: &Core, force: bool) -> Result<UpdateCheckPayload> {
    let receipts = read_receipts(core);
    if receipts.is_empty() {
        let empty = UpdateCheckPayload { checked_at: fsx::now_ms(), results: vec![] };
        core.config.set_as(CACHE_KEY, &empty)?;
        return Ok(empty);
    }
    let cache = cached(core);
    if let Some(c) = &cache {
        if !force && c.checked_at != 0 && fsx::now_ms() - c.checked_at < UPDATE_CHECK_THROTTLE_MS {
            return Ok(c.clone());
        }
    }

    // The receipt names → the file names on disk now, so the UI can put the
    // update on the right cards.
    let mut key_to_filenames: HashMap<String, Vec<String>> = HashMap::new();
    for m in mods_scan::scan_mods(core) {
        if let Some(k) = local_mod_key(&m) {
            key_to_filenames.entry(k).or_default().push(m.filename);
        }
    }

    let mut results: Vec<UpdateCheckResult> = Vec::new();
    // A receipt flagged outdated whose "update to" file another receipt
    // already covers is left over from an update that couldn't retire it
    // (metadata outage, older versions): retiring it here clears the badge.
    let mut stale: Vec<(i64, Option<i64>, Option<i64>)> = Vec::new();
    for (i, r) in receipts.iter().enumerate() {
        let affected: Vec<String> = r
            .local_mods
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|lm| key_to_filenames.get(&format!("{}:{}", lm.mod_type.as_str(), lm.name)))
            .flatten()
            .cloned()
            .collect();
        match nexus_v2::get_mod_files(core, r.mod_id) {
            Ok(files) => {
                // A file-less receipt is judged against the page's newest main
                // file, which may be a sibling variant installed on its own:
                // those siblings' families can't be its successor.
                let unrelated: Vec<&NexusInstallReceipt> = if r.file_id.is_none() {
                    receipts
                        .iter()
                        .enumerate()
                        .filter(|(j, o)| *j != i && o.mod_id == r.mod_id && o.file_id.is_some() && !null_receipt_covered_by(r, o))
                        .map(|(_, o)| o)
                        .collect()
                } else {
                    vec![]
                };
                let unrelated_names: HashSet<&str> = files
                    .iter()
                    .filter(|f| unrelated.iter().any(|o| o.file_id == Some(f.file_id)))
                    .map(|f| f.name.as_str())
                    .collect();
                let mut verdict = if unrelated_names.is_empty() {
                    evaluate_outdated(r, &files)
                } else {
                    let kept: Vec<NexusModFile> = files.iter().filter(|f| !unrelated_names.contains(f.name.as_str())).cloned().collect();
                    evaluate_outdated(r, &kept)
                };
                // Of a withdrawn file only a guess says which one followed it
                // (successor_of_withdrawn): wrong when the player has that
                // one, in any version, as a mod of its own beside this one.
                let file = |id: Option<i64>| files.iter().find(|f| Some(f.file_id) == id);
                let guessed = r.file_id.is_some() && !is_same_file_family(file(r.file_id), file(verdict.latest_file_id));
                let has = |o: &NexusInstallReceipt| o.mod_id == r.mod_id && is_same_file_family(file(o.file_id), file(verdict.latest_file_id));
                if verdict.outdated && guessed && receipts.iter().any(has) {
                    verdict = OutdatedVerdict {
                        outdated: false,
                        latest_file_id: r.file_id,
                        latest_version: verdict.current_version.clone(),
                        current_version: verdict.current_version,
                    };
                }
                let successor = verdict.outdated
                    && verdict.latest_file_id.is_some()
                    && receipts.iter().enumerate().any(|(j, o)| {
                        j != i
                            && o.mod_id == r.mod_id
                            && o.file_id == verdict.latest_file_id
                            && (r.file_id.is_some() || null_receipt_covered_by(r, o))
                    });
                if successor {
                    stale.push((r.mod_id, r.file_id, verdict.latest_file_id));
                    continue;
                }
                results.push(UpdateCheckResult {
                    mod_id: r.mod_id,
                    outdated: verdict.outdated,
                    affected_filenames: affected,
                    latest_file_id: Some(verdict.latest_file_id),
                    latest_version: Some(verdict.latest_version),
                    current_version: Some(verdict.current_version),
                    error: None,
                });
            }
            Err(e) => {
                core.log.warn(format!("Update check failed for mod {}: {}", r.mod_id, e.message));
                results.push(UpdateCheckResult {
                    mod_id: r.mod_id,
                    outdated: false,
                    affected_filenames: affected,
                    error: Some(e.message),
                    ..Default::default()
                });
            }
        }
    }
    if !stale.is_empty() {
        // Read again at write time, under the write lock: an install may have
        // landed meanwhile; supersede_receipt_in leaves what no longer matches.
        core.with_mod_write(|| -> Result<()> {
            let mut next = read_receipts(core);
            for (mod_id, old, new) in &stale {
                if let Some(n) = supersede_receipt_in(&next, *mod_id, *old, *new, &[]) {
                    next = n;
                }
            }
            write_receipts(core, &next)
        })?;
        core.log.info(format!("Update check: retired {} superseded receipt(s)", stale.len()));
    }

    // Every lookup failed (an outage during a startup check) and there is an
    // earlier good result: keep it rather than storing a wall of errors the
    // throttle would then serve for hours.
    if !results.iter().any(|r| r.error.is_none()) {
        if let Some(c) = cache {
            return Ok(c);
        }
    }
    let payload = UpdateCheckPayload { checked_at: fsx::now_ms(), results };
    core.config.set_as(CACHE_KEY, &payload)?;
    Ok(payload)
}

#[cfg(test)]
#[path = "nexus_update_checker_tests.rs"]
mod tests;
