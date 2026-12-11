//! T3's message actions: the copy button with its check mark (`MessageCopyButton`), "Fork from
//! this response" and "Reply to this response" on assistant messages, and the fold on a long
//! user message ("Show full message").

use std::collections::HashSet;
use std::time::Duration;

use ochre_core::{ItemId, TurnId};
use ochre_i18n::t;
use rune::{El, Icon, Tx, el, row};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::view::glyph;

/// T3's `ANCHORED_COPY_TOAST_TIMEOUT_MS`: how long a copy button shows its check mark.
const COPY_TICK: Duration = Duration::from_millis(1_000);

/// State of the chat view's own controls.
#[derive(Default)]
pub(crate) struct ChatState {
    /// The copy button showing its check mark.
    pub(crate) copied: Option<String>,
    /// A fork from an assistant message that has not finished.
    pub(crate) forking: HashSet<String>,
}

impl AppState {
    /// A copy button was pressed: it shows its check mark for a moment.
    pub(crate) fn mark_copy_button(&mut self, key: String) {
        self.chat.copied = Some(key.clone());
        self.spawn_message(async move {
            tokio::time::sleep(COPY_TICK).await;
            Incoming::CopyTickDone(key)
        });
    }

    pub(crate) fn copy_tick_done(&mut self, key: String) {
        if self.chat.copied.as_deref() == Some(&key) {
            self.chat.copied = None;
        }
    }

    /// T3's `onForkFromRun`: a new thread branching after the turn that wrote this response.
    pub(crate) fn fork_from_turn(&mut self, turn_id: TurnId, key: String) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        if !self.chat.forking.insert(key.clone()) {
            return;
        }
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let result = ochre
                .fork_thread(&thread_id, &turn_id, "")
                .await
                .map(|_| ())
                .map_err(|error| error.to_string());
            Incoming::ForkFromTurnDone { key, result }
        });
    }

    pub(crate) fn fork_from_turn_done(&mut self, key: &str, result: Result<(), String>) {
        self.chat.forking.remove(key);
        if let Err(error) = result {
            self.error = Some(error);
        }
    }
}

/// T3's `MessageCopyButton`: a ghost icon button that copies `text` and shows a check mark.
pub(crate) fn copy_button(
    state: &AppState,
    key: String,
    icon: &'static Icon,
    label: String,
    text: String,
    kit: &Kit,
) -> El {
    let copied = state.chat.copied.as_deref() == Some(key.as_str());
    let press_key = key.clone();
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover);
    if copied {
        button = button.opacity(0.9);
    } else {
        button = button.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            tx.copy(text.clone());
            state.mark_copy_button(press_key.clone());
        });
    }
    button.child(if copied {
        glyph(&icons::CHECK, 15.0, kit.c.text_accent)
    } else {
        glyph(icon, 15.0, kit.c.icon_muted)
    })
}

/// T3's "Fork from this response" button.
pub(crate) fn fork_button(state: &AppState, item_id: &ItemId, turn_id: &TurnId, kit: &Kit) -> El {
    let key = format!("fork-{item_id}");
    let busy = state.chat.forking.contains(&key);
    let turn_id = turn_id.clone();
    let press_key = key.clone();
    let label = t!("Fork from this response");
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .opacity(if busy { 0.5 } else { 1.0 })
        .on_press(move |state: &mut AppState| {
            state.fork_from_turn(turn_id.clone(), press_key.clone());
        })
        .child(glyph(&icons::GIT_FORK, 15.0, kit.c.icon_muted))
}

/// The meta row under an assistant message: copy, fork, reply, then the time (T3's order).
pub(crate) fn assistant_meta(buttons: Vec<El>, time: El) -> El {
    row()
        .h(28.0)
        .center_y()
        .gap(2.0)
        .group_opacity(0.0, 1.0)
        .children(buttons)
        .child(time)
}

/// The buttons under assistant message `item_id`: copy (only the last message of a turn, as
/// T3's `showAssistantCopyButton`), and fork once the turn has finished.
pub(crate) fn assistant_buttons(
    state: &AppState,
    item_id: &ItemId,
    source: &str,
    kit: &Kit,
) -> Vec<El> {
    use ochre_core::ItemKind;
    let Some(thread) = state.thread.as_ref() else {
        return Vec::new();
    };
    let Some(item) = thread.items.iter().find(|i| &i.id == item_id) else {
        return Vec::new();
    };
    let terminal = thread
        .items
        .iter()
        .rfind(|i| i.turn_id == item.turn_id && matches!(i.kind, ItemKind::AssistantText { .. }))
        .is_some_and(|last| &last.id == item_id);
    let finished = thread
        .turns
        .iter()
        .find(|turn| turn.id == item.turn_id)
        .is_some_and(|turn| !turn.status.is_open());
    let mut buttons = Vec::new();
    if terminal && !source.trim().is_empty() {
        buttons.push(copy_button(
            state,
            format!("copy-{item_id}"),
            &icons::COPY,
            t!("Copy message"),
            source.to_owned(),
            kit,
        ));
    }
    if finished {
        buttons.push(fork_button(state, item_id, &item.turn_id, kit));
    }
    buttons
}
