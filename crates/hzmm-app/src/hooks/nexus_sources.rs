//! hooks/useNexusSources.js: filename → Nexus lookups shared by the link
//! ("claim"), "open on Nexus" and rollback features.

use crate::bridge::{call, call_untracked};
use crate::hooks::confirm::{show_confirm, ConfirmVariant};
use crate::hooks::mods::{refresh_mods, MODULES};
use crate::hooks::toast::{add_toast, ToastKind};
use crate::hooks::update_checker::run_check;
use crate::i18n::fill;
use crate::state::{show_error_toast, t};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use hzmm_core::mods_order::is_pak_form_of_mod;
use hzmm_core::nexus_claim;
use hzmm_core::types::{InstalledArchive, ModType, ModVersionInfo, ScannedMod};
use hzmm_core::Core;
use std::cell::Cell;
use std::collections::HashMap;

/// A row's newest kept previous version.
#[derive(Clone, PartialEq, Debug)]
pub struct Rollback {
    pub mod_id: i64,
    pub snapshot: ModVersionInfo,
}

/// filename (`.disabled` stripped) → Nexus mod id.
pub static LINKED_MAP: GlobalSignal<HashMap<String, i64>> = Signal::global(HashMap::new);
/// filename (`.disabled` stripped) → the version to roll back to.
pub static ROLLBACK_MAP: GlobalSignal<HashMap<String, Rollback>> = Signal::global(HashMap::new);

/// The file name in its enabled form (the Nexus lookups' key).
pub fn strip_disabled(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".disabled") {
        name[..name.len() - ".disabled".len()].to_string()
    } else {
        name.to_string()
    }
}

/// Does the snapshot restore this row's mod?
pub fn snapshot_holds_mod(snapshot: &ModVersionInfo, filename: &str, kind: Option<ModType>) -> bool {
    snapshot.mods.iter().any(|m| match kind {
        Some(ModType::Ue4ss) => m.mod_type == ModType::Ue4ss && m.name == filename,
        _ => m.mod_type == ModType::Pak && is_pak_form_of_mod(filename, &m.name),
    })
}

/// Reads both lookups again (after the list changed, a link, a rollback).
pub async fn refresh_nexus_sources() {
    let modules = MODULES.peek().clone();
    let filenames: Vec<String> = modules.iter().map(|m| m.filename.clone()).filter(|f| !f.is_empty()).collect();
    let (sources, versions) = call(move |c| {
        let sources = if filenames.is_empty() { Vec::new() } else { hzmm_core::nexus::resolve_nexus_sources(c, &filenames) };
        (sources, hzmm_core::nexus::list_mod_versions(c))
    })
    .await;
    let type_of: HashMap<String, ModType> = modules.iter().map(|m| (strip_disabled(&m.filename), m.kind)).collect();
    let linked: HashMap<String, i64> = sources.iter().map(|s| (s.filename.clone(), s.mod_id)).collect();
    let mut rollback = HashMap::new();
    for s in &sources {
        let Some(list) = versions.get(&s.mod_id.to_string()) else { continue };
        // A page can have several files installed: a row offers the newest
        // kept version of its own file (appliesTo), matched by the mods it
        // holds when the snapshot came without appliesTo.
        let own = list.iter().find(|v| match &v.applies_to {
            Some(applies) => applies.contains(&s.filename),
            None => snapshot_holds_mod(v, &s.filename, type_of.get(&s.filename).copied()),
        });
        if let Some(v) = own {
            rollback.insert(s.filename.clone(), Rollback { mod_id: s.mod_id, snapshot: v.clone() });
        }
    }
    *LINKED_MAP.write() = linked;
    *ROLLBACK_MAP.write() = rollback;
}

thread_local! {
    /// A look for the hand-installed mods is under way; the mods changed
    /// meanwhile.
    static LOOKING: Cell<bool> = const { Cell::new(false) };
    static LOOK_AGAIN: Cell<bool> = const { Cell::new(false) };
}

/// After every change to the mods: those without a Nexus link are looked up
/// (nexus_claim).
pub async fn claim_mods() {
    LOOK_AGAIN.set(true);
    if LOOKING.replace(true) {
        return;
    }
    while LOOK_AGAIN.replace(false) {
        claim(nexus_claim::claim_mods).await;
    }
    LOOKING.set(false);
}

/// Nexus downloads the player imported: linked by what their names say.
pub async fn claim_archives(imported: Vec<InstalledArchive>) {
    claim(move |c| nexus_claim::claim_archives(c, &imported)).await;
}

/// When `find` linked mods to their pages, everything that shows it follows.
async fn claim(find: impl FnOnce(&Core) -> usize + Send + 'static) {
    // Quitting doesn't wait for Nexus: the links are written whole or not at
    // all, and found again at the next start.
    if call_untracked(find).await > 0 {
        crate::hooks::nexus_browse::on_mods_updated();
        tokio::join!(refresh_nexus_sources(), run_check(true));
    }
}

/// App.jsx handleLinkedDone: a mod was just linked to its Nexus page. Its
/// update verdict is wanted now, not after the 6 h throttle.
pub fn handle_linked_done() {
    spawn_forever(async {
        tokio::join!(refresh_nexus_sources(), run_check(true));
    });
}

/// App.jsx handleRollbackMod: after a warning, puts the kept previous version
/// back; then the list, the lookups and the update badges (the newer version
/// is available again) are refreshed.
pub fn handle_rollback_mod(m: &ScannedMod) {
    let Some(info) = ROLLBACK_MAP.peek().get(&strip_disabled(&m.filename)).cloned() else { return };
    let texts = t();
    let version = match info.snapshot.version.as_deref() {
        Some(v) if !v.is_empty() => format!(" (v{v})"),
        _ => String::new(),
    };
    show_confirm(
        texts.rollback,
        fill(texts.rollbackConfirm, &[("v", version.as_str())]),
        move || {
            let (mod_id, dir) = (info.mod_id, info.snapshot.dir.clone());
            spawn_forever(async move {
                match call(move |c| hzmm_core::nexus::rollback_mod(c, mod_id, &dir)).await {
                    Ok(_) => {
                        add_toast(t().rollbackDone, ToastKind::Success);
                        refresh_mods(false).await;
                        tokio::join!(refresh_nexus_sources(), run_check(true));
                    }
                    Err(e) => show_error_toast(t().rollbackFailed, &e.message),
                }
            });
        },
        ConfirmVariant::Warning,
    );
}