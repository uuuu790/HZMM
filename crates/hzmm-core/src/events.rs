//! Main → UI pushes (IpcEventMap in src/preload/api.d.ts).

use crate::types::{LocalModRef, Ue4ssMissing};

#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    /// `mods:updated` — the installed-mod list changed behind the UI's back.
    ModsUpdated,
    /// `mods:download-progress` — percent 0–100, or -1 once when the size is unknown.
    DownloadProgress(i32),
    /// `ue4ss:progress`
    Ue4ssProgress(i32),
    /// `ue4ss:needs-repair`
    Ue4ssNeedsRepair { missing: Ue4ssMissing },
    /// `app-update:progress`
    AppUpdateProgress(i32),
    /// `app-update:install-failed` — the updater's error message.
    AppUpdateInstallFailed(String),
    /// `game:running`
    GameRunning(bool),
    /// `game:vanilla-restored`
    VanillaRestored { restored: usize },
    /// `nxm:install-started`
    NxmInstallStarted { mod_id: i64, file_id: i64 },
    /// `nxm:install-done`
    NxmInstallDone { mod_id: i64, file_id: i64, mods: Vec<LocalModRef>, updated: bool },
    /// `nxm:install-failed` — error `NEXUS_API_KEY_REQUIRED` when no key is set.
    NxmInstallFailed { mod_id: i64, error: String },
    /// `nxm:wrong-game`
    NxmWrongGame { game: String },
    /// `nxm:confirm-game-running`
    NxmConfirmGameRunning { request_id: String, mod_id: i64, file_id: i64 },
    /// The UI language changed (TS onLocaleChange: the tray menu re-renders).
    LocaleChanged(String),
}

pub type EventSink = std::sync::Arc<dyn Fn(CoreEvent) + Send + Sync>;
