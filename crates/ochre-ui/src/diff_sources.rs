//! What T3's diff panel shows (`DiffPanel.tsx`, `diffPanelStore.ts`): Changes against the base
//! branch, Uncommitted, the latest turn, one turn or one commit, with whitespace hidden or not.
//! Loads run off the UI thread and land in [`AppState::diffs`], keyed by [`DiffScope`].

use ochre_i18n::t;
use std::sync::Arc;

use ochre_core::{ItemId, Millis, ThreadId, Turn, TurnId};
use ochre_wire::FileDiff;
use ochre_wire::git::{ReviewCommits, ReviewSource};
use ochre_wire::settings::DiffLayout;
use rune::Tx;
use rune_kit::diff::{self, DiffMode, DiffState};

use crate::app::{AppState, Incoming};

/// One loadable diff: a turn's checkpoints, or one of T3's git sources for a thread's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScopeKind {
    Turn(TurnId),
    Changes(Option<String>),
    Uncommitted,
    Commit(String),
    /// One edit call's patch, built from its input.
    ToolCall(ItemId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffScope {
    pub(crate) thread_id: ThreadId,
    pub(crate) kind: ScopeKind,
    pub(crate) ignore_whitespace: bool,
    /// One of the thread's repositories (T3's repository picker); `None` is the folder it works
    /// in, and for a turn every repository the turn changed.
    pub(crate) repository: Option<String>,
}

impl DiffScope {
    /// A turn's diff as the chat's changed-files card and the sidebar count it: every edit.
    pub(crate) fn turn(thread_id: ThreadId, turn_id: TurnId) -> DiffScope {
        DiffScope {
            thread_id,
            kind: ScopeKind::Turn(turn_id),
            ignore_whitespace: false,
            repository: None,
        }
    }

    pub(crate) fn key(&self) -> String {
        let ws = if self.ignore_whitespace { "w" } else { "" };
        let ws = format!(
            "{ws}{}",
            self.repository
                .as_deref()
                .map_or(String::new(), |r| format!("@{r}"))
        );
        let thread = &self.thread_id;
        match &self.kind {
            ScopeKind::Turn(turn) => format!("turn:{thread}:{turn}:{ws}"),
            ScopeKind::Changes(base) => {
                format!("changes:{thread}:{}:{ws}", base.as_deref().unwrap_or(""))
            }
            ScopeKind::Uncommitted => format!("uncommitted:{thread}:{ws}"),
            ScopeKind::Commit(sha) => format!("commit:{thread}:{sha}:{ws}"),
            ScopeKind::ToolCall(item) => format!("tool:{thread}:{item}"),
        }
    }

    fn git(&self) -> Option<ReviewSource> {
        match &self.kind {
            ScopeKind::Turn(_) | ScopeKind::ToolCall(_) => None,
            ScopeKind::Changes(base) => Some(ReviewSource::Changes { base: base.clone() }),
            ScopeKind::Uncommitted => Some(ReviewSource::Uncommitted),
            ScopeKind::Commit(sha) => Some(ReviewSource::Commit { sha: sha.clone() }),
        }
    }
}

pub(crate) enum DiffLoad {
    Loading,
    Loaded(Arc<Vec<FileDiff>>),
    Failed(String),
}

pub(crate) struct DiffCache {
    pub(crate) signature: String,
    pub(crate) load: DiffLoad,
    /// For Changes: the branch compared against and the branch compared from.
    pub(crate) base: Option<String>,
    pub(crate) head: Option<String>,
}

pub(crate) struct LoadedDiff {
    pub(crate) files: Vec<FileDiff>,
    pub(crate) base: Option<String>,
    pub(crate) head: Option<String>,
}

/// T3's `DiffPanelSelection`: what the scope menu picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiffSource {
    /// "Changes": the branch against its base (`None`: chosen automatically).
    Changes {
        base: Option<String>,
    },
    Uncommitted,
    /// Follows the thread's newest finished turn.
    LatestTurn,
    Turn(TurnId),
    Commit {
        sha: String,
        subject: String,
    },
    /// T3's tool-call selection, opened from an edit call's row; not remembered.
    ToolCall(ItemId),
}

pub(crate) enum CommitsLoad {
    Idle,
    Loading(Option<ReviewCommits>),
    Loaded(ReviewCommits),
    Failed(String),
}

/// Which of the header's menus is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DiffMenus {
    pub(crate) scope: bool,
    pub(crate) turns: bool,
    pub(crate) commits: bool,
    pub(crate) repository: bool,
}

pub(crate) struct DiffPanel {
    pub(crate) thread_id: ThreadId,
    pub(crate) source: DiffSource,
    /// The thread's folder is a git repository (else only turn diffs exist, as in T3).
    pub(crate) git: bool,
    pub(crate) selected_file: Option<usize>,
    pub(crate) view: DiffState,
    /// Bumped by Refresh so the git sources load again.
    pub(crate) refresh: u64,
    pub(crate) menus: DiffMenus,
    pub(crate) commits: CommitsLoad,
    /// The repository of the thread this panel reads one at a time.
    pub(crate) repository: Option<String>,
    /// Folders of the Changes file list that are folded away (all open to begin with).
    pub(crate) folders_closed: std::collections::BTreeSet<String>,
}

/// A numbered turn for the Turn submenu: T3's "Turn {n}" and its finish time.
pub(crate) struct TurnChoice {
    pub(crate) id: TurnId,
    pub(crate) number: usize,
    pub(crate) ended_at: Option<Millis>,
}

impl AppState {
    pub(crate) fn diff_ignore_whitespace(&self) -> bool {
        self.diff_whitespace_override
            .unwrap_or(self.settings.diffs.ignore_whitespace)
    }

    /// Ctrl+D and the header's diff button.
    pub(crate) fn toggle_diff_panel(&mut self, tx: &mut Tx) {
        if self.diff_panel.is_some() {
            self.diff_panel = None;
            self.sync_diff_tab();
            return;
        }
        self.open_diff(None, None, tx);
    }

    /// Opens the panel on `source`, or on what this thread showed last (Changes in a git
    /// folder, else the latest turn).
    pub(crate) fn open_diff(
        &mut self,
        source: Option<DiffSource>,
        selected_file: Option<usize>,
        tx: &mut Tx,
    ) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let cwd = self.thread_cwd(&thread_id).unwrap_or_default();
        // A thread whose own folder is no repository (a project folder holding repositories)
        // reads its first repository; the picker changes it. The host lists them.
        if self.host_fs.in_git_folder(&crate::host_fs::host_path(&cwd)) {
            self.open_diff_in(thread_id, cwd, None, source, selected_file, tx);
            return;
        }
        let client = self.client.clone();
        let asked = thread_id.clone();
        self.ask_with_tx(
            async move {
                client
                    .call::<ochre_wire::method::ThreadRepositories>(ochre_wire::ThreadParams {
                        thread_id: asked,
                    })
                    .await
                    .ok()
                    .and_then(|found| found.folders.first().map(|r| r.path.clone()))
            },
            move |state, tx, repository| {
                // The person went to another thread while the host answered.
                if state.selected.as_ref() == Some(&thread_id) {
                    state.open_diff_in(thread_id, cwd, repository, source, selected_file, tx);
                }
            },
        );
    }

    fn open_diff_in(
        &mut self,
        thread_id: ThreadId,
        cwd: String,
        repository: Option<String>,
        source: Option<DiffSource>,
        selected_file: Option<usize>,
        tx: &mut Tx,
    ) {
        let git = self.host_fs.in_git_folder(&crate::host_fs::host_path(
            repository.as_deref().unwrap_or(&cwd),
        ));
        // A thread with no pick of its own opens on the scope picked last anywhere; the latest
        // turn falls back to the branch while the thread has none.
        let fallback = self
            .diff_default
            .clone()
            .filter(|scope| {
                !matches!(scope, DiffSource::LatestTurn)
                    || self.latest_diff_turn(&thread_id).is_some()
            })
            .filter(|scope| git || matches!(scope, DiffSource::LatestTurn))
            .unwrap_or(if git {
                DiffSource::Changes { base: None }
            } else {
                DiffSource::LatestTurn
            });
        let mut source = source
            .or_else(|| self.diff_sources.get(&thread_id).cloned())
            .unwrap_or(fallback);
        if !git
            && !matches!(
                source,
                DiffSource::LatestTurn | DiffSource::Turn(_) | DiffSource::ToolCall(_)
            )
        {
            source = DiffSource::LatestTurn;
        }
        if !matches!(source, DiffSource::ToolCall(_)) {
            self.diff_sources.insert(thread_id.clone(), source.clone());
        }
        self.show_tab(crate::files::Tab::Diff);
        self.diff_panel = Some(DiffPanel {
            thread_id,
            source,
            git,
            selected_file,
            view: DiffState::default(),
            refresh: 0,
            menus: DiffMenus::default(),
            commits: CommitsLoad::Idle,
            repository,
            folders_closed: Default::default(),
        });
        self.load_panel_diff(false);
        self.rebuild_panel_diff(tx);
        if git {
            self.load_commits();
        }
    }

    /// T3's "Open diff" on a tool call: the call's patch beside the chat.
    pub(crate) fn open_tool_diff(&mut self, item: ItemId, tx: &mut Tx) {
        self.open_diff(Some(DiffSource::ToolCall(item)), None, tx);
    }

    /// T3's repository picker: the git sources read this repository of the thread.
    pub(crate) fn set_diff_repository(&mut self, repository: String, tx: &mut Tx) {
        let git = self
            .host_fs
            .in_git_folder(&crate::host_fs::host_path(&repository));
        let Some(panel) = &mut self.diff_panel else {
            return;
        };
        panel.menus = DiffMenus::default();
        panel.repository = Some(repository);
        panel.git = git;
        panel.selected_file = None;
        panel.commits = CommitsLoad::Idle;
        if !git
            && !matches!(
                panel.source,
                DiffSource::LatestTurn | DiffSource::Turn(_) | DiffSource::ToolCall(_)
            )
        {
            panel.source = DiffSource::LatestTurn;
        }
        self.load_panel_diff(false);
        self.rebuild_panel_diff(tx);
        if git {
            self.load_commits();
        }
    }

    pub(crate) fn set_diff_source(&mut self, source: DiffSource, tx: &mut Tx) {
        let Some(panel) = &mut self.diff_panel else {
            return;
        };
        panel.menus = DiffMenus::default();
        panel.source = source.clone();
        panel.selected_file = None;
        let thread_id = panel.thread_id.clone();
        let base_changed = matches!(source, DiffSource::Changes { .. });
        if matches!(
            source,
            DiffSource::Changes { .. } | DiffSource::Uncommitted | DiffSource::LatestTurn
        ) {
            self.diff_default = Some(match &source {
                DiffSource::Changes { .. } => DiffSource::Changes { base: None },
                other => other.clone(),
            });
        }
        if !matches!(source, DiffSource::ToolCall(_)) {
            self.diff_sources.insert(thread_id, source);
        }
        self.load_panel_diff(false);
        self.rebuild_panel_diff(tx);
        if base_changed {
            self.load_commits();
        }
    }

    /// T3's Refresh: the git sources read the folder again.
    pub(crate) fn refresh_diff(&mut self) {
        if let Some(panel) = &mut self.diff_panel {
            panel.refresh += 1;
        }
        self.load_panel_diff(true);
    }

    pub(crate) fn retry_diff(&mut self) {
        self.load_panel_diff(true);
    }

    /// The chat card's Retry: its own turn diff, every edit counted.
    pub(crate) fn retry_turn_diff(&mut self, turn_id: &TurnId) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let scope = DiffScope::turn(thread_id, turn_id.clone());
        if let Some(signature) = self.signature_for(&scope) {
            self.ensure_diff(scope, signature, true);
        }
    }

    pub(crate) fn toggle_diff_whitespace(&mut self, tx: &mut Tx) {
        self.diff_whitespace_override = Some(!self.diff_ignore_whitespace());
        self.load_panel_diff(false);
        self.rebuild_panel_diff(tx);
    }

    /// The toolbar's Stacked / Split toggle, which is also T3's "Diff layout" setting.
    pub(crate) fn set_diff_layout(&mut self, layout: DiffLayout) {
        if self.settings.diffs.layout != layout {
            self.settings.diffs.layout = layout;
            self.save_settings();
        }
        self.apply_diff_layout();
    }

    /// Side by side needs a wide window; a compact one stacks, whatever the setting.
    pub(crate) fn diff_mode(&self) -> DiffMode {
        if self.compact() {
            DiffMode::Unified
        } else {
            mode(self.settings.diffs.layout)
        }
    }

    pub(crate) fn apply_diff_layout(&mut self) {
        let mode = self.diff_mode();
        if let Some(panel) = &mut self.diff_panel {
            panel.view.set_mode(mode);
        }
        for view in self.pr.details.values_mut() {
            view.code.view.set_mode(mode);
        }
    }

    pub(crate) fn toggle_diff_wrap(&mut self) {
        self.diff_wrap = !self.diff_wrap;
        let wrap = self.diff_wrap;
        if let Some(panel) = &mut self.diff_panel {
            panel.view.set_wrap(wrap);
        }
    }

    pub(crate) fn diff_all_collapsed(&self) -> bool {
        self.diff_panel.as_ref().is_some_and(|panel| {
            let count = panel.view.files().len();
            count > 0 && (0..count).all(|file| panel.view.collapsed(file))
        })
    }

    /// T3's "Collapse all files" / "Expand all files".
    pub(crate) fn toggle_diff_collapse_all(&mut self) {
        let collapse = !self.diff_all_collapsed();
        if let Some(panel) = &mut self.diff_panel {
            for file in 0..panel.view.files().len() {
                panel.view.set_collapsed(file, collapse);
            }
        }
    }

    pub(crate) fn select_diff_file(&mut self, file: usize, tx: &mut Tx) {
        self.phone.diff_tree = false;
        if let Some(panel) = &mut self.diff_panel {
            panel.selected_file = Some(file);
        }
        let shown = self.panel_files().map(|files| self.diff_shown(&files));
        if let Some(panel) = &mut self.diff_panel {
            let at = shown.and_then(|shown| shown.iter().position(|&i| i == file));
            panel.view.scroll_to_file(at.unwrap_or(file), tx);
        }
    }

    /// The file list followed the scroll: the file at the top of the view is the selected one,
    /// and its folders open so the row shows (T3's `useCodeViewFileReveal`).
    pub(crate) fn diff_visible_file(&mut self, at: usize) {
        let Some(files) = self.panel_files() else {
            return;
        };
        let file = self.diff_shown(&files).get(at).copied();
        if let (Some(panel), Some(file)) = (&mut self.diff_panel, file)
            && panel.selected_file != Some(file)
        {
            panel.selected_file = Some(file);
            let path = &files[file].path;
            let mut folder = String::new();
            for part in path.split('/').take(path.matches('/').count()) {
                if !folder.is_empty() {
                    folder.push('/');
                }
                folder.push_str(part);
                panel.folders_closed.remove(&folder);
            }
        }
    }

    /// Indices of the files the panel shows: T3's "Hide test files" leaves out tests and mocks,
    /// except the file the reader asked for.
    pub(crate) fn diff_shown(&self, files: &[FileDiff]) -> Vec<usize> {
        let selected = self.diff_panel.as_ref().and_then(|p| p.selected_file);
        let hide = self.settings.diffs.hide_test_files;
        (0..files.len())
            .filter(|&i| {
                !hide || Some(i) == selected || !crate::changed_file_kind::is_test(&files[i].path)
            })
            .collect()
    }

    pub(crate) fn toggle_diff_hide_tests(&mut self, tx: &mut Tx) {
        self.settings.diffs.hide_test_files = !self.settings.diffs.hide_test_files;
        self.save_settings();
        self.rebuild_panel_diff(tx);
    }

    pub(crate) fn diff_tree_open(&self) -> bool {
        if self.compact() {
            self.phone.diff_tree
        } else {
            self.settings.diffs.file_tree
        }
    }

    pub(crate) fn toggle_diff_tree(&mut self) {
        if self.compact() {
            self.phone.diff_tree = !self.phone.diff_tree;
            return;
        }
        self.settings.diffs.file_tree = !self.settings.diffs.file_tree;
        self.save_settings();
    }

    pub(crate) fn set_diff_menus(&mut self, menus: DiffMenus) {
        let opening_commits = menus.commits
            && self
                .diff_panel
                .as_ref()
                .is_some_and(|panel| !panel.menus.commits);
        if let Some(panel) = &mut self.diff_panel {
            panel.menus = menus;
        }
        // T3 refreshes the list as the submenu opens.
        if opening_commits {
            self.load_commits();
        }
    }

    /// Where a file of the panel's diff is, for opening it. A diff of one repository names its
    /// files from there, which can be inside the thread's folder or outside it.
    pub(crate) fn diff_file_place(&self, path: &str) -> String {
        let repository = self.panel_scope().and_then(|scope| scope.repository);
        let (Some(repository), Some(root)) = (repository, self.workspace_root()) else {
            return path.to_owned();
        };
        if ochre_core::same_path(&repository, &root.to_string_lossy()) {
            return path.to_owned();
        }
        let full = format!("{}/{path}", repository.replace('\\', "/"));
        let root = format!("{}/", root.to_string_lossy().replace('\\', "/"));
        match full.get(..root.len()) {
            Some(start) if ochre_core::same_path(start, &root) => full[root.len()..].to_owned(),
            _ => full,
        }
    }

    /// The scope the panel shows now; `None` while "Latest turn" has no finished turn.
    pub(crate) fn panel_scope(&self) -> Option<DiffScope> {
        let panel = self.diff_panel.as_ref()?;
        let ignore_whitespace = self.diff_ignore_whitespace();
        let kind = match &panel.source {
            DiffSource::Changes { base } => ScopeKind::Changes(base.clone()),
            DiffSource::Uncommitted => ScopeKind::Uncommitted,
            DiffSource::Commit { sha, .. } => ScopeKind::Commit(sha.clone()),
            DiffSource::Turn(turn) => ScopeKind::Turn(turn.clone()),
            DiffSource::ToolCall(item) => ScopeKind::ToolCall(item.clone()),
            DiffSource::LatestTurn => {
                ScopeKind::Turn(self.latest_diff_turn(&panel.thread_id)?.id.clone())
            }
        };
        // Turn diffs span every repository until one is picked; the git sources read one.
        let repository = match &kind {
            ScopeKind::Turn(_) | ScopeKind::ToolCall(_) => None,
            _ => panel.repository.clone(),
        };
        Some(DiffScope {
            thread_id: panel.thread_id.clone(),
            kind,
            ignore_whitespace,
            repository,
        })
    }

    pub(crate) fn panel_cache(&self) -> Option<&DiffCache> {
        self.diffs.get(&self.panel_scope()?.key())
    }

    pub(crate) fn panel_files(&self) -> Option<Arc<Vec<FileDiff>>> {
        match &self.panel_cache()?.load {
            DiffLoad::Loaded(files) => Some(files.clone()),
            _ => None,
        }
    }

    pub(crate) fn turn_diff(&self, turn_id: &TurnId) -> Option<&DiffCache> {
        let scope = DiffScope::turn(self.selected.clone()?, turn_id.clone());
        self.diffs.get(&scope.key())
    }

    pub(crate) fn rebuild_panel_diff(&mut self, tx: &mut Tx) {
        let files = self.panel_files();
        let shown = files.as_deref().map(|files| self.diff_shown(files));
        let patches = files
            .as_deref()
            .zip(shown.as_deref())
            .map(|(files, shown)| {
                shown
                    .iter()
                    .map(|&i| files[i].patch.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        let (mode, wrap) = (self.diff_mode(), self.diff_wrap);
        if let Some(panel) = &mut self.diff_panel {
            panel.view = fresh_diff_state(diff::parse(patches.as_deref().unwrap_or("")));
            panel.view.set_mode(mode);
            panel.view.set_wrap(wrap);
            if let Some(file) = panel.selected_file {
                let at = shown.and_then(|shown| shown.iter().position(|&i| i == file));
                panel.view.scroll_to_file(at.unwrap_or(file), tx);
            }
        }
    }

    /// The last finished turn of a thread that has checkpoints to diff.
    pub(crate) fn latest_diff_turn(&self, thread_id: &ThreadId) -> Option<&ochre_wire::DiffTurn> {
        self.summary_of(thread_id)?.diff_turn.as_ref()
    }

    /// The thread's finished turns with checkpoints, newest first, numbered from the first.
    pub(crate) fn turn_choices(&self) -> Vec<TurnChoice> {
        let Some(thread) = &self.thread else {
            return Vec::new();
        };
        let mut turns: Vec<&Turn> = thread.turns.iter().filter(|t| t.has_checkpoint()).collect();
        turns.sort_by_key(|t| t.created_at);
        let mut choices: Vec<TurnChoice> = turns
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.status.is_open())
            .map(|(index, t)| TurnChoice {
                id: t.id.clone(),
                number: index + 1,
                ended_at: t.ended_at,
            })
            .collect();
        choices.reverse();
        choices
    }

    /// T3's trigger label for the panel's source.
    pub(crate) fn diff_source_label(&self) -> String {
        let Some(panel) = &self.diff_panel else {
            return String::new();
        };
        match &panel.source {
            DiffSource::Changes { .. } => t!("Changes"),
            DiffSource::Uncommitted => t!("Uncommitted"),
            DiffSource::LatestTurn => t!("Latest turn"),
            DiffSource::Turn(id) => self
                .turn_choices()
                .iter()
                .find(|c| &c.id == id)
                .map_or_else(|| t!("Turn"), |c| t!("Turn {count}", count = c.number)),
            DiffSource::Commit { sha, subject } if subject.is_empty() => {
                t!("Commit {sha}", sha = short_sha(sha))
            }
            DiffSource::Commit { subject, .. } => subject.clone(),
            DiffSource::ToolCall(_) => t!("Tool call"),
        }
    }

    /// What a scope's load is keyed on: the turns' checkpoints, so a finished turn reloads the
    /// git sources too, plus Refresh for those.
    fn signature_for(&self, scope: &DiffScope) -> Option<String> {
        let thread = self.thread.as_ref()?;
        if thread.summary.thread.id != scope.thread_id {
            return None;
        }
        match &scope.kind {
            ScopeKind::ToolCall(item) => Some(format!("tool:{item}")),
            ScopeKind::Turn(turn_id) => thread
                .turns
                .iter()
                .find(|turn| &turn.id == turn_id)
                .and_then(turn_signature),
            _ => {
                let mut signatures: Vec<String> =
                    thread.turns.iter().filter_map(turn_signature).collect();
                signatures.sort();
                let refresh = self.diff_panel.as_ref().map_or(0, |panel| panel.refresh);
                // T3 also reloads these when the agent may have changed the workspace.
                let mutation = self.workspace_mutation().unwrap_or_default();
                Some(format!("{}#{refresh}#{mutation}", signatures.join("|")))
            }
        }
    }

    fn load_panel_diff(&mut self, force: bool) {
        if let Some(scope) = self.panel_scope()
            && let Some(signature) = self.signature_for(&scope)
        {
            self.ensure_diff(scope, signature, force);
        }
    }

    /// Loads every diff the window shows: the sidebar's latest-run counts, the chat's
    /// changed-files cards and the panel.
    pub(crate) fn sync_diffs(&mut self) {
        let mut requests = Vec::new();
        for summary in &self.threads {
            if let Some(turn) = &summary.diff_turn {
                let scope = DiffScope::turn(summary.thread.id.clone(), turn.id.clone());
                requests.push((scope, turn.signature.clone()));
            }
        }
        if let Some(thread) = &self.thread {
            for turn in thread
                .turns
                .iter()
                .filter(|turn| !turn.status.is_open() && turn.has_checkpoints())
            {
                if let Some(signature) = turn_signature(turn) {
                    let scope = DiffScope::turn(turn.thread_id.clone(), turn.id.clone());
                    requests.push((scope, signature));
                }
            }
        }
        for (scope, signature) in requests {
            self.ensure_diff(scope, signature, false);
        }
        self.load_panel_diff(false);
    }

    pub(crate) fn ensure_diff(&mut self, scope: DiffScope, signature: String, force: bool) {
        let key = scope.key();
        if !force
            && self
                .diffs
                .get(&key)
                .is_some_and(|cache| cache.signature == signature)
        {
            return;
        }
        // A reload keeps showing what it had, as T3 keeps the old diff while refreshing.
        let (base, head) = self
            .diffs
            .get(&key)
            .map(|cache| (cache.base.clone(), cache.head.clone()))
            .unwrap_or_default();
        self.diffs.insert(
            key,
            DiffCache {
                signature: signature.clone(),
                load: DiffLoad::Loading,
                base,
                head,
            },
        );
        if let ScopeKind::ToolCall(item) = &scope.kind {
            // Built from the call's own input: nothing to load.
            let files = self
                .thread
                .as_ref()
                .and_then(|t| t.items.iter().find(|i| &i.id == item))
                .map(crate::tool_diff::files_of)
                .unwrap_or_default();
            self.diffs.insert(
                scope.key(),
                DiffCache {
                    signature,
                    load: DiffLoad::Loaded(Arc::new(files)),
                    base: None,
                    head: None,
                },
            );
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = match (&scope.kind, scope.git()) {
                (ScopeKind::Turn(turn), _) => {
                    let params = ochre_wire::git::DiffParams {
                        thread_id: scope.thread_id.clone(),
                        turn_id: Some(turn.clone()),
                        ignore_whitespace: scope.ignore_whitespace,
                        repository: scope.repository.clone(),
                    };
                    match scope.repository {
                        Some(_) => {
                            client
                                .call::<ochre_wire::method::ThreadDiffIn>(params)
                                .await
                        }
                        None => {
                            client
                                .call::<ochre_wire::method::ThreadDiffAll>(params)
                                .await
                        }
                    }
                    .map(|found| LoadedDiff {
                        files: found.files,
                        base: None,
                        head: None,
                    })
                }
                (_, Some(source)) => client
                    .call::<ochre_wire::method::ReviewDiffIn>(ochre_wire::git::ReviewParams {
                        thread_id: scope.thread_id.clone(),
                        source,
                        ignore_whitespace: scope.ignore_whitespace,
                        repository: scope.repository.clone(),
                    })
                    .await
                    .map(|diff| LoadedDiff {
                        files: diff.files,
                        base: diff.base,
                        head: diff.head,
                    }),
                (_, None) => Ok(LoadedDiff {
                    files: Vec::new(),
                    base: None,
                    head: None,
                }),
            }
            .map_err(|error| crate::client_calls::engine_text(&error));
            Incoming::DiffLoaded {
                scope,
                signature,
                result,
            }
        });
    }

    pub(crate) fn diff_loaded(
        &mut self,
        scope: DiffScope,
        signature: String,
        result: Result<LoadedDiff, String>,
        tx: &mut Tx,
    ) -> bool {
        let key = scope.key();
        if !self
            .diffs
            .get(&key)
            .is_some_and(|cache| cache.signature == signature)
        {
            return false;
        }
        let cache = match result {
            Ok(loaded) => DiffCache {
                signature,
                load: DiffLoad::Loaded(Arc::new(loaded.files)),
                base: loaded.base,
                head: loaded.head,
            },
            Err(error) => DiffCache {
                signature,
                load: DiffLoad::Failed(error),
                base: None,
                head: None,
            },
        };
        self.diffs.insert(key, cache);
        self.rows_seq += 1;
        if self.panel_scope().is_some_and(|panel| panel == scope) {
            self.rebuild_panel_diff(tx);
        }
        true
    }

    /// Drops the diffs of turns a rollback removed; a panel on one of them closes.
    pub(crate) fn invalidate_turn_diffs(&mut self, thread_id: &ThreadId, turn_ids: &[TurnId]) {
        for turn_id in turn_ids {
            for ignore_whitespace in [false, true] {
                let scope = DiffScope {
                    thread_id: thread_id.clone(),
                    kind: ScopeKind::Turn(turn_id.clone()),
                    ignore_whitespace,
                    repository: Default::default(),
                };
                self.diffs.remove(&scope.key());
            }
        }
        if self.diff_panel.as_ref().is_some_and(|panel| {
            panel.thread_id == *thread_id
                && matches!(&panel.source, DiffSource::Turn(turn) if turn_ids.contains(turn))
        }) {
            self.diff_panel = None;
            self.sync_diff_tab();
        }
    }

    /// The commits on the branch for the Commits submenu, against the Changes base in use.
    fn load_commits(&mut self) {
        let Some(panel) = &mut self.diff_panel else {
            return;
        };
        if !panel.git {
            return;
        }
        let previous = match std::mem::replace(&mut panel.commits, CommitsLoad::Idle) {
            CommitsLoad::Loaded(commits) | CommitsLoad::Loading(Some(commits)) => Some(commits),
            _ => None,
        };
        panel.commits = CommitsLoad::Loading(previous);
        let thread_id = panel.thread_id.clone();
        let repository = panel.repository.clone();
        let base = match self.diff_sources.get(&thread_id) {
            Some(DiffSource::Changes { base }) => base.clone(),
            _ => None,
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ReviewCommitsIn>(ochre_wire::git::CommitsParams {
                    thread_id: thread_id.clone(),
                    base,
                    repository,
                })
                .await
                .map_err(|error| crate::client_calls::engine_text(&error));
            Incoming::CommitsLoaded { thread_id, result }
        });
    }

    pub(crate) fn commits_loaded(
        &mut self,
        thread_id: ThreadId,
        result: Result<ReviewCommits, String>,
    ) {
        if let Some(panel) = &mut self.diff_panel
            && panel.thread_id == thread_id
        {
            panel.commits = match result {
                Ok(commits) => CommitsLoad::Loaded(commits),
                Err(error) => CommitsLoad::Failed(error),
            };
        }
    }
}

/// Whether `folder` sits in a git work tree, by its `.git` entry (a folder, or a file in a
/// linked worktree): a key press must not wait on a git process.
/// T3's `isTestChangedFile`: tests and their mocks, fixtures and snapshots.
/// A state whose revision no earlier state has had: rune memoizes a built row by its key
/// (`df0`, ...) and the revision, so a state of the same shape would show the old lines.
pub(crate) fn fresh_diff_state(files: Vec<diff::FileDiff>) -> DiffState {
    static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let count = files.len();
    let mut state = DiffState::new(files);
    if crate::broadcast::hides_private() {
        crate::broadcast::diff(&mut state, true);
    }
    // T3's `diffFilesCollapsed`: files start collapsed or expanded.
    if FILES_COLLAPSED.get() {
        for file in 0..count {
            state.set_collapsed(file, true);
        }
    }
    for _ in 0..generation {
        state.set_annotations(Vec::new());
    }
    state
}

thread_local! {
    /// T3's `diffFilesCollapsed`, set whenever the settings change.
    static FILES_COLLAPSED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

pub(crate) fn set_files_collapsed(collapsed: bool) {
    FILES_COLLAPSED.set(collapsed);
}

fn mode(layout: DiffLayout) -> DiffMode {
    match layout {
        DiffLayout::Stacked => DiffMode::Unified,
        DiffLayout::Split => DiffMode::Split,
    }
}

pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

pub(crate) use ochre_wire::turn_signature;

/// T3's `formatRelativeTimeLabel` for commit times: "just now", "5m ago", "3h ago", "2d ago".
pub(crate) fn relative_time(committed_at: &str, now: Millis) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(committed_at) else {
        return String::new();
    };
    relative_ms(at.timestamp_millis(), now)
}

/// [`relative_time`] for a time in milliseconds.
pub(crate) fn relative_ms(at: Millis, now: Millis) -> String {
    let seconds = (now - at).max(0) / 1000;
    if seconds < 60 {
        return t!("just now");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return t!("{minutes}m ago", minutes = minutes);
    }
    let hours = minutes / 60;
    if hours < 24 {
        return t!("{hours}h ago", hours = hours);
    }
    t!("{count}d ago", count = hours / 24)
}

/// T3's `formatShortTimestamp`: the time of day on the user's clock, "1:08 AM".
pub(crate) fn short_timestamp(at: Millis) -> String {
    crate::clock::civil_at(at)
        .map(|at| ochre_i18n::format::Formats::current().time(at))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_match_t3() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-29T12:00:00Z")
            .map(|d| d.timestamp_millis())
            .unwrap_or_default();
        assert_eq!(relative_time("2026-11-29T11:59:30Z", now), "just now");
        assert_eq!(relative_time("2026-11-29T11:55:00+00:00", now), "5m ago");
        assert_eq!(relative_time("2026-11-29T09:00:00Z", now), "3h ago");
        assert_eq!(relative_time("2026-11-27T12:00:00Z", now), "2d ago");
        assert_eq!(relative_time("not a date", now), "");
    }

    #[test]
    fn scope_keys_keep_whitespace_and_base_apart() {
        let thread = ThreadId::from("t");
        let a = DiffScope {
            thread_id: thread.clone(),
            kind: ScopeKind::Changes(None),
            ignore_whitespace: true,
            repository: Default::default(),
        };
        let b = DiffScope {
            ignore_whitespace: false,
            ..a.clone()
        };
        let c = DiffScope {
            kind: ScopeKind::Changes(Some("main".into())),
            ..a.clone()
        };
        assert_ne!(a.key(), b.key());
        assert_ne!(a.key(), c.key());
        assert_eq!(
            DiffScope::turn(thread, TurnId::from("u")).key(),
            "turn:t:u:"
        );
    }
}
