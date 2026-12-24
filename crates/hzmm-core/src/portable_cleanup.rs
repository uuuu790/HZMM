//! services/portable-cleanup.ts — removing what the Electron portable exe
//! left in %TEMP%.
//!
//! HZMM 1.x unpacked itself into %TEMP% on every start (~820 MB) and left the
//! lot behind when its launcher was killed. HZMM 2 is one exe and unpacks
//! nothing, but players coming from 1.x may still carry those leftovers, so
//! the sweep stays: only folders the old launcher made (NSIS's ns*.tmp holding
//! app\ or 7z-out\, and the per-build folder builds before 1.7.2 used), only
//! when they hold an HZMM 1.x copy, never our own, and only once untouched
//! for an hour.

use crate::logger::Logger;
use crate::node_path as np;
use regex::Regex;
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

const EXE: &str = "HZMM Manager.exe";
static NSIS_DIR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^ns[0-9a-z]+\.tmp$").unwrap());
static KSUID_DIR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-z]{27}$").unwrap());
pub const STALE_UNPACK_MIN_AGE: Duration = Duration::from_secs(60 * 60);

fn holds_hzmm(dir: &str) -> bool {
    Path::new(&np::join2(dir, EXE)).exists() && Path::new(&crate::pjoin!(dir, "resources", "app.asar")).exists()
}

fn is_launcher_folder(dir: &str, name: &str) -> bool {
    if NSIS_DIR_RE.is_match(name) {
        return holds_hzmm(&np::join2(dir, "app")) || holds_hzmm(&np::join2(dir, "7z-out"));
    }
    if KSUID_DIR_RE.is_match(name) {
        return holds_hzmm(dir);
    }
    false
}

fn within(child: &str, parent: &str) -> bool {
    let rel = np::relative(parent, child);
    rel.is_empty() || (!rel.starts_with("..") && !np::is_absolute(&rel))
}

/// Leftover unpack folders under `temp_dirs`: launcher-made, not holding
/// `own_exe`, idle for at least `min_age`.
pub fn find_stale_portable_unpacks(temp_dirs: &[String], own_exe: &str, now: SystemTime, min_age: Duration) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for temp in temp_dirs {
        let Ok(entries) = std::fs::read_dir(temp) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let dir = np::join2(temp, &name);
            if !seen.insert(np::resolve1(&dir).to_lowercase()) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&dir) else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let age = meta.modified().ok().and_then(|m| now.duration_since(m).ok()).unwrap_or(Duration::ZERO);
            if age < min_age {
                continue;
            }
            if within(&np::resolve1(own_exe), &np::resolve1(&dir)) {
                continue;
            }
            if is_launcher_folder(&dir, &name) {
                found.push(dir);
            }
        }
    }
    found
}

/// The launcher's %TEMP% is three levels above a 1.x exe (<TEMP>\ns*.tmp\app\);
/// for HZMM 2 that only matters if someone runs it from such a folder.
pub fn sweep_stale_portable_unpacks(temp_dir: &str, own_exe: &str, log: &Logger) {
    let mut temp_dirs = vec![temp_dir.to_string()];
    let up2 = np::dirname(&np::dirname(own_exe));
    if NSIS_DIR_RE.is_match(&np::basename(&up2)) {
        temp_dirs.push(np::dirname(&up2));
    }
    for dir in find_stale_portable_unpacks(&temp_dirs, own_exe, SystemTime::now(), STALE_UNPACK_MIN_AGE) {
        remove_unpack(&dir, log);
    }
}

/// One leftover folder. Its HZMM exe goes first: Windows refuses to delete
/// an exe that runs or that something else holds open, so such a folder is
/// kept whole instead of losing every file a running copy isn't holding;
/// the folder's age says nothing about whether its exe is open. As a rule
/// that exe is no running 1.x: a 1.x running when 2.x starts keeps 2.x from
/// starting (by its window or its lockfile), and a 1.x started later quits
/// at once while 2.x holds 1.x's lockfile. Only a 2.x without that lockfile
/// (it couldn't be had, or 1.x's profile folder wasn't there when 2.x
/// started) can run beside a 1.x.
fn remove_unpack(dir: &str, log: &Logger) {
    for exe in [np::join2(dir, EXE), crate::pjoin!(dir, "app", EXE), crate::pjoin!(dir, "7z-out", EXE)] {
        if std::fs::remove_file(&exe).is_err() && Path::new(&exe).exists() {
            log.info(&format!("Left a portable unpack folder whose HZMM is still open: {dir}"));
            return;
        }
    }
    let mut result = std::fs::remove_dir_all(dir);
    for _ in 0..2 {
        if result.is_ok() || !Path::new(dir).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        result = std::fs::remove_dir_all(dir);
    }
    match result {
        Ok(()) => log.info(&format!("Removed a leftover portable unpack folder: {dir}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        // Node's code and text, with the call and the folder
        // (`EBUSY: resource busy or locked, rm '<folder>'`): std names no
        // item inside, where 1.x's rimraf named the one that failed.
        Err(e) => log.warn(format!(
            "Could not remove leftover unpack folder {dir}: {}",
            crate::error::Error::from(crate::error::fs_op_error(e, "rm", Some(dir), None)).message
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn hzmm_copy(dir: &Path) {
        fs::create_dir_all(dir.join("resources")).unwrap();
        fs::write(dir.join(EXE), "x").unwrap();
        fs::write(dir.join("resources").join("app.asar"), "x").unwrap();
    }

    #[test]
    fn finds_only_old_launcher_folders() {
        let t = tempfile::tempdir().unwrap();
        let temp = t.path();
        hzmm_copy(&temp.join("nsa1b2.tmp").join("app"));
        hzmm_copy(&temp.join("nsz9.tmp").join("7z-out"));
        hzmm_copy(&temp.join("2Abcdefghijklmnopqrstuvwxyz"));
        fs::create_dir_all(temp.join("nsempty.tmp").join("app")).unwrap();
        hzmm_copy(&temp.join("other"));
        hzmm_copy(&temp.join("nsown.tmp").join("app"));
        let own = temp.join("nsown.tmp").join("app").join(EXE).to_string_lossy().into_owned();
        let later = SystemTime::now() + Duration::from_secs(2 * 3600);
        let temps = vec![temp.to_string_lossy().into_owned()];
        let mut found: Vec<String> = find_stale_portable_unpacks(&temps, &own, later, STALE_UNPACK_MIN_AGE)
            .iter()
            .map(|p| np::basename(p))
            .collect();
        found.sort();
        assert_eq!(found, vec!["2Abcdefghijklmnopqrstuvwxyz", "nsa1b2.tmp", "nsz9.tmp"]);
        assert!(find_stale_portable_unpacks(&temps, &own, SystemTime::now(), STALE_UNPACK_MIN_AGE).is_empty());
    }

    /// Expected values from Node 24's path.win32.relative (Electron 42's).
    #[test]
    fn within_compares_folder_names_as_node_does() {
        // Lower-cased, ẞ is shorter and Ⱥ longer in UTF-8, neither in UTF-16.
        assert!(!within("C:\\ẞ\\bȺ\\HZMM Manager.exe", "C:\\ẞ\\aȺ"));
        assert!(within("C:\\ẞ\\AȺ\\app\\HZMM Manager.exe", "C:\\ß\\aⱥ"));
        // İ lower-cases to two UTF-16 units.
        assert!(within("C:\\Users\\İ\\Temp\\ns1.tmp\\app\\HZMM Manager.exe", "C:\\USERS\\İ\\temp"));
        assert!(!within("C:\\Users\\İ\\Other\\HZMM Manager.exe", "C:\\Users\\İ\\Temp"));
        assert!(within("C:\\Users\\İ\\Temp", "C:\\Users\\İ\\Temp"));
    }

    #[cfg(windows)]
    #[test]
    fn keeps_a_folder_whose_copy_is_still_open() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let log = Logger::new(&t.path().join("cfg"));
        let dir = t.path().join("nsopen.tmp");
        hzmm_copy(&dir.join("app"));
        let dir_s = dir.to_string_lossy().into_owned();
        // Held without delete sharing, as Windows holds a running exe.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("app").join(EXE)).unwrap();
        remove_unpack(&dir_s, &log);
        assert!(dir.join("app").join("resources").join("app.asar").exists());
        drop(held);
        remove_unpack(&dir_s, &log);
        assert!(!dir.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_will_not_go_is_logged_with_the_call_and_the_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let log = Logger::new(&t.path().join("cfg"));
        let dir = t.path().join("nsheld.tmp");
        hzmm_copy(&dir.join("app"));
        let dir_s = dir.to_string_lossy().into_owned();
        // A scanner holds a file in it, with no sharing.
        let asar = dir.join("app").join("resources").join("app.asar");
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&asar).unwrap();
        remove_unpack(&dir_s, &log);
        drop(held);
        assert!(asar.exists());
        let warn = format!("[WARN] Could not remove leftover unpack folder {dir_s}: EBUSY: resource busy or locked, rm '{dir_s}'");
        let lines = log.read_recent(10);
        assert!(lines.iter().any(|l| l.ends_with(&warn)), "{lines:?}");
    }
}
