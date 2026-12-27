//! A thread whose history is not here yet: T3's "Loading messages..." until it arrives, and
//! "Could not sync messages" with a Retry once it stays away. Such a thread is never shown as an
//! empty (or a deleted) one.

use std::collections::BTreeMap;

use ochre_client::ConnectionState;
use ochre_core::ThreadId;
use ochre_i18n::t;
use ochre_wire::{ThreadSummary, ThreadView};
use rune::{El, Tx, col, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// How long a connected host may take before the thread says that its messages did not come.
const PATIENCE: f64 = 10.0;

pub(crate) struct Wait {
    since: f64,
    failed: bool,
}

pub(crate) type Waits = BTreeMap<ThreadId, Wait>;

/// Whether `view` lacks turns its summary knows of.
pub(crate) fn lacks_history(view: &ThreadView) -> bool {
    let ThreadSummary {
        has_completed_turn,
        has_user_message,
        ..
    } = view.summary;
    view.turns.is_empty() && (has_completed_turn || has_user_message)
}

impl AppState {
    fn waits_for_history(&self) -> Vec<ThreadId> {
        let missing = |view: Option<&ThreadView>| view.is_none_or(lacks_history);
        let main = self
            .selected
            .iter()
            .filter(|_| missing(self.thread.as_ref()));
        let side = self.side_views().filter(|(_, view)| missing(*view));
        main.chain(side.map(|(id, _)| id)).cloned().collect()
    }

    /// Gives each history on its way its time; true when one ran out of it.
    pub(crate) fn thread_loading_tick(&mut self, tx: &mut Tx) -> bool {
        let waiting = self.waits_for_history();
        let waits = &mut self.extra.history_waits;
        waits.retain(|id, _| waiting.contains(id));
        if waiting.is_empty() {
            return false;
        }
        let (clock, connected) = (self.clock, self.client.connection().is_connected());
        let mut changed = false;
        for id in waiting {
            let wait = waits.entry(id).or_insert(Wait {
                since: clock,
                failed: false,
            });
            if !connected {
                // The connection band says why, and a new connection asks again.
                changed |= std::mem::take(&mut wait.failed);
                wait.since = clock;
            } else if !wait.failed {
                if clock >= wait.since + PATIENCE {
                    wait.failed = true;
                    changed = true;
                } else {
                    tx.wake_at(wait.since + PATIENCE);
                }
            }
        }
        changed
    }

    fn retry_history(&mut self, id: &ThreadId) {
        self.extra.history_waits.remove(id);
        self.client.reload_thread(id);
    }
}

/// Nothing is on its way from a machine that is offline: the thread was never opened here.
fn machine_is_away(state: &AppState) -> Option<String> {
    let name = state.machine_name.as_deref()?;
    let gone = !matches!(
        state.client.connection(),
        ConnectionState::Connected | ConnectionState::Connecting
    );
    (gone && state.outage_shows()).then(|| t!("{name} is offline", name = name))
}

pub(crate) fn placeholder(state: &AppState, id: &ThreadId, kit: &Kit) -> El {
    let place = col().w_full().grow(1.0).center().gap(8.0).padding(24.0);
    let line = |words: String| text(words).font(kit.ty.ui).color(kit.c.text_muted);
    if state.extra.history_waits.get(id).is_some_and(|w| w.failed) {
        let id = id.clone();
        return place
            .key("thread-load-failed")
            .role("alert")
            .child(glyph(&icons::ALERT, 16.0, kit.c.warning.icon))
            .child(line(t!("Could not sync messages")))
            .child(
                Button::new(t!("Retry"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| state.retry_history(&id))
                    .build(kit)
                    .key("thread-load-retry"),
            );
    }
    if let Some(words) = machine_is_away(state) {
        return place
            .key("thread-load-away")
            .child(glyph(&icons::ALERT, 16.0, kit.c.icon_muted))
            .child(line(words));
    }
    place
        .key("thread-loading")
        .child(Spinner::new().size(16.0).color(kit.c.icon_muted).build(kit))
        .child(line(t!("Loading messages...")))
}
