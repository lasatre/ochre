//! Prompt links in the window (T3's `NewThreadLinkView` and `linkedPrompt.ts`): an
//! `ochre://new?...` link opens a prefilled draft. Nothing is ever sent, and no permission mode,
//! branch or worktree changes.

use ochre_core::{ProjectId, ProviderKind};
use ochre_engine::prompt_link::{self, LinkedPrompt, NewThreadLink, Repository, pull_request_url};
use ochre_engine::source_control::Cta;
use ochre_i18n::{jsx, t};
use rune::Tx;

use crate::app::AppState;
use crate::fanout::ToastAction;

/// The provider a link's `provider` names: T3's driver id or Ochre's own id or label.
pub(crate) fn provider_of(name: &str) -> Option<ProviderKind> {
    let key: String = name
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    match key.as_str() {
        "claude" | "claudeagent" | "claudecode" => Some(ProviderKind::ClaudeCode),
        "pi" => Some(ProviderKind::Pi),
        "opencode" => Some(ProviderKind::OpenCode),
        "kiro" => Some(ProviderKind::Kiro),
        "grok" => Some(ProviderKind::Grok),
        "fx" => Some(ProviderKind::Fx),
        "antigravity" => Some(ProviderKind::Antigravity),
        _ => None,
    }
}

/// T3's driver id of a provider, for "Copy prompt link with repo and model".
pub(crate) fn driver_name(kind: ProviderKind) -> &'static str {
    ochre_engine::policy::driver_of(kind)
}

impl AppState {
    /// Opens the links waiting for the window, and the ones that arrive while it is open.
    pub(crate) fn drain_prompt_links(&mut self, tx: &mut Tx) {
        for url in self.ochre.take_prompt_links() {
            self.open_prompt_link(&url, tx);
        }
    }

    fn link_failed(&mut self, title: String, message: String) {
        self.toast(title, Some(message), true, Cta::None);
    }

    /// Opens one prompt link as a draft.
    pub(crate) fn open_prompt_link(&mut self, url: &str, tx: &mut Tx) {
        let link = match prompt_link::parse_link(url) {
            Ok(link) => link,
            Err(message) => {
                self.link_failed(t!("Could not open the link"), message);
                return;
            }
        };
        let (repository, prompt, provider, model, extra) = match link {
            NewThreadLink::New {
                prompt,
                repository,
                provider,
                model,
            } => (repository, Some(prompt), provider, model, None),
            NewThreadLink::PullRequest {
                pull_request,
                prompt,
            } => (
                Some(pull_request.repository.clone()),
                prompt,
                None,
                None,
                Some(pull_request_url(&pull_request)),
            ),
        };
        let project = match &repository {
            Some(repository) => match self.ochre.project_for_repository(repository) {
                Some(project) => project,
                None => {
                    self.missing_repository(repository, url);
                    return;
                }
            },
            None => match self.link_project() {
                Some(project) => project,
                None => {
                    self.link_failed(
                        t!("Could not open the link"),
                        t!("Ochre could not open a new thread."),
                    );
                    return;
                }
            },
        };
        let _ = tx;
        self.place_link_prompt(project, prompt, extra, provider, model);
    }

    /// Where a link without a repository goes: "No project" when it exists, else the project
    /// a new thread would go to.
    fn link_project(&self) -> Option<ProjectId> {
        self.scratch.id.clone().or_else(|| self.default_project())
    }

    /// T3's "You don't have {repository}" page: clone it, or start without a project.
    fn missing_repository(&mut self, repository: &Repository, url: &str) {
        let name = format!("{}/{}", repository.owner, repository.name);
        let clone_url = format!(
            "https://github.com/{}/{}.git",
            repository.owner, repository.name
        );
        let mut actions = vec![(
            t!("Clone {repository}", repository = name),
            ToastAction::CloneRepository(clone_url),
        )];
        if self.link_project().is_some() {
            actions.push((
                jsx!("Use without project"),
                ToastAction::LinkWithoutProject(url.to_owned()),
            ));
        }
        self.toast_with(
            t!("You don't have {repository}", repository = name),
            Some(t!(
                "Clone it to work on it here, or start without a project."
            )),
            true,
            actions,
        );
    }

    /// Opens a draft in `project` with the link's prompt, provider and model.
    pub(crate) fn place_link_prompt(
        &mut self,
        project: ProjectId,
        prompt: Option<LinkedPrompt>,
        extra: Option<String>,
        provider: Option<String>,
        model: Option<String>,
    ) {
        self.new_thread(project.clone());
        let mut notes: Vec<String> = Vec::new();
        if let Some(name) = &provider {
            let kind = provider_of(name).filter(|kind| {
                self.settings.provider(*kind).enabled
                    && self.ochre.managed_policy().provider_denial(*kind).is_none()
            });
            match kind {
                Some(kind) => {
                    self.set_draft_provider(kind);
                    match &model {
                        Some(model) => self.cs_mut().picker.model.replace_text(model),
                        None => self.cs_mut().picker.model.replace_text(""),
                    }
                }
                None => notes.push(t!(
                    "The link asked for {provider}, which is not set up here, so your default model is used.",
                    provider = name
                )),
            }
        }
        let hidden = prompt.as_ref().map_or(0, |p| p.hidden_characters);
        let text = [prompt.map(|p| p.text), extra]
            .into_iter()
            .flatten()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.is_empty() {
            return;
        }
        self.warn_hidden_characters(hidden);
        let existing = self.cs().edit.text.trim().to_owned();
        if existing.is_empty() || existing == text {
            self.put_link_prompt(&text, &notes);
            return;
        }
        self.toast_with(
            t!("Linked prompt ready"),
            Some(t!(
                "This thread already has a draft. Replace it with the linked prompt?"
            )),
            false,
            vec![(
                t!("Replace draft"),
                ToastAction::ReplaceDraft {
                    project,
                    text,
                    notes,
                },
            )],
        );
    }

    /// T3's warning for a prompt that had hidden characters; it stays until closed.
    fn warn_hidden_characters(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        self.toast(
            t!("This prompt had hidden characters, it may be malicious"),
            Some(t!(
                "{count, plural, one {Ochre removed {count} hidden character. Read the prompt before you send it.} other {Ochre removed {count} hidden characters. Read the prompt before you send it.}}",
                count = count
            )),
            true,
            Cta::None,
        );
    }

    fn put_link_prompt(&mut self, text: &str, notes: &[String]) {
        crate::commands::restore(&mut self.cs_mut().edit, text);
        self.cs_mut().history = None;
        self.composer_changed();
        let mut description = vec![t!("Read it before you send.")];
        description.extend(notes.iter().cloned());
        self.toast(
            t!("Prompt added from a link"),
            Some(description.join(" ")),
            false,
            Cta::None,
        );
    }

    /// The project the composer belongs to.
    fn composer_project(&self) -> Option<ProjectId> {
        self.draft_project.clone().or_else(|| {
            self.thread
                .as_ref()
                .map(|thread| thread.summary.thread.project_id.clone())
        })
    }

    /// T3's `composerPromptLink`: a link to the composer's text; with context it carries the
    /// project's GitHub repository and the provider and model in use.
    pub(crate) fn composer_prompt_link(&self, with_context: bool) -> Option<String> {
        let text = self.cs().edit.text.clone();
        if !with_context {
            return prompt_link::link_for(&text, None);
        }
        let repository = self
            .composer_project()
            .and_then(|project| self.ochre.project_repository(&project))?;
        let (provider, model) = match &self.thread {
            Some(thread) => (
                thread.summary.thread.provider,
                thread.summary.thread.model.clone(),
            ),
            None => (
                self.draft_provider,
                Some(self.cs().picker.model.text.trim().to_owned()),
            ),
        };
        prompt_link::link_for(
            &text,
            Some((
                Some(&repository),
                Some(driver_name(provider)),
                model.as_deref().filter(|m| !m.is_empty()),
            )),
        )
    }

    /// "Copy prompt link" and "Copy prompt link with repo and model".
    pub(crate) fn copy_composer_prompt_link(&mut self, with_context: bool, tx: &mut Tx) {
        if let Some(link) = self.composer_prompt_link(with_context) {
            tx.copy(link);
        }
    }

    /// A prompt-link toast's button.
    pub(crate) fn run_link_action(&mut self, action: &ToastAction, tx: &mut Tx) {
        match action {
            ToastAction::ReplaceDraft {
                project,
                text,
                notes,
            } => {
                if !self.in_draft_of(project) {
                    self.new_thread(project.clone());
                }
                self.put_link_prompt(text, notes);
            }
            ToastAction::CloneRepository(url) => {
                self.open_add_project(tx);
                self.open_browser(Some(url.clone()));
            }
            ToastAction::LinkWithoutProject(url) => {
                if let Ok(link) = prompt_link::parse_link(url)
                    && let Some(project) = self.link_project()
                {
                    let (prompt, provider, model, extra) = match link {
                        NewThreadLink::New {
                            prompt,
                            provider,
                            model,
                            ..
                        } => (Some(prompt), provider, model, None),
                        NewThreadLink::PullRequest {
                            pull_request,
                            prompt,
                        } => (prompt, None, None, Some(pull_request_url(&pull_request))),
                    };
                    self.place_link_prompt(project, prompt, extra, provider, model);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_are_found_by_t3s_driver_id_or_ochres_name() {
        assert_eq!(provider_of("claudeAgent"), Some(ProviderKind::ClaudeCode));
        assert_eq!(provider_of("claude"), Some(ProviderKind::ClaudeCode));
        assert_eq!(provider_of("OpenCode"), Some(ProviderKind::OpenCode));
        assert_eq!(provider_of("codex"), None);
        assert_eq!(driver_name(ProviderKind::ClaudeCode), "claudeAgent");
    }
}
