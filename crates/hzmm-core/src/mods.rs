//! ipc/mods.ts — the Library's own operations on installed mods: list,
//! custom names, switch on/off, make a pak win its conflict, remove, and the
//! install preview. Install itself is mods_install; config / profile / readme
//! live in their own modules.

use crate::archive::{self, ArchiveFormat};
use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::events::CoreEvent;
use crate::fsx;
use crate::js;
use crate::mods_order::{
    is_pak_form_of_mod, pak_load_key, pick_winning_name_at, rename_pak_everywhere, strip_order_prefix, PakLocations,
};
use crate::mods_registry::{is_ue4ss_mod_enabled, remove_from_ue4ss_mod_registry, set_ue4ss_mod_enabled};
use crate::mods_scan::{
    cache_stamp, cached_mods, invalidate_cache, is_cache_valid, read_linked_paks, read_linked_paks_or_none,
    scan_mods_ex, update_cache_state,
};
use crate::node_path as np;
use crate::path_safety::assert_safe_segment;
use crate::steam;
use crate::types::{PreviewMod, PreviewResult, ScannedMod};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

static IS_PAK_MOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak(\.disabled)?$").unwrap());
static PAK_DISABLED_CI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak\.disabled$").unwrap());
static PAK_CI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak$").unwrap());
static PAK_OR_DISABLED_CI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|pak\.disabled)$").unwrap());
static P_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_P$").unwrap());

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

/// `Foo_P.pak(.disabled)` → `Foo`: the name a pak's readme is stored under.
pub(crate) fn pak_mod_name(filename: &str) -> String {
    let no_ext = PAK_OR_DISABLED_CI.replace(filename, "");
    P_SUFFIX.replace(&no_ext, "").into_owned()
}

fn game_path(core: &Core) -> Result<String> {
    core.game_path().ok_or_else(|| Error::msg("Game path not set"))
}

// --- Hybrids: a UE4SS mod paired with paks through _hzmm_link.json --------

/// Switch the paks a hybrid is linked to. `linked` are the checked names
/// read_linked_paks hands back: _hzmm_link.json can be shipped inside a mod
/// and must never reach the game's own paks.
fn set_linked_paks_enabled(core: &Core, paks_paths: &[String], linked: &[String], enabled: bool) -> Result<()> {
    for base in linked {
        for pp in paks_paths {
            let enabled_path = np::join2(pp, base);
            let disabled_path = np::join2(pp, &format!("{base}.disabled"));
            if !enabled && exists(&enabled_path) {
                fsx::rename(&enabled_path, &disabled_path)?;
                core.log.info(&format!("Hybrid PAK toggled: {base} → disabled"));
            } else if enabled && exists(&disabled_path) {
                fsx::rename(&disabled_path, &enabled_path)?;
                core.log.info(&format!("Hybrid PAK toggled: {base} → enabled"));
            }
        }
    }
    Ok(())
}

/// Delete the paks UE4SS mod `mod_name` is linked to — except a pak another
/// installed mod is linked to as well (a pack links each of its mods to all
/// of its paks; the last mod linked to a pak takes it along). Call it while
/// the mod's folder (its link file) is still there.
fn remove_linked_paks_of(core: &Core, mods_path: &str, mod_name: &str, paks_paths: &[String]) -> Result<()> {
    let mut still_needed: HashSet<String> = HashSet::new();
    // Another mod's link that can't be read may name any of these paks:
    // then none of them is deleted.
    let mut unreadable_link: Option<String> = None;
    let own = mod_name.to_lowercase();
    for dir in fsx::read_dir_names(mods_path)? {
        if dir.to_lowercase() == own {
            continue;
        }
        match read_linked_paks_or_none(&np::join2(mods_path, &dir)) {
            None => unreadable_link = Some(dir),
            Some(linked) => still_needed.extend(linked.iter().map(|p| p.to_lowercase())),
        }
    }
    for base in read_linked_paks(&np::join2(mods_path, mod_name)) {
        if let Some(other) = &unreadable_link {
            core.log.warn(&format!("Hybrid PAK kept (the link file of {other} could not be read): {base}"));
            continue;
        }
        if still_needed.contains(&base.to_lowercase()) {
            core.log.info(&format!("Hybrid PAK kept (another mod is linked to it): {base}"));
            continue;
        }
        for pp in paks_paths {
            let ep = np::join2(pp, &base);
            let dp = np::join2(pp, &format!("{base}.disabled"));
            if exists(&ep) {
                fsx::unlink(&ep)?;
                core.log.info(&format!("Hybrid PAK removed: {base}"));
                break;
            }
            if exists(&dp) {
                fsx::unlink(&dp)?;
                core.log.info(&format!("Hybrid PAK removed: {base}.disabled"));
                break;
            }
        }
    }
    Ok(())
}

fn link_lists_pak(pak_files: Option<&Value>, base: &str) -> bool {
    pak_files
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|p| p.as_str().is_some_and(|s| s.replacen(".disabled", "", 1) == base)))
}

/// Every entry of the paks dirs; a dir that can't be read is skipped.
fn list_paks_dir_files(paks_paths: &[String]) -> Vec<String> {
    paks_paths.iter().filter_map(|pp| fsx::read_dir_names(pp).ok()).flatten().collect()
}

// --- List ------------------------------------------------------------------

/// mods:scan — the installed mods (from the cache while the folders are
/// unchanged), each with the player's custom name when there is one.
pub fn list_mods(core: &Core) -> Vec<ScannedMod> {
    let mods = if is_cache_valid(core) {
        cached_mods(core)
    } else {
        // Stamped before the scan: a switch, removal or install landing while
        // it runs (writes don't wait for a list) keeps its list out of the cache.
        let stamp = cache_stamp(core);
        let (mods, partial) = scan_mods_ex(core);
        // Don't cache a partial scan: the folder mtimes don't change once the
        // read error clears, so the incomplete list would stick.
        if partial {
            invalidate_cache(core);
        } else if let Some(stamp) = stamp {
            update_cache_state(core, stamp, mods.clone());
        }
        mods
    };
    let names = core.config.get_raw("modCustomNames").unwrap_or(Value::Null);
    mods.into_iter()
        .map(|mut m| {
            m.custom_name =
                names.get(&m.id).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            m
        })
        .collect()
}

/// mods:invalidate-cache.
pub fn invalidate(core: &Core) {
    invalidate_cache(core);
}

/// mods:set-custom-name — a blank name clears it.
pub fn set_custom_name(core: &Core, mod_id: &str, custom_name: Option<&str>) -> Result<()> {
    if mod_id.is_empty() {
        return Err(Error::msg("Invalid mod ID"));
    }
    if js::utf16_len(mod_id) > 260 {
        return Err(Error::msg("Mod ID too long"));
    }
    // Capped at 200: well past any title, and config.json stays small.
    let name = custom_name.map(js::trim).filter(|s| !s.is_empty()).map(|s| js::slice_utf16(s, 200).to_string());
    // Read, changed and written under the config store's lock: a pak rename
    // moving the names along on another thread can't land in between.
    core.config.update("modCustomNames", |stored| {
        let mut names = match stored {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        match name {
            Some(name) => {
                names.insert(mod_id.to_string(), Value::String(name));
            }
            None => {
                names.shift_remove(mod_id);
            }
        }
        (Some(Value::Object(names)), ())
    })
}

// --- Switch on / off -------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToggleResult {
    pub id: String,
    pub filename: String,
    pub enabled: bool,
    pub path: String,
}

/// mods:toggle — a UE4SS folder (marker and registry, its linked paks along)
/// or a pak (`.pak` ↔ `.pak.disabled`, its linked UE4SS mod along).
pub fn toggle(core: &Core, filename: &str) -> Result<ToggleResult> {
    core.with_mod_write(|| toggle_locked(core, filename))
}

fn toggle_locked(core: &Core, filename: &str) -> Result<ToggleResult> {
    assert_safe_segment("filename", filename)?;
    let game = game_path(core)?;

    if !IS_PAK_MOD.is_match(filename) {
        let mods_path = steam::ue4ss_mods_path(&game).ok_or_else(|| Error::msg("UE4SS Mods folder not found"))?;
        let mod_dir = np::join2(&mods_path, filename);
        if !exists(&mod_dir) {
            return Err(Error::msg(format!("Mod folder not found: {filename}")));
        }
        // On or off as UE4SS sees it (marker or registry), switched in both.
        let was_enabled = is_ue4ss_mod_enabled(&mods_path, filename, None);
        set_ue4ss_mod_enabled(&mods_path, filename, !was_enabled, &core.log)?;
        if let Err(e) =
            set_linked_paks_enabled(core, &steam::all_paks_paths(&game), &read_linked_paks(&mod_dir), !was_enabled)
        {
            core.log.warn(&format!("Failed to toggle hybrid PAK: {}", e.message));
        }
        invalidate_cache(core);
        core.log.info(&format!("Mod toggled: {filename} → {}", if was_enabled { "disabled" } else { "enabled" }));
        return Ok(ToggleResult {
            id: format!("ue4ss:{filename}"),
            filename: filename.to_string(),
            enabled: !was_enabled,
            path: mod_dir,
        });
    }

    // A pak: look in every paks folder.
    let paks_paths = steam::all_paks_paths(&game);
    let file_path = paks_paths
        .iter()
        .map(|pp| np::join2(pp, filename))
        .find(|c| exists(c))
        .ok_or_else(|| Error::msg(format!("File not found: {filename}")))?;
    let new_path = if PAK_DISABLED_CI.is_match(filename) {
        file_path.strip_suffix(".disabled").unwrap_or(&file_path).to_string()
    } else {
        format!("{file_path}.disabled")
    };
    fsx::rename(&file_path, &new_path)?;
    let now_enabled = PAK_CI.is_match(&new_path);

    // The UE4SS half of a hybrid follows the pak.
    if let Some(mods_path) = steam::ue4ss_mods_path(&game) {
        let base = filename.replacen(".disabled", "", 1);
        if let Err(e) = toggle_linked_ue4ss(core, &mods_path, &paks_paths, &base, now_enabled) {
            core.log.warn(&format!("Failed to toggle hybrid UE4SS: {}", e.message));
        }
    }

    invalidate_cache(core);
    core.log.info(&format!("Mod toggled: {filename} → {}", if now_enabled { "enabled" } else { "disabled" }));
    let new_name = np::basename(&new_path);
    Ok(ToggleResult { id: new_name.replacen(".disabled", "", 1), filename: new_name, enabled: now_enabled, path: new_path })
}

/// Every UE4SS mod whose link lists `base` (several can): marker and
/// registry set like the pak, and its other paks along.
fn toggle_linked_ue4ss(core: &Core, mods_path: &str, paks_paths: &[String], base: &str, enabled: bool) -> Result<()> {
    for dir in fsx::read_dir_names(mods_path)? {
        let link = crate::pjoin!(mods_path, &dir, "_hzmm_link.json");
        if !exists(&link) {
            continue;
        }
        let data: Value = serde_json::from_str(&fsx::read_text(&link)?)?;
        if data.is_null() {
            return Err(Error::msg("Cannot destructure property 'pakFiles' of 'JSON.parse(...)' as it is null."));
        }
        if !link_lists_pak(data.get("pakFiles"), base) {
            continue;
        }
        if is_ue4ss_mod_enabled(mods_path, &dir, None) != enabled {
            set_ue4ss_mod_enabled(mods_path, &dir, enabled, &core.log)?;
            core.log.info(&format!("Hybrid UE4SS toggled: {dir} → {}", if enabled { "enabled" } else { "disabled" }));
        }
        if let Err(e) = set_linked_paks_enabled(core, paks_paths, &read_linked_paks(&np::join2(mods_path, &dir)), enabled)
        {
            core.log.warn(&format!("Failed to toggle hybrid PAKs of {dir}: {}", e.message));
        }
    }
    Ok(())
}

// --- Load order: make a pak win its conflict group --------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MakeWinResult {
    pub filename: String,
    pub renamed: bool,
}

/// mods:make-pak-win — rename the pak with an escalating z<N>_ prefix so it
/// mounts after every competitor (measured on the whole path: a competitor
/// in a folder that loads later can't be overtaken by a rename), moving
/// every filename-keyed store along.
pub fn make_pak_win(core: &Core, filename: &str, competitors: &[String]) -> Result<MakeWinResult> {
    core.with_mod_write(|| {
        assert_safe_segment("filename", filename)?;
        if competitors.is_empty() {
            return Err(Error::msg("No competitors provided"));
        }
        for c in competitors {
            assert_safe_segment("competitor", c)?;
        }
        let game = game_path(core)?;
        let dirs = steam::list_paks_dirs(&game);
        let locate = |name: &str| {
            dirs.iter()
                .find(|d| exists(&np::join2(&d.dir, name)) || exists(&np::join2(&d.dir, &format!("{name}.disabled"))))
        };
        let own = locate(filename).ok_or_else(|| Error::msg(format!("PAK file not found: {filename}")))?;
        // A competitor that vanished meanwhile is measured as if beside this pak.
        let rival_keys: Vec<String> =
            competitors.iter().map(|c| pak_load_key(locate(c).map_or(own.rel.as_str(), |d| d.rel.as_str()), c)).collect();
        let new_name = pick_winning_name_at(filename, &own.rel, &rival_keys).ok_or_else(|| {
            Error::msg("A competing mod sits in a folder the game loads later — renaming this file cannot make it win")
        })?;
        if new_name == filename {
            return Ok(MakeWinResult { filename: filename.to_string(), renamed: false });
        }
        let mods_path = steam::ue4ss_mods_path(&game);
        let only = [own.dir.clone()];
        let result = rename_pak_everywhere(
            core,
            &PakLocations { paks_paths: &only, ue4ss_mods_path: mods_path.as_deref() },
            filename,
            &new_name,
        );
        // Also when the rename failed: part of it may have landed, and the
        // Library must show what is on disk now.
        invalidate_cache(core);
        core.emit(CoreEvent::ModsUpdated);
        result?;
        Ok(MakeWinResult { filename: new_name, renamed: true })
    })
}

// --- Remove ------------------------------------------------------------------

/// mods:remove — a UE4SS folder (with the paks only it is linked to) or a pak
/// (with its IoStore containers, its readme, and the UE4SS mod linked to it
/// when that is the only one).
pub fn remove(core: &Core, filename: &str) -> Result<bool> {
    core.with_mod_write(|| remove_locked(core, filename))
}

fn remove_locked(core: &Core, filename: &str) -> Result<bool> {
    assert_safe_segment("filename", filename)?;
    let game = game_path(core)?;

    if !IS_PAK_MOD.is_match(filename) {
        let mods_path = steam::ue4ss_mods_path(&game).ok_or_else(|| Error::msg("UE4SS Mods folder not found"))?;
        let mod_dir = np::join2(&mods_path, filename);
        if let Err(e) = remove_linked_paks_of(core, &mods_path, filename, &steam::all_paks_paths(&game)) {
            core.log.warn(&format!("Failed to remove hybrid PAK: {}", e.message));
        }
        if exists(&mod_dir) {
            fsx::rm_rf(&mod_dir)?;
        }
        remove_from_ue4ss_mod_registry(&mods_path, filename, &core.log);
        invalidate_cache(core);
        // The Nexus installed-badge tracker reconciles against the shrunk list.
        core.emit(CoreEvent::ModsUpdated);
        core.log.info(&format!("Mod removed: {filename}"));
        return Ok(true);
    }

    let paks_paths = steam::all_paks_paths(&game);
    let mut found = false;
    for pp in &paks_paths {
        let file_path = np::join2(pp, filename);
        if !exists(&file_path) {
            continue;
        }
        fsx::unlink(&file_path)?;
        found = true;
        // The pak's IoStore containers share its stem; don't leave them behind.
        let stem = IS_PAK_MOD.replace(filename, "").into_owned();
        for ext in [".ucas", ".utoc"] {
            for suffix in ["", ".disabled"] {
                let sibling = np::join2(pp, &format!("{stem}{ext}{suffix}"));
                if !exists(&sibling) {
                    continue;
                }
                if let Err(e) = fsx::unlink(&sibling) {
                    core.log.warn(&format!("Failed to remove {stem}{ext}{suffix}: {}", Error::from(e).message));
                }
            }
        }
        break;
    }
    if !found {
        return Err(Error::msg(format!("PAK file not found: {filename}")));
    }

    // The saved readme. Install keys it by the un-prefixed name, so a
    // load-order-renamed pak (z1_Foo_P.pak) owns readmes/Foo.txt too, unless
    // another form of Foo is still installed.
    let mod_name = pak_mod_name(filename);
    let mut readme_names = vec![mod_name.clone()];
    let core_name = strip_order_prefix(&mod_name);
    if core_name != mod_name && !list_paks_dir_files(&paks_paths).iter().any(|f| is_pak_form_of_mod(f, &core_name)) {
        readme_names.push(core_name);
    }
    for name in readme_names {
        let readme = crate::pjoin!(core.config_dir_str(), "readmes", format!("{name}.txt"));
        if exists(&readme) {
            let _ = fsx::unlink(&readme);
        }
    }

    // The UE4SS half of a hybrid goes along — when exactly one mod is linked
    // to this pak (the one the Library names in the confirmation). A pak
    // several mods of a pack share takes none of them along.
    if let Some(mods_path) = steam::ue4ss_mods_path(&game) {
        let base = filename.replacen(".disabled", "", 1);
        if let Err(e) = remove_linked_ue4ss(core, &mods_path, &paks_paths, &base) {
            core.log.warn(&format!("Failed to remove hybrid UE4SS: {}", e.message));
        }
    }

    invalidate_cache(core);
    core.emit(CoreEvent::ModsUpdated);
    core.log.info(&format!("Mod removed: {filename}"));
    Ok(true)
}

fn remove_linked_ue4ss(core: &Core, mods_path: &str, paks_paths: &[String], base: &str) -> Result<()> {
    let linked_dirs: Vec<String> = fsx::read_dir_names(mods_path)?
        .into_iter()
        .filter(|dir| read_linked_paks(&np::join2(mods_path, dir)).iter().any(|p| p == base))
        .collect();
    match linked_dirs.as_slice() {
        [only] => {
            // Its other paks go too (those no other mod is linked to).
            if let Err(e) = remove_linked_paks_of(core, mods_path, only, paks_paths) {
                core.log.warn(&format!("Failed to remove hybrid PAKs of {only}: {}", e.message));
            }
            fsx::rm_rf(&np::join2(mods_path, only))?;
            remove_from_ue4ss_mod_registry(mods_path, only, &core.log);
            core.log.info(&format!("Hybrid UE4SS removed: {only}"));
        }
        [] => {}
        many => core.log.info(&format!(
            "Hybrid UE4SS kept ({} mods are linked to {base}): {}",
            many.len(),
            many.join(", ")
        )),
    }
    Ok(())
}

// --- Install preview -----------------------------------------------------------

/// mods:preview — what each archive / pak would install, and which of those
/// mods are installed already (the "Reinstall" flag).
pub fn preview(core: &Core, file_paths: &[String]) -> Result<Vec<PreviewResult>> {
    // Same trust-boundary checks as install: preview reads the archives.
    for fp in file_paths {
        if !np::is_absolute(fp) {
            return Err(Error::msg(format!("Invalid file path: {fp}")));
        }
        let ext = np::extname(fp).to_lowercase();
        if !matches!(ext.as_str(), ".zip" | ".rar" | ".7z" | ".pak") {
            return Err(Error::msg(format!("Unsupported file type: {}", np::basename(fp))));
        }
    }
    let game = core.game_path();
    let paks_paths = game.as_deref().map(steam::all_paks_paths).unwrap_or_default();
    let mods_path = game.as_deref().and_then(steam::ue4ss_mods_path);

    // Matched with the same is_pak_form_of_mod the install rotation uses, so
    // the flag shows exactly when the install will replace something.
    let pak_dir_files = list_paks_dir_files(&paks_paths);
    let mut existing_ue4ss: HashSet<String> = HashSet::new();
    if let Some(mp) = mods_path.as_deref().filter(|p| exists(p)) {
        if let Ok(dirs) = fsx::read_dir_names(mp) {
            for d in dirs {
                match std::fs::metadata(np::join2(mp, &d)) {
                    Ok(m) if m.is_dir() => {
                        existing_ue4ss.insert(d.to_lowercase());
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
    }

    let mut results = Vec::new();
    for fp in file_paths {
        let file_name = np::basename(fp);
        match preview_one(core, fp) {
            Ok((kind, mut mods, total_files)) => {
                for m in &mut mods {
                    if (m.mod_type == "PAK" && pak_dir_files.iter().any(|f| is_pak_form_of_mod(f, &m.name)))
                        || (m.mod_type == "UE4SS" && existing_ue4ss.contains(&m.name.to_lowercase()))
                    {
                        m.existing = Some(true);
                    }
                }
                results.push(PreviewResult { file_path: fp.clone(), file_name, kind, mods, total_files, error: None });
            }
            Err(e) => {
                core.log.error(&format!("Preview failed for {fp}: {}", e.message));
                results.push(PreviewResult {
                    file_path: fp.clone(),
                    file_name,
                    kind: "unknown".into(),
                    mods: Vec::new(),
                    total_files: 0,
                    error: Some(e.message),
                });
            }
        }
    }
    Ok(results)
}

fn preview_one(core: &Core, fp: &str) -> Result<(String, Vec<PreviewMod>, usize)> {
    if np::extname(fp).to_lowercase() == ".pak" {
        let name = pak_mod_name(&np::basename(fp));
        let files = crate::mods_install::pak_parts(fp).len();
        return Ok(("pak-only".into(), vec![PreviewMod { name, mod_type: "PAK".into(), existing: None }], files));
    }
    // The extension is advisory (Nexus CDN downloads are named .zip whatever
    // they hold): sniff the format like the install does.
    let analysis = match archive::detect_archive_format(fp) {
        ArchiveFormat::Zip => archive::extract_zip(fp, None)?,
        ArchiveFormat::Rar => archive::extract_rar(fp, None)?,
        ArchiveFormat::SevenZ => archive::extract_7z(core, fp, None)?,
        ArchiveFormat::Unknown => {
            return Err(Error::msg(format!("{} is not a valid zip/rar/7z archive", np::basename(fp))));
        }
    };
    if !analysis.installable() {
        return Err(Error::msg(crate::mods_install::ARCHIVE_NO_MOD));
    }
    let mods = analysis
        .mods
        .iter()
        .map(|m| PreviewMod { name: m.name.clone(), mod_type: m.mod_type.as_str().to_string(), existing: None })
        .collect();
    let total = analysis.entry_names.as_deref().unwrap_or_default().iter().filter(|n| !n.ends_with('/')).count();
    Ok((analysis.kind.as_str().to_string(), mods, total))
}

#[cfg(test)]
#[path = "mods_tests.rs"]
mod tests;
