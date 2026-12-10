//! T3's suggested next prompt (`usePromptSuggestion.ts`): the next message Claude Code predicted,
//! shown as the empty composer's placeholder with a Tab key cap. Tab takes it, Esc dismisses it
//! for that turn.

use ochre_core::{ThreadActivity, TurnStatus};

use crate::app::AppState;

impl AppState {
    /// The prediction to offer in the subject composer: the setting is on, the thread is idle in
    /// its own right (not a side chat or a delegated task), the turn it follows is the latest
    /// one and completed, Esc has not dismissed it, and nothing else needs the placeholder.
    pub(crate) fn offered_suggestion(&self) -> Option<String> {
        if !self.settings.prompt_suggestions || self.subject_pane().is_some() {
            return None;
        }
        let thread = self.view()?;
        if thread.summary.activity != ThreadActivity::Idle
            || thread.summary.thread.delegated_from.is_some()
            || thread.summary.thread.side_chat.is_some()
            || self.launching
            || self.fresh_armed.contains(&thread.summary.thread.id)
            || !self.cs().edit.text.is_empty()
            || !self.any_provider_enabled()
        {
            return None;
        }
        let suggestion = self.ochre.prompt_suggestion(&thread.summary.thread.id)?;
        let latest = thread.turns.iter().max_by_key(|t| t.created_at)?;
        (latest.id == suggestion.turn_id
            && latest.status == TurnStatus::Completed
            && !self.dismissed_suggestions.contains(&suggestion.turn_id))
        .then_some(suggestion.text)
    }

    /// Puts the prediction in an empty draft. A late press must not prepend it to typed text.
    pub(crate) fn accept_suggestion(&mut self) -> bool {
        let Some(text) = self.offered_suggestion() else {
            return false;
        };
        self.cs_mut().edit.replace_text(&text);
        self.composer_changed();
        true
    }

    pub(crate) fn dismiss_suggestion(&mut self) -> bool {
        let Some(thread) = self.view() else {
            return false;
        };
        let Some(suggestion) = self.ochre.prompt_suggestion(&thread.summary.thread.id) else {
            return false;
        };
        if self.offered_suggestion().is_none() {
            return false;
        }
        self.dismissed_suggestions.insert(suggestion.turn_id);
        true
    }
}
