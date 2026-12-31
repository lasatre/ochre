//! Where the keyboard goes as threads open and the window comes back, after T3's
//! `restoreFocusOnThreadEnter`, `shouldRefocusComposerOnWindowFocus` and `composerFocusRedirect`.
//! On a touch screen nothing here moves it: focus would bring the keyboard up.

use std::collections::HashMap;

use ochre_core::ThreadId;
use rune::{Key, KeyEvent, Tx};

use crate::app::AppState;

/// Which part of a thread the keyboard was last in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Owner {
    Composer,
    Terminal(String),
}

pub(crate) type Owners = HashMap<ThreadId, Owner>;

/// Rows and buttons of the sidebar: a press leaves the keyboard on them, but they are not where
/// it is wanted.
fn yields(key: &str) -> bool {
    ["thread-", "draft-", "folder-", "section-", "group-"]
        .iter()
        .any(|start| key.starts_with(start))
}

impl AppState {
    pub(crate) fn note_focus(&mut self, owner: Owner) {
        if let Some(id) = self.selected.clone() {
            self.extra.focus_owners.insert(id, owner);
        }
    }

    /// The terminal the open thread's keyboard goes back to, while it is on the screen.
    fn focus_terminal_on_entry(&self) -> Option<String> {
        let docked = !self.files.hidden && self.active_tab() == Some(&crate::files::Tab::Terminal);
        if !self.terminal_open && !docked {
            return None;
        }
        let layout = self.terminal_layout()?;
        match self.extra.focus_owners.get(self.selected.as_ref()?) {
            Some(Owner::Composer) => None,
            Some(Owner::Terminal(id))
                if layout
                    .active_group()
                    .is_some_and(|group| group.terminal_ids.contains(id)) =>
            {
                Some(id.clone())
            }
            _ if self.terminal_open => self.active_terminal_id(),
            _ => None,
        }
    }

    /// A thread was opened: typing goes to its composer, or to the terminal it was last in.
    pub(crate) fn focus_thread(&mut self, tx: &mut Tx) {
        if self.touch() || !self.chat_open() {
            return;
        }
        match self.focus_terminal_on_entry() {
            Some(id) => {
                self.main_composer.edit.focused = false;
                tx.focus_when_shown(crate::terminals::input_key(&id), false);
            }
            None => tx.focus_when_shown("composer", false),
        }
    }

    /// [`Self::focus_thread`] for a draft, which has no terminals, where no `Tx` is at hand.
    pub(crate) fn focus_draft(&mut self) {
        if !self.touch() {
            self.main_composer.edit.focused = true;
        }
    }

    /// The chat is what the window shows, with nothing over it.
    fn chat_uncovered(&self) -> bool {
        self.chat_open()
            && self.page_shown().is_none()
            && !self.palette_open
            && !self.right_panel_maximized()
            && !self.browser.shows_overlay()
    }

    /// The window came back: the composer has the keyboard again, unless something that takes
    /// text or keys of its own has it, or text is selected.
    pub(crate) fn refocus_composer(&mut self, tx: &mut Tx) {
        let kept = self.touch()
            || self.compact()
            || self.terminal_open
            || !self.chat_uncovered()
            || self.rename.is_some()
            || tx.text_selection().is_some()
            || !tx.focused().is_none_or(yields);
        if !kept {
            tx.focus("composer", false);
        }
    }

    /// Nothing has the keyboard: what is typed or pasted belongs in the composer.
    fn redirects_input(&self, tx: &Tx) -> bool {
        tx.focused().is_none() && self.chat_uncovered() && !self.launching
    }

    /// Puts text in what the message box edits: the draft, or the answer to a question unless
    /// that only takes its options.
    fn insert_in_box(&mut self, text: &str) -> bool {
        let Some(key) = self.question_target() else {
            self.main_composer.edit.insert(text);
            self.composer_changed();
            return true;
        };
        if self.answer_is_choice() {
            return false;
        }
        self.question_answers.entry(key).or_default().insert(text);
        true
    }

    /// The question in the message box only takes its options.
    fn answer_is_choice(&self) -> bool {
        self.answering().is_some_and(|request| match &request.kind {
            ochre_core::RequestKind::Questions { questions } => questions
                .get(self.question_step(request))
                .is_some_and(|q| q.min_selections.is_some()),
            _ => false,
        })
    }

    /// A printable key with nothing focused goes to the composer.
    pub(crate) fn type_to_focus(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Key::Text(typed) = &event.key else {
            return false;
        };
        let mods = event.mods;
        let launcher = self.surfaces_open && "btdfas".contains(typed.to_lowercase().as_str());
        if mods.ctrl
            || mods.cmd
            || mods.alt
            || typed.chars().any(char::is_control)
            || launcher
            || !self.redirects_input(tx)
        {
            return false;
        }
        if !self.insert_in_box(typed) {
            return false;
        }
        tx.focus("composer", false);
        true
    }

    /// A paste with nothing focused goes to the composer.
    pub(crate) fn paste_to_focus(&mut self, content: &rune::ClipboardContent, tx: &mut Tx) {
        if !self.redirects_input(tx) {
            return;
        }
        if !self.paste_keys(content, false, tx) && !self.composer_paste(content) {
            if content.text().is_empty() {
                return;
            }
            if !self.insert_in_box(content.text()) {
                return;
            }
        }
        tx.focus("composer", false);
    }
}

#[cfg(test)]
#[path = "thread_focus_tests.rs"]
mod tests;
