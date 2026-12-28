//! Prompt links in the window (T3's `NewThreadLinkView` and `linkedPrompt.ts`): an
//! `ochre://new?...` link opens a prefilled draft. Nothing is ever sent, and no permission mode,
//! branch or worktree changes.

use ochre_core::{ProjectId, ProviderKind};
use ochre_i18n::{jsx, t};
use ochre_wire::pr_page_ops::{Checkout, CheckoutMode, PageRef};
use ochre_wire::prompt_link::Repository;
use ochre_wire::prompt_link::{self, LinkedPrompt, NewThreadLink, PullRequest, pull_request_url};
use ochre_wire::source_control::Cta;
use rune::Tx;

use crate::app::{AppState, Incoming};
use crate::fanout::ToastAction;

/// A prompt link's pull request checked out into a worktree (or why not).
pub(crate) struct LinkCheckout {
    project: ProjectId,
    prompt: Option<LinkedPrompt>,
    result: Result<Checkout, String>,
}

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
        "muse" | "musecode" => Some(ProviderKind::Muse),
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
    ochre_wire::policy::driver_of(kind)
}

impl AppState {
    /// Opens the links waiting for the window, and the ones that arrive while it is open.
    pub(crate) fn drain_prompt_links(&mut self, _tx: &mut Tx) {
        // Another machine's links are for the person at its own window, and taking them would
        // keep them from it.
        if self.platform.paired() {
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            Incoming::PromptLinks(client.take_prompt_links().await.unwrap_or_default())
        });
    }

    fn link_failed(&mut self, title: String, message: String) {
        self.toast(title, Some(message), true, Cta::None);
    }

    /// Opens one prompt link as a draft.
    pub(crate) fn open_prompt_link(&mut self, url: &str, tx: &mut Tx) {
        self.open_prompt_link_in(url, None, tx);
    }

    /// `cloned` is the project a clone for this link just made, which stands for the link's
    /// repository whatever its remote says.
    fn open_prompt_link_in(&mut self, url: &str, cloned: Option<ProjectId>, tx: &mut Tx) {
        let link = match prompt_link::parse_link(url) {
            Ok(link) => link,
            Err(message) => {
                self.link_failed(t!("Could not open the link"), message);
                return;
            }
        };
        let (repository, prompt, provider, model) = match link {
            NewThreadLink::New {
                prompt,
                repository,
                provider,
                model,
            } => (repository, Some(prompt), provider, model),
            NewThreadLink::PullRequest {
                pull_request,
                prompt,
            } => {
                self.open_prompt_pull_request(url, cloned, pull_request, prompt, tx);
                return;
            }
        };
        let project = match repository {
            Some(repository) => {
                if let Some(project) = cloned {
                    self.place_link_prompt(project, prompt, None, provider, model);
                    return;
                }
                let url = url.to_owned();
                self.project_for_repository_then(
                    repository.clone(),
                    move |state, found| match found {
                        Some(project) => {
                            state.place_link_prompt(project, prompt, None, provider, model)
                        }
                        None => state.missing_repository(&repository, &url),
                    },
                );
                return;
            }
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
        self.place_link_prompt(project, prompt, None, provider, model);
    }

    /// T3's pull request link: the thread that already has the pull request linked opens with the
    /// prompt; else, with the repository here, an offer to check the pull request out.
    fn open_prompt_pull_request(
        &mut self,
        url: &str,
        cloned: Option<ProjectId>,
        pull_request: PullRequest,
        prompt: Option<LinkedPrompt>,
        _tx: &mut Tx,
    ) {
        let repository = &pull_request.repository;
        let name = format!("{}/{}", repository.owner, repository.name);
        let (client, url) = (self.client.clone(), url.to_owned());
        let params = ochre_wire::pr_watch::LinkedParams {
            repository: name.clone(),
            number: pull_request.number,
        };
        self.ask_with_tx(
            async move {
                client
                    .call::<ochre_wire::method::ThreadLinkedToPullRequest>(params)
                    .await
                    .ok()
                    .and_then(|found| found.thread_id)
            },
            move |state, tx, linked| match linked {
                Some(thread) => {
                    state.select_thread(thread, tx);
                    if let Some(prompt) = prompt {
                        state.warn_hidden_characters(prompt.hidden_characters);
                        state.place_thread_prompt(prompt.text);
                    }
                }
                None => state.offer_pull_request_checkout(&url, cloned, pull_request, prompt),
            },
        );
    }

    fn offer_pull_request_checkout(
        &mut self,
        url: &str,
        cloned: Option<ProjectId>,
        pull_request: PullRequest,
        prompt: Option<LinkedPrompt>,
    ) {
        let repository = pull_request.repository.clone();
        let name = format!("{}/{}", repository.owner, repository.name);
        let Some(project) = cloned else {
            let url = url.to_owned();
            self.project_for_repository_then(repository.clone(), move |state, found| match found {
                Some(project) => {
                    state.offer_checkout_in(project, &name, pull_request.number, prompt)
                }
                None => state.missing_repository(&repository, &url),
            });
            return;
        };
        self.offer_checkout_in(project, &name, pull_request.number, prompt);
    }

    /// The offer to check a pull request out, once the project that holds it is known.
    fn offer_checkout_in(
        &mut self,
        project: ProjectId,
        name: &str,
        number: u64,
        prompt: Option<LinkedPrompt>,
    ) {
        // Checking out runs the project's setup action on the pull request's code, so a link
        // alone never starts it.
        if let Some(prompt) = &prompt {
            self.warn_hidden_characters(prompt.hidden_characters);
        }
        self.toast_with(
            t!(
                "Check out {pullRequest}?",
                pullRequest = format!("{name}#{number}")
            ),
            Some(t!(
                "This puts the pull request's code in a new worktree and runs your project's setup script on it."
            )),
            false,
            vec![(
                t!("Check out"),
                ToastAction::CheckOutPullRequest {
                    project,
                    repository: name.to_owned(),
                    number,
                    prompt,
                },
            )],
        );
    }

    /// The project whose primary remote is this repository, once the host says.
    fn project_for_repository_then(
        &self,
        repository: Repository,
        then: impl FnOnce(&mut AppState, Option<ProjectId>) + Send + 'static,
    ) {
        self.call_then::<ochre_wire::method::ProjectForRepository>(repository, |state, found| {
            then(state, found.ok().and_then(|f| f.project_id));
        });
    }

    /// The linked prompt in the composer of the thread that is open.
    fn place_thread_prompt(&mut self, text: String) {
        let existing = self.cs().edit.text.trim().to_owned();
        if existing.is_empty() || existing == text {
            self.put_link_prompt(&text, &[]);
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
                ToastAction::ReplaceThreadDraft {
                    text,
                    notes: Vec::new(),
                },
            )],
        );
    }

    /// "Check out": the pull request's head in a worktree of its own, then a thread there.
    fn check_out_link(
        &mut self,
        project: ProjectId,
        repository: String,
        number: u64,
        prompt: Option<LinkedPrompt>,
    ) {
        let target = PageRef {
            project_id: project.clone(),
            host: "github.com".to_owned(),
            repository,
            number,
        };
        self.toast(t!("Checking out..."), None, false, Cta::None);
        let api = self.pr_api();
        self.spawn_message(async move {
            let result = api.checkout(&target, CheckoutMode::Worktree).await;
            Incoming::LinkCheckedOut(Box::new(LinkCheckout {
                project,
                prompt,
                result,
            }))
        });
    }

    pub(crate) fn link_checked_out(&mut self, done: LinkCheckout) {
        let none = Cta::None;
        match done.result {
            Err(error) => self.toast(
                t!(
                    "Could not prepare the {term, select, mr {merge request} cr {change request} other {pull request}} checkout",
                    term = ochre_i18n::wording::term().icu()
                ),
                Some(error),
                true,
                none,
            ),
            Ok(checkout) => {
                if let Some(path) = checkout.worktree {
                    self.new_thread(done.project);
                    self.draft_worktree_path = Some(path);
                    if let Some(prompt) = done.prompt {
                        self.put_link_prompt(&prompt.text, &[]);
                        return;
                    }
                }
                self.toast(t!("Checkout ready"), Some(checkout.branch), false, none);
            }
        }
    }

    /// T3's automatic clone: the repository goes under `<home>/projects` and the link opens again
    /// in the new project, prompt and all.
    fn clone_for_link(&mut self, link: &str) {
        let repository = match prompt_link::parse_link(link) {
            Ok(NewThreadLink::New {
                repository: Some(repository),
                ..
            }) => repository,
            Ok(NewThreadLink::PullRequest { pull_request, .. }) => pull_request.repository,
            _ => return,
        };
        let name = format!("{}/{}", repository.owner, repository.name);
        let url = format!(
            "https://github.com/{}/{}.git",
            repository.owner, repository.name
        );
        let parent = std::path::PathBuf::from(self.client.host_info().home).join("projects");
        self.toast(
            t!("Cloning {repository}", repository = name),
            None,
            false,
            Cta::None,
        );
        let (client, link) = (self.client.clone(), link.to_owned());
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ProjectClone>(ochre_wire::projects::CloneParams {
                    url,
                    parent: parent.to_string_lossy().into_owned(),
                    subdirectory: None,
                })
                .await
                .map(|created| created.project_id)
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::LinkCloned { link, result }
        });
    }

    pub(crate) fn link_cloned(
        &mut self,
        link: &str,
        result: Result<ProjectId, String>,
        tx: &mut Tx,
    ) {
        match result {
            Ok(project) => {
                self.projects = self.read_projects();
                self.lists_changed();
                self.open_prompt_link_in(link, Some(project), tx);
            }
            Err(error) => {
                self.toast(t!("Clone failed"), Some(error), true, Cta::None);
                if let Ok(parsed) = prompt_link::parse_link(link) {
                    let repository = match parsed {
                        NewThreadLink::New { repository, .. } => repository,
                        NewThreadLink::PullRequest { pull_request, .. } => {
                            Some(pull_request.repository)
                        }
                    };
                    if let Some(repository) = repository {
                        self.missing_repository(&repository, link);
                    }
                }
            }
        }
    }

    /// Where a link without a repository goes: "No project" when it exists, else the project
    /// a new thread would go to.
    fn link_project(&self) -> Option<ProjectId> {
        self.scratch.id.clone().or_else(|| self.default_project())
    }

    /// T3's "You don't have {repository}" page: clone it, or start without a project.
    fn missing_repository(&mut self, repository: &Repository, url: &str) {
        let name = format!("{}/{}", repository.owner, repository.name);
        let mut actions = vec![(
            t!("Clone {repository}", repository = name),
            ToastAction::CloneRepository(url.to_owned()),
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
                    && self.client.policy().provider_denial(*kind).is_none()
            });
            match kind {
                Some(kind) => {
                    self.set_draft_provider(kind);
                    let offered = model
                        .as_deref()
                        .map(|m| prompt_link::catalog_model(&self.client.models_for(kind, None), m));
                    match (&model, offered) {
                        (Some(_), Some(Some(slug))) => self.cs_mut().picker.model.replace_text(&slug),
                        (Some(model), Some(None)) => {
                            self.cs_mut().picker.model.replace_text("");
                            notes.push(t!(
                                "The link asked for {model}, which {provider} does not offer here, so its default model is used.",
                                model = model.clone(),
                                provider = name.clone()
                            ));
                        }
                        _ => self.cs_mut().picker.model.replace_text(""),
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
            .and_then(|project| self.project_repository(&project))?;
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
    pub(crate) fn run_link_action(&mut self, action: &ToastAction, _tx: &mut Tx) {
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
            ToastAction::ReplaceThreadDraft { text, notes } => self.put_link_prompt(text, notes),
            ToastAction::CloneRepository(link) => self.clone_for_link(link),
            ToastAction::CheckOutPullRequest {
                project,
                repository,
                number,
                prompt,
            } => self.check_out_link(project.clone(), repository.clone(), *number, prompt.clone()),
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
