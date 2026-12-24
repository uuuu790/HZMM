//! ipc/nexus-install-tracker.ts — persistent "installed via Nexus" receipts
//! (`nexusInstalledMods`), so the browse UI marks installed mods across
//! sessions and the update checker knows what to check. Receipts are cross-
//! checked against the scan, so a mod removed in the Library loses its badge.
//!
//! The pure functions work on receipt lists and return new ones; the few that
//! read or write config are marked.

use crate::ctx::Core;
use crate::error::Result;
use crate::lenient;
use crate::mods_order::strip_order_prefix;
use crate::mods_scan;
use crate::nexus_file_family::{is_same_file_family, successor_of_withdrawn};
use crate::types::{InstalledArchive, LocalModRef, ModSource, ModType, NexusInstallReceipt, NexusModFile, ScannedMod, Stored};
use indexmap::IndexSet;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

const KEY: &str = "nexusInstalledMods";

/// The stored list as it is.
fn stored_entries(core: &Core) -> Vec<Value> {
    match core.config.get_raw(KEY) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// A stored entry as a receipt, read the way 1.x used it (see
/// NexusInstallReceipt); None for one that can't be one: an entry that isn't
/// an object, or whose modId (or fileId, when set) isn't a whole number.
fn as_receipt(v: &Value) -> Option<NexusInstallReceipt> {
    if !v.is_object() {
        return None;
    }
    serde_json::from_value(v.clone()).ok()
}

/// The receipts of a stored list, each with where it was read from.
fn receipts_in(stored: &[Value]) -> Vec<NexusInstallReceipt> {
    stored
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let mut r = as_receipt(v)?;
            r.stored = Stored { at: Some(i), entry: v.as_object().cloned() };
            Some(r)
        })
        .collect()
}

/// The stored receipts. An entry that can't be read as one is left out here;
/// the writes keep it.
pub fn read_receipts(core: &Core) -> Vec<NexusInstallReceipt> {
    receipts_in(&stored_entries(core))
}

/// Store `receipts`, a rewrite of what read_receipts gave, each as
/// stored_value makes it. The stored entries that aren't receipts stay as
/// they are and where they are (after the nearest receipt before them that
/// is still there): 1.x worked on the stored list and left them alone.
pub fn write_receipts(core: &Core, receipts: &[NexusInstallReceipt]) -> Result<()> {
    write_receipts_keeping(core, receipts, |_| true)
}

/// Store merge_install_receipt's list. 1.x's merge dropped the empty entries
/// of the stored list as well. The entries it replaced (the same mod and
/// file) and absorbed (the mod's first fileId-less one) always read as
/// receipts, so merge_install_receipt has seen to them.
pub fn write_merged_install(core: &Core, merged: &[NexusInstallReceipt]) -> Result<()> {
    write_receipts_keeping(core, merged, lenient::truthy)
}

/// write_receipts, keeping only the entries that aren't receipts that
/// `keep_other` says yes to.
fn write_receipts_keeping(core: &Core, receipts: &[NexusInstallReceipt], keep_other: impl Fn(&Value) -> bool) -> Result<()> {
    let places: BTreeSet<usize> = receipts.iter().filter_map(|r| r.stored.at).collect();
    // The other entries by the receipt they follow (None: before them all).
    let mut others: BTreeMap<Option<usize>, Vec<Value>> = BTreeMap::new();
    for (i, v) in stored_entries(core).into_iter().enumerate() {
        if as_receipt(&v).is_none() && keep_other(&v) {
            others.entry(places.range(..i).next_back().copied()).or_default().push(v);
        }
    }
    let mut list: Vec<Value> = others.remove(&None).unwrap_or_default();
    for r in receipts {
        list.push(stored_value(r)?);
        if let Some(after) = r.stored.at.and_then(|at| others.remove(&Some(at))) {
            list.extend(after);
        }
    }
    core.config.set(KEY, Value::Array(list))
}

/// A receipt as it goes into the stored list. One read from the list is its
/// stored entry with only what the receipt changed rewritten, so what was
/// read leniently (an installedAt of null, a version that isn't text,
/// localMods items that name no mod) stays as it was stored. A list the
/// receipt only added to keeps its stored items, the new ones after them,
/// as 1.x pushed onto the stored list.
fn stored_value(r: &NexusInstallReceipt) -> Result<Value> {
    let now = serde_json::to_value(r)?;
    let (Some(entry), Some(fields)) = (&r.stored.entry, now.as_object()) else {
        return Ok(now);
    };
    // The entry as it reads: a field the receipt still has as read is left
    // as it was stored.
    let was = serde_json::to_value(serde_json::from_value::<NexusInstallReceipt>(Value::Object(entry.clone()))?)?;
    let mut out = entry.clone();
    let keys: IndexSet<&String> = was.as_object().into_iter().flat_map(|m| m.keys()).chain(fields.keys()).collect();
    for key in keys {
        let (before, after) = (was.get(key), fields.get(key));
        if before == after {
            continue;
        }
        let Some(after) = after else {
            out.shift_remove(key);
            continue;
        };
        let value = match (entry.get(key), before, after) {
            (Some(Value::Array(stored_items)), Some(Value::Array(read_items)), Value::Array(items)) if items.starts_with(read_items) => {
                Value::Array(stored_items.iter().chain(&items[read_items.len()..]).cloned().collect())
            }
            _ => after.clone(),
        };
        out.insert(key.clone(), value);
    }
    Ok(Value::Object(out))
}

/// Two localMods entries for the same on-disk mod. PAK receipt names may
/// carry a load-order prefix (a conflict rename rewrote them) while a fresh
/// install's names never do: PAKs compare on the prefix-stripped,
/// case-insensitive name. UE4SS folder names have no prefix.
pub fn same_local_mod(a: &LocalModRef, b: &LocalModRef) -> bool {
    if a.mod_type != b.mod_type {
        return false;
    }
    match a.mod_type {
        ModType::Pak => strip_order_prefix(&a.name.to_lowercase()) == strip_order_prefix(&b.name.to_lowercase()),
        ModType::Ue4ss => a.name == b.name,
    }
}

/// `x || null` for file ids: 0 is no file.
fn fid(id: Option<i64>) -> Option<i64> {
    id.filter(|&f| f != 0)
}

fn receipt(mod_id: i64, file_id: Option<i64>, installed_at: i64, version: Option<String>, local_mods: Vec<LocalModRef>) -> NexusInstallReceipt {
    NexusInstallReceipt {
        mod_id,
        file_id,
        installed_at,
        version: Some(version),
        local_mods: Some(local_mods),
        extra: Default::default(),
        stored: Stored::default(),
    }
}

/// PURE: the receipts after recording an install. Upserts by (modId, fileId),
/// not modId alone — a mod page can host several independent files, and
/// installing file B must not erase file A's still-installed receipt.
///
/// A concrete install also absorbs a (modId, null) receipt that tracks any of
/// the same files (or a pre-localMods legacy one): otherwise that receipt's
/// installedAt never advances and it reads as outdated forever. Its extra
/// entries (claim-linked files) are carried over.
pub fn merge_install_receipt(
    receipts: &[NexusInstallReceipt],
    mod_id: i64,
    file_id: Option<i64>,
    local_mods: &[LocalModRef],
    version: Option<&str>,
    now: i64,
) -> Vec<NexusInstallReceipt> {
    let fid_new = fid(file_id);
    let mut safe: Vec<NexusInstallReceipt> =
        receipts.iter().filter(|e| !(e.mod_id == mod_id && fid(e.file_id) == fid_new)).cloned().collect();
    let mut lms: Vec<LocalModRef> = local_mods.to_vec();
    if fid_new.is_some() {
        let null_idx = safe.iter().position(|e| e.mod_id == mod_id && fid(e.file_id).is_none());
        if let Some(i) = null_idx {
            let absorb = match &safe[i].local_mods {
                None => true,
                Some(theirs) => theirs.iter().any(|lm| lms.iter().any(|x| same_local_mod(x, lm))),
            };
            if absorb {
                for lm in safe[i].local_mods.clone().unwrap_or_default() {
                    if !lm.name.is_empty() && !lms.iter().any(|x| same_local_mod(x, &lm)) {
                        lms.push(lm);
                    }
                }
                safe.remove(i);
            }
        }
    }
    safe.push(receipt(mod_id, fid_new, now, version.filter(|v| !v.is_empty()).map(String::from), lms));
    safe
}

/// Record an install (config). `installed_at` is now, except for a rollback
/// that backdates a restored fileId-less receipt.
pub fn record_install(
    core: &Core,
    mod_id: i64,
    file_id: Option<i64>,
    local_mods: &[LocalModRef],
    version: Option<&str>,
    installed_at: i64,
) -> Result<()> {
    let list = read_receipts(core);
    write_merged_install(core, &merge_install_receipt(&list, mod_id, file_id, local_mods, version, installed_at))
}

/// PURE: after an update installed `new_file_id`, retire the superseded
/// `old_file_id` receipt — else it survives every update and keeps reading
/// as outdated. Entries the old receipt carried beyond the new one (files
/// claimed via link-mod) move onto the new receipt. None (no change) unless
/// BOTH receipts exist. `except`: old entries not to carry over (rollback
/// passes the newer version's files it just removed).
pub fn supersede_receipt_in(
    receipts: &[NexusInstallReceipt],
    mod_id: i64,
    old_file_id: Option<i64>,
    new_file_id: Option<i64>,
    except: &[LocalModRef],
) -> Option<Vec<NexusInstallReceipt>> {
    if old_file_id == new_file_id {
        return None;
    }
    let old_i = receipts.iter().position(|e| e.mod_id == mod_id && e.file_id == old_file_id)?;
    let new_i = receipts.iter().position(|e| e.mod_id == mod_id && e.file_id == new_file_id)?;
    let mut lms: Vec<LocalModRef> = receipts[new_i].local_mods.clone().unwrap_or_default();
    for lm in receipts[old_i].local_mods.clone().unwrap_or_default() {
        // Prefix-aware: the old receipt's z1_Cool and the new receipt's Cool
        // are the same pak.
        if !lm.name.is_empty() && !lms.iter().any(|x| same_local_mod(x, &lm)) && !except.iter().any(|x| same_local_mod(x, &lm)) {
            lms.push(lm);
        }
    }
    Some(
        receipts
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != old_i)
            .map(|(i, e)| {
                if i == new_i {
                    NexusInstallReceipt { local_mods: Some(lms.clone()), ..e.clone() }
                } else {
                    e.clone()
                }
            })
            .collect(),
    )
}

/// supersede_receipt_in on the stored receipts (config).
pub fn supersede_receipt(
    core: &Core,
    mod_id: i64,
    old_file_id: Option<i64>,
    new_file_id: Option<i64>,
    except: &[LocalModRef],
) -> Result<()> {
    let list = read_receipts(core);
    match supersede_receipt_in(&list, mod_id, old_file_id, new_file_id, except) {
        Some(next) => write_receipts(core, &next),
        None => Ok(()),
    }
}

/// PURE: the receipt (index) an incoming (mod_id, new_file_id) install
/// replaces. A page can host several independent files, so "the first
/// receipt of this mod" would snapshot and archive a SIBLING. In order:
///   1. the exact (modId, fileId) receipt — a reinstall of that file;
///   2. with the mod's file list: the receipt whose file is in the new
///      file's family (nexus_file_family), else the one whose file was
///      withdrawn with all its versions and has that family's file as its
///      successor (the update checker offers it) — and None when the new
///      file is a variant nothing installed belongs to (a fresh install, no
///      update);
///   3. without it: a lone receipt; several are ambiguous — None.
///
/// A lone receipt without fileId (legacy / link) stands for the whole mod.
pub fn select_receipt_for_update(
    receipts: &[NexusInstallReceipt],
    mod_id: i64,
    new_file_id: Option<i64>,
    mod_files: Option<&[NexusModFile]>,
) -> Option<usize> {
    let list: Vec<usize> = (0..receipts.len()).filter(|&i| receipts[i].mod_id == mod_id).collect();
    if list.is_empty() {
        return None;
    }
    if let Some(&exact) = list.iter().find(|&&i| receipts[i].file_id == new_file_id) {
        return Some(exact);
    }
    if let Some(files) = mod_files.filter(|f| !f.is_empty()) {
        let new_file = new_file_id.and_then(|id| files.iter().find(|f| f.file_id == id));
        if let Some(new_file) = new_file {
            let file_of = |i: usize| receipts[i].file_id.and_then(|fid| files.iter().find(|f| f.file_id == fid));
            let same_family = |f: Option<&NexusModFile>| is_same_file_family(f, Some(new_file));
            let matched = list
                .iter()
                .copied()
                .find(|&i| same_family(file_of(i)))
                .or_else(|| list.iter().copied().find(|&i| same_family(file_of(i).and_then(|f| successor_of_withdrawn(f, files)))));
            if matched.is_some() {
                return matched;
            }
            if list.len() == 1 && receipts[list[0]].file_id.is_none() {
                return Some(list[0]);
            }
            return None;
        }
    }
    (list.len() == 1).then(|| list[0])
}

/// PURE: the receipt of what is installed NOW in place of a saved version —
/// the one a rollback takes out. In order:
///   1. the receipt of the file the snapshot was replaced by, when it says;
///   2. the receipt tracking any of the snapshot's own files;
///   3. for a snapshot that doesn't say (made before 1.7.6): a lone receipt
///      of the page (the new version renamed its files).
///
/// None when nothing installed is known to be its successor. An error when
/// several receipts could be meant — before anything on disk is touched.
pub fn select_receipt_for_rollback(
    receipts: &[NexusInstallReceipt],
    mod_id: i64,
    superseded_by: Option<i64>,
    snapshot_mods: &[LocalModRef],
) -> Result<Option<usize>> {
    let list: Vec<usize> = (0..receipts.len()).filter(|&i| receipts[i].mod_id == mod_id).collect();
    if list.is_empty() {
        return Ok(None);
    }
    if let Some(sb) = superseded_by {
        if let Some(&successor) = list.iter().find(|&&i| receipts[i].file_id == Some(sb)) {
            return Ok(Some(successor));
        }
    }
    let same_files: Vec<usize> = list
        .iter()
        .copied()
        .filter(|&i| {
            receipts[i]
                .local_mods
                .as_ref()
                .is_some_and(|lms| lms.iter().any(|lm| snapshot_mods.iter().any(|mine| same_local_mod(mine, lm))))
        })
        .collect();
    if same_files.len() == 1 {
        return Ok(Some(same_files[0]));
    }
    if same_files.is_empty() {
        if superseded_by.is_some() {
            return Ok(None);
        }
        if list.len() == 1 {
            return Ok(Some(list[0]));
        }
    }
    Err(crate::error::Error::msg(
        "Several files of this mod page are installed and it cannot be told which one this saved version belongs to — nothing was changed",
    ))
}

/// PURE: link a hand-installed local mod to a Nexus page ("claim" it so the
/// update checker covers it). Merging only ADDS the local mod; file id and
/// version fill in only where the receipt had none — a real install's info
/// outranks a link. With a chosen file the link goes to that file's receipt,
/// else a fileId-less receipt tracking nothing else, else a NEW receipt.
pub fn merge_link_into_receipts(
    receipts: &[NexusInstallReceipt],
    mod_id: i64,
    local_mod: &LocalModRef,
    file_id: Option<i64>,
    version: Option<&str>,
    now: i64,
) -> Vec<NexusInstallReceipt> {
    let mut list = receipts.to_vec();
    let existing = match file_id {
        None => list.iter().position(|r| r.mod_id == mod_id),
        Some(f) => list.iter().position(|r| r.mod_id == mod_id && r.file_id == Some(f)).or_else(|| {
            list.iter().position(|r| {
                r.mod_id == mod_id
                    && r.file_id.is_none()
                    && match &r.local_mods {
                        None => true,
                        Some(lms) => lms.is_empty() || lms.iter().any(|lm| same_local_mod(lm, local_mod)),
                    }
            })
        }),
    };
    if let Some(i) = existing {
        let r = &mut list[i];
        let mut lms = r.local_mods.clone().unwrap_or_default();
        if !lms.iter().any(|lm| lm.mod_type == local_mod.mod_type && lm.name == local_mod.name) {
            lms.push(local_mod.clone());
        }
        r.local_mods = Some(lms);
        if r.file_id.is_none() && file_id.is_some() {
            r.file_id = file_id;
            if r.version_str().is_none_or(str::is_empty) {
                if let Some(v) = version.filter(|v| !v.is_empty()) {
                    r.version = Some(Some(v.to_string()));
                }
            }
        }
        return list;
    }
    list.push(receipt(mod_id, file_id, now, version.map(String::from), vec![local_mod.clone()]));
    list
}

/// What landed, flattened from an install result.
pub fn flatten_landed_mods(result: &[InstalledArchive]) -> Vec<LocalModRef> {
    result.iter().flat_map(|a| a.mods.iter()).filter(|m| !m.name.is_empty()).cloned().collect()
}

static PAK_EXT_CI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|ucas|utoc)(\.disabled)?$").unwrap());
static P_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_P$").unwrap());
static DISABLED_CI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.disabled$").unwrap());

/// The receipt name of a pak file: extension, `.disabled` and `_P` off.
pub fn pak_receipt_name(filename: &str) -> String {
    P_SUFFIX.replace(&PAK_EXT_CI.replace(filename, ""), "").into_owned()
}

/// A scanned mod in the key form receipts use (`PAK:<base>` /
/// `UE4SS:<folder>`). Without it the cross-check would match nothing and
/// prune every receipt right after an install.
pub fn local_mod_key(m: &ScannedMod) -> Option<String> {
    match m.kind {
        ModType::Pak => {
            let base = pak_receipt_name(&m.filename);
            (!base.is_empty()).then(|| format!("PAK:{base}"))
        }
        ModType::Ue4ss => (!m.filename.is_empty()).then(|| format!("UE4SS:{}", m.filename)),
    }
}

fn strip_disabled(filename: &str) -> String {
    DISABLED_CI.replace(filename, "").into_owned()
}

fn lm_key(lm: &LocalModRef) -> String {
    format!("{}:{}", lm.mod_type.as_str(), lm.name)
}

/// PURE: for each wanted (enabled) filename, the Nexus receipt whose landed
/// files include it, as a profile source. Hand-installed mods are left out.
pub fn match_sources_to_mods(receipts: &[NexusInstallReceipt], mods: &[ScannedMod], wanted: &[String]) -> Vec<ModSource> {
    if receipts.is_empty() || wanted.is_empty() {
        return Vec::new();
    }
    let mut key_to_receipt: HashMap<String, &NexusInstallReceipt> = HashMap::new();
    for r in receipts {
        let Some(lms) = r.local_mods.as_ref().filter(|_| r.mod_id != 0) else {
            continue;
        };
        for lm in lms.iter().filter(|lm| !lm.name.is_empty()) {
            key_to_receipt.insert(lm_key(lm), r);
        }
    }
    let wanted: HashSet<String> = wanted.iter().map(|f| strip_disabled(f)).filter(|f| !f.is_empty()).collect();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for m in mods {
        let fname = strip_disabled(&m.filename);
        if !wanted.contains(&fname) {
            continue;
        }
        let Some(r) = local_mod_key(m).and_then(|k| key_to_receipt.get(&k).copied()) else {
            continue;
        };
        if !seen.insert(fname.clone()) {
            continue;
        }
        out.push(ModSource {
            filename: fname,
            mod_id: r.mod_id,
            file_id: r.file_id,
            version: r.version_str().map(String::from),
            display_name: if m.title.is_empty() { m.filename.clone() } else { m.title.clone() },
        });
    }
    out
}

/// 1.x's `${lm.modType}:${lm.name}` for a localMods item as stored; None
/// for an empty item.
fn raw_lm_key(lm: &Value) -> Option<String> {
    if !lenient::truthy(lm) {
        return None;
    }
    let part = |field: &str| lm.get(field).map_or_else(|| "undefined".to_string(), crate::js::value_to_string);
    Some(format!("{}:{}", part("modType"), part("name")))
}

/// The receipts, filtered against what is still on disk (config): entries
/// whose files are all gone are pruned and the pruned list saved. Legacy
/// entries without localMods can't be checked and stay. A partial or empty
/// scan can't be trusted to prune (a drive unplugged, a folder being
/// rebuilt): the list comes back as it is. The prune is 1.x's, on the stored
/// list itself: every entry is judged by its stored localMods, and what stays
/// is saved as it was.
pub fn get_installed_mods(core: &Core) -> Result<Vec<NexusInstallReceipt>> {
    let stored = stored_entries(core);
    if stored.is_empty() {
        return Ok(Vec::new());
    }
    // This scan's own partial flag: other scans run at the same time.
    let (local, partial) = mods_scan::scan_mods_ex(core);
    if partial {
        core.log.warn("nexus getInstalledMods: scan was partial, skipping receipt prune");
        return Ok(receipts_in(&stored));
    }
    if local.is_empty() {
        return Ok(receipts_in(&stored));
    }
    let present: HashSet<String> = local.iter().filter_map(local_mod_key).collect();
    // An empty entry goes; one without localMods stays; a localMods that
    // isn't a list, or an empty list, goes; else the entry stays while any
    // of its files is on disk.
    let on_disk = |v: &Value| {
        lenient::truthy(v)
            && match v.get("localMods") {
                None => true,
                Some(Value::Array(lms)) => lms.iter().any(|lm| raw_lm_key(lm).is_some_and(|k| present.contains(&k))),
                Some(_) => false,
            }
    };
    let kept: Vec<Value> = stored.iter().filter(|v| on_disk(v)).cloned().collect();
    if kept.len() != stored.len() {
        core.config.set(KEY, Value::Array(kept.clone()))?;
    }
    Ok(receipts_in(&kept))
}

/// Forget every receipt of a mod page (config): 1.x's
/// `e && e.modId !== modId` on the stored list, which drops its empty
/// entries too.
pub fn forget_installed(core: &Core, mod_id: i64) -> Result<()> {
    let kept: Vec<Value> = stored_entries(core)
        .into_iter()
        .filter(|v| lenient::truthy(v) && v.get("modId").and_then(Value::as_f64) != Some(mod_id as f64))
        .collect();
    core.config.set(KEY, Value::Array(kept))
}

#[cfg(test)]
#[path = "nexus_install_tracker_tests.rs"]
mod tests;
