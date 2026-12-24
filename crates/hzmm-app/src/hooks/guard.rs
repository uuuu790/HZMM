//! hooks/useGameRunningGuard.js: Nexus installs and updates (and profile
//! applies) change mod files like the Library's own actions, so they ask the
//! same question while the game runs (it keeps its paks open: replacing one
//! fails, a new one only applies after a restart).

use crate::hooks::confirm::{queue_confirm, ConfirmVariant};
use crate::hooks::game::IS_GAME_RUNNING;
use crate::state::t;
use dioxus::prelude::*;

/// `run(false)` at once when the game isn't running; otherwise asks, and runs
/// `run(true)` once the player confirms. The question is queued: a guard
/// reached after a wait must not take over a question on screen (replacing a
/// Nexus link's question would answer it "no" for the player).
pub fn guard_game_running(run: impl Fn(bool) + 'static) {
    if !*IS_GAME_RUNNING.peek() {
        run(false);
        return;
    }
    let t = t();
    queue_confirm(t.gameRunningWarning, t.gameRunningWarningDesc, move || run(true), ConfirmVariant::Warning, None);
}
