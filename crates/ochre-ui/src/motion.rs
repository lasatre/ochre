//! What moves in Ochre, and how fast. rune springs every layout change and fades every new
//! element for a third of a second unless told not to; T3's pages, threads and tabs switch at
//! once. So the window's content is [`still`], what opens over it fades shortly ([`floating`]),
//! and the few things that explain themselves by moving (a dragged row, a swipe, panels when
//! their animation is on) say so where they are drawn. The system's Reduce Motion wins over all
//! of it, in rune.

use std::cell::RefCell;

use rune::{Curve, Easing, Edge, Effect, El, Spring, Transition, col};
use rune_kit::Kit;

use crate::app::AppState;

/// How long what floats takes to appear and to go, and a control to change, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pace {
    pub(crate) enter: f32,
    pub(crate) exit: f32,
    pub(crate) control: f32,
}

pub(crate) const PACE: Pace = Pace {
    enter: 0.12,
    exit: 0.1,
    control: 0.12,
};

/// Rows stepping aside for a dragged one, and a swiped row coming to rest.
const FOLLOW: Spring = Spring::new(0.25, 0.0);

/// The kit's own controls (switches, checkboxes, dialogs' surfaces).
pub(crate) fn set_kit(kit: &mut Kit) {
    kit.motion.control = Spring::new(PACE.control, 0.0);
    kit.motion.overlay = Spring::new(PACE.control, 0.0);
    kit.motion.disclosure = Spring::NONE;
}

/// Every change inside `content` lands at once: layout, rows, what appears and goes, colours.
/// Hover colours and the kit's controls keep their own short fades.
pub(crate) fn still(content: El) -> El {
    content.instant_changes().motion(Spring::NONE)
}

/// A menu, dialog, tooltip or toast: it fades in and out as a whole, and what is in it is still.
/// Its parent must not be [`still`], or it comes and goes at once.
pub(crate) fn floating(surface: El) -> El {
    still(surface)
        .transition(Transition::opacity())
        .transition_motion(
            Curve::tween(PACE.enter, Easing::EASE_OUT),
            Curve::tween(PACE.exit, Easing::EASE_OUT),
        )
}

/// The place of several [`floating`] things: it only holds them, and goes as the last one does.
pub(crate) fn list(place: El) -> El {
    let fade = Transition {
        removal: Effect::opacity(0.0),
        ..Transition::identity()
    };
    place
        .motion(Spring::NONE)
        .transition(fade)
        .transition_motion(
            rune::Anim::INSTANT,
            Curve::tween(PACE.exit, Easing::EASE_OUT),
        )
}

/// A row that moves while a finger or the pointer drags something: its offset springs.
pub(crate) fn following(row: El) -> El {
    row.animated_changes().motion(FOLLOW)
}

/// T3's panel animation setting, in seconds; `None` at 0, its default.
fn panel_seconds(state: &AppState) -> Option<f32> {
    let ms = state.settings.appearance.panel_animation_ms.min(400);
    (ms > 0).then(|| f32::from(ms) / 1000.0)
}

/// The window's row of sidebar, page and side panel. Without panel animations it is still; with
/// them only its parts are, so the panels can slide.
pub(crate) fn window(root: El, state: &AppState) -> El {
    if panel_seconds(state).is_some() {
        root.motion(Spring::NONE)
    } else {
        still(root)
    }
}

/// A side panel: with panel animations on it slides in from `edge` and out again.
pub(crate) fn panel(panel: El, state: &AppState, edge: Edge) -> El {
    let panel = still(panel);
    match panel_seconds(state) {
        Some(seconds) => slide(panel, seconds, edge),
        None => panel.transition(Transition::none()),
    }
}

fn slide(panel: El, seconds: f32, edge: Edge) -> El {
    let curve = || Curve::tween(seconds, Easing::EASE_OUT);
    panel
        .transition(Transition::move_edge(edge))
        .transition_motion(curve(), curve())
}

/// The page beside the panels: it makes room for them as they slide, laid out at the size it
/// ends up with. Changing the page itself is instant.
pub(crate) fn beside(page: El, state: &AppState) -> El {
    let page = still(page).transition(Transition::none());
    let Some(seconds) = panel_seconds(state) else {
        return page;
    };
    col()
        .key("beside-panels")
        .h_full()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .animated_changes()
        .transition(Transition::none())
        .frame_motion(Curve::tween(seconds, Easing::EASE_OUT))
        .child(page)
}

/// The page with a drawer under it that slides up from the bottom.
pub(crate) fn over_drawer(page: El, drawer: Option<El>, state: &AppState) -> El {
    let Some(seconds) = panel_seconds(state) else {
        return page.children(drawer);
    };
    col()
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .child(beside(page, state))
        .children(drawer.map(|d| {
            // Inside a still page what slides must say so itself.
            slide(col().key("bottom-panel").w_full(), seconds, Edge::Bottom)
                .animated_changes()
                .child(still(d).transition(Transition::none()))
        }))
}

thread_local! {
    /// The switch pressed since the last frame, and the one the frame being drawn slides.
    static PRESSED: RefCell<[Option<String>; 2]> = const { RefCell::new([None, None]) };
}

/// Call before drawing a frame.
pub(crate) fn begin_frame() {
    PRESSED.with_borrow_mut(|[pressed, sliding]| *sliding = pressed.take());
}

/// The kit's switch. In a [`still`] page only the one just pressed slides its thumb: any other
/// is where it is because the page changed.
pub(crate) struct Switch {
    kit: rune_kit::Switch,
    label: String,
}

impl Switch {
    pub(crate) fn new(on: bool) -> Self {
        Self {
            kit: rune_kit::Switch::new(on),
            label: String::new(),
        }
    }

    fn map(mut self, change: impl FnOnce(rune_kit::Switch) -> rune_kit::Switch) -> Self {
        self.kit = change(self.kit);
        self
    }

    pub(crate) fn web(self) -> Self {
        self.map(rune_kit::Switch::web)
    }

    pub(crate) fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        let label = self.label.clone();
        self.map(|s| s.label(label))
    }

    pub(crate) fn hide_label(self) -> Self {
        self.map(rune_kit::Switch::hide_label)
    }

    pub(crate) fn disabled(self, disabled: bool) -> Self {
        self.map(|s| s.disabled(disabled))
    }

    pub(crate) fn on_toggle(self, on: impl Fn(&mut AppState) + 'static) -> Self {
        let label = self.label.clone();
        self.map(|s| {
            s.on_toggle(move |state: &mut AppState| {
                PRESSED.with_borrow_mut(|[pressed, _]| *pressed = Some(label.clone()));
                on(state)
            })
        })
    }

    pub(crate) fn build(self, kit: &Kit) -> El {
        let slides = PRESSED.with_borrow(|[_, sliding]| sliding.as_ref() == Some(&self.label));
        let switch = self.kit.build(kit);
        if slides {
            switch.animated_changes()
        } else {
            switch
        }
    }
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
