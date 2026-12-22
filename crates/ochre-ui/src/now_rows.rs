//! What the thread is doing now, at the end of its timeline (T3's `ThreadNow.tsx`): a Stop the
//! agent has not confirmed, with Force stop.

use ochre_core::{Millis, ThreadId, TurnId};
use ochre_i18n::{jsx, t};
use ochre_wire::{ThreadParams, method, source_control::Cta, threads::ForceStopParams};
use rune::{El, Tx, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::{format_duration, glyph, now_millis};

/// T3's `CLAUDE_STOP_CONFIRM_TIMEOUT_MS`, in seconds.
const CONFIRM: f64 = 10.0;
/// How often an unconfirmed Stop is looked at again.
const LOOK_AGAIN: f64 = 5.0;

/// A Stop this window asked for, until the agent confirms it.
pub(crate) struct StopWatch {
    pub(crate) thread: ThreadId,
    asked_at: Millis,
    /// When to ask the host next, on the window's clock.
    look: f64,
    /// The turn the agent still works on, once ten seconds passed without an answer.
    pub(crate) unanswered: Option<TurnId>,
    forcing: bool,
    tick: f64,
}

impl AppState {
    pub(crate) fn watch_stop(&mut self, thread: ThreadId) {
        self.extra.stop_watch = Some(StopWatch {
            thread,
            asked_at: now_millis(),
            look: self.clock + CONFIRM,
            unanswered: None,
            forcing: false,
            tick: 0.0,
        });
    }

    pub(crate) fn stop_watch_tick(&mut self, tx: &mut Tx) -> bool {
        let clock = self.clock;
        let selected = self.selected.clone();
        let Some(watch) = self.extra.stop_watch.as_mut() else {
            return false;
        };
        if clock < watch.look {
            tx.wake_at(watch.look);
        } else {
            watch.look = clock + LOOK_AGAIN;
            tx.wake_at(watch.look);
            let thread = watch.thread.clone();
            let params = ThreadParams {
                thread_id: thread.clone(),
            };
            self.call_then::<method::ThreadStopUnanswered>(params, move |state, answer| {
                let Some(watch) = state
                    .extra
                    .stop_watch
                    .as_mut()
                    .filter(|w| w.thread == thread)
                else {
                    return;
                };
                match answer {
                    Ok(stop) if stop.turn_id.is_some() => watch.unanswered = stop.turn_id,
                    // The host could not say: look again.
                    Err(_) => {}
                    Ok(_) => state.extra.stop_watch = None,
                }
            });
        }
        // The seconds count only while the line is on screen.
        match self.extra.stop_watch.as_mut() {
            Some(watch)
                if watch.unanswered.is_some() && selected.as_ref() == Some(&watch.thread) =>
            {
                let due = clock >= watch.tick;
                crate::app::wake_every(clock, &mut watch.tick, 1.0, tx);
                due
            }
            _ => false,
        }
    }

    pub(crate) fn unanswered_stop(&self, thread: &ThreadId) -> Option<&StopWatch> {
        self.extra
            .stop_watch
            .as_ref()
            .filter(|w| &w.thread == thread && w.unanswered.is_some())
    }

    fn force_stop(&mut self) {
        let Some(watch) = self.extra.stop_watch.as_mut().filter(|w| !w.forcing) else {
            return;
        };
        let Some(turn_id) = watch.unanswered.clone() else {
            return;
        };
        watch.forcing = true;
        let params = ForceStopParams {
            thread_id: watch.thread.clone(),
            turn_id,
        };
        self.engine_then::<method::ThreadForceStop>(params, false, |state, done| {
            state.extra.stop_watch = None;
            if let Err(error) = done {
                state.toast(
                    t!("Could not force stop the agent"),
                    Some(error),
                    true,
                    Cta::None,
                );
            }
        });
    }
}

/// T3's `InlineButton`: words in a line that act.
pub(crate) fn inline_button(
    kit: &Kit,
    key: &str,
    label: String,
    disabled: bool,
    press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let button = el()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .radius(kit.radius.sm)
        .child(text(label).font(kit.ty.small_medium).color(kit.c.text_base));
    if disabled {
        button.disabled(true).opacity(0.5)
    } else {
        button.focusable(true).on_press_tx(press)
    }
}

/// T3's `runStopNowItem`.
pub(crate) fn unanswered_stop_row(watch: &StopWatch, kit: &Kit) -> El {
    let small = |s: String| text(s).font(kit.ty.small);
    row()
        .w_full()
        .px(4.0)
        .gap(6.0)
        .center_y()
        .child(glyph(&icons::ALERT, 14.0, kit.c.warning.icon))
        .child(small(jsx!("Agent not responding to Stop")).color(kit.c.text_muted))
        .child(
            small(jsx!(
                "It may be short on memory. Force stop kills its processes."
            ))
            .color(kit.c.text_faint)
            .shrink()
            .min_w(0.0)
            .truncate(),
        )
        .child(
            small(format_duration(now_millis() - watch.asked_at))
                .color(kit.c.text_muted)
                .ml(6.0),
        )
        .child(inline_button(
            kit,
            "force-stop",
            if watch.forcing {
                jsx!("Force stopping...")
            } else {
                jsx!("Force stop")
            },
            watch.forcing,
            |state: &mut AppState, _| state.force_stop(),
        ))
}
