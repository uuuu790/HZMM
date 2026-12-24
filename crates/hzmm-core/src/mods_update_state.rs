//! ipc/mods-update-state.ts — what a Nexus update's reinstall would wipe and
//! the player set: on/off (a PAK's `.disabled` form, a UE4SS mod's
//! enabled.txt / registry line) and edited UE4SS config files. The update
//! flow captures it BEFORE the old files are rotated away and re-applies it
//! AFTER the new version lands. A PAK the new version ships under a new name
//! is re-pointed first (mods_renamed_update); any other entry whose name
//! changed finds nothing and is skipped.

use crate::constants::CONFIG_EXTENSIONS;
use crate::error::Error;
use crate::fsx;
use crate::logger::Logger;
use crate::mods_config::{resolve_mod_config_path, scan_config_dir, SNAPSHOT_EXCLUDE_FILES};
use crate::mods_order::{strip_order_prefix, PakLocations};
use crate::mods_registry::{is_ue4ss_mod_enabled, set_ue4ss_mod_enabled};
use crate::node_path as np;
use crate::path_safety::assert_safe_segment;
use crate::types::{LocalModRef, ModType, RestoreSummary};
use indexmap::IndexMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

/// A settings file as it was: its bytes, in whatever encoding, and when it
/// last changed — how the installer tells the player's files from the ones
/// that came with an install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedConfig {
    pub content: Vec<u8>,
    pub modified: Option<SystemTime>,
}

/// Settings files by '/'-separated path in the mod's folder.
pub type SavedConfigs = IndexMap<String, SavedConfig>;

/// One mod's state before an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModStateEntry {
    Pak {
        name: String,
        /// The receipt name without a load-order prefix (z1_…): a reinstall
        /// lands the archive's own name, so the restore needs both. Empty when
        /// unknown.
        core_name: String,
        enabled: bool,
    },
    Ue4ss {
        name: String,
        enabled: bool,
        configs: SavedConfigs,
    },
}

struct FoundPak {
    dir: String,
    /// Its name as it is written on disk, without `.disabled`.
    base: String,
    enabled: bool,
}

/// A receipt PAK on disk: `{name}_P.pak` then `{name}.pak`, in each folder,
/// enabled or `.disabled` (the candidates the install rotation uses).
fn find_pak_on_disk(paks_paths: &[String], name: &str) -> Option<FoundPak> {
    let listed: Vec<(&String, Vec<String>)> =
        paks_paths.iter().map(|dir| (dir, fsx::read_dir_names(dir).unwrap_or_default())).collect();
    for base in [format!("{name}_P.pak"), format!("{name}.pak")] {
        let (on, off) = (base.to_lowercase(), format!("{base}.disabled").to_lowercase());
        for (dir, files) in &listed {
            if let Some(f) = files.iter().find(|f| f.to_lowercase() == on) {
                return Some(FoundPak { dir: dir.to_string(), base: f.clone(), enabled: true });
            }
            if let Some(f) = files.iter().find(|f| f.to_lowercase() == off) {
                let base = f[..f.len() - ".disabled".len()].to_string();
                return Some(FoundPak { dir: dir.to_string(), base, enabled: false });
            }
        }
    }
    None
}

/// The settings files of the mod in `mod_dir` that `wanted` picks: the
/// profile snapshot's set (settings extensions; .lua/.txt only with "config"
/// in the name), minus the files the NEW version owns: enabled.txt (the
/// `enabled` flag), _hzmm_link.json, hzmm.config.json, modmanifest.json.
pub fn read_configs(log: &Logger, mod_dir: &str, wanted: &dyn Fn(&fs::Metadata) -> bool) -> SavedConfigs {
    let mut configs = SavedConfigs::new();
    let mut collect = |rel: &str, full: &str, meta: &fs::Metadata| {
        if !wanted(meta) {
            return;
        }
        if let Ok(content) = fs::read(full) {
            configs.insert(rel.to_string(), SavedConfig { content, modified: meta.modified().ok() });
        }
    };
    if let Err(e) = scan_config_dir(mod_dir, "", CONFIG_EXTENSIONS, SNAPSHOT_EXCLUDE_FILES, &mut collect) {
        log.warn(format!("captureModState: config scan failed for {}: {}", np::basename(mod_dir), e.message));
    }
    configs
}

/// Put one settings file back to `path`, whole and with the time it had.
pub fn write_config(path: &str, config: &SavedConfig) -> crate::Result<()> {
    fsx::mkdir_p(&np::dirname(path))?;
    let tmp = format!("{path}.tmp");
    fsx::write_synced(&tmp, &config.content)?;
    if let Some(at) = config.modified {
        let _ = filetime::set_file_mtime(&tmp, filetime::FileTime::from_system_time(at));
    }
    fsx::rename(&tmp, path)?;
    Ok(())
}

/// The state of a receipt's local mods — only those found on disk.
pub fn capture_mod_state(log: &Logger, locs: &PakLocations, local_mods: &[LocalModRef]) -> Vec<ModStateEntry> {
    let mut state = Vec::new();
    for lm in local_mods {
        // Receipt names are stored data: flat segments only before they touch paths.
        if lm.name.is_empty() || assert_safe_segment("modName", &lm.name).is_err() {
            continue;
        }
        match lm.mod_type {
            ModType::Pak => {
                if let Some(found) = find_pak_on_disk(locs.paks_paths, &lm.name) {
                    state.push(ModStateEntry::Pak {
                        name: lm.name.clone(),
                        core_name: strip_order_prefix(&lm.name),
                        enabled: found.enabled,
                    });
                }
            }
            ModType::Ue4ss => {
                let Some(ue4ss) = locs.ue4ss_mods_path else {
                    continue;
                };
                let mod_dir = np::join2(ue4ss, &lm.name);
                if !fs::metadata(&mod_dir).is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                state.push(ModStateEntry::Ue4ss {
                    name: lm.name.clone(),
                    // As UE4SS sees it: by the marker, or by the registry alone.
                    enabled: is_ue4ss_mod_enabled(ue4ss, &lm.name, None),
                    configs: read_configs(log, &mod_dir, &|_| true),
                });
            }
        }
    }
    state
}

/// Renames a pak by file name everywhere (renamePakEverywhere bound to the
/// real folders), moving its filename-keyed stores along.
pub type RenamePak<'a> = &'a dyn Fn(&str, &str) -> crate::Result<()>;

/// Put a captured state back after the new version landed. On/off is enforced
/// both ways (a reinstalled PAK always lands on; a UE4SS mod lands registered
/// `: 1` with whatever enabled.txt its archive had). Configs are written back
/// through the same traversal-safe resolution as a profile restore. Each
/// entry on its own: one locked file must not stop the rest.
pub fn restore_mod_state(
    log: &Logger,
    locs: &PakLocations,
    state: &[ModStateEntry],
    rename_pak: Option<RenamePak>,
) -> RestoreSummary {
    let mut summary = RestoreSummary::default();
    for entry in state {
        match entry {
            ModStateEntry::Pak { name, core_name, enabled } => {
                if name.is_empty() || assert_safe_segment("modName", name).is_err() {
                    continue;
                }
                // A load-order prefix the reinstall dropped (the old pak was
                // z1_Cool, the archive landed plain Cool): rename it back.
                if let Some(rename) = rename_pak {
                    if !core_name.is_empty() && core_name != name && find_pak_on_disk(locs.paks_paths, name).is_none() {
                        if let Some(landed) = find_pak_on_disk(locs.paks_paths, core_name) {
                            let prefix = name.strip_suffix(core_name.as_str()).unwrap_or_default();
                            let to = format!("{prefix}{}", landed.base);
                            match rename(&landed.base, &to) {
                                Ok(()) => summary.order_restored += 1,
                                Err(e) => log.warn(format!("restoreModState: load-order rename failed for {name}: {}", e.message)),
                            }
                        }
                    }
                }
                let Some(found) = find_pak_on_disk(locs.paks_paths, name) else {
                    continue;
                };
                if found.enabled == *enabled {
                    continue;
                }
                let enabled_path = np::join2(&found.dir, &found.base);
                let disabled_path = format!("{enabled_path}.disabled");
                let r = if *enabled {
                    fsx::rename(&disabled_path, &enabled_path)
                } else {
                    fsx::rename(&enabled_path, &disabled_path)
                };
                match r {
                    Ok(()) => summary.enabled_restored += 1,
                    Err(e) => log.warn(format!("restoreModState: PAK toggle failed for {name}: {}", Error::from(e).message)),
                }
            }
            ModStateEntry::Ue4ss { name, enabled, configs } => {
                if name.is_empty() || assert_safe_segment("modName", name).is_err() {
                    continue;
                }
                let Some(ue4ss) = locs.ue4ss_mods_path else {
                    continue;
                };
                if !Path::new(&np::join2(ue4ss, name)).exists() {
                    continue;
                }
                for (rel, content) in configs {
                    let resolved = match resolve_mod_config_path(ue4ss, name, rel) {
                        Ok(p) => p,
                        Err(e) => {
                            log.warn(format!("restoreModState: skipping unsafe config path {name}/{rel}: {}", e.message));
                            continue;
                        }
                    };
                    match write_config(&resolved, content) {
                        Ok(()) => summary.configs_restored += 1,
                        Err(e) => log.warn(format!("restoreModState: config write failed for {name}/{rel}: {}", e.message)),
                    }
                }
                // Compared as UE4SS sees it: a mod on through mods.txt alone
                // is still on after the update, not "restored" to off.
                if is_ue4ss_mod_enabled(ue4ss, name, None) != *enabled {
                    match set_ue4ss_mod_enabled(ue4ss, name, *enabled, log) {
                        Ok(()) => summary.enabled_restored += 1,
                        Err(e) => log.warn(format!("restoreModState: enabled-state restore failed for {name}: {}", e.message)),
                    }
                }
            }
        }
    }
    summary
}

#[cfg(test)]
#[path = "mods_update_state_tests.rs"]
mod tests;
