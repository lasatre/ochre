//! T3's multiple-model send: Shift-click models in a new thread's picker, and sending starts a
//! separate thread and worktree for each one (`chatViewSend.ts`, `useMultipleModelSend.ts`,
//! `ComposerFooterControls.tsx`). A pure client fan-out over the ordinary launch.

use std::collections::{BTreeMap, HashMap};

use crate::dialog::Dialog;
use ochre_core::{PermissionMode, ProjectId, ProviderKind, ThreadId};
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::source_control::Cta;
use ochre_wire::threads::{LaunchThread, NewWorktree};
use rune::Tx;
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::{AppState, Incoming};
use crate::attachments::Pending;

pub(crate) const CHOOSE_MODELS: Msg = msg!("Choose models");
pub(crate) const BLOCK_TITLE: Msg = msg!("Choose models and a base branch");
pub(crate) const BLOCK_BODY: Msg =
    msg!("Multiple models need a new thread in a Git project. Each gets its own worktree.");
pub(crate) const LOCKED_WORKSPACE: Msg = msg!("Each model starts in its own worktree.");
const UNCERTAIN: Msg =
    msg!("The previous request may have started. Open its thread to check before sending again.");
const RETRY_CONFIRM: Msg = msg!(
    "The previous request may already be running. Check its thread first. Allow another send that could create a duplicate thread?"
);
const RESTORE_BLOCK: Msg =
    msg!("Return to the original draft and send or clear its current prompt before restoring.");

/// One model of the selection: where it runs and its options (T3's `ModelSelection`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelPick {
    pub(crate) kind: ProviderKind,
    pub(crate) instance: Option<String>,
    pub(crate) slug: String,
    pub(crate) options: BTreeMap<String, String>,
}

impl ModelPick {
    pub(crate) fn same_model(&self, other: &ModelPick) -> bool {
        self.is(other.kind, other.instance.as_deref(), &other.slug)
    }

    pub(crate) fn is(&self, kind: ProviderKind, instance: Option<&str>, slug: &str) -> bool {
        self.kind == kind && self.instance.as_deref() == instance && self.slug == slug
    }
}

/// What a Shift-click leaves selected.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Toggled {
    /// Two or more models: a multiple-model send.
    Multi(Vec<ModelPick>),
    /// Fewer than two collapse to a single model.
    Single(ModelPick),
}

/// T3's `toggleModel`: the current model seeds the set, so the first Shift-click makes two.
pub(crate) fn toggle(
    current: Option<&[ModelPick]>,
    seed: &ModelPick,
    picked: ModelPick,
) -> Toggled {
    let mut next: Vec<ModelPick> = current.map_or_else(|| vec![seed.clone()], <[_]>::to_vec);
    match next.iter().position(|p| p.same_model(&picked)) {
        Some(at) => {
            next.remove(at);
        }
        None => next.push(picked),
    }
    if next.len() > 1 {
        Toggled::Multi(next)
    } else {
        Toggled::Single(next.pop().unwrap_or_else(|| seed.clone()))
    }
}

/// The trigger's text: the names joined, or the first two and a count.
pub(crate) fn trigger_label(names: &[String]) -> String {
    match names {
        [] => CHOOSE_MODELS.text(),
        [_, _] | [_] => names.join(", "),
        _ => t!(
            "{names} and {count} more",
            names = names[..2].join(", "),
            count = names.len() - 2
        ),
    }
}

/// The trigger's tooltip: every name.
pub(crate) fn all_names(names: &[String]) -> String {
    if names.is_empty() {
        CHOOSE_MODELS.text()
    } else {
        names.join(", ")
    }
}

/// Why a multiple-model send cannot start (T3's `multipleModelSendBlock`; Ochre has no server
/// to be outdated).
pub(crate) fn send_blocked(
    count: usize,
    is_draft: bool,
    is_git: bool,
    branch: Option<&str>,
) -> bool {
    !is_draft || !is_git || branch.is_none() || count == 0
}

/// A thread one selected model starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) pick: ModelPick,
    pub(crate) text: String,
}

/// T3's `resolveMultipleModelTargets`: the thread each selected model starts, in selection
/// order, or why that model cannot take the message.
pub(crate) fn resolve_targets(
    picks: &[ModelPick],
    available: impl Fn(&ModelPick) -> bool,
    name: impl Fn(&ModelPick) -> String,
    message: &str,
) -> Vec<Result<Target, String>> {
    picks
        .iter()
        .map(|pick| {
            if !available(pick) {
                return Err(t!(
                    "Provider for {model} is unavailable.",
                    model = name(pick)
                ));
            }
            Ok(Target {
                pick: pick.clone(),
                text: message.to_owned(),
            })
        })
        .collect()
}

/// What identifies one model's send, so sending again cannot silently duplicate it: the
/// draft, the model, the prompt and the files.
pub(crate) fn retry_key(route: &str, pick: &ModelPick, message: &str, files: &[Pending]) -> String {
    let files: Vec<&str> = files.iter().map(|f| f.file.as_str()).collect();
    format!(
        "{route}\u{1f}{:?}\u{1f}{}\u{1f}{}\u{1f}{message}\u{1f}{}",
        pick.kind,
        pick.instance.as_deref().unwrap_or(""),
        pick.slug,
        files.join("\u{1e}"),
    )
}

/// The thread a send goes to: a new one, or the one an earlier uncertain send may have made.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Attempt {
    Fresh(ThreadId),
    Blocked(ThreadId),
}

pub(crate) fn attempt(uncertain: &HashMap<String, ThreadId>, key: &str) -> Attempt {
    match uncertain.get(key) {
        Some(thread) => Attempt::Blocked(thread.clone()),
        None => Attempt::Fresh(ThreadId::new()),
    }
}

/// Whether failed models and their prompt go straight back into this composer: it is still
/// the same draft, this is the latest send, nothing was typed since, and the selection stands.
pub(crate) fn restores_in_place(
    same_draft: bool,
    latest_send: bool,
    composer_empty: bool,
    selection_unchanged: bool,
) -> bool {
    same_draft && latest_send && composer_empty && selection_unchanged
}

/// Why "Restore prompt" cannot put the prompt back yet.
pub(crate) fn restore_block(
    draft_exists: bool,
    send_in_flight: bool,
    draft_has_content: bool,
) -> Option<String> {
    (!draft_exists || send_in_flight || draft_has_content).then(|| RESTORE_BLOCK.text())
}

/// A permission mode the provider offers, else the cautious one.
pub(crate) fn mode_for(kind: ProviderKind, mode: PermissionMode) -> PermissionMode {
    if ochre_wire::providers::capabilities(kind)
        .permission_modes
        .contains(&mode)
    {
        mode
    } else {
        PermissionMode::Supervised
    }
}

/// "Started 2 threads in background" (T3's plural).
pub(crate) fn started_title(count: usize) -> String {
    t!(
        "{count, plural, one {Started {count} thread in background} other {Started {count} threads in background}}",
        count = count
    )
}

/// A toast button's effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToastAction {
    OpenThread(ThreadId),
    /// A thread of the machine at this place.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    OpenThreadOn(crate::machines::Place, ThreadId),
    /// The machine at this place comes to the front.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    ShowMachine(crate::machines::Place),
    /// T3's "Open keybindings.json" on the invalid-configuration warning.
    OpenKeybindingsFile,
    AllowRetry {
        key: String,
        thread: ThreadId,
    },
    RestorePrompt {
        run: u64,
    },
    /// A page the host asks to open.
    OpenLink(String),
    /// A broken `settings.json` that was set aside: show where it went.
    RevealSettings(std::path::PathBuf),
    /// A saved screenshot or recording (T3's toast after the camera button): show it, copy
    /// its path (`true` for a screenshot's), copy the image.
    Reveal(std::path::PathBuf),
    CopyPath(std::path::PathBuf, bool),
    CopyImage(std::path::PathBuf),
    /// A prompt link's draft over the one already there.
    ReplaceDraft {
        project: ProjectId,
        text: String,
        notes: Vec<String>,
    },
    /// A prompt link's prompt over the draft a thread already has.
    ReplaceThreadDraft {
        text: String,
        notes: Vec<String>,
    },
    /// Clone the repository a prompt link names (the link), then open the link again.
    CloneRepository(String),
    /// Open the prompt link's draft in "No project".
    LinkWithoutProject(String),
    /// A prompt link's pull request in a new worktree, with the link's prompt in the thread.
    CheckOutPullRequest {
        project: ProjectId,
        repository: String,
        number: u64,
        prompt: Option<ochre_wire::prompt_link::LinkedPrompt>,
    },
}

/// The draft a send cleared, which a failed send puts back.
#[derive(Clone)]
struct Recovery {
    project: ProjectId,
    text: String,
    pending: Vec<Pending>,
}

struct Run {
    recovery: Recovery,
    /// The selection the send started with.
    submitted: Vec<ModelPick>,
    total: usize,
    done: usize,
    started: usize,
    failed: Vec<(usize, ModelPick)>,
}

/// One model's launch finished.
pub(crate) struct Landed {
    run: u64,
    index: usize,
    retry_key: String,
    model: String,
    pick: ModelPick,
    thread: ThreadId,
    /// The launch failed after the thread existed, so it may be running.
    may_have_started: bool,
    error: Option<String>,
}

struct RetryConfirm {
    key: String,
    thread: ThreadId,
    toast: u64,
}

#[derive(Default)]
pub(crate) struct Fanout {
    seq: u64,
    uncertain: HashMap<String, ThreadId>,
    runs: HashMap<u64, Run>,
    /// Failed sends' drafts, kept for their toast's "Restore prompt" (failed selections).
    recoveries: HashMap<u64, (Recovery, Vec<ModelPick>)>,
    retry_confirm: Option<RetryConfirm>,
    /// Each draft's selection while another location is open (T3 keeps it per route).
    kept: HashMap<ProjectId, Vec<ModelPick>>,
}

impl AppState {
    /// Sets the open draft's selection aside before the main view moves elsewhere.
    pub(crate) fn keep_multi(&mut self) {
        let Some(project) = self
            .draft_project
            .clone()
            .filter(|_| self.selected.is_none())
        else {
            return;
        };
        match self.main_composer.multi.take() {
            Some(picks) => self.fanout.kept.insert(project, picks),
            None => self.fanout.kept.remove(&project),
        };
    }

    /// Brings back the selection a draft had when it was left.
    pub(crate) fn restore_multi(&mut self) {
        self.main_composer.multi = self
            .draft_project
            .as_ref()
            .filter(|_| self.selected.is_none())
            .and_then(|project| self.fanout.kept.get(project).cloned());
    }

    /// Whether Shift-click can select several models: a new thread's draft in a Git project,
    /// not No project and not a side chat's composer.
    pub(crate) fn multi_enabled(&self) -> bool {
        self.subject_pane().is_none()
            && self.selected.is_none()
            && self.thread.is_none()
            && self.draft_project.is_some()
            && !self.in_scratch()
            && self.is_git_folder()
    }

    /// The models of a multiple-model send, when the composer is one.
    pub(crate) fn multi_models(&self) -> Option<&[ModelPick]> {
        if self.multi_enabled() {
            self.cs().multi.as_deref()
        } else {
            None
        }
    }

    /// The single selection the picker shows (the seed of the first Shift-click).
    fn seed_pick(&self) -> ModelPick {
        ModelPick {
            kind: self.picker_provider(),
            instance: self.picker_instance(),
            slug: crate::model_picker::current_model(self)
                .map(|m| m.slug)
                .or_else(|| self.picker_model_value())
                .unwrap_or_default(),
            options: self.cs().picker.options.clone(),
        }
    }

    /// A click on a model row: Shift adds it to a multiple-model send, a plain click picks it alone.
    pub(crate) fn pick_row(&mut self, kind: ProviderKind, slug: String, additive: bool) {
        if additive && self.multi_enabled() {
            self.toggle_model(kind, slug);
        } else {
            self.pick_catalog_model(kind, slug);
        }
    }

    /// Shift+Enter in the picker's search: toggles the first model listed.
    pub(crate) fn toggle_first_match(&mut self) {
        let kind = self.picker_tab();
        let query = ochre_wire::search_fold::fold_search(self.cs().picker.query.text.trim());
        let found = self
            .client
            .models_for(kind, self.picker_tab_instance().as_deref())
            .into_iter()
            .filter(|m| {
                (m.current || !query.is_empty())
                    && ochre_wire::search_fold::fold_search(&m.name).contains(&query)
            })
            .min_by_key(|m| !m.current);
        if let Some(model) = found {
            self.toggle_model(kind, model.slug);
        }
    }

    /// A Shift-click on a model row (or Shift+Enter): adds it to or removes it from the selection.
    pub(crate) fn toggle_model(&mut self, kind: ProviderKind, slug: String) {
        if !self.multi_enabled() {
            return;
        }
        let picked = ModelPick {
            kind,
            instance: self.picker_tab_instance(),
            slug,
            options: BTreeMap::new(),
        };
        self.workspace_menu_open = false;
        let seed = self.seed_pick();
        match toggle(self.cs().multi.as_deref(), &seed, picked) {
            Toggled::Multi(picks) => self.cs_mut().multi = Some(picks),
            Toggled::Single(pick) => {
                self.cs_mut().multi = None;
                if pick != seed {
                    if pick.kind != self.draft_provider || pick.instance != self.picker_instance() {
                        self.set_draft_provider(pick.kind);
                        self.draft_provider_instance = pick.instance.clone();
                    }
                    self.pick_model((!pick.slug.is_empty()).then_some(pick.slug));
                }
            }
        }
        self.sync_refs(false);
    }

    /// A model's name as the trigger shows it, and in full.
    pub(crate) fn pick_names(&self, pick: &ModelPick) -> (String, String) {
        let found = self
            .client
            .models_for(pick.kind, pick.instance.as_deref())
            .into_iter()
            .find(|m| m.slug == pick.slug);
        match found {
            Some(m) if !m.slug.is_empty() => {
                (crate::model_picker::short_name(&m.name).to_owned(), m.name)
            }
            _ if pick.slug.is_empty() => {
                let name = match pick
                    .instance
                    .as_deref()
                    .and_then(|id| self.settings.acp_agents.iter().find(|a| a.id == id))
                {
                    Some(agent) if pick.kind == ProviderKind::Acp => agent.label.clone(),
                    _ => pick.kind.label().to_owned(),
                };
                (name.clone(), name)
            }
            _ => (pick.slug.clone(), pick.slug.clone()),
        }
    }

    pub(crate) fn pick_usable(&self, pick: &ModelPick) -> bool {
        let enabled = match (pick.kind, pick.instance.as_deref()) {
            (ProviderKind::Acp, Some(id)) => self
                .settings
                .acp_agents
                .iter()
                .find(|a| a.id == id)
                .is_some_and(|a| a.enabled),
            (kind, _) => self.settings.provider(kind).enabled,
        };
        enabled
            && self
                .provider_status
                .get(&pick.kind)
                .is_none_or(|s| s.installed)
    }

    /// Sends the draft once per selected model, each in a new thread and worktree. Returns
    /// `false` when the composer is not a multiple-model one and the ordinary send goes on.
    pub(crate) fn send_multi(&mut self, typed: &str) -> bool {
        // The composer's own model carries the options chosen now (T3 swaps in its
        // `selectedModelSelection`); the others keep their defaults.
        let seed = self.seed_pick();
        let options = self.cs().picker.options.clone();
        if let Some(multi) = self.cs_mut().multi.as_mut() {
            for pick in multi.iter_mut().filter(|p| p.same_model(&seed)) {
                pick.options = options.clone();
            }
        }
        let Some(picks) = self.multi_models().map(<[ModelPick]>::to_vec) else {
            return false;
        };
        let Some(project_id) = self.draft_project.clone() else {
            return false;
        };
        let base = self.draft_base_ref();
        if send_blocked(picks.len(), true, self.is_git_folder(), base.as_deref()) {
            self.toast(
                BLOCK_TITLE.text(),
                Some(BLOCK_BODY.text()),
                false,
                Cta::None,
            );
            return true;
        }
        let message = crate::attachments::message_with(typed, &self.cs().pending);
        let mut targets = Vec::new();
        for resolved in resolve_targets(
            &picks,
            |p| self.pick_usable(p),
            |p| self.pick_names(p).0,
            &message,
        ) {
            match resolved {
                Ok(target) => targets.push(target),
                Err(error) => {
                    self.error = Some(error);
                    return true;
                }
            }
        }
        // The draft is cleared as sending begins; a failure puts it back.
        let pending = std::mem::take(&mut self.cs_mut().pending);
        self.cs_mut().edit.replace_text("");
        self.composer_changed();
        self.error = None;
        self.fanout.seq += 1;
        let run_id = self.fanout.seq;
        let recovery = Recovery {
            project: project_id.clone(),
            text: typed.to_owned(),
            pending: pending.clone(),
        };
        self.fanout.runs.insert(
            run_id,
            Run {
                recovery,
                submitted: picks,
                total: targets.len(),
                done: 0,
                started: 0,
                failed: Vec::new(),
            },
        );
        let route = format!("draft:{project_id}");
        let worktree = NewWorktree {
            base_ref: base,
            branch: None,
            start_from_origin: self.draft_start_from_origin,
            path: None,
            repositories: self
                .repos
                .launch_repositories(&project_id)
                .filter(|_| !self.only_repository()),
            requested_by: None,
        };
        let mut blocked = Vec::new();
        for (index, target) in targets.into_iter().enumerate() {
            let key = retry_key(&route, &target.pick, &message, &pending);
            let model = target_label(&target.pick);
            match attempt(&self.fanout.uncertain, &key) {
                Attempt::Blocked(thread) => blocked.push(Landed {
                    run: run_id,
                    index,
                    retry_key: key,
                    model,
                    pick: target.pick,
                    thread,
                    may_have_started: false,
                    error: Some(UNCERTAIN.text()),
                }),
                Attempt::Fresh(thread) => {
                    self.spawn_target(
                        run_id,
                        index,
                        key,
                        model,
                        project_id.clone(),
                        thread,
                        target,
                        worktree.clone(),
                    );
                }
            }
        }
        for landed in blocked {
            self.landed(landed);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_target(
        &mut self,
        run: u64,
        index: usize,
        retry_key: String,
        model: String,
        project_id: ProjectId,
        thread: ThreadId,
        target: Target,
        worktree: NewWorktree,
    ) {
        let client = self.client.clone();
        let pick = target.pick.clone();
        let permission_mode = mode_for(pick.kind, self.permission_mode);
        let group = self.draft_group();
        let args = LaunchThread {
            provider_instance: (pick.kind == ProviderKind::Acp)
                .then(|| pick.instance.clone())
                .flatten(),
            project_id,
            title: String::new(),
            provider: pick.kind,
            model: (!pick.slug.is_empty()).then(|| pick.slug.clone()),
            model_options: pick.options.clone(),
            permission_mode,
            prompt: Some(target.text),
            delegated_from: None,
        };
        self.spawn_message(async move {
            let outcome = client
                .launch_thread_in_group(args, Some(worktree), Some(thread.clone()), group)
                .await;
            let (may_have_started, error) = match outcome {
                Ok(_) => (false, None),
                Err(error) => (
                    // A launch that failed late may have left its thread behind.
                    client
                        .call::<ochre_wire::method::ReadThread>(ochre_wire::ThreadParams {
                            thread_id: thread.clone(),
                        })
                        .await
                        .is_ok(),
                    Some(crate::client_calls::engine_text(&error)),
                ),
            };
            Incoming::FanoutLanded(Box::new(Landed {
                run,
                index,
                retry_key,
                model,
                pick,
                thread,
                may_have_started,
                error,
            }))
        });
    }

    /// One model's launch finished: its failure toast, and once all have, the summary.
    pub(crate) fn landed(&mut self, landed: Landed) {
        let Landed {
            run,
            index,
            retry_key,
            model,
            pick,
            thread,
            may_have_started,
            error,
        } = landed;
        let Some(entry) = self.fanout.runs.get_mut(&run) else {
            return;
        };
        entry.done += 1;
        match error {
            None => entry.started += 1,
            Some(error) => {
                entry.failed.push((index, pick));
                if may_have_started && !self.fanout.uncertain.contains_key(&retry_key) {
                    self.fanout.uncertain.insert(retry_key.clone(), thread);
                }
                let description = if error.trim().is_empty() {
                    t!("Failed to send message.")
                } else {
                    error
                };
                let title = t!("Could not start {model}", model = model.as_str());
                match self.fanout.uncertain.get(&retry_key).cloned() {
                    Some(retained) => {
                        let actions = vec![
                            (
                                jsx!("Open thread"),
                                ToastAction::OpenThread(retained.clone()),
                            ),
                            (
                                t!("Allow retry"),
                                ToastAction::AllowRetry {
                                    key: retry_key,
                                    thread: retained,
                                },
                            ),
                        ];
                        self.toast_with(title, Some(description), true, actions);
                    }
                    None => self.toast(title, Some(description), true, Cta::None),
                }
            }
        }
        let finished = self
            .fanout
            .runs
            .get(&run)
            .is_some_and(|r| r.done == r.total);
        if finished {
            self.finish_run(run);
        }
    }

    fn finish_run(&mut self, id: u64) {
        let Some(mut run) = self.fanout.runs.remove(&id) else {
            return;
        };
        if run.started > 0 {
            self.toast(started_title(run.started), None, false, Cta::None);
        }
        if run.failed.is_empty() {
            return;
        }
        run.failed.sort_by_key(|(index, _)| *index);
        let failed: Vec<ModelPick> = run.failed.into_iter().map(|(_, pick)| pick).collect();
        let same_draft = self.in_draft_of(&run.recovery.project);
        let composer_empty =
            self.main_composer.edit.text.is_empty() && self.main_composer.pending.is_empty();
        let unchanged = self.main_composer.multi.as_deref() == Some(run.submitted.as_slice());
        if restores_in_place(same_draft, self.fanout.seq == id, composer_empty, unchanged) {
            self.restore_failed(&run.recovery, failed);
            return;
        }
        self.fanout.recoveries.insert(id, (run.recovery, failed));
        self.toast_with(
            t!("A background prompt could not be sent"),
            Some(t!(
                "Your newer draft is unchanged. Restore the failed prompt when this composer is empty."
            )),
            true,
            vec![(t!("Restore prompt"), ToastAction::RestorePrompt { run: id })],
        );
    }

    /// The main composer shows `project`'s new-thread draft.
    pub(crate) fn in_draft_of(&self, project: &ProjectId) -> bool {
        self.selected.is_none() && self.draft_project.as_ref() == Some(project)
    }

    /// Puts the failed models and their prompt back in the main composer.
    fn restore_failed(&mut self, recovery: &Recovery, failed: Vec<ModelPick>) {
        self.main_composer.multi = Some(failed);
        crate::commands::restore(&mut self.main_composer.edit, &recovery.text);
        self.main_composer.pending = recovery.pending.clone();
        self.composer_changed();
        self.sync_refs(false);
    }

    /// A fan-out toast's button.
    pub(crate) fn run_toast_action(&mut self, action: &ToastAction, toast: u64, tx: &mut Tx) {
        match action {
            ToastAction::OpenThread(thread) => self.select_thread(thread.clone(), tx),
            ToastAction::ShowMachine(place) => {
                self.bring_forward(place, tx);
            }
            ToastAction::OpenThreadOn(place, thread) => self.open_on(place, thread.clone(), tx),
            ToastAction::OpenKeybindingsFile => {
                let path = self.client.keybindings().path.clone();
                self.open_keybindings_file(&path, tx);
            }
            ToastAction::AllowRetry { key, thread } => {
                self.fanout.retry_confirm = Some(RetryConfirm {
                    key: key.clone(),
                    thread: thread.clone(),
                    toast,
                });
            }
            ToastAction::RestorePrompt { run } => self.restore_prompt(*run, toast),
            ToastAction::OpenLink(url) => {
                self.open_host_url(url, tx);
                self.toasts.retain(|t| t.id != toast);
            }
            ToastAction::RevealSettings(path) => self.reveal_here(path, tx),
            ToastAction::Reveal(_) | ToastAction::CopyPath(..) | ToastAction::CopyImage(_) => {
                self.run_capture_action(action, toast, tx)
            }
            ToastAction::ReplaceDraft { .. }
            | ToastAction::ReplaceThreadDraft { .. }
            | ToastAction::CloneRepository(_)
            | ToastAction::LinkWithoutProject(_)
            | ToastAction::CheckOutPullRequest { .. } => {
                self.run_link_action(action, tx);
                self.toasts.retain(|t| t.id != toast);
            }
        }
    }

    fn restore_prompt(&mut self, run: u64, toast: u64) {
        let Some((recovery, failed)) = self.fanout.recoveries.get(&run).cloned() else {
            return;
        };
        let here = self.in_draft_of(&recovery.project);
        let draft_exists = here || self.projects.iter().any(|p| p.id == recovery.project);
        let has_content = if here {
            !self.main_composer.edit.text.trim().is_empty()
                || !self.main_composer.pending.is_empty()
        } else {
            !self
                .memory
                .draft(&format!("draft:{}", recovery.project))
                .trim()
                .is_empty()
        };
        if let Some(reason) = restore_block(draft_exists, self.launching, has_content) {
            if let Some(t) = self.toasts.iter_mut().find(|t| t.id == toast) {
                t.description = Some(reason.to_owned());
            }
            return;
        }
        if !here {
            self.new_thread(recovery.project.clone());
        }
        self.restore_failed(&recovery, failed);
        self.fanout.recoveries.remove(&run);
        self.toasts.retain(|t| t.id != toast);
    }

    fn confirm_retry(&mut self) {
        let Some(confirm) = self.fanout.retry_confirm.take() else {
            return;
        };
        if self.fanout.uncertain.get(&confirm.key) == Some(&confirm.thread) {
            self.fanout.uncertain.remove(&confirm.key);
            self.toasts.retain(|t| t.id != confirm.toast);
        }
    }
}

/// What a model is called in a failure toast: its id, else its provider.
fn target_label(pick: &ModelPick) -> String {
    if pick.slug.is_empty() {
        pick.kind.label().to_owned()
    } else {
        pick.slug.clone()
    }
}

/// "Allow retry": T3's confirm before a send that could duplicate a running thread.
pub(crate) fn retry_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    if state.fanout.retry_confirm.is_none() {
        return;
    }
    let actions = rune::row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.fanout.retry_confirm = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Allow retry"))
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| state.confirm_retry())
                .build(kit)
                .key("fanout-retry-confirm"),
        );
    Dialog::new("fanout-retry", t!("Allow retry"))
        .description(RETRY_CONFIRM.text())
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.fanout.retry_confirm = None)
        .child(actions)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(slug: &str) -> ModelPick {
        ModelPick {
            kind: ProviderKind::ClaudeCode,
            instance: None,
            slug: slug.into(),
            options: BTreeMap::new(),
        }
    }

    fn slugs(toggled: &Toggled) -> Vec<&str> {
        match toggled {
            Toggled::Multi(v) => v.iter().map(|p| p.slug.as_str()).collect(),
            Toggled::Single(p) => vec![p.slug.as_str()],
        }
    }

    #[test]
    fn the_current_model_seeds_the_set_so_the_first_shift_click_makes_two() {
        let t = toggle(None, &pick("opus"), pick("sonnet"));
        assert_eq!(slugs(&t), ["opus", "sonnet"]);
        assert!(matches!(t, Toggled::Multi(_)));
    }

    #[test]
    fn a_third_model_joins_and_a_second_click_removes_it() {
        let Toggled::Multi(two) = toggle(None, &pick("opus"), pick("sonnet")) else {
            panic!("two models");
        };
        let Toggled::Multi(three) = toggle(Some(&two), &pick("opus"), pick("haiku")) else {
            panic!("three models");
        };
        assert_eq!(three.len(), 3);
        let t = toggle(Some(&three), &pick("opus"), pick("sonnet"));
        assert_eq!(slugs(&t), ["opus", "haiku"]);
    }

    #[test]
    fn fewer_than_two_collapse_to_the_remaining_model() {
        let Toggled::Multi(two) = toggle(None, &pick("opus"), pick("sonnet")) else {
            panic!("two models");
        };
        assert_eq!(
            toggle(Some(&two), &pick("opus"), pick("opus")),
            Toggled::Single(pick("sonnet"))
        );
        // Clicking the seed itself when nothing else is selected leaves it selected.
        assert_eq!(
            toggle(None, &pick("opus"), pick("opus")),
            Toggled::Single(pick("opus"))
        );
    }

    #[test]
    fn a_model_is_told_apart_by_provider_and_agent_as_well_as_id() {
        let mut other = pick("opus");
        other.kind = ProviderKind::Acp;
        other.instance = Some("agent".into());
        assert!(!pick("opus").same_model(&other));
        let t = toggle(None, &pick("opus"), other);
        assert!(matches!(t, Toggled::Multi(v) if v.len() == 2));
    }

    #[test]
    fn the_trigger_names_models_and_counts_the_rest() {
        let n = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(trigger_label(&[]), "Choose models");
        assert_eq!(
            trigger_label(&n(&["Opus 5.5", "Sonnet 5.5"])),
            "Opus 5.5, Sonnet 5.5"
        );
        assert_eq!(
            trigger_label(&n(&["Opus 5.5", "Sonnet 5.5", "Haiku 5"])),
            "Opus 5.5, Sonnet 5.5 and 1 more"
        );
        assert_eq!(
            trigger_label(&n(&["a", "b", "c", "d", "e"])),
            "a, b and 3 more"
        );
        assert_eq!(all_names(&n(&["a", "b", "c"])), "a, b, c");
        assert_eq!(all_names(&[]), "Choose models");
    }

    #[test]
    fn a_send_needs_a_draft_in_a_git_project_with_a_base_branch() {
        assert!(!send_blocked(2, true, true, Some("main")));
        assert!(send_blocked(2, false, true, Some("main")));
        assert!(send_blocked(2, true, false, Some("main")));
        assert!(send_blocked(2, true, true, None));
        assert!(send_blocked(0, true, true, Some("main")));
    }

    #[test]
    fn a_model_whose_provider_is_unavailable_names_itself() {
        let picks = [pick("opus"), pick("sonnet")];
        let resolved = resolve_targets(&picks, |p| p.slug != "sonnet", |p| p.slug.clone(), "hello");
        assert_eq!(resolved[0].as_ref().map(|t| t.text.as_str()), Ok("hello"));
        assert_eq!(
            resolved[1],
            Err("Provider for sonnet is unavailable.".to_owned())
        );
    }

    #[test]
    fn a_retry_key_changes_with_the_model_prompt_and_files() {
        let file = |name: &str| Pending {
            file: name.into(),
            name: name.into(),
            size: 1,
        };
        let a = retry_key("draft:p", &pick("opus"), "hi", &[]);
        assert_eq!(a, retry_key("draft:p", &pick("opus"), "hi", &[]));
        assert_ne!(a, retry_key("draft:p", &pick("sonnet"), "hi", &[]));
        assert_ne!(a, retry_key("draft:p", &pick("opus"), "hello", &[]));
        assert_ne!(a, retry_key("draft:q", &pick("opus"), "hi", &[]));
        assert_ne!(
            a,
            retry_key("draft:p", &pick("opus"), "hi", &[file("a.png")])
        );
    }

    #[test]
    fn an_uncertain_send_reuses_its_thread_and_is_blocked_until_allowed() {
        let mut uncertain = HashMap::new();
        assert!(matches!(attempt(&uncertain, "k"), Attempt::Fresh(_)));
        let thread = ThreadId::new();
        uncertain.insert("k".to_owned(), thread.clone());
        assert_eq!(attempt(&uncertain, "k"), Attempt::Blocked(thread));
        uncertain.remove("k");
        assert!(matches!(attempt(&uncertain, "k"), Attempt::Fresh(_)));
    }

    #[test]
    fn failed_models_return_to_the_composer_only_when_nothing_moved_on() {
        assert!(restores_in_place(true, true, true, true));
        assert!(!restores_in_place(false, true, true, true));
        assert!(!restores_in_place(true, false, true, true));
        assert!(!restores_in_place(true, true, false, true));
        assert!(!restores_in_place(true, true, true, false));
    }

    #[test]
    fn restore_prompt_waits_for_an_empty_original_draft() {
        assert_eq!(restore_block(true, false, false), None);
        let reason = Some(
            "Return to the original draft and send or clear its current prompt before restoring."
                .to_owned(),
        );
        assert_eq!(restore_block(false, false, false), reason);
        assert_eq!(restore_block(true, true, false), reason);
        assert_eq!(restore_block(true, false, true), reason);
    }

    #[test]
    fn the_started_toast_is_singular_for_one_thread() {
        assert_eq!(started_title(1), "Started 1 thread in background");
        assert_eq!(started_title(3), "Started 3 threads in background");
    }

    #[test]
    fn a_mode_the_provider_lacks_falls_back_to_supervised() {
        assert_eq!(
            mode_for(ProviderKind::ClaudeCode, PermissionMode::AcceptEdits),
            PermissionMode::AcceptEdits
        );
        let kinds = ProviderKind::SUPPORTED;
        for kind in kinds {
            let mode = mode_for(kind, PermissionMode::FullAccess);
            assert!(
                ochre_wire::providers::capabilities(kind)
                    .permission_modes
                    .contains(&mode)
            );
        }
    }

    fn state() -> AppState {
        use ochre_engine::{Config, Ochre};
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let home = crate::test_home::new("fanout");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt = crate::test_home::keep(rt);
        let mut state = AppState::over_engine(ochre, rt.clone());
        state.draft_project = Some(ProjectId::from("p"));
        state
    }

    fn catalog_slugs(state: &AppState) -> Vec<String> {
        state
            .client
            .models_for(ProviderKind::ClaudeCode, None)
            .into_iter()
            .map(|m| m.slug)
            .collect()
    }

    #[test]
    fn shift_click_seeds_collapses_and_a_plain_pick_resets() {
        let mut state = state();
        let slugs = catalog_slugs(&state);
        assert!(slugs.len() >= 3);
        let k = ProviderKind::ClaudeCode;
        assert!(state.multi_models().is_none());
        state.pick_row(k, slugs[1].clone(), true);
        // The current model seeds the set: two models now.
        assert_eq!(state.multi_models().map(<[_]>::len), Some(2));
        state.pick_row(k, slugs[2].clone(), true);
        assert_eq!(state.multi_models().map(<[_]>::len), Some(3));
        state.pick_row(k, slugs[2].clone(), true);
        state.pick_row(k, slugs[1].clone(), true);
        // One model left: back to a single selection.
        assert!(state.multi_models().is_none());
        assert!(state.cs().multi.is_none());
        state.pick_row(k, slugs[1].clone(), true);
        assert!(state.multi_models().is_some());
        state.pick_row(k, slugs[0].clone(), false);
        assert!(state.multi_models().is_none());
        assert_eq!(state.picker_model_value(), Some(slugs[0].clone()));
    }

    #[test]
    fn multiple_models_are_only_for_a_new_thread_in_a_git_project() {
        let mut state = state();
        let slugs = catalog_slugs(&state);
        let k = ProviderKind::ClaudeCode;
        state.pick_row(k, slugs[1].clone(), true);
        assert!(state.multi_models().is_some());
        // A side chat composer is never one.
        state.as_pane(&Some(ThreadId::from("side")), |state| {
            assert!(!state.multi_enabled());
            state.pick_row(k, slugs[1].clone(), true);
            assert!(state.cs().multi.is_none());
        });
        // Nor is No project.
        state.scratch.id = state.draft_project.clone();
        assert!(!state.multi_enabled());
        assert!(state.multi_models().is_none());
        state.scratch.id = None;
        state.draft_project = None;
        assert!(!state.multi_enabled());
    }

    #[test]
    fn a_draft_keeps_its_selection_while_another_location_is_open() {
        let mut state = state();
        let picks = vec![pick("a"), pick("b")];
        state.main_composer.multi = Some(picks.clone());
        state.new_thread(ProjectId::from("q"));
        assert!(state.main_composer.multi.is_none());
        state.new_thread(ProjectId::from("p"));
        assert_eq!(state.main_composer.multi, Some(picks.clone()));
        state.main_composer.multi = None;
        state.new_thread(ProjectId::from("q"));
        state.new_thread(ProjectId::from("p"));
        assert!(state.main_composer.multi.is_none());
    }

    #[test]
    fn options_chosen_in_a_multiple_send_belong_to_the_composers_own_model() {
        let mut state = state();
        let slugs = catalog_slugs(&state);
        state.pick_row(ProviderKind::ClaudeCode, slugs[1].clone(), true);
        let own = state.seed_pick();
        state
            .cs_mut()
            .picker
            .options
            .insert("effort".into(), "high".into());
        // No base branch: the send stops at the warning, after the options were applied.
        assert!(state.send_multi("fix it"));
        let picks = state.cs().multi.clone().expect("still multiple");
        for pick in &picks {
            let expected = pick.same_model(&own).then_some("high");
            assert_eq!(pick.options.get("effort").map(String::as_str), expected);
        }
    }

    #[test]
    fn a_send_without_a_base_branch_warns_and_keeps_the_draft() {
        let mut state = state();
        let slugs = catalog_slugs(&state);
        state.pick_row(ProviderKind::ClaudeCode, slugs[1].clone(), true);
        state.cs_mut().edit.replace_text("fix it");
        assert!(state.send_multi("fix it"));
        assert_eq!(
            state.toasts.last().map(|t| t.title.as_str()),
            Some(BLOCK_TITLE.source)
        );
        assert_eq!(state.cs().edit.text, "fix it");
        assert!(state.fanout.runs.is_empty());
    }

    #[test]
    fn an_unavailable_provider_stops_the_whole_send() {
        let mut state = state();
        let slugs = catalog_slugs(&state);
        state.draft_base = Some("main".into());
        state.pick_row(ProviderKind::ClaudeCode, slugs[1].clone(), true);
        let kind = ProviderKind::ClaudeCode;
        let mut off = state.settings.provider(kind);
        off.enabled = false;
        state.settings.providers.insert(kind, off);
        state.cs_mut().edit.replace_text("fix it");
        assert!(state.send_multi("fix it"));
        let error = state.error.clone().expect("error");
        assert!(error.starts_with("Provider for ") && error.ends_with(" is unavailable."));
        // Nothing started and the draft is as it was.
        assert_eq!(state.cs().edit.text, "fix it");
        assert!(state.fanout.runs.is_empty());
    }

    fn failed_run(state: &mut AppState, picks: Vec<ModelPick>) -> u64 {
        state.fanout.seq += 1;
        let id = state.fanout.seq;
        state.fanout.runs.insert(
            id,
            Run {
                recovery: Recovery {
                    project: ProjectId::from("p"),
                    text: "the prompt".into(),
                    pending: Vec::new(),
                },
                submitted: picks,
                total: 1,
                done: 0,
                started: 0,
                failed: Vec::new(),
            },
        );
        id
    }

    fn landing(run: u64, pick: &ModelPick, may_have_started: bool) -> Landed {
        Landed {
            run,
            index: 0,
            retry_key: "k".into(),
            model: pick.slug.clone(),
            pick: pick.clone(),
            thread: ThreadId::from("t1"),
            may_have_started,
            error: Some("boom".into()),
        }
    }

    #[test]
    fn a_failed_model_comes_back_with_its_prompt_when_the_composer_is_unchanged() {
        let mut state = state();
        let picks = vec![pick("a"), pick("b")];
        state.main_composer.multi = Some(picks.clone());
        let run = failed_run(&mut state, picks.clone());
        state.landed(landing(run, &picks[1], false));
        assert_eq!(state.main_composer.multi, Some(vec![picks[1].clone()]));
        assert_eq!(state.cs().edit.text, "the prompt");
        assert_eq!(
            state.toasts.last().map(|t| t.title.as_str()),
            Some("Could not start b")
        );
        // Not uncertain: no thread was made, so no open or retry buttons.
        assert!(state.toasts.last().is_some_and(|t| t.actions.is_empty()));
    }

    #[test]
    fn a_newer_draft_keeps_its_text_and_the_failed_prompt_waits_behind_a_toast() {
        let mut state = state();
        let picks = vec![pick("a"), pick("b")];
        state.main_composer.multi = Some(picks.clone());
        let run = failed_run(&mut state, picks.clone());
        state.cs_mut().edit.replace_text("something newer");
        state.landed(landing(run, &picks[0], true));
        let last = state.toasts.last().expect("toast");
        assert_eq!(last.title, "A background prompt could not be sent");
        let restore = last.id;
        assert_eq!(state.cs().edit.text, "something newer");
        // The model that may have started offers its thread and a guarded retry.
        let failure = &state.toasts[state.toasts.len() - 2];
        let labels: Vec<&str> = failure.actions.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["Open thread", "Allow retry"]);
        // Restoring waits until the composer is empty.
        state.restore_prompt(run, restore);
        let said = state
            .toasts
            .iter()
            .find(|t| t.id == restore)
            .and_then(|t| t.description.clone());
        assert_eq!(said.as_deref(), Some(RESTORE_BLOCK.source));
        assert_eq!(state.cs().edit.text, "something newer");
        state.cs_mut().edit.replace_text("");
        state.restore_prompt(run, restore);
        assert_eq!(state.cs().edit.text, "the prompt");
        assert_eq!(state.main_composer.multi, Some(vec![picks[0].clone()]));
        assert!(state.toasts.iter().all(|t| t.id != restore));
    }

    #[test]
    fn an_uncertain_send_cannot_repeat_until_the_retry_is_allowed() {
        let mut state = state();
        let picks = vec![pick("a"), pick("b")];
        state.main_composer.multi = Some(picks.clone());
        let run = failed_run(&mut state, picks.clone());
        state.landed(landing(run, &picks[0], true));
        assert!(state.fanout.uncertain.contains_key("k"));
        let toast = state.toasts[0].id;
        state.fanout.retry_confirm = Some(RetryConfirm {
            key: "k".into(),
            thread: ThreadId::from("t1"),
            toast,
        });
        state.confirm_retry();
        assert!(state.fanout.uncertain.is_empty());
        assert!(state.toasts.iter().all(|t| t.id != toast));
    }
}
