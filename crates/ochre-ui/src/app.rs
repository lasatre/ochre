use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;

use crate::view::now_millis;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use ochre_core::{
    Event, ItemId, PermissionMode, Project, ProjectId, ProviderKind, RequestDecision, RequestId,
    ThreadActivity, ThreadId, Turn, TurnId,
};
use ochre_engine::git::FileDiff;
use ochre_engine::settings::{Settings, Webhook};
use ochre_engine::terminal::{Key, Modifiers, Screen, Terminal, encode_key};
use ochre_engine::{LaunchThread, Ochre, ThreadSummary, ThreadView, Update};
use rune::{Key as RuneKey, KeyEvent, TextEdit, Tx, Waker};
use rune_kit::diff::{self, DiffState};
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;

pub(crate) struct StreamingText {
    pub(crate) thread_id: ThreadId,
    pub(crate) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffScope {
    pub(crate) thread_id: ThreadId,
    pub(crate) turn_id: Option<TurnId>,
}

impl DiffScope {
    pub(crate) fn key(&self) -> String {
        match &self.turn_id {
            Some(turn_id) => format!("turn:{}:{turn_id}", self.thread_id),
            None => format!("thread:{}", self.thread_id),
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
}

pub(crate) struct DiffPanel {
    pub(crate) scope: DiffScope,
    pub(crate) selected_file: Option<usize>,
    pub(crate) view: DiffState,
}

pub(crate) enum Incoming {
    /// Files saved as attachments, or why not.
    Attached(Result<Vec<crate::attachments::Pending>, String>),
    Update(Update),
    ImportFinished(String),
    ProviderStatus(ochre_engine::ProviderStatus),
    Resync,
    ProjectCreated(Result<ProjectId, String>),
    ThreadLaunched {
        result: Result<ThreadId, String>,
        prompt: String,
    },
    RollbackFinished {
        turn_id: TurnId,
        result: Result<(), String>,
    },
    DiffLoaded {
        scope: DiffScope,
        signature: String,
        result: Result<Vec<FileDiff>, String>,
    },
    Failed(String),
    RefsLoaded {
        scope: crate::branches::RefScope,
        result: Result<Vec<ochre_engine::git::GitRef>, String>,
    },
    BranchSwitched {
        result: Result<ochre_engine::RefSelection, String>,
        create: bool,
    },
}

/// `<home>/endpoint.json`: where a connected agent finds this Ochre (ADR-012).
pub(crate) struct EndpointInfo {
    pub(crate) url: String,
    pub(crate) token: String,
}

/// The text fields of the settings page. They save on every change, like T3's settings.
pub(crate) struct SettingsEdits {
    pub(crate) model: TextEdit,
    pub(crate) worktrees: TextEdit,
    pub(crate) webhook_url: TextEdit,
    pub(crate) webhook_token: TextEdit,
    /// Per provider: binary path, extra arguments (space-separated), env (`KEY=VALUE` lines).
    pub(crate) providers: BTreeMap<ProviderKind, [TextEdit; 3]>,
}

fn provider_edits(settings: &Settings) -> BTreeMap<ProviderKind, [TextEdit; 3]> {
    ProviderKind::SUPPORTED
        .iter()
        .map(|kind| {
            let p = settings.provider(*kind);
            let binary = p.binary.as_ref().map(|b| b.display().to_string());
            let env: Vec<String> = p.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            (
                *kind,
                [
                    seeded_edit(binary.as_deref()),
                    seeded_edit(
                        Some(&p.args.join(" "))
                            .filter(|s| !s.is_empty())
                            .map(|s| s.as_str()),
                    ),
                    seeded_edit(Some(env.join("\n")).as_deref().filter(|s| !s.is_empty())),
                ],
            )
        })
        .collect()
}

/// Where the main area is: an open thread or a new-thread draft (back/forward history entries).
#[derive(Clone, PartialEq)]
pub(crate) enum Location {
    Thread(ThreadId),
    Draft(ProjectId),
}

/// The add-project browser: the listed folder's sub-folders and the highlighted row.
#[derive(Default)]
pub(crate) struct Browse {
    pub(crate) listed: Option<PathBuf>,
    pub(crate) names: Vec<String>,
    pub(crate) list_error: Option<String>,
    pub(crate) active: Option<usize>,
    pub(crate) error: Option<String>,
    pub(crate) adding: bool,
    /// Set when the browser picks where to clone this URL rather than a folder to add.
    pub(crate) clone_url: Option<String>,
}

pub(crate) struct AppState {
    /// The highlighted row of the command menu.
    pub(crate) command_active: usize,
    /// The menu token Esc dismissed (it stays closed until the token changes).
    pub(crate) command_dismissed: Option<String>,
    /// Threads whose next message starts a fresh provider session (T3's `/clear`).
    pub(crate) fresh_armed: BTreeSet<ThreadId>,
    /// Threads where the idle-compaction offer was turned to "Keep".
    pub(crate) keep_history: BTreeSet<ThreadId>,
    /// Skill descriptions for the open project, read from `SKILL.md` files.
    pub(crate) skill_descriptions: Option<(String, std::collections::HashMap<String, String>)>,
    /// Files saved for the next message (T3's composer attachments).
    pub(crate) pending: Vec<crate::attachments::Pending>,
    pub(crate) thumbs: crate::attachments::Thumbnails,
    /// The lightbox: `(file, label)` of each image and the one shown.
    pub(crate) lightbox: Option<(Vec<(String, String)>, usize)>,
    /// Files are being dragged over the chat (T3's drop overlay).
    pub(crate) drop_hover: bool,
    /// Drafts and the stash (T3's composer memory).
    pub(crate) memory: crate::composer_memory::ComposerMemory,
    /// ↑/↓ browsing: how far back from the newest prompt, and the text recalled there.
    pub(crate) history: Option<(usize, String)>,
    pub(crate) stash_open: bool,
    pub(crate) back: Vec<Location>,
    pub(crate) forward: Vec<Location>,
    pub(crate) sidebar_hidden: bool,
    /// The right panel shows T3's "Open a surface" launcher (when no diff fills it).
    pub(crate) surfaces_open: bool,
    /// The sidebar's project filter (T3's project scope); `None` shows every project.
    pub(crate) project_scope: Option<ProjectId>,
    pub(crate) ochre: Ochre,
    rt: Handle,
    sender: Sender<Incoming>,
    inbox: Option<Receiver<Incoming>>,
    wake: Waker,
    pub(crate) projects: Vec<Project>,
    pub(crate) threads: Vec<ThreadSummary>,
    pub(crate) selected: Option<ThreadId>,
    pub(crate) thread: Option<ThreadView>,
    pub(crate) streaming: BTreeMap<ItemId, StreamingText>,
    pub(crate) expanded: BTreeSet<String>,
    /// Answers being composed for agent questions, keyed by `answer_key`.
    pub(crate) question_answers: std::collections::BTreeMap<String, TextEdit>,
    pub(crate) draft_project: Option<ProjectId>,
    pub(crate) permission_mode: PermissionMode,
    pub(crate) composer: TextEdit,
    pub(crate) search: TextEdit,
    /// The sidebar's undo notice after a settle, snooze, unpin or archive.
    pub(crate) undo: Option<crate::shelf::Undo>,
    /// rune's clock at the last poll, in seconds (virtual in headless runs).
    clock: f64,
    /// The "Custom…" snooze dialog: the thread and the typed time.
    pub(crate) snooze_custom: Option<(ThreadId, TextEdit)>,
    /// A thread being dragged in the sidebar.
    pub(crate) drag: Option<crate::sidebar::Drag>,
    /// The sidebar row under the pointer, which shows T3's pin, snooze and settle buttons.
    pub(crate) hovered_row: Option<ThreadId>,
    /// Laid-out sidebar rows in window points, by key, for drops.
    pub(crate) row_rects: std::collections::HashMap<String, [f32; 4]>,
    /// What each sidebar row shown means to a drop, in order.
    pub(crate) sidebar_hits: std::cell::RefCell<Vec<(String, crate::sidebar::Hit)>>,
    /// T3's find bar, while open.
    pub(crate) find: Option<crate::find::Find>,
    /// Matches for the find query, cached against the query and the shown items.
    find_cache: std::cell::RefCell<Option<(String, u64, crate::find::Matches)>>,
    /// The palette's add-project mode (T3's "Local folder" browse view).
    pub(crate) browse: Option<Browse>,
    pub(crate) launching: bool,
    pub(crate) error: Option<String>,
    pub(crate) rollback_confirm: Option<TurnId>,
    pub(crate) rollback_in_flight: Option<TurnId>,
    pub(crate) rollback_error: Option<String>,
    pub(crate) diffs: BTreeMap<String, DiffCache>,
    pub(crate) diff_panel: Option<DiffPanel>,
    pub(crate) terminal_open: bool,
    pub(crate) terminal_height: f32,
    pub(crate) terminal_screen: Option<Screen>,
    terminal_cells: Option<(u16, u16)>,
    terminal_dirty: bool,
    pub(crate) settings_open: bool,
    /// The settings sub-page shown (index into `settings_view::PAGES`).
    pub(crate) settings_page: usize,
    pub(crate) provider_status: BTreeMap<ProviderKind, ochre_engine::ProviderStatus>,
    pub(crate) settings: Settings,
    pub(crate) settings_edits: SettingsEdits,
    pub(crate) settings_error: Option<String>,
    pub(crate) provider_select_open: bool,
    pub(crate) permission_select_open: bool,
    pub(crate) reveal_webhook_token: bool,
    pub(crate) endpoint: Option<EndpointInfo>,
    pub(crate) reveal_endpoint_token: bool,
    pub(crate) archived: Vec<ThreadSummary>,
    pub(crate) draft_provider: ProviderKind,
    /// The next new thread works in its own git worktree (T3's "New worktree").
    pub(crate) draft_worktree: bool,
    /// The new worktree's base picked in the branch picker; T3's default base when `None`.
    pub(crate) draft_base: Option<String>,
    /// T3's "Start from remote" for the new worktree.
    pub(crate) draft_start_from_origin: bool,
    /// An existing worktree the draft works in ("Current worktree", "Previous worktree", or a
    /// picked ref's worktree).
    pub(crate) draft_worktree_path: Option<String>,
    /// The refs of the open draft's project or thread (branch toolbar).
    pub(crate) refs: Option<crate::branches::Refs>,
    pub(crate) branch_picker: Option<crate::branches::BranchPicker>,
    pub(crate) workspace_menu_open: bool,
    /// A branch switch or create is running.
    pub(crate) branch_busy: bool,
    /// The result line of the last "Import from T3 Code".
    pub(crate) import_status: Option<String>,
    pub(crate) picker_model: TextEdit,
    /// The picker's per-model options (catalog ids, e.g. `effort` = `high`).
    pub(crate) picker_options: BTreeMap<String, String>,
    pub(crate) picker_open: bool,
    pub(crate) picker_query: TextEdit,
    /// The provider tab the picker shows; `None` follows the thread's or draft's provider.
    pub(crate) picker_tab: Option<ProviderKind>,
    /// "Show more": older models are listed too.
    pub(crate) picker_more: bool,
    pub(crate) permissions_open: bool,
    pub(crate) header_menu_open: bool,
    pub(crate) rename: Option<ThreadId>,
    pub(crate) rename_edit: TextEdit,
    pub(crate) delete_confirm: Option<ThreadId>,
    pub(crate) palette_open: bool,
    pub(crate) palette_query: TextEdit,
    pub(crate) palette_active: usize,
    /// Sub-views opened from the palette, innermost last; empty is the root.
    pub(crate) palette_view: Vec<crate::palette::View>,
    pub(crate) palette_error: Option<String>,
}

impl AppState {
    pub(crate) fn new(ochre: Ochre, rt: Handle) -> Self {
        let (sender, receiver) = channel();
        let projects = ochre.list_projects();
        let threads = ochre.list_threads(None, false);
        let archived = archived_threads(&ochre);
        let selected = threads.first().map(|summary| summary.thread.id.clone());
        let thread = selected.as_ref().and_then(|id| ochre.read_thread(id));
        let settings = ochre.settings();
        let permission_mode = settings.default_permission_mode;
        let draft_provider = settings.default_provider;
        let mut picker_model = TextEdit::default();
        picker_model.replace_text(settings.default_model.as_deref().unwrap_or(""));
        let memory = crate::composer_memory::ComposerMemory::open(&ochre.config().home);
        let mut state = Self {
            command_active: 0,
            command_dismissed: None,
            fresh_armed: BTreeSet::new(),
            keep_history: BTreeSet::new(),
            skill_descriptions: None,
            pending: Vec::new(),
            thumbs: Default::default(),
            lightbox: None,
            drop_hover: false,
            memory,
            history: None,
            stash_open: false,
            back: Vec::new(),
            forward: Vec::new(),
            sidebar_hidden: false,
            surfaces_open: false,
            project_scope: None,
            ochre,
            rt,
            sender,
            inbox: Some(receiver),
            wake: Arc::new(|| {}),
            projects,
            threads,
            selected,
            thread,
            streaming: BTreeMap::new(),
            expanded: BTreeSet::from(["sidebar-working".to_owned()]),
            question_answers: std::collections::BTreeMap::new(),
            draft_project: None,
            permission_mode,
            composer: TextEdit::default(),
            search: TextEdit::default(),
            find: None,
            undo: None,
            clock: 0.0,
            snooze_custom: None,
            drag: None,
            hovered_row: None,
            row_rects: std::collections::HashMap::new(),
            sidebar_hits: std::cell::RefCell::new(Vec::new()),
            find_cache: std::cell::RefCell::new(None),
            browse: None,
            launching: false,
            error: None,
            rollback_confirm: None,
            rollback_in_flight: None,
            rollback_error: None,
            diffs: BTreeMap::new(),
            diff_panel: None,
            terminal_open: false,
            terminal_height: 260.0,
            terminal_screen: None,
            terminal_cells: None,
            terminal_dirty: false,
            settings_open: false,
            settings_page: 0,
            provider_status: BTreeMap::new(),
            settings_edits: SettingsEdits {
                model: seeded_edit(settings.default_model.as_deref()),
                worktrees: seeded_edit(
                    settings
                        .worktrees_dir
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .as_deref(),
                ),
                providers: provider_edits(&settings),
                webhook_url: seeded_edit(settings.webhook.as_ref().map(|hook| hook.url.as_str())),
                webhook_token: seeded_edit(
                    settings
                        .webhook
                        .as_ref()
                        .and_then(|hook| hook.token.as_deref()),
                ),
            },
            settings,
            settings_error: None,
            provider_select_open: false,
            permission_select_open: false,
            reveal_webhook_token: false,
            endpoint: None,
            reveal_endpoint_token: false,
            archived,
            draft_provider,
            draft_worktree: false,
            draft_base: None,
            draft_start_from_origin: false,
            draft_worktree_path: None,
            refs: None,
            branch_picker: None,
            workspace_menu_open: false,
            branch_busy: false,
            import_status: None,
            picker_model,
            picker_options: BTreeMap::new(),
            picker_open: false,
            picker_query: TextEdit::default(),
            picker_tab: None,
            picker_more: false,
            permissions_open: false,
            header_menu_open: false,
            rename: None,
            rename_edit: TextEdit::default(),
            delete_confirm: None,
            palette_open: false,
            palette_query: TextEdit::default(),
            palette_active: 0,
            palette_view: Vec::new(),
            palette_error: None,
        };
        state.refresh_endpoint();
        if let Some(model) = state
            .thread
            .as_ref()
            .and_then(|thread| thread.summary.thread.model.as_deref())
        {
            state.picker_model.replace_text(model);
        }
        if let Some(thread) = &state.thread {
            state.picker_options = thread.summary.thread.model_options.clone();
        }
        state.load_draft();
        state.sync_diffs();
        state
    }

    pub(crate) fn setup(&mut self, wake: Waker) {
        self.wake = wake.clone();
        let mut updates = self.ochre.subscribe();
        let sender = self.sender.clone();
        let _subscription = self.rt.spawn(async move {
            loop {
                let message = match updates.recv().await {
                    Ok(update) => Incoming::Update(update),
                    Err(RecvError::Lagged(_)) => Incoming::Resync,
                    Err(RecvError::Closed) => break,
                };
                if sender.send(message).is_err() {
                    break;
                }
                wake();
            }
        });
    }

    pub(crate) fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.clock = clock;
        let mut changed = false;
        if self.undo.as_ref().is_some_and(|u| clock >= u.due) {
            self.undo = None;
            changed = true;
        }
        if let Some(undo) = &self.undo {
            tx.wake_at(undo.due);
        }
        let now = now_millis();
        // Wake when the next snooze comes due, so its row moves back on its own.
        let next_wake = self
            .threads
            .iter()
            .filter_map(|s| s.thread.shelf.snooze.as_ref()?.until)
            .filter(|at| *at > now)
            .min();
        if let Some(at) = next_wake {
            tx.wake_after(std::time::Duration::from_millis((at - now) as u64 + 50));
        }
        let Some(inbox) = self.inbox.take() else {
            return changed;
        };
        let mut refresh = false;
        while let Ok(message) = inbox.try_recv() {
            match message {
                Incoming::Update(Update::Committed(events)) => {
                    changed = true;
                    refresh = true;
                    for event in events.iter() {
                        if let Event::TurnsRemoved {
                            thread_id,
                            turn_ids,
                        } = event
                        {
                            self.invalidate_turn_diffs(thread_id, turn_ids);
                        }
                    }
                }
                Incoming::Resync => {
                    changed = true;
                    refresh = true;
                }
                Incoming::Update(Update::TextDelta {
                    thread_id,
                    turn_id: _,
                    item_id,
                    text,
                }) => {
                    changed = true;
                    let entry = self
                        .streaming
                        .entry(item_id)
                        .or_insert_with(|| StreamingText {
                            thread_id,
                            text: String::new(),
                        });
                    entry.text.push_str(&text);
                }
                Incoming::Update(Update::Catalog) => changed = true,
                Incoming::Update(Update::Terminal { thread_id }) => {
                    if self.terminal_open && self.selected.as_ref() == Some(&thread_id) {
                        self.terminal_dirty = true;
                    }
                }
                Incoming::ProjectCreated(result) => {
                    changed = true;
                    match result {
                        Ok(project_id) => {
                            self.browse = None;
                            self.palette_open = false;
                            self.palette_view.clear();
                            self.error = None;
                            self.projects = self.ochre.list_projects();
                            self.new_thread(project_id);
                            refresh = true;
                        }
                        Err(error) => match self.browse.as_mut() {
                            Some(browse) => {
                                browse.adding = false;
                                browse.error = Some(error);
                            }
                            None if self.palette_open => self.palette_error = Some(error),
                            None => self.error = Some(error),
                        },
                    }
                }
                Incoming::Attached(result) => {
                    changed = true;
                    match result {
                        Ok(mut files) => self.pending.append(&mut files),
                        Err(error) => self.error = Some(error),
                    }
                }
                Incoming::ProviderStatus(status) => {
                    changed = true;
                    self.provider_status.insert(status.provider, status);
                }
                Incoming::ImportFinished(line) => {
                    changed = true;
                    self.import_status = Some(line);
                }
                Incoming::ThreadLaunched { result, prompt } => {
                    changed = true;
                    self.launching = false;
                    match result {
                        Ok(thread_id) => {
                            self.selected = Some(thread_id);
                            self.draft_project = None;
                            self.error = None;
                            refresh = true;
                        }
                        Err(error) => {
                            if self.composer.text.is_empty() {
                                self.composer.replace_text(prompt);
                            }
                            self.error = Some(error);
                        }
                    }
                }
                Incoming::RollbackFinished { turn_id, result } => {
                    changed = true;
                    self.rollback_in_flight = None;
                    match result {
                        Ok(()) => {
                            self.rollback_confirm = None;
                            self.rollback_error = None;
                        }
                        Err(error) => {
                            self.rollback_confirm = Some(turn_id);
                            self.rollback_error = Some(error);
                        }
                    }
                }
                Incoming::DiffLoaded {
                    scope,
                    signature,
                    result,
                } => {
                    let key = scope.key();
                    if self
                        .diffs
                        .get(&key)
                        .is_some_and(|cache| cache.signature == signature)
                    {
                        changed = true;
                        let load = match result {
                            Ok(files) => DiffLoad::Loaded(Arc::new(files)),
                            Err(error) => DiffLoad::Failed(error),
                        };
                        self.diffs.insert(
                            key,
                            DiffCache {
                                signature: signature.clone(),
                                load,
                            },
                        );
                        if self
                            .diff_panel
                            .as_ref()
                            .is_some_and(|panel| panel.scope == scope)
                        {
                            self.rebuild_panel_diff(tx);
                        }
                    }
                }
                Incoming::Failed(error) => {
                    changed = true;
                    self.error = Some(error);
                }
                Incoming::RefsLoaded { scope, result } => {
                    changed = true;
                    self.refs_loaded(scope, result);
                }
                Incoming::BranchSwitched { result, create } => {
                    changed = true;
                    self.branch_switched(result, create);
                }
            }
        }
        self.inbox = Some(inbox);
        if refresh {
            self.refresh();
        }
        if self.terminal_dirty {
            self.terminal_dirty = false;
            self.refresh_terminal_snapshot();
            changed = true;
        }
        changed
    }

    fn refresh(&mut self) {
        self.projects = self.ochre.list_projects();
        self.threads = self.ochre.list_threads(None, false);
        self.archived = archived_threads(&self.ochre);
        self.thread = self
            .selected
            .as_ref()
            .and_then(|id| self.ochre.read_thread(id));
        if self.selected.is_some() && self.thread.is_none() {
            self.selected = None;
            self.terminal_screen = None;
        }
        if let Some(thread) = &self.thread {
            self.streaming.retain(|item_id, stream| {
                stream.thread_id != thread.summary.thread.id
                    || !thread.items.iter().any(|item| &item.id == item_id)
            });
        }
        self.sync_diffs();
        self.sync_refs(false);
    }

    fn invalidate_turn_diffs(&mut self, thread_id: &ThreadId, turn_ids: &[TurnId]) {
        for turn_id in turn_ids {
            let scope = DiffScope {
                thread_id: thread_id.clone(),
                turn_id: Some(turn_id.clone()),
            };
            self.diffs.remove(&scope.key());
        }
        if self.diff_panel.as_ref().is_some_and(|panel| {
            panel.scope.thread_id == *thread_id
                && panel
                    .scope
                    .turn_id
                    .as_ref()
                    .is_some_and(|turn_id| turn_ids.contains(turn_id))
        }) {
            self.diff_panel = None;
        }
    }

    pub(crate) fn location(&self) -> Option<Location> {
        match (&self.selected, &self.draft_project) {
            (Some(thread), _) => Some(Location::Thread(thread.clone())),
            (None, Some(project)) => Some(Location::Draft(project.clone())),
            (None, None) => None,
        }
    }

    /// Records the current location before a user-driven move to `next`.
    fn remember(&mut self, next: &Location) {
        if let Some(here) = self.location().filter(|here| here != next) {
            self.back.push(here);
            self.forward.clear();
        }
    }

    fn show(&mut self, location: Location, tx: &mut Tx) {
        match location {
            Location::Thread(id) => self.show_thread(id, tx),
            Location::Draft(project) => self.show_draft(project),
        }
    }

    fn exists(&self, location: &Location) -> bool {
        match location {
            Location::Thread(id) => self.ochre.read_thread(id).is_some(),
            Location::Draft(project) => self.projects.iter().any(|p| &p.id == project),
        }
    }

    /// Steps through history, skipping entries whose thread or project was deleted since.
    pub(crate) fn go_back(&mut self, tx: &mut Tx) {
        while let Some(target) = self.back.pop() {
            if self.exists(&target) {
                if let Some(here) = self.location() {
                    self.forward.push(here);
                }
                self.show(target, tx);
                return;
            }
        }
    }

    pub(crate) fn go_forward(&mut self, tx: &mut Tx) {
        while let Some(target) = self.forward.pop() {
            if self.exists(&target) {
                if let Some(here) = self.location() {
                    self.back.push(here);
                }
                self.show(target, tx);
                return;
            }
        }
    }

    fn shelf_of(&self, thread_id: &ThreadId) -> Option<ochre_core::Shelf> {
        self.threads
            .iter()
            .chain(self.archived.iter())
            .find(|s| &s.thread.id == thread_id)
            .map(|s| s.thread.shelf.clone())
    }

    /// Adds a thread to the undo notice, or starts a new one for a different action.
    fn note_undo(
        &mut self,
        kind: crate::shelf::UndoKind,
        thread_id: ThreadId,
        before: ochre_core::Shelf,
    ) {
        let due = self.clock + crate::shelf::UNDO_SECONDS;
        match &mut self.undo {
            Some(undo) if undo.kind == kind => {
                undo.threads.retain(|(id, _)| id != &thread_id);
                undo.threads.push((thread_id, before));
                undo.due = due;
                undo.fresh = true;
            }
            _ => {
                self.undo = Some(crate::shelf::Undo {
                    kind,
                    threads: vec![(thread_id, before)],
                    due,
                    fresh: true,
                })
            }
        }
    }

    /// T3's pin, settle, snooze and wake. Settling, snoozing and unpinning offer undo.
    pub(crate) fn shelve(&mut self, thread_id: ThreadId, action: ochre_engine::ShelfAction) {
        use crate::shelf::UndoKind;
        use ochre_engine::ShelfAction;
        let Some(before) = self.shelf_of(&thread_id) else {
            return;
        };
        let kind = match action {
            ShelfAction::Settle => Some(UndoKind::Settled),
            ShelfAction::Snooze(_) => Some(UndoKind::Snoozed),
            ShelfAction::Unpin => Some(UndoKind::Unpinned),
            _ => None,
        };
        if let Some(kind) = kind {
            self.note_undo(kind, thread_id.clone(), before);
        }
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .shelve(&thread_id, action)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
    }

    /// Ctrl+Z on the notice: put every thread it names back as it was.
    pub(crate) fn undo_last(&mut self) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            for (thread_id, shelf) in undo.threads {
                if undo.kind == crate::shelf::UndoKind::Archived {
                    ochre
                        .set_archived(&thread_id, false)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                ochre
                    .set_shelf(&thread_id, shelf)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        });
    }

    /// The pinned threads the sidebar shows, in order.
    fn pinned_shown(&self) -> Vec<ThreadId> {
        let now = now_millis();
        let mut pinned: Vec<&ThreadSummary> = self
            .threads
            .iter()
            .filter(|s| crate::shelf::place(s, now) == crate::shelf::Place::Pinned)
            .collect();
        pinned.sort_by_key(|s| s.thread.shelf.pin);
        pinned.into_iter().map(|s| s.thread.id.clone()).collect()
    }

    /// Pins `order` in that order; `moved` also wakes and un-settles (it was dragged in).
    fn set_pin_order(&mut self, order: Vec<ThreadId>, moved: Option<&ThreadId>) {
        let changes: Vec<(ThreadId, ochre_core::Shelf)> = order
            .iter()
            .enumerate()
            .filter_map(|(i, id)| {
                let current = self.shelf_of(id)?;
                let base = if Some(id) == moved {
                    current.woken()
                } else {
                    current.clone()
                };
                let shelf = base.pinned(i as i64 * 1024);
                (shelf != current).then(|| (id.clone(), shelf))
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            for (thread_id, shelf) in changes {
                ochre
                    .set_shelf(&thread_id, shelf)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        });
    }

    /// T3's sidebar drop: pin at a place, back to Active (unpin, un-settle, wake), or settle.
    pub(crate) fn drop_thread(
        &mut self,
        thread_id: ThreadId,
        target: Option<crate::sidebar::Drop>,
    ) {
        use crate::shelf::{Place, UndoKind};
        use crate::sidebar::Drop;
        let now = now_millis();
        let Some(summary) = self.threads.iter().find(|s| s.thread.id == thread_id) else {
            return;
        };
        let from = crate::shelf::place(summary, now);
        let before = summary.thread.shelf.clone();
        match target {
            Some(Drop::Pinned(index)) => {
                let mut order = self.pinned_shown();
                let mut index = index.min(order.len());
                if let Some(old) = order.iter().position(|id| id == &thread_id) {
                    order.remove(old);
                    if old < index {
                        index -= 1;
                    }
                }
                order.insert(index, thread_id.clone());
                self.set_pin_order(order, Some(&thread_id));
            }
            Some(Drop::Active) if from != Place::Active => {
                let mut shelf = before.woken().unpinned();
                if from == Place::Settled {
                    shelf = shelf.unsettled(now);
                }
                if before.pin.is_some() {
                    self.note_undo(UndoKind::Unpinned, thread_id.clone(), before);
                }
                let ochre = self.ochre.clone();
                self.spawn_unit(async move {
                    ochre
                        .set_shelf(&thread_id, shelf)
                        .await
                        .map_err(|e| e.to_string())
                });
            }
            Some(Drop::Settled) if from != Place::Settled => {
                self.shelve(thread_id, ochre_engine::ShelfAction::Settle);
            }
            _ => {}
        }
    }

    pub(crate) fn snooze_custom_commit(&mut self) {
        let Some((thread_id, edit)) = self.snooze_custom.take() else {
            return;
        };
        match crate::shelf::parse_custom(&edit.text, now_millis()) {
            Some(until) => self.shelve(thread_id, ochre_engine::ShelfAction::Snooze(Some(until))),
            None => self.snooze_custom = Some((thread_id, edit)),
        }
    }

    pub(crate) fn select_thread(&mut self, thread_id: ThreadId, tx: &mut Tx) {
        // Opening a thread that woke from a snooze dismisses its "Woke".
        if let Some(summary) = self.threads.iter().find(|s| s.thread.id == thread_id)
            && crate::shelf::woke(summary, now_millis())
        {
            self.shelve(thread_id.clone(), ochre_engine::ShelfAction::Wake);
        }
        self.remember(&Location::Thread(thread_id.clone()));
        self.show_thread(thread_id, tx);
    }

    fn show_thread(&mut self, thread_id: ThreadId, tx: &mut Tx) {
        self.find = None;
        // Picking a thread navigates to it, as in T3, even from the settings page.
        self.settings_open = false;
        self.selected = Some(thread_id);
        self.load_draft();
        self.draft_project = None;
        self.thread = self
            .selected
            .as_ref()
            .and_then(|id| self.ochre.read_thread(id));
        self.diff_panel = None;
        self.terminal_cells = None;
        self.error = None;
        self.rollback_confirm = None;
        self.rollback_error = None;
        self.rename = None;
        self.branch_picker = None;
        self.workspace_menu_open = false;
        self.sync_diffs();
        self.sync_refs(false);
        if let Some(model) = self
            .thread
            .as_ref()
            .and_then(|thread| thread.summary.thread.model.as_deref())
        {
            self.picker_model.replace_text(model);
        }
        if let Some(thread) = &self.thread {
            self.picker_model
                .replace_text(thread.summary.thread.model.as_deref().unwrap_or(""));
            self.picker_options = thread.summary.thread.model_options.clone();
        }
        if self.terminal_open {
            self.open_selected_terminal();
        }
        tx.scroll_to_bottom_instant("timeline");
    }

    pub(crate) fn new_thread(&mut self, project_id: ProjectId) {
        self.remember(&Location::Draft(project_id.clone()));
        self.show_draft(project_id);
    }

    fn show_draft(&mut self, project_id: ProjectId) {
        self.settings_open = false;
        self.selected = None;
        self.thread = None;
        self.draft_project = Some(project_id.clone());
        self.load_draft();
        self.draft_project = Some(project_id);
        self.draft_base = None;
        self.draft_start_from_origin = false;
        self.draft_worktree_path = None;
        self.branch_picker = None;
        self.workspace_menu_open = false;
        self.sync_refs(false);
        self.diff_panel = None;
        self.terminal_screen = None;
        self.error = None;
        self.rollback_confirm = None;
        self.rollback_error = None;
        self.rename = None;
        // A fresh draft starts from the saved defaults, as T3's composer does.
        self.draft_provider = self.settings.default_provider;
        self.permission_mode = self.settings.default_permission_mode;
        self.picker_model
            .replace_text(self.settings.default_model.as_deref().unwrap_or(""));
        self.picker_options.clear();
    }

    /// Where a new thread goes when nothing is drafted: the current thread's project, else the
    /// first one.
    pub(crate) fn default_project(&self) -> Option<ProjectId> {
        self.draft_project
            .clone()
            .or_else(|| {
                self.thread
                    .as_ref()
                    .map(|thread| thread.summary.thread.project_id.clone())
            })
            .or_else(|| {
                self.selected.as_ref().and_then(|selected| {
                    self.threads
                        .iter()
                        .chain(self.archived.iter())
                        .find(|summary| &summary.thread.id == selected)
                        .map(|summary| summary.thread.project_id.clone())
                })
            })
            .or_else(|| self.projects.first().map(|project| project.id.clone()))
    }

    /// The sidebar's compose action: draft a thread in the most likely project.
    pub(crate) fn start_new_thread(&mut self, tx: &mut Tx) {
        if let Some(project_id) = self.default_project() {
            self.new_thread(project_id);
        } else {
            self.open_add_project(tx);
        }
    }

    /// Opens the palette on a sub-view (T3's "Add project" sources, "New thread in...").
    pub(crate) fn open_palette_view(&mut self, view: crate::palette::View, tx: &mut Tx) {
        self.palette_open = true;
        self.palette_view = vec![view];
        self.browse = None;
        self.palette_error = None;
        self.palette_query.replace_text("");
        self.palette_active = 0;
        tx.focus_when_shown("palette-input", true);
    }

    pub(crate) fn open_add_project(&mut self, tx: &mut Tx) {
        self.open_palette_view(crate::palette::View::Sources, tx);
    }

    pub(crate) fn open_new_thread_picker(&mut self, tx: &mut Tx) {
        if self.projects.is_empty() {
            self.open_add_project(tx);
        } else {
            self.open_palette_view(crate::palette::View::NewThreadIn, tx);
        }
    }

    /// The folder browser, starting at the home folder; `clone_url` picks a clone destination.
    fn open_browser(&mut self, clone_url: Option<String>) {
        self.palette_query.replace_text(crate::folders::START);
        self.browse = Some(Browse {
            clone_url,
            ..Browse::default()
        });
        self.refresh_browse();
    }

    /// Re-lists the browsed folder when the typed path moves to another one.
    pub(crate) fn refresh_browse(&mut self) {
        let Some(browse) = self.browse.as_mut() else {
            return;
        };
        browse.active = None;
        browse.error = None;
        let (dir, _) = crate::folders::split(&self.palette_query.text);
        let path = crate::folders::expand(&dir);
        if path == browse.listed {
            return;
        }
        browse.listed = path.clone();
        match path.map(|p| crate::folders::list(&p)) {
            Some(Ok(names)) => {
                browse.names = names;
                browse.list_error = None;
            }
            Some(Err(error)) => {
                browse.names.clear();
                browse.list_error = Some(error.to_string());
            }
            None => {
                browse.names.clear();
                browse.list_error = None;
            }
        }
    }

    pub(crate) fn browse_set_query(&mut self, query: String) {
        self.palette_query.replace_text(&query);
        self.refresh_browse();
    }

    pub(crate) fn browse_move(&mut self, down: bool, tx: &mut Tx) {
        let count = crate::palette::browse_rows(self).len();
        let Some(browse) = self.browse.as_mut() else {
            return;
        };
        if count == 0 {
            return;
        }
        browse.active = Some(match (browse.active, down) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(i), true) => (i + 1).min(count - 1),
            (Some(i), false) => i.saturating_sub(1),
        });
        if let Some(i) = browse.active {
            tx.scroll_into_view(format!("palette-row-{i}"));
        }
    }

    /// Enter: into the highlighted folder, else add the typed path. With `add_highlighted`
    /// (Ctrl+Enter) the highlighted folder itself is added.
    pub(crate) fn browse_submit(&mut self, add_highlighted: bool) {
        let rows = crate::palette::browse_rows(self);
        let active = self.browse.as_ref().and_then(|b| b.active);
        match active.and_then(|i| rows.into_iter().nth(i)) {
            Some(row) if add_highlighted && !row.up => {
                if let Some(path) = crate::folders::target(&row.query) {
                    self.submit_folder(path);
                }
            }
            Some(row) => self.browse_set_query(row.query),
            None => match crate::folders::target(&self.palette_query.text) {
                Some(path) => self.submit_folder(path),
                None => {
                    if let Some(browse) = self.browse.as_mut() {
                        browse.error = Some("Enter a full path, such as ~/projects/my-app.".into());
                    }
                }
            },
        }
    }

    pub(crate) fn browse_tab(&mut self) {
        let names = self
            .browse
            .as_ref()
            .map(|b| b.names.clone())
            .unwrap_or_default();
        if let Some(query) = crate::folders::tab_complete(&self.palette_query.text, &names) {
            self.browse_set_query(query);
        }
    }

    /// The browser's answer: add the folder, or clone into it when picking a clone destination.
    pub(crate) fn submit_folder(&mut self, path: PathBuf) {
        match self.browse.as_ref().and_then(|b| b.clone_url.clone()) {
            Some(url) => self.clone_into(url, path),
            None => self.add_project_at(path),
        }
    }

    fn clone_into(&mut self, url: String, parent: PathBuf) {
        if let Some(browse) = self.browse.as_mut() {
            if browse.adding {
                return;
            }
            browse.adding = true;
            browse.error = None;
        }
        let parent = parent.to_string_lossy().into_owned();
        self.spawn_project(async move |ochre: Ochre| ochre.clone_project(&url, &parent).await);
    }

    fn create_named_project(&mut self, name: String) {
        self.palette_error = None;
        self.spawn_project(async move |ochre: Ochre| ochre.new_project(&name).await);
    }

    /// Runs a project-creating call off the UI thread; the result arrives as `ProjectCreated`.
    fn spawn_project<F>(&mut self, make: impl FnOnce(Ochre) -> F + Send + 'static)
    where
        F: Future<Output = Result<ProjectId, ochre_engine::OchreError>> + Send,
    {
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _operation = self.rt.spawn(async move {
            let result = make(ochre).await.map_err(|error| error.to_string());
            if sender.send(Incoming::ProjectCreated(result)).is_ok() {
                wake();
            }
        });
    }

    /// Adds `root` as a project, creating the folder first when it does not exist yet (T3's
    /// "Create & Add").
    pub(crate) fn add_project_at(&mut self, root: PathBuf) {
        if let Some(browse) = self.browse.as_mut() {
            if browse.adding {
                return;
            }
            browse.adding = true;
            browse.error = None;
        }
        let name = root
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or_default()
            .to_owned();
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        self.error = None;
        let _operation = self.rt.spawn(async move {
            let result = async {
                if !root.exists() {
                    std::fs::create_dir_all(&root)
                        .map_err(|e| format!("Could not create {}: {e}", root.display()))?;
                }
                ochre
                    .create_project(&name, &root.to_string_lossy())
                    .await
                    .map_err(|error| error.to_string())
            }
            .await;
            if sender.send(Incoming::ProjectCreated(result)).is_ok() {
                wake();
            }
        });
    }

    pub(crate) fn toggle_expanded(&mut self, key: String) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
    }

    pub(crate) fn send_composer(&mut self) {
        self.send_composer_as(false);
    }

    /// Where the composer's draft belongs: the open thread, or the new-thread draft's project.
    fn draft_key(&self) -> Option<String> {
        match (&self.selected, &self.draft_project) {
            (Some(thread), _) => Some(thread.to_string()),
            (None, Some(project)) => Some(format!("draft:{project}")),
            _ => None,
        }
    }

    /// Shows the draft kept for the current location (T3 keeps one per thread).
    fn load_draft(&mut self) {
        let text = self
            .draft_key()
            .map(|key| self.memory.draft(&key))
            .unwrap_or_default();
        self.composer.replace_text(text);
        self.history = None;
        self.stash_open = false;
    }

    /// Called on every composer edit: keeps the draft, and typing leaves history browsing.
    pub(crate) fn composer_changed(&mut self) {
        // T3 closes the stash list on any prompt change.
        self.stash_open = false;
        self.command_active = 0;
        if crate::commands::trigger(&self.composer.text, self.composer.focus).is_some() {
            self.load_skill_descriptions();
        } else {
            self.command_dismissed = None;
        }
        if let Some(key) = self.draft_key() {
            let text = self.composer.text.clone();
            self.memory.set_draft(&key, &text);
        }
        if self
            .history
            .as_ref()
            .is_some_and(|(_, recalled)| *recalled != self.composer.text)
        {
            self.history = None;
        }
    }

    /// ↑/↓ through this thread's prompts (T3: from an empty composer, caret on the edge line).
    pub(crate) fn history_key(&mut self, up: bool) -> bool {
        let Some(thread) = &self.thread else {
            return false;
        };
        let text = &self.composer.text;
        let browsing = self.history.as_ref().is_some_and(|(_, r)| r == text);
        if !(text.is_empty() || browsing)
            || !crate::composer_memory::caret_on_edge(text, self.composer.focus, up)
        {
            return false;
        }
        let entries = crate::composer_memory::history(
            thread
                .items
                .iter()
                .filter(|i| {
                    !thread
                        .turns
                        .iter()
                        .any(|t| t.id == i.turn_id && (t.continuation || t.waiting))
                })
                .filter_map(|i| match &i.kind {
                    ochre_core::ItemKind::UserMessage { text } => Some(text.clone()),
                    _ => None,
                }),
        );
        let position = self.history.as_ref().map(|(p, _)| *p);
        let Some((next, recalled)) = crate::composer_memory::step(&entries, position, up) else {
            return false;
        };
        self.composer.replace_text(&recalled);
        self.history = next.map(|p| (p, recalled));
        true
    }

    /// The command menu for what is being typed: the token's range and its rows.
    pub(crate) fn command_menu(
        &self,
    ) -> Option<(std::ops::Range<usize>, Vec<crate::commands::Entry>)> {
        let text = &self.composer.text;
        let (range, token) = crate::commands::trigger(text, self.composer.focus)?;
        if self.command_dismissed.as_deref() == Some(token.as_str()) {
            return None;
        }
        let catalog = self.ochre.catalog().unwrap_or_default();
        let descriptions = self.skill_descriptions.as_ref().map(|(_, d)| d);
        let skills: Vec<(String, String)> = catalog
            .skills
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| {
                let short = s.rsplit(':').next().unwrap_or(s);
                let d = descriptions
                    .and_then(|d| d.get(s).or_else(|| d.get(short)))
                    .cloned()
                    .unwrap_or_default();
                (s.clone(), d)
            })
            .collect();
        let at_start = text[..range.start].trim().is_empty();
        let alone = text[range.end..].trim().is_empty() && at_start && self.pending.is_empty();
        let has_messages = self.thread.as_ref().is_some_and(|t| !t.items.is_empty());
        let entries = crate::commands::entries(
            &token,
            at_start,
            alone,
            has_messages,
            &catalog.commands,
            &skills,
        );
        Some((range, entries))
    }

    /// Loads skill descriptions for the open project once a menu token appears.
    fn load_skill_descriptions(&mut self) {
        let root = self
            .thread
            .as_ref()
            .map(|t| t.summary.thread.project_id.clone())
            .or_else(|| self.draft_project.clone())
            .and_then(|id| self.projects.iter().find(|p| p.id == id))
            .map(|p| p.root.clone());
        let Some(root) = root else {
            return;
        };
        if self
            .skill_descriptions
            .as_ref()
            .is_some_and(|(r, _)| *r == root)
        {
            return;
        }
        let descriptions = crate::commands::skill_descriptions(std::path::Path::new(&root));
        self.skill_descriptions = Some((root, descriptions));
    }

    pub(crate) fn pick_command(&mut self, pick: crate::commands::Pick, tx: &mut Tx) {
        let Some((range, _)) = self.command_menu() else {
            return;
        };
        let mut text = self.composer.text.clone();
        let insert = match &pick {
            crate::commands::Pick::Insert(s) => s.clone(),
            _ => String::new(),
        };
        text.replace_range(range, &insert);
        self.composer.replace_text(text);
        self.composer_changed();
        self.command_active = 0;
        match pick {
            crate::commands::Pick::Model => self.toggle_picker(),
            crate::commands::Pick::Clear => self.arm_fresh(),
            crate::commands::Pick::Insert(_) => {}
        }
        tx.focus("composer", false);
    }

    /// Up/Down/Enter/Tab/Esc while the command menu is open.
    pub(crate) fn command_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some((_, list)) = self.command_menu() else {
            return false;
        };
        match event.key {
            RuneKey::Up => {
                self.command_active = self.command_active.saturating_sub(1);
                true
            }
            RuneKey::Down => {
                self.command_active = (self.command_active + 1).min(list.len().saturating_sub(1));
                true
            }
            RuneKey::Enter | RuneKey::Tab if !list.is_empty() => {
                let pick = list[self.command_active.min(list.len() - 1)].pick.clone();
                self.pick_command(pick, tx);
                true
            }
            RuneKey::Escape => {
                self.command_dismissed =
                    crate::commands::trigger(&self.composer.text, self.composer.focus)
                        .map(|(_, token)| token);
                true
            }
            _ => false,
        }
    }

    /// T3's `/clear`: arms the open thread; its next message starts a fresh session.
    pub(crate) fn arm_fresh(&mut self) {
        if let Some(thread_id) = self.selected.clone() {
            self.fresh_armed.insert(thread_id);
        }
    }

    /// T3's idle compaction offer ("When you return"): a big context left idle past the
    /// prompt cache's life. Returns the context size.
    pub(crate) fn idle_compaction(&self) -> Option<u64> {
        let thread = self.thread.as_ref()?;
        let t = &thread.summary.thread;
        let context = t.context.as_ref()?;
        let idle = now_ms() - context.at >= 70 * 60_000;
        (t.provider == ProviderKind::ClaudeCode
            && !self.is_running()
            && context.used >= 200_000
            && idle)
            .then_some(context.used)
    }

    /// Whether the next send compacts first (the offer, unless turned to "Keep").
    pub(crate) fn compacts_first(&self) -> bool {
        self.idle_compaction().is_some()
            && self
                .selected
                .as_ref()
                .is_some_and(|t| !self.keep_history.contains(t))
    }

    pub(crate) fn toggle_keep_history(&mut self) {
        if let Some(thread_id) = self.selected.clone()
            && !self.keep_history.remove(&thread_id)
        {
            self.keep_history.insert(thread_id);
        }
    }

    /// T3's Ctrl+S: stash what's typed; with nothing typed, restore a lone entry or open the list.
    pub(crate) fn stash_key(&mut self) {
        let text = self.composer.text.trim().to_owned();
        if !text.is_empty() {
            if self.memory.stash(&text, now_ms()) {
                self.composer.replace_text("");
                self.composer_changed();
                self.stash_open = false;
            } else {
                self.error = Some("Stash is full".into());
            }
        } else if self.memory.stash.len() == 1 {
            let id = self.memory.stash[0].id.clone();
            self.restore_stashed(&id);
        } else {
            self.stash_open = !self.stash_open;
        }
    }

    pub(crate) fn restore_stashed(&mut self, id: &str) {
        if let Some(entry) = self.memory.take_stashed(id) {
            let text = crate::composer_memory::restored(&self.composer.text, &entry.prompt);
            self.composer.replace_text(text);
            self.composer_changed();
        }
        self.stash_open = false;
    }

    pub(crate) fn delete_stashed(&mut self, id: &str) {
        self.memory.take_stashed(id);
        if self.memory.stash.is_empty() {
            self.stash_open = false;
        }
    }

    /// Whether a send while the turn runs steers (else queues); `opposite` is Ctrl+Enter.
    pub(crate) fn steers(&self, opposite: bool) -> bool {
        let steer = self.settings.follow_up == ochre_engine::settings::FollowUp::Steer;
        let capable = self
            .thread
            .as_ref()
            .is_some_and(|t| ochre_engine::provider::capabilities(t.summary.thread.provider).steer);
        capable && (steer != opposite)
    }

    /// Saves files from disk as attachments (picker, drop, pasted files).
    pub(crate) fn attach_paths(&mut self, paths: Vec<PathBuf>) {
        let ochre = self.ochre.clone();
        self.save_attachments(move || {
            paths
                .into_iter()
                .filter(|p| p.is_file())
                .map(|path| {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if size == 0 {
                        return Err(format!("'{name}' is empty or could not be read."));
                    }
                    if size > crate::attachments::MAX_FILE_BYTES {
                        return Err(format!("'{name}' is too large to attach."));
                    }
                    let bytes = std::fs::read(&path)
                        .map_err(|_| format!("'{name}' is empty or could not be read."))?;
                    let file = ochre
                        .save_attachment(&name, &bytes)
                        .map_err(|e| e.to_string())?;
                    Ok(crate::attachments::Pending { file, name, size })
                })
                .collect()
        });
    }

    /// Saves in-memory bytes (a pasted image, a large paste) as an attachment.
    pub(crate) fn attach_bytes(&mut self, name: String, bytes: Vec<u8>) {
        let ochre = self.ochre.clone();
        self.save_attachments(move || {
            let size = bytes.len() as u64;
            let file = ochre
                .save_attachment(&name, &bytes)
                .map_err(|e| e.to_string())?;
            Ok(vec![crate::attachments::Pending { file, name, size }])
        });
    }

    fn save_attachments(
        &mut self,
        work: impl FnOnce() -> Result<Vec<crate::attachments::Pending>, String> + Send + 'static,
    ) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _save = self.rt.spawn_blocking(move || {
            if sender.send(Incoming::Attached(work())).is_ok() {
                wake();
            }
        });
    }

    /// T3's composer paste: images and copied files attach; a paste of 32 KB or more becomes
    /// `pasted-text.txt`. Anything else pastes as text.
    pub(crate) fn composer_paste(&mut self, content: &rune::ClipboardContent) -> bool {
        if let Some(image) = content.image() {
            self.attach_bytes("image.png".into(), image.png().to_vec());
            return true;
        }
        if !content.files().is_empty() {
            self.attach_paths(content.files().to_vec());
            return true;
        }
        let text = content.text();
        if text.len() >= crate::attachments::LARGE_PASTE {
            let name = crate::attachments::pasted_name(&self.pending);
            self.attach_bytes(name, text.as_bytes().to_vec());
            return true;
        }
        false
    }

    pub(crate) fn lightbox_step(&mut self, step: isize) {
        if let Some((gallery, index)) = &mut self.lightbox {
            let n = gallery.len() as isize;
            *index = ((*index as isize + step).rem_euclid(n)) as usize;
        }
    }

    pub(crate) fn send_composer_as(&mut self, opposite: bool) {
        let typed = self.composer.text.clone();
        if (typed.trim().is_empty() && self.pending.is_empty()) || self.launching {
            return;
        }
        let prompt = crate::attachments::message_with(&typed, &self.pending);
        self.pending.clear();
        self.composer.replace_text("");
        self.composer_changed();
        self.error = None;
        if let Some(thread_id) = self.selected.clone() {
            if prompt.trim() == "/clear" {
                // T3 sends nothing: the next message starts the fresh session.
                self.fresh_armed.insert(thread_id);
                return;
            }
            let ochre = self.ochre.clone();
            if self.fresh_armed.remove(&thread_id) {
                self.spawn_unit(async move {
                    ochre
                        .send_fresh(&thread_id, &prompt)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
                return;
            }
            if self.compacts_first() {
                // T3's "Compact and send": /compact first, the message queued behind it.
                self.spawn_unit(async move {
                    ochre
                        .send(&thread_id, "/compact")
                        .await
                        .map_err(|e| e.to_string())?;
                    ochre
                        .send(&thread_id, &prompt)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
                return;
            }
            let steer = self.is_running() && self.steers(opposite);
            self.spawn_unit(async move {
                if steer {
                    ochre.steer(&thread_id, &prompt).await
                } else {
                    ochre.send(&thread_id, &prompt).await.map(|_| ())
                }
                .map_err(|error| error.to_string())
            });
            return;
        }
        let Some(project_id) = self.draft_project.clone() else {
            self.composer.replace_text(prompt);
            return;
        };
        self.launching = true;
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let permission_mode = self.permission_mode;
        let provider = self.draft_provider;
        let model = self.picker_model_value();
        let options = self.picker_options.clone();
        let worktree = if self.draft_worktree {
            Some(ochre_engine::NewWorktree {
                base_ref: self.draft_base_ref(),
                branch: None,
                start_from_origin: self.draft_start_from_origin,
                path: None,
            })
        } else {
            self.draft_worktree_path
                .clone()
                .map(|path| ochre_engine::NewWorktree {
                    path: Some(path),
                    ..Default::default()
                })
        };
        let _operation = self.rt.spawn(async move {
            let result = ochre
                .launch_thread_in(
                    LaunchThread {
                        project_id,
                        title: String::new(),
                        provider,
                        model,
                        model_options: options,
                        permission_mode,
                        prompt: Some(prompt.clone()),
                    },
                    worktree,
                )
                .await
                .map(|(thread_id, _)| thread_id)
                .map_err(|error| error.to_string());
            if sender
                .send(Incoming::ThreadLaunched { result, prompt })
                .is_ok()
            {
                wake();
            }
        });
    }

    pub(crate) fn interrupt(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .interrupt(&thread_id)
                .await
                .map_err(|error| error.to_string())
        });
    }

    pub(crate) fn can_rollback(&self, turn_id: &TurnId) -> bool {
        self.rollback_in_flight.is_none()
            && !self.is_running()
            && self.thread.as_ref().is_some_and(|thread| {
                thread
                    .turns
                    .iter()
                    .any(|turn| &turn.id == turn_id && turn.checkpoint_before.is_some())
            })
    }

    pub(crate) fn request_rollback(&mut self, turn_id: TurnId) {
        if self.can_rollback(&turn_id) {
            self.rollback_confirm = Some(turn_id);
            self.rollback_error = None;
        }
    }

    pub(crate) fn cancel_rollback(&mut self) {
        if self.rollback_in_flight.is_none() {
            self.rollback_confirm = None;
            self.rollback_error = None;
        }
    }

    pub(crate) fn rollback(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let Some(turn_id) = self.rollback_confirm.clone() else {
            return;
        };
        if !self.can_rollback(&turn_id) {
            return;
        }
        self.rollback_in_flight = Some(turn_id.clone());
        self.rollback_error = None;
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _operation = self.rt.spawn(async move {
            let result = ochre
                .rollback(&thread_id, &turn_id)
                .await
                .map_err(|error| error.to_string());
            if sender
                .send(Incoming::RollbackFinished { turn_id, result })
                .is_ok()
            {
                wake();
            }
        });
    }

    /// The key of one question's draft answer.
    pub(crate) fn answer_key(request_id: &RequestId, question: &str) -> String {
        format!("{request_id}\u{1f}{question}")
    }

    pub(crate) fn answer_text(&self, request_id: &RequestId, question: &str) -> String {
        self.question_answers
            .get(&Self::answer_key(request_id, question))
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    /// Picks an option. Multi-select questions toggle the label in a ", "-separated list.
    pub(crate) fn choose_option(
        &mut self,
        request_id: &RequestId,
        question: &str,
        label: &str,
        multi: bool,
    ) {
        let edit = self
            .question_answers
            .entry(Self::answer_key(request_id, question))
            .or_default();
        let next = if multi {
            let mut picked: Vec<String> = edit
                .text
                .split(", ")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            match picked.iter().position(|p| p == label) {
                Some(i) => {
                    picked.remove(i);
                }
                None => picked.push(label.to_owned()),
            }
            picked.join(", ")
        } else {
            label.to_owned()
        };
        edit.replace_text(&next);
    }

    /// Sends every drafted answer of a questions request.
    pub(crate) fn submit_answers(&mut self, request_id: RequestId, questions: Vec<String>) {
        let answers = questions
            .iter()
            .map(|q| {
                (
                    q.clone(),
                    self.answer_text(&request_id, q).trim().to_owned(),
                )
            })
            .collect();
        self.question_answers
            .retain(|k, _| !k.starts_with(&format!("{request_id}\u{1f}")));
        self.respond(request_id, RequestDecision::Answer { answers });
    }

    pub(crate) fn respond(&mut self, request_id: RequestId, decision: RequestDecision) {
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .respond(&request_id, decision)
                .await
                .map_err(|error| error.to_string())
        });
    }

    pub(crate) fn toggle_diff_panel(&mut self, tx: &mut Tx) {
        if self.diff_panel.is_some() {
            self.diff_panel = None;
            return;
        }
        self.open_diff(None, None, tx);
    }

    pub(crate) fn open_diff(
        &mut self,
        turn_id: Option<TurnId>,
        selected_file: Option<usize>,
        tx: &mut Tx,
    ) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let scope = DiffScope { thread_id, turn_id };
        self.diff_panel = Some(DiffPanel {
            scope: scope.clone(),
            selected_file,
            view: DiffState::default(),
        });
        self.rebuild_panel_diff(tx);
        if let Some(signature) = self.signature_for_scope(&scope) {
            self.ensure_diff(scope, signature, false);
        }
    }

    pub(crate) fn close_diff_panel(&mut self) {
        self.diff_panel = None;
    }

    pub(crate) fn retry_diff(&mut self) {
        let Some(scope) = self.diff_panel.as_ref().map(|panel| panel.scope.clone()) else {
            return;
        };
        if let Some(signature) = self.signature_for_scope(&scope) {
            self.ensure_diff(scope, signature, true);
        }
    }

    pub(crate) fn select_diff_file(&mut self, file: usize, tx: &mut Tx) {
        if let Some(panel) = &mut self.diff_panel {
            panel.selected_file = Some(file);
            panel.view.scroll_to_file(file, tx);
        }
    }

    pub(crate) fn panel_files(&self) -> Option<Arc<Vec<FileDiff>>> {
        let panel = self.diff_panel.as_ref()?;
        match &self.diffs.get(&panel.scope.key())?.load {
            DiffLoad::Loaded(files) => Some(files.clone()),
            _ => None,
        }
    }

    pub(crate) fn turn_diff(&self, turn_id: &TurnId) -> Option<&DiffCache> {
        let scope = DiffScope {
            thread_id: self.selected.clone()?,
            turn_id: Some(turn_id.clone()),
        };
        self.diffs.get(&scope.key())
    }

    fn rebuild_panel_diff(&mut self, tx: &mut Tx) {
        let files = self.panel_files();
        let patches = files.as_deref().map(|files| {
            files
                .iter()
                .map(|file| file.patch.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
        if let Some(panel) = &mut self.diff_panel {
            panel.view = DiffState::new(diff::parse(patches.as_deref().unwrap_or("")));
            if let Some(file) = panel.selected_file {
                panel.view.scroll_to_file(file, tx);
            }
        }
    }

    /// The last finished turn of a thread that has checkpoints to diff.
    fn latest_diff_turn(&self, thread_id: &ThreadId) -> Option<Turn> {
        self.ochre.read(|s| {
            s.turns_of(thread_id)
                .filter(|t| !t.status.is_open() && turn_signature(t).is_some())
                .max_by_key(|t| t.created_at)
                .cloned()
        })
    }

    /// T3's sidebar meta line: what the thread's latest run changed, once loaded.
    pub(crate) fn latest_diff(&self, thread_id: &ThreadId) -> Option<(u64, u64)> {
        let turn = self.latest_diff_turn(thread_id)?;
        let key = DiffScope {
            thread_id: thread_id.clone(),
            turn_id: Some(turn.id),
        }
        .key();
        match &self.diffs.get(&key)?.load {
            DiffLoad::Loaded(files) => {
                let totals = files
                    .iter()
                    .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
                (totals != (0, 0)).then_some(totals)
            }
            _ => None,
        }
    }

    fn sync_diffs(&mut self) {
        let mut requests = Vec::new();
        // Each sidebar thread's latest run, for its "+12 −3".
        for summary in &self.threads {
            if let Some(turn) = self.latest_diff_turn(&summary.thread.id)
                && let Some(signature) = turn_signature(&turn)
            {
                let scope = DiffScope {
                    thread_id: turn.thread_id.clone(),
                    turn_id: Some(turn.id.clone()),
                };
                requests.push((scope, signature));
            }
        }
        if let Some(thread) = &self.thread {
            for turn in thread.turns.iter().filter(|turn| {
                !turn.status.is_open()
                    && turn.checkpoint_before.is_some()
                    && turn.checkpoint_after.is_some()
            }) {
                let scope = DiffScope {
                    thread_id: turn.thread_id.clone(),
                    turn_id: Some(turn.id.clone()),
                };
                if let Some(signature) = turn_signature(turn) {
                    requests.push((scope, signature));
                }
            }
        }
        if let Some(scope) = self.diff_panel.as_ref().map(|panel| panel.scope.clone())
            && let Some(signature) = self.signature_for_scope(&scope)
        {
            requests.push((scope, signature));
        }
        for (scope, signature) in requests {
            self.ensure_diff(scope, signature, false);
        }
    }

    fn signature_for_scope(&self, scope: &DiffScope) -> Option<String> {
        let thread = self.thread.as_ref()?;
        if thread.summary.thread.id != scope.thread_id {
            return None;
        }
        match &scope.turn_id {
            Some(turn_id) => thread
                .turns
                .iter()
                .find(|turn| &turn.id == turn_id)
                .and_then(turn_signature),
            None => {
                let mut signatures = thread
                    .turns
                    .iter()
                    .filter_map(turn_signature)
                    .collect::<Vec<_>>();
                if signatures.is_empty() {
                    None
                } else {
                    signatures.sort();
                    Some(signatures.join("|"))
                }
            }
        }
    }

    fn ensure_diff(&mut self, scope: DiffScope, signature: String, force: bool) {
        let key = scope.key();
        if !force
            && self
                .diffs
                .get(&key)
                .is_some_and(|cache| cache.signature == signature)
        {
            return;
        }
        self.diffs.insert(
            key.clone(),
            DiffCache {
                signature: signature.clone(),
                load: DiffLoad::Loading,
            },
        );
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _operation = self.rt.spawn(async move {
            let result = ochre
                .diff(&scope.thread_id, scope.turn_id.as_ref(), false)
                .await
                .map_err(|error| error.to_string());
            if sender
                .send(Incoming::DiffLoaded {
                    scope,
                    signature,
                    result,
                })
                .is_ok()
            {
                wake();
            }
        });
    }

    pub(crate) fn toggle_terminal(&mut self, tx: &mut Tx) {
        if self.selected.is_none() {
            return;
        }
        self.terminal_open = !self.terminal_open;
        if self.terminal_open {
            self.open_selected_terminal();
            tx.focus("terminal-input", false);
        } else {
            tx.focus("composer", false);
        }
    }

    /// Ends the thread's shell and hides the panel (T3's trash button).
    pub(crate) fn close_terminal(&mut self, tx: &mut Tx) {
        if let Some(thread_id) = &self.selected {
            self.ochre.close_terminal(thread_id);
        }
        self.terminal_screen = None;
        self.hide_terminal(tx);
    }

    /// The header's right-panel button: closes whatever fills the panel, else opens the
    /// surface launcher.
    pub(crate) fn toggle_right_panel(&mut self) {
        if self.diff_panel.is_some() || self.surfaces_open {
            self.diff_panel = None;
            self.surfaces_open = false;
        } else {
            self.surfaces_open = true;
        }
    }

    pub(crate) fn hide_terminal(&mut self, tx: &mut Tx) {
        self.terminal_open = false;
        tx.focus("composer", false);
    }

    fn open_selected_terminal(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        // Spawning the shell takes a few hundred ms; the first output arrives as a terminal update.
        self.terminal_cells = None;
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _open = self.rt.spawn_blocking(move || {
            let message = match ochre.open_terminal(&thread_id, 120, 30) {
                Ok(_) => Incoming::Update(Update::Terminal { thread_id }),
                Err(error) => Incoming::Failed(error.to_string()),
            };
            if sender.send(message).is_ok() {
                wake();
            }
        });
    }

    fn refresh_terminal_snapshot(&mut self) {
        self.terminal_screen = self
            .selected
            .as_ref()
            .and_then(|thread_id| self.ochre.terminal(thread_id))
            .map(|terminal| terminal.snapshot());
    }

    fn selected_terminal(&self) -> Option<Arc<Terminal>> {
        self.ochre.terminal(self.selected.as_ref()?)
    }

    pub(crate) fn resize_terminal(&mut self, cols: u16, rows: u16) -> bool {
        if self.terminal_cells == Some((cols, rows)) {
            return false;
        }
        self.terminal_cells = Some((cols, rows));
        if let Some(terminal) = self.selected_terminal() {
            if let Err(error) = terminal.resize(cols, rows) {
                self.error = Some(error.to_string());
            }
            self.terminal_screen = Some(terminal.snapshot());
        }
        true
    }

    pub(crate) fn scroll_terminal(&mut self, delta: f32) -> bool {
        let Some(terminal) = self.selected_terminal() else {
            return false;
        };
        if delta == 0.0 {
            return true;
        }
        let lines = if delta.abs() < 1.0 {
            delta.signum() as i32
        } else {
            (delta / 18.0).round() as i32
        };
        terminal.scroll(lines);
        self.terminal_screen = Some(terminal.snapshot());
        true
    }

    pub(crate) fn paste_terminal(&mut self, text: &str) {
        if let Some(terminal) = self.selected_terminal()
            && let Err(error) = terminal.write(text.as_bytes())
        {
            self.error = Some(error.to_string());
        }
    }

    pub(crate) fn terminal_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let backtick = matches!(&event.key, RuneKey::Text(text) if text == "`")
            || matches!(&event.key, RuneKey::Command('`'));
        if backtick && (event.mods.ctrl || event.mods.cmd) {
            return false;
        }
        let Some(terminal) = self.selected_terminal() else {
            return false;
        };
        if event.is_command('v') || (event.mods.shift && matches!(event.key, RuneKey::Insert)) {
            tx.request_paste();
            return true;
        }
        let modifiers = Modifiers {
            shift: event.mods.shift,
            ctrl: event.mods.ctrl || (cfg!(not(target_os = "macos")) && event.mods.cmd),
            alt: event.mods.alt,
            super_key: event.mods.logo,
        };
        let app_cursor = terminal.app_cursor();
        let bytes = match &event.key {
            RuneKey::Text(text) if !modifiers.ctrl && !modifiers.alt && !modifiers.super_key => {
                text.as_bytes().to_vec()
            }
            RuneKey::Text(text) if text.chars().count() == 1 => encode_key(
                Key::Char(text.chars().next().unwrap_or('\0')),
                modifiers,
                app_cursor,
            ),
            RuneKey::Command(character) => encode_key(Key::Char(*character), modifiers, app_cursor),
            RuneKey::Enter => encode_key(Key::Enter, modifiers, app_cursor),
            RuneKey::Backspace => encode_key(Key::Backspace, modifiers, app_cursor),
            RuneKey::Delete => encode_key(Key::Delete, modifiers, app_cursor),
            RuneKey::Left => encode_key(Key::Left, modifiers, app_cursor),
            RuneKey::Right => encode_key(Key::Right, modifiers, app_cursor),
            RuneKey::Up => encode_key(Key::Up, modifiers, app_cursor),
            RuneKey::Down => encode_key(Key::Down, modifiers, app_cursor),
            RuneKey::Home => encode_key(Key::Home, modifiers, app_cursor),
            RuneKey::End => encode_key(Key::End, modifiers, app_cursor),
            RuneKey::PageUp => encode_key(Key::PageUp, modifiers, app_cursor),
            RuneKey::PageDown => encode_key(Key::PageDown, modifiers, app_cursor),
            RuneKey::Insert => encode_key(Key::Insert, modifiers, app_cursor),
            RuneKey::Escape => encode_key(Key::Escape, modifiers, app_cursor),
            RuneKey::Tab => encode_key(Key::Tab, modifiers, app_cursor),
            RuneKey::Function(number) => encode_key(Key::F(*number), modifiers, app_cursor),
            _ => return false,
        };
        if bytes.is_empty() {
            return true;
        }
        match terminal.write(&bytes) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error.to_string());
                true
            }
        }
    }

    // ---- Settings (ADR-007: a UI capability, saved on change as T3's settings route does). ----

    pub(crate) fn open_settings(&mut self) {
        self.settings_open = true;
        self.refresh_endpoint();
        self.check_providers(false);
    }

    /// Fetches each provider's status off the UI thread (`refresh` re-runs the check).
    pub(crate) fn check_providers(&mut self, refresh: bool) {
        for kind in ProviderKind::SUPPORTED {
            let (ochre, sender, wake) =
                (self.ochre.clone(), self.sender.clone(), self.wake.clone());
            let _operation = self.rt.spawn(async move {
                let status = ochre.provider_status(kind, refresh).await;
                if sender.send(Incoming::ProviderStatus(status)).is_ok() {
                    wake();
                }
            });
        }
    }

    pub(crate) fn toggle_provider_enabled(&mut self, kind: ProviderKind) {
        let mut p = self.settings.provider(kind);
        p.enabled = !p.enabled;
        self.settings.providers.insert(kind, p);
        self.save_settings();
        self.check_providers(true);
    }

    pub(crate) fn close_settings(&mut self) {
        self.settings_open = false;
        self.provider_select_open = false;
        self.permission_select_open = false;
    }

    pub(crate) fn toggle_settings(&mut self) {
        if self.settings_open {
            self.close_settings();
        } else {
            self.open_settings();
        }
    }

    fn refresh_endpoint(&mut self) {
        self.endpoint = None;
        let Ok(bytes) = std::fs::read(self.ochre.config().home.join("endpoint.json")) else {
            return;
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return;
        };
        let port = value
            .get("port")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let Some(token) = value.get("token").and_then(serde_json::Value::as_str) else {
            return;
        };
        if (1..=u64::from(u16::MAX)).contains(&port) {
            self.endpoint = Some(EndpointInfo {
                url: format!("http://127.0.0.1:{port}/mcp"),
                token: token.to_owned(),
            });
        }
    }

    fn webhook_from_edits(&self) -> Option<Webhook> {
        let url = self.settings_edits.webhook_url.text.trim().to_owned();
        if url.is_empty() {
            return None;
        }
        Some(Webhook {
            url,
            token: non_empty(self.settings_edits.webhook_token.text.trim()),
            on_idle: self
                .settings
                .webhook
                .as_ref()
                .is_none_or(|hook| hook.on_idle),
            on_waiting: self
                .settings
                .webhook
                .as_ref()
                .is_none_or(|hook| hook.on_waiting),
        })
    }

    /// Folds the text fields into the saved settings and writes them at once.
    pub(crate) fn save_settings(&mut self) {
        self.settings.default_model = non_empty(self.settings_edits.model.text.trim());
        self.settings.worktrees_dir =
            non_empty(self.settings_edits.worktrees.text.trim()).map(std::path::PathBuf::from);
        self.settings.webhook = self.webhook_from_edits();
        for (kind, [binary, args, env]) in &self.settings_edits.providers {
            let mut p = self.settings.provider(*kind);
            p.binary = non_empty(binary.text.trim()).map(std::path::PathBuf::from);
            p.args = args.text.split_whitespace().map(str::to_owned).collect();
            p.env = env
                .text
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                .filter(|(k, _)| !k.is_empty())
                .collect();
            if p == ochre_engine::settings::ProviderSettings::default() {
                self.settings.providers.remove(kind);
            } else {
                self.settings.providers.insert(*kind, p);
            }
        }
        match self.ochre.update_settings(self.settings.clone()) {
            Ok(()) => self.settings_error = None,
            Err(error) => self.settings_error = Some(error.to_string()),
        }
    }

    /// Changes an appearance setting; `save` writes it out (sliders save when released).
    pub(crate) fn set_appearance(
        &mut self,
        save: bool,
        change: impl FnOnce(&mut ochre_engine::settings::Appearance),
    ) {
        change(&mut self.settings.appearance);
        if save {
            self.save_settings();
        }
    }

    pub(crate) fn set_default_provider(&mut self, kind: ProviderKind) {
        self.settings.default_provider = kind;
        if !ochre_engine::provider::capabilities(kind)
            .permission_modes
            .contains(&self.settings.default_permission_mode)
        {
            self.settings.default_permission_mode = PermissionMode::Supervised;
        }
        self.save_settings();
    }

    pub(crate) fn set_default_permission(&mut self, mode: PermissionMode) {
        self.settings.default_permission_mode = mode;
        self.save_settings();
    }

    pub(crate) fn toggle_webhook_idle(&mut self) {
        self.toggle_webhook_flag(true);
    }

    pub(crate) fn toggle_webhook_waiting(&mut self) {
        self.toggle_webhook_flag(false);
    }

    fn toggle_webhook_flag(&mut self, idle: bool) {
        match &mut self.settings.webhook {
            Some(hook) => {
                if idle {
                    hook.on_idle = !hook.on_idle;
                } else {
                    hook.on_waiting = !hook.on_waiting;
                }
            }
            None => {
                let url = self.settings_edits.webhook_url.text.trim().to_owned();
                if url.is_empty() {
                    self.settings_error = Some("Enter a webhook URL first.".into());
                    return;
                }
                // Both notices start on, matching a freshly written settings.json.
                self.settings.webhook = Some(Webhook {
                    url,
                    token: non_empty(self.settings_edits.webhook_token.text.trim()),
                    on_idle: true,
                    on_waiting: true,
                });
                self.settings_error = None;
            }
        }
        self.save_settings();
    }

    // ---- The composer's provider/model/permission picker. ----

    pub(crate) fn picker_tab(&self) -> ProviderKind {
        self.picker_tab.unwrap_or_else(|| self.picker_provider())
    }

    pub(crate) fn close_picker(&mut self) {
        self.picker_open = false;
        self.permissions_open = false;
    }

    /// A catalog model from the picker; on a draft, a model from another provider's tab
    /// switches the draft to that provider.
    pub(crate) fn pick_catalog_model(&mut self, kind: ProviderKind, slug: String) {
        if self.thread.is_none() && kind != self.draft_provider {
            self.set_draft_provider(kind);
        }
        self.picker_tab = None;
        self.pick_model(Some(slug));
    }

    /// A typed model id (providers without a catalog).
    pub(crate) fn apply_typed_model(&mut self, kind: ProviderKind) {
        if self.thread.is_none() {
            if kind != self.draft_provider {
                let typed = self.picker_model.text.clone();
                self.set_draft_provider(kind);
                self.picker_model.replace_text(&typed);
            }
        } else {
            self.apply_thread_settings(None);
        }
        self.picker_tab = None;
    }

    /// The plan waiting on the open thread (plan mode, idle, proposed by the latest turn).
    pub(crate) fn ready_plan(&self) -> Option<String> {
        let thread = self.thread.as_ref()?;
        if !thread.summary.plan_ready {
            return None;
        }
        let latest = thread.turns.iter().max_by_key(|t| t.created_at)?;
        thread
            .items
            .iter()
            .filter(|i| i.turn_id == latest.id)
            .find_map(|i| match &i.kind {
                ochre_core::ItemKind::ProposedPlan { markdown } => Some(markdown.clone()),
                _ => None,
            })
    }

    /// T3's Implement: leave plan mode for the default permission mode and build the plan.
    pub(crate) fn implement_plan(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let mode = self.settings.default_permission_mode;
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .implement_plan(&thread_id, mode)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
    }

    /// T3's "Resume at reset" / "Cancel auto-resume".
    pub(crate) fn set_auto_resume(&mut self, on: bool) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .set_auto_resume(&thread_id, on)
                .await
                .map_err(|e| e.to_string())
        });
    }

    /// T3's "Resume now" once the limit has reset.
    pub(crate) fn resume_after_limit(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .send(&thread_id, ochre_engine::RESUME_PROMPT)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn pick_permission(&mut self, mode: PermissionMode) {
        if self.thread.is_some() {
            self.apply_thread_settings(Some(mode));
        } else {
            self.set_permission_mode(mode);
        }
        self.permissions_open = false;
    }

    pub(crate) fn toggle_picker(&mut self) {
        self.picker_open = !self.picker_open;
        self.picker_query.replace_text("");
        self.picker_tab = None;
        self.picker_more = false;
        self.permissions_open = false;
    }

    pub(crate) fn set_draft_provider(&mut self, kind: ProviderKind) {
        self.draft_provider = kind;
        if !ochre_engine::provider::capabilities(kind)
            .permission_modes
            .contains(&self.permission_mode)
        {
            self.permission_mode = PermissionMode::Supervised;
        }
    }

    pub(crate) fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
    }

    /// Picks a catalog model (`None` = provider default). Options the new model does not offer
    /// are dropped; on an open thread the change is applied at once.
    pub(crate) fn pick_model(&mut self, slug: Option<String>) {
        self.picker_model
            .replace_text(slug.as_deref().unwrap_or(""));
        let offered: Vec<String> =
            crate::view::model_options_for(self.picker_provider(), slug.as_deref())
                .into_iter()
                .map(|o| o.id)
                .collect();
        self.picker_options.retain(|id, _| offered.contains(id));
        if self.thread.is_some() {
            self.apply_thread_settings(None);
        }
    }

    pub(crate) fn set_model_option(&mut self, id: String, value: String) {
        self.picker_options.insert(id, value);
        if self.thread.is_some() {
            self.apply_thread_settings(None);
        }
    }

    /// The provider the picker is configuring: the open thread's, else the draft's.
    pub(crate) fn picker_provider(&self) -> ProviderKind {
        self.thread
            .as_ref()
            .map_or(self.draft_provider, |t| t.summary.thread.provider)
    }

    pub(crate) fn picker_model_value(&self) -> Option<String> {
        non_empty(self.picker_model.text.trim())
    }

    /// Applies the picker to the open thread. The provider is fixed once a thread exists, so
    /// only the model and permission mode travel.
    pub(crate) fn apply_thread_settings(&mut self, mode: Option<PermissionMode>) {
        let Some(thread) = &self.thread else {
            return;
        };
        let thread_id = thread.summary.thread.id.clone();
        let model = self.picker_model_value();
        let options = self.picker_options.clone();
        let permission_mode = mode.unwrap_or(thread.summary.thread.permission_mode);
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .set_thread_settings(&thread_id, model, options, permission_mode)
                .await
                .map_err(|error| error.to_string())
        });
    }

    // ---- Thread actions (rename, archive, delete). ----

    pub(crate) fn start_rename(&mut self, thread_id: ThreadId, tx: &mut Tx) {
        let title = self
            .threads
            .iter()
            .chain(self.archived.iter())
            .find(|summary| summary.thread.id == thread_id)
            .map(|summary| summary.thread.title.clone())
            .unwrap_or_default();
        self.rename_edit.replace_text(&title);
        self.rename = Some(thread_id);
        self.header_menu_open = false;
        tx.focus_when_shown("rename-input", true);
    }

    pub(crate) fn cancel_rename(&mut self) {
        self.rename = None;
    }

    pub(crate) fn commit_rename(&mut self) {
        let Some(thread_id) = self.rename.take() else {
            return;
        };
        let Some(title) = non_empty(self.rename_edit.text.trim()) else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .rename_thread(&thread_id, &title)
                .await
                .map_err(|error| error.to_string())
        });
    }

    pub(crate) fn archive_thread(&mut self, thread_id: ThreadId) {
        if let Some(shelf) = self.shelf_of(&thread_id) {
            self.note_undo(crate::shelf::UndoKind::Archived, thread_id.clone(), shelf);
        }
        let ochre = self.ochre.clone();
        self.header_menu_open = false;
        // The engine refuses while the thread runs; the error lands in the banner.
        self.spawn_unit(async move {
            ochre
                .set_archived(&thread_id, true)
                .await
                .map_err(|error| error.to_string())
        });
    }

    pub(crate) fn unarchive_thread(&mut self, thread_id: ThreadId) {
        let ochre = self.ochre.clone();
        self.header_menu_open = false;
        self.spawn_unit(async move {
            ochre
                .set_archived(&thread_id, false)
                .await
                .map_err(|error| error.to_string())
        });
    }

    pub(crate) fn request_delete(&mut self, thread_id: ThreadId) {
        self.header_menu_open = false;
        self.delete_confirm = Some(thread_id);
    }

    pub(crate) fn cancel_delete(&mut self) {
        self.delete_confirm = None;
    }

    pub(crate) fn delete_thread(&mut self) {
        let Some(thread_id) = self.delete_confirm.take() else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .delete_thread(&thread_id)
                .await
                .map_err(|error| error.to_string())
        });
    }

    // ---- Command palette. ----

    pub(crate) fn toggle_palette(&mut self, tx: &mut Tx) {
        if self.palette_open {
            self.close_palette(tx);
        } else {
            self.palette_open = true;
            self.palette_view.clear();
            self.palette_error = None;
            self.palette_query.replace_text("");
            self.palette_active = 0;
            tx.focus_when_shown("palette-input", true);
        }
    }

    pub(crate) fn close_palette(&mut self, tx: &mut Tx) {
        self.browse = None;
        self.palette_view.clear();
        self.palette_error = None;
        if !self.palette_open {
            return;
        }
        self.palette_open = false;
        if !self.settings_open && (self.selected.is_some() || self.draft_project.is_some()) {
            tx.focus("composer", false);
        }
    }

    /// Backspace on an empty query or the back arrow: leave the browser, then pop a sub-view.
    pub(crate) fn palette_back(&mut self, tx: &mut Tx) {
        self.palette_error = None;
        self.palette_active = 0;
        self.palette_query.replace_text("");
        if self.browse.take().is_some() {
            return;
        }
        if self.palette_view.pop().is_none() {
            self.close_palette(tx);
        }
    }

    pub(crate) fn palette_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let digit = match &event.key {
            RuneKey::Text(text) => text.chars().next().and_then(|c| c.to_digit(10)),
            RuneKey::Command(c) => c.to_digit(10),
            _ => None,
        };
        if let Some(n @ 1..=9) = digit.filter(|_| event.mods.ctrl || event.mods.cmd) {
            // T3's Ctrl+1..9 jump to the numbered project rows.
            let wanted = format!("Ctrl+{n}");
            if let Some(index) = crate::palette::rows(self)
                .iter()
                .position(|r| r.shortcut.as_deref() == Some(&wanted))
            {
                self.palette_active = index;
                self.palette_execute(tx);
            }
            return true;
        }
        match event.key {
            RuneKey::Enter => self.palette_execute(tx),
            RuneKey::Escape => self.close_palette(tx),
            RuneKey::Up => self.palette_move(false, tx),
            RuneKey::Down => self.palette_move(true, tx),
            RuneKey::Backspace if self.palette_query.text.is_empty() => self.palette_back(tx),
            _ => return false,
        }
        true
    }

    fn palette_move(&mut self, down: bool, tx: &mut Tx) {
        let count = crate::palette::rows(self).len();
        if count == 0 {
            return;
        }
        self.palette_active = if down {
            (self.palette_active + 1).min(count - 1)
        } else {
            self.palette_active.saturating_sub(1)
        };
        tx.scroll_into_view(format!("palette-row-{}", self.palette_active));
    }

    pub(crate) fn palette_execute(&mut self, tx: &mut Tx) {
        use crate::palette::Target;
        let Some(row) = crate::palette::rows(self)
            .into_iter()
            .nth(self.palette_active)
        else {
            return;
        };
        match row.target {
            Target::Open(view) => {
                self.palette_view.push(view);
                self.palette_query.replace_text("");
                self.palette_active = 0;
            }
            Target::LocalFolder => self.open_browser(None),
            Target::CloneUrl(url) => self.open_browser(Some(url)),
            Target::CreateNamed(name) => self.create_named_project(name),
            Target::Theme(id) => {
                self.set_appearance(true, move |a| {
                    a.light_theme = id.clone();
                    a.dark_theme = id;
                });
                self.close_palette(tx);
            }
            Target::Action(action) => {
                self.close_palette(tx);
                self.run_action(action, tx);
            }
            Target::Thread(thread_id) => {
                self.close_palette(tx);
                self.select_thread(thread_id, tx);
            }
            Target::Project(project_id) => {
                self.close_palette(tx);
                self.new_thread(project_id);
            }
        }
    }

    /// Runs a named action, shared by the palette and the keybindings.
    pub(crate) fn run_action(&mut self, action: crate::palette::PaletteAction, tx: &mut Tx) {
        use crate::palette::PaletteAction;
        match action {
            PaletteAction::NewThread => self.start_new_thread(tx),
            PaletteAction::ToggleTerminal => self.toggle_terminal(tx),
            PaletteAction::ToggleDiff => self.toggle_diff_panel(tx),
            PaletteAction::ToggleSettings => self.toggle_settings(),
            PaletteAction::ArchiveCurrent => {
                if let Some(thread_id) = self.selected.clone() {
                    self.archive_thread(thread_id);
                }
            }
            PaletteAction::UnarchiveCurrent => {
                if let Some(thread_id) = self.selected.clone() {
                    self.unarchive_thread(thread_id);
                }
            }
            PaletteAction::DeleteCurrent => {
                if let Some(thread_id) = self.selected.clone() {
                    self.request_delete(thread_id);
                }
            }
        }
    }

    pub(crate) fn handle_global_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let backtick = matches!(&event.key, RuneKey::Text(text) if text == "`")
            || matches!(&event.key, RuneKey::Command('`'));
        if backtick && (event.mods.ctrl || event.mods.cmd) {
            self.toggle_terminal(tx);
            return true;
        }
        // T3's default keybindings (packages/shared/src/keybindings.ts), registered only where
        // Ochre has the feature.
        if self.picker_open && (event.mods.ctrl || event.mods.cmd) {
            let digit = match &event.key {
                RuneKey::Text(text) => text.chars().next().and_then(|c| c.to_digit(10)),
                RuneKey::Command(c) => c.to_digit(10),
                _ => None,
            };
            if let Some(n) = digit
                && let Some((kind, slug)) = crate::model_picker::numbered_model(self, n as usize)
            {
                self.pick_catalog_model(kind, slug);
                return true;
            }
        }
        let terminal_focus = tx
            .focused()
            .is_some_and(|key| key.ends_with("terminal-input"));
        let ctrl_z = (event.mods.ctrl || event.mods.cmd)
            && !event.mods.shift
            && matches!(&event.key, RuneKey::Text(t) if t == "z")
                | matches!(&event.key, RuneKey::Command('z'));
        if let Some(undo) = &mut self.undo {
            // T3's notice claims Ctrl+Z until the next other key; after that only outside a
            // text field.
            let editing = tx.focused().is_some_and(|key| {
                key.ends_with("composer") || key.ends_with("input") || key.ends_with("search")
            });
            if ctrl_z && (undo.fresh || !editing) {
                self.undo_last();
                return true;
            }
            if !ctrl_z {
                undo.fresh = false;
            }
        }
        if event.mods.ctrl || event.mods.cmd {
            let character = match &event.key {
                RuneKey::Text(text) => text.chars().next(),
                RuneKey::Command(character) => Some(*character),
                _ => None,
            };
            let handled = match (character.map(|c| c.to_ascii_lowercase()), event.mods.shift) {
                // T3's thread.pin and thread.settle.
                (Some('p'), true) => {
                    if let Some(summary) = self.thread.as_ref().map(|t| &t.summary) {
                        let action = if summary.thread.shelf.pin.is_some() {
                            ochre_engine::ShelfAction::Unpin
                        } else {
                            ochre_engine::ShelfAction::Pin
                        };
                        self.shelve(summary.thread.id.clone(), action);
                    }
                    true
                }
                (Some('s'), true) if !terminal_focus => {
                    if let Some(summary) = self.thread.as_ref().map(|t| &t.summary) {
                        let action = if summary.thread.shelf.settled_at.is_some() {
                            ochre_engine::ShelfAction::Unsettle
                        } else {
                            ochre_engine::ShelfAction::Settle
                        };
                        self.shelve(summary.thread.id.clone(), action);
                    }
                    true
                }
                (Some('s'), false) if !terminal_focus => {
                    self.stash_key();
                    true
                }
                (Some('k'), _) => {
                    self.toggle_palette(tx);
                    true
                }
                (Some('f'), false) if !terminal_focus && self.thread.is_some() => {
                    self.open_find(tx);
                    true
                }
                (Some('b'), false) => {
                    self.sidebar_hidden = !self.sidebar_hidden;
                    true
                }
                (Some('['), false) if !terminal_focus => {
                    self.go_back(tx);
                    true
                }
                (Some(']'), false) if !terminal_focus => {
                    self.go_forward(tx);
                    true
                }
                (Some('j'), false) => {
                    self.toggle_terminal(tx);
                    true
                }
                (Some('d'), false) => {
                    self.toggle_diff_panel(tx);
                    true
                }
                (Some('n'), false) | (Some('o'), true) => {
                    self.start_new_thread(tx);
                    true
                }
                // T3's composer.workspace, composer.branch and composer.previousWorktree.
                (Some('x'), true) if self.draft_project.is_some() && self.thread.is_none() => {
                    self.workspace_menu_open = !self.workspace_menu_open;
                    self.branch_picker = None;
                    true
                }
                (Some('g'), true) if self.selected.is_some() || self.draft_project.is_some() => {
                    self.open_branch_picker_from_key(tx);
                    true
                }
                (Some('l'), true) if self.thread.is_none() => {
                    self.use_previous_worktree();
                    true
                }
                (Some('m'), true) | (Some('a'), true) => {
                    if self.selected.is_some() || self.draft_project.is_some() {
                        self.picker_open = true;
                    }
                    true
                }
                _ => false,
            };
            if handled {
                return true;
            }
        }
        self.diff_panel.is_some()
            && self
                .diff_panel
                .as_mut()
                .is_some_and(|panel| panel.view.key(event, tx))
    }

    /// Runs `operation` off the UI thread and delivers its message to `poll`.
    pub(crate) fn spawn_message(&self, operation: impl Future<Output = Incoming> + Send + 'static) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _operation = self.rt.spawn(async move {
            if sender.send(operation.await).is_ok() {
                wake();
            }
        });
    }

    fn spawn_unit(&self, operation: impl Future<Output = Result<(), String>> + Send + 'static) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _operation = self.rt.spawn(async move {
            if let Err(error) = operation.await
                && sender.send(Incoming::Failed(error)).is_ok()
            {
                wake();
            }
        });
    }

    pub(crate) fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| thread.summary.activity != ThreadActivity::Idle)
    }

    /// Queued messages waiting on the open thread, oldest first.
    pub(crate) fn queued(&self) -> Vec<(TurnId, String, bool)> {
        let Some(thread) = &self.thread else {
            return Vec::new();
        };
        thread
            .turns
            .iter()
            .filter(|t| t.status == ochre_core::TurnStatus::Queued && t.waiting)
            .filter_map(|t| {
                let text = thread.items.iter().find_map(|i| match &i.kind {
                    ochre_core::ItemKind::UserMessage { text } if i.turn_id == t.id => {
                        Some(text.clone())
                    }
                    _ => None,
                })?;
                Some((t.id.clone(), text, t.held))
            })
            .collect()
    }

    /// T3's "Resume thread": an idle thread with a held queue or a stopped last turn.
    pub(crate) fn can_resume(&self) -> bool {
        let Some(thread) = &self.thread else {
            return false;
        };
        if self.is_running() || !self.composer.text.trim().is_empty() {
            return false;
        }
        thread.turns.iter().any(|t| t.waiting && t.held)
            || thread
                .turns
                .iter()
                .filter(|t| !t.waiting)
                .max_by_key(|t| t.created_at)
                .is_some_and(|t| t.status == ochre_core::TurnStatus::Interrupted)
    }

    pub(crate) fn resume_thread(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let held = self
            .thread
            .as_ref()
            .is_some_and(|t| t.turns.iter().any(|t| t.waiting && t.held));
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            if held {
                ochre.resume_queue(&thread_id).await
            } else {
                // T3's continuation text.
                ochre
                    .send(&thread_id, "Continue where you left off.")
                    .await
                    .map(|_| ())
            }
            .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn send_queued_now(&mut self, turn_id: TurnId) {
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .send_queued_now(&turn_id)
                .await
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn remove_queued(&mut self, turn_id: TurnId) {
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .cancel_queued(&turn_id)
                .await
                .map_err(|e| e.to_string())
        });
    }

    /// T3's Edit: the message goes back to the composer (and leaves the queue).
    pub(crate) fn edit_queued(&mut self, turn_id: TurnId, text: String, tx: &mut Tx) {
        let current = self.composer.text.trim().to_owned();
        self.composer.replace_text(&if current.is_empty() {
            text
        } else {
            format!("{current}\n\n{text}")
        });
        self.remove_queued(turn_id);
        tx.focus("composer", false);
    }

    pub(crate) fn can_send(&self) -> bool {
        !self.launching
            && (!self.composer.text.trim().is_empty() || !self.pending.is_empty())
            && (self.selected.is_some() || self.draft_project.is_some())
    }
}

fn turn_signature(turn: &Turn) -> Option<String> {
    let before = turn.checkpoint_before.as_ref()?;
    let after = turn
        .checkpoint_after
        .as_ref()
        .map(|checkpoint| checkpoint.commit.as_str())
        .unwrap_or("working-tree");
    Some(format!("{}:{after}", before.commit))
}

/// The archived half of `list_threads(None, true)`, oldest last.
fn archived_threads(ochre: &Ochre) -> Vec<ThreadSummary> {
    ochre
        .list_threads(None, true)
        .into_iter()
        .filter(|summary| summary.thread.archived)
        .collect()
}

fn seeded_edit(value: Option<&str>) -> TextEdit {
    let mut edit = TextEdit::default();
    edit.replace_text(value.unwrap_or(""));
    edit
}

/// `Some(trimmed)` unless the text is blank; blank means "provider default" in the settings.
fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

impl AppState {
    /// Imports T3 Code's threads (a copy of its database) and reports the counts.
    pub(crate) fn import_t3(&mut self) {
        self.import_status = Some("Importing…".into());
        let ochre = self.ochre.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let _operation = self.rt.spawn(async move {
            let line = match ochre.import_t3(None).await {
                Ok(s) => format!(
                    "Imported {} projects, {} threads, {} turns ({} items). {} rows T3 had that Ochre cannot show were skipped.",
                    s.projects, s.threads, s.turns, s.items, s.skipped_in_source
                ),
                Err(error) => format!("Import failed: {error}"),
            };
            if sender.send(Incoming::ImportFinished(line)).is_ok() {
                wake();
            }
        });
    }
}

impl AppState {
    /// A thread's actions from the sidebar context menu or the header "…" menu.
    pub(crate) fn thread_menu_pick(
        &mut self,
        thread_id: ThreadId,
        picked: Option<&str>,
        tx: &mut Tx,
    ) {
        match picked {
            Some("rename") => self.start_rename(thread_id, tx),
            Some("archive") => self.archive_thread(thread_id),
            Some("unarchive") => self.unarchive_thread(thread_id),
            Some("fork") => self.fork_thread(thread_id),
            Some("retitle") => {
                let ochre = self.ochre.clone();
                self.spawn_unit(async move {
                    ochre
                        .regenerate_title(&thread_id)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                });
            }
            Some("delete") => self.request_delete(thread_id),
            Some("pin") => self.shelve(thread_id, ochre_engine::ShelfAction::Pin),
            Some("unpin") => self.shelve(thread_id, ochre_engine::ShelfAction::Unpin),
            Some("settle") => self.shelve(thread_id, ochre_engine::ShelfAction::Settle),
            Some("unsettle") => self.shelve(thread_id, ochre_engine::ShelfAction::Unsettle),
            Some("wake") => self.shelve(thread_id, ochre_engine::ShelfAction::Wake),
            Some("filter") => {
                self.project_scope = self
                    .threads
                    .iter()
                    .chain(self.archived.iter())
                    .find(|s| s.thread.id == thread_id)
                    .map(|s| s.thread.project_id.clone());
            }
            Some("filter-all") => self.project_scope = None,
            Some(choice @ ("auto-settle-follow" | "auto-settle-never")) => {
                if let Some(mut shelf) = self.shelf_of(&thread_id) {
                    shelf.never_auto_settle = choice == "auto-settle-never";
                    let ochre = self.ochre.clone();
                    self.spawn_unit(async move {
                        ochre
                            .set_shelf(&thread_id, shelf)
                            .await
                            .map_err(|e| e.to_string())
                    });
                }
            }
            Some(copy @ ("copy-path" | "copy-branch" | "copy-id")) => {
                let summary = self
                    .threads
                    .iter()
                    .chain(self.archived.iter())
                    .find(|s| s.thread.id == thread_id);
                let text = summary.and_then(|s| match copy {
                    "copy-id" => Some(s.thread.id.to_string()),
                    "copy-branch" => s.thread.worktree.as_ref().map(|w| w.branch.clone()),
                    _ => s
                        .thread
                        .worktree
                        .as_ref()
                        .map(|w| w.path.clone())
                        .or_else(|| {
                            self.projects
                                .iter()
                                .find(|p| p.id == s.thread.project_id)
                                .map(|p| p.root.clone())
                        }),
                });
                if let Some(text) = text {
                    tx.copy(text);
                }
            }
            Some("snooze-custom") => {
                self.snooze_custom = Some((thread_id, TextEdit::default()));
                tx.focus("snooze-custom-input", false);
            }
            Some("snooze-forever") => {
                self.shelve(thread_id, ochre_engine::ShelfAction::Snooze(None))
            }
            Some(id) if id.starts_with("snooze:") => {
                if let Ok(until) = id["snooze:".len()..].parse() {
                    self.shelve(thread_id, ochre_engine::ShelfAction::Snooze(Some(until)));
                }
            }
            Some("find") => {
                if self.selected.as_ref() != Some(&thread_id) {
                    self.select_thread(thread_id, tx);
                }
                self.open_find(tx);
            }
            _ => {}
        }
    }

    /// T3's Ctrl+F: open the find bar, or focus and select it again.
    pub(crate) fn open_find(&mut self, tx: &mut Tx) {
        if self.thread.is_none() {
            return;
        }
        self.find.get_or_insert_with(crate::find::Find::default);
        tx.focus("find-input", false);
        tx.select_all_text("find-input");
    }

    pub(crate) fn close_find(&mut self, tx: &mut Tx) {
        self.find = None;
        tx.focus("composer", false);
    }

    /// Every match in the shown thread, in timeline order.
    pub(crate) fn find_matches(&self) -> crate::find::Matches {
        let (Some(find), Some(thread)) = (&self.find, &self.thread) else {
            return Rc::default();
        };
        let items = crate::view::shown_items(thread, self, true);
        let stamp = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for item in &items {
                item.id.hash(&mut h);
                if let ochre_core::ItemKind::AssistantText { text } = &item.kind {
                    text.len().hash(&mut h);
                }
            }
            h.finish()
        };
        let query = find.query();
        if let Some((q, s, matches)) = &*self.find_cache.borrow()
            && q == query
            && *s == stamp
        {
            return matches.clone();
        }
        let matches = Rc::new(crate::find::all_matches(&items, query));
        *self.find_cache.borrow_mut() = Some((query.to_owned(), stamp, matches.clone()));
        matches
    }

    /// T3's starting match (`threadFindPosition.ts`): the first one at or after the first
    /// timeline row on screen, so a new query doesn't jump away from what is being read.
    pub(crate) fn find_from_view(&mut self) {
        let matches = self.find_matches();
        let start = (|| {
            let thread = self.thread.as_ref()?;
            let viewport = self.row_rects.get("timeline")?;
            let (top, bottom) = (viewport[1], viewport[1] + viewport[3]);
            let items = crate::view::shown_items(thread, self, true);
            let first_visible = items.iter().position(|item| {
                self.row_rects
                    .get(&format!("timeline/{}", item.id))
                    .is_some_and(|r| r[1] + r[3] > top && r[1] < bottom)
            })?;
            let order: std::collections::HashMap<&ItemId, usize> = items
                .iter()
                .enumerate()
                .map(|(i, item)| (&item.id, i))
                .collect();
            matches
                .iter()
                .position(|(id, _)| order.get(id).is_some_and(|i| *i >= first_visible))
        })();
        if let Some(find) = &mut self.find {
            find.active = start.unwrap_or(0);
        }
    }

    /// Next (`1`) or previous (`-1`) match, wrapping like T3.
    pub(crate) fn find_step(&mut self, delta: isize) {
        let total = self.find_matches().len() as isize;
        if let Some(find) = &mut self.find
            && total > 0
        {
            find.active =
                ((find.active as isize + delta) % total + total) as usize % total as usize;
        }
    }

    /// Scrolls the current match into view, opening a folded plan that holds it.
    pub(crate) fn reveal_find_match(&mut self, tx: &mut Tx) {
        let matches = self.find_matches();
        let Some(find) = &self.find else { return };
        let Some((item, _)) = matches.get(find.active) else {
            return;
        };
        let item = item.clone();
        self.expanded.insert(format!("{item}-expanded"));
        // A match inside a folded turn opens the fold, as T3 does.
        if let Some(thread) = &self.thread
            && !crate::view::shown_items(thread, self, false)
                .iter()
                .any(|i| i.id == item)
            && let Some(turn) = thread
                .items
                .iter()
                .find(|i| i.id == item)
                .map(|i| i.turn_id.clone())
        {
            self.expanded.insert(format!("fold-{turn}"));
        }
        tx.scroll_into_view(item.to_string());
    }

    /// The last finished turn the provider can branch from, if any.
    pub(crate) fn fork_point(&self, thread_id: &ThreadId) -> Option<ochre_core::TurnId> {
        self.ochre.read(|s| {
            s.turns_of(thread_id)
                .filter(|t| !t.status.is_open() && t.provider_cursor.is_some())
                .last()
                .map(|t| t.id.clone())
        })
    }

    /// Starts a new thread from the thread's last finished turn (T3 "Fork").
    pub(crate) fn fork_thread(&mut self, thread_id: ThreadId) {
        self.header_menu_open = false;
        let Some(turn_id) = self.fork_point(&thread_id) else {
            return;
        };
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .fork_thread(&thread_id, &turn_id, "")
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::turn_signature;
    use ochre_core::{CheckpointRef, ThreadId, Turn, TurnId, TurnStatus};

    #[test]
    fn checkpoint_signature_tracks_both_ends() {
        let mut turn = Turn {
            id: TurnId::from("turn"),
            thread_id: ThreadId::from("thread"),
            status: TurnStatus::Completed,
            created_at: 0,
            started_at: None,
            ended_at: None,
            checkpoint_before: Some(CheckpointRef {
                ref_name: "before-ref".into(),
                commit: "before".into(),
                tree: "before-tree".into(),
            }),
            checkpoint_after: None,
            provider_cursor: None,
            continuation: false,
            waiting: false,
            held: false,
        };
        assert_eq!(
            turn_signature(&turn).as_deref(),
            Some("before:working-tree")
        );
        turn.checkpoint_after = Some(CheckpointRef {
            ref_name: "after-ref".into(),
            commit: "after".into(),
            tree: "after-tree".into(),
        });
        assert_eq!(turn_signature(&turn).as_deref(), Some("before:after"));
    }
}
