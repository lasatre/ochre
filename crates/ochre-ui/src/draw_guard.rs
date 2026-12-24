//! A panic while something is drawn costs that part of the window, not the app: Ochre opens the
//! same thread again at its next start, so one bad message would otherwise keep it from starting.
//! In a browser a panic still ends the page (wasm does not unwind).

use std::panic::{AssertUnwindSafe, catch_unwind};

use ochre_i18n::t;
use rune::{Cx, El, Tx, col, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::AppState;

/// One row of a conversation.
pub(crate) fn row(kit: &Kit, draw: impl FnOnce() -> El) -> El {
    catch_unwind(AssertUnwindSafe(draw)).unwrap_or_else(|_| {
        text(t!("This part of the conversation can't be shown."))
            .key("row-not-drawn")
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap()
    })
}

/// The whole window.
pub(crate) fn window(
    state: &AppState,
    cx: &mut Cx<AppState>,
    draw: impl FnOnce(&AppState, &mut Cx<AppState>) -> El,
) -> El {
    if let Ok(shown) = catch_unwind(AssertUnwindSafe(|| draw(state, cx))) {
        return shown;
    }
    let kit = crate::theme::look(&state.settings.appearance, cx.system_dark()).kit;
    col()
        .key("not-drawn")
        .w_full()
        .h_full()
        .center()
        .padding(24.0)
        .gap(12.0)
        .fill(kit.c.bg_base)
        .children(crate::frame::strip())
        .child(
            text(t!("Ochre could not show this page"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(t!(
                "Your threads are safe and running agents keep working. Close this page to go on."
            ))
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .max_w(420.0)
            .wrap(),
        )
        .child(
            Button::new(t!("Close this page"))
                .variant(ButtonVariant::Outline)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.leave_page(tx))
                .build(&kit)
                .key("not-drawn-close"),
        )
}

impl AppState {
    /// Closes everything open, for a window that cannot draw it.
    fn leave_page(&mut self, tx: &mut Tx) {
        self.settings_open = false;
        self.palette_open = false;
        self.lightbox = None;
        self.files.hidden = true;
        self.show_list(tx);
        self.thread = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(view: fn(&AppState, &mut Cx<AppState>) -> El) -> rune::Runtime<AppState> {
        let state = crate::palette::tests::state_with_threads();
        rune::Runtime::new(state, view, (900.0, 600.0), rune::Env::new(true, 1.0))
    }

    #[test]
    fn a_row_that_panics_leaves_the_others() {
        let mut ui = runtime(|_, _| {
            let kit = Kit::neutral(true);
            col()
                .child(row(&kit, || panic!("cannot draw")))
                .child(row(&kit, || text("fine").key("fine")))
        });
        ui.frame(0.0);
        assert!(ui.presented("row-not-drawn").is_some());
        assert!(ui.presented("fine").is_some());
    }

    #[test]
    fn a_page_that_panics_can_be_closed() {
        let mut ui = runtime(|state, cx| {
            window(state, cx, |state, _| {
                assert!(state.selected.is_none(), "cannot draw");
                text("start").key("start")
            })
        });
        ui.update(|state, _| state.selected = Some(ochre_core::ThreadId::from("t1")));
        ui.frame(0.0);
        assert!(ui.presented("not-drawn").is_some());
        ui.update(|state, tx| state.leave_page(tx));
        ui.frame(1.0);
        assert!(ui.presented("start").is_some());
    }
}
