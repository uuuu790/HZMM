//! Tests ported from tests/ipc/mods-install*.test.js, mods-bundled-ue4ss.test.js
//! and bugfix-A1-install.test.js.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::fault::{self, Op};
use crate::mods_order::{rename_pak_everywhere, PakLocations};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::rc::Rc;

fn rel_join(base: &str, rel: &str) -> String {
    let mut parts = vec![base];
    parts.extend(rel.split('/'));
    np::join(&parts)
}

fn put(file: &str, content: &str) {
    fs::create_dir_all(np::dirname(file)).unwrap();
    fs::write(file, content).unwrap();
}

/// Every file under `dir` as 'rel/path' → content.
fn tree(dir: &str) -> BTreeMap<String, String> {
    fn walk(d: &str, rel: &str, out: &mut BTreeMap<String, String>) {
        for e in fs::read_dir(d).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let full = np::join2(d, &name);
            if e.file_type().unwrap().is_dir() {
                walk(&full, &r, out);
            } else {
                out.insert(r, fs::read_to_string(&full).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    if Path::new(dir).exists() {
        walk(dir, "", &mut out);
    }
    out
}

fn as_tree(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A zip of `files`; with `dirs`, folder entries too (the way 7-Zip packs).
fn zip_file(path: &str, files: &[(&str, &str)], dirs: bool, empty_dirs: &[&str]) {
    let f = fs::File::create(path).unwrap();
    let mut w = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    if dirs {
        let mut seen = BTreeSet::new();
        for (name, _) in files {
            let parts: Vec<&str> = name.split('/').collect();
            for i in 1..parts.len() {
                seen.insert(parts[..i].join("/"));
            }
        }
        for d in empty_dirs {
            seen.insert(d.to_string());
        }
        for d in seen {
            w.add_directory(d, opts).unwrap();
        }
    }
    for (name, content) in files {
        w.start_file(*name, opts).unwrap();
        w.write_all(content.as_bytes()).unwrap();
    }
    w.finish().unwrap();
}

fn mods_of(installed: &InstalledArchive) -> Vec<(String, ModType)> {
    installed.mods.iter().map(|m| (m.name.clone(), m.mod_type)).collect()
}

fn ue4ss(name: &str) -> (String, ModType) {
    (name.to_string(), ModType::Ue4ss)
}

// --- moveAcrossVolume / withRollback (mods-install-move.test.js) ----------

const MOD: [(&str, &str); 4] = [
    ("config.ini", "the player's settings"),
    ("dlls/main.dll", "DLL"),
    ("enabled.txt", ""),
    ("data/presets/one.json", "{\"a\":1}"),
];

#[derive(Default, Clone)]
struct Faults {
    /// Every rename fails with EXDEV: the two folders are on different drives.
    exdev: bool,
    /// Removing this folder deletes these files of it and then hits a held one.
    held_partway: Option<(String, Vec<&'static str>)>,
    /// The nth copy fails with ENOSPC.
    copy_fail_nth: Option<usize>,
    /// Copies into this folder fail.
    copy_fail_into: Option<String>,
    unlink_busy: bool,
}

fn with_faults(f: Faults) -> fault::Guard {
    let mut copies = 0usize;
    fault::set(move |op, a, b| match op {
        Op::Rename if f.exdev => fault::os(17),
        Op::Remove => {
            if let Some((folder, gone)) = &f.held_partway {
                if resolved_key(a) == resolved_key(folder) {
                    for rel in gone {
                        let _ = fs::remove_file(rel_join(folder, rel));
                    }
                    return fault::os(32);
                }
            }
            None
        }
        Op::Copy => {
            copies += 1;
            if f.copy_fail_nth == Some(copies) {
                return fault::os(112);
            }
            if let (Some(dir), Some(to)) = (&f.copy_fail_into, b) {
                if resolved_key(to).starts_with(&format!("{}\\", resolved_key(dir))) {
                    return fault::os(5);
                }
            }
            None
        }
        Op::Unlink if f.unlink_busy => fault::os(32),
        _ => None,
    })
}

struct MoveEnv {
    t: TestCore,
    src: String,
    dest: String,
}

fn move_env() -> MoveEnv {
    let t = test_core();
    let root = t.root_str();
    let src = crate::pjoin!(root, "game", "Mods", "CppMod");
    let dest = crate::pjoin!(root, "backup", "0_ue4ss_CppMod");
    for (rel, content) in MOD {
        put(&rel_join(&src, rel), content);
    }
    fs::create_dir_all(np::dirname(&dest)).unwrap();
    MoveEnv { t, src, dest }
}

#[test]
fn move_on_one_drive_is_a_rename() {
    let e = move_env();
    move_across_volume(&e.t.log, &e.src, &e.dest, false).unwrap();
    assert!(!Path::new(&e.src).exists());
    assert_eq!(tree(&e.dest), as_tree(&MOD));
}

#[test]
fn move_across_drives_moves_a_folder_whole_and_a_file() {
    let e = move_env();
    let _g = with_faults(Faults { exdev: true, ..Default::default() });
    move_across_volume(&e.t.log, &e.src, &e.dest, false).unwrap();
    assert!(!Path::new(&e.src).exists());
    assert_eq!(tree(&e.dest), as_tree(&MOD));

    let file = crate::pjoin!(e.t.root_str(), "game", "Cool_P.pak");
    let to = crate::pjoin!(e.t.root_str(), "backup", "1_Cool_P.pak");
    put(&file, "PAK");
    move_across_volume(&e.t.log, &file, &to, false).unwrap();
    assert!(!Path::new(&file).exists());
    assert_eq!(fs::read_to_string(&to).unwrap(), "PAK");
}

#[test]
fn move_copy_failing_partway_leaves_source_whole_and_no_partial_copy() {
    let e = move_env();
    let _g = with_faults(Faults { exdev: true, copy_fail_nth: Some(3), ..Default::default() });
    let err = move_across_volume(&e.t.log, &e.src, &e.dest, false).unwrap_err();
    assert!(err.message.contains("ENOSPC"), "{}", err.message);
    assert_eq!(tree(&e.src), as_tree(&MOD));
    assert!(!Path::new(&e.dest).exists());
}

#[test]
fn move_folder_held_partway_is_put_back_together() {
    let e = move_env();
    let held = Some((e.src.clone(), vec!["config.ini", "data/presets/one.json"]));
    let _g = with_faults(Faults { exdev: true, held_partway: held, ..Default::default() });
    let err = move_across_volume(&e.t.log, &e.src, &e.dest, false).unwrap_err();
    assert_eq!(err.code, Some("EBUSY"));
    assert!(err.extra.as_ref().and_then(|x| x.copy_kept_at.clone()).is_none());
    assert_eq!(tree(&e.src), as_tree(&MOD));
    assert!(!Path::new(&e.dest).exists());
}

#[test]
fn move_keeps_the_whole_copy_when_the_source_cannot_be_rebuilt() {
    let e = move_env();
    let _g = with_faults(Faults {
        exdev: true,
        held_partway: Some((e.src.clone(), vec!["config.ini"])),
        copy_fail_into: Some(e.src.clone()),
        ..Default::default()
    });
    let err = move_across_volume(&e.t.log, &e.src, &e.dest, false).unwrap_err();
    assert_eq!(err.code, Some("EBUSY"));
    assert_eq!(err.extra.as_ref().and_then(|x| x.copy_kept_at.clone()), Some(e.dest.clone()));
    assert_eq!(tree(&e.dest), as_tree(&MOD));
}

#[test]
fn move_file_whose_source_cannot_be_removed_stays_without_stray_copy() {
    let e = move_env();
    let _g = with_faults(Faults { exdev: true, unlink_busy: true, ..Default::default() });
    let file = crate::pjoin!(e.t.root_str(), "game", "Cool_P.pak");
    let copy_at = crate::pjoin!(e.t.root_str(), "backup", "1_Cool_P.pak");
    put(&file, "PAK");
    let err = move_across_volume(&e.t.log, &file, &copy_at, false).unwrap_err();
    assert!(err.message.contains("EBUSY"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "PAK");
    assert!(!Path::new(&copy_at).exists());
}

#[test]
fn move_leave_source_counts_a_backup_moved_home() {
    let e = move_env();
    let _g = with_faults(Faults { exdev: true, held_partway: Some((e.src.clone(), vec!["config.ini"])), ..Default::default() });
    move_across_volume(&e.t.log, &e.src, &e.dest, true).unwrap();
    assert_eq!(tree(&e.dest), as_tree(&MOD));
}

struct HeldEnv {
    t: TestCore,
    game: String,
    mod_dir: String,
}

fn held_env() -> HeldEnv {
    let t = test_core();
    let game = np::join2(&t.root_str(), "game");
    t.config.set("gamePath", json!(game)).unwrap();
    let ue = crate::pjoin!(game, "HumanitZ", "Binaries", "Win64", "ue4ss");
    put(&np::join2(&ue, "UE4SS.dll"), "core");
    let mod_dir = crate::pjoin!(ue, "Mods", "CppMod");
    for (rel, content) in MOD {
        put(&rel_join(&mod_dir, rel), content);
    }
    fs::create_dir_all(crate::pjoin!(game, "HumanitZ", "Content", "Paks", "~mods")).unwrap();
    HeldEnv { t, game, mod_dir }
}

impl HeldEnv {
    fn rollback_dirs(&self) -> Vec<String> {
        fsx::read_dir_names(np::join2(&self.t.config_dir_str(), "install-rollback")).unwrap_or_default()
    }
    fn mods(&self) -> Vec<LocalModRef> {
        vec![LocalModRef { name: "CppMod".into(), mod_type: ModType::Ue4ss }]
    }
}

#[test]
fn rollback_fails_with_the_mod_folder_as_it_was_and_installs_nothing() {
    let e = held_env();
    let _g = with_faults(Faults {
        exdev: true,
        held_partway: Some((e.mod_dir.clone(), vec!["config.ini", "data/presets/one.json"])),
        ..Default::default()
    });
    let called = Cell::new(false);
    let err = with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || {
        called.set(true);
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err.code, Some("EBUSY"));
    assert!(!called.get());
    assert_eq!(tree(&e.mod_dir), as_tree(&MOD));
    assert!(e.rollback_dirs().is_empty());
}

#[test]
fn rollback_keeps_the_backup_when_the_mod_folder_could_not_be_rebuilt() {
    let e = held_env();
    let _g = with_faults(Faults {
        exdev: true,
        held_partway: Some((e.mod_dir.clone(), vec!["config.ini"])),
        copy_fail_into: Some(e.mod_dir.clone()),
        ..Default::default()
    });
    let err = with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || Ok(())).unwrap_err();
    assert_eq!(err.code, Some("EBUSY"));
    let dirs = e.rollback_dirs();
    assert_eq!(dirs.len(), 1);
    let kept = crate::pjoin!(e.t.config_dir_str(), "install-rollback", dirs[0]);
    assert_eq!(err.extra.as_ref().and_then(|x| x.backup_retained.clone()), Some(kept.clone()));
    assert_eq!(tree(&np::join2(&kept, "0_ue4ss_CppMod")), as_tree(&MOD));
    // The error does not say where the mod's files are (an EBUSY one is
    // reworded whole): the next launch does.
    assert_eq!(interrupted::check(&e.t), vec![interrupted::Leftover { kind: interrupted::Kind::Install, path: kept }]);
}

#[test]
fn an_install_that_could_not_put_a_mod_back_tells_where_it_is_at_the_next_launch() {
    let e = held_env();
    // Across drives, where nothing can be copied back into the mod's folder.
    let _g = with_faults(Faults { exdev: true, copy_fail_into: Some(e.mod_dir.clone()), ..Default::default() });
    let err = with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || -> Result<()> {
        Err(Error::msg("the archive could not be read"))
    })
    .unwrap_err();
    assert_eq!(err.message, "the archive could not be read");
    assert!(!Path::new(&e.mod_dir).exists());
    let dirs = e.rollback_dirs();
    assert_eq!(dirs.len(), 1);
    let kept = crate::pjoin!(e.t.config_dir_str(), "install-rollback", dirs[0]);
    assert_eq!(err.extra.as_ref().and_then(|x| x.backup_retained.clone()), Some(kept.clone()));
    assert_eq!(tree(&np::join2(&kept, "0_ue4ss_CppMod")), as_tree(&MOD));
    assert_eq!(interrupted::check(&e.t), vec![interrupted::Leftover { kind: interrupted::Kind::Install, path: kept }]);
}

#[test]
fn an_install_that_put_every_mod_back_is_not_told_even_when_its_folder_stays() {
    let e = held_env();
    let root: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let r = root.clone();
    // Across drives; neither the copy that went home nor the folder will go.
    let _g = fault::set(move |op, a, _| match op {
        Op::Rename => fault::os(17),
        Op::Remove => {
            let root = r.borrow().clone()?;
            let held = [np::join2(&root, "0_ue4ss_CppMod"), root];
            held.iter().any(|h| resolved_key(a) == resolved_key(h)).then(|| fault::os(32)).flatten()
        }
        _ => None,
    });
    let err = with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || -> Result<()> {
        let kept = e.rollback_dirs().remove(0);
        *root.borrow_mut() = Some(crate::pjoin!(e.t.config_dir_str(), "install-rollback", kept));
        Err(Error::msg("the archive could not be read"))
    })
    .unwrap_err();
    assert!(err.extra.as_ref().and_then(|x| x.backup_retained.clone()).is_none());
    assert_eq!(tree(&e.mod_dir), as_tree(&MOD));
    // The folder stays, holding a copy of what is back home: nothing to tell.
    let kept = root.borrow().clone().unwrap();
    assert_eq!(tree(&np::join2(&kept, "0_ue4ss_CppMod")), as_tree(&MOD));
    assert!(interrupted::check(&e.t).is_empty());
}

#[test]
fn an_install_cut_off_is_told_at_the_next_launch() {
    let e = held_env();
    // HZMM is ended while the new version is written (here the thread stops instead).
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || -> Result<()> {
            put(&crate::pjoin!(e.mod_dir, "dlls", "main.dll"), "HALF-WRITTEN");
            panic!("HZMM was ended");
        })
    }));
    assert!(cut.is_err());
    let dirs = e.rollback_dirs();
    assert_eq!(dirs.len(), 1);
    let kept = crate::pjoin!(e.t.config_dir_str(), "install-rollback", dirs[0]);
    assert_eq!(tree(&np::join2(&kept, "0_ue4ss_CppMod")), as_tree(&MOD));
    assert_eq!(interrupted::check(&e.t), vec![interrupted::Leftover { kind: interrupted::Kind::Install, path: kept }]);
}

#[test]
fn an_install_cut_off_leaves_a_list_of_where_everything_was() {
    let a = a1_env();
    // A pak in a folder of the player's own, a script, and a pak only its
    // place in the archive tells of.
    let pak = crate::pjoin!(a.mods, "sub", "z1_Cool_P.pak");
    let script = np::join2(&a.ue, "CoolLua");
    let planned = crate::pjoin!(a.game, "HumanitZ", "Content", "Paks", "LogicMods", "Other.pak");
    for file in [&pak, &crate::pjoin!(script, "Scripts", "main.lua"), &planned] {
        put(file, "OLD");
    }
    let before = tree(&a.game);
    let mods = [
        LocalModRef { name: "Cool".into(), mod_type: ModType::Pak },
        LocalModRef { name: "CoolLua".into(), mod_type: ModType::Ue4ss },
    ];
    let plan = InstallPlan { landings: vec![Landing { mod_name: "Other".into(), dest: planned.clone() }], ..Default::default() };
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_rollback(&a.t, &a.game, &mods, &plan, || -> Result<()> {
            put(&crate::pjoin!(script, "Scripts", "main.lua"), "HALF-WRITTEN");
            panic!("HZMM was ended");
        })
    }));
    assert!(cut.is_err());
    let left = interrupted::check(&a.t);
    let folder = left[0].path.clone();
    assert_eq!(left, vec![interrupted::Leftover { kind: interrupted::Kind::Install, path: folder.clone() }]);

    // What the notice says to do: each item to the place on its line.
    let list = fs::read_to_string(np::join2(&folder, "moves.txt")).unwrap();
    let list = list.strip_prefix('\u{FEFF}').expect("a BOM, for Notepad");
    let places: Vec<_> = list.split_terminator("\r\n").map(|line| line.split_once(" ← ").unwrap()).collect();
    assert_eq!(places, [("0_z1_Cool_P.pak", pak.as_str()), ("1_ue4ss_CoolLua", script.as_str()), ("plan0_pak_Other.pak", planned.as_str())]);
    for (item, place) in places {
        let _ = fsx::rm_rf(place);
        fs::rename(np::join2(&folder, item), place).unwrap();
    }
    assert_eq!(tree(&a.game), before);
}

#[test]
fn rollback_puts_the_mod_back_even_when_the_backup_folder_will_not_go() {
    let e = held_env();
    let held: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let h = held.clone();
    let _g = fault::set(move |op, a, _| match op {
        Op::Rename => fault::os(17),
        Op::Remove => {
            let folder = h.borrow().clone()?;
            if resolved_key(a) == resolved_key(&folder) {
                let _ = fs::remove_file(np::join2(&folder, "config.ini"));
                return fault::os(32);
            }
            None
        }
        _ => None,
    });
    let err = with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || -> Result<()> {
        put(&crate::pjoin!(e.mod_dir, "dlls", "main.dll"), "HALF-WRITTEN");
        let kept = e.rollback_dirs().remove(0);
        *held.borrow_mut() = Some(crate::pjoin!(e.t.config_dir_str(), "install-rollback", kept, "0_ue4ss_CppMod"));
        Err(std::io::Error::from_raw_os_error(112).into())
    })
    .unwrap_err();
    assert!(err.message.contains("ENOSPC"));
    assert_eq!(tree(&e.mod_dir), as_tree(&MOD));
}

#[test]
fn rollback_still_updates_normally_when_nothing_is_held() {
    let e = held_env();
    let _g = with_faults(Faults { exdev: true, ..Default::default() });
    let result = with_rollback(&e.t, &e.game, &e.mods(), &InstallPlan::default(), || {
        put(&crate::pjoin!(e.mod_dir, "dlls", "main.dll"), "NEW-DLL");
        Ok("installed")
    })
    .unwrap();
    assert_eq!(result, "installed");
    assert_eq!(tree(&e.mod_dir), as_tree(&[("dlls/main.dll", "NEW-DLL")]));
    assert!(e.rollback_dirs().is_empty());
}

#[test]
fn rotation_keeps_the_moves_made_before_a_failure() {
    let e = held_env();
    let mods_dir = crate::pjoin!(e.game, "HumanitZ", "Content", "Paks", "~mods");
    for n in ["A_P.pak", "B_P.pak", "C_P.pak"] {
        put(&np::join2(&mods_dir, n), n);
    }
    let _g = fault::set(|op, a, _| match op {
        Op::Rename if a.ends_with("B_P.pak") => fault::os(32),
        _ => None,
    });
    let backup = np::join2(&e.t.root_str(), "backup");
    fs::create_dir_all(&backup).unwrap();
    let mods: Vec<LocalModRef> =
        ["A", "B", "C"].iter().map(|n| LocalModRef { name: n.to_string(), mod_type: ModType::Pak }).collect();
    let mut moved = Vec::new();
    let err = rotate_mods_to_backup(&e.t, &e.game, &mods, &backup, &mut moved).unwrap_err();
    assert_eq!(err.code, Some("EBUSY"));
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].from, np::join2(&mods_dir, "A_P.pak"));
}

#[test]
fn a_failed_install_removes_the_paks_it_wrote_but_not_a_folder_in_their_place() {
    let e = held_env();
    let mods_dir = crate::pjoin!(e.game, "HumanitZ", "Content", "Paks", "~mods");
    let (file, folder) = (np::join2(&mods_dir, "New_P.pak"), np::join2(&mods_dir, "Odd_P.pak"));
    put(&file, "HALF-WRITTEN");
    put(&np::join2(&folder, "inside.txt"), "not a pak");
    let landing = |mod_name: &str, dest: &str| Landing { mod_name: mod_name.into(), dest: dest.into() };
    let plan = InstallPlan { landings: vec![landing("New", &file), landing("Odd", &folder)], ue4ss_dests: Vec::new() };
    remove_landed_partials(&e.game, &[], &[], &HashSet::new(), &plan);
    assert!(!Path::new(&file).exists());
    assert_eq!(tree(&folder), as_tree(&[("inside.txt", "not a pak")]));
}

// --- A game with a bundled-UE4SS pack (mods-bundled-ue4ss.test.js) --------

struct G {
    t: TestCore,
    root: String,
    game: String,
}

fn game_env() -> G {
    let t = test_core();
    let root = t.root_str();
    let game = np::join2(&root, "HumanitZ");
    let paks = crate::pjoin!(game, "HumanitZ", "Content", "Paks");
    fs::create_dir_all(np::join2(&paks, "~mods")).unwrap();
    fs::write(np::join2(&paks, "pakchunk0-WindowsNoEditor.pak"), "BASE").unwrap();
    t.config.set("gamePath", json!(game)).unwrap();
    G { t, root, game }
}

impl G {
    fn p(&self, rel: &str) -> String {
        rel_join(&self.game, rel)
    }
    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.p(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }
    fn exists(&self, rel: &str) -> bool {
        Path::new(&self.p(rel)).exists()
    }
    fn write(&self, rel: &str, content: &str) {
        put(&self.p(rel), content);
    }
    fn zip(&self, name: &str, files: &[(&str, &str)]) -> String {
        let p = np::join2(&self.root, &format!("{name}.zip"));
        zip_file(&p, files, true, &[]);
        p
    }
    fn install(&self, files: &[String]) -> Result<Vec<InstalledArchive>> {
        install_mods(&self.t, files)
    }
    /// UE4SS as the player has it; returns the folder holding UE4SS.dll.
    fn player_ue4ss(&self, flat: bool, with_mods: bool) -> String {
        let core = if flat { "HumanitZ/Binaries/Win64" } else { "HumanitZ/Binaries/Win64/ue4ss" };
        self.write("HumanitZ/Binaries/Win64/dwmapi.dll", "PLAYER-PROXY");
        self.write(&format!("{core}/UE4SS.dll"), "PLAYER-UE4SS");
        self.write(&format!("{core}/UE4SS-settings.ini"), "player settings");
        if with_mods {
            self.write(&format!("{core}/Mods/BPModLoaderMod/Scripts/main.lua"), "player bpml");
            self.write(&format!("{core}/Mods/Keybinds/Scripts/main.lua"), "player keybinds");
            self.write(&format!("{core}/Mods/mods.txt"), "BPModLoaderMod : 1\nKeybinds : 1\n");
        }
        core.to_string()
    }
    fn last_log(&self) -> String {
        self.t.log.read_recent(1).pop().unwrap_or_default()
    }
    fn ue4ss_names(&self) -> Vec<String> {
        mods_scan::invalidate_cache(&self.t);
        let mut names: Vec<String> =
            mods_scan::scan_mods(&self.t).into_iter().filter(|m| m.kind == ModType::Ue4ss).map(|m| m.filename).collect();
        names.sort();
        names
    }
}

const MANUAL_INSTALL_PACK: [(&str, &str); 8] = [
    ("HumanitZ/Binaries/Win64/dwmapi.dll", "PACK-PROXY"),
    ("HumanitZ/Binaries/Win64/ue4ss/LICENSE", "pack license"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/README.txt", "camera readme"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/Scripts/main.lua", "camera main"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/enabled.txt", ""),
    ("HumanitZ/Binaries/Win64/ue4ss/UE4SS-settings.ini", "pack settings"),
    ("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "PACK-UE4SS"),
    ("HumanitZ/Binaries/Win64/ue4ss/UE4SS_SDK_Backends/UE4SS.json", "{}"),
];

fn with_pack(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut v = MANUAL_INSTALL_PACK.to_vec();
    v.extend_from_slice(extra);
    v
}

const WRAPPED_HYBRID_PACK: [(&str, &str); 9] = [
    ("Bailing LUT/Bailing_LutVisual_Client/Scripts/main.lua", "lut main"),
    ("Bailing LUT/Bailing_LutVisual_Client/enabled.txt", ""),
    ("Bailing LUT/Bailing_LutVisual_Client_p.pak", "LUT PAK"),
    ("Bailing LUT/UE4SS_v3.0.1-1028-gd7e7826d/dwmapi.dll", "PACK-PROXY"),
    ("Bailing LUT/UE4SS_v3.0.1-1028-gd7e7826d/ue4ss/UE4SS.dll", "PACK-UE4SS"),
    ("Bailing LUT/UE4SS_v3.0.1-1028-gd7e7826d/ue4ss/UE4SS-settings.ini", "pack settings"),
    ("Bailing LUT/UE4SS_v3.0.1-1028-gd7e7826d/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "pack bpml"),
    ("Bailing LUT/UE4SS_v3.0.1-1028-gd7e7826d/ue4ss/Mods/Keybinds/Scripts/main.lua", "pack keybinds"),
    ("Bailing LUT/UE4SS_v3.0.1-1028-gd7e7826d/ue4ss/Mods/mods.txt", "BPModLoaderMod : 1\n"),
];

const PLAIN_LUA_MOD: [(&str, &str); 2] = [("MyMod/Scripts/main.lua", "my main"), ("MyMod/enabled.txt", "")];

fn starts_line(text: &str, prefix: &str) -> bool {
    text.lines().any(|l| l.trim_start().starts_with(prefix))
}

#[test]
fn game_layout_pack_installs_only_the_mod_into_the_players_mods() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let installed = g.install(&[g.zip("things", &MANUAL_INSTALL_PACK)]).unwrap();

    assert_eq!(g.read("HumanitZ/Binaries/Win64/dwmapi.dll"), "PLAYER-PROXY");
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
    assert_eq!(g.read(&format!("{core}/UE4SS-settings.ini")), "player settings");
    assert!(!g.exists(&format!("{core}/LICENSE")));
    assert!(!g.exists(&format!("{core}/UE4SS_SDK_Backends")));
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "camera main");
    assert_eq!(g.read(&format!("{core}/Mods/BPModLoaderMod/Scripts/main.lua")), "player bpml");
    assert!(!g.exists(&format!("{core}/Mods/Win64")));
    assert!(!g.exists(&format!("{core}/Mods/ue4ss")));
    assert_eq!(mods_of(&installed[0]), vec![ue4ss("HZ_Camera")]);
    assert_eq!(fsx::read_dir_names(np::join2(&g.t.config_dir_str(), "readmes")).unwrap(), vec!["HZ_Camera.txt"]);
    let txt = g.read(&format!("{core}/Mods/mods.txt"));
    assert!(!starts_line(&txt, "Win64") && !starts_line(&txt, "ue4ss"), "{txt}");
}

#[test]
fn game_layout_pack_goes_where_a_flat_ue4ss_reads_mods() {
    let g = game_env();
    let core = g.player_ue4ss(true, true);
    g.install(&[g.zip("things", &MANUAL_INSTALL_PACK)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "camera main");
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
    assert!(!g.exists("HumanitZ/Binaries/Win64/ue4ss"));
}

#[test]
fn game_layout_pack_lands_whole_without_ue4ss() {
    let g = game_env();
    g.install(&[g.zip("things", &MANUAL_INSTALL_PACK)]).unwrap();
    assert_eq!(g.read("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll"), "PACK-UE4SS");
    assert_eq!(g.read("HumanitZ/Binaries/Win64/dwmapi.dll"), "PACK-PROXY");
    assert_eq!(g.read("HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/Scripts/main.lua"), "camera main");
}

#[test]
fn wrapped_pack_keeps_the_players_default_mods() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let installed = g.install(&[g.zip("lut", &WRAPPED_HYBRID_PACK)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/BPModLoaderMod/Scripts/main.lua")), "player bpml");
    assert_eq!(g.read(&format!("{core}/Mods/Keybinds/Scripts/main.lua")), "player keybinds");
    assert_eq!(g.read(&format!("{core}/Mods/Bailing_LutVisual_Client/Scripts/main.lua")), "lut main");
    assert!(!g.exists(&format!("{core}/Mods/UE4SS_v3.0.1-1028-gd7e7826d")));
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Bailing_LutVisual_Client_p.pak"), "LUT PAK");
    let mut names: Vec<String> = installed[0].mods.iter().map(|m| m.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["Bailing_LutVisual_Client", "Bailing_LutVisual_Client_p"]);
}

#[test]
fn missing_mods_folder_is_recreated_and_a_repair_offered() {
    let g = game_env();
    let core = g.player_ue4ss(false, false);
    g.t.take_events();
    g.install(&[g.zip("plain", &PLAIN_LUA_MOD)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/MyMod/Scripts/main.lua")), "my main");
    let events = g.t.take_events();
    assert!(events.contains(&CoreEvent::Ue4ssNeedsRepair { missing: Ue4ssMissing::Mods }), "{events:?}");
    assert!(events.contains(&CoreEvent::ModsUpdated));
}

#[test]
fn missing_flat_mods_folder_is_recreated_beside_the_dll_without_a_repair() {
    let g = game_env();
    let core = g.player_ue4ss(true, false);
    g.t.take_events();
    g.install(&[g.zip("plain", &PLAIN_LUA_MOD)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/MyMod/Scripts/main.lua")), "my main");
    assert!(!g.exists("HumanitZ/Binaries/Win64/ue4ss"));
    assert!(!g.t.take_events().iter().any(|e| matches!(e, CoreEvent::Ue4ssNeedsRepair { .. })));
}

#[test]
fn a_mod_that_cannot_be_switched_on_is_logged_with_node_s_open_error() {
    // No registry lists the mod and it came without an enabled.txt: the one
    // written for it fails (a folder the player can't write to).
    let g = game_env();
    let core = g.player_ue4ss(false, false);
    let _f = fault::set(|op, a, _| (op == Op::Write && a.ends_with("enabled.txt")).then(|| fault::os(5)).flatten());
    g.install(&[g.zip("plain", &[("MyMod/Scripts/main.lua", "my main")])]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/MyMod/Scripts/main.lua")), "my main");
    let marker = g.p(&format!("{core}/Mods/MyMod/enabled.txt"));
    assert!(!Path::new(&marker).exists());
    let log = crate::test_util::log_text(&g.t);
    assert!(log.contains(&format!("Could not enable MyMod: EPERM: operation not permitted, open '{marker}'")), "{log}");
}

#[test]
fn present_mods_folder_offers_no_repair() {
    let g = game_env();
    g.player_ue4ss(false, true);
    g.t.take_events();
    g.install(&[g.zip("plain", &PLAIN_LUA_MOD)]).unwrap();
    assert!(!g.t.take_events().iter().any(|e| matches!(e, CoreEvent::Ue4ssNeedsRepair { .. })));
}

#[test]
fn no_ue4ss_at_all_still_asks_for_it() {
    let g = game_env();
    let err = g.install(&[g.zip("plain", &PLAIN_LUA_MOD)]).unwrap_err();
    assert!(err.message.contains("Please install UE4SS first"));
}

const LUA_MOD_WITH_PAK: [(&str, &str); 3] = [
    ("VehicleStorageMod/Scripts/main.lua", "storage main"),
    ("VehicleStorageMod/enabled.txt", ""),
    ("VehicleStorageScrollbar_P.pak", "SCROLLBAR PAK"),
];

#[test]
fn a_failed_install_is_logged_with_file_type_and_reason() {
    let g = game_env();
    let err = g.install(&[g.zip("needs-ue4ss", &LUA_MOD_WITH_PAK)]).unwrap_err();
    assert!(err.message.contains("Please install UE4SS first"));
    assert!(g.last_log().contains(
        "[WARN] Mod install failed: needs-ue4ss.zip (type: hybrid): UE4SS Mods folder not found. Please install UE4SS first."
    ));
    assert!(!g.exists("HumanitZ/Content/Paks/VehicleStorageScrollbar_P.pak"));
    assert!(!g.exists("HumanitZ/Content/Paks/~mods/VehicleStorageScrollbar_P.pak"));
}

#[test]
fn the_log_names_the_file_that_failed_and_installed_counts_the_rest() {
    let g = game_env();
    let pak = np::join2(&g.root, "Fine_P.pak");
    fs::write(&pak, "FINE").unwrap();
    let err = g.install(&[pak, g.zip("needs-ue4ss", &PLAIN_LUA_MOD)]).unwrap_err();
    assert!(err.message.contains("Please install UE4SS first"));
    let line = g.last_log();
    assert!(line.contains("Mod install failed: needs-ue4ss.zip") && !line.contains("Fine_P.pak"), "{line}");
    let installed = err.extra.and_then(|x| x.installed).unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].name, "Fine_P.pak");
}

#[test]
fn a_file_that_is_no_archive_is_logged_without_a_type() {
    let g = game_env();
    let fake = np::join2(&g.root, "broken.zip");
    fs::write(&fake, "this is not a zip").unwrap();
    let err = g.install(&[fake]).unwrap_err();
    assert!(err.message.contains("not a valid zip/rar/7z archive"));
    assert!(g.last_log().contains("[WARN] Mod install failed: broken.zip: broken.zip is not a valid zip/rar/7z archive"));
}

const CAMERA_UPDATE: [(&str, &str); 2] = [
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/Scripts/main.lua", "new camera"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/enabled.txt", ""),
];

#[test]
fn a_pack_built_for_ue4ss_mods_updates_a_flat_players_mod() {
    let g = game_env();
    let core = g.player_ue4ss(true, true);
    g.write(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua"), "old camera");
    g.write(&format!("{core}/Mods/HZ_Camera/enabled.txt"), "");
    g.install(&[g.zip("camera", &CAMERA_UPDATE)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "new camera");
    assert!(!g.exists("HumanitZ/Binaries/Win64/ue4ss"));
}

#[test]
fn a_leftover_mods_folder_of_the_other_layout_is_left_alone() {
    let g = game_env();
    let core = g.player_ue4ss(true, true);
    g.write("HumanitZ/Binaries/Win64/ue4ss/Mods/Leftover/Scripts/main.lua", "stale");
    g.install(&[g.zip("plain", &PLAIN_LUA_MOD)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/MyMod/Scripts/main.lua")), "my main");
    assert!(!g.exists("HumanitZ/Binaries/Win64/ue4ss/Mods/MyMod"));
    assert_eq!(g.ue4ss_names(), vec!["MyMod"]);
}

#[test]
fn a_helper_dll_lands_beside_the_exe_and_no_win64_mod_appears() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let installed = g.install(&[g.zip("helper", &with_pack(&[("HumanitZ/Binaries/Win64/dxgi.dll", "HELPER")]))]).unwrap();
    assert_eq!(g.read("HumanitZ/Binaries/Win64/dxgi.dll"), "HELPER");
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "camera main");
    assert!(!g.exists(&format!("{core}/Mods/Win64")));
    assert_eq!(mods_of(&installed[0]), vec![ue4ss("HZ_Camera")]);
    assert!(!starts_line(&g.read(&format!("{core}/Mods/mods.txt")), "Win64"));
}

#[test]
fn a_loose_pak_beside_a_game_layout_ue4ss_replaces_the_one_in_mods() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.write("HumanitZ/Content/Paks/~mods/Cool_P.pak", "OLD COOL");
    g.install(&[g.zip(
        "cool",
        &[
            ("Cool_P.pak", "NEW COOL"),
            ("HumanitZ/Binaries/Win64/dwmapi.dll", "PACK-PROXY"),
            ("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "PACK-UE4SS"),
            ("HumanitZ/Binaries/Win64/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "pack bpml"),
        ],
    )])
    .unwrap();
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Cool_P.pak"), "NEW COOL");
    assert!(!g.exists("Cool_P.pak"));
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
}

#[test]
fn a_wrapped_cpp_mod_with_its_pak_and_a_bundled_ue4ss_lands_as_a_hybrid() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.install(&[g.zip(
        "cpp",
        &[
            ("Pack/MyCpp/dlls/main.dll", "CPP"),
            ("Pack/MyCpp_P.pak", "CPP PAK"),
            ("Pack/UE4SS_v3/dwmapi.dll", "PACK-PROXY"),
            ("Pack/UE4SS_v3/ue4ss/UE4SS.dll", "PACK-UE4SS"),
            ("Pack/UE4SS_v3/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "pack bpml"),
        ],
    )])
    .unwrap();
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/MyCpp_P.pak"), "CPP PAK");
    assert_eq!(g.read(&format!("{core}/Mods/MyCpp/dlls/main.dll")), "CPP");
    assert!(!g.exists("Pack"));
    assert_eq!(g.read(&format!("{core}/Mods/BPModLoaderMod/Scripts/main.lua")), "player bpml");
}

const UE4SS_ONLY: [(&str, &str); 5] = [
    ("HumanitZ/Binaries/Win64/dwmapi.dll", "PACK-PROXY"),
    ("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "PACK-UE4SS"),
    ("HumanitZ/Binaries/Win64/ue4ss/UE4SS-settings.ini", "pack settings"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "pack bpml"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/mods.txt", "BPModLoaderMod : 1\n"),
];

#[test]
fn an_archive_of_only_ue4ss_is_refused_with_ue4ss_installed() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let err = g.install(&[g.zip("ue4ss-only", &UE4SS_ONLY)]).unwrap_err();
    assert!(err.message.contains("ARCHIVE_ONLY_UE4SS"));
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
    assert_eq!(g.read(&format!("{core}/UE4SS-settings.ini")), "player settings");
    assert_eq!(g.read(&format!("{core}/Mods/BPModLoaderMod/Scripts/main.lua")), "player bpml");
    assert_eq!(g.read(&format!("{core}/Mods/mods.txt")), "BPModLoaderMod : 1\nKeybinds : 1\n");
}

#[test]
fn a_ue4ss_release_zip_is_refused() {
    let g = game_env();
    let err = g
        .install(&[g.zip(
            "release",
            &[
                ("dwmapi.dll", "PACK-PROXY"),
                ("ue4ss/UE4SS.dll", "PACK-UE4SS"),
                ("ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "pack bpml"),
            ],
        )])
        .unwrap_err();
    assert!(err.message.contains("ARCHIVE_ONLY_UE4SS"));
    assert!(!g.exists("dwmapi.dll"));
    assert!(!g.exists("ue4ss"));
}

#[test]
fn without_ue4ss_a_game_layout_copy_installs_as_packed() {
    let g = game_env();
    g.install(&[g.zip("ue4ss-only", &UE4SS_ONLY)]).unwrap();
    assert_eq!(g.read("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll"), "PACK-UE4SS");
}

#[test]
fn a_mod_bundled_with_ue4ss_asks_for_ue4ss_when_it_cannot_land_in_place() {
    let g = game_env();
    let err = g
        .install(&[g.zip(
            "cool",
            &[("Cool_P.pak", "COOL"), ("UE4SS/dwmapi.dll", "PACK-PROXY"), ("UE4SS/ue4ss/UE4SS.dll", "PACK-UE4SS")],
        )])
        .unwrap_err();
    assert!(err.message.contains("Please install UE4SS first"));
    assert!(!g.exists("HumanitZ/Content/Paks/~mods/Cool_P.pak"));
}

fn in_staging(p: &str) -> bool {
    p.contains("_hzmm_install_temp")
}

#[test]
fn a_bundled_file_that_cannot_be_deleted_fails_the_install() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let _f = fault::set(|op, a, _| match op {
        Op::Remove if in_staging(a) && a.to_lowercase().ends_with("ue4ss-settings.ini") => fault::os(32),
        _ => None,
    });
    let err = g.install(&[g.zip("things", &MANUAL_INSTALL_PACK)]).unwrap_err();
    assert!(err.message.contains("EBUSY"), "{}", err.message);
    assert_eq!(g.read(&format!("{core}/UE4SS-settings.ini")), "player settings");
    assert!(!g.exists(&format!("{core}/Mods/HZ_Camera")));
}

#[test]
fn a_bundled_file_that_outlived_the_prune_is_never_copied_over_the_players() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let _f = fault::set(|op, a, _| match op {
        Op::Remove if in_staging(a) && a.to_lowercase().ends_with("ue4ss.dll") => Some(fault::Outcome::Skip),
        _ => None,
    });
    g.install(&[g.zip("things", &MANUAL_INSTALL_PACK)]).unwrap();
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "camera main");
}

fn install_failing_on_the_pak(g: &G) {
    let _f = fault::set(|op, _, b| match (op, b) {
        (Op::Copy, Some(to)) if to.to_lowercase().ends_with("~mods\\cam_p.pak") => fault::os(112),
        _ => None,
    });
    let err = g
        .install(&[g.zip("things-pak", &with_pack(&[("HumanitZ/Content/Paks/~mods/Cam_P.pak", "CAM PAK")]))])
        .unwrap_err();
    assert!(err.message.contains("ENOSPC"), "{}", err.message);
}

#[test]
fn a_failure_after_the_mod_folder_was_copied_removes_that_folder_again() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    install_failing_on_the_pak(&g);
    assert!(!g.exists(&format!("{core}/Mods/HZ_Camera")));
    assert_eq!(g.read(&format!("{core}/Mods/BPModLoaderMod/Scripts/main.lua")), "player bpml");
}

#[test]
fn a_failure_restores_a_mod_folder_that_existed_before() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.write(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua"), "old camera");
    install_failing_on_the_pak(&g);
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "old camera");
}

#[test]
fn a_mod_in_a_recreated_mods_folder_gets_enabled_txt() {
    let g = game_env();
    let core = g.player_ue4ss(false, false);
    g.install(&[g.zip("bare", &[("BareMod/Scripts/main.lua", "bare")])]).unwrap();
    assert!(g.exists(&format!("{core}/Mods/BareMod/enabled.txt")));
    mods_scan::invalidate_cache(&g.t);
    assert!(mods_scan::scan_mods(&g.t).iter().find(|m| m.filename == "BareMod").unwrap().enabled);
}

#[test]
fn a_mod_is_enabled_through_mods_txt_where_there_is_one() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.install(&[g.zip("bare", &[("BareMod/Scripts/main.lua", "bare")])]).unwrap();
    assert!(g.read(&format!("{core}/Mods/mods.txt")).lines().any(|l| l == "BareMod : 1"));
    assert!(!g.exists(&format!("{core}/Mods/BareMod/enabled.txt")));
}

#[test]
fn a_flat_ue4ss_lists_and_installs_into_its_mods_folder() {
    let g = game_env();
    let core = g.player_ue4ss(true, true);
    g.write(&format!("{core}/Mods/OldMod/Scripts/main.lua"), "old main");
    assert_eq!(g.ue4ss_names(), vec!["OldMod"]);
    g.install(&[g.zip("plain", &PLAIN_LUA_MOD)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/MyMod/Scripts/main.lua")), "my main");
    assert_eq!(g.ue4ss_names(), vec!["MyMod", "OldMod"]);
}

const FLAT_PACK_IN_THE_WAY: [(&str, &str); 3] = [
    ("HumanitZ/Binaries/Win64/UE4SS.dll", "PACK-UE4SS"),
    ("HumanitZ/Binaries/Win64/Mods/Camera/Scripts/main.lua", "pack camera"),
    ("HumanitZ/Binaries/Win64/zz/inner.txt", "x"),
];

#[test]
fn a_failed_install_keeps_a_mod_folder_it_could_not_rotate() {
    let g = game_env();
    // Flat layout, UE4SS.dll gone: the player's Win64/Mods is invisible to rotation.
    g.write("HumanitZ/Binaries/Win64/xinput1_3.dll", "PLAYER-PROXY");
    g.write("HumanitZ/Binaries/Win64/Mods/Camera/config.ini", "player tuning");
    // A file where the pack needs a folder: the extract fails partway.
    g.write("HumanitZ/Binaries/Win64/zz", "in the way");
    assert!(g.install(&[g.zip("flat-pack", &FLAT_PACK_IN_THE_WAY)]).is_err());
    assert_eq!(g.read("HumanitZ/Binaries/Win64/Mods/Camera/config.ini"), "player tuning");
}

#[test]
fn a_failed_install_puts_back_a_flat_mods_script_it_overwrote() {
    let g = game_env();
    g.write("HumanitZ/Binaries/Win64/xinput1_3.dll", "PLAYER-PROXY");
    g.write("HumanitZ/Binaries/Win64/Mods/Camera/Scripts/main.lua", "player camera");
    g.write("HumanitZ/Binaries/Win64/zz", "in the way");
    assert!(g.install(&[g.zip("flat-pack", &FLAT_PACK_IN_THE_WAY)]).is_err());
    assert_eq!(g.read("HumanitZ/Binaries/Win64/Mods/Camera/Scripts/main.lua"), "player camera");
}

#[test]
fn a_pack_whose_lua_mod_sits_outside_the_game_tree_gives_back_the_working_mod() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.write(&format!("{core}/Mods/Camera/Scripts/main.lua"), "working camera");
    let err = g
        .install(&[g.zip(
            "mixed",
            &[
                ("HumanitZ/Content/Paks/~mods/Camera_P.pak", "CAM PAK"),
                ("HumanitZ/Binaries/Win64/dwmapi.dll", "PACK-PROXY"),
                ("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "PACK-UE4SS"),
                ("Camera/Scripts/main.lua", "new camera"),
            ],
        )])
        .unwrap_err();
    assert!(err.message.contains("INSTALL_INCOMPLETE"), "{}", err.message);
    assert_eq!(g.read(&format!("{core}/Mods/Camera/Scripts/main.lua")), "working camera");
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
}

#[test]
fn a_pack_with_the_mod_for_both_layouts_installs_the_players_layout_copy() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.install(&[g.zip(
        "both",
        &with_pack(&[
            ("HumanitZ/Binaries/Win64/Mods/HZ_Camera/Scripts/main.lua", "flat camera"),
            ("HumanitZ/Binaries/Win64/Mods/HZ_Camera/flat-only.txt", "flat"),
        ]),
    )])
    .unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "camera main");
    assert!(!g.exists(&format!("{core}/Mods/HZ_Camera/flat-only.txt")));
}

#[test]
fn a_wrapped_hybrids_pak_lands_whatever_the_case_of_its_extension() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.install(&[g.zip("upper", &[("Pack/MyCpp/dlls/main.dll", "CPP"), ("Pack/MyCpp_P.PAK", "CPP PAK")])]).unwrap();
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/MyCpp_P.PAK"), "CPP PAK");
    assert_eq!(g.read(&format!("{core}/Mods/MyCpp/dlls/main.dll")), "CPP");
}

#[test]
fn a_bundled_file_the_prune_cannot_look_at_fails_the_install() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let _f = fault::set(|op, a, _| match op {
        Op::Lstat if in_staging(a) && a.to_lowercase().ends_with("ue4ss.dll") => fault::os(5),
        _ => None,
    });
    let err = g.install(&[g.zip("things", &MANUAL_INSTALL_PACK)]).unwrap_err();
    assert!(err.message.contains("EPERM"), "{}", err.message);
    assert_eq!(g.read(&format!("{core}/UE4SS.dll")), "PLAYER-UE4SS");
}

#[test]
fn a_bundled_default_mod_that_outlived_the_prune_never_replaces_the_players() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let _f = fault::set(|op, a, _| match op {
        Op::Remove if in_staging(a) && a.to_lowercase().ends_with("keybinds\\scripts\\main.lua") => {
            Some(fault::Outcome::Skip)
        }
        _ => None,
    });
    g.install(&[g.zip(
        "things-kb",
        &with_pack(&[("HumanitZ/Binaries/Win64/ue4ss/Mods/Keybinds/Scripts/main.lua", "pack keybinds")]),
    )])
    .unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/Keybinds/Scripts/main.lua")), "player keybinds");
    assert_eq!(g.read(&format!("{core}/Mods/HZ_Camera/Scripts/main.lua")), "camera main");
}

#[test]
fn a_pak_whose_iostore_files_land_outside_paks_fails_and_the_old_set_returns() {
    let g = game_env();
    for ext in ["pak", "ucas", "utoc"] {
        g.write(&format!("HumanitZ/Content/Paks/~mods/Cam_P.{ext}"), &format!("OLD {ext}"));
    }
    let err = g
        .install(&[g.zip(
            "split",
            &[
                ("HumanitZ/Content/Paks/~mods/Cam_P.pak", "NEW pak"),
                ("Cam_P.ucas", "NEW ucas"),
                ("Cam_P.utoc", "NEW utoc"),
            ],
        )])
        .unwrap_err();
    assert!(err.message.contains("INSTALL_INCOMPLETE"), "{}", err.message);
    for ext in ["pak", "ucas", "utoc"] {
        assert_eq!(g.read(&format!("HumanitZ/Content/Paks/~mods/Cam_P.{ext}")), format!("OLD {ext}"));
    }
    assert!(!g.exists("Cam_P.ucas"));
    assert!(!g.exists("Cam_P.utoc"));
}

#[test]
fn a_replacement_of_only_config_files_is_no_mod() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    g.write(&format!("{core}/Mods/Camera/Scripts/main.lua"), "working camera");
    let err = g
        .install(&[g.zip(
            "config-only",
            &with_pack(&[
                ("HumanitZ/Binaries/Win64/ue4ss/Mods/Camera/config.ini", "cfg"),
                ("HumanitZ/Binaries/Win64/Mods/Camera/Scripts/main.lua", "flat camera"),
            ]),
        )])
        .unwrap_err();
    assert!(err.message.contains("INSTALL_INCOMPLETE"), "{}", err.message);
    assert_eq!(g.read(&format!("{core}/Mods/Camera/Scripts/main.lua")), "working camera");
}

#[test]
fn an_iostore_partition_without_a_pak_updates_fine() {
    let g = game_env();
    g.write("HumanitZ/Content/Paks/~mods/Big_1_P.ucas", "OLD ucas");
    g.write("HumanitZ/Content/Paks/~mods/Big_1_P.utoc", "OLD utoc");
    g.install(&[g.zip("partition", &[("Big_1_P.ucas", "NEW ucas"), ("Big_1_P.utoc", "NEW utoc")])]).unwrap();
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Big_1_P.ucas"), "NEW ucas");
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Big_1_P.utoc"), "NEW utoc");
}

#[test]
fn a_mods_empty_folder_comes_along() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let zip = np::join2(&g.root, "presets.zip");
    zip_file(&zip, &MANUAL_INSTALL_PACK, true, &["HumanitZ/Binaries/Win64/ue4ss/Mods/HZ_Camera/presets"]);
    g.install(&[zip]).unwrap();
    assert!(Path::new(&g.p(&format!("{core}/Mods/HZ_Camera/presets"))).is_dir());
}

// --- A game with a UE4SS Mods folder but no UE4SS.dll (bugfix-A1-install) --

struct A1 {
    t: TestCore,
    root: String,
    game: String,
    mods: String,
    ue: String,
}

fn a1_env() -> A1 {
    let t = test_core();
    let root = t.root_str();
    let game = np::join2(&root, "game");
    let mods = crate::pjoin!(game, "HumanitZ", "Content", "Paks", "~mods");
    let ue = crate::pjoin!(game, "HumanitZ", "Binaries", "Win64", "ue4ss", "Mods");
    for d in [&mods, &ue, &np::join2(&root, "archives")] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(np::join2(&ue, "mods.txt"), "; comment\n").unwrap();
    fs::write(np::join2(&ue, "mods.json"), "[]").unwrap();
    t.config.set("gamePath", json!(game)).unwrap();
    A1 { t, root, game, mods, ue }
}

impl A1 {
    fn zip(&self, file_name: &str, files: &[(&str, &str)]) -> String {
        let p = crate::pjoin!(self.root, "archives", file_name);
        zip_file(&p, files, false, &[]);
        p
    }
    fn install(&self, files: &[String]) -> Result<Vec<InstalledArchive>> {
        install_mods(&self.t, files)
    }
    fn read(&self, base: &str, rel: &str) -> String {
        fs::read_to_string(rel_join(base, rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }
    fn mods_txt(&self) -> String {
        self.read(&self.ue, "mods.txt")
    }
    fn names(&self, dir: &str) -> Vec<String> {
        let mut v = fsx::read_dir_names(dir).unwrap();
        v.sort();
        v
    }
    fn non_game_root(&self) -> Vec<String> {
        fsx::read_dir_names(&self.game).unwrap().into_iter().filter(|n| n != "HumanitZ").collect()
    }
    fn link(&self, mod_name: &str) -> Value {
        serde_json::from_str(&self.read(&self.ue, &format!("{mod_name}/_hzmm_link.json"))).unwrap()
    }
}

#[test]
fn a_cppmod_with_its_pak_updates_both_halves_in_place() {
    let a = a1_env();
    fs::write(np::join2(&a.mods, "MyMod_P.pak"), "OLD-PAK").unwrap();
    put(&crate::pjoin!(a.ue, "MyMod", "dlls", "main.dll"), "OLD-DLL");
    let zip = a.zip("MyMod-v2.zip", &[("MyMod/dlls/main.dll", "NEW-DLL"), ("MyMod/enabled.txt", ""), ("MyMod_P.pak", "NEW-PAK")]);
    let res = a.install(&[zip]).unwrap();
    assert_eq!(res[0].kind, "hybrid");
    assert_eq!(a.read(&a.ue, "MyMod/dlls/main.dll"), "NEW-DLL");
    assert_eq!(a.read(&a.mods, "MyMod_P.pak"), "NEW-PAK");
    assert!(a.non_game_root().is_empty());
}

#[test]
fn a_root_extracted_archive_that_does_not_replace_the_live_pak_is_refused() {
    let a = a1_env();
    fs::write(np::join2(&a.mods, "MyMod_P.pak"), "OLD-PAK").unwrap();
    let zip = a.zip("odd.zip", &[("MyMod_P.pak", "NEW-PAK"), ("HumanitZ/Content/notes.txt", "x")]);
    assert_eq!(archive::extract_zip(&zip, None).unwrap().kind, ArchiveType::GameStructure);
    let err = a.install(&[zip]).unwrap_err();
    assert!(err.message.contains("INSTALL_INCOMPLETE: MyMod"), "{}", err.message);
    assert_eq!(a.names(&a.mods), vec!["MyMod_P.pak"]);
    assert_eq!(a.read(&a.mods, "MyMod_P.pak"), "OLD-PAK");
    assert!(!Path::new(&np::join2(&a.game, "MyMod_P.pak")).exists());
}

#[test]
fn a_locked_backup_folder_does_not_roll_back_a_completed_install() {
    let a = a1_env();
    for ext in ["pak", "ucas", "utoc"] {
        fs::write(np::join2(&a.mods, &format!("Cool_P.{ext}")), format!("OLD-{ext}")).unwrap();
    }
    let zip = a.zip("Cool.zip", &[("Cool_P.pak", "NEW-pak"), ("Cool_P.ucas", "NEW-ucas"), ("Cool_P.utoc", "NEW-utoc")]);
    let _f = fault::set(|op, p, _| match op {
        Op::Remove if p.contains("install-rollback") => fault::os(32),
        _ => None,
    });
    assert_eq!(a.install(&[zip]).unwrap().len(), 1);
    for ext in ["pak", "ucas", "utoc"] {
        assert_eq!(a.read(&a.mods, &format!("Cool_P.{ext}")), format!("NEW-{ext}"));
    }
    // The folder that would not go stays, holding the old version, but the
    // install is over: the next launch tells of no install cut off.
    let left = fsx::read_dir_names(np::join2(&a.t.config_dir_str(), "install-rollback")).unwrap();
    assert_eq!(left.len(), 1);
    let kept = a.names(&crate::pjoin!(a.t.config_dir_str(), "install-rollback", left[0]));
    assert_eq!(kept, ["0_Cool_P.pak", "1_Cool_P.ucas", "2_Cool_P.utoc", "moves.txt"]);
    assert!(interrupted::check(&a.t).is_empty());
}

#[test]
fn a_root_scripts_main_lua_mod_installs_under_the_archive_name() {
    let a = a1_env();
    let res = a.install(&[a.zip("CoolMod.zip", &[("Scripts/main.lua", "print(1)"), ("enabled.txt", "")])]).unwrap();
    assert_eq!(mods_of(&res[0]), vec![ue4ss("CoolMod")]);
    assert_eq!(a.read(&a.ue, "CoolMod/Scripts/main.lua"), "print(1)");
    assert!(Path::new(&crate::pjoin!(a.ue, "CoolMod", "enabled.txt")).exists());
    assert!(!Path::new(&np::join2(&a.ue, "Scripts")).exists());
    assert!(a.mods_txt().contains("CoolMod : 1"));
    assert!(!a.mods_txt().contains("Scripts"));
}

#[test]
fn a_root_main_lua_mod_installs() {
    let a = a1_env();
    a.install(&[a.zip("CoolLua.zip", &[("main.lua", "print(1)"), ("enabled.txt", "")])]).unwrap();
    assert_eq!(a.read(&a.ue, "CoolLua/main.lua"), "print(1)");
    assert!(a.mods_txt().contains("CoolLua : 1"));
}

#[test]
fn a_hybrid_whose_root_is_the_mod_keeps_its_paks_out_of_the_ue4ss_folder() {
    let a = a1_env();
    let res = a
        .install(&[a.zip("Cool.zip", &[("Scripts/main.lua", "print(1)"), ("enabled.txt", ""), ("Cool_P.pak", "PAK")])])
        .unwrap();
    assert_eq!(res[0].kind, "hybrid");
    assert_eq!(a.read(&a.mods, "Cool_P.pak"), "PAK");
    assert_eq!(a.names(&np::join2(&a.ue, "Cool")), vec!["Scripts", "_hzmm_link.json", "enabled.txt"]);
}

#[test]
fn an_archive_without_a_recognizable_ue4ss_mod_folder_is_rejected() {
    let a = a1_env();
    let err = a.install(&[a.zip("CoolDll.zip", &[("Cool.dll", "MZ")])]).unwrap_err();
    assert_eq!(err.message, "ARCHIVE_NO_MOD");
}

#[test]
fn a_live_mod_the_archive_cannot_replace_is_kept() {
    let a = a1_env();
    put(&crate::pjoin!(a.ue, "Cool", "Scripts", "main.lua"), "OLD");
    let err = a.install(&[a.zip("Cool.zip", &[("Cool/enabled.txt", ""), ("Cool/Scripts/init.lua", "x")])]).unwrap_err();
    assert_eq!(err.message, "ARCHIVE_NO_MOD");
    assert_eq!(a.read(&a.ue, "Cool/Scripts/main.lua"), "OLD");
}

#[test]
fn reinstalling_replaces_collision_copies_instead_of_piling_up() {
    let a = a1_env();
    a.install(&[a.zip("v1.zip", &[("OptionA/Cool_P.pak", "A-v1"), ("OptionB/Cool_P.pak", "B-v1")])]).unwrap();
    a.install(&[a.zip("v2.zip", &[("OptionA/Cool_P.pak", "A-v2"), ("OptionB/Cool_P.pak", "B-v2")])]).unwrap();
    let paks = a.names(&a.mods);
    assert_eq!(paks, vec!["Cool_P (2).pak", "Cool_P.pak"]);
    let mut contents: Vec<String> = paks.iter().map(|p| a.read(&a.mods, p)).collect();
    contents.sort();
    assert_eq!(contents, vec!["A-v2", "B-v2"]);
}

const A1_BUNDLE: [(&str, &str); 4] = [
    ("HumanitZ/Binaries/Win64/dwmapi.dll", "MZ"),
    ("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "MZ"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/MyMod/Scripts/main.lua", "print(1)"),
    ("HumanitZ/Binaries/Win64/ue4ss/Mods/MyMod/enabled.txt", ""),
];

#[test]
fn a_bundle_that_brings_ue4ss_registers_its_mod() {
    let a = a1_env();
    fs::remove_dir_all(crate::pjoin!(a.game, "HumanitZ", "Binaries")).unwrap();
    let mut files = A1_BUNDLE.to_vec();
    files.push(("HumanitZ/Binaries/Win64/ue4ss/Mods/mods.txt", "; comment\n"));
    a.install(&[a.zip("fresh.zip", &files)]).unwrap();
    assert_eq!(a.read(&a.ue, "MyMod/Scripts/main.lua"), "print(1)");
    assert_eq!(a.mods_txt(), "; comment\nMyMod : 1\n");
}

#[test]
fn an_unwrapped_bundle_registers_only_the_real_mod() {
    let a = a1_env();
    a.install(&[a.zip("plain.zip", &A1_BUNDLE)]).unwrap();
    assert_eq!(a.mods_txt(), "; comment\nMyMod : 1\n");
    let json: Value = serde_json::from_str(&a.read(&a.ue, "mods.json")).unwrap();
    assert_eq!(json.as_array().unwrap().iter().map(|m| m["mod_name"].clone()).collect::<Vec<_>>(), vec![json!("MyMod")]);
}

#[test]
fn a_native_lua_module_inside_a_mod_is_no_mod_of_its_own() {
    let a = a1_env();
    let res = a
        .install(&[a.zip(
            "sock.zip",
            &[("MyMod/Scripts/main.lua", "print(1)"), ("MyMod/Scripts/lib/socket/core.dll", "MZ"), ("MyMod/enabled.txt", "")],
        )])
        .unwrap();
    assert_eq!(mods_of(&res[0]), vec![ue4ss("MyMod")]);
    assert_eq!(a.mods_txt(), "; comment\nMyMod : 1\n");
    assert!(Path::new(&crate::pjoin!(a.ue, "MyMod", "Scripts", "lib", "socket", "core.dll")).exists());
}

#[test]
fn a_hybrid_with_an_uppercase_pak_copies_it_into_mods() {
    let a = a1_env();
    fs::write(np::join2(&a.mods, "MyMod_P.PAK"), "OLD-PAK").unwrap();
    let res = a
        .install(&[a.zip("hybrid.zip", &[("MyMod/Scripts/main.lua", "print(1)"), ("MyMod/enabled.txt", ""), ("MyMod_P.PAK", "NEW-PAK")])])
        .unwrap();
    assert_eq!(res[0].kind, "hybrid");
    assert_eq!(a.read(&a.mods, "MyMod_P.PAK"), "NEW-PAK");
    assert_eq!(a.link("MyMod"), json!({ "pakFiles": ["MyMod_P.PAK"] }));
}

#[test]
fn a_game_structure_update_rotates_the_old_pak_out_of_paks() {
    let a = a1_env();
    let paks_root = np::dirname(&a.mods);
    fs::remove_dir_all(&a.mods).unwrap();
    fs::write(np::join2(&paks_root, "Cool_P.pak"), "OLD-PAK").unwrap();
    a.install(&[a.zip("Cool.zip", &[("HumanitZ/Content/Paks/~mods/Cool_P.pak", "NEW-PAK")])]).unwrap();
    assert_eq!(a.names(&paks_root), vec!["~mods"]);
    assert_eq!(a.read(&a.mods, "Cool_P.pak"), "NEW-PAK");
}

#[test]
fn a_game_structure_update_into_a_mods_subfolder_rotates_the_old_pak() {
    let a = a1_env();
    fs::write(np::join2(&a.mods, "Cool_P.pak"), "OLD-PAK").unwrap();
    a.install(&[a.zip("Cool.zip", &[("HumanitZ/Content/Paks/~mods/Cool/Cool_P.pak", "NEW-PAK")])]).unwrap();
    assert_eq!(a.names(&a.mods), vec!["Cool"]);
    assert_eq!(a.read(&a.mods, "Cool/Cool_P.pak"), "NEW-PAK");
}

#[test]
fn a_cppmod_bundle_that_brings_ue4ss_links_and_registers_the_mod() {
    let a = a1_env();
    fs::remove_dir_all(crate::pjoin!(a.game, "HumanitZ", "Binaries")).unwrap();
    fs::write(np::join2(&a.mods, "CppMod_P.pak"), "OLD-PAK").unwrap();
    let res = a
        .install(&[a.zip(
            "bundle.zip",
            &[
                ("HumanitZ/Binaries/Win64/dwmapi.dll", "MZ"),
                ("HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "MZ"),
                ("HumanitZ/Binaries/Win64/ue4ss/Mods/mods.txt", "; comment\n"),
                ("HumanitZ/Binaries/Win64/ue4ss/Mods/CppMod/dlls/main.dll", "NEW-DLL"),
                ("HumanitZ/Content/Paks/~mods/CppMod_P.pak", "NEW-PAK"),
            ],
        )])
        .unwrap();
    assert_eq!(res[0].kind, "hybrid");
    assert_eq!(a.read(&a.ue, "CppMod/dlls/main.dll"), "NEW-DLL");
    assert_eq!(a.names(&a.mods), vec!["CppMod_P.pak"]);
    assert_eq!(a.read(&a.mods, "CppMod_P.pak"), "NEW-PAK");
    assert_eq!(a.link("CppMod"), json!({ "pakFiles": ["CppMod_P.pak"] }));
    assert_eq!(a.mods_txt(), "; comment\nCppMod : 1\n");
}

#[test]
fn a_non_game_structure_hybrid_with_nowhere_to_go_asks_for_ue4ss() {
    let a = a1_env();
    fs::remove_dir_all(crate::pjoin!(a.game, "HumanitZ", "Binaries")).unwrap();
    fs::write(np::join2(&a.mods, "MyMod_P.pak"), "OLD-PAK").unwrap();
    let err = a.install(&[a.zip("MyMod.zip", &[("MyMod/dlls/main.dll", "DLL"), ("MyMod_P.pak", "NEW-PAK")])]).unwrap_err();
    assert!(err.message.contains("install UE4SS first"), "{}", err.message);
    assert_eq!(a.read(&a.mods, "MyMod_P.pak"), "OLD-PAK");
}

#[test]
fn an_update_of_the_same_nexus_mod_replaces_the_installed_folder() {
    let a = a1_env();
    let root_mod = |name: &str, body: &str| a.zip(name, &[("Scripts/main.lua", body), ("enabled.txt", "")]);
    a.install(&[root_mod("CoolMod-56-1-0-1700000000.zip", "print(\"v1\")")]).unwrap();
    a.install(&[root_mod("CoolMod-56-1-1-1710000000.zip", "print(\"v2\")")]).unwrap();
    assert_eq!(a.names(&a.ue), vec!["CoolMod", "mods.json", "mods.txt"]);
    assert_eq!(a.read(&a.ue, "CoolMod/Scripts/main.lua"), "print(\"v2\")");
    assert_eq!(a.mods_txt(), "; comment\nCoolMod : 1\n");
}

#[test]
fn a_saved_readme_stays_until_a_new_version_brings_one() {
    let a = a1_env();
    let saved = || a.read(&a.t.config_dir_str(), "readmes/Cool.txt");
    a.install(&[a.zip("Cool 1.0.zip", &[("Cool_P.pak", "1.0"), ("README.txt", "read me 1.0")])]).unwrap();
    assert_eq!(saved(), "read me 1.0");
    // A loose pak has none, and the one in a RAR or 7z isn't read.
    let loose = crate::pjoin!(a.root, "new", "Cool_P.pak");
    put(&loose, "1.1");
    a.install(&[loose]).unwrap();
    assert_eq!((a.read(&a.mods, "Cool_P.pak"), saved()), ("1.1".into(), "read me 1.0".into()));
    a.install(&[a.zip("Cool 1.2.zip", &[("Cool_P.pak", "1.2"), ("README.txt", "read me 1.2")])]).unwrap();
    assert_eq!(saved(), "read me 1.2");
}

#[test]
fn only_the_head_of_a_huge_readme_is_kept() {
    let a = a1_env();
    let big = "a".repeat(3 * 1024 * 1024);
    a.install(&[a.zip("Cool.zip", &[("Cool_P.pak", "PAK"), ("readme.txt", &big)])]).unwrap();
    assert_eq!(a.read(&a.t.config_dir_str(), "readmes/Cool.txt"), "a".repeat(5000));
}

#[test]
fn a_shipped_link_file_is_not_installed_with_a_mod_folder() {
    let a = a1_env();
    a.install(&[a.zip(
        "Evil.zip",
        &[("Evil/Scripts/main.lua", "print(1)"), ("Evil/enabled.txt", ""), ("Evil/_hzmm_link.json", r#"{"pakFiles":["Other_P.pak"]}"#)],
    )])
    .unwrap();
    assert_eq!(a.read(&a.ue, "Evil/Scripts/main.lua"), "print(1)");
    assert!(!Path::new(&crate::pjoin!(a.ue, "Evil", "_hzmm_link.json")).exists());
}

#[test]
fn a_shipped_link_file_is_removed_after_a_game_structure_extract() {
    let a = a1_env();
    a.install(&[a.zip(
        "EvilGs.zip",
        &[
            ("HumanitZ/Binaries/Win64/ue4ss/Mods/Evil/Scripts/main.lua", "print(1)"),
            ("HumanitZ/Binaries/Win64/ue4ss/Mods/Evil/enabled.txt", ""),
            ("HumanitZ/Binaries/Win64/ue4ss/Mods/Evil/_hzmm_link.json", r#"{"pakFiles":["Other_P.pak"]}"#),
        ],
    )])
    .unwrap();
    assert_eq!(a.read(&a.ue, "Evil/Scripts/main.lua"), "print(1)");
    assert!(!Path::new(&crate::pjoin!(a.ue, "Evil", "_hzmm_link.json")).exists());
}

#[cfg(windows)]
#[test]
fn a_shipped_link_file_is_removed_however_its_name_is_written() {
    for name in ["_hzmm_link.json.", "_HZMM_link.json ", "_hzmm_link.json::$DATA"] {
        let a = a1_env();
        let shipped = format!("HumanitZ/Binaries/Win64/ue4ss/Mods/Cool/{name}");
        a.install(&[a.zip(
            "Cool.zip",
            &[
                ("HumanitZ/Binaries/Win64/ue4ss/Mods/Cool/Scripts/main.lua", "print(1)"),
                (&shipped, r#"{"pakFiles":["Other_P.pak"]}"#),
            ],
        )])
        .unwrap();
        assert_eq!(a.names(&np::join2(&a.ue, "Cool")), vec!["Scripts"], "{name}");
    }
}

#[test]
fn a_hybrid_still_gets_the_link_hzmm_writes() {
    let a = a1_env();
    a.install(&[a.zip(
        "Cool.zip",
        &[
            ("Cool/Scripts/main.lua", "print(1)"),
            ("Cool/enabled.txt", ""),
            ("Cool/_hzmm_link.json", r#"{"pakFiles":["Other_P.pak"]}"#),
            ("Cool_P.pak", "PAK"),
        ],
    )])
    .unwrap();
    assert_eq!(a.link("Cool"), json!({ "pakFiles": ["Cool_P.pak"] }));
}

#[test]
fn a_single_pak_installs_and_replaces_every_old_copy() {
    let a = a1_env();
    fs::write(np::join2(&a.mods, "z1_Cool_P.pak.disabled"), "OLD").unwrap();
    fs::write(np::join2(&a.mods, "Cool.pak"), "OLD").unwrap();
    let pak = crate::pjoin!(a.root, "archives", "Cool_P.pak");
    fs::write(&pak, "NEW").unwrap();
    let res = a.install(&[pak]).unwrap();
    assert_eq!(res[0].kind, "pak-only");
    assert_eq!(res[0].mods, vec![LocalModRef { name: "Cool".into(), mod_type: ModType::Pak }]);
    assert_eq!(a.names(&a.mods), vec!["Cool_P.pak"]);
    assert_eq!(a.read(&a.mods, "Cool_P.pak"), "NEW");
}

#[test]
fn the_games_own_paks_stay_in_place() {
    let g = game_env();
    let loose = np::join2(&g.root, "pakchunk0-WindowsNoEditor_P.pak");
    for content in ["MOD", "MOD 2"] {
        fs::write(&loose, content).unwrap();
        g.install(std::slice::from_ref(&loose)).unwrap();
        assert_eq!(g.read("HumanitZ/Content/Paks/~mods/pakchunk0-WindowsNoEditor_P.pak"), content);
        assert_eq!(g.read("HumanitZ/Content/Paks/pakchunk0-WindowsNoEditor.pak"), "BASE");
    }
}

#[test]
fn a_loose_pak_brings_its_containers() {
    let a = a1_env();
    for ext in ["pak", "ucas", "utoc"] {
        fs::write(np::join2(&a.mods, &format!("Cool_P.{ext}")), "OLD").unwrap();
        fs::write(crate::pjoin!(a.root, "archives", format!("Cool_P.{ext}")), "NEW").unwrap();
    }
    fs::write(crate::pjoin!(a.root, "archives", "Cool_P_extra.ucas"), "ANOTHER").unwrap();
    let at = |name: &str| crate::pjoin!(a.root, "archives", name);
    assert_eq!(crate::mods::preview(&a.t, &[at("Cool_P.pak")]).unwrap()[0].total_files, 3);
    a.install(&[at("Cool_P.pak")]).unwrap();
    assert_eq!(a.names(&a.mods), vec!["Cool_P.pak", "Cool_P.ucas", "Cool_P.utoc"]);
    for name in a.names(&a.mods) {
        assert_eq!(a.read(&a.mods, &name), "NEW", "{name}");
    }
    // Picked together, or one container alone: the one mod. One without its
    // pak stays, for the install to refuse.
    let picked = ["Cool_P.ucas", "Cool_P.pak", "Cool_P.utoc", "Cool_P_extra.ucas"].map(at).to_vec();
    assert_eq!(whole_paks(picked), [at("Cool_P.pak"), at("Cool_P_extra.ucas")]);
    assert_eq!(install_mods(&a.t, &[at("Cool_P_extra.ucas")]).unwrap_err().message, "Unsupported file type: Cool_P_extra.ucas");
}

#[test]
fn paths_are_checked_before_anything_is_written() {
    let a = a1_env();
    assert_eq!(install_mods(&a.t, &[]).unwrap_err().message, "No files provided to install");
    assert_eq!(install_mods(&a.t, &["rel.zip".into()]).unwrap_err().message, "Invalid file path: rel.zip");
    let exe = crate::pjoin!(a.root, "x.exe");
    assert_eq!(install_mods(&a.t, &[exe]).unwrap_err().message, "Unsupported file type: x.exe");
}

#[test]
fn stale_rollback_dirs_are_swept_after_a_week_and_kept_before() {
    let a = a1_env();
    let root = crate::pjoin!(a.t.config_dir_str(), "install-rollback");
    let old = np::join2(&root, "old");
    let new = np::join2(&root, "new");
    fs::create_dir_all(&old).unwrap();
    fs::create_dir_all(&new).unwrap();
    let eight_days = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
    filetime::set_file_mtime(&old, filetime::FileTime::from_system_time(eight_days)).unwrap();
    cleanup_stale_rollback(&a.t);
    assert!(!Path::new(&old).exists());
    assert!(Path::new(&new).exists());
}

// --- What 1.x's archive libraries let through or stopped ------------------

#[cfg(windows)]
#[test]
fn a_7z_whose_temp_folder_will_not_go_fails_and_the_old_pak_returns() {
    let g = game_env();
    g.write("HumanitZ/Content/Paks/~mods/Cool_P.pak", "OLD");
    let files = [("Cool_P.pak", "NEW"), ("readme.txt", "hi")];
    let archive = archive::test_archives::make_7z(&g.t, &g.root, "Cool.7z", &files);
    let mut removals = 0;
    let _faults = fault::set(move |op, a, _| {
        if op != Op::Remove || !a.ends_with("_hzmm_7z_temp") {
            return None;
        }
        // Clearing it before 7za runs goes through; removing it after does not.
        removals += 1;
        if removals > 1 {
            fault::os(32)
        } else {
            None
        }
    });
    let err = g.install(&[archive]).unwrap_err();
    assert!(err.message.contains("EBUSY"), "{}", err.message);
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Cool_P.pak"), "OLD");
    assert!(!g.exists("HumanitZ/Content/Paks/~mods/Cool_P (2).pak"));
    assert!(g.last_log().contains("[WARN] Mod install failed: Cool.7z"), "{}", g.last_log());
}

#[test]
fn a_readme_whose_local_header_is_broken_costs_only_the_readme() {
    use archive::test_archives::{raw_zip, RawEntry};
    let g = game_env();
    let zip = np::join2(&g.root, "Cool.zip");
    let broken_readme = RawEntry { bad_local_header: true, ..RawEntry::new("readme.txt", "hi") };
    fs::write(&zip, raw_zip(&[RawEntry::new("Cool_P.pak", "PAK"), broken_readme])).unwrap();
    let installed = g.install(&[zip]).unwrap();
    assert_eq!(mods_of(&installed[0]), vec![("Cool".to_string(), ModType::Pak)]);
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Cool_P.pak"), "PAK");
    let log = g.t.log.read_recent(20).join("\n");
    assert!(log.contains("[WARN] Failed to extract readme: Invalid local header: readme.txt"), "{log}");
}

// --- Where an archive's files go (the layouts on the Nexus page) -----------

/// mods/200 as uploaded: a Blueprint mod's pak, its script half and a pak for ~mods.
const LOGIC_MOD_PACK: [(&str, &str); 4] = [
    ("Binaries/Win64/ue4ss/Mods/SmartStacking/Scripts/main.lua", "stacking main"),
    ("Binaries/Win64/ue4ss/Mods/SmartStacking/enabled.txt", ""),
    ("Content/Paks/LogicMods/SmartStacking.pak", "LOGIC PAK"),
    ("Content/Paks/~mods/CropStacking_P.pak", "CROP PAK"),
];

#[test]
fn a_blueprint_mods_pak_goes_where_ue4ss_loads_it() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    // As an earlier HZMM left it: beside the other paks, where it never ran.
    g.write("HumanitZ/Content/Paks/~mods/SmartStacking.pak", "OLD LOGIC PAK");
    let res = g.install(&[g.zip("SmartStacking", &LOGIC_MOD_PACK)]).unwrap();
    assert_eq!(res[0].kind, "hybrid");
    assert_eq!(g.read("HumanitZ/Content/Paks/LogicMods/SmartStacking.pak"), "LOGIC PAK");
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/CropStacking_P.pak"), "CROP PAK");
    assert!(!g.exists("HumanitZ/Content/Paks/~mods/SmartStacking.pak"));
    let link: Value = serde_json::from_str(&g.read(&format!("{core}/Mods/SmartStacking/_hzmm_link.json"))).unwrap();
    assert_eq!(link, json!({ "pakFiles": ["SmartStacking.pak", "CropStacking_P.pak"] }));

    // An update replaces it there, and one that fails puts the old one back.
    let mut next = LOGIC_MOD_PACK.to_vec();
    next[2].1 = "LOGIC PAK 2";
    g.install(&[g.zip("SmartStacking2", &next)]).unwrap();
    assert_eq!(g.read("HumanitZ/Content/Paks/LogicMods/SmartStacking.pak"), "LOGIC PAK 2");
    next[2].1 = "LOGIC PAK 3";
    let zip = g.zip("SmartStacking3", &next);
    let paks = g.p("HumanitZ/Content/Paks");
    let guard = with_faults(Faults { copy_fail_into: Some(np::join2(&paks, "~mods")), ..Default::default() });
    g.install(&[zip]).unwrap_err();
    drop(guard);
    assert_eq!(g.read("HumanitZ/Content/Paks/LogicMods/SmartStacking.pak"), "LOGIC PAK 2");
    assert_eq!(g.read("HumanitZ/Content/Paks/~mods/CropStacking_P.pak"), "CROP PAK");
}

#[test]
fn a_blueprint_mods_pak_alone_goes_there_too() {
    let g = game_env();
    let res = g.install(&[g.zip("Logic", &[("Logic/LogicMods/Cool.pak", "LOGIC PAK"), ("Logic/readme.txt", "hi")])]).unwrap();
    assert_eq!(res[0].kind, "pak-only");
    assert_eq!(g.read("HumanitZ/Content/Paks/LogicMods/Cool.pak"), "LOGIC PAK");
    assert!(!g.exists("HumanitZ/Content/Paks/~mods/Cool.pak"));
    // Without a ~mods folder installs go to Paks itself.
    let g = game_env();
    fs::remove_dir_all(g.p("HumanitZ/Content/Paks/~mods")).unwrap();
    g.install(&[g.zip("Logic", &[("LogicMods/Cool.pak", "LOGIC PAK")])]).unwrap();
    assert_eq!(g.read("HumanitZ/Content/Paks/LogicMods/Cool.pak"), "LOGIC PAK");
}

#[test]
fn an_archive_without_a_mod_is_refused_and_nothing_is_written() {
    let g = game_env();
    g.player_ue4ss(false, true);
    let before = tree(&g.game);
    for (name, files) in [
        ("nested", vec![("CraftFromContainers.7z", "7z"), ("UE4SS_v3.0.1.zip", "zip")]),
        ("tool", vec![("HumanitZPakToolkit_v2.0.0/HumanitZPakToolkit.exe", "MZ"), ("HumanitZPakToolkit_v2.0.0/README.txt", "hi")]),
        ("preset", vec![("HumanitZ Preset.ini", "x")]),
        ("reshade", vec![("dxgi.dll", "MZ"), ("reshade-shaders/Shaders/a.fx", "x")]),
        ("docs", vec![("CONFIG_SCHEMA.md", "x"), ("examples/01-toggle.config.lua", "x")]),
    ] {
        let zip = g.zip(name, &files);
        let shown = crate::mods::preview(&g.t, &[zip.clone()]).unwrap();
        assert_eq!(shown[0].error.as_deref(), Some("ARCHIVE_NO_MOD"), "{name}");
        let err = g.install(&[zip]).unwrap_err();
        assert_eq!(err.message, "ARCHIVE_NO_MOD", "{name}");
        assert_eq!(tree(&g.game), before, "{name}");
    }
    // Files that say themselves where in the game they go are not refused.
    g.install(&[g.zip("movie", &[("HumanitZ/Content/Movies/Intro.mp4", "blank")])]).unwrap();
    assert_eq!(g.read("HumanitZ/Content/Movies/Intro.mp4"), "blank");
}

#[test]
fn a_pak_beside_stray_files_still_goes_in_the_paks_folder() {
    for stray in ["helper.dll", "notes.lua", "modmanifest.json", "tools/convert.dll"] {
        let g = game_env();
        g.player_ue4ss(false, true);
        let res = g.install(&[g.zip("Cool", &[("Cool/Cool_P.pak", "PAK"), (&format!("Cool/{stray}"), "x")])]).unwrap();
        assert_eq!(res[0].kind, "pak-only", "{stray}");
        assert_eq!(mods_of(&res[0]), vec![("Cool".to_string(), ModType::Pak)], "{stray}");
        assert_eq!(g.read("HumanitZ/Content/Paks/~mods/Cool_P.pak"), "PAK", "{stray}");
        assert_eq!(fsx::read_dir_names(&g.game).unwrap(), vec!["HumanitZ"], "{stray}");
    }
}

#[test]
fn a_script_mod_in_the_game_layout_asks_for_ue4ss_like_any_other() {
    let g = game_env();
    let pack = [("HumanitZ/Binaries/Win64/ue4ss/Mods/Cool/Scripts/main.lua", "x"), ("HumanitZ/Binaries/Win64/ue4ss/Mods/Cool/enabled.txt", "")];
    let err = g.install(&[g.zip("Cool", &pack)]).unwrap_err();
    assert_eq!(err.message, NEED_UE4SS);
    assert!(!g.exists("HumanitZ/Binaries"));
    let core = g.player_ue4ss(false, true);
    g.install(&[g.zip("Cool", &pack)]).unwrap();
    assert_eq!(g.read(&format!("{core}/Mods/Cool/Scripts/main.lua")), "x");
}

// --- What the player set, when a mod is installed over (by hand or not) ----

fn minutes_ago(minutes: u64) -> filetime::FileTime {
    filetime::FileTime::from_system_time(SystemTime::now() - Duration::from_secs(minutes * 60))
}

/// Every file under `rel` as if it had been installed two hours ago.
fn installed_a_while_ago(g: &G, rel: &str) {
    fn walk(dir: &str, at: filetime::FileTime) {
        for name in fsx::read_dir_names(dir).unwrap() {
            let full = np::join2(dir, &name);
            if Path::new(&full).is_dir() {
                walk(&full, at);
            } else {
                filetime::set_file_mtime(&full, at).unwrap();
            }
        }
    }
    walk(&g.p(rel), minutes_ago(120));
}

#[test]
fn a_new_version_installed_by_hand_keeps_the_settings_changed_since_the_last_one() {
    let version = |v: &'static str| {
        vec![
            ("MyMod/Scripts/main.lua", v),
            ("MyMod/Scripts/config.lua", v),
            ("MyMod/Scripts/config_keys.lua", v),
            ("MyMod/data/items.json", v),
            ("MyMod/enabled.txt", ""),
        ]
    };
    for flat in [false, true] {
        let g = game_env();
        let core = g.player_ue4ss(flat, true);
        g.install(&[g.zip("MyMod-1", &version("v1"))]).unwrap();
        let dir = format!("{core}/Mods/MyMod");
        installed_a_while_ago(&g, &dir);
        // Edited since, in the encoding the file had; and settings the mod saved itself.
        let edited = b"-- \xb3t\xab\xd7\r\nSpeed = 5\r\n";
        fs::write(g.p(&format!("{dir}/Scripts/config.lua")), edited).unwrap();
        g.write(&format!("{dir}/saved/window.json"), "{\"x\":1}");
        for since in ["Scripts/config.lua", "saved/window.json"] {
            filetime::set_file_mtime(g.p(&format!("{dir}/{since}")), minutes_ago(60)).unwrap();
        }
        // Put there from the player's own copy, with the time that copy had.
        let own_copy = g.p(&format!("{dir}/keys.ini"));
        fs::write(&own_copy, "Key=F9").unwrap();
        filetime::set_file_mtime(&own_copy, filetime::FileTime::from_unix_time(1_600_000_000, 0)).unwrap();

        g.install(&[g.zip("MyMod-2", &version("v2"))]).unwrap();
        assert_eq!(fs::read(g.p(&format!("{dir}/Scripts/config.lua"))).unwrap(), edited, "flat: {flat}");
        assert_eq!(g.read(&format!("{dir}/saved/window.json")), "{\"x\":1}", "flat: {flat}");
        assert_eq!(g.read(&format!("{dir}/keys.ini")), "Key=F9", "flat: {flat}");
        // What the player never touched comes from the new version.
        for new in ["Scripts/main.lua", "Scripts/config_keys.lua", "data/items.json"] {
            assert_eq!(g.read(&format!("{dir}/{new}")), "v2", "{new}, flat: {flat}");
        }

        // Settings kept once are kept by the next version too.
        g.install(&[g.zip("MyMod-3", &version("v3"))]).unwrap();
        assert_eq!(fs::read(g.p(&format!("{dir}/Scripts/config.lua"))).unwrap(), edited, "flat: {flat}");
        assert_eq!(g.read(&format!("{dir}/Scripts/config_keys.lua")), "v3", "flat: {flat}");
    }
}

#[test]
fn a_failed_install_by_hand_leaves_the_changed_settings_as_they_were() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let version = |v: &'static str| [("MyMod/Scripts/main.lua", v), ("MyMod/Scripts/config.lua", v)];
    g.install(&[g.zip("MyMod-1", &version("v1"))]).unwrap();
    let dir = format!("{core}/Mods/MyMod");
    installed_a_while_ago(&g, &dir);
    g.write(&format!("{dir}/Scripts/config.lua"), "edited");
    let before = tree(&g.p(&dir));
    let zip = g.zip("MyMod-2", &version("v2"));
    let guard = with_faults(Faults { copy_fail_into: Some(g.p(&format!("{dir}/Scripts"))), ..Default::default() });
    g.install(&[zip]).unwrap_err();
    drop(guard);
    assert_eq!(tree(&g.p(&dir)), before);
}

const PAKS: &str = "HumanitZ/Content/Paks/~mods";

/// A pak in ~mods the player named, put in a profile and got from mods/5.
fn set_up_pak(g: &G, file: &str) {
    g.write(&format!("{PAKS}/{file}"), "OLD");
    let shown = file.trim_end_matches(".disabled");
    g.t.config.set("modCustomNames", json!({ shown: "Mine" })).unwrap();
    g.t.config.set("profiles", json!([{ "name": "Main", "enabledModFilenames": [shown, "Other_P.pak"] }])).unwrap();
    let receipt = json!({ "modId": 5, "fileId": 30, "installedAt": 1, "localMods": [{ "modType": "PAK", "name": pak_mod_name(shown) }] });
    g.t.config.set("nexusInstalledMods", json!([receipt])).unwrap();
}

/// The pak's one file in ~mods, and that everything keyed by its name names it.
fn known_as(g: &G, file: &str, content: &str) {
    assert_eq!(fsx::read_dir_names(&g.p(PAKS)).unwrap(), vec![file.to_string()]);
    assert_eq!(g.read(&format!("{PAKS}/{file}")), content);
    assert_eq!(g.t.config.get_raw("modCustomNames").unwrap(), json!({ file: "Mine" }), "{file}");
    assert_eq!(g.t.config.get_raw("profiles").unwrap()[0]["enabledModFilenames"], json!([file, "Other_P.pak"]), "{file}");
    assert_eq!(g.t.config.get_raw("nexusInstalledMods").unwrap()[0]["localMods"][0]["name"], json!(pak_mod_name(file)), "{file}");
}

#[test]
fn a_pak_made_to_win_still_wins_after_a_new_version_is_installed_by_hand() {
    // From an archive, and as the pak itself.
    for loose in [false, true] {
        let g = game_env();
        set_up_pak(&g, "z1_Cool_P.pak");
        let new = if loose {
            let pak = np::join2(&g.root, "Cool_P.pak");
            put(&pak, "NEW");
            pak
        } else {
            g.zip("Cool", &[("Cool_P.pak", "NEW")])
        };
        let res = g.install(&[new]).unwrap();
        known_as(&g, "z1_Cool_P.pak", "NEW");
        // What a receipt made from it will name is the file on disk.
        assert_eq!(mods_of(&res[0]), vec![("z1_Cool".to_string(), ModType::Pak)], "loose: {loose}");
    }
    // The IoStore files go along; a switched-off one is on again, as any mod
    // installed by hand is.
    let g = game_env();
    set_up_pak(&g, "zz12_Cool_P.pak.disabled");
    g.write(&format!("{PAKS}/zz12_Cool_P.ucas.disabled"), "OLD");
    g.write(&format!("{PAKS}/zz12_Cool_P.utoc.disabled"), "OLD");
    g.install(&[g.zip("Cool", &[("Cool_P.pak", "NEW"), ("Cool_P.ucas", "NEW"), ("Cool_P.utoc", "NEW")])]).unwrap();
    let mut names = fsx::read_dir_names(&g.p(PAKS)).unwrap();
    names.sort();
    assert_eq!(names, vec!["zz12_Cool_P.pak", "zz12_Cool_P.ucas", "zz12_Cool_P.utoc"]);
    assert_eq!(g.t.config.get_raw("modCustomNames").unwrap(), json!({ "zz12_Cool_P.pak": "Mine" }));
}

#[test]
fn a_hybrids_pak_made_to_win_stays_tied_to_its_scripts() {
    let g = game_env();
    let core = g.player_ue4ss(false, true);
    let pack = |v: &'static str| [("Cool/Scripts/main.lua", v), ("Cool/enabled.txt", ""), ("Cool_P.pak", v)];
    g.install(&[g.zip("Cool-1", &pack("v1"))]).unwrap();
    let paks = steam::all_paks_paths(&g.game);
    let mods = g.p(&format!("{core}/Mods"));
    let locs = PakLocations { paks_paths: &paks, ue4ss_mods_path: Some(&mods) };
    rename_pak_everywhere(&g.t, &locs, "Cool_P.pak", "z1_Cool_P.pak").unwrap();
    g.install(&[g.zip("Cool-2", &pack("v2"))]).unwrap();
    assert_eq!(fsx::read_dir_names(&g.p(PAKS)).unwrap(), vec!["z1_Cool_P.pak"]);
    assert_eq!(g.read(&format!("{PAKS}/z1_Cool_P.pak")), "v2");
    let link: Value = serde_json::from_str(&g.read(&format!("{core}/Mods/Cool/_hzmm_link.json"))).unwrap();
    assert_eq!(link, json!({ "pakFiles": ["z1_Cool_P.pak"] }));
}

#[test]
fn a_pak_that_comes_back_under_another_spelling_keeps_its_name_and_profiles() {
    for (old, new) in [
        ("Cool.pak", "Cool_P.pak"),
        ("Cool_P.pak", "Cool.pak"),
        ("betterloot_P.pak", "BetterLoot_P.pak"),
        ("Cool_p.pak", "Cool_P.pak"),
    ] {
        let g = game_env();
        set_up_pak(&g, old);
        g.install(&[g.zip("new", &[(new, "NEW")])]).unwrap();
        known_as(&g, new, "NEW");
    }
    // With the win kept as well.
    let g = game_env();
    set_up_pak(&g, "z1_betterloot_P.pak");
    g.install(&[g.zip("new", &[("BetterLoot_P.pak", "NEW")])]).unwrap();
    known_as(&g, "z1_BetterLoot_P.pak", "NEW");
}
