//! ipc/mods-order.ts — PAK load order. HumanitZ mounts paks in
//! case-insensitive alphabetical order and the later mount wins, so HZMM
//! makes a pak win a conflict by renaming it with an escalating `z<N>_`
//! prefix — and then has to move every store keyed by the filename along.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::fsx;
use crate::node_path as np;
use crate::steam::js_cmp;
use regex::Regex;
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::path::Path;
use std::sync::LazyLock;

/// The prefixes HZMM writes (z1_ .. z99_, zz1_ ...) and the old full-reorder
/// form (three digits, 010_) files may still carry.
pub static ORDER_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(z+[0-9]{1,2}|[0-9]{3})_").unwrap());

pub fn strip_order_prefix(name: &str) -> String {
    ORDER_PREFIX_RE.replace(name, "").into_owned()
}

/// Whether an on-disk filename is a form of `mod_name`'s pak: enabled or
/// .disabled, `_P` or plain, .pak/.ucas/.utoc, with or without a load-order
/// prefix on the FILENAME. Case-insensitive.
pub fn is_pak_form_of_mod(filename: &str, mod_name: &str) -> bool {
    if mod_name.is_empty() {
        return false;
    }
    let lower = filename.to_lowercase();
    let enabled_form = lower.strip_suffix(".disabled").unwrap_or(&lower);
    let name = mod_name.to_lowercase();
    let is_candidate = |f: &str| {
        [format!("{name}_p"), name.clone()]
            .iter()
            .any(|body| ["pak", "ucas", "utoc"].iter().any(|ext| f == format!("{body}.{ext}")))
    };
    is_candidate(enabled_form) || is_candidate(&strip_order_prefix(enabled_form))
}

/// The file name (without `.disabled`) the pak of `mod_name` has on disk,
/// whatever load-order prefix the player's choice gave it. Of several forms
/// the one that is on, and of those the last one the game mounts.
pub fn pak_filename_on_disk(paks_paths: &[String], mod_name: &str) -> Option<String> {
    let mut forms: Vec<(bool, String)> = Vec::new();
    for dir in paks_paths {
        for f in fsx::read_dir_names(dir).unwrap_or_default() {
            let on = strip_disabled_ci(&f);
            if on.to_lowercase().ends_with(".pak") && is_pak_form_of_mod(&f, mod_name) {
                forms.push((on.len() == f.len(), on.to_string()));
            }
        }
    }
    forms.into_iter().max_by(|a, b| a.0.cmp(&b.0).then_with(|| js_cmp(&a.1.to_lowercase(), &b.1.to_lowercase()))).map(|(_, f)| f)
}

/// A pak's mount-order key: its enabled-form path under Content/Paks ('' =
/// root), lowercased, '/' separated.
pub fn pak_load_key(dir: &str, filename: &str) -> String {
    let name = strip_disabled_ci(filename);
    let joined = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
    joined.replace('\\', "/").to_lowercase()
}

fn strip_disabled_ci(name: &str) -> &str {
    if name.len() >= 9 && name.is_char_boundary(name.len() - 9) && name[name.len() - 9..].eq_ignore_ascii_case(".disabled") {
        &name[..name.len() - 9]
    } else {
        name
    }
}

/// A filename for `filename` in `dir` whose load key sorts after every key in
/// `rival_keys`: itself when it already wins, else the first z<N>_ prefix
/// that does. None when nothing within the escalation cap can win.
pub fn pick_winning_name_at(filename: &str, dir: &str, rival_keys: &[String]) -> Option<String> {
    let core = strip_order_prefix(filename);
    let own = pak_load_key(dir, filename);
    let rivals: Vec<String> =
        rival_keys.iter().filter(|k| !k.is_empty()).map(|k| k.to_lowercase()).filter(|k| *k != own).collect();
    let beats_all = |name: &str| {
        let key = pak_load_key(dir, name);
        rivals.iter().all(|r| js_cmp(&key, r) == Ordering::Greater)
    };
    if beats_all(filename) {
        return Some(filename.to_string());
    }
    for zs in 1..=4 {
        for n in 1..=99 {
            let candidate = format!("{}{n}_{core}", "z".repeat(zs));
            if beats_all(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Same-folder form; fails when no prefix within the cap can win.
pub fn pick_winning_name(filename: &str, competitors: &[String]) -> Result<String> {
    let keys: Vec<String> = competitors.iter().map(|c| pak_load_key("", c)).collect();
    pick_winning_name_at(filename, "", &keys).ok_or_else(|| Error::msg("Could not compute a winning load-order name"))
}

// --- Store migrations: stored value in, migrated value out ---------------

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn migrate_name(v: &Value, old: &str, new: &str) -> Value {
    match v.as_str() {
        Some(s) if s == old => Value::String(new.to_string()),
        Some(s) if s == format!("{old}.disabled") => Value::String(format!("{new}.disabled")),
        _ => v.clone(),
    }
}

/// Profiles store full filenames in enabledModFilenames and nexusSources[].filename.
pub fn migrate_profiles(profiles: &Value, old: &str, new: &str) -> Value {
    let Some(list) = profiles.as_array() else {
        return profiles.clone();
    };
    Value::Array(
        list.iter()
            .map(|p| {
                let Some(obj) = p.as_object() else {
                    return p.clone();
                };
                let Some(names) = obj.get("enabledModFilenames").and_then(Value::as_array) else {
                    return p.clone();
                };
                let mut out = obj.clone();
                out.insert(
                    "enabledModFilenames".into(),
                    Value::Array(names.iter().map(|n| migrate_name(n, old, new)).collect()),
                );
                if let Some(sources) = obj.get("nexusSources").and_then(Value::as_array) {
                    let migrated = sources
                        .iter()
                        .map(|s| match s.as_object() {
                            Some(src) => {
                                let current = src.get("filename").cloned().unwrap_or(Value::Null);
                                let filename = migrate_name(&current, old, new);
                                if filename == current {
                                    s.clone()
                                } else {
                                    let mut src = src.clone();
                                    src.insert("filename".into(), filename);
                                    Value::Object(src)
                                }
                            }
                            None => s.clone(),
                        })
                        .collect();
                    out.insert("nexusSources".into(), Value::Array(migrated));
                }
                Value::Object(out)
            })
            .collect(),
    )
}

/// Mods a vanilla launch (HZMM 1.x) disabled are restored by filename.
pub fn migrate_vanilla_restore(pending: &Value, old: &str, new: &str) -> Value {
    let Some(entries) = pending.as_object().and_then(|o| o.get("entries")).and_then(Value::as_array) else {
        return pending.clone();
    };
    let mut changed = false;
    let migrated: Vec<Value> = entries
        .iter()
        .map(|e| {
            let is_it = e.get("type").and_then(Value::as_str) == Some("PAK")
                && e.get("filename").and_then(Value::as_str) == Some(old);
            if !truthy(e) || !is_it {
                return e.clone();
            }
            changed = true;
            let mut o = e.as_object().cloned().unwrap_or_default();
            o.insert("filename".into(), Value::String(new.into()));
            Value::Object(o)
        })
        .collect();
    if !changed {
        return pending.clone();
    }
    let mut out = pending.as_object().cloned().unwrap_or_default();
    out.insert("entries".into(), Value::Array(migrated));
    Value::Object(out)
}

static PAK_FAMILY_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|ucas|utoc)(\.disabled)?$").unwrap());
static P_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_P$").unwrap());

/// Receipts key PAK localMods by the base name (extension, `_P`, `.disabled` off).
pub fn pak_base_name(filename: &str) -> String {
    let s = PAK_FAMILY_EXT.replace(filename, "");
    P_SUFFIX.replace(&s, "").into_owned()
}

pub fn migrate_receipts(receipts: &Value, old: &str, new: &str) -> Value {
    let Some(list) = receipts.as_array() else {
        return receipts.clone();
    };
    let old_base = pak_base_name(old);
    let new_base = pak_base_name(new);
    if old_base.is_empty() || old_base == new_base {
        return receipts.clone();
    }
    Value::Array(
        list.iter()
            .map(|r| {
                let Some(local) = r.get("localMods").and_then(Value::as_array) else {
                    return r.clone();
                };
                let migrated = local
                    .iter()
                    .map(|lm| {
                        let hit = lm.get("modType").and_then(Value::as_str) == Some("PAK")
                            && lm.get("name").and_then(Value::as_str) == Some(old_base.as_str());
                        if hit {
                            let mut o = lm.as_object().cloned().unwrap_or_default();
                            o.insert("name".into(), Value::String(new_base.clone()));
                            Value::Object(o)
                        } else {
                            lm.clone()
                        }
                    })
                    .collect();
                let mut o = r.as_object().cloned().unwrap_or_default();
                o.insert("localMods".into(), Value::Array(migrated));
                Value::Object(o)
            })
            .collect(),
    )
}

/// Custom names are keyed by the mod id (= filename minus `.disabled`).
pub fn migrate_custom_names(names: &Value, old: &str, new: &str) -> Value {
    let Some(obj) = names.as_object() else {
        return names.clone();
    };
    let old_key = strip_disabled_ci(old);
    let Some(value) = obj.get(old_key).cloned() else {
        return names.clone();
    };
    let mut out: Map<String, Value> = obj.clone();
    out.insert(strip_disabled_ci(new).to_string(), value);
    out.shift_remove(old_key);
    Value::Object(out)
}

const IOSTORE_EXTS: [&str; 2] = [".ucas", ".utoc"];

fn strip_pak_ci(name: &str) -> &str {
    if name.len() >= 4 && name.is_char_boundary(name.len() - 4) && name[name.len() - 4..].eq_ignore_ascii_case(".pak") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

/// Rewrite hybrid link files that name the pak (and its .ucas/.utoc).
pub fn migrate_hybrid_links(core: &Core, mods_path: &str, old: &str, new: &str) {
    let old_base = strip_disabled_ci(old);
    let new_base = strip_disabled_ci(new);
    let mut renames: Vec<(String, String)> = vec![(old_base.to_string(), new_base.to_string())];
    let old_stem = strip_pak_ci(old_base);
    let new_stem = strip_pak_ci(new_base);
    if old_stem != old_base && new_stem != new_base {
        for ext in IOSTORE_EXTS {
            renames.push((format!("{old_stem}{ext}"), format!("{new_stem}{ext}")));
        }
    }
    let Ok(dirs) = fsx::read_dir_names(mods_path) else {
        return;
    };
    for dir in dirs {
        let link = crate::pjoin!(mods_path, dir, "_hzmm_link.json");
        let r = (|| -> Result<()> {
            if !Path::new(&link).exists() {
                return Ok(());
            }
            let data = fsx::read_json(&link)?;
            if data.is_null() {
                return Err(Error::msg("Cannot read properties of null (reading 'pakFiles')"));
            }
            let pak_files: Vec<Value> = data.get("pakFiles").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut changed = false;
            let migrated: Vec<Value> = pak_files
                .iter()
                .map(|p| {
                    let s = match p {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    match renames.iter().find(|(from, _)| from == strip_disabled_ci(&s)) {
                        Some((_, to)) => {
                            changed = true;
                            Value::String(to.clone())
                        }
                        None => p.clone(),
                    }
                })
                .collect();
            if changed {
                let mut out = data.as_object().cloned().unwrap_or_default();
                out.insert("pakFiles".into(), Value::Array(migrated));
                fsx::atomic_write(&link, fsx::json_string(&Value::Object(out), 0).as_bytes())?;
            }
            Ok(())
        })();
        if let Err(e) = r {
            core.log.warn(&format!("Load order: hybrid link migration failed for {dir}: {}", e.message));
        }
    }
}

pub struct PakLocations<'a> {
    pub paks_paths: &'a [String],
    pub ue4ss_mods_path: Option<&'a str>,
}

fn iostore_sibling_moves(dir: &str, old: &str, new: &str) -> Vec<(String, String)> {
    let old_stem = strip_pak_ci(old);
    let new_stem = strip_pak_ci(new);
    if old_stem == old || new_stem == new {
        return Vec::new();
    }
    let mut moves = Vec::new();
    for ext in IOSTORE_EXTS {
        for suffix in ["", ".disabled"] {
            let from = np::join2(dir, &format!("{old_stem}{ext}{suffix}"));
            if Path::new(&from).exists() {
                moves.push((from, np::join2(dir, &format!("{new_stem}{ext}{suffix}"))));
            }
        }
    }
    moves
}

/// Rename a pak (and its IoStore containers) on disk and migrate every
/// filename-keyed store. ENABLED-form names; the `.disabled` twin is handled.
/// Fails after the rename when the moved stores could not be saved. Callers
/// hold the mod write lock.
pub fn rename_pak_everywhere(core: &Core, loc: &PakLocations, old: &str, new: &str) -> Result<bool> {
    if old == new {
        return Ok(false);
    }
    let mut renamed = false;
    for pp in loc.paks_paths {
        let from_enabled = np::join2(pp, old);
        let from_disabled = format!("{from_enabled}.disabled");
        let from = if Path::new(&from_enabled).exists() {
            from_enabled.clone()
        } else if Path::new(&from_disabled).exists() {
            from_disabled.clone()
        } else {
            continue;
        };
        let was_disabled = from == from_disabled;
        let to = np::join2(pp, &if was_disabled { format!("{new}.disabled") } else { new.to_string() });
        if Path::new(&np::join2(pp, new)).exists() || Path::new(&np::join2(pp, &format!("{new}.disabled"))).exists() {
            return Err(Error::msg(format!("Target name already exists: {new}")));
        }
        let mut moves = vec![(from, to)];
        moves.extend(iostore_sibling_moves(pp, old, new));
        for (_, to) in moves.iter().skip(1) {
            if Path::new(to).exists() {
                return Err(Error::msg(format!("Target name already exists: {}", np::basename(to))));
            }
        }
        let mut done: Vec<&(String, String)> = Vec::new();
        for m in &moves {
            if let Err(e) = fsx::rename(&m.0, &m.1) {
                for d in done.iter().rev() {
                    if let Err(undo) = fsx::rename(&d.1, &d.0) {
                        core.log.warn(&format!(
                            "Load order: could not undo {} → {}: {}",
                            np::basename(&d.0),
                            np::basename(&d.1),
                            Error::from(undo).message
                        ));
                    }
                }
                return Err(e.into());
            }
            done.push(m);
        }
        renamed = true;
        break;
    }
    if !renamed {
        return Err(Error::msg(format!("PAK file not found: {old}")));
    }
    migrate_pak_filename_stores(core, loc.ue4ss_mods_path, old, new)?;
    core.log.info(&format!("Load order: renamed {old} → {new}"));
    Ok(true)
}

/// Point one store at the new filename; a store that doesn't name the pak is
/// not written. The store is read, changed and written under the config
/// store's lock, so a write from another thread (a custom name saved from the
/// Library) can't land in between and be lost. Ok(true) when it was saved.
fn migrate_key(core: &Core, key: &str, default: Value, f: impl Fn(&Value) -> Value) -> Result<bool> {
    let current = core.config.get_raw(key).unwrap_or_else(|| default.clone());
    if f(&current) == current {
        return Ok(false);
    }
    core.config.update(key, |stored| {
        let current = stored.cloned().unwrap_or(default);
        let migrated = f(&current);
        // Changed meanwhile so that it no longer names the pak: kept as it is.
        (if migrated == current { stored.cloned() } else { Some(migrated) }, ())
    })?;
    Ok(true)
}

/// Point every filename-keyed store from one pak filename to another. Every
/// store and link file is moved even when a save fails; the error comes back
/// when the moved stores did not reach config.json (each save writes the
/// whole file, so a later save that works carries an earlier failed one).
pub fn migrate_pak_filename_stores(core: &Core, mods_path: Option<&str>, old: &str, new: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let mut unsaved: Option<Error> = None;
    let mut note = |saved: Result<bool>| match saved {
        Ok(true) => unsaved = None,
        Ok(false) => {}
        Err(e) => {
            if unsaved.is_none() {
                unsaved = Some(e);
            }
        }
    };
    note(migrate_key(core, "profiles", Value::Array(vec![]), |v| migrate_profiles(v, old, new)));
    note(migrate_key(core, "vanillaLaunchRestore", Value::Null, |v| migrate_vanilla_restore(v, old, new)));
    note(migrate_key(core, "nexusInstalledMods", Value::Array(vec![]), |v| migrate_receipts(v, old, new)));
    note(migrate_key(core, "modCustomNames", Value::Object(Map::new()), |v| migrate_custom_names(v, old, new)));
    if let Some(mp) = mods_path {
        migrate_hybrid_links(core, mp, old, new);
    }
    unsaved.map_or(Ok(()), Err)
}

/// The same for a UE4SS mod whose folder has another name now: its places in
/// profiles and its custom name (the other stores name paks).
pub fn migrate_folder_stores(core: &Core, old: &str, new: &str) -> Result<()> {
    let profiles = migrate_key(core, "profiles", Value::Array(vec![]), |v| migrate_profiles(v, old, new));
    let names = migrate_key(core, "modCustomNames", Value::Object(Map::new()), |v| migrate_custom_names(v, old, new));
    // The second save wrote the whole file.
    names.and_then(|saved| if saved { Ok(()) } else { profiles.map(|_| ()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::fsx::fault::{self, Op};
    use serde_json::json;
    use std::cell::Cell;
    use std::fs;

    #[test]
    fn prefixes_and_forms() {
        assert_eq!(strip_order_prefix("z1_Cool_P.pak"), "Cool_P.pak");
        assert_eq!(strip_order_prefix("ZZ12_Cool_P.pak"), "Cool_P.pak");
        assert_eq!(strip_order_prefix("010_Cool_P.pak"), "Cool_P.pak");
        assert_eq!(strip_order_prefix("z123_Cool.pak"), "z123_Cool.pak");
        assert!(is_pak_form_of_mod("z1_Cool_P.pak.disabled", "Cool"));
        assert!(is_pak_form_of_mod("COOL.utoc", "cool"));
        assert!(!is_pak_form_of_mod("Cool_P.pak", "z1_Cool"));
        assert!(!is_pak_form_of_mod("X.pak", "X_p"));
        assert!(is_pak_form_of_mod("X_P_P.pak", "X_P"));
    }

    #[test]
    fn winning_names() {
        assert_eq!(pick_winning_name("Cool_P.pak", &["Alpha_P.pak".into()]).unwrap(), "Cool_P.pak");
        assert_eq!(pick_winning_name("Alpha_P.pak", &["Beta_P.pak".into()]).unwrap(), "z1_Alpha_P.pak");
        assert_eq!(pick_winning_name("Cool_P.pak", &["Zeta_P.pak".into()]).unwrap(), "zz1_Cool_P.pak");
        assert_eq!(pick_winning_name("z1_Cool_P.pak", &["zebra.pak".into()]).unwrap(), "zz1_Cool_P.pak");
        assert_eq!(
            pick_winning_name_at("Cool_P.pak", "~mods", &["~mods/zeta_p.pak".into(), "mods/zzz.pak".into()]).unwrap(),
            "zz1_Cool_P.pak"
        );
        assert_eq!(pick_winning_name_at("Cool_P.pak", "", &["~mods/a.pak".into()]), None);
    }

    #[test]
    fn store_migrations() {
        let profiles = json!([
            { "id": "p", "name": "P", "enabledModFilenames": ["A_P.pak", "A_P.pak.disabled", "B"], "nexusSources": [{ "filename": "A_P.pak", "modId": 1 }, 5] },
            null
        ]);
        assert_eq!(
            migrate_profiles(&profiles, "A_P.pak", "z1_A_P.pak"),
            json!([
                { "id": "p", "name": "P", "enabledModFilenames": ["z1_A_P.pak", "z1_A_P.pak.disabled", "B"], "nexusSources": [{ "filename": "z1_A_P.pak", "modId": 1 }, 5] },
                null
            ])
        );
        let receipts = json!([{ "modId": 1, "localMods": [{ "modType": "PAK", "name": "A" }, { "modType": "UE4SS", "name": "A" }] }]);
        assert_eq!(
            migrate_receipts(&receipts, "A_P.pak", "z1_A_P.pak"),
            json!([{ "modId": 1, "localMods": [{ "modType": "PAK", "name": "z1_A" }, { "modType": "UE4SS", "name": "A" }] }])
        );
        assert_eq!(
            migrate_custom_names(&json!({ "A_P.pak": "Mine", "x": "y" }), "A_P.pak.disabled", "z1_A_P.pak"),
            json!({ "x": "y", "z1_A_P.pak": "Mine" })
        );
        let pending = json!({ "entries": [{ "type": "PAK", "filename": "A_P.pak" }, { "type": "UE4SS", "filename": "A_P.pak" }] });
        assert_eq!(
            migrate_vanilla_restore(&pending, "A_P.pak", "B.pak"),
            json!({ "entries": [{ "type": "PAK", "filename": "B.pak" }, { "type": "UE4SS", "filename": "A_P.pak" }] })
        );
    }

    #[test]
    fn renames_pak_family_and_stores() {
        let t = test_core();
        let paks = crate::pjoin!(t.root_str(), "Paks");
        let mods = crate::pjoin!(t.root_str(), "Mods");
        fs::create_dir_all(&paks).unwrap();
        fs::create_dir_all(crate::pjoin!(mods, "Cool")).unwrap();
        fs::write(np::join2(&paks, "Cool_P.pak.disabled"), "p").unwrap();
        fs::write(np::join2(&paks, "Cool_P.ucas"), "u").unwrap();
        fs::write(np::join2(&paks, "Cool_P.utoc.disabled"), "t").unwrap();
        fs::write(crate::pjoin!(mods, "Cool", "_hzmm_link.json"), r#"{"pakFiles":["Cool_P.pak","Cool_P.ucas.disabled","Other.pak"],"v":1}"#).unwrap();
        t.config.set("modCustomNames", json!({ "Cool_P.pak": "My Cool" })).unwrap();
        let paths = vec![paks.clone()];
        let loc = PakLocations { paks_paths: &paths, ue4ss_mods_path: Some(&mods) };
        assert!(rename_pak_everywhere(&t, &loc, "Cool_P.pak", "z1_Cool_P.pak").unwrap());
        for f in ["z1_Cool_P.pak.disabled", "z1_Cool_P.ucas", "z1_Cool_P.utoc.disabled"] {
            assert!(Path::new(&np::join2(&paks, f)).exists(), "{f}");
        }
        assert_eq!(
            fs::read_to_string(crate::pjoin!(mods, "Cool", "_hzmm_link.json")).unwrap(),
            r#"{"pakFiles":["z1_Cool_P.pak","z1_Cool_P.ucas","Other.pak"],"v":1}"#
        );
        assert_eq!(t.config.get("modCustomNames"), json!({ "z1_Cool_P.pak": "My Cool" }));
        assert_eq!(rename_pak_everywhere(&t, &loc, "Gone.pak", "x.pak").unwrap_err().message, "PAK file not found: Gone.pak");
    }

    /// config.json can't be written (a full disk) for the next `count` saves.
    fn fail_config_saves(count: u32) -> fault::Guard {
        let left = Cell::new(count);
        fault::set(move |op, _from, to| {
            if op == Op::Rename && to.is_some_and(|p| np::basename(p) == "config.json") && left.get() > 0 {
                left.set(left.get() - 1);
                fault::os(112)
            } else {
                None
            }
        })
    }

    #[test]
    fn a_failed_save_is_reported_unless_a_later_save_writes_it() {
        let t = test_core();
        t.config.set("profiles", json!([{ "id": "p", "enabledModFilenames": ["A_P.pak"] }])).unwrap();
        t.config.set("modCustomNames", json!({ "A_P.pak": "Mine" })).unwrap();
        // The profiles' save fails, the custom names' one writes both.
        {
            let _g = fail_config_saves(1);
            migrate_pak_filename_stores(&t, None, "A_P.pak", "z1_A_P.pak").unwrap();
        }
        t.config.reload();
        assert_eq!(t.config.get("profiles")[0]["enabledModFilenames"], json!(["z1_A_P.pak"]));
        assert_eq!(t.config.get("modCustomNames"), json!({ "z1_A_P.pak": "Mine" }));

        // The last save fails: reported; every store moved in memory all the same.
        {
            let _g = fail_config_saves(u32::MAX);
            let err = migrate_pak_filename_stores(&t, None, "z1_A_P.pak", "zz1_A_P.pak").unwrap_err();
            assert!(err.is_code("ENOSPC"), "{}", err.message);
        }
        assert_eq!(t.config.get("profiles")[0]["enabledModFilenames"], json!(["zz1_A_P.pak"]));
        assert_eq!(t.config.get("modCustomNames"), json!({ "zz1_A_P.pak": "Mine" }));
        t.config.reload();
        assert_eq!(t.config.get("modCustomNames"), json!({ "z1_A_P.pak": "Mine" }));

        // Nothing names the pak: nothing to save, nothing fails.
        let _g = fail_config_saves(u32::MAX);
        migrate_pak_filename_stores(&t, None, "Other_P.pak", "z1_Other_P.pak").unwrap();
    }

    #[test]
    fn a_null_link_file_is_reported_and_left_alone() {
        let t = test_core();
        let mods = crate::pjoin!(t.root_str(), "Mods");
        fs::create_dir_all(crate::pjoin!(mods, "Odd")).unwrap();
        fs::write(crate::pjoin!(mods, "Odd", "_hzmm_link.json"), "null").unwrap();
        migrate_hybrid_links(&t, &mods, "A_P.pak", "z1_A_P.pak");
        assert_eq!(fs::read_to_string(crate::pjoin!(mods, "Odd", "_hzmm_link.json")).unwrap(), "null");
        let log = crate::test_util::log_text(&t);
        let warned = "Load order: hybrid link migration failed for Odd: Cannot read properties of null (reading 'pakFiles')";
        assert!(log.contains(warned), "{log}");
    }
}
