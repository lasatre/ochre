//! The dictation shortcut's modes (T3's `useDictationShortcut.ts`): in Auto a tap toggles and a
//! hold records while held; Hold always ends on release; Toggle never does.

use serde::{Deserialize, Serialize};

/// T3's `HOLD_THRESHOLD_MS`: a press held this long counts as a hold.
pub const HOLD_THRESHOLD_MS: u64 = 300;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Auto,
    Hold,
    Toggle,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Auto, Mode::Hold, Mode::Toggle];

    pub fn id(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Hold => "hold",
            Mode::Toggle => "toggle",
        }
    }

    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|m| m.id() == id)
            .unwrap_or_default()
    }
}

/// Whether releasing the key finishes the dictation that this press started.
pub fn finishes_on_release(mode: Mode, held_ms: u64) -> bool {
    mode == Mode::Hold || (mode == Mode::Auto && held_ms >= HOLD_THRESHOLD_MS)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn auto_distinguishes_a_tap_from_a_hold() {
        assert!(!finishes_on_release(Mode::Auto, 0));
        assert!(!finishes_on_release(Mode::Auto, 299));
        assert!(finishes_on_release(Mode::Auto, 300));
        assert!(finishes_on_release(Mode::Auto, 5_000));
    }

    #[test]
    fn hold_always_ends_on_release_and_toggle_never() {
        assert!(finishes_on_release(Mode::Hold, 0));
        assert!(!finishes_on_release(Mode::Toggle, 10_000));
    }

    #[test]
    fn modes_round_trip_and_default_to_auto() {
        for mode in Mode::ALL {
            assert_eq!(Mode::from_id(mode.id()), mode);
        }
        assert_eq!(Mode::from_id("unknown"), Mode::Auto);
        assert_eq!(serde_json::to_string(&Mode::Hold).unwrap(), "\"hold\"");
    }
}
