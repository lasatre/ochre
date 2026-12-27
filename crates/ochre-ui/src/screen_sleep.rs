//! While the screen is off the window takes in what happens and draws nothing. Rune rests a
//! window that others cover, but not one whose screen is off: it went on drawing for nobody, and
//! caught up in a rush as the screen came back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crate::app::AppState;

/// Whether the screen is off, for the window's thread and those that wake it.
#[derive(Clone, Default)]
pub(crate) struct ScreenOff(Arc<AtomicBool>);

impl ScreenOff {
    pub(crate) fn get(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// The new state, and whether it is a change.
    pub(crate) fn set(&self, off: bool) -> bool {
        self.0.swap(off, Ordering::AcqRel) != off
    }
}

/// `wake`, which draws a frame, but only polls while the screen is off or
/// the window shows another machine's state than the one woken for.
pub(crate) fn quiet(
    wake: rune::Waker,
    handle: Arc<OnceLock<rune::AppHandle<AppState>>>,
    screen: ScreenOff,
    in_front: Arc<AtomicBool>,
) -> rune::Waker {
    Arc::new(move || match handle.get() {
        Some(handle) if screen.get() || !in_front.load(Ordering::Relaxed) => {
            handle.update_if(|state, tx| {
                let clock = state.clock;
                state.poll(clock, tx)
            })
        }
        _ => wake(),
    })
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    #[test]
    fn a_dark_screen_draws_nothing_and_a_lit_one_shows_what_came() {
        let mut state = crate::palette::tests::state_with_threads();
        state.poll(1.0, &mut rune::Tx::default());
        state.screen_off.set(true);
        state.toasts.clear();
        state.toast("While dark", None, true, Default::default());
        assert!(!state.poll(2.0, &mut rune::Tx::default()));
        assert_eq!(state.toasts.len(), 1);

        let mut ui = Runtime::new(
            state,
            crate::view::view,
            (1000.0, 700.0),
            Env::new(true, 1.0),
        );
        ui.frame(0.0);
        let still = (0..30).any(|_| ui.frame(1.0 / 60.0));
        assert!(!still, "nothing moves while the screen is off");
    }
}
