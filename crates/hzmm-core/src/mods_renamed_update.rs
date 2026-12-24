//! ipc/mods-renamed-update.ts — updates whose new version lands under a NEW
//! pak file name. Some authors put the version in the name
//! (`…_1.1X_v1.2.1_P.pak` → `…_1.1Z_v1.3.0_P.pak`); the installer's rotation
//! only replaces forms of the INCOMING name, so the old version would stay
//! mounted beside the new one. For a confirmed update (same Nexus file family,
//! outgoing version archived) the update flow pairs each outgoing pak the new
//! version did not re-land with the pak that replaced it, removes the
//! outgoing files, moves its filename-keyed stores to the new name, and
//! re-points the captured state so the restore applies it to the new pak.
//!
//! The same for a UE4SS mod whose folder has a new name (`BetterTradeUI` →
//! `BetterTradeUIv2`), which 1.x left in place: the game then ran the old
//! script and the new one side by side.

use crate::ctx::Core;
use crate::error::Error;
use crate::fsx;
use crate::mod_versions::rand_hex8;
use crate::mods_order::{
    is_pak_form_of_mod, migrate_folder_stores, migrate_pak_filename_stores, strip_order_prefix, PakLocations, ORDER_PREFIX_RE,
};
use crate::mods_registry::remove_from_ue4ss_mod_registry;
use crate::mods_update_state::ModStateEntry;
use crate::node_path as np;
use crate::path_safety::assert_safe_segment;
use crate::types::{LocalModRef, ModType};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// One outgoing receipt name and the incoming one that replaced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Succession {
    pub from: String,
    pub to: String,
}

/// "1", "12", "v2", "1X", "03B" — a version (or game-build) token.
static VERSION_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^v?[0-9]+[a-z]?$").unwrap());
static TOKEN_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s._-]+").unwrap());
static PAK_OR_DISABLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak(\.disabled)?$").unwrap());
static PAK_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.pak$").unwrap());
static DISABLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.disabled$").unwrap());

/// The name with its version-looking tokens dropped, lowercased:
/// "Foo_1.1X_v1.2.1" and "Foo_1.1Z_v1.3.0" both give "foo". Splits on `_`,
/// `-`, `.` and whitespace; a load-order prefix is ignored.
pub fn version_stem(name: &str) -> String {
    let lower = strip_order_prefix(name).to_lowercase();
    TOKEN_SPLIT.split(&lower).filter(|t| !t.is_empty() && !VERSION_TOKEN.is_match(t)).collect::<Vec<_>>().join("_")
}

/// Which outgoing PAKs the incoming version replaced, and by what (receipt
/// base names on both sides). A pak re-landed under its own name is the
/// rotation's job and never paired. The rest pair one-to-one when exactly one
/// went and one came; otherwise only by an unambiguous version stem, so an
/// extra pak that merely shares the receipt (claim-linked) stays.
pub fn pair_renamed_paks(outgoing: &[LocalModRef], incoming: &[LocalModRef]) -> Vec<Succession> {
    pair_renamed(outgoing, incoming, ModType::Pak, |name| strip_order_prefix(name).to_lowercase())
}

/// The same for the UE4SS mod folders of the two versions.
pub fn pair_renamed_folders(outgoing: &[LocalModRef], incoming: &[LocalModRef]) -> Vec<Succession> {
    pair_renamed(outgoing, incoming, ModType::Ue4ss, |name| name.to_lowercase())
}

/// `key`: what two names of the same mod on disk have in common.
fn pair_renamed(outgoing: &[LocalModRef], incoming: &[LocalModRef], kind: ModType, key: fn(&str) -> String) -> Vec<Succession> {
    let names = |list: &[LocalModRef]| -> Vec<String> {
        list.iter().filter(|lm| lm.mod_type == kind && !lm.name.is_empty()).map(|lm| lm.name.clone()).collect()
    };
    let out_names = names(outgoing);
    let in_names = names(incoming);
    let in_keys: HashSet<String> = in_names.iter().map(|n| key(n)).collect();
    let out_keys: HashSet<String> = out_names.iter().map(|n| key(n)).collect();
    let gone: Vec<&String> = out_names.iter().filter(|n| !in_keys.contains(&key(n))).collect();
    let fresh: Vec<&String> = in_names.iter().filter(|n| !out_keys.contains(&key(n))).collect();
    if gone.is_empty() || fresh.is_empty() {
        return Vec::new();
    }
    if gone.len() == 1 && fresh.len() == 1 {
        return vec![Succession { from: gone[0].clone(), to: fresh[0].clone() }];
    }
    let mut pairs = Vec::new();
    for g in &gone {
        let stem = version_stem(g);
        if stem.is_empty() {
            continue;
        }
        let matches: Vec<&&String> = fresh.iter().filter(|f| version_stem(f) == stem).collect();
        // Both sides must be unique, or it is the player's call.
        if matches.len() != 1 || gone.iter().filter(|o| version_stem(o) == stem).count() != 1 {
            continue;
        }
        pairs.push(Succession { from: (*g).clone(), to: (**matches[0]).clone() });
    }
    pairs
}

/// Retire each paired outgoing pak: delete every form of it on disk, move its
/// filename-keyed stores to the incoming pak's file name, and re-point the
/// matching `prev_state` entry so the restore re-applies the player's on/off
/// and load-order prefix to the new pak. A pair whose new pak is not on disk
/// is skipped — the old version never goes without its replacement in place.
/// How many were retired. The caller holds the mod-write lock.
pub fn retire_renamed_paks(core: &Core, locs: &PakLocations, pairs: &[Succession], prev_state: &mut [ModStateEntry]) -> usize {
    let mut retired = 0;
    for Succession { from, to } in pairs {
        if assert_safe_segment("modName", from).is_err() || assert_safe_segment("modName", to).is_err() {
            continue;
        }
        let mut doomed: Vec<String> = Vec::new();
        let mut old_filename: Option<String> = None;
        let mut new_filename: Option<String> = None;
        for dir in locs.paks_paths {
            let Ok(names) = fsx::read_dir_names(dir) else {
                continue;
            };
            for f in names {
                if is_pak_form_of_mod(&f, from) {
                    doomed.push(np::join2(dir, &f));
                    if old_filename.is_none() && PAK_OR_DISABLED.is_match(&f) {
                        old_filename = Some(DISABLED.replace(&f, "").into_owned());
                    }
                } else if new_filename.is_none() && PAK_ONLY.is_match(&f) && is_pak_form_of_mod(&f, to) {
                    new_filename = Some(f);
                }
            }
        }
        let (Some(old_filename), Some(new_filename)) = (old_filename, new_filename) else {
            continue;
        };
        let mut removed = 0;
        for p in &doomed {
            match fsx::unlink(p) {
                Ok(()) => removed += 1,
                Err(e) => core.log.warn(format!("renamed-update: could not remove {}: {}", np::basename(p), Error::from(e).message)),
            }
        }
        if removed == 0 {
            continue;
        }
        // Moved in memory either way; the update goes on, the log says so.
        if let Err(e) = migrate_pak_filename_stores(core, locs.ue4ss_mods_path, &old_filename, &new_filename) {
            core.log.warn(format!("renamed-update: the settings moved to {new_filename} were not saved: {}", e.message));
        }
        let prefix = ORDER_PREFIX_RE.find(from).map(|m| m.as_str()).unwrap_or("");
        for entry in prev_state.iter_mut() {
            if let ModStateEntry::Pak { name, core_name, .. } = entry {
                if name == from {
                    *name = format!("{prefix}{to}");
                    *core_name = to.clone();
                }
            }
        }
        core.log.info(format!("renamed-update: {old_filename} replaced by {new_filename}"));
        retired += 1;
    }
    retired
}

/// Retire each paired outgoing UE4SS mod folder: the folder and its line in
/// UE4SS's lists of mods go, the custom name, the places in profiles and (via
/// `prev_state`) on/off pass to the incoming one. Its settings don't: of the
/// mods on Nexus that did this none reads the old files under the new name
/// (another place, another format); the kept version has them. A pair whose
/// new folder is not there is skipped, as is a folder something holds open.
/// The ones retired. The caller holds the mod-write lock.
pub fn retire_renamed_folders(
    core: &Core,
    mods_path: &str,
    pairs: &[Succession],
    prev_state: &mut [ModStateEntry],
) -> Vec<LocalModRef> {
    let mut retired = Vec::new();
    let Some(game) = core.game_path() else {
        return retired;
    };
    for Succession { from, to } in pairs {
        if assert_safe_segment("modName", from).is_err() || assert_safe_segment("modName", to).is_err() {
            continue;
        }
        let is_dir = |name: &str| std::fs::metadata(np::join2(mods_path, name)).is_ok_and(|m| m.is_dir());
        if !is_dir(from) || !is_dir(to) {
            continue;
        }
        // Out of the way in one move: deleted where it is, a folder with a
        // dll the game has loaded would lose everything but that dll.
        let out = np::join2(&game, &format!("_hzmm_replaced_{}", rand_hex8()));
        if let Err(e) = fsx::rename(&np::join2(mods_path, from), &out) {
            core.log.warn(format!("renamed-update: could not remove {from}: {}", Error::from(e).message));
            continue;
        }
        if let Err(e) = fsx::rm_rf(&out) {
            core.log.warn(format!("renamed-update: could not remove {out} (it holds the old {from}): {}", Error::from(e).message));
        }
        remove_from_ue4ss_mod_registry(mods_path, from, &core.log);
        if let Err(e) = migrate_folder_stores(core, from, to) {
            core.log.warn(format!("renamed-update: the settings moved to {to} were not saved: {}", e.message));
        }
        for entry in prev_state.iter_mut() {
            if let ModStateEntry::Ue4ss { name, configs, .. } = entry {
                if name == from {
                    *name = to.clone();
                    configs.clear();
                }
            }
        }
        core.log.info(format!("renamed-update: {from} replaced by {to}"));
        retired.push(LocalModRef { name: from.clone(), mod_type: ModType::Ue4ss });
    }
    retired
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::fsx::fault::{self, Op};
    use crate::mods_update_state::restore_mod_state;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn pak(name: &str) -> LocalModRef {
        LocalModRef { name: name.into(), mod_type: ModType::Pak }
    }
    fn succ(from: &str, to: &str) -> Succession {
        Succession { from: from.into(), to: to.into() }
    }

    #[test]
    fn version_stems() {
        assert_eq!(version_stem("bailing_4TierVehicleCamera_1.1X_v1.2.1"), "bailing_4tiervehiclecamera");
        assert_eq!(version_stem("bailing_4TierVehicleCamera_1.1Z_v1.3.0"), "bailing_4tiervehiclecamera");
        assert_eq!(version_stem("Bailing_CharacterCamera_1.1X_V1.1.3"), "bailing_charactercamera");
        assert_eq!(version_stem("z1_Foo_v2"), "foo");
        assert_eq!(version_stem("BetterTrade"), "bettertrade");
    }

    #[test]
    fn pairing() {
        assert_eq!(
            pair_renamed_paks(&[pak("bailing_4TierVehicleCamera_1.1X_v1.2.1")], &[pak("bailing_4TierVehicleCamera_1.1Z_v1.3.0")]),
            vec![succ("bailing_4TierVehicleCamera_1.1X_v1.2.1", "bailing_4TierVehicleCamera_1.1Z_v1.3.0")]
        );
        assert!(pair_renamed_paks(&[pak("Cool")], &[pak("Cool")]).is_empty());
        assert!(pair_renamed_paks(&[pak("z1_Cool")], &[pak("Cool")]).is_empty());
        assert_eq!(pair_renamed_paks(&[pak("Foo_1.0"), pak("FooAddon")], &[pak("Foo_1.1")]), vec![succ("Foo_1.0", "Foo_1.1")]);
        assert!(pair_renamed_paks(&[pak("Alpha_v1"), pak("Beta_v1")], &[pak("Gamma_v2"), pak("Delta_v2")]).is_empty());
        let lua = |n: &str| LocalModRef { name: n.into(), mod_type: ModType::Ue4ss };
        assert!(pair_renamed_paks(&[lua("LuaA")], &[lua("LuaB")]).is_empty());
        assert_eq!(pair_renamed_folders(&[lua("LuaA"), pak("X")], &[lua("LuaB"), pak("Y")]), vec![succ("LuaA", "LuaB")]);
        // The same folder to Windows.
        assert!(pair_renamed_folders(&[lua("CoolLua")], &[lua("coollua")]).is_empty());
        assert!(pair_renamed_folders(&[lua("A"), lua("B")], &[lua("A")]).is_empty());
        assert!(pair_renamed_paks(&[], &[pak("X")]).is_empty());
        assert!(pair_renamed_paks(&[pak("X")], &[]).is_empty());
    }

    struct Env {
        t: crate::ctx::testing::TestCore,
        paks: Vec<String>,
        ue4ss: String,
    }
    impl Env {
        fn new() -> Self {
            let t = test_core();
            let paks = crate::pjoin!(t.root_str(), "Paks", "~mods");
            let ue4ss = np::join2(&t.root_str(), "Mods");
            fs::create_dir_all(&paks).unwrap();
            fs::create_dir_all(&ue4ss).unwrap();
            Env { t, paks: vec![paks], ue4ss }
        }
        fn locs(&self) -> PakLocations<'_> {
            PakLocations { paks_paths: &self.paks, ue4ss_mods_path: Some(&self.ue4ss) }
        }
        fn touch(&self, name: &str) {
            fs::write(np::join2(&self.paks[0], name), "x").unwrap();
        }
        fn on_disk(&self) -> Vec<String> {
            let mut v = fsx::read_dir_names(&self.paks[0]).unwrap();
            v.sort();
            v
        }
    }

    fn pak_state(name: &str, core: &str, enabled: bool) -> ModStateEntry {
        ModStateEntry::Pak { name: name.into(), core_name: core.into(), enabled }
    }

    #[test]
    fn retires_every_form_and_carries_the_stores_and_state() {
        let e = Env::new();
        let old = "bailing_4TierVehicleCamera_1.1X_v1.2.1";
        let new = "bailing_4TierVehicleCamera_1.1Z_v1.3.0";
        e.touch(&format!("{old}_P.pak.disabled"));
        e.touch(&format!("{old}_P.ucas"));
        e.touch(&format!("{old}_P.utoc"));
        e.touch(&format!("{new}_P.pak"));
        e.touch("Other_P.pak");
        e.t.config.set("profiles", json!([{ "name": "Main", "enabledModFilenames": [format!("{old}_P.pak"), "Other_P.pak"] }])).unwrap();
        e.t.config.set("modCustomNames", json!({ format!("{old}_P.pak"): "Vehicle cam" })).unwrap();
        e.t.config
            .set(
                "nexusInstalledMods",
                json!([
                    { "modId": 143, "fileId": 545, "installedAt": 1, "localMods": [{ "modType": "PAK", "name": old }] },
                    { "modId": 143, "fileId": 569, "installedAt": 2, "localMods": [{ "modType": "PAK", "name": new }] },
                ]),
            )
            .unwrap();
        let mut prev = vec![pak_state(old, old, false)];
        assert_eq!(retire_renamed_paks(&e.t, &e.locs(), &[succ(old, new)], &mut prev), 1);
        let mut want = vec!["Other_P.pak".to_string(), format!("{new}_P.pak")];
        want.sort();
        assert_eq!(e.on_disk(), want);
        assert_eq!(e.t.config.get_raw("profiles").unwrap()[0]["enabledModFilenames"], json!([format!("{new}_P.pak"), "Other_P.pak"]));
        assert_eq!(e.t.config.get_raw("modCustomNames").unwrap(), json!({ format!("{new}_P.pak"): "Vehicle cam" }));
        assert_eq!(e.t.config.get_raw("nexusInstalledMods").unwrap()[0]["localMods"], json!([{ "name": new, "modType": "PAK" }]));
        assert_eq!(prev[0], pak_state(new, new, false));
        // ...so the restore puts the player's "off" back on the new pak.
        restore_mod_state(&e.t.log, &e.locs(), &prev, None);
        let mut want = vec!["Other_P.pak".to_string(), format!("{new}_P.pak.disabled")];
        want.sort();
        assert_eq!(e.on_disk(), want);
    }

    #[test]
    fn keeps_a_load_order_prefix_for_the_restore() {
        let e = Env::new();
        e.touch("z1_Foo_1.0_P.pak");
        e.touch("Foo_1.1_P.pak");
        let mut prev = vec![pak_state("z1_Foo_1.0", "Foo_1.0", true)];
        let locs = PakLocations { paks_paths: &e.paks, ue4ss_mods_path: None };
        assert_eq!(retire_renamed_paks(&e.t, &locs, &[succ("z1_Foo_1.0", "Foo_1.1")], &mut prev), 1);
        assert_eq!(e.on_disk(), vec!["Foo_1.1_P.pak"]);
        assert_eq!(prev[0], pak_state("z1_Foo_1.1", "Foo_1.1", true));
    }

    #[test]
    fn the_retire_goes_on_when_the_moved_settings_cannot_be_saved() {
        let e = Env::new();
        e.touch("Foo_1.0_P.pak");
        e.touch("Foo_1.1_P.pak");
        e.t.config.set("modCustomNames", json!({ "Foo_1.0_P.pak": "Mine" })).unwrap();
        let mut prev = vec![pak_state("Foo_1.0", "Foo_1.0", false)];
        {
            // config.json can't be written (a full disk).
            let _g = fault::set(|op, _, to| {
                if op == Op::Rename && to.is_some_and(|p| np::basename(p) == "config.json") {
                    fault::os(112)
                } else {
                    None
                }
            });
            assert_eq!(retire_renamed_paks(&e.t, &e.locs(), &[succ("Foo_1.0", "Foo_1.1")], &mut prev), 1);
        }
        assert_eq!(e.on_disk(), vec!["Foo_1.1_P.pak"]);
        assert_eq!(prev[0], pak_state("Foo_1.1", "Foo_1.1", false));
        assert_eq!(e.t.config.get_raw("modCustomNames"), Some(json!({ "Foo_1.1_P.pak": "Mine" })));
        let log = crate::test_util::log_text(&e.t);
        assert!(log.contains("renamed-update: the settings moved to Foo_1.1_P.pak were not saved: ENOSPC"), "{log}");
    }

    #[test]
    fn a_script_folder_goes_whole_or_not_at_all() {
        let t = test_core();
        let g = crate::mods_scan::test_game::make(&t);
        let main = |name: &str| crate::pjoin!(&g.ue4ss_mods, name, "Scripts", "main.lua");
        let put = |name: &str| {
            fs::create_dir_all(np::dirname(&main(name))).unwrap();
            fs::write(main(name), name).unwrap();
        };
        let retire = |from: &str| retire_renamed_folders(&t, &g.ue4ss_mods, &[succ(from, "New")], &mut []);
        put("Old");
        // The new one is not there: the old one never goes without it.
        assert!(retire("Old").is_empty());
        put("New");
        {
            // The game has a dll of it loaded.
            let _g = fault::set(|op, from, _| (op == Op::Rename && np::basename(from) == "Old").then(|| fault::os(5)).flatten());
            assert!(retire("Old").is_empty());
        }
        assert!(retire("../Mods/Old").is_empty());
        assert_eq!(fs::read_to_string(main("Old")).unwrap(), "Old");
        assert_eq!(retire("Old"), vec![LocalModRef { name: "Old".into(), mod_type: ModType::Ue4ss }]);
        assert!(!Path::new(&np::join2(&g.ue4ss_mods, "Old")).exists());
        assert_eq!(fs::read_to_string(main("New")).unwrap(), "New");
    }

    #[test]
    fn never_removes_the_old_pak_without_the_new_one_and_skips_unsafe_names() {
        let e = Env::new();
        e.touch("Foo_1.0_P.pak");
        let mut prev = vec![pak_state("Foo_1.0", "Foo_1.0", true)];
        assert_eq!(retire_renamed_paks(&e.t, &e.locs(), &[succ("Foo_1.0", "Foo_1.1")], &mut prev), 0);
        assert_eq!(e.on_disk(), vec!["Foo_1.0_P.pak"]);
        assert_eq!(prev[0], pak_state("Foo_1.0", "Foo_1.0", true));

        let e = Env::new();
        e.touch("Foo_1.1_P.pak");
        assert_eq!(retire_renamed_paks(&e.t, &e.locs(), &[succ("../Foo_1.0", "Foo_1.1")], &mut []), 0);
        assert_eq!(e.on_disk(), vec!["Foo_1.1_P.pak"]);
    }
}
