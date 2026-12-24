//! Which Nexus uploads the mods installed by hand came from. 1.x left that to
//! the Library's "Link to Nexus" dialog: a mod downloaded on the site and
//! installed by the player wasn't marked as installed on the Nexus page, and
//! nothing told of its updates. Two ways to know the upload:
//!
//! - an archive that still has the name Nexus gave the download says the mod
//!   and when the file was uploaded ([`claim_archives`], after an import);
//! - Nexus lists what the uploads hold: a mod on disk is found by its main
//!   file's name and exact size ([`claim_mods`], for every mod no receipt
//!   covers, however it got there).
//!
//! Both write the receipt the dialog would have written. What isn't certain
//! is left to the dialog.

use crate::ctx::Core;
use crate::error::Result;
use crate::fsx;
use crate::mods_order::strip_order_prefix;
use crate::mods_scan;
use crate::nexus_install_tracker::{self as tracker, same_local_mod};
use crate::nexus_v2::{self, UploadedContent};
use crate::node_path as np;
use crate::types::{InstalledArchive, LocalModRef, ModType, NexusInstallReceipt, NexusModFile, ScannedMod};
use chrono::NaiveDateTime;
use indexmap::IndexMap;
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

/// A script mod's main file, by where it is in the mod's folder.
const MAIN_FILES: [&str; 3] = ["Scripts/main.lua", "main.lua", "dlls/main.dll"];

/// A mod on disk that no receipt covers, and the file that tells it.
struct Unclaimed {
    local: LocalModRef,
    /// The file's path in an upload, or the end of it, in lower case. Two for
    /// a pak whose name starts like a load-order prefix.
    paths: Vec<String>,
    size: u64,
}

impl Unclaimed {
    fn new(m: &ScannedMod) -> Option<Unclaimed> {
        let (paths, size) = match m.kind {
            ModType::Pak => (vec![m.id.to_lowercase(), strip_order_prefix(&m.id).to_lowercase()], m.size),
            ModType::Ue4ss => MAIN_FILES.iter().find_map(|main| {
                let meta = std::fs::metadata(np::join2(&m.path, main)).ok().filter(|f| f.is_file())?;
                Some((vec![format!("{}/{main}", m.filename).to_lowercase()], meta.len()))
            })?,
        };
        let name = match m.kind {
            ModType::Pak => tracker::pak_receipt_name(&m.filename),
            ModType::Ue4ss => m.filename.clone(),
        };
        Some(Unclaimed { local: LocalModRef { name, mod_type: m.kind }, paths, size })
    }

    /// What is asked for: the file's name and size.
    fn files(&self) -> impl Iterator<Item = (String, u64)> + '_ {
        self.paths.iter().map(|p| (p.rsplit('/').next().unwrap_or(p).to_string(), self.size))
    }

    fn is(&self, c: &UploadedContent) -> bool {
        let path = c.file_path.replace('\\', "/").to_lowercase();
        c.file_size as u64 == self.size
            && self.paths.iter().any(|p| path.strip_suffix(p.as_str()).is_some_and(|before| before.is_empty() || before.ends_with('/')))
    }
}

fn is_covered(receipts: &[NexusInstallReceipt], local: &LocalModRef) -> bool {
    receipts.iter().flat_map(|r| r.local_mods.iter().flatten()).any(|lm| same_local_mod(lm, local))
}

/// Give every mod that no receipt covers the receipt of the upload it came
/// from, when only one public page has its main file. Says how many got one.
/// A mod is looked for once while HZMM runs; after a failed request, again.
pub fn claim_mods(core: &Core) -> usize {
    said(core, find_mods(core))
}

/// How many, or 0 when Nexus couldn't be asked (then the log says why).
fn said(core: &Core, claimed: Result<usize>) -> usize {
    claimed.unwrap_or_else(|e| {
        core.log.warn(format!("Nexus: where the hand-installed mods came from is unknown for now: {}", e.message));
        0
    })
}

fn find_mods(core: &Core) -> Result<usize> {
    let receipts = tracker::read_receipts(core);
    // The Library's own list when it is current (this runs with each refresh).
    let on_disk = if mods_scan::is_cache_valid(core) { mods_scan::cached_mods(core) } else { mods_scan::scan_mods(core) };
    let mut mods: Vec<Unclaimed> = on_disk.iter().filter_map(Unclaimed::new).filter(|m| !is_covered(&receipts, &m.local)).collect();
    {
        let looked_for = core.state.nexus.looked_for.lock().unwrap_or_else(|e| e.into_inner());
        mods.retain(|m| !looked_for.contains(&(m.paths[0].clone(), m.size)));
    }
    if mods.is_empty() {
        return Ok(0);
    }
    let asked: HashSet<(String, u64)> = mods.iter().flat_map(Unclaimed::files).collect();
    let found = nexus_v2::find_in_uploads(core, &asked.into_iter().collect::<Vec<_>>())?;
    let pages: HashSet<i64> = found.iter().filter(|c| mods.iter().any(|m| m.is(c))).map(|c| c.mod_id).collect();
    let public = if pages.is_empty() { pages } else { nexus_v2::public_pages(core, &pages.into_iter().collect::<Vec<_>>())? };

    // By page: its mods, each with the uploads that hold it.
    let mut by_page: IndexMap<i64, Vec<(&Unclaimed, HashSet<i64>)>> = IndexMap::new();
    for m in &mods {
        let places: Vec<&UploadedContent> = found.iter().filter(|c| public.contains(&c.mod_id) && m.is(c)).collect();
        let on: HashSet<i64> = places.iter().map(|c| c.mod_id).collect();
        if let (1, Some(place)) = (on.len(), places.first()) {
            by_page.entry(place.mod_id).or_default().push((m, places.iter().map(|c| c.file_id).collect()));
        }
    }
    let mut claims = Vec::new();
    for (mod_id, mut left) in by_page {
        let files = nexus_v2::get_mod_files(core, mod_id)?;
        // The upload that holds the most of them: a pak and its scripts come
        // from one. Of equals the newest: the mod's main file didn't change.
        let holds = |left: &[(&Unclaimed, HashSet<i64>)], f: &NexusModFile| left.iter().filter(|(_, ids)| ids.contains(&f.file_id)).count();
        while let Some(best) = files
            .iter()
            .filter(|f| holds(&left, f) > 0)
            .max_by(|a, b| holds(&left, a).cmp(&holds(&left, b)).then(a.uploaded_ms().total_cmp(&b.uploaded_ms())))
        {
            let (its, others): (Vec<_>, Vec<_>) = left.into_iter().partition(|(_, ids)| ids.contains(&best.file_id));
            claims.extend(its.into_iter().map(|(m, _)| (m.local.clone(), mod_id, best.clone())));
            left = others;
        }
    }
    let claimed = core.with_mod_write(|| -> Result<usize> {
        // Read again under the write lock: an install may have landed meanwhile.
        let mut receipts = tracker::read_receipts(core);
        claims.retain(|(local, ..)| !is_covered(&receipts, local));
        if claims.is_empty() {
            return Ok(0);
        }
        for (local, mod_id, file) in &claims {
            receipts = tracker::merge_link_into_receipts(&receipts, *mod_id, local, Some(file.file_id), Some(&file.version), fsx::now_ms());
            core.log.info(format!("Nexus: {} is mod {mod_id}, file {} ({} {})", local.name, file.file_id, file.name, file.version));
        }
        tracker::write_receipts(core, &receipts)?;
        Ok(claims.len())
    })?;
    let mut looked_for = core.state.nexus.looked_for.lock().unwrap_or_else(|e| e.into_inner());
    looked_for.extend(mods.iter().map(|m| (m.paths[0].clone(), m.size)));
    Ok(claimed)
}

/// Until 2026 `<name>-<mod id>-<version>-<Unix time>`, a version's dots as
/// dashes too.
static OLD_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+)-(\d{10})$").unwrap());
/// Now `<name> <mod id> <version> 2026-11-28T02-02Z <random>`; what HZMM
/// downloaded itself has underscores for the spaces.
static NEW_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+)[ _](\d{4}-\d{2}-\d{2}T\d{2}-\d{2})Z([ _].*)?$").unwrap());
/// The extension, and the " (1)" of a second download.
static NAME_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"( ?\(\d+\))?\.[0-9A-Za-z]+$").unwrap());

/// What a download's file name says.
#[derive(Debug, PartialEq)]
struct Download {
    /// Name, mod id and version.
    what: String,
    /// The numbers that may be the mod id, the likeliest first.
    mod_ids: Vec<i64>,
    /// When it was uploaded, in Unix seconds. The name can be a second early.
    uploaded: Range<i64>,
}

impl Download {
    fn read(file_name: &str) -> Option<Download> {
        let stem = NAME_END.replace(file_name, "");
        let id = |field: &&str| field.parse::<i64>().ok().filter(|n| *n > 0 && field.bytes().all(|b| b.is_ascii_digit()));
        let (what, mod_ids, uploaded) = if let Some(c) = NEW_NAME.captures(&stem) {
            let minute = NaiveDateTime::parse_from_str(&c[2], "%Y-%m-%dT%H-%M").ok()?.and_utc().timestamp();
            // The id is followed by the version alone.
            let mut fields: Vec<&str> = c[1].split([' ', '_']).rev().collect();
            fields.rotate_left(1);
            (c[1].to_string(), fields.iter().filter_map(id).collect(), minute..minute + 62)
        } else {
            let c = OLD_NAME.captures(&stem)?;
            let second = c[2].parse::<i64>().ok()?;
            (c[1].to_string(), c[1].split('-').collect::<Vec<_>>().iter().filter_map(id).collect(), second..second + 2)
        };
        Some(Download { what, mod_ids, uploaded })
    }

    /// The upload it is, and its mod.
    fn find(&self, core: &Core) -> Result<Option<(i64, NexusModFile)>> {
        for &mod_id in self.mod_ids.iter().take(3) {
            let mut files = nexus_v2::get_mod_files(core, mod_id)?;
            files.retain(|f| self.uploaded.contains(&((f.uploaded_ms() / 1000.0) as i64)));
            // The files of a page often go up in the same minute.
            if files.len() > 1 {
                files.retain(|f| words(&format!("{} {mod_id} {}", f.name, f.version)) == words(&self.what));
            }
            if let (1, Some(file)) = (files.len(), files.pop()) {
                return Ok(Some((mod_id, file)));
            }
        }
        Ok(None)
    }
}

/// The runs of letters and digits, in lower case: file names leave out or
/// replace the other characters of an upload's name.
fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// After an import: the archives whose name says which upload they are get its
/// receipt for the mods that landed, in place of the one these had. Says how
/// many archives did.
pub fn claim_archives(core: &Core, imported: &[InstalledArchive]) -> usize {
    imported.iter().map(|a| said(core, claim_archive(core, a))).sum()
}

fn claim_archive(core: &Core, archive: &InstalledArchive) -> Result<usize> {
    let landed = tracker::flatten_landed_mods(std::slice::from_ref(archive));
    let Some(download) = Download::read(&archive.name).filter(|_| !landed.is_empty()) else {
        return Ok(0);
    };
    let Some((mod_id, file)) = download.find(core)? else {
        return Ok(0);
    };
    core.with_mod_write(|| {
        let receipts = tracker::read_receipts(core);
        let mut receipts = tracker::merge_install_receipt(&receipts, mod_id, Some(file.file_id), &landed, Some(&file.version), fsx::now_ms());
        // What the archive replaced came from another upload.
        receipts.retain_mut(|r| {
            let its_own = r.mod_id == mod_id && r.file_id == Some(file.file_id);
            let Some(mods) = r.local_mods.as_mut().filter(|m| !its_own && !m.is_empty()) else {
                return true;
            };
            mods.retain(|lm| !landed.iter().any(|x| same_local_mod(x, lm)));
            !mods.is_empty()
        });
        tracker::write_merged_install(core, &receipts)
    })?;
    core.log.info(format!("Nexus: {} is mod {mod_id}, file {} ({} {})", archive.name, file.file_id, file.name, file.version));
    Ok(1)
}

#[cfg(test)]
#[path = "nexus_claim_tests.rs"]
mod tests;
