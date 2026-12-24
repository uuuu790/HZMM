// Ported from tests/ipc/ue4ss-repair.test.js, ue4ss-local-status.test.js and
// the UE4SS sections of bugfix-E-game-env.test.js (gids 52-55, 59).

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::fault::{self, Op};
use crate::mods_registry::read_ue4ss_enabled_names;
use crate::net::fake::Reply;
use crate::test_util::{log_text, zip_bytes};
use regex::Regex;

fn write_at(base: &str, rel: &str, content: &str) {
    let full = np::join2(base, rel);
    fs::create_dir_all(np::dirname(&full)).unwrap();
    fs::write(full, content).unwrap();
}

/// A stored (uncompressed) zip; `bad_crc` records a wrong CRC, so that entry
/// fails to extract after the ones before it were written.
fn stored_zip(entries: &[(&str, &str, bool)]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    let (mut locals, mut central) = (Vec::new(), Vec::new());
    for (name, data, bad_crc) in entries {
        let (name, data) = (name.as_bytes(), data.as_bytes());
        let crc = if *bad_crc { crc32(data) ^ 0xFFFF_FFFF } else { crc32(data) };
        let offset = locals.len() as u32;
        let mut lh = vec![0u8; 30];
        lh[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        lh[4..6].copy_from_slice(&20u16.to_le_bytes());
        lh[14..18].copy_from_slice(&crc.to_le_bytes());
        lh[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
        lh[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
        lh[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        locals.extend(lh);
        locals.extend(name);
        locals.extend(data);
        let mut cd = vec![0u8; 46];
        cd[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd[4..6].copy_from_slice(&20u16.to_le_bytes());
        cd[6..8].copy_from_slice(&20u16.to_le_bytes());
        cd[16..20].copy_from_slice(&crc.to_le_bytes());
        cd[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
        cd[24..28].copy_from_slice(&(data.len() as u32).to_le_bytes());
        cd[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        cd[42..46].copy_from_slice(&offset.to_le_bytes());
        central.extend(cd);
        central.extend(name);
    }
    let mut eocd = vec![0u8; 22];
    eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd[8..10].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    eocd[10..12].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    eocd[12..16].copy_from_slice(&(central.len() as u32).to_le_bytes());
    eocd[16..20].copy_from_slice(&(locals.len() as u32).to_le_bytes());
    [locals, central, eocd].concat()
}

/// The hook fails `op` on paths matching `pattern` (case-insensitive) with `code`.
fn failing(op: Op, pattern: &str, on_target: bool, code: i32) -> fault::Guard {
    let re = Regex::new(&format!("(?i){pattern}")).unwrap();
    fault::set(move |o, a, b| {
        let path = if on_target { b.unwrap_or_default() } else { a };
        (o == op && re.is_match(path)).then(|| fault::os(code)).flatten()
    })
}

// --- ue4ss-repair.test.js ----------------------------------------------------------

const STOCK_TXT: &str = "ConsoleEnablerMod : 1\nBPModLoaderMod : 1\n\n; Built-in keybinds, do not move up!\nKeybinds : 1\n";
const PLAYER_TXT: &str = "ConsoleEnablerMod : 0\nMyMod : 1\n\n; Built-in keybinds, do not move up!\nKeybinds : 1\n";

fn stock_json() -> String {
    fsx::json_string(
        &json!([
            { "mod_name": "ConsoleEnablerMod", "mod_enabled": true },
            { "mod_name": "BPModLoaderMod", "mod_enabled": true },
            { "mod_name": "Keybinds", "mod_enabled": true },
        ]),
        4,
    )
}

/// An experimental-layout UE4SS release, shape for shape.
fn release() -> Vec<(String, String)> {
    [
        ("dwmapi.dll", "NEW-PROXY".to_string()),
        ("ue4ss/UE4SS.dll", "NEW-UE4SS".into()),
        ("ue4ss/UE4SS-settings.ini", "stock settings".into()),
        ("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua", "helpers".into()),
        ("ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "stock bpml".into()),
        ("ue4ss/Mods/Keybinds/Scripts/main.lua", "stock keybinds".into()),
        ("ue4ss/Mods/mods.txt", STOCK_TXT.into()),
        ("ue4ss/Mods/mods.json", stock_json()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

struct Repair {
    t: TestCore,
    root: String,
    win64: String,
}

#[derive(PartialEq)]
enum PlayerMods {
    Full,
    NoShared,
    None,
}

fn repair() -> Repair {
    let t = test_core();
    let root = t.root_str();
    let game = np::join2(&root, "HumanitZ");
    let win64 = crate::pjoin!(game, "HumanitZ", "Binaries", "Win64");
    fs::create_dir_all(&win64).unwrap();
    t.config.set("gamePath", json!(game)).unwrap();
    t.config.set("ue4ssVersion", json!("experimental-latest")).unwrap();
    Repair { t, root, win64 }
}

impl Repair {
    fn write(&self, rel: &str, content: &str) {
        write_at(&self.win64, rel, content);
    }
    fn read(&self, rel: &str) -> String {
        fs::read_to_string(np::join2(&self.win64, rel)).unwrap()
    }
    fn exists(&self, rel: &str) -> bool {
        Path::new(&np::join2(&self.win64, rel)).exists()
    }
    fn make_zip(&self, name: &str, files: &[(String, String)]) -> String {
        let entries: Vec<(&str, &[u8])> = files.iter().map(|(k, v)| (k.as_str(), v.as_bytes())).collect();
        let zip = np::join2(&self.root, &format!("{name}.zip"));
        fs::write(&zip, zip_bytes(&entries)).unwrap();
        zip
    }
    fn release_zip(&self, name: &str) -> String {
        self.make_zip(name, &release())
    }
    fn deploy(&self, zip: &str) -> Result<Vec<String>> {
        deploy_zip(&self.t, &self.win64, zip)
    }
    /// The player's UE4SS in today's layout.
    fn player_ue4ss(&self, mods: PlayerMods) {
        self.write("dwmapi.dll", "OLD-PROXY");
        self.write("ue4ss/UE4SS.dll", "OLD-UE4SS");
        self.write("ue4ss/UE4SS-settings.ini", "player settings");
        if mods == PlayerMods::None {
            return;
        }
        self.write("ue4ss/Mods/MyMod/Scripts/main.lua", "my main");
        self.write("ue4ss/Mods/mods.txt", PLAYER_TXT);
        self.write(
            "ue4ss/Mods/mods.json",
            &json!([{ "mod_name": "ConsoleEnablerMod", "mod_enabled": false }, { "mod_name": "MyMod", "mod_enabled": true }]).to_string(),
        );
        if mods == PlayerMods::Full {
            self.write("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua", "helpers");
        }
    }
    fn status(&self) -> Ue4ssStatus {
        local_status(&self.t)
    }
}

#[test]
fn a_ue4ss_whose_mods_folder_is_gone_needs_repair() {
    let r = repair();
    r.player_ue4ss(PlayerMods::None);
    let s = r.status();
    assert_eq!((s.status, s.missing, s.structure), (Ue4ssState::Repair, Some(Ue4ssMissing::Mods), Some(Ue4ssStructure::Experimental)));
}

#[test]
fn a_ue4ss_whose_shared_libraries_are_gone_needs_repair() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    let s = r.status();
    assert_eq!((s.status, s.missing), (Ue4ssState::Repair, Some(Ue4ssMissing::Shared)));
}

#[test]
fn a_complete_install_is_installed() {
    let r = repair();
    r.player_ue4ss(PlayerMods::Full);
    let s = r.status();
    assert_eq!((s.status, s.structure), (Ue4ssState::Installed, Some(Ue4ssStructure::Experimental)));
}

#[test]
fn the_flat_layout_is_not_offered_a_repair() {
    // A reinstall would move it to the other layout.
    let r = repair();
    r.write("UE4SS.dll", "OLD-UE4SS");
    r.write("xinput1_3.dll", "OLD-PROXY");
    let s = r.status();
    assert_eq!((s.status, s.structure), (Ue4ssState::Installed, Some(Ue4ssStructure::Legacy)));
}

#[test]
fn the_repair_brings_back_ue4ss_own_mods_and_keeps_the_players_mods_settings_and_registry() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    assert_eq!(r.deploy(&r.release_zip("release")).unwrap(), Vec::<String>::new());

    assert_eq!(r.read("ue4ss/UE4SS.dll"), "NEW-UE4SS");
    assert_eq!(r.read("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua"), "helpers");
    assert_eq!(r.read("ue4ss/Mods/MyMod/Scripts/main.lua"), "my main");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert_eq!(
        r.read("ue4ss/Mods/mods.txt"),
        "ConsoleEnablerMod : 0\nBPModLoaderMod : 1\n\nMyMod : 1\n; Built-in keybinds, do not move up!\nKeybinds : 1\n"
    );
    let list: Value = serde_json::from_str(&r.read("ue4ss/Mods/mods.json")).unwrap();
    assert_eq!(
        list,
        json!([
            { "mod_name": "ConsoleEnablerMod", "mod_enabled": false },
            { "mod_name": "BPModLoaderMod", "mod_enabled": true },
            { "mod_name": "MyMod", "mod_enabled": true },
            { "mod_name": "Keybinds", "mod_enabled": true },
        ])
    );
    assert_eq!(r.status().status, Ue4ssState::Installed);
    assert!(!r.exists("ue4ss/Mods/mods.txt.hzmm-before"));
}

#[test]
fn with_the_mods_folder_gone_the_repair_puts_the_releases_mods_in_place() {
    let r = repair();
    r.player_ue4ss(PlayerMods::None);
    r.deploy(&r.release_zip("release")).unwrap();
    assert_eq!(r.read("ue4ss/Mods/mods.txt"), STOCK_TXT);
    assert!(r.exists("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua"));
    assert_eq!(r.status().status, Ue4ssState::Installed);
}

#[test]
fn a_deploy_that_fails_partway_leaves_the_players_registry_as_it_was() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    // A file where the release needs a folder: the extract fails after mods.txt landed.
    r.write("ue4ss/Mods/zz", "a file in the way");
    let mut files = release();
    files.push(("ue4ss/Mods/zz/inner.txt".into(), "x".into()));
    assert!(r.deploy(&r.make_zip("broken", &files)).is_err());

    assert_eq!(r.read("ue4ss/Mods/mods.txt"), PLAYER_TXT);
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

#[test]
fn a_mods_folder_spelled_mods_stays_where_it_is_with_every_mod_in_it() {
    let r = repair();
    r.player_ue4ss(PlayerMods::None);
    r.write("ue4ss/mods/MyMod/Scripts/main.lua", "my main");
    r.deploy(&r.release_zip("release")).unwrap();
    assert_eq!(r.read("ue4ss/mods/MyMod/Scripts/main.lua"), "my main");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

#[test]
fn a_rename_that_fails_partway_puts_back_the_files_already_moved() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    let zip = r.release_zip("release");
    let g = fault::set(|op, from, to| {
        let into_backup = to.is_some_and(|t| t.contains("_hzmm_ue4ss_backup"));
        (op == Op::Rename && from.to_lowercase().ends_with("ue4ss-settings.ini") && into_backup).then(|| fault::os(32)).flatten()
    });
    let err = r.deploy(&zip).unwrap_err();
    drop(g);
    assert!(err.message.contains("EBUSY"), "{}", err.message);
    assert_eq!(r.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
}

#[test]
fn originals_an_earlier_deploy_left_in_its_backup_are_put_back_settings_included() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    fs::remove_file(np::join2(&r.win64, "ue4ss/UE4SS-settings.ini")).unwrap();
    r.write("_hzmm_ue4ss_backup/ue4ss/UE4SS-settings.ini", "player settings from before");
    r.deploy(&r.release_zip("release")).unwrap();
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings from before");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

// The game running with UE4SS loaded. Windows lets a loaded DLL be moved (the
// deploy moves it aside) but not deleted, so the backup folder can't go once
// the new release has landed.
#[cfg(windows)]
#[test]
fn a_deploy_whose_replaced_dll_is_still_loaded_lands_and_the_next_one_deletes_what_it_replaced() {
    use windows_sys::Win32::{Foundation::FreeLibrary, System::LibraryLoader::LoadLibraryW};
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    let dll = np::join2(&r.win64, "ue4ss/UE4SS.dll");
    let system_root = std::env::var("SystemRoot").unwrap();
    fs::copy(format!("{system_root}\\System32\\version.dll"), &dll).unwrap();
    let wide: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    assert!(module as usize != 0, "LoadLibraryW failed");

    let result = r.deploy(&r.release_zip("release"));
    let aside: Vec<String> = fsx::read_dir_names(&r.win64)
        .unwrap()
        .into_iter()
        .filter(|n| n.starts_with("_hzmm_ue4ss_superseded-"))
        .collect();
    unsafe { FreeLibrary(module) };

    assert_eq!(result.map_err(|e| e.message).unwrap(), Vec::<String>::new());
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "NEW-UE4SS");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert!(r.read("ue4ss/Mods/mods.txt").contains("MyMod : 1"));
    assert!(!r.exists("ue4ss/Mods/mods.txt.hzmm-before"));
    assert!(!r.exists("_hzmm_ue4ss_backup"));
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert!(r.exists(&format!("{}/ue4ss/UE4SS.dll", aside[0])));
    assert!(log_text(&r.t).contains("could not be deleted yet"));

    // Let go of by the game: the next repair deletes it, and merges none of it back.
    r.deploy(&r.release_zip("release2")).unwrap();
    assert!(!r.exists(&aside[0]));
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "NEW-UE4SS");
}

#[test]
fn a_registry_it_cannot_read_stops_the_deploy_before_anything_changes() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    let zip = r.release_zip("release");
    let g = failing(Op::Read, r"mods\.txt$", false, 32);
    let err = r.deploy(&zip).unwrap_err();
    drop(g);
    assert!(err.message.contains("EBUSY"), "{}", err.message);
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("ue4ss/Mods/mods.txt"), PLAYER_TXT);
}

#[test]
fn an_interrupted_repairs_backup_is_merged_back_and_nothing_of_it_is_deleted() {
    let r = repair();
    // Live: a release half-installed over the player's UE4SS. Backup: the player's originals.
    r.write("dwmapi.dll", "NEW-PROXY");
    r.write("ue4ss/UE4SS.dll", "NEW-UE4SS");
    r.write("ue4ss/UE4SS-settings.ini", "stock settings");
    r.write("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua", "helpers");
    r.write("_hzmm_ue4ss_backup/ue4ss/UE4SS.dll", "OLD-UE4SS");
    r.write("_hzmm_ue4ss_backup/ue4ss/UE4SS-settings.ini", "player settings");
    r.write("_hzmm_ue4ss_backup/ue4ss/mods/MyMod/Scripts/main.lua", "my main");
    r.deploy(&r.release_zip("release")).unwrap();

    assert_eq!(r.read("ue4ss/Mods/MyMod/Scripts/main.lua"), "my main");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    // The settings file it replaced is kept in HZMM's folder.
    let replaced = np::join2(&r.t.config_dir_str(), "ue4ss-settings-replaced");
    let kept_settings: Vec<String> =
        fsx::read_dir_names(&replaced).unwrap().iter().map(|f| fs::read_to_string(np::join2(&replaced, f)).unwrap()).collect();
    assert_eq!(kept_settings, vec!["stock settings"]);
    let kept: Vec<String> = fsx::read_dir_names(&r.win64).unwrap().into_iter().filter(|n| n.starts_with("_hzmm_ue4ss_backup-")).collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(r.read(&format!("{}/ue4ss/UE4SS.dll", kept[0])), "OLD-UE4SS");
}

#[test]
fn a_merged_registry_that_cannot_be_written_waits_beside_it_and_the_next_repair_brings_it_back() {
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    let zip = r.release_zip("release");
    let g = failing(Op::Write, r"mods\.txt\.hzmm-tmp$", false, 112);
    let not_kept = r.deploy(&zip).unwrap();
    drop(g);
    assert_eq!(not_kept, vec!["ue4ss\\Mods\\mods.txt".to_string()]);
    assert_eq!(r.read("ue4ss/Mods/mods.txt.hzmm-before"), PLAYER_TXT);

    assert_eq!(r.deploy(&r.release_zip("release2")).unwrap(), Vec::<String>::new());
    assert!(r.read("ue4ss/Mods/mods.txt").contains("MyMod : 1"));
    assert!(r.read("ue4ss/Mods/mods.txt").contains("ConsoleEnablerMod : 0"));
    assert!(!r.exists("ue4ss/Mods/mods.txt.hzmm-before"));
}

#[test]
fn a_folder_where_the_kept_registry_copy_goes_is_left_whole_and_the_file_reported() {
    // The kept copy is removed as one file, as 1.x's rmSync without
    // `recursive` removed it: a folder by its name is refused, not emptied.
    let r = repair();
    r.player_ue4ss(PlayerMods::NoShared);
    r.write("ue4ss/Mods/mods.txt.hzmm-before/inside.txt", "not a copy");
    let saved = [SavedFile { rel: UE4SS_REGISTRY_RELATIVE_PATHS[0], content: PLAYER_TXT.to_string() }];
    let not_kept = restore_mods_registry(&r.t.log, &r.win64, &saved, true);
    assert_eq!(not_kept, vec!["ue4ss\\Mods\\mods.txt".to_string()]);
    assert_eq!(r.read("ue4ss/Mods/mods.txt.hzmm-before/inside.txt"), "not a copy");
    assert_eq!(r.read("ue4ss/Mods/mods.txt"), PLAYER_TXT);
    let folder = crate::pjoin!(&r.win64, "ue4ss", "Mods", "mods.txt.hzmm-before");
    let log = log_text(&r.t);
    assert!(
        log.contains(&format!(
            "Failed to keep the player's ue4ss\\Mods\\mods.txt (a copy stays as ue4ss\\Mods\\mods.txt.hzmm-before): Path is a directory: rm returned EISDIR (is a directory) {folder}"
        )),
        "{log}"
    );
}

// A zip the player picks by hand (review 2026-12-03, finding 12).

fn wrapped(folder: &str) -> Vec<(String, String)> {
    release().into_iter().map(|(rel, content)| (format!("{folder}/{rel}"), content)).collect()
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn only_ue4ss_at_the_top_of_a_zip_counts() {
    let release_names: Vec<String> = release().into_iter().map(|(k, _)| k).collect();
    assert_eq!(ue4ss_zip_layout(&release_names), Some(Ue4ssStructure::Experimental));
    assert_eq!(ue4ss_zip_layout(&names(&["UE4SS.dll", "xinput1_3.dll", "Mods/mods.txt"])), Some(Ue4ssStructure::Legacy));
    // Names as zip tools write them.
    assert_eq!(ue4ss_zip_layout(&names(&["dwmapi.dll", "ue4ss\\UE4SS.dll"])), Some(Ue4ssStructure::Experimental));
    assert_eq!(ue4ss_zip_layout(&names(&["./dwmapi.dll", "./ue4ss/ue4ss.DLL"])), Some(Ue4ssStructure::Experimental));

    let wrapped_names: Vec<String> = wrapped("UE4SS_v3.0.1").into_iter().map(|(k, _)| k).collect();
    assert_eq!(ue4ss_zip_layout(&wrapped_names), None);
    assert_eq!(ue4ss_zip_layout(&names(&["HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll"])), None);
    assert_eq!(ue4ss_zip_layout(&names(&["NotUE4SS.dll", "readme.txt"])), None);
    assert_eq!(ue4ss_zip_layout(&names(&["MyMod/Scripts/main.lua"])), None);
    assert_eq!(ue4ss_zip_layout(&[]), None);
}

#[test]
fn a_zip_that_leaves_no_ue4ss_where_the_game_loads_it_is_undone() {
    let r = repair();
    r.player_ue4ss(PlayerMods::Full);
    let err = r.deploy(&r.make_zip("wrapped", &wrapped("UE4SS_v3.0.1"))).unwrap_err();
    assert_eq!(err.message, "INVALID_UE4SS_ZIP");

    assert_eq!(r.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert_eq!(r.read("ue4ss/Mods/mods.txt"), PLAYER_TXT);
    assert_eq!(r.read("ue4ss/Mods/MyMod/Scripts/main.lua"), "my main");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
    assert_eq!(r.status().status, Ue4ssState::Installed);
}

#[test]
fn a_zip_that_brings_the_core_without_the_proxy_dll_is_undone() {
    let r = repair();
    r.player_ue4ss(PlayerMods::Full);
    let core_only: Vec<(String, String)> = release().into_iter().filter(|(k, _)| k != "dwmapi.dll").collect();
    assert_eq!(r.deploy(&r.make_zip("core-only", &core_only)).unwrap_err().message, "INVALID_UE4SS_ZIP");

    assert_eq!(r.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert_eq!(r.read("ue4ss/Mods/mods.txt"), PLAYER_TXT);
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

#[test]
fn a_settings_file_that_cannot_be_read_stops_the_install_before_anything_is_moved() {
    let r = repair();
    r.player_ue4ss(PlayerMods::Full);
    let zip = r.release_zip("release");
    let settings = crate::pjoin!(r.win64, "ue4ss", "UE4SS-settings.ini");
    let g = fault::set(move |op, path, _| (op == Op::Read && path.eq_ignore_ascii_case(&settings)).then(|| fault::os(32)).flatten());
    let err = r.deploy(&zip).unwrap_err();
    drop(g);
    assert!(err.message.contains("EBUSY"), "{}", err.message);
    // It used to go on without the file: moved aside with the rest, replaced
    // by the release's stock settings, and deleted with the backup.
    assert_eq!(r.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

#[test]
fn a_flat_layout_release_still_installs() {
    let r = repair();
    r.write("UE4SS.dll", "OLD-UE4SS");
    r.write("dwmapi.dll", "OLD-PROXY");
    let flat: Vec<(String, String)> = [("UE4SS.dll", "NEW-UE4SS"), ("dwmapi.dll", "NEW-PROXY"), ("UE4SS-settings.ini", "stock settings")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    r.deploy(&r.make_zip("flat", &flat)).unwrap();
    assert_eq!(r.read("UE4SS.dll"), "NEW-UE4SS");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

/// UE4SS 3.0.1 put in by hand, all of it in Win64, with a mod of the player's.
fn player_flat_ue4ss(r: &Repair) {
    r.write("dwmapi.dll", "OLD-PROXY");
    r.write("UE4SS.dll", "OLD-UE4SS");
    r.write("UE4SS-settings.ini", "player settings");
    r.write("Mods/MyMod/Scripts/main.lua", "my main");
    r.write("Mods/mods.txt", PLAYER_TXT);
}

#[test]
fn a_release_of_the_other_layout_takes_the_players_mods_and_settings_along() {
    let r = repair();
    player_flat_ue4ss(&r);
    let game_root = r.t.game_path().unwrap();
    assert_eq!(r.deploy(&r.release_zip("release")).unwrap(), Vec::<String>::new());
    assert_eq!(r.read("ue4ss/UE4SS.dll"), "NEW-UE4SS");
    assert_eq!(crate::steam::ue4ss_mods_path(&game_root), Some(crate::pjoin!(r.win64, "ue4ss", "Mods")));
    assert_eq!(r.read("ue4ss/Mods/MyMod/Scripts/main.lua"), "my main");
    assert_eq!(r.read("ue4ss/Mods/BPModLoaderMod/Scripts/main.lua"), "stock bpml");
    let list = r.read("ue4ss/Mods/mods.txt");
    assert!(list.contains("MyMod : 1") && list.contains("ConsoleEnablerMod : 0"), "{list}");
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    for gone in ["Mods", "UE4SS.dll", "UE4SS-settings.ini", "ue4ss/Mods/mods.txt.hzmm-before", "_hzmm_ue4ss_backup"] {
        assert!(!r.exists(gone), "{gone}");
    }

    // The other way: a flat zip the player picked.
    let flat = [
        ("UE4SS.dll", "FLAT-UE4SS"),
        ("dwmapi.dll", "FLAT-PROXY"),
        ("UE4SS-settings.ini", "stock settings"),
        ("Mods/mods.txt", STOCK_TXT),
    ];
    let flat: Vec<(String, String)> = flat.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    r.deploy(&r.make_zip("flat", &flat)).unwrap();
    assert_eq!(crate::steam::ue4ss_mods_path(&game_root), Some(np::join2(&r.win64, "Mods")));
    assert_eq!(r.read("Mods/MyMod/Scripts/main.lua"), "my main");
    assert!(r.read("Mods/mods.txt").contains("MyMod : 1"));
    assert_eq!(r.read("UE4SS-settings.ini"), "player settings");
    assert!(!r.exists("ue4ss/Mods") && !r.exists("ue4ss/UE4SS.dll"));
}

#[test]
fn mods_an_earlier_install_left_in_the_other_layouts_place_are_kept_aside() {
    let r = repair();
    player_flat_ue4ss(&r);
    r.write("ue4ss/Mods/OldMod/Scripts/main.lua", "old main");
    r.deploy(&r.release_zip("release")).unwrap();
    assert_eq!(r.read("ue4ss/Mods/MyMod/Scripts/main.lua"), "my main");
    assert!(!r.exists("ue4ss/Mods/OldMod"));
    let aside: Vec<String> = fsx::read_dir_names(&r.win64).unwrap().into_iter().filter(|n| n.starts_with("_hzmm_ue4ss_unused_mods-")).collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert_eq!(r.read(&format!("{}/OldMod/Scripts/main.lua", aside[0])), "old main");
    // No later install or repair takes it away.
    r.deploy(&r.release_zip("release2")).unwrap();
    assert!(r.exists(&format!("{}/OldMod/Scripts/main.lua", aside[0])));
}

#[test]
fn a_change_of_layout_that_fails_puts_every_mod_back_where_it_was() {
    let r = repair();
    player_flat_ue4ss(&r);
    r.write("ue4ss/Mods/OldMod/Scripts/main.lua", "old main");
    // The proxy dll is missing: found out only once everything is extracted.
    let core_only: Vec<(String, String)> = release().into_iter().filter(|(k, _)| k != "dwmapi.dll").collect();
    assert_eq!(r.deploy(&r.make_zip("core-only", &core_only)).unwrap_err().message, "INVALID_UE4SS_ZIP");
    assert_eq!((r.read("UE4SS.dll"), r.read("dwmapi.dll")), ("OLD-UE4SS".to_string(), "OLD-PROXY".to_string()));
    assert_eq!(r.read("UE4SS-settings.ini"), "player settings");
    assert_eq!(r.read("Mods/MyMod/Scripts/main.lua"), "my main");
    assert_eq!(r.read("Mods/mods.txt"), PLAYER_TXT);
    assert!(!r.exists("Mods/mods.txt.hzmm-before"));
    assert_eq!(r.read("ue4ss/Mods/OldMod/Scripts/main.lua"), "old main");
    assert!(!r.exists("ue4ss/Mods/MyMod") && !r.exists("ue4ss/UE4SS.dll"));
    let left: Vec<String> = fsx::read_dir_names(&r.win64).unwrap().into_iter().filter(|n| n.starts_with("_hzmm")).collect();
    assert_eq!(left, Vec::<String>::new());

    // A Mods folder something holds open can't move: nothing changes then.
    let g = failing(Op::Rename, r"Win64[\\/]Mods$", false, 5);
    let err = r.deploy(&r.release_zip("release")).unwrap_err();
    drop(g);
    assert!(err.message.contains("EPERM") || err.message.contains("EACCES"), "{}", err.message);
    assert_eq!(r.read("UE4SS.dll"), "OLD-UE4SS");
    assert_eq!(r.read("Mods/MyMod/Scripts/main.lua"), "my main");
    assert_eq!(r.read("ue4ss/Mods/OldMod/Scripts/main.lua"), "old main");
}

#[test]
fn settings_that_cannot_be_written_back_stay_in_the_backup_and_the_next_repair_restores_them() {
    let r = repair();
    r.player_ue4ss(PlayerMods::Full);
    let zip = r.release_zip("release");
    let g = failing(Op::Write, r"ue4ss[\\/]UE4SS-settings\.ini$", false, 112);
    r.deploy(&zip).unwrap();
    drop(g);
    // The release's stock settings are live for now; the player's are still in the backup.
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "stock settings");
    assert_eq!(r.read("_hzmm_ue4ss_backup/ue4ss/UE4SS-settings.ini"), "player settings");

    r.deploy(&r.release_zip("release2")).unwrap();
    assert_eq!(r.read("ue4ss/UE4SS-settings.ini"), "player settings");
    assert!(!r.exists("_hzmm_ue4ss_backup"));
}

// --- ue4ss-local-status.test.js ----------------------------------------------------

fn local_env() -> TestCore {
    let t = test_core();
    t.config.set("gamePath", json!(t.root_str())).unwrap();
    t.config.set("ue4ssVersion", json!("experimental-latest")).unwrap();
    t.config.set("ue4ssPublishedAt", json!("2026-10-01T00:00:00Z")).unwrap();
    t
}

fn install_ue4ss(t: &TestCore, shared: bool) {
    let root = t.root_str();
    write_at(&root, "HumanitZ/Binaries/Win64/dwmapi.dll", "x");
    write_at(&root, "HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll", "x");
    if shared {
        write_at(&root, "HumanitZ/Binaries/Win64/ue4ss/Mods/shared/UEHelpers/UEHelpers.lua", "x");
    } else {
        fs::create_dir_all(np::join2(&root, "HumanitZ/Binaries/Win64/ue4ss/Mods")).unwrap();
    }
}

fn releases_json(published_at: &str, url: &str) -> Value {
    json!([{
        "tag_name": "experimental-latest", "prerelease": true, "published_at": published_at,
        "assets": [{ "name": "UE4SS_v3.0.1-394.zip", "browser_download_url": url, "size": 10 }],
    }])
}

#[test]
fn local_status_answers_from_the_disk_without_asking_github() {
    let t = local_env();
    install_ue4ss(&t, true);
    let s = local_status(&t);
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        json!({ "status": "installed", "version": "experimental-latest", "publishedAt": "2026-10-01T00:00:00Z", "structure": "experimental" })
    );
    assert!(t.net.urls().is_empty());
}

#[test]
fn local_status_reports_a_missing_and_a_broken_ue4ss() {
    let t = local_env();
    fs::create_dir_all(np::join2(&t.root_str(), "HumanitZ/Binaries/Win64")).unwrap();
    assert_eq!(local_status(&t).status, Ue4ssState::Uninstalled);
    install_ue4ss(&t, false);
    let s = local_status(&t);
    assert_eq!((s.status, s.missing), (Ue4ssState::Repair, Some(Ue4ssMissing::Shared)));
    assert!(t.net.urls().is_empty());
}

#[test]
fn status_asks_github_and_says_update_when_a_newer_build_is_out() {
    let t = local_env();
    install_ue4ss(&t, true);
    t.net.push(Reply::json(&releases_json("2026-11-20T00:00:00Z", "https://github.com/x/u.zip")));
    let s = status(&t);
    assert_eq!(t.net.urls().len(), 1);
    assert_eq!((s.status, s.latest_version.as_deref()), (Ue4ssState::Update, Some("experimental-latest")));
}

#[test]
fn status_falls_back_to_the_disk_when_github_fails() {
    let t = local_env();
    install_ue4ss(&t, true);
    // No reply scripted: the request fails.
    assert_eq!(status(&t), local_status(&t));
    assert!(log_text(&t).contains("UE4SS status check failed: "));
}

#[test]
fn status_takes_a_manual_install_and_an_unrecorded_build_for_current() {
    let t = local_env();
    install_ue4ss(&t, true);
    t.net.push(Reply::json(&releases_json("2026-11-20T00:00:00Z", "https://github.com/x/u.zip")));
    t.config.set("ue4ssVersion", json!("manual")).unwrap();
    assert_eq!(status(&t).status, Ue4ssState::Installed);
    t.config.set("ue4ssVersion", json!("experimental-latest")).unwrap();
    t.config.set("ue4ssPublishedAt", Value::Null).unwrap();
    assert_eq!(status(&t).status, Ue4ssState::Installed);
    // Not installed through HZMM: offered as an update.
    t.config.remove("ue4ssVersion").unwrap();
    assert_eq!(status(&t).status, Ue4ssState::Update);
}

// --- bugfix-E-game-env.test.js: install, update and install-from-file ---------------

const DOWNLOAD_URL: &str = "https://github.com/UE4SS-RE/RE-UE4SS/releases/download/experimental-latest/UE4SS_v3.0.1-394.zip";

struct Env {
    t: TestCore,
    root: String,
    bin: String,
    release_zip: String,
}

fn env() -> Env {
    let t = test_core();
    let root = t.root_str();
    let game_root = crate::pjoin!(root, "steamapps", "common", "HumanitZ");
    let bin = crate::pjoin!(game_root, "HumanitZ", "Binaries", "Win64");
    fs::create_dir_all(crate::pjoin!(game_root, "HumanitZ", "Content", "Paks")).unwrap();
    write_at(&game_root, "HumanitZ.exe", "exe");
    write_at(&bin, "HumanitZ-Win64-Shipping.exe", "exe");
    t.config.set("gamePath", json!(game_root)).unwrap();
    t.config.set("ue4ssVersion", json!("experimental-latest")).unwrap();
    t.config.set("ue4ssPublishedAt", json!("P1")).unwrap();
    // GitHub: the latest release, and its zip as release_zip holds it at the time.
    let release_zip = np::join2(&root, "release.zip");
    let served = release_zip.clone();
    t.net.route(move |seen| {
        if seen.url.starts_with("https://api.github.com/") {
            Reply::json(&releases_json("P1", DOWNLOAD_URL))
        } else if seen.url == DOWNLOAD_URL {
            Reply::ok(200, fs::read(&served).unwrap())
        } else {
            Reply::ok(404, "")
        }
    });
    Env { t, root, bin, release_zip }
}

impl Env {
    fn write(&self, rel: &str, content: &str) {
        write_at(&self.bin, rel, content);
    }
    fn read(&self, rel: &str) -> String {
        fs::read_to_string(np::join2(&self.bin, rel)).unwrap()
    }
    fn set_release(&self, entries: &[(&str, &str, bool)]) {
        fs::write(&self.release_zip, stored_zip(entries)).unwrap();
    }
    fn pick(&self, name: &str, entries: &[(&str, &str, bool)]) -> String {
        let zip = np::join2(&self.root, name);
        fs::write(&zip, stored_zip(entries)).unwrap();
        zip
    }
    /// A working experimental-layout UE4SS install with the player's settings.
    fn install_experimental(&self) {
        self.write("dwmapi.dll", "OLD-PROXY");
        self.write("ue4ss/UE4SS.dll", "OLD-CORE");
        self.write("ue4ss/UE4SS-settings.ini", "USER-SETTINGS");
        self.write("ue4ss/UE4SS.log", "log");
        self.write("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua", "helpers");
    }
}

fn release_entries<'a>(extra: &[(&'a str, &'a str, bool)]) -> Vec<(&'a str, &'a str, bool)> {
    let mut v = vec![("dwmapi.dll", "NEW-PROXY", false), ("ue4ss/UE4SS.dll", "NEW-CORE", false), ("ue4ss/UE4SS-settings.ini", "DEFAULT-SETTINGS", false)];
    v.extend_from_slice(extra);
    v
}

#[test]
fn an_update_whose_move_aside_fails_partway_is_rolled_back() {
    let e = env();
    e.install_experimental();
    e.set_release(&release_entries(&[]));
    let g = fault::set(|op, from, _| (op == Op::Rename && from.ends_with("UE4SS.log")).then(|| fault::os(32)).flatten());
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.contains("EBUSY"), "{}", err.message);
    assert_eq!(e.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(e.read("ue4ss/UE4SS.dll"), "OLD-CORE");
    assert_eq!(e.read("ue4ss/UE4SS-settings.ini"), "USER-SETTINGS");
    assert_eq!(status(&e.t).status, Ue4ssState::Installed);
    assert!(log_text(&e.t).contains("UE4SS deploy failed: EBUSY"));
    // The download is not left behind.
    assert!(!Path::new(&np::join2(&e.t.config_dir_str(), "ue4ss_temp.zip")).exists());
}

#[test]
fn an_update_whose_download_ends_as_hzmm_closes_deploys_nothing() {
    let e = env();
    e.install_experimental();
    e.t.config.set("ue4ssVersion", json!("manual")).unwrap();
    e.set_release(&release_entries(&[]));
    // The whole zip came, and HZMM began closing (quitting, or the end of
    // the Windows session) as it ended.
    e.t.net.stop_downloads();
    assert_eq!(install(&e.t).unwrap_err().message, crate::net::DOWNLOAD_STOPPED);
    assert!(e.t.net.urls().iter().any(|u| u == DOWNLOAD_URL));
    // The working install stays as it was, and nothing was moved aside.
    assert_eq!(e.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(e.read("ue4ss/UE4SS.dll"), "OLD-CORE");
    assert_eq!(e.read("ue4ss/UE4SS-settings.ini"), "USER-SETTINGS");
    assert!(!Path::new(&np::join2(&e.bin, "_hzmm_ue4ss_backup")).exists());
    assert_eq!(e.t.config.get_string("ue4ssVersion").as_deref(), Some("manual"));
    assert!(!Path::new(&np::join2(&e.t.config_dir_str(), "ue4ss_temp.zip")).exists());
}

#[test]
fn files_stranded_in_a_leftover_backup_are_recovered_before_it_goes() {
    let e = env();
    // What an earlier failed deploy left behind: UE4SS moved aside, not put back.
    e.write("_hzmm_ue4ss_backup/dwmapi.dll", "OLD-PROXY");
    e.write("_hzmm_ue4ss_backup/ue4ss/UE4SS.dll", "OLD-CORE");
    e.write("_hzmm_ue4ss_backup/ue4ss/UE4SS-settings.ini", "USER-SETTINGS");
    fs::create_dir_all(crate::pjoin!(e.bin, "ue4ss", "Mods")).unwrap();
    e.set_release(&release_entries(&[]));

    assert_eq!(install(&e.t).unwrap(), "experimental-latest");

    assert_eq!(e.read("ue4ss/UE4SS-settings.ini"), "USER-SETTINGS");
    assert_eq!(e.read("ue4ss/UE4SS.dll"), "NEW-CORE");
    assert!(!Path::new(&np::join2(&e.bin, "_hzmm_ue4ss_backup")).exists());
    assert_eq!(e.t.config.get_string("ue4ssPublishedAt").as_deref(), Some("P1"));
    let progress: Vec<i32> = e
        .t
        .take_events()
        .into_iter()
        .filter_map(|ev| match ev {
            CoreEvent::Ue4ssProgress(p) => Some(p),
            _ => None,
        })
        .collect();
    // The window hears how the download goes.
    assert!(!progress.is_empty());
}

const USER_TXT: &str = "BPModLoaderMod : 1\nConsoleEnablerMod : 0\nMyHzmmMod : 1\n; Built-in keybinds, do not move up!\nKeybinds : 1\n";
const RELEASE_TXT: &str = "BPModLoaderMod : 1\nConsoleEnablerMod : 1\nNewDefaultMod : 1\n; Built-in keybinds, do not move up!\nKeybinds : 1\n";

fn mod_list(entries: &[(&str, bool)]) -> String {
    let list: Vec<Value> = entries.iter().map(|(n, on)| json!({ "mod_name": n, "mod_enabled": on })).collect();
    fsx::json_string(&Value::Array(list), 4)
}

#[test]
fn an_update_merges_the_release_defaults_into_the_players_lists() {
    let e = env();
    e.install_experimental();
    let user_json = mod_list(&[("BPModLoaderMod", true), ("ConsoleEnablerMod", false), ("MyHzmmMod", true), ("Keybinds", true)]);
    let release_json = mod_list(&[("BPModLoaderMod", true), ("ConsoleEnablerMod", true), ("NewDefaultMod", true), ("Keybinds", true)]);
    e.write("ue4ss/Mods/mods.txt", USER_TXT);
    e.write("ue4ss/Mods/mods.json", &user_json);
    e.set_release(&release_entries(&[("ue4ss/Mods/mods.txt", RELEASE_TXT, false), ("ue4ss/Mods/mods.json", &release_json, false)]));

    install(&e.t).unwrap();

    let mods_dir = crate::pjoin!(e.bin, "ue4ss", "Mods");
    let enabled = read_ue4ss_enabled_names(&mods_dir);
    assert!(enabled.contains("MyHzmmMod"));
    assert!(enabled.contains("NewDefaultMod"));
    assert!(!enabled.contains("ConsoleEnablerMod"));
    let txt = e.read("ue4ss/Mods/mods.txt");
    assert!(txt.contains("ConsoleEnablerMod : 0"));
    // A newly shipped default goes above the keybinds comment.
    assert!(txt.find("NewDefaultMod : 1").unwrap() < txt.find("; Built-in keybinds").unwrap());
    let list: Value = serde_json::from_str(&e.read("ue4ss/Mods/mods.json")).unwrap();
    let order: Vec<&str> = list.as_array().unwrap().iter().map(|m| m["mod_name"].as_str().unwrap()).collect();
    // The release's order, the player's own mod before Keybinds (UE4SS wants that one last).
    assert_eq!(order, vec!["BPModLoaderMod", "ConsoleEnablerMod", "NewDefaultMod", "MyHzmmMod", "Keybinds"]);
    assert_eq!(list[1]["mod_enabled"], json!(false));
}

#[test]
fn a_crlf_list_is_merged_in_the_releases_line_endings() {
    let e = env();
    e.install_experimental();
    e.write("ue4ss/Mods/mods.txt", "BPModLoaderMod : 1\r\nMyHzmmMod : 1\r\n");
    e.set_release(&release_entries(&[("ue4ss/Mods/mods.txt", RELEASE_TXT, false)]));
    install(&e.t).unwrap();
    assert_eq!(
        e.read("ue4ss/Mods/mods.txt"),
        "BPModLoaderMod : 1\nConsoleEnablerMod : 1\nNewDefaultMod : 1\nMyHzmmMod : 1\n; Built-in keybinds, do not move up!\nKeybinds : 1\n"
    );
}

#[test]
fn the_players_lists_come_back_verbatim_when_the_extract_fails_partway() {
    let e = env();
    e.install_experimental();
    e.write("ue4ss/Mods/mods.txt", USER_TXT);
    e.set_release(&[("ue4ss/Mods/mods.txt", RELEASE_TXT, false), ("dwmapi.dll", "NEW-PROXY", true)]);
    assert!(install(&e.t).is_err());
    assert_eq!(e.read("ue4ss/Mods/mods.txt"), USER_TXT);
    assert_eq!(e.read("dwmapi.dll"), "OLD-PROXY");
}

#[test]
fn a_picked_zip_with_its_files_in_a_wrapper_folder_is_refused_untouched() {
    let e = env();
    e.install_experimental();
    let zip = e.pick("wrapped.zip", &[("UE4SS_v3/dwmapi.dll", "NEW-PROXY", false), ("UE4SS_v3/ue4ss/UE4SS.dll", "NEW-CORE", false)]);
    assert_eq!(install_from_file(&e.t, &zip).unwrap_err().message, "INVALID_UE4SS_ZIP");
    assert_eq!(e.read("dwmapi.dll"), "OLD-PROXY");
    assert_eq!(e.read("ue4ss/UE4SS.dll"), "OLD-CORE");
    assert!(!Path::new(&np::join2(&e.bin, "UE4SS_v3")).exists());
    assert!(log_text(&e.t).contains("UE4SS local-zip deploy failed: INVALID_UE4SS_ZIP"));
}

#[test]
fn a_picked_zip_with_no_proxy_dll_at_its_top_is_refused() {
    let e = env();
    e.install_experimental();
    let zip = e.pick("core-only.zip", &[("ue4ss/UE4SS.dll", "NEW-CORE", false)]);
    assert_eq!(install_from_file(&e.t, &zip).unwrap_err().message, "INVALID_UE4SS_ZIP");
    assert_eq!(e.read("dwmapi.dll"), "OLD-PROXY");
}

#[test]
fn the_official_experimental_and_flat_layouts_install_from_a_picked_zip() {
    let e = env();
    e.install_experimental();
    let zip = e.pick("experimental.zip", &release_entries(&[]));
    assert_eq!(install_from_file(&e.t, &zip).unwrap(), "manual");
    assert_eq!(e.read("ue4ss/UE4SS.dll"), "NEW-CORE");
    assert_eq!(e.t.config.get_string("ue4ssVersion").as_deref(), Some("manual"));
    assert_eq!(e.t.config.get_raw("ue4ssPublishedAt"), Some(Value::Null));

    let zip = e.pick("flat.zip", &[("dwmapi.dll", "FLAT-PROXY", false), ("UE4SS.dll", "FLAT-CORE", false), ("Mods/mods.txt", "Keybinds : 1\n", false)]);
    assert_eq!(install_from_file(&e.t, &zip).unwrap(), "manual");
    assert_eq!(e.read("UE4SS.dll"), "FLAT-CORE");
}

#[test]
fn a_lone_proxy_dll_of_another_tool_is_not_ue4ss() {
    let e = env();
    e.write("d3d11.dll", "reshade");
    assert_eq!(status(&e.t).status, Ue4ssState::Uninstalled);
}

#[test]
fn both_real_layouts_are_detected() {
    let e = env();
    e.write("dwmapi.dll", "p");
    e.write("ue4ss/UE4SS.dll", "c");
    e.write("ue4ss/Mods/shared/UEHelpers/UEHelpers.lua", "helpers");
    let s = status(&e.t);
    assert_eq!((s.status, s.structure), (Ue4ssState::Installed, Some(Ue4ssStructure::Experimental)));

    fs::remove_dir_all(np::join2(&e.bin, "ue4ss")).unwrap();
    fs::remove_file(np::join2(&e.bin, "dwmapi.dll")).unwrap();
    e.write("xinput1_3.dll", "p");
    e.write("UE4SS.dll", "c");
    e.write("Mods/shared/UEHelpers/UEHelpers.lua", "helpers");
    let s = status(&e.t);
    assert_eq!((s.status, s.structure), (Ue4ssState::Installed, Some(Ue4ssStructure::Legacy)));
}

#[test]
fn the_ue4ss_mods_folder_is_the_one_beside_ue4ss() {
    let e = env();
    let game_root = e.t.game_path().unwrap();
    // Flat layout: Win64\Mods.
    e.write("UE4SS.dll", "c");
    fs::create_dir_all(np::join2(&e.bin, "Mods")).unwrap();
    assert_eq!(crate::steam::ue4ss_mods_path(&game_root), Some(np::join2(&e.bin, "Mods")));
    // Without UE4SS.dll: Win64\ue4ss\Mods if there; a stale Win64\Mods alone is not it.
    fs::remove_file(np::join2(&e.bin, "UE4SS.dll")).unwrap();
    assert_eq!(crate::steam::ue4ss_mods_path(&game_root), None);
    fs::create_dir_all(crate::pjoin!(e.bin, "ue4ss", "Mods")).unwrap();
    assert_eq!(crate::steam::ue4ss_mods_path(&game_root), Some(crate::pjoin!(e.bin, "ue4ss", "Mods")));
}

#[test]
fn without_a_game_folder_nothing_is_installed() {
    let t = test_core();
    assert_eq!(install(&t).unwrap_err().message, "GAME_PATH_NOT_FOUND");
    assert_eq!(install_from_file(&t, "C:\\nowhere.zip").unwrap_err().message, "GAME_PATH_NOT_FOUND");
    assert_eq!(local_status(&t).status, Ue4ssState::Uninstalled);
}
