//! services/process-detector.ts — is the game running?
//!
//! Only the shipping process counts: the root HumanitZ.exe is a small
//! launcher that can outlive a crash. One check at a time; whoever asks while
//! a check runs gets that check's answer.

use crate::ctx::Core;
use regex::Regex;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

pub const GAME_PROCESS_NAMES: &[&str] = &["HumanitZ-Win64-Shipping.exe"];

static VALID_EXE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9._-]+$").unwrap());

#[derive(Default)]
pub struct State {
    last: Mutex<Option<(Instant, bool)>>,
    /// How many times the game was asked about (tests count checks with it).
    #[cfg(test)]
    pub asked: std::sync::atomic::AtomicUsize,
}

fn check(core: &Core) -> bool {
    GAME_PROCESS_NAMES
        .iter()
        .filter(|n| VALID_EXE_NAME.is_match(n))
        .any(|n| core.sys.process_running(n))
}

pub fn is_game_running(core: &Core) -> bool {
    #[cfg(test)]
    core.state.game_running.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let asked = Instant::now();
    let mut last = core.state.game_running.last.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, value)) = *last {
        // A check that finished after we started waiting is the one we waited on.
        if at >= asked {
            return value;
        }
    }
    let value = check(core);
    *last = Some((Instant::now(), value));
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;

    #[test]
    fn detects_only_the_shipping_process() {
        let t = test_core();
        t.sys.running.lock().unwrap().push("HumanitZ.exe".into());
        assert!(!is_game_running(&t));
        t.sys.running.lock().unwrap().push("humanitz-win64-shipping.EXE".into());
        assert!(is_game_running(&t));
    }
}
