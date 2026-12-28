//! A page in a browser shows the one host it came from ([`crate::machines`] is for desktops).

use std::sync::mpsc::Receiver;

use ochre_core::ThreadId;
use rune::{El, Tx};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::palette::Row;
use crate::theme::Look;

/// There is only the host's own.
pub(crate) type Place = Option<std::convert::Infallible>;
pub(crate) type Badges = std::rc::Rc<std::cell::RefCell<std::collections::HashMap<Place, usize>>>;

pub(crate) struct Fleet;
#[derive(Default)]
pub(crate) struct Ui;

pub(crate) fn for_here<T>(
    then: impl FnOnce(&mut AppState, T, &mut Tx) + 'static,
) -> impl FnOnce(&mut AppState, T, &mut Tx) + 'static {
    then
}

pub(crate) fn update_words(_: &str, _: bool) -> String {
    String::new()
}

pub(crate) fn switcher(_: &AppState, _: &Look) -> Option<El> {
    None
}

pub(crate) fn composer_chip(_: &AppState, _: &Kit) -> Option<El> {
    None
}

pub(crate) fn section(_: &AppState, _: &Kit) -> Option<El> {
    None
}

pub(crate) fn dialogs(_: &AppState, _: &Kit, _: &mut Vec<El>) {}

pub(crate) fn palette_rows(_: &AppState) -> Vec<Row> {
    Vec::new()
}

pub(crate) fn blank(_: &AppState, _: &Kit) -> El {
    rune::el()
}

impl AppState {
    pub(crate) fn try_again(&self) {
        self.client.reconnect();
    }

    pub(crate) fn machine_blank(&self) -> bool {
        false
    }

    pub(crate) fn name_of(&self, _: &Place) -> String {
        String::new()
    }

    pub(crate) fn machines_nudge(&self) {}

    pub(crate) fn machines_tick(&mut self, _: f64, _: &mut Tx) -> bool {
        false
    }

    pub(crate) fn next_message(&mut self, inbox: &Receiver<Incoming>) -> Option<Incoming> {
        inbox.try_recv().ok()
    }

    pub(crate) fn on_machine(
        &mut self,
        _: &Place,
        tx: &mut Tx,
        act: impl FnOnce(&mut AppState, &mut Tx),
    ) {
        act(self, tx);
    }

    pub(crate) fn each_parked(&mut self, _: impl FnMut(&mut AppState)) {}

    pub(crate) fn bring_forward(&mut self, _: &Place, _: &mut Tx) -> bool {
        true
    }

    pub(crate) fn open_on(&mut self, _: &Place, thread: ThreadId, tx: &mut Tx) {
        self.select_thread(thread, tx);
    }

    pub(crate) fn open_pairing(&mut self, _: Place, _: &mut Tx) {}
}
