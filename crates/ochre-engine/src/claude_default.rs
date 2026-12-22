//! The model of a Claude thread nobody chose one for. As T3, the thread is given the catalog's
//! default and Claude Code is always told it, so what runs is what the picker shows. Two cases
//! stay without a model: `ANTHROPIC_MODEL` names another default (the picker shows that one), and
//! a conversation an older Ochre started on whatever Claude Code picked. The latter is never
//! moved to another model silently; it takes the model Claude Code reports (`provider/claude.rs`).

use super::{Ochre, OchreError};
use crate::models::{ANTHROPIC_MODEL, env_model};
use ochre_core::{Command, ProviderKind, Thread, ThreadId};

fn unset(model: &Option<String>) -> bool {
    model.as_deref().is_none_or(|m| m.trim().is_empty())
}

impl Ochre {
    /// The model `ANTHROPIC_MODEL` makes Claude Code's default. A value kept in the secret store
    /// is not shown: it is an empty name, which the picker lists as "Default".
    pub(crate) fn claude_env_model(&self) -> Option<String> {
        let claude = self.settings().provider(ProviderKind::ClaudeCode);
        if claude.sensitive_env.contains_key(ANTHROPIC_MODEL) {
            return Some(String::new());
        }
        env_model(claude.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    }

    /// Whether the thread already talked to Claude Code without a model of its own.
    fn runs_on_unknown_model(&self, thread: &Thread) -> bool {
        thread.provider == ProviderKind::ClaudeCode
            && unset(&thread.model)
            && (thread.provider_session_id.is_some()
                || self.read(|s| {
                    s.turns_of(&thread.id).any(|t| {
                        t.started_at.is_some()
                            && t.provider.is_none_or(|p| p == ProviderKind::ClaudeCode)
                    })
                }))
    }

    /// Fills in the default model where a command leaves a Claude thread without one.
    pub(super) async fn choose_claude_model(
        &self,
        command: &mut Command,
    ) -> Result<(), OchreError> {
        let thread = |id: &ThreadId| self.read(|s| s.threads.get(id).cloned());
        let model = match command {
            Command::CreateThread {
                provider: ProviderKind::ClaudeCode,
                model,
                ..
            } => model,
            Command::SwitchProvider {
                thread_id,
                selection,
            } if selection.provider == ProviderKind::ClaudeCode
                && !thread(thread_id).is_some_and(|t| self.runs_on_unknown_model(&t)) =>
            {
                &mut selection.model
            }
            Command::SetThreadSettings {
                thread_id, model, ..
            } if thread(thread_id).is_some_and(|t| {
                t.provider == ProviderKind::ClaudeCode && !self.runs_on_unknown_model(&t)
            }) =>
            {
                model
            }
            // A thread made before this, or while `ANTHROPIC_MODEL` was set, gets its first message.
            Command::SendMessage { thread_id, .. } => {
                if let Some(t) = thread(thread_id)
                    && t.provider == ProviderKind::ClaudeCode
                    && unset(&t.model)
                    && !self.runs_on_unknown_model(&t)
                    && self.claude_env_model().is_none()
                {
                    let record = Command::RecordModelChange {
                        thread_id: t.id,
                        from: t.model,
                        to: crate::models::claude_slug(None),
                    };
                    Box::pin(self.dispatch_command(record)).await?;
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        if unset(model) && self.claude_env_model().is_none() {
            *model = Some(crate::models::claude_slug(None));
        }
        Ok(())
    }
}
