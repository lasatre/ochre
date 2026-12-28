//! Handlers for what the window shows of a machine that may not be in front, such as its rows in
//! the sidebar. Rune gives every handler the state in front, whose threads can have the same ids,
//! so each one is made here and finds the state it was drawn from.

use rune::{KeyEvent, PointerPress, TextEdit, Tx};

use crate::app::AppState;
use crate::machines::Place;

/// The machine something was drawn from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Owner(pub(crate) Place);

impl Owner {
    pub(crate) fn of(state: &AppState) -> Self {
        Self(state.place.clone())
    }

    /// For what needs nothing of the window.
    pub(crate) fn act(
        &self,
        act: impl Fn(&mut AppState) + Clone + 'static,
    ) -> impl Fn(&mut AppState) + Clone + 'static {
        let place = self.0.clone();
        move |state| state.on_row(&place, &mut Tx::default(), |state, _| act(state))
    }

    pub(crate) fn tx(
        &self,
        act: impl Fn(&mut AppState, &mut Tx) + 'static,
    ) -> impl Fn(&mut AppState, &mut Tx) + 'static {
        let place = self.0.clone();
        move |state, tx| state.on_row(&place, tx, |state, tx| act(state, tx))
    }

    pub(crate) fn hover(
        &self,
        act: impl Fn(&mut AppState, bool) + 'static,
    ) -> impl Fn(&mut AppState, bool, &mut Tx) + 'static {
        let place = self.0.clone();
        move |state, on, tx| state.on_row(&place, tx, |state, _| act(state, on))
    }

    pub(crate) fn secondary(
        &self,
        act: impl Fn(&mut AppState, PointerPress, &mut Tx) + 'static,
    ) -> impl Fn(&mut AppState, PointerPress, &mut Tx) + 'static {
        let place = self.0.clone();
        move |state, press, tx| state.on_row(&place, tx, |state, tx| act(state, press, tx))
    }

    pub(crate) fn key(
        &self,
        act: impl Fn(&mut AppState, &KeyEvent, &mut Tx) -> bool + 'static,
    ) -> impl Fn(&mut AppState, &KeyEvent, &mut Tx) -> bool + 'static {
        let place = self.0.clone();
        move |state, event, tx| {
            let mut taken = false;
            state.on_row(&place, tx, |state, tx| taken = act(state, event, tx));
            taken
        }
    }

    /// A text field's text. One whose machine or dialog has just gone types into nothing.
    pub(crate) fn edit(
        &self,
        field: impl Fn(&mut AppState) -> Option<&mut TextEdit> + 'static,
    ) -> impl Fn(&mut AppState) -> &mut TextEdit + 'static {
        let place = self.0.clone();
        move |state| {
            if state.at_mut(&place).is_some_and(|s| field(s).is_some()) {
                return state
                    .at_mut(&place)
                    .and_then(&field)
                    .expect("it was there just now");
            }
            state.extra.nowhere = TextEdit::default();
            &mut state.extra.nowhere
        }
    }
}

impl AppState {
    /// The first state that `asks` something, the one in front before the others.
    pub(crate) fn asker(&self, asks: impl Fn(&AppState) -> bool) -> Option<&AppState> {
        if asks(self) {
            return Some(self);
        }
        let places = self.places();
        places
            .iter()
            .filter_map(|place| self.at(place))
            .find(|state| asks(state))
    }
}

/// What tells the elements of the machine at `place` from another's with the same id. This
/// computer's have none.
pub(crate) fn tag(place: &Place) -> String {
    place
        .as_ref()
        .map_or_else(String::new, |key| format!("@{key}"))
}
