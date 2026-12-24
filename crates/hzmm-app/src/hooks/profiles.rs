//! hooks/useProfileHandlers.js: mod profiles (create, apply with the missing
//! mods' downloads, delete, export, import).
//!
//! Profiles stay JSON values, as config.json and exported files hold them;
//! core's ui_logic::profiles coerces them into shape.

use crate::bridge::{call, call_untracked};
use crate::hooks::backups::notify_backups_changed;
use crate::hooks::confirm::{close_confirm, show_confirm, ConfirmVariant};
use crate::hooks::guard::guard_game_running;
use crate::hooks::mods::{refresh_mods, MODULES};
use crate::hooks::toast::{add_toast, ToastKind};
use crate::state::{get_setting, persist_setting, t};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::nexus::Validation;
use hzmm_core::saves::AutoBackup;
use hzmm_core::ui_logic::profiles::{
    classify_profile_mods, local_iso_date, mod_is_in_profile, normalize_filename, parse_profile_file, profile_members,
    profile_with_landed, sanitize_profiles,
};
use serde_json::{json, Value};
use std::cell::Cell;

/// The "missing mods" dialog of an apply.
#[derive(Clone, PartialEq, Debug)]
pub struct ImportModal {
    pub profile_id: String,
    pub missing: Vec<String>,
    /// Nexus sources to download (a Premium key is set).
    pub auto: Vec<Value>,
    /// To fetch by hand: the source when known, else `{ filename, displayName }`.
    pub manual: Vec<Value>,
    pub premium: bool,
    /// None of the profile's mods is here: "apply anyway" would enable none,
    /// so the dialog hides it.
    pub all_missing: bool,
    /// The player already answered the game-running question for this apply.
    pub asked_while_running: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ImportProgress {
    pub current: usize,
    pub total: usize,
    pub name: String,
}

pub static PROFILES: GlobalSignal<Vec<Value>> = Signal::global(Vec::new);
pub static ACTIVE_PROFILE_ID: GlobalSignal<Option<String>> = Signal::global(|| None);
pub static NEW_PROFILE_NAME: GlobalSignal<String> = Signal::global(String::new);
pub static APPLYING_PROFILE_ID: GlobalSignal<Option<String>> = Signal::global(|| None);
pub static IMPORT_MODAL: GlobalSignal<Option<ImportModal>> = Signal::global(|| None);
pub static IMPORT_DOWNLOADING: GlobalSignal<bool> = Signal::global(|| false);
pub static IMPORT_PROGRESS: GlobalSignal<Option<ImportProgress>> = Signal::global(|| None);

thread_local! {
    /// A double submit (Enter twice) must not race two creates on one list.
    static CREATING: Cell<bool> = const { Cell::new(false) };
    /// Shared by every apply path: the Nexus check before an apply takes
    /// seconds, and a double click must not run two applies.
    static APPLYING: Cell<bool> = const { Cell::new(false) };
}

/// A profile's id as text (ids were written as strings; an older or
/// hand-made one could be a number).
pub fn profile_id(p: &Value) -> String {
    match &p["id"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The stored list. Core rewrites it itself (a load-order rename migrates
/// its file names), so every read-modify-write starts here, never from the
/// list on screen.
fn read_profiles() -> Vec<Value> {
    sanitize_profiles(&get_setting("profiles", json!([])), Some(t().profileUnnamed))
}

/// The screen and the store in one step.
fn commit_profiles(updated: Vec<Value>) {
    persist_setting("profiles", Value::Array(updated.clone()));
    *PROFILES.write() = updated;
}

/// Reads the stored list again: after a list refresh (the Nexus update flow
/// can migrate file names without saying so) and on mods:updated.
pub fn load_profiles() {
    let profiles = read_profiles();
    if *PROFILES.peek() != profiles {
        *PROFILES.write() = profiles;
    }
}

/// The player changed mods by hand: the active profile no longer describes them.
pub fn clear_active_profile() {
    if ACTIVE_PROFILE_ID.peek().is_some() {
        *ACTIVE_PROFILE_ID.write() = None;
        persist_setting("activeProfileId", Value::Null);
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn release_apply() {
    APPLYING.with(|a| a.set(false));
    *APPLYING_PROFILE_ID.write() = None;
}

fn take_apply(profile_id: &str) -> bool {
    if APPLYING.with(Cell::get) {
        return false;
    }
    APPLYING.with(|a| a.set(true));
    *APPLYING_PROFILE_ID.write() = Some(profile_id.to_string());
    true
}

pub fn handle_create_profile() {
    // JS trim, as the page's check that enables the button.
    let name = hzmm_core::js::trim(&NEW_PROFILE_NAME.peek()).to_string();
    if name.is_empty() || CREATING.with(Cell::get) {
        return;
    }
    CREATING.with(|c| c.set(true));
    // Base names, so a pak switched off later still matches.
    let enabled: Vec<String> = MODULES.peek().iter().filter(|m| m.enabled).map(|m| normalize_filename(&m.filename)).collect();
    spawn_forever(async move {
        let snapshot = call(hzmm_core::mods_profiles::snapshot_configs)
            .await
            .ok()
            .and_then(|s| serde_json::to_value(s).ok())
            .unwrap_or(Value::Null);
        // Where each enabled mod came from on Nexus, taken while every mod is
        // still here: an apply later can download what went missing.
        let names = enabled.clone();
        let sources = call(move |c| hzmm_core::nexus::resolve_nexus_sources(c, &names)).await;
        let profile = json!({
            "id": format!("profile-{}", now_ms()),
            "name": name,
            "enabledModFilenames": enabled,
            "nexusSources": serde_json::to_value(sources).unwrap_or_else(|_| json!([])),
            "configSnapshot": snapshot,
            "createdAt": local_iso_date(chrono::Local::now()),
        });
        let mut list = read_profiles();
        list.push(profile);
        commit_profiles(list);
        NEW_PROFILE_NAME.write().clear();
        add_toast(t().toastProfileCreated, ToastKind::Success);
        CREATING.with(|c| c.set(false));
    });
}

/// Puts the profile's mods in place. `extra_failed`: failures the caller
/// already had (downloads), so the toast tells a partial apply (a mod that
/// would not switch and settings that could not be written count too).
async fn apply_profile_now(profile: Value, extra_failed: usize) {
    // Every world save first (core keeps the newest 5 of these). Best-effort:
    // a failed backup never blocks the apply.
    if let Ok(AutoBackup::Made { .. }) = call(hzmm_core::saves::auto_backup).await {
        notify_backups_changed();
    }
    // Against a fresh scan, read again after every switch: a hybrid's halves
    // switch together, and a pak's name changes with its state. Ids stay.
    let mut live = call(hzmm_core::mods::list_mods).await;
    let ids: Vec<String> = live.iter().map(|m| m.id.clone()).collect();
    let names: Vec<&str> = live.iter().map(|m| m.filename.as_str()).collect();
    let members = profile_members(&profile, &names);
    let mut failed = extra_failed;
    for id in ids {
        let Some(m) = live.iter().find(|m| m.id == id) else { continue };
        if m.enabled == mod_is_in_profile(&members, &m.filename) {
            continue;
        }
        let filename = m.filename.clone();
        if call(move |c| hzmm_core::mods::toggle(c, &filename)).await.is_err() {
            // A hybrid partner may have settled it already: counted, not fatal.
            failed += 1;
        }
        live = call(hzmm_core::mods::list_mods).await;
    }
    if profile["configSnapshot"].is_object() {
        let snapshot = profile["configSnapshot"].clone();
        failed += call(move |c| hzmm_core::mods_profiles::restore_configs(c, &snapshot)).await.unwrap_or(1);
    }
    refresh_mods(false).await;
    *ACTIVE_PROFILE_ID.write() = Some(profile_id(&profile));
    persist_setting("activeProfileId", profile["id"].clone());
    let t = t();
    if failed > 0 {
        add_toast(format!("{} ({failed} ✕)", t.toastProfileApplied), ToastKind::Warning);
    } else {
        add_toast(t.toastProfileApplied, ToastKind::Success);
    }
}

fn start_apply(profile: Value) {
    let id = profile_id(&profile);
    if !take_apply(&id) {
        return;
    }
    spawn_forever(async move {
        apply_profile_now(profile, 0).await;
        release_apply();
    });
}

async fn apply_profile_flow(id: String, asked_while_running: bool) {
    // The guard is taken here: the game-running question before this has no
    // "cancelled" answer to release it from.
    if !take_apply(&id) {
        return;
    }
    let found = read_profiles().into_iter().find(|p| profile_id(p) == id);
    let ready = match found {
        None => None,
        Some(profile) => {
            // Only asks Nexus: quitting doesn't wait for it.
            let premium = matches!(call_untracked(hzmm_core::nexus::validate).await, Validation::Premium { .. });
            let installed: Vec<String> = MODULES.peek().iter().map(|m| m.filename.clone()).collect();
            let classified = classify_profile_mods(&profile, &installed, premium);
            if classified.missing.is_empty() {
                Some(profile)
            } else {
                let wanted = profile["enabledModFilenames"]
                    .as_array()
                    .map_or(0, |a| a.iter().filter_map(Value::as_str).map(normalize_filename).filter(|n| !n.is_empty()).count());
                *IMPORT_MODAL.write() = Some(ImportModal {
                    profile_id: id.clone(),
                    all_missing: classified.missing.len() >= wanted,
                    missing: classified.missing,
                    auto: classified.auto,
                    manual: classified.manual,
                    premium,
                    asked_while_running,
                });
                None
            }
        }
    };
    // Released before the question below, which may stay up and never answers
    // when cancelled. Without one, start_apply takes it again at once.
    release_apply();
    let Some(profile) = ready else { return };
    // The Nexus check took a moment: a game started meanwhile is asked about now.
    if asked_while_running {
        start_apply(profile);
    } else {
        guard_game_running(move |_| start_apply(profile.clone()));
    }
}

/// Applying switches mods (and may download some): asked once up front while
/// the game runs.
pub fn handle_apply_profile(id: String) {
    if APPLYING.with(Cell::get) || !PROFILES.peek().iter().any(|p| profile_id(p) == id) {
        return;
    }
    guard_game_running(move |asked| {
        spawn_forever(apply_profile_flow(id.clone(), asked));
    });
}

/// The dialog's "Download & Apply". The dialog may have stayed open while the
/// game started: asked first then, unless the player already confirmed.
pub fn import_download_and_apply() {
    let Some(m) = IMPORT_MODAL.peek().clone() else { return };
    if APPLYING.with(Cell::get) {
        return;
    }
    // Deleted meanwhile: nothing to ask about, the dialog just closes.
    if !PROFILES.peek().iter().any(|p| profile_id(p) == m.profile_id) {
        *IMPORT_MODAL.write() = None;
        return;
    }
    let asked = m.asked_while_running;
    let run = move || {
        if !take_apply(&m.profile_id) {
            return;
        }
        *IMPORT_DOWNLOADING.write() = true;
        let m = m.clone();
        spawn_forever(async move {
            let finish = || {
                release_apply();
                *IMPORT_DOWNLOADING.write() = false;
                *IMPORT_PROGRESS.write() = None;
                *IMPORT_MODAL.write() = None;
            };
            // Pinned files that were gone, so the latest main file came instead.
            let mut drifted = Vec::new();
            let mut failed = Vec::new();
            // What came, by the name the profile wants it by.
            let mut landed = Vec::new();
            for (i, source) in m.auto.iter().enumerate() {
                let name = source["displayName"].as_str().unwrap_or_default().to_string();
                *IMPORT_PROGRESS.write() = Some(ImportProgress { current: i + 1, total: m.auto.len(), name: name.clone() });
                let wanted = source["filename"].as_str().unwrap_or_default().to_string();
                let source = source.clone();
                match call(move |c| hzmm_core::nexus::install_source(c, &source)).await {
                    Ok(got) => {
                        if got.fell_back_to_latest {
                            drifted.push(name);
                        }
                        landed.push((wanted, got.landed));
                    }
                    Err(_) => failed.push(name),
                }
            }
            refresh_mods(false).await;
            // The stored copy: core may have migrated its names meanwhile.
            let mut list = read_profiles();
            let Some(at) = list.iter().position(|p| profile_id(p) == m.profile_id) else {
                finish();
                return;
            };
            let mut renamed = false;
            for (wanted, landed) in &landed {
                if let Some(now) = profile_with_landed(&list[at], wanted, landed) {
                    list[at] = now;
                    renamed = true;
                }
            }
            let profile = list[at].clone();
            if renamed {
                commit_profiles(list);
            }
            apply_profile_now(profile, failed.len()).await;
            finish();
            let t = t();
            if !failed.is_empty() {
                add_toast(format!("{}: {}", t.nexusInstallFailedToast, failed.join(", ")), ToastKind::Warning);
            }
            if !drifted.is_empty() {
                add_toast(format!("{}{}", t.toastProfileVersionDrift, drifted.join(", ")), ToastKind::Warning);
            }
        });
    };
    if asked {
        run();
    } else {
        guard_game_running(move |_| run());
    }
}

/// The dialog's "Skip & apply anyway".
pub fn import_apply_anyway() {
    let Some(m) = IMPORT_MODAL.peek().clone() else { return };
    if APPLYING.with(Cell::get) {
        return;
    }
    let asked = m.asked_while_running;
    let run = move || {
        if APPLYING.with(Cell::get) {
            return;
        }
        *IMPORT_MODAL.write() = None;
        if !take_apply(&m.profile_id) {
            return;
        }
        let id = m.profile_id.clone();
        spawn_forever(async move {
            if let Some(profile) = read_profiles().into_iter().find(|p| profile_id(p) == id) {
                apply_profile_now(profile, 0).await;
            }
            release_apply();
        });
    };
    if asked {
        run();
    } else {
        guard_game_running(move |_| run());
    }
}

/// X / backdrop / Escape: closes without applying (not while downloading).
pub fn close_import_modal() {
    if !*IMPORT_DOWNLOADING.peek() {
        *IMPORT_MODAL.write() = None;
    }
}

pub fn handle_delete_profile(id: String) {
    let t = t();
    show_confirm(
        t.confirmDeleteProfileTitle,
        t.confirmDeleteProfileDesc,
        move || {
            commit_profiles(read_profiles().into_iter().filter(|p| profile_id(p) != id).collect());
            if ACTIVE_PROFILE_ID.peek().as_deref() == Some(id.as_str()) {
                *ACTIVE_PROFILE_ID.write() = None;
                persist_setting("activeProfileId", Value::Null);
            }
            add_toast(crate::state::t().toastProfileDeleted, ToastKind::Warning);
            close_confirm();
        },
        ConfirmVariant::Danger,
    );
}

/// `name` with everything but [A-Za-z0-9_-] as `_`, as the download name.
/// React's regex had no u flag, so it replaced UTF-16 units: an emoji (two
/// units) became two `_`.
fn export_file_name(name: &str) -> String {
    let mut safe = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            safe.push(c);
        } else {
            safe.push_str(&"_".repeat(c.len_utf16()));
        }
    }
    format!("{safe}.json")
}

/// Saves the profile as a file others can import, with where each mod came
/// from on Nexus (so theirs can download what they lack).
pub fn handle_export_profile(id: String) {
    let Some(mut profile) = read_profiles().into_iter().find(|p| profile_id(p) == id) else { return };
    spawn_forever(async move {
        // The sources taken at creation (every mod was here then); a live
        // look-up for older profiles that have none.
        let has_sources = profile["nexusSources"].as_array().is_some_and(|a| !a.is_empty());
        if !has_sources {
            let names: Vec<String> =
                profile["enabledModFilenames"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            let sources = call(move |c| hzmm_core::nexus::resolve_nexus_sources(c, &names)).await;
            profile["nexusSources"] = serde_json::to_value(sources).unwrap_or_else(|_| json!([]));
        }
        let Ok(data) = serde_json::to_string_pretty(&profile) else { return };
        let name = export_file_name(profile["name"].as_str().unwrap_or_default());
        // Downloads, where 1.x's export (a browser download) went.
        let Some(path) = crate::dialogs::save_file(dirs::download_dir(), &name, "JSON", &["json"]).await else { return };
        let t = t();
        // A failure reads as Node's fs errors do (`EPERM: operation not
        // permitted, open '<file>'`), never in Windows' own words.
        match call(move |_| hzmm_core::fsx::write_bytes(&path, data.as_bytes())).await {
            Ok(()) => add_toast(t.toastProfileExported, ToastKind::Success),
            Err(e) => add_toast(hzmm_core::Error::from(e).message, ToastKind::Error),
        }
    });
}

pub fn handle_import_profile() {
    spawn_forever(async {
        // JSON files first, every file one choice away, as 1.x's file input
        // (accept=".json") offered them.
        let all_files = hzmm_core::main_text::main_text(&hzmm_core::locale::current_locale(crate::bridge::core())).all_files;
        let Some(path) = crate::dialogs::select_file(&[("JSON", &["json"]), (all_files, &["*"])]).await else { return };
        // Decoded as 1.x's File.text() decoded it (a BOM picks UTF-8 or UTF-16
        // and is dropped, invalid bytes become U+FFFD). A missing or blank
        // name, or file names that are not a list, are refused (no fallback
        // name for a file).
        let parsed = call(move |_| std::fs::read(&path).ok().and_then(|bytes| parse_profile_file(&bytes))).await;
        let t = t();
        let Some(mut imported) = parsed else {
            add_toast(t.toastProfileImportError, ToastKind::Error);
            return;
        };
        imported["id"] = Value::String(now_ms().to_string());
        imported["createdAt"] = Value::String(local_iso_date(chrono::Local::now()));
        let mut list = read_profiles();
        list.push(imported);
        commit_profiles(list);
        add_toast(t.toastProfileImported, ToastKind::Success);
    });
}

pub fn init_profiles() {
    load_profiles();
    // Any truthy stored id (JS if (activeId)).
    let id = match get_setting("activeProfileId", Value::Null) {
        Value::String(s) if !s.is_empty() => Some(s),
        Value::Number(n) if n.as_f64() != Some(0.0) => Some(n.to_string()),
        _ => None,
    };
    if id.is_some() {
        *ACTIVE_PROFILE_ID.write() = id;
    }
}

#[cfg(test)]
mod tests {
    use super::export_file_name;

    #[test]
    fn export_names_keep_only_safe_characters() {
        assert_eq!(export_file_name("My Profile 1"), "My_Profile_1.json");
        assert_eq!(export_file_name("a-b_c"), "a-b_c.json");
        assert_eq!(export_file_name("模組"), "__.json");
        // One `_` per UTF-16 unit, as React's replace gave: two for an emoji.
        assert_eq!(export_file_name("Run😀"), "Run__.json");
        assert_eq!(export_file_name("𠮷a"), "__a.json");
    }
}
