//! Whether a timeline keeps its live end in view (T3's `useTimelineFollow`). A viewport that
//! sticks to its bottom follows again whenever it finds itself within half a point of the end,
//! also when the end came to it: a tool row that folded or a "Thinking" row that left would pull
//! someone reading a little further up back down with the next words. So the reader decides here:
//! any scroll up lets go, and only their own way back to the end, or "Scroll to end", follows.

use crate::app::AppState;
use ochre_core::TurnId;
use rune::{El, ScrollPos, ScrollSource, ScrollSpec, Tx, WheelEvent};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Coming down counts as reaching the end this close to it, once the reader had been further
/// away (T3's `TIMELINE_FOLLOW_REARM_THRESHOLD_PX`): words that arrive keep moving the end.
const REARM: f32 = 40.0;
/// As close as an end that was reached.
const AT_END: f32 = 1.0;
/// A step this small still counts as the end to the viewport, which would swallow it.
const SWALLOWED: f32 = 0.5;

#[derive(Clone, Copy, Debug, Default)]
struct Reading {
    released: bool,
    offset: f32,
    max: f32,
    /// The reader was further from the end than `REARM` since they let go.
    left: bool,
    /// A jump by the app is under way: ending at the end follows it.
    jumping: bool,
    /// A thread just opened somewhere in its history, which may be its end.
    opening: bool,
    /// A row that was opened let go, not a scroll.
    by_row: bool,
}

impl Reading {
    fn below(&self) -> f32 {
        self.max - self.offset
    }

    fn follow(&mut self) {
        *self = Self {
            offset: self.offset,
            max: self.max,
            ..Self::default()
        };
    }

    fn release(&mut self) {
        // Content that fits has no other place to be.
        if self.max > AT_END && !self.released {
            self.released = true;
            self.left = self.below() > REARM;
        }
    }

    fn seen(&mut self, offset: f32, max: f32, by_hand: bool) {
        let last = *self;
        (self.offset, self.max) = (offset, max);
        let down = offset > last.offset;
        if !self.released {
            // From the very end a hand can only go up, whatever the end did in that frame.
            let up = offset < last.offset || (!down || last.below() <= 0.01) && last.max > 0.0;
            if by_hand && up {
                self.release();
            }
            return;
        }
        self.left |= self.below() > REARM;
        self.opening &= !by_hand;
        self.jumping &= !by_hand;
        self.by_row &= !by_hand;
        let near = if self.left { REARM } else { AT_END };
        let arrived = if by_hand {
            down && self.below() <= near
        } else {
            (self.jumping && down || self.opening) && self.below() <= AT_END
        };
        if arrived || max <= AT_END {
            self.follow();
        }
    }
}

#[derive(Default)]
pub(crate) struct TimelineFollow {
    readings: Rc<RefCell<HashMap<String, Reading>>>,
    /// The timelines drawn as let go of.
    released: HashSet<String>,
    /// The wheel event under way is over a scroll box inside the timeline.
    inner_wheel: bool,
    /// The first row in view of each timeline.
    first: HashMap<String, String>,
    /// That row when another machine's timelines took over, and how far below the top it was.
    left_at: HashMap<String, (String, f32)>,
}

impl TimelineFollow {
    fn change(&mut self, key: &str, change: impl FnOnce(&mut Reading)) {
        let mut readings = self.readings.borrow_mut();
        let reading = readings.entry(key.to_owned()).or_default();
        change(reading);
        if reading.released {
            self.released.insert(key.to_owned());
        } else {
            self.released.remove(key);
        }
    }

    /// The timeline shows its end from here on.
    pub(crate) fn follow(&mut self, key: &str) {
        self.change(key, Reading::follow);
    }

    /// [`Self::follow`] for a caller without a [`Tx`]: the next tick scrolls there.
    pub(crate) fn come_to_end(&mut self, key: &str) {
        if let Some(reading) = self.readings.borrow_mut().get_mut(key) {
            reading.follow();
        }
    }

    /// A row is about to open under the reader's hand, or to close: closing the one they let go
    /// of the end for follows again if that shows the end.
    fn hold(&mut self, key: &str, opens: bool) {
        self.change(key, |r| {
            if opens {
                r.by_row |= !r.released;
                r.release();
                r.jumping = false;
            } else {
                r.opening = r.by_row;
            }
        });
    }

    /// The timeline opens on a row of its history.
    pub(crate) fn open_at_row(&mut self, key: &str) {
        self.change(key, |r| {
            *r = Reading {
                released: true,
                left: true,
                opening: true,
                ..*r
            }
        });
    }

    pub(crate) fn first_row(&mut self, key: &str, row: Option<String>) {
        match row {
            Some(row) => self.first.insert(key.to_owned(), row),
            None => self.first.remove(key),
        };
    }

    /// Another machine's timelines take over. `rects` holds the timelines by key and their rows
    /// by `timeline/row`.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn go_away(&mut self, rects: &HashMap<String, [f32; 4]>) {
        let at = |(key, row): (&String, &String)| {
            let below = rects.get(&format!("{key}/{row}"))?[1] - rects.get(key)?[1];
            Some((key.clone(), (row.clone(), below)))
        };
        self.left_at = self.first.iter().filter_map(at).collect();
    }

    /// The timelines are drawn anew after another machine's were on screen: each goes back to
    /// where its reader was.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn come_back(&mut self, tx: &mut Tx) {
        for (key, reading) in self.readings.borrow_mut().iter_mut() {
            if reading.released {
                // An offset alone would miss: rows not drawn yet only have a guessed height.
                match self.left_at.remove(key) {
                    Some((row, below)) => tx.scroll_key_to(row, below),
                    None => tx.scroll_to_y(key.clone(), reading.offset),
                }
                // Being drawn at the top first is not a scroll.
                (reading.jumping, reading.opening) = (false, false);
            } else {
                tx.scroll_to_bottom_instant(key.clone());
            }
        }
    }

    /// The app is about to scroll to a row or by a page.
    pub(crate) fn jump(&mut self, key: &str) {
        self.change(key, |r| {
            r.release();
            r.jumping = r.released;
        });
    }
}

impl AppState {
    /// The timeline that shows `turn`.
    fn timeline_with(&self, turn: &TurnId) -> String {
        let shows = |view: &ochre_wire::ThreadView| view.turns.iter().any(|t| &t.id == turn);
        let side = self
            .side_views()
            .filter_map(|(_, view)| view)
            .find(|view| shows(view));
        match side {
            Some(view) if !self.thread.as_ref().is_some_and(shows) => {
                timeline_of(&Some(view.summary.thread.id.clone()))
            }
            _ => timeline_of(&None),
        }
    }

    /// Opens or closes the row keyed `key`, which stays where it was pressed (T3's
    /// `preserveDisclosurePosition`): following would push it out of view.
    pub(crate) fn toggle_row(&mut self, key: String, turn: &TurnId, tx: &mut Tx) {
        let timeline = self.timeline_with(turn);
        self.follow.hold(&timeline, !self.expanded.contains(&key));
        // A call on its own is keyed as the group it would be.
        tx.keep_on_screen(format!("group-{key}"));
        tx.keep_on_screen(key.clone());
        self.toggle_expanded(key);
    }

    /// [`Self::toggle_row`] for a turn's fold, which opens rows after itself: as in T3, a
    /// timeline that follows a running turn goes on following it.
    pub(crate) fn toggle_fold(&mut self, key: String, turn: &TurnId, tx: &mut Tx) {
        let timeline = self.timeline_with(turn);
        let working = std::iter::once(&self.thread)
            .flatten()
            .chain(self.side_views().filter_map(|(_, view)| view))
            .filter(|view| view.turns.iter().any(|t| &t.id == turn))
            .any(|view| view.summary.activity != ochre_core::ThreadActivity::Idle);
        if working && !self.follow.released.contains(&timeline) {
            self.toggle_expanded(key);
        } else {
            self.toggle_row(key, turn, tx);
        }
    }

    /// Draws a timeline the reader let go of, or came back to the end of, since the last view.
    pub(crate) fn timeline_follow_tick(&mut self, tx: &mut Tx) -> bool {
        let follow = &mut self.follow;
        let mut changed = false;
        for (key, reading) in follow.readings.borrow().iter() {
            if reading.released == follow.released.contains(key) {
                continue;
            }
            changed = true;
            if reading.released {
                follow.released.insert(key.clone());
            } else {
                follow.released.remove(key);
                if reading.below() > SWALLOWED {
                    tx.scroll_to_bottom(key.clone());
                }
            }
        }
        changed
    }
}

/// The key of the main timeline, or of a side chat's.
pub(crate) fn timeline_of(pane: &crate::composer::Pane) -> String {
    pane.as_ref()
        .map_or_else(|| "timeline".to_owned(), |id| format!("side-timeline-{id}"))
}

/// Makes `scroller` the viewport of the timeline `key`.
pub(crate) fn viewport(scroller: El, state: &AppState, key: &str) -> El {
    let readings = state.follow.readings.clone();
    let wake = state.wake.clone();
    let seen_key = key.to_owned();
    let wheel_key = key.to_owned();
    scroller
        .scroll(ScrollSpec {
            stick_bottom: !state.follow.released.contains(key),
        })
        .on_scroll_offset(move |at: ScrollPos| {
            let by_hand = matches!(at.source, ScrollSource::Direct | ScrollSource::Momentum);
            let mut readings = readings.borrow_mut();
            let reading = readings.entry(seen_key.clone()).or_default();
            let released = reading.released;
            reading.seen(at.offset[1], at.max[1], by_hand);
            if reading.released != released {
                wake();
            }
        })
        .on_wheel(move |state: &mut AppState, e: WheelEvent, tx: &mut Tx| {
            let inner = std::mem::take(&mut state.follow.inner_wheel);
            let small = e.dy > 0.0 && e.dy <= SWALLOWED && e.dy > e.dx.abs();
            if small && !inner && !e.mods.ctrl && !state.follow.released.contains(&wheel_key) {
                state.follow.change(&wheel_key, Reading::release);
            } else {
                tx.live_only();
            }
            false
        })
}

/// A box that scrolls by itself inside a timeline: a wheel over it is not the timeline's.
pub(crate) fn inner(scroller: El) -> El {
    scroller.on_wheel(|state: &mut AppState, _: WheelEvent, tx: &mut Tx| {
        state.follow.inner_wheel = true;
        tx.live_only();
        false
    })
}
