//! Escape stops a run only when pressed twice: one stray press must not end hours of work, and
//! that of the subagents with it. A shortcut the user chose for Stop instead works at once.

use std::time::Duration;

use ochre_core::ThreadId;
use ochre_core::time::Instant;
use ochre_i18n::t;
use rune::{El, Tx};
use rune_kit::Kit;

use crate::app::AppState;

/// Long enough to read the hint and decide.
const WINDOW: Duration = Duration::from_millis(2500);
const VK_ESCAPE: u32 = 0x1b;

#[derive(Default)]
pub(crate) struct StopKey {
    asked: Option<Asked>,
    next_check: f64,
}

struct Asked {
    thread: ThreadId,
    until: Instant,
    /// Escape came up since the first press; a held key repeats without that.
    released: bool,
}

impl AppState {
    /// The Stop shortcut on the running thread.
    pub(crate) fn stop_key(&mut self, tx: &mut Tx) {
        let Some(thread) = self.subject_id() else {
            return;
        };
        let escape = self
            .shortcut_of("thread.stop")
            .is_none_or(|s| s.key == "escape");
        let now = Instant::now();
        let asked = self
            .extra
            .stop_key
            .asked
            .as_ref()
            .filter(|asked| asked.thread == thread && now < asked.until);
        if !escape || asked.is_some_and(|asked| asked.released) {
            self.extra.stop_key.asked = None;
            self.interrupt();
        } else if asked.is_none() {
            self.extra.stop_key = StopKey {
                asked: Some(Asked {
                    thread,
                    until: now + WINDOW,
                    released: self.key_is_down(VK_ESCAPE) != Some(true),
                }),
                next_check: 0.0,
            };
            self.stop_key_tick(tx);
        }
    }

    /// Sees Escape come up, and the hint's end.
    pub(crate) fn stop_key_tick(&mut self, tx: &mut Tx) -> bool {
        let released = self.key_is_down(VK_ESCAPE) != Some(true);
        let Some(asked) = &mut self.extra.stop_key.asked else {
            return false;
        };
        asked.released |= released;
        if Instant::now() >= asked.until {
            self.extra.stop_key.asked = None;
            return true;
        }
        crate::app::wake_every(self.clock, &mut self.extra.stop_key.next_check, 0.03, tx);
        false
    }

    fn asks_to_stop(&self) -> bool {
        self.extra.stop_key.asked.as_ref().is_some_and(|asked| {
            self.threads.iter().any(|s| {
                s.thread.id == asked.thread && s.activity != ochre_core::ThreadActivity::Idle
            })
        })
    }
}

pub(crate) fn hint(state: &AppState, kit: &Kit) -> Option<El> {
    state.asks_to_stop().then(|| {
        crate::settings_dialogs::press_hint(
            kit,
            "stop-hint",
            t!("Press {shortcut} again to stop", shortcut = "Esc"),
        )
    })
}

#[cfg(test)]
#[path = "stop_key_tests.rs"]
mod tests;
