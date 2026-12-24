// The update from check to swap. Ported in spirit from tests/ipc/app-update.test.js:
// the batch file is gone, its promises stay — only the verified bytes become
// the exe, every failure is reported while the app is open and leaves a
// program at the exe's path (the player's, as it was, wherever it can be put
// back), and leftovers are cleared only when they are safe to clear.

use super::*;
use crate::ctx::testing::{test_core, TestCore};
use crate::fsx::fault::{self, Op};
use crate::net::fake::Reply;
use crate::test_util::log_text;
use crate::ui_logic::error_text::friendly_update_error_text;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

const DOWNLOAD_URL: &str = "https://github.com/uuuu790/HZMM/releases/download/v2.0.1/HZMM.Manager.exe";
const NEW_EXE: &[u8] = b"NEW-EXE";

fn release(with_hash: bool) -> Value {
    let body = if with_hash { format!("Fixes.\n\nSHA256: {}\n", hex::encode(Sha256::digest(NEW_EXE))) } else { "Fixes.".into() };
    json!({
        "tag_name": "v2.0.1",
        "body": body,
        "assets": [{ "name": "HZMM.Manager.exe", "browser_download_url": DOWNLOAD_URL }],
    })
}


struct Env {
    t: TestCore,
    exe: String,
}

/// HZMM 2.0.0 running from its exe, a 2.0.1 release on GitHub.
fn env() -> Env {
    let t = test_core();
    let exe = t.dirs.exe_path.to_string_lossy().into_owned();
    fs::create_dir_all(np::dirname(&exe)).unwrap();
    fs::write(&exe, "OLD-EXE").unwrap();
    t.net.route(|seen| {
        if seen.url.starts_with("https://api.github.com/") {
            Reply::json(&release(true))
        } else if seen.url == DOWNLOAD_URL {
            Reply::ok(200, NEW_EXE)
        } else {
            Reply::ok(404, "")
        }
    });
    Env { t, exe }
}

impl Env {
    fn exe_text(&self) -> String {
        fs::read_to_string(&self.exe).unwrap()
    }
    /// Everything beside the exe but the exe itself.
    fn beside(&self) -> Vec<String> {
        let name = np::basename(&self.exe);
        fsx::read_dir_names(&np::dirname(&self.exe)).unwrap().into_iter().filter(|n| *n != name).collect()
    }
    /// The path of the file beside the exe whose name ends with `suffix`.
    fn aside(&self, suffix: &str) -> String {
        let name = self.beside().into_iter().find(|n| n.ends_with(suffix)).unwrap_or_else(|| panic!("no *{suffix}"));
        np::join2(&np::dirname(&self.exe), &name)
    }
    fn spawned(&self) -> usize {
        self.t.sys.spawned.lock().unwrap().len()
    }
    fn downloaded(&self) {
        download(&self.t).unwrap();
    }
}

// --- check and download ---------------------------------------------------------

#[test]
fn check_says_what_is_out_and_never_fails() {
    let e = env();
    let info = check(&e.t);
    assert!(info.has_update);
    assert_eq!((info.current_version.as_str(), info.latest_version.as_str()), ("2.0.0", "v2.0.1"));
    assert_eq!(info.error, None);

    let t = test_core();
    t.net.push(Reply::ok(500, ""));
    let info = check(&t);
    assert!(!info.has_update);
    assert_eq!(info.current_version, "2.0.0");
    assert_eq!(info.error.as_deref(), Some("GitHub API error: HTTP 500"));
    assert!(log_text(&t).contains("[ERROR] Update check failed: GitHub API error: HTTP 500"));
}

#[test]
fn download_looks_the_release_up_again_and_reports_progress() {
    let e = env();
    let path = download(&e.t).unwrap();
    assert_eq!(path, update_dest_path(&e.t));
    assert_eq!(fs::read(&path).unwrap(), NEW_EXE);
    assert_eq!(e.t.net.urls()[1], DOWNLOAD_URL);
    let progress: Vec<i32> = e
        .t
        .take_events()
        .into_iter()
        .filter_map(|ev| match ev {
            CoreEvent::AppUpdateProgress(p) => Some(p),
            _ => None,
        })
        .collect();
    assert!(!progress.is_empty());
}

#[test]
fn download_without_a_newer_release_or_its_hash_fails_and_says_so() {
    let t = test_core();
    t.net.push(Reply::json(&json!({ "tag_name": "v2.0.0", "body": "", "assets": [] })));
    assert_eq!(download(&t).unwrap_err().message, "No update available");
    assert!(log_text(&t).contains("[ERROR] Update download failed: No update available"));

    t.net.route(|seen| {
        if seen.url.starts_with("https://api.github.com/") {
            Reply::json(&release(false))
        } else {
            Reply::ok(200, NEW_EXE)
        }
    });
    assert!(download(&t).unwrap_err().message.contains("missing SHA256"));
    assert!(!Path::new(&update_dest_path(&t)).exists());
}

// --- install --------------------------------------------------------------------

/// Where an UPDATE_RESTORE_FAILED or UPDATE_START_FAILED_IN_PLACE says the
/// current version is: the quoted path it ends with.
fn left_at(err: &Error) -> &str {
    let (_, quoted) = err.message.rsplit_once(" is now \"").expect(&err.message);
    quoted.strip_suffix('"').expect(&err.message)
}

#[test]
fn install_puts_the_verified_version_in_place_and_starts_it() {
    let e = env();
    e.downloaded();
    install(&e.t).unwrap();

    assert_eq!(e.exe_text(), "NEW-EXE");
    // The running version waits beside it until it has exited.
    let beside = e.beside();
    assert_eq!(beside.len(), 1, "{beside:?}");
    assert!(is_attempt_copy(&beside[0].to_lowercase(), &np::basename(&e.exe).to_lowercase(), ".hzmm-old"));
    assert_eq!(fs::read_to_string(np::join2(&np::dirname(&e.exe), &beside[0])).unwrap(), "OLD-EXE");
    assert_eq!(
        *e.t.sys.spawned.lock().unwrap(),
        vec![(e.exe.clone(), vec![UPDATED_FROM_FLAG.to_string(), std::process::id().to_string()])]
    );
    assert!(!Path::new(&update_dest_path(&e.t)).exists());
    let log = log_text(&e.t);
    assert!(log.contains(&format!("Update installed: {}", e.exe)));
    assert!(log.contains("Started the new version; quitting"));

    // Quitting now: a second click is turned away, not logged.
    assert_eq!(install(&e.t).unwrap_err().message, "Update install already in progress");
    assert!(!log_text(&e.t).contains("Update install failed"));
}

#[test]
fn without_a_download_nothing_is_started_and_it_can_be_tried_again() {
    let e = env();
    for _ in 0..2 {
        assert_eq!(install(&e.t).unwrap_err().message, "Update file not found. Please download first.");
    }
    assert!(log_text(&e.t).contains("[ERROR] Update install failed: Update file not found. Please download first."));
    assert!(e.t.sys.spawned.lock().unwrap().is_empty());
}

#[test]
fn a_download_changed_since_it_was_verified_is_removed_and_refused() {
    let e = env();
    e.downloaded();
    fs::write(update_dest_path(&e.t), "SWAPPED-IN").unwrap();
    assert_eq!(
        install(&e.t).unwrap_err().message,
        "Update file failed re-verification. Please download the update again."
    );
    assert!(!Path::new(&update_dest_path(&e.t)).exists());
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.t.sys.spawned.lock().unwrap().is_empty());
}

#[test]
fn a_folder_that_takes_no_new_file_fails_before_anything_moves() {
    let e = env();
    e.downloaded();
    let g = fault::set(|op, _, to| {
        (op == Op::Copy && to.is_some_and(|t| t.ends_with(".hzmm-new"))).then(|| fault::os(5)).flatten()
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.starts_with("UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: EPERM"), "{}", err.message);
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.beside().is_empty());
    assert!(e.t.sys.spawned.lock().unwrap().is_empty());
    // The download stays for the next try, which goes through.
    install(&e.t).unwrap();
    assert_eq!(e.exe_text(), "NEW-EXE");
}

#[test]
fn a_copy_that_cannot_be_read_back_is_not_used() {
    let e = env();
    e.downloaded();
    // The copy "succeeds" but nothing lands: there is nothing to check.
    let g = fault::set(|op, _, to| {
        (op == Op::Copy && to.is_some_and(|t| t.ends_with(".hzmm-new"))).then_some(fault::Outcome::Skip)
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.starts_with("UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: ENOENT"), "{}", err.message);
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.beside().is_empty());
}

#[test]
fn an_exe_that_cannot_be_moved_aside_is_left_alone_after_a_few_tries() {
    let e = env();
    e.downloaded();
    let tries = Arc::new(AtomicUsize::new(0));
    let (exe, seen) = (e.exe.clone(), tries.clone());
    let g = fault::set(move |op, from, _| {
        (op == Op::Rename && from == exe).then(|| {
            seen.fetch_add(1, Ordering::SeqCst);
            fault::os(5)
        })?
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.starts_with("UPDATE_EXE_NOT_WRITABLE: Cannot move the current executable aside: EPERM"), "{}", err.message);
    assert_eq!(tries.load(Ordering::SeqCst), SWAP_ATTEMPTS as usize);
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.beside().is_empty());
    assert!(e.t.sys.spawned.lock().unwrap().is_empty());
}

#[test]
fn a_new_version_that_cannot_take_the_exes_name_puts_the_current_one_back() {
    let e = env();
    e.downloaded();
    let g = fault::set(|op, from, _| (op == Op::Rename && from.ends_with(".hzmm-new")).then(|| fault::os(5)).flatten());
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.starts_with("UPDATE_COPY_FAILED: Could not put the new version in place: EPERM"), "{}", err.message);
    assert!(!err.message.contains("is now"));
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.beside().is_empty());
    assert!(e.t.sys.spawned.lock().unwrap().is_empty());
}

#[test]
fn when_the_current_version_cannot_go_back_the_new_one_takes_its_place_after_all() {
    let e = env();
    e.downloaded();
    let tries = Arc::new(AtomicUsize::new(0));
    let seen = tries.clone();
    let g = fault::set(move |op, from, _| {
        if op != Op::Rename {
            return None;
        }
        // The new version is held through the swap's tries; the current one
        // can't go back at all.
        if from.ends_with(".hzmm-new") && seen.fetch_add(1, Ordering::SeqCst) < SWAP_ATTEMPTS as usize {
            return fault::os(32);
        }
        from.ends_with(".hzmm-old").then(|| fault::os(5)).flatten()
    });
    install(&e.t).unwrap();
    drop(g);
    assert_eq!(e.exe_text(), "NEW-EXE");
    assert_eq!(tries.load(Ordering::SeqCst), SWAP_ATTEMPTS as usize + 1);
    assert_eq!(e.spawned(), 1);
    // The current version waits beside it, as after any good install.
    assert_eq!(e.beside().len(), 1);
    assert_eq!(fs::read_to_string(e.aside(".hzmm-old")).unwrap(), "OLD-EXE");
    assert!(log_text(&e.t).contains("Update: could not put the current version back from"));
}

#[test]
fn when_neither_file_can_take_the_exes_name_a_copy_of_the_current_version_does() {
    let e = env();
    e.downloaded();
    let exe = e.exe.clone();
    let g = fault::set(move |op, _, to| (op == Op::Rename && to == Some(exe.as_str())).then(|| fault::os(5)).flatten());
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.starts_with("UPDATE_COPY_FAILED: Could not put the new version in place: EPERM"), "{}", err.message);
    assert_eq!(e.exe_text(), "OLD-EXE");
    // The new version's copy is gone once the current one is back; the
    // current version's own file waits for the next start's cleanup.
    assert_eq!(e.beside().len(), 1);
    assert_eq!(fs::read_to_string(e.aside(".hzmm-old")).unwrap(), "OLD-EXE");
    assert_eq!(e.spawned(), 0);
    // The next try goes through.
    install(&e.t).unwrap();
    assert_eq!(e.exe_text(), "NEW-EXE");
}

#[test]
fn when_nothing_can_be_put_back_it_says_where_the_current_version_is() {
    let e = env();
    e.downloaded();
    let exe = e.exe.clone();
    let g = fault::set(move |op, _, to| {
        (matches!(op, Op::Rename | Op::Copy) && to == Some(exe.as_str())).then(|| fault::os(5)).flatten()
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(err.message.starts_with("UPDATE_RESTORE_FAILED: Could not put the new version in place: EPERM"), "{}", err.message);
    let old = left_at(&err);
    assert_eq!(Path::new(old), Path::new(&e.aside(".hzmm-old")));
    // Neither version is deleted: the current one under that name, the new one beside it.
    assert!(!Path::new(&e.exe).exists());
    assert_eq!(fs::read_to_string(old).unwrap(), "OLD-EXE");
    assert_eq!(fs::read(e.aside(".hzmm-new")).unwrap(), NEW_EXE);
    assert_eq!(e.spawned(), 0);
    // The window names that file and the name it goes back to.
    let shown = friendly_update_error_text(|_| None, &err.message);
    assert!(shown.contains(&format!("Your current version is now {old}. Rename that file to HZMM Manager.exe ")), "{shown}");

    // Another try touches nothing and says the same.
    assert_eq!(install(&e.t).unwrap_err().message, err.message);
    assert_eq!(e.beside().len(), 2);
    assert_eq!(e.spawned(), 0);
    // Once the player has renamed it back, the update goes through.
    fs::rename(old, &e.exe).unwrap();
    install(&e.t).unwrap();
    assert_eq!(e.exe_text(), "NEW-EXE");
}

#[test]
fn a_new_version_that_does_not_start_and_cannot_be_undone_says_where_the_current_one_is() {
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    // The swap goes through; then nothing can take the exe's name.
    let into_exe = Arc::new(AtomicUsize::new(0));
    let (exe, seen) = (e.exe.clone(), into_exe.clone());
    let g = fault::set(move |op, _, to| {
        if to != Some(exe.as_str()) {
            return None;
        }
        match op {
            Op::Rename if seen.fetch_add(1, Ordering::SeqCst) == 0 => None,
            Op::Rename | Op::Copy => fault::os(5),
            _ => None,
        }
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(
        err.message.starts_with("UPDATE_RESTORE_FAILED: Failed to start the new version: blocked by security software"),
        "{}",
        err.message
    );
    let old = left_at(&err);
    assert_eq!(Path::new(old), Path::new(&e.aside(".hzmm-old")));
    assert!(!Path::new(&e.exe).exists());
    assert_eq!(fs::read_to_string(old).unwrap(), "OLD-EXE");
    assert_eq!(fs::read(e.aside(".hzmm-new")).unwrap(), NEW_EXE);
}

#[test]
fn a_new_version_that_does_not_start_stays_in_place_when_it_cannot_be_undone() {
    // It can't be moved aside again: it stays, and the window says where the
    // current version is.
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    let from_exe = Arc::new(AtomicUsize::new(0));
    let (exe, seen) = (e.exe.clone(), from_exe.clone());
    let g = fault::set(move |op, from, _| {
        (op == Op::Rename && from == exe && seen.fetch_add(1, Ordering::SeqCst) > 0).then(|| fault::os(5)).flatten()
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(
        err.message.starts_with("UPDATE_START_FAILED_IN_PLACE: Failed to start the new version: blocked by security software"),
        "{}",
        err.message
    );
    let old = left_at(&err);
    assert_eq!(Path::new(old), Path::new(&e.aside(".hzmm-old")));
    assert_eq!(e.exe_text(), "NEW-EXE");
    assert_eq!(e.beside().len(), 1);
    assert_eq!(fs::read_to_string(old).unwrap(), "OLD-EXE");
    let shown = friendly_update_error_text(|_| None, &err.message);
    assert!(
        shown.contains(&format!("the version you had is now {old}: delete HZMM Manager.exe, then rename that file to HZMM Manager.exe.")),
        "{shown}"
    );

    // Another try would move the new version where the current one is
    // expected: it touches nothing and says the same.
    *e.t.sys.spawn_error.lock().unwrap() = None;
    assert_eq!(install(&e.t).unwrap_err().message, err.message);
    assert_eq!(e.exe_text(), "NEW-EXE");
    assert_eq!(e.beside().len(), 1);
    assert_eq!(e.spawned(), 0);
    // Once the player has put the current version back, the update goes through.
    fs::remove_file(&e.exe).unwrap();
    fs::rename(old, &e.exe).unwrap();
    install(&e.t).unwrap();
    assert_eq!(e.exe_text(), "NEW-EXE");
    assert_eq!(e.spawned(), 1);

    // The current version can't go home: a copy of it does, and the new
    // version is cleared away.
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    let g = fault::set(|op, from, _| (op == Op::Rename && from.ends_with(".hzmm-old")).then(|| fault::os(5)).flatten());
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert_eq!(err.message, "UPDATE_START_FAILED: Failed to start the new version: blocked by security software");
    assert_eq!(e.exe_text(), "OLD-EXE");
    // The current version's own file waits for the next start's cleanup.
    assert_eq!(e.beside().len(), 1);
    assert_eq!(fs::read_to_string(e.aside(".hzmm-old")).unwrap(), "OLD-EXE");
    assert!(log_text(&e.t).contains("Update: a copy of the current version is back at"));

    // Neither it nor a copy of it can: the new version goes back in, and the
    // window says where the current one is.
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    let g = fault::set(|op, from, _| {
        (matches!(op, Op::Rename | Op::Copy) && from.ends_with(".hzmm-old")).then(|| fault::os(5)).flatten()
    });
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(
        err.message.starts_with("UPDATE_START_FAILED_IN_PLACE: Failed to start the new version: blocked by security software"),
        "{}",
        err.message
    );
    assert_eq!(Path::new(left_at(&err)), Path::new(&e.aside(".hzmm-old")));
    assert_eq!(e.exe_text(), "NEW-EXE");
    assert_eq!(e.beside().len(), 1);
    assert_eq!(fs::read_to_string(e.aside(".hzmm-old")).unwrap(), "OLD-EXE");
}

#[test]
fn a_new_version_taken_away_after_it_did_not_start_gives_way_to_the_current_one() {
    // Security software takes the new version away once it has stopped it:
    // moving it aside again finds nothing.
    let taken_away = |exe: String, current_stuck: bool| {
        let from_exe = AtomicUsize::new(0);
        move |op: Op, from: &str, _: Option<&str>| {
            if op == Op::Rename && from == exe && from_exe.fetch_add(1, Ordering::SeqCst) > 0 {
                let _ = std::fs::remove_file(&exe);
                return fault::os(2);
            }
            (current_stuck && matches!(op, Op::Rename | Op::Copy) && from.ends_with(".hzmm-old"))
                .then(|| fault::os(5))
                .flatten()
        }
    };
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    let g = fault::set(taken_away(e.exe.clone(), false));
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert_eq!(err.message, "UPDATE_START_FAILED: Failed to start the new version: blocked by security software");
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.beside().is_empty());
    // Still downloaded, so it can be tried again.
    *e.t.sys.spawn_error.lock().unwrap() = None;
    install(&e.t).unwrap();
    assert_eq!(e.exe_text(), "NEW-EXE");

    // When the current version can't be put back either, the window says
    // where it is.
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    let g = fault::set(taken_away(e.exe.clone(), true));
    let err = install(&e.t).unwrap_err();
    drop(g);
    assert!(
        err.message.starts_with("UPDATE_RESTORE_FAILED: Failed to start the new version: blocked by security software"),
        "{}",
        err.message
    );
    let old = left_at(&err);
    assert!(!Path::new(&e.exe).exists());
    assert_eq!(fs::read_to_string(old).unwrap(), "OLD-EXE");
    assert_eq!(e.beside().len(), 1);
}

#[test]
fn a_new_version_that_does_not_start_is_undone() {
    let e = env();
    e.downloaded();
    *e.t.sys.spawn_error.lock().unwrap() = Some("blocked by security software".into());
    let err = install(&e.t).unwrap_err();
    assert_eq!(err.message, "UPDATE_START_FAILED: Failed to start the new version: blocked by security software");
    assert_eq!(e.exe_text(), "OLD-EXE");
    assert!(e.beside().is_empty());
    // Still downloaded, so it can be tried again.
    *e.t.sys.spawn_error.lock().unwrap() = None;
    install(&e.t).unwrap();
    assert_eq!(e.exe_text(), "NEW-EXE");
}

#[test]
fn a_file_held_for_a_moment_is_tried_again() {
    let e = env();
    e.downloaded();
    let tries = Arc::new(AtomicUsize::new(0));
    let seen = tries.clone();
    let g = fault::set(move |op, from, _| {
        (op == Op::Rename && from.ends_with(".hzmm-new") && seen.fetch_add(1, Ordering::SeqCst) < 2).then(|| fault::os(32)).flatten()
    });
    install(&e.t).unwrap();
    drop(g);
    assert_eq!(e.exe_text(), "NEW-EXE");
    assert_eq!(tries.load(Ordering::SeqCst), 3);
}

#[test]
fn the_previous_versions_process_id_comes_with_the_flag() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(updated_from(&args(&["HZMM.exe", UPDATED_FROM_FLAG, "4242"])), Some(4242));
    assert_eq!(updated_from(&args(&["HZMM.exe", UPDATED_FROM_FLAG])), None);
    assert_eq!(updated_from(&args(&["HZMM.exe", UPDATED_FROM_FLAG, "x"])), None);
    assert_eq!(updated_from(&args(&["HZMM.exe", "nxm://humanitz/mods/1/files/2"])), None);
}

// --- startup cleanup ---------------------------------------------------------------

#[test]
fn startup_clears_the_previous_version_at_once_and_other_leftovers_once_old() {
    let e = env();
    let work = e.t.config_dir_str();
    let app = np::dirname(&e.exe);
    let id = "0123456789abcdef";
    let files = [
        (np::join2(&app, &format!("HZMM Manager.exe.{id}.hzmm-old")), false, true),
        (np::join2(&app, &format!("HZMM Manager.exe.fedcba9876543210.hzmm-old")), true, true),
        (np::join2(&app, &format!("HZMM Manager.exe.{id}.hzmm-new")), false, false),
        (np::join2(&app, &format!("HZMM Manager.exe.{id}.hzmm-new.old")), true, false),
        (np::join2(&app, "HZMM Manager.exe.123.hzmm-new"), true, false),
        (np::join2(&app, "Other.exe.0123456789abcdef.hzmm-old"), true, false),
        (np::join2(&work, &format!("updater-{id}.bat")), true, true),
        (np::join2(&work, &format!("updater-{id}.go")), false, false),
        (np::join2(&work, "updater.bat"), true, true),
        (np::join2(&work, "updater-notanid.bat"), true, false),
        (np::join2(&work, "update-failed.txt"), false, true),
        (np::join2(&work, "config.json.bak"), true, false),
    ];
    let long_ago = filetime::FileTime::from_unix_time(1_000_000_000, 0);
    for (path, old, _) in &files {
        fs::write(path, "x").unwrap();
        if *old {
            filetime::set_file_mtime(path, long_ago).unwrap();
        }
    }
    // A previous version marked read-only goes too.
    let ro = &files[1].0;
    let mut perms = fs::metadata(ro).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(ro, perms).unwrap();

    cleanup_leftovers(&e.t);
    for (path, old, gone) in &files {
        assert_eq!(!Path::new(path).exists(), *gone, "{path} (old: {old})");
    }
    assert_eq!(e.exe_text(), "OLD-EXE");
}

#[test]
fn startup_cleanup_with_folders_that_are_not_there_does_nothing() {
    let t = test_core();
    fs::remove_dir_all(t.config_dir_str()).unwrap();
    cleanup_leftovers(&t);
}

// --- the real Windows behaviour the swap relies on ------------------------------------

#[cfg(windows)]
#[test]
fn a_running_programs_file_can_be_renamed_aside_and_its_exit_awaited() {
    use std::os::windows::process::CommandExt;
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("running.exe");
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    fs::copy(format!("{system}\\System32\\PING.EXE"), &exe).unwrap();
    let mut child = std::process::Command::new(&exe)
        .args(["-n", "3", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .unwrap();
    let aside = root.path().join("running.exe.0123456789abcdef.hzmm-old");
    let renamed = fs::rename(&exe, &aside);
    let exited = crate::sys::wait_for_exit(child.id(), Duration::from_secs(20));
    let _ = child.wait();
    renamed.unwrap();
    assert!(exited);
    // No such process: no wait at all.
    assert!(crate::sys::wait_for_exit(u32::MAX, Duration::from_secs(5)));
}
