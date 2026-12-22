//! T3's `/fork`: a new thread from the last finished reply. It is offered while the thread's last
//! reply can be forked, in the main chat and in side chats, and leaves a draft that holds more
//! than text alone.

use ochre_core::{ItemKind, TurnId};
use ochre_i18n::t;

use crate::app::AppState;

/// T3's `isForkComposerCommand`.
pub(crate) fn is_command(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case("/fork")
}

impl AppState {
    /// The turn `/fork` branches from: the one that wrote the last reply, once it has ended.
    pub(crate) fn fork_target(&self) -> Option<TurnId> {
        let thread = self.view()?;
        let last = thread
            .items
            .iter()
            .rev()
            .find(|i| matches!(i.kind, ItemKind::AssistantText { .. }))?;
        let turn = thread.turns.iter().find(|t| t.id == last.turn_id)?;
        (!turn.status.is_open()).then(|| turn.id.clone())
    }

    /// Attachments, context chips or a reply in the draft, which a fork would lose.
    fn draft_holds_more_than_text(&self) -> bool {
        let composer = self.cs();
        !composer.pending.is_empty()
            || composer.reply_to.is_some()
            || composer
                .edit
                .pills()
                .any(|(_, id)| crate::review::is_context(id))
    }

    /// `/fork` picked in the command menu, its token still in the draft. Returns whether the
    /// token goes.
    pub(crate) fn pick_fork(&mut self) -> bool {
        !self.draft_holds_more_than_text() && self.fork_latest()
    }

    /// A send that is `/fork`: forks instead. Returns whether the send was taken.
    pub(crate) fn send_is_fork(&mut self, typed: &str) -> bool {
        if !is_command(typed)
            || self.subject_id().is_none()
            || self.cs().editing_queued.is_some()
            || self.pending_approval().is_some()
            || self.question_target().is_some()
            || self.draft_holds_more_than_text()
        {
            return false;
        }
        if self.fork_latest() {
            self.cs_mut().edit.replace_text("");
            self.composer_changed();
        }
        true
    }

    fn fork_latest(&mut self) -> bool {
        let (Some(thread), Some(turn)) = (self.subject_id(), self.fork_target()) else {
            self.toast(
                t!("Cannot fork from the last response."),
                None,
                false,
                ochre_wire::source_control::Cta::None,
            );
            return false;
        };
        self.fork_from_turn(thread, turn, "fork-command".into());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relationships_ui::tests::summary;
    use crate::view::tests::{item, turn};
    use ochre_core::{ThreadActivity, ThreadId, TurnStatus};

    fn state_with(status: TurnStatus, items: Vec<ochre_core::Item>) -> AppState {
        let mut state = crate::browser_ui::tests::state();
        let mut thread = crate::side_chat_ui::tests::fixture("thread-a");
        thread.side_chat = None;
        state.selected = Some(ThreadId::from("thread-a"));
        state.thread = Some(ochre_wire::ThreadView {
            summary: summary(thread, ThreadActivity::Idle),
            turns: vec![turn(status)],
            items,
            requests: Vec::new(),
        });
        state
    }

    fn reply() -> ochre_core::Item {
        let text = "Done.".to_owned();
        item("reply", 2, ItemKind::AssistantText { text })
    }

    #[test]
    fn fork_is_offered_for_a_finished_reply_only() {
        let offered = |state: &mut AppState| {
            state.cs_mut().edit.replace_text("/fo");
            let menu = state.command_menu().map(|(_, rows)| rows);
            menu.is_some_and(|rows| rows.iter().any(|r| r.name == "fork"))
        };
        let mut done = state_with(TurnStatus::Completed, vec![reply()]);
        assert!(done.fork_target().is_some() && offered(&mut done));
        let mut working = state_with(TurnStatus::Running, vec![reply()]);
        assert!(working.fork_target().is_none() && !offered(&mut working));
        let mut silent = state_with(TurnStatus::Completed, Vec::new());
        assert!(!offered(&mut silent));
    }

    #[test]
    fn a_send_forks_or_says_why_not_and_keeps_a_draft_with_attachments() {
        let mut state = state_with(TurnStatus::Completed, vec![reply()]);
        state.cs_mut().edit.replace_text(" /Fork ");
        assert!(state.send_is_fork(" /Fork "));
        assert_eq!(state.cs().edit.text, "");
        assert!(state.chat.forking.contains("fork-command"));

        let mut state = state_with(TurnStatus::Running, vec![reply()]);
        state.cs_mut().edit.replace_text("/fork");
        assert!(state.send_is_fork("/fork"));
        assert_eq!(state.cs().edit.text, "/fork", "the draft stays");
        assert_eq!(state.toasts.len(), 1);

        let mut state = state_with(TurnStatus::Completed, vec![reply()]);
        let link = ("citation".to_owned(), "label".to_owned());
        state.cs_mut().reply_to = Some(link);
        assert!(!state.send_is_fork("/fork"), "it goes as a message");
        assert!(!state.pick_fork());
        assert!(!state.send_is_fork("/fork now"));
    }
}
