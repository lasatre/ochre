use ochre_core::marker::MaybeSend;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;

use crate::composer::SendAs;
use crate::view::now_millis;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use ochre_core::{
    Event, ItemId, PermissionMode, Project, ProjectId, ProviderKind, RequestDecision, RequestId,
    ThreadActivity, ThreadId, TurnId,
};
use ochre_i18n::t;
use ochre_wire::settings::{Settings, Webhook};
use ochre_wire::terminal_keys::{Key, Modifiers, encode_key};
use ochre_wire::threads::LaunchThread;
use ochre_wire::{ThreadSummary, ThreadView, Update};
use rune::{Key as RuneKey, KeyEvent, TextEdit, Tx, Waker};
#[cfg(test)]
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;

/// The most of a running command's output the window keeps.
const LIVE_OUTPUT_CAP: usize = 64 * 1024;

pub(crate) struct StreamingText {
    pub(crate) thread_id: ThreadId,
    pub(crate) text: String,
    /// When the last piece arrived, and whether the idle flush of T3's paragraph streaming
    /// has been drawn.
    pub(crate) at: ochre_core::time::Instant,
    pub(crate) flushed: bool,
    /// When the window next looks whether the pause was long enough.
    pub(crate) wake: f64,
}

pub(crate) use crate::diff_sources::{DiffCache, DiffLoad, DiffPanel, DiffScope, DiffSource};

/// A follow-up that runs on the window's thread with its event handle.
pub(crate) type WithTx = Box<dyn FnOnce(&mut AppState, &mut Tx) + Send>;
/// Something for the state in front to do.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type ForWindow = Box<dyn FnOnce(&mut AppState, &mut Tx)>;

#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "voice and Snap Shot have no browser build")
)]
pub(crate) enum Incoming {
    /// Something voice input's background threads report.
    Voice(Box<crate::voice_ui::Message>),
    /// A settings page's background work finished: what it changes in the state.
    Settings(Box<dyn FnOnce(&mut AppState) + Send>),
    /// Background work finished and what follows needs the window's event handle (opening a
    /// link, focusing a field).
    WithTx(WithTx),
    /// The SnapShot shortcut was pressed.
    SnapShotPressed,
    /// A capture finished.
    SnapShotTaken(Box<Result<crate::snap_shot_ui::Saved, ochre_wire::snapshot::Skipped>>),
    /// Files saved as attachments, or why not.
    Attached(
        crate::composer::Pane,
        Option<String>,
        Result<Vec<crate::attachments::Pending>, String>,
    ),
    Update(Update),
    /// The replica took in new summaries of these threads.
    Summaries(Vec<ThreadId>),
    /// The title of the workflow run a thread chip names, if the host knows the run.
    WorkflowChipTitle(String, Option<String>),
    /// The machine's power and lock state was read.
    HostPower(ochre_wire::background::Host),
    /// A look for a newer provider version finished.
    ProviderUpdate {
        kind: ProviderKind,
        manual: bool,
        result: Result<Option<ochre_wire::providers::ProviderUpdate>, String>,
    },
    /// "Update now" finished for these providers.
    ProviderUpdated {
        total: usize,
        results: Vec<(ProviderKind, Result<(), String>)>,
    },
    /// An "Open in" launch finished: the editor used, or why not.
    EditorOpened(Result<String, String>),
    SetupRead(
        ochre_wire::worktree_setup::SetupParams,
        Option<Box<ochre_wire::worktree_setup::WorktreeSetup>>,
    ),
    /// Open VSX answered a theme search (`seq` names the search).
    ThemeSearched {
        seq: u64,
        result: Result<Vec<ochre_wire::themes::openvsx::Extension>, String>,
    },
    /// An Open VSX theme extension was installed, or why not.
    ThemeInstalled(Box<Result<ochre_wire::themes::Installed, String>>),
    /// A system toast was clicked: show its thread.
    OpenThread(ThreadId),
    /// The same for a window that has already come to the front.
    OpenRaised(ThreadId),
    ImportFinished(Result<ochre_wire::projects::ImportSummary, String>),
    /// A Welcome project scan finished (`seq` drops an answer to an older one).
    WelcomeScan {
        seq: u64,
        result: Result<ochre_wire::agent_sessions::AgentSessionScan, String>,
    },
    /// Start's project import finished.
    WelcomeImported(Box<crate::welcome_projects::Outcome>),
    /// A "Delete now" sweep finished.
    CleanupDone(Option<ochre_wire::cleanup::CleanupReport>),
    /// A slice of the client was read again.
    ClientChanged,
    /// A page's message left for the host ([`crate::outage`]), and how it ended.
    MessageLeft(u64),
    MessageDone(u64, crate::outage::Delivery),
    /// The host took a message this window already shows, or refused it (`sent_now.rs`).
    SendSettled(u64, bool),
    /// A page's new thread never left: the draft is free again.
    LaunchHeld,
    /// The client read its slices after a connection came up.
    Slices,
    /// The host answered what is on its disk ([`crate::host_fs`]).
    HostFsRead,
    /// Files are held over the page, or no longer.
    #[cfg(target_arch = "wasm32")]
    PageDrag(bool),
    #[cfg(target_arch = "wasm32")]
    PageDropped(Vec<crate::page::PageFile>),
    /// A thread was deleted; the worktree removal asked for with it failed (path, why).
    ThreadDeleted(Option<(String, String)>),
    /// The `ochre://` prompt links the host held for this window.
    PromptLinks(Vec<String>),
    /// Whether a rewind of the thread may restore files (it has a worktree of its own).
    RestoreIsolated(ThreadId, bool),
    /// The worktree of the thread being deleted, when no other thread uses it.
    SoleWorktree(ThreadId, Option<ochre_wire::threads::SoleWorktree>),
    /// What the host predicts the thread's next message to be.
    Suggestion(ThreadId, Option<ochre_wire::threads::PromptSuggestion>),
    /// Background work that only reports failure finished.
    Done,
    /// A side chat started (or why not); `restore` is the composer's content to put back.
    SideChatStarted {
        parent: ThreadId,
        result: Result<ThreadId, String>,
        restore: Option<(String, Vec<crate::attachments::Pending>)>,
    },
    /// A closed side chat tab's unused side chat was deleted.
    SideChatDiscarded(ThreadId),
    SideChatDeleted {
        id: ThreadId,
        result: Result<(), String>,
    },
    SideChatFailed {
        id: ThreadId,
        error: String,
    },
    /// The ACP Registry search answered.
    AcpSearch(Result<Vec<ochre_wire::acp_registry::SearchResult>, String>),
    /// A registry agent was installed and added, or why not.
    AcpAdded {
        agent_id: String,
        result: Result<ochre_wire::settings::AcpAgent, String>,
    },
    AcpRemoved,
    /// `/usage-limits` read the limits it shows.
    ComposerLimits(crate::composer::Pane),
    /// The Diagnostics page's trace read answered (the `seq` of its request).
    TraceDiagnostics {
        seq: u64,
        data: Box<ochre_wire::trace_diagnostics::TraceDiagnostics>,
    },
    /// A copied trace id's check mark timed out.
    TraceIdCopyDone(String),
    /// A message copy button's check mark timed out.
    CopyTickDone(String),
    /// A plan was saved into the workspace (the path as saved), or why not.
    PlanSaved(Result<String, String>),
    /// "Fork from this response" finished (its button's key).
    ForkFromTurnDone {
        key: String,
        /// The chat that was open, which the fork takes the place of.
        from: Option<ThreadId>,
        result: Result<ThreadId, String>,
    },
    /// A removed browser profile's folder could not be deleted (the profile's name).
    ProfileDataKept(String),
    /// The Diagnostics page's reading of the process tree finished.
    ProcessRead,
    /// Stopping a thread's dev server finished.
    ServerStopped(Result<(), ochre_wire::port_scanner::StopError>),
    /// A web view of a Browser tab reported something.
    BrowserEvent(String, ochre_webview::ViewEvent),
    /// The page of an open MCP app asked something of the window.
    McpAppPage(u64, ochre_webview::PageAsks),
    /// A web view has results waiting for the UI thread.
    BrowserPending(String),
    /// The Annotate tool's page answered one of its protocol calls.
    Annotate {
        tab: String,
        seq: u64,
        step: crate::browser_annotate::Step,
    },
    /// An agent's browser tool asks the window for something.
    AgentBrowser(Box<crate::browser_agent::BrowserJob>),
    /// The HTML capture drive asks the window for something.
    HtmlCapture(Box<crate::html_capture::CaptureJob>),
    /// A timeline picture of an HTML reply was made (its path and the page's height), or not.
    HtmlDialog {
        generation: u64,
        event: crate::html_dialog::DialogEvent,
    },
    /// An MCP app's dialog needs the window for something.
    McpApp {
        generation: u64,
        event: crate::mcp_app_ui::AppEvent,
    },
    HtmlSnapshot {
        key: ochre_wire::html_render::snapshot::SnapshotKey,
        result: Result<(String, u32), String>,
    },
    /// A signal to a process finished.
    ProcessSignaled {
        start_time_ms: u64,
        signal: ochre_wire::process_monitor::ProcessSignal,
        result: ochre_wire::process_monitor::SignalResult,
    },
    /// A pull request page read finished.
    Pr(Box<crate::pr_page::Reply>),
    /// An issue page, detail or settings read finished.
    Issue(Box<crate::issue_page::Reply>),
    /// A usage summary answered (the `seq` of its request).
    Usage {
        seq: u64,
        result: Result<ochre_wire::usage::Summary, String>,
    },
    /// An agent's sessions were listed (after an import or delete, with its toast).
    AcpSessions {
        agent_id: String,
        result: Result<ochre_wire::acp_sessions::SessionPage, String>,
        toast: Option<(String, Option<String>)>,
    },
    /// A secret card's answer was handed over; on failure the typed values come back.
    SecretAnswered {
        item_id: ItemId,
        result: Result<(), String>,
        typed: Vec<(String, TextEdit)>,
    },
    /// An error toast from background work.
    Toast {
        title: String,
        description: Option<String>,
    },
    ProviderStatus(ochre_wire::providers::ProviderStatus),
    /// Welcome's setup shell opened and had its command typed, or failed to.
    SetupTerminal {
        id: String,
        state: crate::welcome_terminal::Setup,
    },
    Resync,
    /// "No project" is ready for a draft, or why not.
    ScratchStarted(Result<ProjectId, String>),
    /// Triage's session files are written and "No project" is ready, or why not.
    TriagePrepared(Result<(ProjectId, String), String>),
    /// Triage has taken a moment: time for its toast.
    TriageSlow,
    /// The hero's "Copied" runs out.
    TriageCopiedDone,
    /// "Turn into project" finished (the thread's title).
    ProjectTurned {
        title: String,
        result: Result<(), String>,
    },
    ProjectCreated(Result<ProjectId, String>),
    /// A prompt link's repository was cloned (T3's automatic clone); the link opens again.
    LinkCloned {
        link: String,
        result: Result<ProjectId, String>,
    },
    /// A prompt link's pull request was checked out into a worktree.
    LinkCheckedOut(Box<crate::prompt_link_ui::LinkCheckout>),
    ThreadLaunched {
        result: Result<ThreadId, String>,
        prompt: String,
    },
    /// One model of a multiple-model send finished launching.
    FanoutLanded(Box<crate::fanout::Landed>),
    RollbackFinished {
        turn_id: TurnId,
        result: Result<(), String>,
    },
    DiffLoaded {
        scope: DiffScope,
        signature: String,
        result: Result<crate::diff_sources::LoadedDiff, String>,
    },
    CommitsLoaded {
        thread_id: ThreadId,
        result: Result<ochre_wire::git::ReviewCommits, String>,
    },
    /// A project's actions were saved; `close` closes the editor.
    ActionsSaved {
        result: Result<(), String>,
        close: bool,
    },
    FileRead {
        root: ochre_wire::workspace::Root,
        path: String,
        result: Result<ochre_wire::ReadFile, String>,
    },
    /// An open file read again after the workspace may have changed.
    FileReloaded {
        root: ochre_wire::workspace::Root,
        path: String,
        /// The file's [`crate::files::FileView::saves`] when the read began.
        saves: u64,
        result: Result<ochre_wire::ReadFile, String>,
    },
    /// The camera button's screenshot or recording finished.
    BrowserCapture(crate::browser_capture::Done),
    Repos(crate::repositories_ui::Loaded),
    RepoAdded(Result<(), String>),
    GitStatus {
        cwd: PathBuf,
        status: ochre_wire::source_control::VcsStatus,
    },
    GitProgress(ochre_wire::source_control::ActionProgress),
    GitDone {
        result: Result<
            ochre_wire::source_control::ActionResult,
            ochre_wire::source_control::ActionError,
        >,
        message: Option<String>,
    },
    GitPulled(Result<ochre_wire::git::PullOutcome, String>),
    GitInit(Result<(), String>),
    GitPublished(Result<(String, String, Option<String>, String), String>),
    GitLogin(Option<String>),
    GitNamespaces(Vec<String>),
    PrDetail {
        number: u64,
        detail: Option<ochre_wire::github::PrDetail>,
    },
    /// A listed thread's folder and its branch's pull request, for the sidebar.
    FolderPr {
        cwd: PathBuf,
        pr: Option<ochre_wire::github::PullRequest>,
    },
    /// An open file's autosave delay passed after this edit.
    SaveDue {
        edit: u64,
    },
    /// The save of a file draft was answered.
    FileSaved {
        id: u64,
        result: Result<(), crate::file_drafts::SaveFailure>,
    },
    TreeLoaded {
        files: Vec<(String, crate::files::Ignored)>,
    },
    FilesFound {
        query: String,
        entries: Vec<String>,
    },
    /// The "Link pull request" dialog's link finished.
    LinkPrDone(Result<(), String>),
    /// Regenerate title finished for each thread: `Ok(true)` when the title was kept.
    TitlesRegenerated(Vec<Result<bool, String>>),
    /// The engine's message search answered (`None` when it failed).
    MessageHits {
        key: String,
        matches: Option<Vec<ochre_wire::thread_search::Match>>,
    },
    /// The tool approvals under the open thread (see `sync_family`).
    Family {
        thread: ThreadId,
        asked: u64,
        requests: Vec<(String, ochre_core::Request)>,
    },
    MentionsFound {
        pane: crate::composer::Pane,
        query: String,
        entries: Vec<ochre_wire::Entry>,
    },
    /// The `#` menu's pull request search answered.
    PullRequestsFound {
        pane: crate::composer::Pane,
        query: String,
        result: Result<Vec<ochre_wire::pr_page::ListEntry>, String>,
    },
    ContentFound {
        key: (String, ochre_wire::workspace::ContentOptions),
        result: ochre_wire::workspace::ContentSearch,
    },
    Failed(String),
    /// A selection's text came back from the host.
    TerminalSelected {
        pane: String,
        text: String,
        start: usize,
        end: usize,
        then: crate::terminals::SelectedFor,
    },
    /// A key, resize or scroll sent to a terminal was refused.
    TerminalWriteFailed(String),
    RefsLoaded {
        scope: crate::branches::RefScope,
        result: Result<ochre_wire::git::Refs, String>,
    },
    BranchSwitched {
        result: Result<ochre_wire::git::RefSelection, String>,
        create: bool,
    },
    PrThreadCheckout {
        mode: ochre_wire::pr_page_ops::CheckoutMode,
        project: ProjectId,
        result: Result<ochre_wire::pr_page_ops::Checkout, String>,
    },
}

/// `<home>/endpoint.json`: where a connected agent finds this Ochre (ADR-012).
pub(crate) struct EndpointInfo {
    pub(crate) url: String,
    pub(crate) token: String,
}

/// The text fields of the settings page. They save on every change, like T3's settings.
pub(crate) struct SettingsEdits {
    pub(crate) worktrees: TextEdit,
    /// T3's `addProjectBaseDirectory`.
    pub(crate) environment_name: TextEdit,
    pub(crate) add_project_base: TextEdit,
    pub(crate) webhook_url: TextEdit,
    pub(crate) webhook_token: TextEdit,
    /// Per provider: binary path, extra arguments (space-separated), env (`KEY=VALUE` lines).
    pub(crate) providers: BTreeMap<ProviderKind, [TextEdit; 3]>,
    /// Claude's "Auto-compact after".
    pub(crate) auto_compact: TextEdit,
    /// T3's custom commit and pull request instructions, and the source control writer model.
    pub(crate) custom_instructions: TextEdit,
    /// T3's review guide instructions.
    pub(crate) review_guide_instructions: TextEdit,
    /// T3's branch prefix, branch naming instructions and thread title instructions; they show
    /// the picked scope's values.
    pub(crate) branch_prefix: TextEdit,
    pub(crate) branch_instructions: TextEdit,
    pub(crate) title_instructions: TextEdit,
}

impl SettingsEdits {
    /// The fields as `settings` fill them; those a project can override show `scoped`.
    pub(crate) fn of(settings: &Settings, scoped: &Settings) -> Self {
        Self {
            environment_name: seeded_edit(Some(settings.environment_name.as_str())),
            add_project_base: seeded_edit(Some(settings.add_project_base_directory.as_str())),
            worktrees: seeded_edit(
                settings
                    .worktrees_dir
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .as_deref(),
            ),
            providers: provider_edits(settings),
            custom_instructions: seeded_edit(Some(
                settings.source_control.custom_instructions.as_str(),
            )),
            review_guide_instructions: seeded_edit(Some(
                scoped.source_control.review_guide_instructions.as_str(),
            )),
            branch_prefix: seeded_edit(Some(scoped.branch_name_prefix.as_str())),
            branch_instructions: seeded_edit(Some(scoped.branch_name_instructions.as_str())),
            title_instructions: seeded_edit(Some(scoped.thread_title_instructions.as_str())),
            auto_compact: seeded_edit(
                settings
                    .provider(ProviderKind::ClaudeCode)
                    .auto_compact_window
                    .map(|n| n.to_string())
                    .as_deref(),
            ),
            webhook_url: seeded_edit(settings.webhook.as_ref().map(|hook| hook.url.as_str())),
            webhook_token: seeded_edit(
                settings
                    .webhook
                    .as_ref()
                    .and_then(|hook| hook.token.as_deref()),
            ),
        }
    }

    /// Fills in what changed from `before` to `now`, and leaves the other fields as typed.
    pub(crate) fn follow(&mut self, before: Self, now: Self) {
        fn follow(edit: &mut TextEdit, before: &TextEdit, now: TextEdit) {
            if before.text != now.text {
                *edit = now;
            }
        }
        follow(
            &mut self.environment_name,
            &before.environment_name,
            now.environment_name,
        );
        follow(&mut self.worktrees, &before.worktrees, now.worktrees);
        follow(
            &mut self.add_project_base,
            &before.add_project_base,
            now.add_project_base,
        );
        follow(&mut self.webhook_url, &before.webhook_url, now.webhook_url);
        follow(
            &mut self.webhook_token,
            &before.webhook_token,
            now.webhook_token,
        );
        follow(
            &mut self.auto_compact,
            &before.auto_compact,
            now.auto_compact,
        );
        follow(
            &mut self.custom_instructions,
            &before.custom_instructions,
            now.custom_instructions,
        );
        follow(
            &mut self.review_guide_instructions,
            &before.review_guide_instructions,
            now.review_guide_instructions,
        );
        follow(
            &mut self.branch_prefix,
            &before.branch_prefix,
            now.branch_prefix,
        );
        follow(
            &mut self.branch_instructions,
            &before.branch_instructions,
            now.branch_instructions,
        );
        follow(
            &mut self.title_instructions,
            &before.title_instructions,
            now.title_instructions,
        );
        for (kind, now) in now.providers {
            let edits = self.providers.entry(kind).or_default();
            for (i, now) in now.into_iter().enumerate() {
                if before.providers.get(&kind).map(|b| &b[i].text) != Some(&now.text) {
                    edits[i] = now;
                }
            }
        }
    }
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
    /// The host was asked for the folder and has not answered.
    pub(crate) listing: bool,
    pub(crate) list_error: Option<String>,
    pub(crate) active: Option<usize>,
    pub(crate) error: Option<String>,
    pub(crate) adding: bool,
    /// Set when the browser picks where to clone this URL rather than a folder to add.
    pub(crate) clone_url: Option<String>,
    /// Set when the browser picks where a thread works.
    pub(crate) folder_for: Option<crate::workspace_ui::FolderFor>,
}

/// A deleted thread's worktree, while "Delete the worktree too?" is open.
pub(crate) struct LeftWorktree {
    pub thread_id: ThreadId,
    pub project: ProjectId,
    pub path: String,
    /// Named in the question, so that the answer covers it.
    pub unsaved: Vec<ochre_wire::threads::UnsavedWork>,
}

pub(crate) struct AppState {
    /// Whether the window shows this state: there is one for each machine, and one in front.
    pub(crate) front: bool,
    /// The same for whoever wakes the window.
    in_front: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whose state this is, and what that machine is called when it is not this computer.
    pub(crate) place: crate::machines::Place,
    pub(crate) machine_name: Option<String>,
    /// The other machines of the window, while this state is in front.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fleet: Option<Box<crate::machines::Fleet>>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) machines_ui: Box<crate::machines::Ui>,
    /// Messages that need the window, for when this state is in front.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) later: std::collections::VecDeque<Incoming>,
    /// How often another machine took this one's place in the window.
    pub(crate) times_left: u64,
    /// One of them asks for it to come to the front.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) wants_window: bool,
    /// Notifications to show in the window of the state in front.
    pub(crate) notices: Vec<crate::notify_ui::Notice>,
    /// Opened in the background, and never shown since.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) unopened: bool,
    /// Threads whose next message starts a fresh provider session (T3's `/clear`).
    pub(crate) fresh_armed: BTreeSet<ThreadId>,
    /// Threads where the idle-compaction offer was turned to "Keep".
    pub(crate) keep_history: BTreeSet<ThreadId>,
    /// Skill descriptions for the open project, read from `SKILL.md` files.
    pub(crate) skill_descriptions: Option<(String, std::collections::HashMap<String, String>)>,
    pub(crate) thumbs: crate::attachments::Thumbnails,
    pub(crate) media: crate::media_cache::MediaCache,
    pub(crate) players: crate::media_player::Players,
    /// The picture "Copy image" waits for while it decodes.
    pub(crate) media_copy: Option<rune::image::Image>,
    /// The timeline's HTML replies: their pictures and where their rows sit.
    pub(crate) html_rows: Box<crate::html_row::HtmlRows>,
    /// An HTML reply open full screen.
    pub(crate) html_dialog: Option<Box<crate::html_dialog::HtmlDialog>>,
    pub(crate) html_dialog_generation: u64,
    /// An MCP app running live, and the questions it waits on.
    pub(crate) mcp_dialog: Option<Box<crate::mcp_app_ui::McpAppDialog>>,
    pub(crate) mcp_dialog_generation: u64,
    pub(crate) app_waiting: Vec<crate::mcp_app_ui::Waiting>,
    /// Image files made for the viewer that were still open when their dialog closed.
    pub(crate) html_stale_images: Vec<std::path::PathBuf>,
    /// SnapShots: the keyboard watch, captured-window data and the dialogs.
    pub(crate) snaps: crate::snap_shot_ui::SnapShots,
    /// Voice input: the dictation, the Voice page and its dialogs.
    pub(crate) voice: Box<crate::voice_ui::Voice>,
    /// Read aloud: the reply being read, the voices and the key dialog.
    pub(crate) read_aloud: Box<crate::read_aloud_ui::ReadAloud>,
    /// The pictures shown over the window.
    pub(crate) lightbox: Option<Box<crate::lightbox::Lightbox>>,
    /// Files are being dragged over the chat (T3's drop overlay).
    pub(crate) drop_hover: bool,
    /// Drafts and the stash (T3's composer memory).
    pub(crate) memory: crate::composer_memory::ComposerMemory,
    pub(crate) back: Vec<Location>,
    pub(crate) forward: Vec<Location>,
    pub(crate) sidebar_hidden: bool,
    /// T3's details popover, used while the canvas is too narrow for the inline card.
    pub(crate) details_popover: bool,
    /// The right panel shows T3's "Open a surface" launcher (when no diff fills it).
    pub(crate) surfaces_open: bool,
    /// The next launched thread stays in the background (T3's composer.sendBackground).
    pub(crate) launch_in_background: bool,
    pub(crate) fanout: Box<crate::fanout::Fanout>,
    /// The right panel's tabs: Diff, Files and open files (T3's right panel).
    pub(crate) files: crate::files::Files,
    pub(crate) file_drafts: crate::file_drafts::FileDrafts,
    /// The side chats open as tabs of the right panel.
    pub(crate) side_chats: Box<crate::side_chat_ui::SideChats>,
    /// Quick open's latest results: the query and the paths found.
    pub(crate) file_search: Option<(String, Vec<String>)>,
    /// An open review comment draft (diff or file lines).
    pub(crate) review_draft: Option<crate::review_ui::ReviewDraft>,
    /// The assistant message holding a finished text selection, and whether it is too long
    /// to cite: T3's "Cite" shows over it.
    pub(crate) cite_source: Option<(String, bool)>,
    /// T3's comment editor for a quote chip, while open.
    pub(crate) cite_editor: Option<crate::review_ui::CiteEditor>,
    /// T3's git actions control for the open thread's folder.
    pub(crate) git: crate::git_actions::GitPanel,
    /// Projects that span several repositories: the new worktree's choice, the details card's
    /// sections, the settings page's folders and the approval of the project's own commands.
    pub(crate) repos: Box<crate::repositories_ui::RepoUi>,
    /// Toasts in the top-right stack, and the last toast id.
    pub(crate) toasts: Vec<crate::git_actions::ToastItem>,
    /// Thread notifications: what each thread was last seen as and what is on the taskbar.
    pub(crate) notifier: Box<crate::notify_ui::Notifier>,
    pub(crate) window_focused: bool,
    pub(crate) toast_seq: u64,
    /// The window has asked the engine for the prompt links waiting for it.
    links_attached: bool,
    /// Each listed thread folder's pull request, and when it was looked up (the sidebar's PR
    /// glyph).
    pub(crate) folder_prs:
        std::collections::HashMap<PathBuf, (f64, Option<ochre_wire::github::PullRequest>)>,
    pub(crate) folder_pr_pending: bool,
    /// The Source control writer model picker, while open.
    pub(crate) writer_select_open: bool,
    /// The review guide model picker, while open.
    pub(crate) guide_select_open: bool,
    /// A drag down a file's line numbers: the file, where it started and where it is.
    pub(crate) file_line_drag: Option<(String, usize, usize)>,
    /// T3's project content search dialog, while open.
    pub(crate) project_search: Option<crate::search::ProjectSearch>,
    /// The sidebar's project filter (T3's project scope); `None` shows every project.
    pub(crate) project_scope: Vec<ProjectId>,
    /// The project scope picker, while open.
    pub(crate) scope_picker: Option<Box<crate::scope_picker::ScopePicker>>,
    /// Threads picked with Ctrl+click or Shift+click.
    pub(crate) selection: Box<crate::thread_select::Selection>,
    /// Message search answers for the sidebar and the palette.
    pub(crate) finds: Box<crate::thread_find::Finds>,
    pub(crate) family: Box<crate::relationships_ui::Family>,
    /// The runtime of the test engine, to wait on what the window started.
    #[cfg(test)]
    pub(crate) rt: Option<Handle>,
    /// This window's link to the engine (ADR-033); areas move onto it step by step.
    pub(crate) client: ochre_client::Client,
    pub(crate) platform: std::sync::Arc<dyn crate::platform::Platform>,
    /// The host's disk, read here or asked for.
    pub(crate) host_fs: crate::host_fs::HostFs,
    pub(crate) sender: Sender<Incoming>,
    inbox: Option<Receiver<Incoming>>,
    pub(crate) wake: Waker,
    /// The window's own handle, for news that often changes nothing: a [`Waker`] always draws a
    /// frame.
    pub(crate) handle: Arc<std::sync::OnceLock<rune::AppHandle<AppState>>>,
    pub(crate) screen_off: crate::screen_sleep::ScreenOff,
    pub(crate) projects: Vec<Project>,
    pub(crate) threads: Vec<ThreadSummary>,
    pub(crate) selected: Option<ThreadId>,
    pub(crate) thread: Option<ThreadView>,
    /// The open thread's stream: held while the thread is shown, so it arrives as deltas.
    pub(crate) thread_watch: Option<ochre_client::ThreadWatch>,
    /// Whether the open thread's provider session runs, with what the answer was asked for.
    pub(crate) live_session: Option<(crate::thread_source::LiveKey, bool)>,
    pub(crate) streaming: BTreeMap<ItemId, StreamingText>,
    /// The output so far of running commands, by their row; dropped once the row has its output.
    pub(crate) live_output: BTreeMap<ItemId, StreamingText>,
    pub(crate) expanded: BTreeSet<String>,
    /// Answers being composed for agent questions, keyed by `answer_key`.
    pub(crate) question_answers: std::collections::BTreeMap<String, TextEdit>,
    /// Secret cards: what is typed per card and field, which values show, errors, and the
    /// cards being saved.
    pub(crate) secret_inputs: std::collections::BTreeMap<String, TextEdit>,
    pub(crate) secret_revealed: std::collections::BTreeSet<String>,
    pub(crate) secret_errors: std::collections::BTreeMap<String, String>,
    pub(crate) secret_busy: std::collections::BTreeSet<String>,
    /// API keys pasted in a composer, until they are saved outside the chat.
    pub(crate) keys: Box<crate::pasted_keys::PastedKeys>,
    /// T3's question stepper: the options picked per question (same keys as the answers), the
    /// question shown per request, and requests whose panel is folded.
    pub(crate) question_picks: std::collections::BTreeMap<String, Vec<String>>,
    pub(crate) question_step: std::collections::HashMap<RequestId, usize>,
    /// T3's question-answer attachments: the files saved for each question, same keys as the
    /// answers.
    pub(crate) question_files: std::collections::BTreeMap<String, Vec<crate::attachments::Pending>>,
    pub(crate) question_folded: std::collections::HashSet<RequestId>,
    /// What the window and the machine are doing, for T3's background activity profiles.
    pub(crate) bg: Box<crate::background_ui::Background>,
    /// Turns whose predicted next message Esc dismissed.
    pub(crate) dismissed_suggestions: std::collections::HashSet<TurnId>,
    pub(crate) draft_project: Option<ProjectId>,
    /// The main thread's composer; each open side chat has its own beside its pane.
    pub(crate) main_composer: Box<crate::composer::ComposerState>,
    /// The side chat whose composer is being drawn or handled (`None`: the main thread's).
    pub(crate) subject: std::cell::RefCell<crate::composer::Pane>,
    pub(crate) permission_mode: PermissionMode,
    pub(crate) search: TextEdit,
    /// The sidebar's undo notice after a settle, snooze, unpin or archive.
    pub(crate) undo: Option<crate::shelf::Undo>,
    /// rune's clock at the last poll, in seconds (virtual in headless runs).
    pub(crate) clock: f64,
    /// The "Custom…" snooze dialog: the thread and the typed time.
    pub(crate) snooze_custom: Option<(ThreadId, TextEdit)>,
    /// A thread being dragged in the sidebar.
    pub(crate) drag: Option<crate::sidebar::Drag>,
    /// The sidebar row under the pointer, which shows T3's pin, snooze and settle buttons.
    pub(crate) hovered_row: Option<ThreadId>,
    /// Boring-sidebar folders listing all their threads ("Show more"), by project id. Not kept
    /// across runs, as in T3.
    pub(crate) folder_show_all: std::collections::BTreeSet<String>,
    /// The timeline minimap's pointer, focus and what is on screen.
    pub(crate) minimap: Box<crate::timeline_minimap::Live>,
    /// The thread a Stop was asked for and when: its button reads "Stopping" until the run ends.
    pub(crate) stop_requested: Option<(ThreadId, f64)>,
    /// Ctrl+Tab's recent threads: the ones opened, and the list while Ctrl is held.
    pub(crate) recent: Box<crate::recent_threads::Recent>,
    /// Laid-out sidebar rows in window points, by key, for drops.
    pub(crate) row_rects: std::collections::HashMap<String, [f32; 4]>,
    /// What each sidebar row shown means to a drop, in order.
    pub(crate) sidebar_hits: std::cell::RefCell<Rc<Vec<crate::sidebar::RowHit>>>,
    /// Counts the times the threads or projects were read, and those something else that a
    /// sidebar row shows came in.
    pub(crate) lists_seq: u64,
    pub(crate) rows_seq: u64,
    /// Someone used a row of this state since it was last in front, so what it says about that
    /// is shown by the window.
    pub(crate) by_row: bool,
    /// What a row's action asks of the window ([`Self::tell_window`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) for_window: Vec<ForWindow>,
    /// T3's find bar, while open.
    pub(crate) find: Option<crate::find::Find>,
    /// Matches for the find query, cached against the query and the shown items.
    find_cache: std::cell::RefCell<Option<(String, u64, crate::find::Matches)>>,
    /// The palette's add-project mode (T3's "Local folder" browse view).
    pub(crate) browse: Option<Browse>,
    pub(crate) launching: bool,
    /// The setup stages of the worktree being made for the launch (T3's setup card).
    pub(crate) setup_card: Option<Box<ochre_wire::worktree_setup::WorktreeSetup>>,
    pub(crate) setup_next: f64,
    /// What the card was last asked for, so an answer for another subject is dropped.
    pub(crate) setup_asked: Option<ochre_wire::worktree_setup::SetupParams>,
    /// The second the card's elapsed times were last drawn at, and whether Details is open.
    pub(crate) setup_second: i64,
    pub(crate) setup_details: bool,
    /// Work locally was pressed: once the cancelled launch lands, the message goes out again
    /// in the project's own folder.
    pub(crate) launch_locally_after_cancel: bool,
    pub(crate) error: Option<String>,
    /// The rolled-back turn's prompt, back in the composer once the rewind lands.
    pub(crate) rollback_prompt: Option<String>,
    pub(crate) rollback_confirm: Option<TurnId>,
    pub(crate) rollback_in_flight: Option<TurnId>,
    /// The thread whose rewind may restore files, as the host answered when its dialog opened.
    pub(crate) restore_isolated: Option<(ThreadId, bool)>,
    /// The host's predicted next message for the threads asked about.
    pub(crate) suggestions:
        std::collections::HashMap<ThreadId, ochre_wire::threads::PromptSuggestion>,
    /// The thread whose prediction was last asked for.
    pub(crate) suggestion_asked: Option<ThreadId>,
    pub(crate) rollback_error: Option<String>,
    pub(crate) diffs: BTreeMap<String, DiffCache>,
    pub(crate) diff_panel: Option<DiffPanel>,
    /// The panel's last source per thread, for this session (T3 keeps it per thread).
    pub(crate) diff_sources: std::collections::HashMap<ThreadId, DiffSource>,
    /// The scope picked last in the panel's menu (Changes, Uncommitted or Latest turn); threads
    /// with no pick of their own open on it (T3's `defaultScope`).
    pub(crate) diff_default: Option<DiffSource>,
    /// The toolbar's whitespace toggle; `None` follows the setting (T3's session store).
    pub(crate) diff_whitespace_override: Option<bool>,
    /// The toolbar's line wrapping; T3's `wordWrap` starts on.
    pub(crate) diff_wrap: bool,
    pub(crate) terminal_open: bool,
    pub(crate) terminal_height: f32,
    /// Each thread's terminals and groups (T3's terminal UI state).
    pub(crate) terminal_layouts: crate::terminals::Layouts,
    /// The selected thread's terminal screens.
    pub(crate) terminal_panes: crate::terminals::Panes,
    /// The terminal whose close is waiting on "Close terminal …?".
    pub(crate) terminal_close_confirm: Option<String>,
    /// The thread details card's project actions (T3's project scripts).
    pub(crate) actions: crate::actions::Actions,
    pub(crate) settings_open: bool,
    /// The settings sub-page shown (index into `settings_view::PAGES`).
    pub(crate) settings_page: usize,
    pub(crate) provider_status: BTreeMap<ProviderKind, ochre_wire::providers::ProviderStatus>,
    /// The first-run Welcome page, while it is open.
    pub(crate) welcome: Option<Box<crate::welcome::WelcomePage>>,
    pub(crate) settings: Settings,
    pub(crate) settings_edits: SettingsEdits,
    pub(crate) settings_error: Option<String>,
    /// `settings` as last read or written: the difference is what the person changed.
    pub(crate) settings_shown: Box<Settings>,
    /// What the reset arrows go back to: Ochre's own values, or in a browser that keeps its
    /// changes to itself the desktop's.
    pub(crate) defaults: Box<Settings>,
    /// Settings writes the host has not answered yet: while one is out, the window's own copy
    /// is the newer one.
    pub(crate) settings_writes: usize,
    pub(crate) permission_select_open: bool,
    pub(crate) reveal_webhook_token: bool,
    pub(crate) endpoint: Option<EndpointInfo>,
    pub(crate) reveal_endpoint_token: bool,
    pub(crate) archived: Vec<ThreadSummary>,
    pub(crate) draft_provider: ProviderKind,
    /// With an added ACP agent as the draft's provider: which one.
    pub(crate) draft_provider_instance: Option<String>,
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
    /// The refs of what was open before, shown while they are listed again.
    pub(crate) known_refs: std::collections::VecDeque<crate::branches::Refs>,
    pub(crate) branch_picker: Option<crate::branches::BranchPicker>,
    pub(crate) workspace_menu_open: bool,
    /// A branch switch or create is running.
    pub(crate) branch_busy: bool,
    /// The result line of the last "Import from T3 Code".
    pub(crate) import_status: Option<String>,
    pub(crate) start: crate::start_screen::Start,
    /// A T3 Code import is running.
    pub(crate) importing: bool,
    pub(crate) header_menu_open: bool,
    pub(crate) rename: Option<ThreadId>,
    pub(crate) rename_edit: TextEdit,
    pub(crate) delete_confirm: Option<ThreadId>,
    /// State of the settings parity features (dialogs, editors).
    pub(crate) extra: Box<crate::settings_dialogs::Extra>,
    /// A page's link to its host, and the messages that wait for it.
    pub(crate) outage: Box<crate::outage::Outage>,
    /// The window's layout, and what only a narrow one keeps.
    pub(crate) phone: Box<crate::layout::Phone>,
    /// The page is drawn on the CPU for good (`cpu_canvas.rs`).
    pub(crate) cpu_canvas: bool,

    /// The sidebar draft row under the pointer.
    pub(crate) hovered_draft: Option<String>,
    /// The sidebar's search field has the keyboard, and the recent search picked with arrows.
    pub(crate) search_focused: bool,
    pub(crate) recent_search: Option<usize>,
    /// The pointer is over them: pressing one takes the field's focus first.
    pub(crate) recent_hover: bool,
    /// The "Link pull request" dialog, while open.
    pub(crate) link_pr: Option<Box<crate::link_pr_ui::LinkPr>>,
    /// Files are being dragged over the sidebar (T3's "Drop folders to add projects").
    pub(crate) sidebar_drop: bool,
    /// T3's second question on delete: the thread, its project, and the worktree only it uses.
    pub(crate) delete_worktree: Option<LeftWorktree>,
    /// Worktree cleanup settings: a "Delete now" sweep running, and the Advanced and Last run
    /// folds.
    pub(crate) cleanup_pending: bool,
    /// Settings' offer to reclaim the database's freed pages.
    pub(crate) database_notice: Box<crate::database_notice_ui::DatabaseNotice>,
    /// The project the settings pages show and change (`None`: every project; T3's scope).
    pub(crate) settings_project: Option<ProjectId>,
    pub(crate) project_name_edit: TextEdit,
    pub(crate) icon_picker: Option<crate::projects::IconPicker>,
    pub(crate) favicon_picker: Option<crate::projects::FaviconPicker>,
    pub(crate) remove_project_confirm: Option<ProjectId>,
    /// Threads without a project: whether this home allows them, and their project.
    pub(crate) scratch: crate::scratch_ui::Scratch,
    pub(crate) triage: crate::triage_ui::Triage,
    pub(crate) server_editor: Option<crate::tools_ui::ServerEditor>,
    /// Settings → Providers: the Add provider dialog, and each added ACP agent's text fields.
    pub(crate) acp_add: Option<crate::acp_ui::AcpAdd>,
    pub(crate) acp_edits: BTreeMap<String, [TextEdit; 4]>,
    /// Each added agent's (ready, version, why not), checked with the providers.
    pub(crate) acp_status: BTreeMap<String, (bool, Option<String>, Option<String>)>,
    /// Each provider's sign-in, by target key; the method picked on its Account row; a sign-out
    /// waiting for its yes.
    pub(crate) auth_states: std::collections::HashMap<String, ochre_wire::auth::AuthState>,
    pub(crate) auth_method_picks: std::collections::HashMap<String, String>,
    pub(crate) auth_sign_out_confirm: Option<String>,
    /// Antigravity's runtime installation, its key and project fields, and the remove dialog.
    pub(crate) antigravity_install: ochre_wire::antigravity::InstallState,
    /// `tools_list` answers, read once per render path; cleared when the settings, the catalog or
    /// a thread's own switches may have changed.
    pub(crate) tools_cache: crate::client_calls::ToolsCache,
    pub(crate) repository_cache: crate::client_calls::RepositoryCache,
    pub(crate) antigravity_edits: [TextEdit; 3],
    pub(crate) antigravity_remove_confirm: bool,
    /// The code a Google code sign-in waits for.
    pub(crate) auth_code_edit: TextEdit,
    /// T3's Usage page.
    pub(crate) usage_page: crate::usage_page::UsagePage,
    /// The pull request page (and the pull requests open in a thread's panel).
    pub(crate) pr: Box<crate::pr_page::PrPage>,
    pub(crate) pr_panel_refs: BTreeMap<String, ochre_wire::pr_page_ops::PageRef>,
    /// The issues page, the issues open in a thread's panel and the tracker settings.
    pub(crate) issues: Box<crate::issue_page::IssuePage>,
    /// Settings > Source control: the host tokens.
    pub(crate) source_hosts: Box<crate::source_hosts_ui::SourceHostsUi>,
    pub(crate) workflows: Box<crate::workflows_ui::WorkflowsPage>,
    /// Maintenance's Diagnostics sub-page.
    pub(crate) diagnostics: Box<crate::diagnostics_ui::DiagnosticsPage>,
    /// The thread details card's Machine load block.
    pub(crate) machine_load: Box<crate::machine_load::MachineLoad>,
    /// The thread details card's Servers block.
    pub(crate) servers: Box<crate::servers_ui::Servers>,
    /// The right panel's Browser tabs: web views, address bar, empty state.
    pub(crate) browser: Box<crate::browser_ui::Browser>,
    /// The sidebar's machine-pressure notice.
    pub(crate) pressure_notice: Box<crate::pressure_notice::PressureNotice>,
    /// The thread chip under the pointer in a sent message, with its rectangle (T3's hover card).
    pub(crate) chip_hover: Option<(ThreadId, [f32; 4])>,
    /// When the elapsed labels of working threads next redraw.
    pub(crate) working_tick_at: f64,
    /// When the working subagents' elapsed labels next redraw.
    pub(crate) subagent_tick_at: f64,
    /// `/usage-limits`'s panel: the provider and its limits when asked.
    /// Diagrams showing their code (`scope#index`), and the one expanded.
    pub(crate) diagram_code: std::collections::HashSet<String>,
    /// The system's dark mode as the last frame saw it.
    pub(crate) system_dark: std::cell::Cell<bool>,
    pub(crate) app_icon: crate::app_icon::AppIcon,
    /// The font families last given to the text system.
    pub(crate) applied_families: Option<(String, String)>,
    /// The Typography family fields (interface, prompt, code, terminal) and the last edit.
    pub(crate) font_edits: [TextEdit; 4],
    /// The installed-font pickers beside the font rows' family fields.
    pub(crate) font_pickers: Box<[rune_kit::ComboboxState; 4]>,
    /// The Changes diff's comparison target search.
    pub(crate) diff_base_combo: Box<rune_kit::ComboboxState>,
    /// T3's "Checkout pull request" dialog, opened from the branch picker.
    pub(crate) pr_checkout: Option<Box<crate::pr_checkout_dialog::PrCheckout>>,
    pub(crate) font_edit_at: Option<(usize, f64)>,
    /// A thread details block being dragged: its id and how far.
    pub(crate) details_drag: Option<(String, f32)>,
    /// The sidebar row layout dialog, and the chip being dragged in it ((line, index), travel).
    pub(crate) row_layout_open: bool,
    /// T3's theme editor, its import dialog, and the theme a Remove waits on.
    pub(crate) theme_draft: Option<Box<crate::theme_editor::ThemeDraft>>,
    pub(crate) theme_import: Option<Box<crate::theme_editor::ImportDialog>>,
    pub(crate) theme_remove: Option<String>,
    /// T3's Keybindings settings page.
    pub(crate) keybindings_page: Box<crate::keybindings_ui::Page>,
    pub(crate) row_layout_drag: Option<((usize, usize), (f32, f32))>,
    pub(crate) diagram_expanded: Option<String>,
    /// T3's "Save plan to workspace" dialog.
    pub(crate) plan_save: Option<Box<crate::plan_card::PlanSave>>,
    /// The chat view's own controls (copy ticks, folds, forks).
    pub(crate) chat: Box<crate::message_actions::ChatState>,
    pub(crate) follow: crate::timeline_follow::TimelineFollow,
    /// Each added agent's Native sessions row and custom model field.
    pub(crate) acp_sessions: std::collections::HashMap<String, crate::acp_ui::SessionsView>,
    pub(crate) acp_custom_model_edits: std::collections::HashMap<String, TextEdit>,
    /// Scheduled tasks: the New/Edit dialog, the deliveries dialog (task, delivery opened) and
    /// a delete or rotate waiting for its yes (what, task).
    pub(crate) schedule_editor: Option<crate::schedules_ui::ScheduleEditor>,
    /// Settings > Sharing & access: the create-link dialog, the link just made and its error.
    pub(crate) access: Box<crate::access_ui::AccessPage>,
    pub(crate) schedule_deliveries: Option<(String, Option<String>)>,
    pub(crate) schedule_confirm: Option<(String, String)>,
    pub(crate) schedule_delivery_log: Vec<ochre_wire::scheduled::Delivery>,
    /// The thread whose "Tools" dialog is open.
    pub(crate) thread_tools: Option<ThreadId>,
    pub(crate) cleanup_advanced_open: bool,
    pub(crate) cleanup_last_run_open: bool,
    pub(crate) palette_open: bool,
    pub(crate) palette_query: TextEdit,
    pub(crate) palette_active: usize,
    /// Sub-views opened from the palette, innermost last; empty is the root.
    pub(crate) palette_view: Vec<crate::palette::View>,
    pub(crate) palette_error: Option<String>,
}

/// T3's `COMPOSER_TYPING_IDLE_MS`.
const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Wakes the poll once per `secs` from a stored deadline. A tick that asks for "`secs` from
/// now" on every poll piles up wakes, since each wake causes a poll that asks again, and two
/// such ticks keep a quiet window polling many times a second.
pub(crate) fn wake_every(clock: f64, next: &mut f64, secs: f64, tx: &mut Tx) {
    if clock >= *next {
        // On whole steps, so that everything that looks every second does so at once.
        *next = ((clock / secs).floor() + 1.0) * secs;
    }
    tx.wake_at(*next);
}

/// What `thread.copyReference` copies from the active right-panel tab.
pub(crate) struct SurfaceReference {
    pub(crate) value: String,
    /// The palette row's title and the toast's.
    pub(crate) palette: String,
    pub(crate) copied: String,
    pub(crate) keywords: &'static str,
}

/// What the window does with one of the client's updates.
pub(crate) fn incoming(update: ochre_client::ClientUpdate) -> Option<Incoming> {
    Some(match update {
        ochre_client::ClientUpdate::Committed(events) => {
            Incoming::Update(Update::Committed(events))
        }
        ochre_client::ClientUpdate::Summaries(ids) => Incoming::Summaries(ids),
        ochre_client::ClientUpdate::TextDelta {
            thread_id,
            turn_id,
            item_id,
            text,
        } => Incoming::Update(Update::TextDelta {
            thread_id,
            turn_id,
            item_id,
            text,
        }),
        ochre_client::ClientUpdate::OutputDelta {
            thread_id,
            turn_id,
            item_id,
            text,
        } => Incoming::Update(Update::OutputDelta {
            thread_id,
            turn_id,
            item_id,
            text,
        }),
        ochre_client::ClientUpdate::Reread(topic) => Incoming::Update(match topic {
            ochre_wire::Reread::Catalog => Update::Catalog,
            ochre_wire::Reread::Cleanup => Update::Cleanup,
            ochre_wire::Reread::ScheduledTasks => Update::ScheduledTasks,
            ochre_wire::Reread::Workflows => Update::Workflows,
            ochre_wire::Reread::AcpAuth(key) => Update::AcpAuth(key),
            ochre_wire::Reread::Antigravity => Update::Antigravity,
            ochre_wire::Reread::UsageLimits => Update::UsageLimits,
            ochre_wire::Reread::Themes => Update::Themes,
            ochre_wire::Reread::Keybindings => Update::Keybindings,
            ochre_wire::Reread::Settings => Update::Settings,
        }),
        ochre_client::ClientUpdate::PromptLink => Incoming::Update(Update::PromptLink),
        ochre_client::ClientUpdate::PromptSuggestion(id) => {
            Incoming::Update(Update::PromptSuggestion(id))
        }
        ochre_client::ClientUpdate::Reach => Incoming::Update(Update::Reach),
        ochre_client::ClientUpdate::Resync => Incoming::Resync,
        ochre_client::ClientUpdate::Slices => Incoming::Slices,
        // The replica caught up after a reconnect: read the lists again. The badge is 7.4.
        ochre_client::ClientUpdate::Connection(state) if state.is_connected() => Incoming::Resync,
        // The window says so while the link is down (`connection_ui`).
        ochre_client::ClientUpdate::Connection(_) => Incoming::ClientChanged,
        // Terminals, host jobs and topics have their own listeners.
        ochre_client::ClientUpdate::Terminal { .. }
        | ochre_client::ClientUpdate::TerminalFailed(_)
        | ochre_client::ClientUpdate::HostJob { .. }
        | ochre_client::ClientUpdate::Topic { .. } => return None,
    })
}

/// The themes every window of this program draws with: this computer's own, never those of a
/// machine it is paired with.
fn share_themes(platform: &dyn crate::platform::Platform, client: &ochre_client::Client) {
    if own_look(platform, client) {
        crate::theme::set_custom(&client.custom_themes());
    }
}

/// Whether the look, keys and microphone settings `client` gives are this computer's. A window on a
/// paired machine has them from [`AppState::parked`]; without that they would be the machine's, and
/// nothing of this computer follows those.
fn own_look(platform: &dyn crate::platform::Platform, client: &ochre_client::Client) -> bool {
    !platform.paired() || client.device().is_some()
}

/// Likewise the settings that hold for the whole program.
pub(crate) fn share_settings(
    platform: &dyn crate::platform::Platform,
    client: &ochre_client::Client,
    settings: &Settings,
) {
    if !own_look(platform, client) {
        return;
    }
    crate::theme::set_diff_scheme(settings.diffs.color_scheme);
    crate::diff_sources::set_files_collapsed(settings.diffs.files_collapsed);
    crate::shelf::set_working_shelf(settings.working_shelf);
    crate::shelf::set_snooze_presets(&settings.snooze_presets);
}

/// How many messages a frame takes in before the window is drawn.
const AT_ONCE: usize = 2_000;

impl AppState {
    /// The state of a window on a paired machine, whose looks, keys and microphone are `own`'s
    /// (this computer's). It never waits for the machine, which may be asleep.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn parked(
        client: ochre_client::Client,
        platform: std::sync::Arc<dyn crate::platform::Platform>,
        own: &ochre_client::Client,
    ) -> Self {
        client.show_on(own.clone());
        let mut state = Self::new(client, platform);
        state.come_to_front(false);
        state.unopened = true;
        state
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn come_to_front(&mut self, front: bool) {
        self.front = front;
        self.in_front
            .store(front, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn own_look(&self) -> bool {
        own_look(&*self.platform, &self.client)
    }

    pub(crate) fn new(
        client: ochre_client::Client,
        platform: std::sync::Arc<dyn crate::platform::Platform>,
    ) -> Self {
        let (sender, receiver) = channel();
        #[cfg(debug_assertions)]
        let debug_open_browser = platform.env("OCHRE_DEBUG_OPEN_BROWSER");
        let follow = client.preview_follow();
        let host_fs = crate::host_fs::HostFs::new(platform.clone(), &client);
        let source_hosts = crate::source_hosts_ui::SourceHostsUi::new(&client);
        let (projects, threads, all) = (
            client.list_projects(),
            client.list_threads(false),
            client.list_threads(true),
        );
        let archived = archived_of(all);
        let selected = threads
            .iter()
            .filter(|_| client.device().is_none())
            .find(|summary| crate::sidebar::listed(summary))
            .map(|summary| summary.thread.id.clone());
        let (thread_watch, thread) = match &selected {
            Some(id) => {
                let watch = client.watch(id);
                // Start-up, before the first frame exists: the window opens on its thread, as it opens
                // on its lists. A host that is slow shows the loading row instead.
                #[cfg(not(target_arch = "wasm32"))]
                client.thread_ready_blocking(id, std::time::Duration::from_secs(2));
                (Some(watch), client.thread(id))
            }
            None => (None, None),
        };
        if !platform.capabilities().local_files {
            client.keep_own_settings(crate::own_settings::read(&*platform));
        }
        let settings = client.settings();
        let client_defaults = client.default_settings();
        let custom_search_url = settings.browser.custom_search_url.clone();
        let acp_edits = crate::acp_ui::agent_edits(&settings.acp_agents);
        share_themes(&*platform, &client);
        share_settings(&*platform, &client, &settings);
        let (draft_provider, draft_model, draft_effort) = client.new_thread_model(None);
        let permission_mode = if ochre_wire::providers::capabilities(draft_provider)
            .permission_modes
            .contains(&settings.default_permission_mode)
        {
            settings.default_permission_mode
        } else {
            PermissionMode::Supervised
        };
        let mut picker_model = TextEdit::default();
        picker_model.replace_text(draft_model.as_deref().unwrap_or(""));
        let memory = crate::composer_memory::ComposerMemory::open(platform.clone());
        let terminal_layouts = crate::terminals::Layouts::open(platform.clone());
        let terminal_panes = crate::terminals::Panes::new(platform.clone());
        let mut state = Self {
            front: true,
            in_front: std::sync::Arc::new(true.into()),
            place: None,
            machine_name: None,
            fleet: None,
            machines_ui: Default::default(),
            later: Default::default(),
            times_left: 0,
            wants_window: false,
            notices: Vec::new(),
            unopened: false,
            thread_watch,
            live_session: None,
            fresh_armed: BTreeSet::new(),
            keep_history: BTreeSet::new(),
            skill_descriptions: None,
            thumbs: Default::default(),
            media: Default::default(),
            players: Default::default(),
            media_copy: None,
            html_rows: Default::default(),
            html_dialog: None,
            html_dialog_generation: 0,
            mcp_dialog: None,
            mcp_dialog_generation: 0,
            app_waiting: Vec::new(),
            html_stale_images: Vec::new(),
            snaps: Default::default(),
            voice: Box::new(crate::voice_ui::Voice::new(platform.data_dir())),
            read_aloud: Box::default(),
            lightbox: None,
            drop_hover: false,
            memory,
            back: Vec::new(),
            forward: Vec::new(),
            sidebar_hidden: false,
            details_popover: false,
            surfaces_open: false,
            launch_in_background: false,
            fanout: Box::default(),
            files: crate::files::Files::default(),
            file_drafts: Default::default(),
            side_chats: Box::default(),
            file_search: None,
            project_search: None,
            review_draft: None,
            cite_source: None,
            cite_editor: None,
            file_line_drag: None,
            git: Default::default(),
            repos: Default::default(),
            toasts: Vec::new(),
            notifier: Box::new(crate::notify_ui::Notifier::new(platform.clone())),
            window_focused: true,
            toast_seq: 0,
            links_attached: false,
            folder_prs: Default::default(),
            folder_pr_pending: false,
            writer_select_open: false,
            guide_select_open: false,
            project_scope: Vec::new(),
            scope_picker: None,
            selection: Box::default(),
            finds: Box::default(),
            family: Box::default(),
            #[cfg(test)]
            rt: None,
            client,
            host_fs,
            platform,
            sender,
            inbox: Some(receiver),
            wake: Arc::new(|| {}),
            handle: Arc::default(),
            screen_off: Default::default(),
            projects,
            threads,
            selected,
            thread,
            streaming: BTreeMap::new(),
            live_output: BTreeMap::new(),
            expanded: BTreeSet::from(["sidebar-working".to_owned()]),
            question_answers: std::collections::BTreeMap::new(),
            secret_inputs: Default::default(),
            secret_revealed: Default::default(),
            secret_errors: Default::default(),
            secret_busy: Default::default(),
            keys: Default::default(),
            question_picks: Default::default(),
            question_step: Default::default(),
            question_files: Default::default(),
            bg: Default::default(),
            dismissed_suggestions: Default::default(),
            question_folded: Default::default(),
            draft_project: None,
            permission_mode,
            main_composer: Box::new(crate::composer::ComposerState {
                picker: crate::composer::Picker {
                    model: picker_model,
                    options: draft_effort
                        .map(|effort| BTreeMap::from([("effort".to_owned(), effort)]))
                        .unwrap_or_default(),
                    ..Default::default()
                },
                ..Default::default()
            }),
            subject: Default::default(),
            search: TextEdit::default(),
            find: None,
            undo: None,
            clock: 0.0,
            snooze_custom: None,
            drag: None,
            hovered_row: None,
            folder_show_all: std::collections::BTreeSet::new(),
            minimap: Box::default(),
            stop_requested: None,
            recent: Box::default(),
            row_rects: std::collections::HashMap::new(),
            sidebar_hits: std::cell::RefCell::default(),
            lists_seq: 0,
            rows_seq: 0,
            by_row: false,
            #[cfg(not(target_arch = "wasm32"))]
            for_window: Vec::new(),
            find_cache: std::cell::RefCell::new(None),
            browse: None,
            launching: false,
            setup_card: None,
            setup_next: 0.0,
            setup_asked: None,
            setup_second: 0,
            setup_details: false,
            launch_locally_after_cancel: false,
            error: None,
            rollback_prompt: None,
            rollback_confirm: None,
            rollback_in_flight: None,
            restore_isolated: None,
            suggestions: std::collections::HashMap::new(),
            suggestion_asked: None,
            rollback_error: None,
            diffs: BTreeMap::new(),
            diff_panel: None,
            diff_sources: std::collections::HashMap::new(),
            diff_default: None,
            diff_whitespace_override: None,
            diff_wrap: settings.appearance.typography.word_wrap,
            terminal_open: false,
            terminal_height: match settings.panel_widths.terminal_height {
                0 => 280.0,
                saved => f32::from(saved),
            },
            terminal_layouts,
            terminal_panes,
            terminal_close_confirm: None,
            actions: crate::actions::Actions::default(),
            settings_open: false,
            settings_page: 0,
            provider_status: BTreeMap::new(),
            welcome: None,
            settings_edits: SettingsEdits::of(&settings, &settings),
            settings_shown: Box::new(settings.clone()),
            defaults: Box::new(client_defaults),
            settings,
            settings_error: None,
            settings_writes: 0,
            permission_select_open: false,
            reveal_webhook_token: false,
            endpoint: None,
            reveal_endpoint_token: false,
            archived,
            draft_provider,
            draft_provider_instance: None,
            draft_worktree: false,
            draft_base: None,
            draft_start_from_origin: false,
            draft_worktree_path: None,
            refs: None,
            known_refs: Default::default(),
            branch_picker: None,
            workspace_menu_open: false,
            branch_busy: false,
            import_status: None,
            start: Default::default(),
            importing: false,
            header_menu_open: false,
            rename: None,
            rename_edit: TextEdit::default(),
            delete_confirm: None,
            extra: Default::default(),
            outage: Default::default(),
            phone: Default::default(),
            cpu_canvas: false,

            hovered_draft: None,
            search_focused: false,
            recent_search: None,
            recent_hover: false,
            link_pr: None,
            sidebar_drop: false,
            delete_worktree: None,
            cleanup_pending: false,
            database_notice: Box::default(),
            settings_project: None,
            project_name_edit: TextEdit::default(),
            icon_picker: None,
            favicon_picker: None,
            remove_project_confirm: None,
            scratch: Default::default(),
            triage: Default::default(),
            server_editor: None,
            acp_add: None,
            acp_edits,
            acp_status: BTreeMap::new(),
            auth_states: Default::default(),
            auth_method_picks: Default::default(),
            auth_sign_out_confirm: None,
            antigravity_install: Default::default(),
            tools_cache: Default::default(),
            repository_cache: Default::default(),
            antigravity_edits: Default::default(),
            antigravity_remove_confirm: false,
            auth_code_edit: TextEdit::default(),
            usage_page: Default::default(),
            pr: Default::default(),
            pr_panel_refs: Default::default(),
            issues: Default::default(),
            source_hosts: Box::new(source_hosts),
            workflows: Default::default(),
            diagnostics: Default::default(),
            machine_load: Default::default(),
            servers: Default::default(),
            browser: {
                #[allow(unused_mut)]
                let mut browser = crate::browser_ui::Browser::default();
                browser.tools.custom_url.replace_text(&custom_search_url);
                browser.follow = Some(follow);
                #[cfg(debug_assertions)]
                {
                    browser.debug_open = debug_open_browser;
                }
                Box::new(browser)
            },
            pressure_notice: Default::default(),
            working_tick_at: 0.0,
            subagent_tick_at: 0.0,
            chip_hover: None,
            diagram_code: Default::default(),
            system_dark: Default::default(),
            app_icon: Default::default(),
            applied_families: None,
            font_edits: Default::default(),
            font_pickers: Default::default(),
            diff_base_combo: Default::default(),
            pr_checkout: None,
            font_edit_at: None,
            details_drag: None,
            row_layout_open: false,
            theme_draft: None,
            theme_import: None,
            theme_remove: None,
            keybindings_page: Default::default(),
            row_layout_drag: None,
            diagram_expanded: None,
            plan_save: None,
            chat: Default::default(),
            follow: Default::default(),
            acp_sessions: Default::default(),
            acp_custom_model_edits: Default::default(),
            schedule_editor: None,
            access: Default::default(),
            schedule_deliveries: None,
            schedule_confirm: None,
            schedule_delivery_log: Vec::new(),
            thread_tools: None,
            cleanup_advanced_open: false,
            cleanup_last_run_open: false,
            palette_open: false,
            palette_query: TextEdit::default(),
            palette_active: 0,
            palette_view: Vec::new(),
            palette_error: None,
        };
        state.follow_link();
        state.sync_snooze_edits();
        state.sync_instances();
        state.extra.cli_path = crate::cli_path::CliPath::new(state.platform.path_offer());
        crate::shelf::pin_now(state.platform.env("OCHRE_UI_SNOOZE_NOW"));
        crate::usage::pin_same_day(state.platform.env("OCHRE_UI_SAME_DAY"));
        crate::view::pin_settle_marks(state.platform.env("OCHRE_UI_SETTLE_MARKS"));
        let pinned = state.platform.env("OCHRE_UI_PHONE");
        state.phone.pinned = pinned.as_deref().map(crate::layout::parse_pinned);
        state.refresh_endpoint();
        state.refresh_editors();
        state.probe_scratch();
        if let Some(model) = state
            .thread
            .as_ref()
            .and_then(|thread| thread.summary.thread.model.as_deref())
        {
            state.main_composer.picker.model.replace_text(model);
        }
        if let Some(thread) = &state.thread {
            state.main_composer.picker.options = thread.summary.thread.model_options.clone();
        }
        state.load_draft();
        state.refresh_live_session();
        state.restore_side_tabs();
        state.sync_diffs();
        state.sync_profile_names();
        state
    }

    pub(crate) fn setup(&mut self, wake: Waker) {
        let wake = crate::screen_sleep::quiet(
            wake,
            self.handle.clone(),
            self.screen_off.clone(),
            self.in_front.clone(),
        );
        self.wake = wake.clone();
        self.host_fs.tell(self.sender.clone(), wake.clone());
        #[cfg(target_arch = "wasm32")]
        crate::page::listen_for_drops(self.sender.clone(), wake.clone());
        self.probe_start();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.answer_ssh_here();
            self.read_machines(|_, _| {});
        }
        // The thread the window opens on: later ones are asked about when they are picked.
        self.sync_refs(false);
        #[cfg(target_arch = "wasm32")]
        self.listen_for_moves();
        self.load_source_secrets();
        self.workflows_refresh();
        self.refresh_usage_requests(|_| {});
        self.sync_snap_shot_hook();
        // A window with no web views of its own (a browser page) must not claim the roles that
        // drive them: the host would send the agents' browser jobs to a window that cannot run them.
        if self.platform.capabilities().web_views {
            let (preview, html) = (
                self.agent_browser_host(wake.clone()),
                self.html_capture_host(wake.clone()),
            );
            crate::host_runner::HostRunner::start(
                self.client.clone(),
                preview,
                html,
                &*self.platform,
            );
        }
        self.warn_settings_recovered();
        // A slice the client keeps (settings, reports) was read again: paint what it holds now.
        let mut slices = self.client.listen();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let handle = self.handle.clone();
        self.spawn(async move {
            loop {
                match slices.recv().await {
                    Ok(
                        update @ (ochre_client::ClientUpdate::Reread(_)
                        | ochre_client::ClientUpdate::Reach),
                    ) => {
                        let mapped = incoming(update);
                        if sender.send(Incoming::ClientChanged).is_err()
                            || mapped.is_some_and(|m| sender.send(m).is_err())
                        {
                            break;
                        }
                        wake();
                    }
                    Ok(ochre_client::ClientUpdate::Terminal {
                        thread_id,
                        terminal_id,
                    }) => {
                        let update = Update::Terminal {
                            thread_id,
                            terminal_id,
                        };
                        if sender.send(Incoming::Update(update)).is_err() {
                            break;
                        }
                        wake();
                    }
                    Ok(ochre_client::ClientUpdate::TerminalFailed(message)) => {
                        if sender.send(Incoming::TerminalWriteFailed(message)).is_err() {
                            break;
                        }
                        wake();
                    }
                    Ok(update) => {
                        let piece = matches!(update, ochre_client::ClientUpdate::TextDelta { .. });
                        if let Some(message) = incoming(update) {
                            if sender.send(message).is_err() {
                                break;
                            }
                            match handle.get().filter(|_| piece) {
                                Some(handle) => handle.update_if(|state, tx| {
                                    let clock = state.clock;
                                    state.poll(clock, tx)
                                }),
                                None => wake(),
                            }
                        }
                    }
                    // A listener that fell behind reads everything again.
                    Err(RecvError::Lagged(_)) => {
                        if sender.send(Incoming::Resync).is_err() {
                            break;
                        }
                        wake();
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// The seconds beside "Working" count while a thread does. Nothing else redraws the window
    /// for them.
    fn working_elapsed_tick(&mut self, tx: &mut Tx) -> bool {
        if !self.is_running()
            && self.sent_to(self.selected.as_ref()).next().is_none()
            && self
                .threads
                .iter()
                .all(|s| s.activity == ThreadActivity::Idle)
        {
            return false;
        }
        let due = self.clock >= self.working_tick_at;
        wake_every(self.clock, &mut self.working_tick_at, 1.0, tx);
        due
    }

    /// Takes in what happened; `true` when the window has to be drawn again.
    pub(crate) fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let menu = self.dismiss_stale_menu(tx);
        let machines = self.machines_tick(clock, tx);
        (self.take_in(clock, tx) || menu || machines) && !self.screen_off.get()
    }

    fn take_in(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.clock = clock;
        let browser = self.browser_pump();
        // The interface and code fonts follow Typography (T3's `--font-sans` / `--font-mono`).
        if self.own_look() {
            ochre_i18n::ensure_language(&self.settings.language);
        }
        let families = crate::theme::families(
            &self.settings.appearance.typography,
            &ochre_i18n::active_locale(),
        );
        if self.applied_families.as_ref() != Some(&families) {
            tx.set_font_families(families.0.clone(), families.1.clone());
            self.applied_families = Some(families);
        }
        // A typed family applies 400 ms after the last keystroke (T3's debounce).
        if let Some((slot, at)) = self.font_edit_at
            && clock - at >= 0.4
        {
            self.font_edit_at = None;
            self.commit_font(slot);
        } else if let Some((_, at)) = self.font_edit_at {
            tx.wake_at(at + 0.4);
        }
        let mut changed =
            browser | self.sync_review_annotations() | self.sync_file_gaps() | self.welcome_latch();
        if !self.links_attached {
            self.links_attached = true;
            self.drain_prompt_links(tx);
            changed = true;
        }
        changed |= self.welcome_terminal_tick(clock, tx);
        changed |= self.theme_search_tick(tx);
        changed |= self.worktree_setup_tick(clock, tx);
        changed |= self.process_monitor_tick(clock, tx);
        changed |= self.machine_load_tick(tx);
        changed |= self.servers_tick(tx);
        changed |= self.voice_tick(clock, tx);
        changed |= self.read_aloud_tick(clock, tx);
        changed |= self.outage_tick(tx);
        changed |= self.phone_tick(tx);
        changed |= self.quit_tick(clock, tx);
        changed |= self.stop_key_tick(tx);
        self.closing_tick(clock, tx);
        changed |= self.proactive_tick(tx);
        changed |= self.timeline_follow_tick(tx);
        changed |= self.question_wait_tick(tx);
        changed |= self.stream_filter_tick(tx);
        changed |= self.broadcast_tick();
        changed |= self.players_tick(clock, tx);
        self.media_copy_tick(tx);
        changed |= self.a11y_tick(tx);
        changed |= self.access_tick(tx);
        changed |= self.browser_tick(tx);
        changed |= self.terminal_hover_tick(clock, tx);
        changed |= self.html_rows_tick();
        changed |= self.html_dialog_tick();
        changed |= self.mcp_dialog_tick();
        self.html_images_sweep();
        changed |= self.pressure_notice_tick(tx);
        changed |= self.subagent_elapsed_tick(tx);
        changed |= self.working_elapsed_tick(tx);
        changed |= self.sent_tick(tx);
        changed |= self.pr_page_tick(clock, tx);
        changed |= self.pr_detail_tick(clock, tx);
        changed |= self.issue_page_tick(clock, tx);
        self.issue_linked_tick(clock, tx);
        self.issue_settings_tick();
        self.background_tick(tx);
        changed |= self.repos_tick(tx);
        if let Some(at) = self.git_tick() {
            tx.wake_at(at);
        }
        self.keybindings_warning_tick();
        changed |= self.recent_tick();
        changed |= self.setting_scroll_tick(tx);
        changed |= self.stop_watch_tick(tx);
        changed |= self.background_work_tick(tx);
        changed |= self.thread_loading_tick(tx);
        changed |= self.workspace_tick();
        self.agent_servers_tick();
        let before = self.toasts.len();
        if let Some(at) = self.toast_tick() {
            tx.wake_at(at);
        }
        changed |= self.toasts.len() != before;
        if let Some(after) = self.notify_tick() {
            tx.wake_after(after);
            changed = true;
        }
        if self.undo.as_ref().is_some_and(|u| clock >= u.due) {
            self.undo = None;
            changed = true;
        }
        if let Some(undo) = &self.undo {
            tx.wake_at(undo.due);
        }
        // Wake when the next snooze comes due, so its row moves back on its own.
        if let Some(after) = self.next_snooze_end() {
            tx.wake_after(after);
        }
        self.drain(tx) || changed
    }

    /// When the first of the snoozes that still run ends.
    pub(crate) fn next_snooze(&self, now: ochre_core::Millis) -> Option<ochre_core::Millis> {
        self.threads
            .iter()
            .filter_map(|s| s.thread.shelf.snooze.as_ref()?.until)
            .filter(|at| *at > now)
            .min()
    }

    pub(crate) fn next_snooze_end(&self) -> Option<std::time::Duration> {
        let now = now_millis();
        let at = self.next_snooze(now)?;
        Some(std::time::Duration::from_millis((at - now) as u64 + 50))
    }

    /// Takes in the messages that came. True when one changed what is drawn.
    pub(crate) fn drain(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        let Some(inbox) = self.inbox.take() else {
            return changed;
        };
        let mut refresh = false;
        for left in (0..AT_ONCE).rev() {
            let Some(message) = self.next_message(&inbox) else {
                break;
            };
            if left == 0 {
                // A host that never stops talking must not keep the window from being drawn.
                (self.wake)();
            }
            match &message {
                Incoming::Update(Update::Settings | Update::Catalog) => self.clear_host_reads(),
                Incoming::Update(Update::Committed(events)) => {
                    self.tools_cache.clear();
                    if events.iter().any(|e| {
                        matches!(
                            e,
                            ochre_core::Event::ProjectCreated { .. }
                                | ochre_core::Event::ProjectDeleted { .. }
                                | ochre_core::Event::ProjectUpdated { .. }
                                | ochre_core::Event::ThreadUpserted { .. }
                                | ochre_core::Event::ThreadDeleted { .. }
                        )
                    }) {
                        self.repository_cache.clear_projects();
                    }
                    if events.iter().any(|e| {
                        matches!(
                            e,
                            ochre_core::Event::ProjectCreated { .. }
                                | ochre_core::Event::ProjectUpdated { .. }
                        )
                    }) {
                        self.reread_repositories();
                    }
                }
                _ => {}
            }
            match message {
                Incoming::Update(Update::Committed(events)) => {
                    changed = true;
                    refresh = true;
                    self.notify_committed(&events);
                    for event in events.iter() {
                        if let Event::TurnsRemoved {
                            thread_id,
                            turn_ids,
                        } = event
                        {
                            self.invalidate_turn_diffs(thread_id, turn_ids);
                        }
                    }
                    // An editor dialog's text starts in its answer field.
                    for event in events.iter() {
                        if let Event::RequestUpserted { request } = event
                            && request.decision.is_none()
                            && let ochre_core::RequestKind::Questions { questions } = &request.kind
                        {
                            for q in questions {
                                if let Some(initial) = &q.initial_answer {
                                    self.question_answers
                                        .entry(Self::answer_key(&request.id, &q.question))
                                        .or_insert_with(|| TextEdit::new(initial.clone()));
                                }
                            }
                        }
                    }
                }
                Incoming::WorkflowChipTitle(run_id, title) => {
                    changed = true;
                    self.workflow_chip_title(run_id, title);
                }
                Incoming::Summaries(ids) => {
                    changed = true;
                    refresh = true;
                    self.notify_summaries(ids);
                }
                Incoming::Resync => {
                    self.follow_link();
                    changed = true;
                    refresh = true;
                    self.notify_resync();
                }
                Incoming::Update(Update::TextDelta {
                    thread_id,
                    turn_id: _,
                    item_id,
                    text,
                }) => {
                    changed |= self.stream_piece(thread_id, item_id, &text, tx);
                }
                Incoming::Update(Update::OutputDelta {
                    thread_id,
                    item_id,
                    text,
                    ..
                }) => {
                    changed = true;
                    let entry = self
                        .live_output
                        .entry(item_id)
                        .or_insert_with(|| StreamingText {
                            thread_id,
                            text: String::new(),
                            at: ochre_core::time::Instant::now(),
                            flushed: false,
                            wake: 0.0,
                        });
                    entry.text.push_str(&text);
                    entry.at = ochre_core::time::Instant::now();
                    entry.flushed = false;
                    // A noisy command keeps its tail: the row shows no more than a screenful.
                    if entry.text.len() > LIVE_OUTPUT_CAP {
                        let mut cut = entry.text.len() - LIVE_OUTPUT_CAP;
                        while !entry.text.is_char_boundary(cut) {
                            cut += 1;
                        }
                        entry.text.drain(..cut);
                    }
                }
                Incoming::Update(Update::Workflows) => {
                    self.workflows_refresh();
                    changed = true;
                }
                Incoming::Update(Update::ScheduledTasks) => {
                    let client = self.client.clone();
                    self.ask_then(async move { client.refresh().await }, |state, ()| {
                        state.load_deliveries();
                    });
                    changed = true;
                }
                Incoming::Update(Update::Catalog) => {
                    let client = self.client.clone();
                    self.ask_then(async move { client.refresh().await }, |_, ()| {});
                    changed = true;
                }
                Incoming::Update(Update::Cleanup) => changed = true,
                Incoming::Update(Update::PromptSuggestion(id)) => {
                    self.ask_suggestion(id);
                    changed = true;
                }
                Incoming::PromptLinks(urls) => {
                    for url in urls {
                        self.open_prompt_link(&url, tx);
                    }
                    changed = true;
                }
                Incoming::RestoreIsolated(id, value) => {
                    self.restore_isolated = Some((id, value));
                    changed = true;
                }
                Incoming::Suggestion(id, suggestion) => {
                    match suggestion {
                        Some(suggestion) => self.suggestions.insert(id, suggestion),
                        None => self.suggestions.remove(&id),
                    };
                    changed = true;
                }
                Incoming::SoleWorktree(thread_id, sole) => {
                    changed = true;
                    let ask = sole.and_then(|sole| {
                        let path = sole.path?;
                        let project = self
                            .threads
                            .iter()
                            .chain(self.archived.iter())
                            .find(|s| s.thread.id == thread_id)
                            .map(|s| s.thread.project_id.clone())?;
                        let on_delete = self.settings.cleanup_for(project.as_str()).on_delete;
                        (!on_delete).then_some((project, path, sole.unsaved))
                    });
                    match ask {
                        Some((project, path, unsaved)) => {
                            self.delete_worktree = Some(LeftWorktree {
                                thread_id,
                                project,
                                path,
                                unsaved,
                            });
                        }
                        None => self.delete_thread_now(thread_id, None),
                    }
                }
                Incoming::Update(Update::PromptLink) => {
                    self.drain_prompt_links(tx);
                    changed = true;
                }
                #[cfg(target_arch = "wasm32")]
                Incoming::PageDrag(over) => {
                    changed = true;
                    self.drop_hover = over && self.takes_page_drop();
                }
                #[cfg(target_arch = "wasm32")]
                Incoming::PageDropped(files) => {
                    changed = true;
                    self.drop_hover = false;
                    if self.takes_page_drop() {
                        self.attach_page_files(files);
                    }
                }
                // A page starts before its host has said anything, so its settings come now. The
                // desktop window has read them before its first frame.
                Incoming::Slices => {
                    self.link_is_current();
                    if !self.platform.capabilities().local_files {
                        changed = true;
                        self.clear_host_reads();
                        if self.settings_writes == 0 {
                            self.adopt_settings();
                        }
                        share_themes(&*self.platform, &self.client);
                        // What the break cut off is read again.
                        self.sync_refs(true);
                        self.diffs
                            .retain(|_, diff| !matches!(diff.load, DiffLoad::Failed(_)));
                        refresh = true;
                    }
                }
                Incoming::MessageLeft(id) => {
                    changed = true;
                    self.message_left(id);
                }
                Incoming::SendSettled(id, taken) => {
                    changed = true;
                    self.send_settled(id, taken);
                }
                Incoming::LaunchHeld => {
                    changed = true;
                    self.launching = false;
                    self.drop_sent(None);
                }
                Incoming::MessageDone(id, delivery) => {
                    changed = true;
                    self.message_done(id, delivery);
                }
                Incoming::HostFsRead => {
                    changed = true;
                    if self.browse.as_ref().is_some_and(|b| b.listing) {
                        self.refresh_browse();
                    }
                }
                Incoming::ClientChanged => {
                    self.follow_link();
                    changed = true;
                    self.access.read_at = f64::NEG_INFINITY;
                    if self.scratch.id.is_none() {
                        self.probe_scratch();
                    }
                }
                Incoming::CleanupDone(report) => {
                    changed = true;
                    self.cleanup_pending = false;
                    if let Some(failure) = report.as_ref().and_then(|r| {
                        r.entries
                            .iter()
                            .find(|e| e.outcome == ochre_wire::cleanup::CleanupOutcome::Failed)
                    }) {
                        self.toast(
                            t!("Cleanup failed"),
                            Some(failure.reason.clone()),
                            true,
                            ochre_wire::source_control::Cta::None,
                        );
                    }
                }
                Incoming::Settings(apply) => {
                    apply(self);
                    changed = true;
                }
                Incoming::WithTx(apply) => {
                    apply(self, tx);
                    changed = true;
                }
                Incoming::Done => changed = true,
                Incoming::SideChatStarted {
                    parent,
                    result,
                    restore,
                } => {
                    changed = true;
                    self.side_chat_started(parent, result, restore, tx);
                }
                Incoming::SideChatDiscarded(id) => {
                    changed = true;
                    self.side_chat_discarded(&id);
                }
                Incoming::SideChatDeleted { id, result } => {
                    changed = true;
                    self.side_chat_deleted(id, result);
                }
                Incoming::SideChatFailed { id, error } => {
                    changed = true;
                    self.side_chat_failed(id, error);
                }
                Incoming::AcpSearch(result) => {
                    self.acp_searched(result);
                    changed = true;
                }
                Incoming::AcpAdded { agent_id, result } => {
                    self.acp_added(agent_id, result);
                    changed = true;
                }
                Incoming::Update(Update::Keybindings) => {
                    let client = self.client.clone();
                    self.ask_then(async move { client.refresh().await }, |_, ()| {});
                    changed = true
                }
                Incoming::Update(Update::UsageLimits | Update::Reach) => changed = true,
                Incoming::Update(Update::Themes | Update::Settings) => {
                    self.reread_settings(|state| {
                        share_themes(&*state.platform, &state.client);
                    });
                    changed = true;
                }
                Incoming::Update(Update::Antigravity) => {
                    self.load_antigravity_state(|state| {
                        if !state.antigravity_install.installing() {
                            state.check_provider(ProviderKind::Antigravity, false);
                        }
                    });
                    changed = true;
                }
                Incoming::Update(Update::AcpAuth(key)) => {
                    self.refresh_auth(&key);
                    changed = true;
                }
                Incoming::AcpSessions {
                    agent_id,
                    result,
                    toast,
                } => {
                    self.acp_sessions_listed(agent_id, result, toast);
                    changed = true;
                }
                Incoming::ComposerLimits(pane) => {
                    self.as_pane(&pane, |state| state.composer_limits_read());
                    changed = true;
                }
                Incoming::TraceDiagnostics { seq, data } => {
                    self.trace_diagnostics_loaded(seq, *data);
                    changed = true;
                }
                Incoming::ProcessRead => {
                    self.process_read_done();
                    changed = true;
                }
                Incoming::ProcessSignaled {
                    start_time_ms,
                    signal,
                    result,
                } => {
                    self.process_signaled(start_time_ms, signal, result);
                    changed = true;
                }
                Incoming::ServerStopped(result) => {
                    self.server_stopped(result);
                    changed = true;
                }
                Incoming::BrowserEvent(tab, event) => {
                    self.browser_event(&tab, event, tx);
                    changed = true;
                }
                Incoming::BrowserPending(tab) => self.browser_pending(&tab),
                Incoming::McpAppPage(generation, asks) => {
                    self.mcp_page_asked(generation, asks, tx);
                    changed = true;
                }
                Incoming::Annotate { tab, seq, step } => {
                    self.annotate_step(&tab, seq, step, tx);
                    changed = true;
                }
                Incoming::AgentBrowser(job) => {
                    self.agent_browser_job(*job);
                    changed = true;
                }
                Incoming::HtmlCapture(job) => self.html_capture_job(*job),
                Incoming::HtmlDialog { generation, event } => {
                    self.html_dialog_event(generation, event, tx);
                    changed = true;
                }
                Incoming::McpApp { generation, event } => {
                    self.mcp_app_event(generation, event, Some(tx));
                    changed = true;
                }
                Incoming::HtmlSnapshot { key, result } => {
                    self.html_snapshot_ready(key, result);
                    changed = true;
                }
                Incoming::ProfileDataKept(name) => {
                    self.profile_data_kept(&name);
                    changed = true;
                }
                Incoming::TraceIdCopyDone(cell) => {
                    self.trace_id_copy_done(cell);
                    changed = true;
                }
                Incoming::PlanSaved(result) => {
                    self.plan_saved(result);
                    changed = true;
                }
                Incoming::CopyTickDone(key) => {
                    self.copy_tick_done(key);
                    changed = true;
                }
                Incoming::ForkFromTurnDone { key, from, result } => {
                    self.fork_from_turn_done(&key, from, result, tx);
                    changed = true;
                }
                Incoming::Usage { seq, result } => {
                    self.usage_loaded(seq, result);
                    changed = true;
                }
                Incoming::Pr(reply) => {
                    self.pr_reply(*reply);
                    changed = true;
                }
                Incoming::Issue(reply) => {
                    self.issue_reply(*reply);
                    changed = true;
                }
                Incoming::AcpRemoved => {
                    self.reload_acp_agents();
                    changed = true;
                }
                Incoming::SecretAnswered {
                    item_id,
                    result,
                    typed,
                } => {
                    changed = true;
                    self.secret_busy.remove(&item_id.to_string());
                    if let Err(e) = result {
                        self.secret_inputs.extend(typed);
                        self.secret_errors.insert(item_id.to_string(), e);
                    }
                }
                Incoming::Toast { title, description } => {
                    changed = true;
                    self.toast(
                        title,
                        description,
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
                Incoming::ThreadDeleted(failed) => {
                    if let Some((path, message)) = failed {
                        changed = true;
                        self.toast(
                            t!("Failed to delete worktree"),
                            Some(t!(
                                "Could not remove {path}. {message}",
                                path = path.as_str(),
                                message = message.as_str()
                            )),
                            true,
                            ochre_wire::source_control::Cta::None,
                        );
                    }
                }
                Incoming::Update(Update::Terminal {
                    thread_id,
                    terminal_id,
                }) => {
                    changed = true;
                    if thread_id.as_str() == ochre_wire::SETUP_THREAD_ID {
                        self.welcome_terminal_updated(&terminal_id);
                    } else if thread_id.as_str() == ochre_wire::AUTH_THREAD_ID {
                        self.refresh_terminal(&terminal_id);
                    } else {
                        self.terminal_updated(&thread_id, &terminal_id, tx);
                    }
                }
                Incoming::TerminalSelected {
                    pane,
                    text,
                    start,
                    end,
                    then,
                } => {
                    changed = true;
                    self.terminal_selected(&pane, text, start, end, then, tx);
                }
                Incoming::TerminalWriteFailed(message) => {
                    changed = true;
                    self.terminal_write_failed(&message);
                }
                Incoming::SetupTerminal { id, state } => {
                    changed = true;
                    self.welcome_terminal_opened(&id, state);
                }
                Incoming::TriagePrepared(result) => {
                    changed = true;
                    self.triage_prepared(result, tx);
                    refresh = true;
                }
                Incoming::TriageSlow => {
                    changed = true;
                    self.triage_slow();
                }
                Incoming::TriageCopiedDone => {
                    changed = true;
                    self.triage_copied_done();
                }
                Incoming::ScratchStarted(result) => {
                    changed = true;
                    self.scratch_started(result);
                    refresh = true;
                }
                Incoming::ProjectTurned { title, result } => {
                    changed = true;
                    self.project_turned(title, result);
                    refresh = true;
                }
                Incoming::LinkCloned { link, result } => {
                    changed = true;
                    self.link_cloned(&link, result, tx);
                }
                Incoming::LinkCheckedOut(done) => {
                    changed = true;
                    self.link_checked_out(*done);
                }
                Incoming::ProjectCreated(result) => {
                    changed = true;
                    match result {
                        Ok(project_id) => {
                            self.browse = None;
                            self.palette_open = false;
                            self.palette_view.clear();
                            self.error = None;
                            self.projects = self.read_projects();
                            self.lists_changed();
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
                Incoming::Voice(message) => {
                    changed = true;
                    self.voice_message(*message, tx);
                }
                Incoming::SnapShotPressed => self.snap_shot_pressed(),
                Incoming::SnapShotTaken(result) => {
                    changed = true;
                    self.snap_shot_taken(*result);
                }
                Incoming::Attached(pane, target, result) => {
                    changed = true;
                    self.as_pane(&pane, |state| state.attached(target, result));
                }
                Incoming::ProviderStatus(status) => {
                    changed = true;
                    let claude = status.provider == ProviderKind::ClaudeCode;
                    self.chat.refreshing.remove(&status.provider);
                    self.provider_status.insert(status.provider, status);
                    if claude {
                        self.check_provider_updates(false);
                    }
                }
                Incoming::HostPower(host) => self.host_power_read(host),
                Incoming::ProviderUpdate {
                    kind,
                    manual,
                    result,
                } => {
                    changed = true;
                    self.provider_update_checked(kind, manual, result);
                }
                Incoming::ProviderUpdated { total, results } => {
                    changed = true;
                    self.provider_updated(total, results);
                }
                Incoming::ImportFinished(done) => {
                    changed = true;
                    self.t3_imported(done);
                }
                Incoming::WelcomeScan { seq, result } => {
                    changed = true;
                    self.welcome_scanned(seq, result);
                }
                Incoming::WelcomeImported(outcome) => {
                    changed = true;
                    self.welcome_imported(*outcome);
                }
                Incoming::ThreadLaunched { result, prompt } => {
                    changed = true;
                    self.launching = false;
                    let in_background = std::mem::take(&mut self.launch_in_background);
                    match result {
                        // T3's composer.sendBackground: the draft stays open.
                        Ok(_) if in_background => {
                            self.error = None;
                            refresh = true;
                        }
                        Ok(thread_id) => {
                            if self.front {
                                self.recent.record(&self.place, &thread_id);
                            }
                            self.sent_launched(&thread_id);
                            let files_root = self.files_root();
                            self.selected = Some(thread_id);
                            self.draft_project = None;
                            self.move_file_drafts(&files_root);
                            self.focus_draft();
                            self.error = None;
                            refresh = true;
                        }
                        Err(error) => {
                            self.drop_sent(None);
                            if self.cs().edit.text.is_empty() {
                                self.cs_mut().fill(&prompt);
                            }
                            if error.ends_with(ochre_wire::worktree_setup::CANCELLED) {
                                // A cancelled setup is not an error; Work locally sends again.
                                self.error = None;
                                if std::mem::take(&mut self.launch_locally_after_cancel) {
                                    self.draft_worktree = false;
                                    self.draft_worktree_path = None;
                                    self.send_as(SendAs {
                                        in_background,
                                        ..SendAs::default()
                                    });
                                }
                            } else {
                                self.error = Some(error);
                            }
                        }
                    }
                }
                Incoming::FanoutLanded(landed) => {
                    changed = true;
                    refresh = true;
                    self.landed(*landed);
                }
                Incoming::RollbackFinished { turn_id, result } => {
                    changed = true;
                    self.rollback_in_flight = None;
                    match result {
                        Ok(()) => {
                            self.rollback_confirm = None;
                            self.rollback_error = None;
                            // T3: the prompt returns to the composer.
                            self.restore_rolled_back();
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
                    changed |= self.diff_loaded(scope, signature, result, tx);
                }
                Incoming::CommitsLoaded { thread_id, result } => {
                    changed = true;
                    self.commits_loaded(thread_id, result);
                }
                // A read of another workspace's file of the same name shows nothing here.
                Incoming::FileRead { root, .. } | Incoming::FileReloaded { root, .. }
                    if root != self.files_root() => {}
                Incoming::FileRead { path, result, .. } => {
                    changed = true;
                    let reveal = self.files.views.get(&path).and_then(|v| v.reveal);
                    self.file_read(path.clone(), result);
                    // A match opened before its file loaded: show its line now.
                    if let Some(line) = reveal {
                        tx.scroll_into_view(format!("{path}:{line}"));
                    }
                }
                Incoming::FileReloaded {
                    path,
                    saves,
                    result,
                    ..
                } => {
                    changed = true;
                    if self
                        .files
                        .views
                        .get(&path)
                        .is_some_and(|v| v.saves != saves)
                    {
                        self.spawn_read(path, true);
                    } else {
                        self.file_reloaded(path, result);
                    }
                }
                Incoming::ContentFound { key, result } => {
                    changed = true;
                    self.content_found(key, result);
                }
                Incoming::MentionsFound {
                    pane,
                    query,
                    entries,
                } => {
                    changed = true;
                    self.cs_mut_of(&pane).mention_search = Some((query, entries));
                }
                Incoming::PullRequestsFound {
                    pane,
                    query,
                    result,
                } => {
                    changed = true;
                    self.cs_mut_of(&pane).pr_search = Some((query, result));
                }
                Incoming::TitlesRegenerated(outcomes) => {
                    changed = true;
                    self.titles_regenerated(&outcomes);
                }
                Incoming::LinkPrDone(result) => {
                    changed = true;
                    self.link_pr_done(result);
                }
                Incoming::Family {
                    thread,
                    asked,
                    requests,
                } => {
                    changed = true;
                    self.family_arrived(thread, asked, requests);
                }
                Incoming::MessageHits { key, matches } => {
                    changed = true;
                    self.message_hits_arrived(key, matches);
                }
                Incoming::FilesFound { query, entries } => {
                    changed = true;
                    self.file_search = Some((query, entries));
                }
                Incoming::SaveDue { edit } => self.save_due(edit),
                Incoming::BrowserCapture(done) => {
                    changed = true;
                    self.capture_done(done);
                }
                Incoming::Repos(loaded) => {
                    changed = true;
                    self.repos_loaded(loaded);
                }
                Incoming::RepoAdded(result) => {
                    changed = true;
                    self.add_folder_done(result);
                }
                Incoming::GitStatus { cwd, status } => {
                    changed = true;
                    self.git_status_loaded(cwd, status);
                }
                Incoming::OpenThread(id) => {
                    changed = true;
                    self.notify_activated(id, tx);
                }
                Incoming::OpenRaised(id) => {
                    changed = true;
                    self.select_thread(id, tx);
                }
                Incoming::EditorOpened(result) => {
                    changed = true;
                    self.editor_opened(result);
                }
                Incoming::SetupRead(subject, found) => {
                    changed |= self.setup_read(subject, found);
                }
                Incoming::ThemeSearched { seq, result } => {
                    changed = true;
                    self.theme_searched(seq, result);
                }
                Incoming::ThemeInstalled(result) => {
                    changed = true;
                    self.theme_installed(*result);
                }
                Incoming::GitProgress(p) => {
                    changed = true;
                    self.git_progress(p);
                }
                Incoming::GitDone { result, message } => {
                    changed = true;
                    self.git_done(result, message);
                }
                Incoming::GitPulled(result) => {
                    changed = true;
                    self.git_pulled(result);
                }
                Incoming::GitInit(result) => {
                    changed = true;
                    self.git_initialized(result);
                }
                Incoming::GitPublished(result) => {
                    changed = true;
                    self.published(result);
                }
                Incoming::FolderPr { cwd, pr } => {
                    changed = true;
                    self.folder_pr_pending = false;
                    self.folder_prs.insert(cwd, (self.clock, pr));
                    self.rows_seq += 1;
                }
                Incoming::PrDetail { number, detail } => {
                    changed = true;
                    self.pr_detail_loaded(number, detail);
                }
                Incoming::GitLogin(login) => {
                    changed = true;
                    self.github_login_loaded(login);
                }
                Incoming::GitNamespaces(list) => {
                    changed = true;
                    self.publish_namespaces_loaded(list);
                }
                Incoming::FileSaved { id, result } => {
                    changed = true;
                    self.file_saved(id, result);
                }
                Incoming::TreeLoaded { files } => {
                    changed = true;
                    self.files.refreshing = false;
                    self.tree_loaded(files);
                }
                Incoming::ActionsSaved { result, close } => {
                    changed = true;
                    if result.is_ok() {
                        refresh = true;
                    }
                    self.actions_saved(result, close);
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
                Incoming::PrThreadCheckout {
                    mode,
                    project,
                    result,
                } => {
                    changed = true;
                    self.pr_thread_checkout_done(mode, project, result);
                }
            }
        }
        self.inbox = Some(inbox);
        if refresh {
            self.refresh();
        }
        changed
    }

    /// The threads or projects were read again: the sidebar's list is made anew.
    pub(crate) fn lists_changed(&mut self) {
        self.lists_seq += 1;
        self.rows_seq += 1;
    }

    pub(crate) fn refresh(&mut self) {
        self.projects = self.read_projects();
        self.sync_scratch_id();
        let all = self.read_threads(true);
        self.threads = all.iter().filter(|s| !s.thread.archived).cloned().collect();
        self.archived = archived_of(all);
        self.lists_changed();
        self.probe_start();
        self.sync_thread_watch();
        let view = self.selected.as_ref().and_then(|id| self.read_view(id));
        if let (Some(old), Some(new)) = (&self.thread, &view)
            && old.summary.thread.id == new.summary.thread.id
        {
            self.main_composer.picker.follow_model(
                old.summary.thread.model.as_deref(),
                new.summary.thread.model.as_deref(),
            );
        } else if let Some(new) = &view
            && self.main_composer.picker.provider_pick.is_none()
        {
            // It was opened before it was here: the composer still names another thread's model.
            let picker = &mut self.main_composer.picker;
            let now = &new.summary.thread;
            picker
                .model
                .replace_text(now.model.as_deref().unwrap_or(""));
            picker.options = now.model_options.clone();
        }
        self.thread = view;
        // A thread whose history has not arrived yet is loading, not gone.
        if self
            .selected
            .as_ref()
            .is_some_and(|id| self.thread.is_none() && !self.thread_exists(id))
        {
            self.selected = None;
            self.thread_watch = None;
            self.terminal_panes = crate::terminals::Panes::new(self.platform.clone());
        }
        self.refresh_live_session();
        self.load_workflow_chip_title();
        if self.selected != self.suggestion_asked {
            self.suggestion_asked.clone_from(&self.selected);
            if let Some(id) = self.selected.clone() {
                self.ask_suggestion(id);
            }
        }
        self.settle_provider_picks();
        if let Some(thread) = &self.thread {
            self.streaming.retain(|item_id, stream| {
                stream.thread_id != thread.summary.thread.id
                    || !thread.items.iter().any(|item| &item.id == item_id)
            });
            self.live_output.retain(|item_id, stream| {
                stream.thread_id != thread.summary.thread.id
                    || !thread.items.iter().any(|item| {
                        &item.id == item_id
                            && matches!(
                                &item.kind,
                                ochre_core::ItemKind::ToolCall {
                                    output: Some(_),
                                    ..
                                }
                            )
                    })
            });
        }
        self.refresh_side_chats();
        self.sync_workspace();
        self.sync_diffs();
        self.sync_refs(false);
        self.sync_family();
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
            Location::Thread(id) => self.thread_exists(id),
            Location::Draft(project) => self.projects.iter().any(|p| &p.id == project),
        }
    }

    /// Steps through history, skipping entries whose thread or project was deleted since.
    pub(crate) fn go_back(&mut self, tx: &mut Tx) {
        // A popup was the last step: back is the page behind it, as in T3.
        if self.popup_shown().is_some() {
            self.leave_popup(tx);
            return;
        }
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
        if self.popup_shown().is_some() {
            return;
        }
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
    pub(crate) fn shelve(&mut self, thread_id: ThreadId, action: ochre_wire::threads::ShelfAction) {
        if self.refuse_offline() {
            return;
        }
        // T3's `confirmThreadUnpin`: ask before a thread leaves the pinned section.
        if matches!(action, ochre_wire::threads::ShelfAction::Unpin)
            && self.settings.confirm_thread_unpin
        {
            self.extra.thread_confirm =
                Some(crate::settings_dialogs::ThreadConfirm::Unpin(thread_id));
            return;
        }
        self.shelve_now(thread_id, action);
    }

    pub(crate) fn shelve_now(
        &mut self,
        thread_id: ThreadId,
        action: ochre_wire::threads::ShelfAction,
    ) {
        use crate::shelf::UndoKind;
        use ochre_wire::threads::ShelfAction;
        if self.refuse_offline() {
            return;
        }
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
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .shelve(&thread_id, action)
                .await
                .map(|_| ())
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    /// What the undo notice names: the last action, on however many threads of whichever machines.
    pub(crate) fn undo_shown(&self) -> Option<(crate::shelf::UndoKind, usize)> {
        let undos = || {
            let states = self
                .places()
                .into_iter()
                .filter_map(|place| self.at(&place));
            states.filter_map(|state| state.undo.as_ref())
        };
        let kind = undos().max_by(|a, b| a.due.total_cmp(&b.due))?.kind;
        let threads = undos().filter(|u| u.kind == kind).map(|u| u.threads.len());
        Some((kind, threads.sum()))
    }

    /// Ctrl+Z on the notice: put every thread it names back as it was.
    pub(crate) fn undo_last(&mut self) {
        let Some((kind, _)) = self.undo_shown() else {
            return;
        };
        self.everywhere(|state| {
            if state.undo.as_ref().is_some_and(|undo| undo.kind == kind) {
                state.by_row |= !state.front;
                state.undo_own();
            } else {
                state.undo = None;
            }
        });
    }

    fn undo_own(&mut self) {
        if self.undo.is_none() || self.refuse_offline() {
            return;
        }
        let Some(undo) = self.undo.take() else {
            return;
        };
        let client = self.client.clone();
        self.spawn_unit(async move {
            for (thread_id, shelf) in undo.threads {
                if undo.kind == crate::shelf::UndoKind::Archived {
                    client
                        .set_archived(&thread_id, false)
                        .await
                        .map_err(|e| crate::client_calls::engine_text(&e))?;
                }
                client
                    .set_shelf(&thread_id, shelf)
                    .await
                    .map_err(|e| crate::client_calls::engine_text(&e))?;
            }
            Ok(())
        });
    }

    /// The pinned threads the sidebar shows, in order.
    pub(crate) fn pinned_shown(&self) -> Vec<ThreadId> {
        let now = now_millis();
        let mut pinned: Vec<&ThreadSummary> = self
            .threads
            .iter()
            .filter(|s| crate::shelf::place(s, now) == crate::shelf::Place::Pinned)
            .collect();
        pinned.sort_by_key(|s| s.thread.shelf.pin);
        // As listed: a group's threads together, where its first one stands.
        if self.client.thread_groups_enabled() {
            pinned = ochre_wire::thread_groups::adjacent(pinned, false);
        }
        pinned.into_iter().map(|s| s.thread.id.clone()).collect()
    }

    /// Pins `order` in that order; `moved` also wakes and un-settles (it was dragged in).
    fn set_pin_order(&mut self, order: Vec<ThreadId>, moved: Option<&ThreadId>) {
        if self.refuse_offline() {
            return;
        }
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
        let client = self.client.clone();
        self.spawn_unit(async move {
            for (thread_id, shelf) in changes {
                client
                    .set_shelf(&thread_id, shelf)
                    .await
                    .map_err(|e| crate::client_calls::engine_text(&e))?;
            }
            Ok(())
        });
    }

    /// T3's sidebar drop: pin at a place, back to Active (unpin, un-settle, wake), or settle.
    pub(crate) fn drop_thread(
        &mut self,
        thread_id: ThreadId,
        target: Option<crate::sidebar::Landing>,
        tx: &mut Tx,
    ) {
        use crate::shelf::{Place, UndoKind};
        use crate::sidebar::{Drop, GroupSlot};
        let now = now_millis();
        let Some(target) = target else {
            return;
        };
        let Some(summary) = self.threads.iter().find(|s| s.thread.id == thread_id) else {
            return;
        };
        let from = crate::shelf::place(summary, now);
        let before = summary.thread.shelf.clone();
        // A thread that comes back from Snoozed or Settled keeps its group wherever it lands.
        if matches!(from, Place::Pinned | Place::Active) {
            match target.group {
                GroupSlot::Keep => {}
                GroupSlot::Leave => self.set_groups(vec![thread_id.clone()], None),
                GroupSlot::Join(id) => {
                    let group = ochre_wire::thread_groups::listed(&self.threads)
                        .into_iter()
                        .find(|g| g.id == id);
                    if group.is_some() {
                        self.set_groups(vec![thread_id.clone()], group);
                    }
                }
            }
        }
        match target.drop {
            Drop::Project(project) => self.open_move_dialog(thread_id, Some(project), tx),
            Drop::Pinned(index) => {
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
            Drop::Active if from != Place::Active => {
                let mut shelf = before.woken().unpinned();
                if from == Place::Settled {
                    shelf = shelf.unsettled(now);
                }
                if before.pin.is_some() {
                    self.note_undo(UndoKind::Unpinned, thread_id.clone(), before);
                }
                let client = self.client.clone();
                self.spawn_unit(async move {
                    client
                        .set_shelf(&thread_id, shelf)
                        .await
                        .map_err(|e| crate::client_calls::engine_text(&e))
                });
            }
            Drop::Settled if from != Place::Settled => {
                self.shelve(thread_id, ochre_wire::threads::ShelfAction::Settle);
            }
            _ => {}
        }
    }

    /// Moves a pinned thread, or a group with its pinned threads, before the `index`-th pinned
    /// row.
    fn place_pinned(&mut self, moving: &[ThreadId], index: usize) {
        let order = self.pinned_shown();
        let index = index.min(order.len());
        let stays = |ids: &[ThreadId]| -> Vec<ThreadId> {
            ids.iter()
                .filter(|id| !moving.contains(id))
                .cloned()
                .collect()
        };
        let mut next = stays(&order[..index]);
        next.extend(order.iter().filter(|id| moving.contains(id)).cloned());
        next.extend(stays(&order[index..]));
        if next != order {
            self.set_pin_order(next, None);
        }
    }

    fn pinned_group(&self, group: &str) -> Vec<ThreadId> {
        self.pinned_shown()
            .into_iter()
            .filter(|id| self.group_of(id) == Some(group))
            .collect()
    }

    /// A dragged heading's drop: the whole group moves among the pinned rows.
    pub(crate) fn drop_group(&mut self, group: &str, target: Option<crate::sidebar::Landing>) {
        if let Some(crate::sidebar::Drop::Pinned(index)) = target.map(|t| t.drop) {
            let moving = self.pinned_group(group);
            self.place_pinned(&moving, index);
        }
    }

    /// Alt+Up and Alt+Down on a pinned row or heading: one place up or down, past a whole group
    /// or among the threads of its own. `false` when it has nowhere to go.
    pub(crate) fn move_pinned(&mut self, moved: crate::sidebar::Moved, up: bool) -> bool {
        let order = self.pinned_shown();
        let (moving, inside) = match moved {
            crate::sidebar::Moved::Group(group) => (self.pinned_group(group), None),
            crate::sidebar::Moved::Thread(id) => (vec![id.clone()], self.group_of(id)),
        };
        let Some(first) = order.iter().position(|id| moving.first() == Some(id)) else {
            return false;
        };
        let neighbour = if up {
            first.checked_sub(1)
        } else {
            Some(first + moving.len()).filter(|i| *i < order.len())
        };
        let Some(neighbour) = neighbour else {
            return false;
        };
        let theirs = self.group_of(&order[neighbour]);
        let target = if inside.is_some() {
            if theirs != inside {
                return false;
            }
            if up { neighbour } else { neighbour + 1 }
        } else {
            let same = |id: &&ThreadId| theirs.is_some() && self.group_of(id) == theirs;
            if up {
                let run = order[..=neighbour].iter().rev().take_while(same).count();
                neighbour + 1 - run.max(1)
            } else {
                neighbour + order[neighbour..].iter().take_while(same).count().max(1)
            }
        };
        self.place_pinned(&moving, target);
        true
    }

    fn group_of(&self, id: &ThreadId) -> Option<&str> {
        let summary = self.threads.iter().find(|s| &s.thread.id == id)?;
        summary.thread.group.as_ref().map(|g| g.id.as_str())
    }

    pub(crate) fn snooze_custom_commit(&mut self) {
        let Some((thread_id, edit)) = self.snooze_custom.take() else {
            return;
        };
        match crate::shelf::parse_custom(&edit.text, now_millis()) {
            Some(until) => {
                self.shelve(
                    thread_id,
                    ochre_wire::threads::ShelfAction::Snooze(Some(until)),
                );
                self.snooze_rest(until);
            }
            None => self.snooze_custom = Some((thread_id, edit)),
        }
    }

    /// The typed time counts for the threads picked on every machine; one of them has the dialog.
    pub(crate) fn snooze_custom_done(&mut self) {
        let now = now_millis();
        let asker = self.asker(|s| s.snooze_custom.is_some());
        let until = asker
            .and_then(|s| s.snooze_custom.as_ref())
            .and_then(|(_, edit)| crate::shelf::parse_custom(&edit.text, now));
        let Some(until) = until else { return };
        self.everywhere(|state| {
            state.by_row |= !state.front;
            if state.snooze_custom.is_some() {
                state.snooze_custom_commit();
            } else {
                state.snooze_rest(until);
            }
        });
    }

    pub(crate) fn select_thread(&mut self, thread_id: ThreadId, tx: &mut Tx) {
        // Opening a thread that woke from a snooze dismisses its "Woke".
        if let Some(summary) = self.threads.iter().find(|s| s.thread.id == thread_id)
            && crate::shelf::woke(summary, now_millis())
        {
            self.shelve(thread_id.clone(), ochre_wire::threads::ShelfAction::Wake);
        }
        self.remember(&Location::Thread(thread_id.clone()));
        self.show_thread(thread_id, tx);
    }

    fn show_thread(&mut self, thread_id: ThreadId, tx: &mut Tx) {
        self.find = None;
        // Picking a thread navigates to it, as in T3, even from a popup or a full page.
        self.close_popup();
        self.close_utility_page();
        self.keep_multi();
        self.notify_thread_opened(&thread_id);
        self.recent.record(&self.place, &thread_id);
        self.selected = Some(thread_id);
        self.main_composer.multi = None;
        self.load_draft();
        self.draft_project = None;
        self.sync_thread_watch();
        self.thread = self.selected.as_ref().and_then(|id| self.read_view(id));
        self.refresh_live_session();
        self.diff_panel = None;
        self.files = crate::files::Files::default();
        self.sync_workspace();
        self.restore_side_tabs();
        self.restore_browser_tabs();
        self.terminal_panes = crate::terminals::Panes::new(self.platform.clone());
        self.terminal_close_confirm = None;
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
            self.main_composer.picker.model.replace_text(model);
        }
        if let Some(thread) = &self.thread {
            self.main_composer
                .picker
                .model
                .replace_text(thread.summary.thread.model.as_deref().unwrap_or(""));
            self.main_composer.picker.options = thread.summary.thread.model_options.clone();
        }
        self.main_composer.picker.provider_pick = None;
        self.actions.menu_open = false;
        self.refresh_project_file();
        self.adopt_thread_terminals();
        self.cover_panels();
        if self.terminal_open {
            if self.terminal_layout().is_none_or(|l| l.count() == 0) {
                self.terminal_open = false;
            } else {
                self.open_thread_terminals();
            }
        }
        match self.opening_row() {
            Some(key) => {
                self.follow.open_at_row("timeline");
                tx.scroll_key_to(key, crate::view::OPENING_ANCHOR_OFFSET)
            }
            None => {
                self.follow.follow("timeline");
                tx.scroll_to_bottom_instant("timeline")
            }
        }
        self.focus_thread(tx);
    }

    /// T3's "Open threads at your last message": the row of the open thread's last message from
    /// the user, which the thread opens on when the setting is on.
    fn opening_row(&self) -> Option<String> {
        if !self.settings.open_threads_at_last_user_message {
            return None;
        }
        crate::view::last_user_row(self.thread.as_ref()?)
    }

    /// Leaves the open thread or draft for the list, a compact window's home. What was typed
    /// stays with it.
    pub(crate) fn show_list(&mut self, tx: &mut Tx) {
        if let Some(here) = self.location() {
            self.back.push(here);
            self.forward.clear();
        }
        self.find = None;
        self.keep_multi();
        self.main_composer.multi = None;
        self.selected = None;
        self.thread = None;
        self.draft_project = None;
        self.sync_thread_watch();
        self.load_draft();
        self.refresh_live_session();
        self.diff_panel = None;
        self.files = crate::files::Files::default();
        self.surfaces_open = false;
        self.details_popover = false;
        self.terminal_open = false;
        self.terminal_panes = crate::terminals::Panes::new(self.platform.clone());
        self.terminal_close_confirm = None;
        self.error = None;
        self.rollback_confirm = None;
        self.rollback_error = None;
        self.rename = None;
        self.branch_picker = None;
        self.workspace_menu_open = false;
        tx.blur();
    }

    /// A thread opens on its chat in a compact window, whatever its panels showed before.
    fn cover_panels(&mut self) {
        if self.compact() {
            self.files.hidden = true;
            self.surfaces_open = false;
            self.terminal_open = false;
            self.details_popover = false;
            self.phone.swipe = None;
        }
    }

    pub(crate) fn new_thread(&mut self, project_id: ProjectId) {
        self.remember(&Location::Draft(project_id.clone()));
        self.show_draft(project_id);
    }

    fn show_draft(&mut self, project_id: ProjectId) {
        self.extra.groups.draft = self.extra.groups.next.take();
        self.close_popup();
        self.close_utility_page();
        self.keep_multi();
        self.selected = None;
        self.thread = None;
        self.sync_thread_watch();
        self.draft_project = Some(project_id.clone());
        self.restore_multi();
        self.load_draft();
        self.draft_project = Some(project_id);
        self.draft_base = None;
        self.draft_start_from_origin = self.draft_project.as_ref().map_or(
            self.settings.new_worktrees_start_from_origin,
            |p| {
                self.settings
                    .for_project(p.as_str())
                    .new_worktrees_start_from_origin
            },
        );
        // T3's `defaultThreadEnvMode`: a new draft starts in a worktree when the project (or
        // the settings) say so.
        self.draft_worktree =
            self.draft_project
                .as_ref()
                .map_or(self.settings.default_thread_env_mode, |p| {
                    self.settings
                        .for_project(p.as_str())
                        .default_thread_env_mode
                })
                == ochre_wire::settings::ThreadEnvMode::Worktree;
        self.draft_worktree_path = None;
        self.branch_picker = None;
        self.workspace_menu_open = false;
        self.sync_refs(false);
        self.diff_panel = None;
        self.files = crate::files::Files::default();
        self.files.mutation = Some(crate::workspace_sync::Seen {
            thread: None,
            id: None,
        });
        self.restore_browser_tabs();
        self.cover_panels();
        self.terminal_panes = crate::terminals::Panes::new(self.platform.clone());
        self.error = None;
        self.rollback_confirm = None;
        self.rollback_error = None;
        self.rename = None;
        // A fresh draft starts from the saved defaults (as its project overrides them), as T3's
        // composer does.
        let defaults = match &self.draft_project {
            Some(p) => self.settings.for_project(p.as_str()),
            None => self.settings.clone(),
        };
        // T3's fallback model stands in while the default agent is out of usage.
        let (provider, model, effort) = self.client.new_thread_model(self.draft_project.as_ref());
        self.draft_provider = provider;
        // T3's default is full access; an agent without it starts supervised.
        self.permission_mode = if ochre_wire::providers::capabilities(provider)
            .permission_modes
            .contains(&defaults.default_permission_mode)
        {
            defaults.default_permission_mode
        } else {
            PermissionMode::Supervised
        };
        self.cs_mut()
            .picker
            .model
            .replace_text(model.as_deref().unwrap_or(""));
        self.cs_mut().picker.options.clear();
        if let Some(effort) = effort {
            self.cs_mut()
                .picker
                .options
                .insert("effort".to_owned(), effort);
        }
        self.extra.wanted_base = None;
        self.extra.draft_began = self.draft_setup();
        self.focus_draft();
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
        self.file_search = None;
        self.search_palette_files();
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
    pub(crate) fn open_browser(&mut self, clone_url: Option<String>) {
        self.palette_query
            .replace_text(crate::folders::initial_query(
                &self.settings.add_project_base_directory,
            ));
        self.host_fs.forget_folders();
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
        let path = crate::folders::expand(&self.host_fs, &dir);
        if path == browse.listed && !browse.listing {
            return;
        }
        browse.listed = path.clone();
        browse.listing = false;
        match path.map(|p| self.host_fs.folders(&p)) {
            Some(Some(Ok(names))) => {
                browse.names = names;
                browse.list_error = None;
            }
            Some(Some(Err(error))) => {
                browse.names.clear();
                browse.list_error = Some(error);
            }
            // The host was asked; `HostFsRead` looks again.
            Some(None) => {
                browse.names.clear();
                browse.list_error = None;
                browse.listing = true;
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
                if let Some(path) = crate::folders::target(&self.host_fs, &row.query) {
                    self.submit_folder(path);
                }
            }
            Some(row) => self.browse_set_query(row.query),
            None => match crate::folders::target(&self.host_fs, &self.palette_query.text) {
                Some(path) => self.submit_folder(path),
                None => {
                    if let Some(browse) = self.browse.as_mut() {
                        browse.error = Some(t!("Enter a full path, such as ~/projects/my-app."));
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
        if let Some(folder_for) = self.browse.as_ref().and_then(|b| b.folder_for.clone()) {
            self.use_folder(folder_for, path.to_string_lossy().into_owned());
            return;
        }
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
        self.spawn_project(async move |client: ochre_client::Client| {
            client
                .call::<ochre_wire::method::ProjectClone>(ochre_wire::projects::CloneParams {
                    url,
                    parent,
                    subdirectory: None,
                })
                .await
        });
    }

    fn create_named_project(&mut self, name: String) {
        self.palette_error = None;
        self.spawn_project(async move |client: ochre_client::Client| {
            client
                .call::<ochre_wire::method::ProjectNew>(ochre_wire::projects::NewParams { name })
                .await
        });
    }

    /// Runs a project-creating call off the UI thread; the result arrives as `ProjectCreated`.
    fn spawn_project<F>(&mut self, make: impl FnOnce(ochre_client::Client) -> F + Send + 'static)
    where
        F: Future<Output = Result<ochre_wire::projects::Created, ochre_client::ClientError>> + Send,
    {
        let client = self.client.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        self.spawn(async move {
            let result = make(client)
                .await
                .map(|created| created.project_id)
                .map_err(|error| crate::client_calls::engine_text(&error));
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
        let client = self.client.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        self.error = None;
        self.spawn(async move {
            let result = client
                .call::<ochre_wire::method::ProjectCreate>(ochre_wire::projects::CreateParams {
                    name,
                    root: root.to_string_lossy().into_owned(),
                    create_folder: true,
                })
                .await
                .map(|created| created.project_id)
                .map_err(|error| match &error {
                    ochre_client::ClientError::Wire(w) if w.code == "create-folder" => t!(
                        "Could not create {path}: {error}",
                        path = root.display().to_string(),
                        error = w.message.clone()
                    ),
                    other => crate::client_calls::engine_text(other),
                });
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

    /// The open thread's pending tool approval, which a typed message declines with feedback
    /// (T3's composer while an approval waits).
    pub(crate) fn pending_approval(&self) -> Option<RequestId> {
        self.view()?.requests.iter().find_map(|r| {
            (r.decision.is_none() && matches!(r.kind, ochre_core::RequestKind::ToolApproval { .. }))
                .then(|| r.id.clone())
        })
    }

    /// Whether the open thread's agent takes a typed message as the reason for a declined
    /// approval (T3's `supportsFeedback`: Claude does; the others only get the message after).
    pub(crate) fn approval_takes_feedback(&self) -> bool {
        self.thread_provider()
            .is_some_and(|(kind, _)| kind == ProviderKind::ClaudeCode)
    }

    /// Whether any agent can start a thread (T3's "Enable a provider in Settings").
    pub(crate) fn any_provider_enabled(&self) -> bool {
        ProviderKind::SUPPORTED
            .iter()
            .any(|k| self.settings.provider(*k).enabled)
    }

    /// Where the composer's draft belongs: the open thread, or the new-thread draft's project.
    pub(crate) fn draft_key(&self) -> Option<String> {
        match (self.subject_id(), &self.draft_project) {
            (Some(thread), _) => Some(thread.to_string()),
            (None, Some(project)) => Some(match &self.extra.groups.draft {
                Some(group) => format!("draft:{project}:group:{}", group.id),
                None => format!("draft:{project}"),
            }),
            _ => None,
        }
    }

    /// Shows the draft kept for the current location (T3 keeps one per thread).
    fn load_draft(&mut self) {
        let text = self
            .draft_key()
            .map(|key| self.memory.draft(&key))
            .unwrap_or_default();
        self.cs_mut().fill(&text);
        self.cs_mut().history = None;
        self.cs_mut().stash_open = false;
        self.cs_mut().reply_to = None;
        self.cs_mut().editing_queued = None;
    }

    /// Called on every composer edit: keeps the draft, and typing leaves history browsing.
    pub(crate) fn composer_changed(&mut self) {
        // T3 re-checks the length as the text changes while its alert shows.
        if self.cs().length_error.is_some() {
            let typed = crate::commands::serialize(&self.cs().edit);
            let excess = crate::composer_extras::excess_characters(&typed);
            self.cs_mut().length_error = (excess > 0).then_some(excess);
        }
        // T3's rich text composer: Markdown is drawn as it is typed.
        if self.settings.composer_rich_text {
            crate::md_marks::restyle(&mut self.cs_mut().edit);
        } else {
            crate::md_marks::clear(&mut self.cs_mut().edit);
        }
        // T3 closes the stash list on any prompt change.
        self.cs_mut().stash_open = false;
        self.cs_mut().command_active = 0;
        if let Some((_, token)) =
            crate::commands::trigger(&self.cs().edit.text, self.cs().edit.focus)
        {
            if let Some(query) = token.strip_prefix('@') {
                self.search_mentions(query.to_owned());
            } else if let Some(query) = token.strip_prefix('#') {
                self.search_pull_requests(query.to_owned());
            } else {
                self.load_skill_descriptions();
            }
        } else {
            self.cs_mut().command_dismissed = None;
        }
        self.cs_mut().attach_named();
        if let Some(key) = self.draft_key() {
            let text = self.cs().draft_text();
            self.memory.set_draft(&key, &text);
        }
        if self
            .cs()
            .history
            .as_ref()
            .is_some_and(|(_, recalled)| *recalled != self.cs().edit.text)
        {
            self.cs_mut().history = None;
        }
    }

    /// ↑/↓ through this thread's prompts (T3: from an empty composer, caret on the edge line).
    pub(crate) fn history_key(&mut self, up: bool) -> bool {
        let Some(thread) = self.view() else {
            return false;
        };
        let text = &self.cs().edit.text;
        let browsing = self.cs().history.as_ref().is_some_and(|(_, r)| r == text);
        if !(text.is_empty() && self.cs().pending.is_empty() || browsing)
            || !crate::composer_memory::caret_on_edge(text, self.cs().edit.focus, up)
        {
            return false;
        }
        let entries = crate::composer_memory::history(
            thread
                .items
                .iter()
                .filter(|i| {
                    !thread.turns.iter().any(|t| {
                        t.id == i.turn_id
                            && (t.waiting
                                || t.continuation && crate::task_news_ui::opens_turn(thread, i))
                    }) && crate::task_news_ui::notice(thread, i).is_none()
                })
                .filter_map(|i| match &i.kind {
                    ochre_core::ItemKind::UserMessage { text } => Some(text.clone()),
                    _ => None,
                }),
        );
        let position = self.cs().history.as_ref().map(|(p, _)| *p);
        let Some((next, recalled)) = crate::composer_memory::step(&entries, position, up) else {
            return false;
        };
        self.cs_mut().fill(&recalled);
        let shown = self.cs().edit.text.clone();
        self.cs_mut().history = next.map(|p| (p, shown));
        true
    }

    /// The command menu for what is being typed: the token's range and its rows.
    pub(crate) fn command_menu(
        &self,
    ) -> Option<(std::ops::Range<usize>, Vec<crate::commands::Entry>)> {
        let text = &self.cs().edit.text;
        let (range, token) = crate::commands::trigger(text, self.cs().edit.focus)?;
        if self.cs().command_dismissed.as_deref() == Some(token.as_str()) {
            return None;
        }
        if let Some(query) = token.strip_prefix('@') {
            self.workspace_root()?;
            let files = self
                .cs()
                .mention_search
                .as_ref()
                .filter(|(q, _)| q == query)
                .map(|(_, entries)| crate::commands::mention_entries(entries))
                .unwrap_or_default();
            let mut found = self.side_chat_mentions(query);
            found.extend(files);
            return Some((range, found));
        }
        if let Some(query) = token.strip_prefix('#') {
            return Some((range, self.pull_request_entries(query)));
        }
        let catalog = self.client.catalog().unwrap_or_default();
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
        let alone = text[range.end..].trim().is_empty() && at_start && self.cs().pending.is_empty();
        let has_messages = self.view().is_some_and(|t| !t.items.is_empty());
        // T3 offers `/usage-limits` for a provider whose limits it has.
        let mut commands = catalog.commands.clone();
        if self.composer_usage_provider().is_some_and(|p| {
            self.client
                .usage_limits()
                .get(&p)
                .is_some_and(|l| !l.windows.is_empty())
        }) && !commands.iter().any(|c| c == "usage-limits")
        {
            commands.push("usage-limits".into());
        }
        // T3's `showSkillsInSlashMenu`: off, skills only appear after `$`.
        let slash_skills = if token.starts_with('/') && !self.settings.show_skills_in_slash_menu {
            Vec::new()
        } else if token.starts_with(':') {
            // Only a skill with a file of its own on the host has text to insert.
            skills
                .into_iter()
                .filter(|(name, _)| descriptions.is_some_and(|d| d.contains_key(name)))
                .collect()
        } else {
            skills
        };
        let entries = crate::commands::entries(
            &token,
            at_start,
            alone,
            has_messages,
            &commands,
            &slash_skills,
            self.side_chat_menu(),
            token.starts_with('/') && self.fork_target().is_some(),
        );
        Some((range, entries))
    }

    /// Loads skill descriptions for the open project once a menu token appears.
    fn load_skill_descriptions(&mut self) {
        let root = self
            .view()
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
        // A window on another machine asks the host, which reads its own skills.
        if !self.platform.host_is_local() {
            self.skill_descriptions = Some((root.clone(), Default::default()));
            let (client, asked) = (self.client.clone(), root.clone());
            self.ask_then(
                async move { client.skill_descriptions(Some(&asked)).await },
                move |state, found| {
                    let current = state
                        .skill_descriptions
                        .as_ref()
                        .is_some_and(|(r, _)| *r == root);
                    if let (true, Ok(skills)) = (current, found) {
                        state.skill_descriptions =
                            Some((root, skills.descriptions.into_iter().collect()));
                    }
                },
            );
            return;
        }
        let descriptions =
            crate::commands::skill_descriptions(&*self.platform, std::path::Path::new(&root));
        self.skill_descriptions = Some((root, descriptions));
    }

    pub(crate) fn pick_command(&mut self, pick: crate::commands::Pick, tx: &mut Tx) {
        let Some((range, _)) = self.command_menu() else {
            return;
        };
        let token_start = range.start;
        if pick == crate::commands::Pick::Disabled
            || (pick == crate::commands::Pick::Fork && !self.pick_fork())
        {
            return;
        }
        // Edited in place, so chips already in the composer stay chips.
        match &pick {
            crate::commands::Pick::File(path) => {
                let name = path
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(path);
                self.cs_mut()
                    .edit
                    .replace_with_pill(range, crate::commands::file_link(path), name);
                self.cs_mut().edit.insert(" ");
            }
            crate::commands::Pick::Thread(element, label)
            | crate::commands::Pick::PullRequest(element, label) => {
                self.cs_mut()
                    .edit
                    .replace_with_pill(range, element.clone(), label);
                self.cs_mut().edit.insert(" ");
            }
            crate::commands::Pick::Insert(s) => {
                self.cs_mut().edit.set_selection(range.start, range.end);
                self.cs_mut().edit.insert(s);
            }
            crate::commands::Pick::SkillText(_) => {
                self.cs_mut().edit.set_selection(range.start, range.end);
                self.cs_mut().edit.insert("");
            }
            _ => {
                self.cs_mut().edit.set_selection(range.start, range.end);
                self.cs_mut().edit.insert("");
            }
        }
        self.composer_changed();
        self.cs_mut().command_active = 0;
        match pick {
            crate::commands::Pick::Model => self.toggle_picker(),
            crate::commands::Pick::Clear => self.arm_fresh(),
            crate::commands::Pick::Secret => {
                self.open_add_secret(tx);
                return;
            }
            crate::commands::Pick::SkillText(name) => self.insert_skill_text(name, token_start),
            crate::commands::Pick::Insert(_)
            | crate::commands::Pick::File(_)
            | crate::commands::Pick::Thread(..)
            | crate::commands::Pick::PullRequest(..)
            | crate::commands::Pick::Fork
            | crate::commands::Pick::Disabled => {}
        }
        tx.focus(self.ckey("composer"), false);
    }

    /// Up/Down/Enter/Tab/Esc while the command menu is open.
    pub(crate) fn command_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some((_, list)) = self.command_menu() else {
            return false;
        };
        match event.key {
            RuneKey::Up => {
                self.cs_mut().command_active = self.cs().command_active.saturating_sub(1);
                true
            }
            RuneKey::Down => {
                self.cs_mut().command_active =
                    (self.cs().command_active + 1).min(list.len().saturating_sub(1));
                true
            }
            RuneKey::Enter | RuneKey::Tab if !list.is_empty() => {
                let pick = list[self.cs().command_active.min(list.len() - 1)]
                    .pick
                    .clone();
                self.pick_command(pick, tx);
                true
            }
            RuneKey::Escape => {
                self.cs_mut().command_dismissed =
                    crate::commands::trigger(&self.cs().edit.text, self.cs().edit.focus)
                        .map(|(_, token)| token);
                true
            }
            _ => false,
        }
    }

    /// T3's `/clear`: arms the open thread; its next message starts a fresh session.
    pub(crate) fn arm_fresh(&mut self) {
        if let Some(thread_id) = self.subject_id() {
            self.fresh_armed.insert(thread_id);
        }
    }

    /// T3's idle compaction offer ("When you return"): a big context left idle past the
    /// prompt cache's life. Returns the context size.
    pub(crate) fn idle_compaction(&self) -> Option<u64> {
        let thread = self.view()?;
        let t = &thread.summary.thread;
        let context = t.context.as_ref()?;
        // The prompt cache's life as Claude reported it; T3's fallback is 70 minutes.
        let ttl = context
            .cache_ttl_ms
            .map_or(70 * 60_000, |ms| ms as ochre_core::Millis);
        let idle = now_ms() - context.at >= ttl;
        let off = self.settings.idle_compaction_for(t.provider)
            == ochre_wire::settings::IdleCompactionMode::Off;
        (t.provider == ProviderKind::ClaudeCode
            && !off
            && !self.is_running()
            && context.used >= 200_000
            && idle)
            .then_some(context.used)
    }

    /// Whether the next send compacts first (the offer, unless turned to "Keep").
    pub(crate) fn compacts_first(&self) -> bool {
        self.idle_compaction().is_some()
            && self
                .subject_id()
                .is_some_and(|t| !self.keep_history.contains(&t))
    }

    pub(crate) fn toggle_keep_history(&mut self) {
        if let Some(thread_id) = self.subject_id()
            && !self.keep_history.remove(&thread_id)
        {
            self.keep_history.insert(thread_id);
        }
    }

    /// T3's Ctrl+S: stash what's typed; with nothing typed, restore a lone entry or open the list.
    pub(crate) fn stash_key(&mut self) {
        let text = self.cs().draft_text().trim().to_owned();
        if self.keys_block_stash() {
            return;
        }
        if !text.is_empty() {
            if self.memory.stash(&text, now_ms()) {
                self.cs_mut().fill("");
                self.composer_changed();
                self.cs_mut().stash_open = false;
            } else {
                self.error = Some(t!("Stash is full"));
            }
        } else if self.memory.stash.len() == 1 {
            let id = self.memory.stash[0].id.clone();
            self.restore_stashed(&id);
        } else {
            self.cs_mut().stash_open = !self.cs().stash_open;
        }
    }

    pub(crate) fn restore_stashed(&mut self, id: &str) {
        if let Some(entry) = self.memory.take_stashed(id) {
            let typed = crate::commands::serialize(&self.cs().edit);
            self.cs_mut().fill_words_of(&entry.prompt, &typed);
            self.composer_changed();
        }
        self.cs_mut().stash_open = false;
    }

    pub(crate) fn delete_stashed(&mut self, id: &str) {
        self.memory.take_stashed(id);
        if self.memory.stash.is_empty() {
            self.cs_mut().stash_open = false;
        }
    }

    /// Whether a send while the turn runs steers (else queues); `opposite` is Ctrl+Enter.
    pub(crate) fn steers(&self, opposite: bool) -> bool {
        let steer = self.settings.follow_up == ochre_wire::settings::FollowUp::Steer;
        let capable = self
            .view()
            .is_some_and(|t| ochre_wire::providers::capabilities(t.summary.thread.provider).steer);
        capable && (steer != opposite)
    }

    /// Saves files from disk as attachments (picker, drop, pasted files). A browser page has no
    /// host paths: its files arrive as bytes (`attach_bytes`).
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn attach_paths(&mut self, _paths: Vec<PathBuf>) {}

    /// Saves files from disk as attachments (picker, drop, pasted files).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn attach_paths(&mut self, paths: Vec<PathBuf>) {
        self.platform.user_chose(&paths);
        let paths = self.without_folders_from_here(paths);
        let target = self.question_target();
        // T3 adds a dropped or pasted folder as an `@folder` reference instead of a file.
        let paths = if target.is_none() && paths.iter().any(|p| self.platform.is_dir(p)) {
            let (folders, files): (Vec<_>, Vec<_>) =
                paths.into_iter().partition(|p| self.platform.is_dir(p));
            self.insert_folder_mentions(folders);
            files
        } else {
            paths
        };
        // T3 in full access: a file over the limit goes in the message as its local path, which
        // the agent can read, instead of failing.
        let full_access = target.is_none()
            && self.platform.host_is_local()
            && self
                .view()
                .map_or(self.permission_mode, |t| t.summary.thread.permission_mode)
                == ochre_core::PermissionMode::FullAccess;
        let (oversized, paths): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| {
            full_access
                && self.platform.is_file(p)
                && self.platform.file_len(p).unwrap_or(0) > crate::attachments::MAX_FILE_BYTES
        });
        if !oversized.is_empty() {
            self.insert_folder_mentions(oversized);
        }
        if paths.is_empty() {
            return;
        }
        let client = self.client.clone();
        let platform = self.platform.clone();
        self.save_attachments(target, move || {
            paths
                .into_iter()
                .filter(|p| platform.is_file(p))
                .map(|path| {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let size = platform.file_len(&path).unwrap_or(0);
                    if size == 0 {
                        return Err(t!(
                            "''{name}'' is empty or could not be read.",
                            name = name.as_str()
                        ));
                    }
                    if size > crate::attachments::MAX_FILE_BYTES {
                        return Err(t!(
                            "''{name}'' is too large to attach.",
                            name = name.as_str()
                        ));
                    }
                    let bytes = platform.read(&path).map_err(|_| {
                        t!(
                            "''{name}'' is empty or could not be read.",
                            name = name.as_str()
                        )
                    })?;
                    let file = crate::client_calls::save_attachment(&client, &name, &bytes)?;
                    Ok(crate::attachments::Pending { file, name, size })
                })
                .collect()
        });
    }

    /// A folder of this computer means nothing to a host elsewhere, and its path is not that
    /// host's to know.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn without_folders_from_here(&mut self, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        if self.platform.host_is_local() {
            return paths;
        }
        let (folders, files): (Vec<_>, Vec<_>) =
            paths.into_iter().partition(|p| self.platform.is_dir(p));
        if !folders.is_empty() {
            self.toast(
                t!("Folders of this computer cannot be used on another machine"),
                None,
                false,
                ochre_wire::source_control::Cta::None,
            );
        }
        files
    }

    /// Saves in-memory bytes (a pasted image, a large paste) as an attachment.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn attach_bytes(&mut self, name: String, bytes: Vec<u8>) {
        let client = self.client.clone();
        let target = self.question_target();
        self.save_attachments(target, move || {
            let size = bytes.len() as u64;
            let file = crate::client_calls::save_attachment(&client, &name, &bytes)?;
            Ok(vec![crate::attachments::Pending { file, name, size }])
        });
    }

    /// The answer key of the open question that takes attachments: T3 swaps the composer's
    /// attach target to the question being answered.
    pub(crate) fn question_target(&self) -> Option<String> {
        let request = self.answering()?;
        let ochre_core::RequestKind::Questions { questions } = &request.kind else {
            return None;
        };
        let q = questions.get(self.question_step(request))?;
        Some(Self::answer_key(&request.id, &q.question))
    }

    /// The question the message box takes the answer of. One that arrives while a message is
    /// being typed waits for a pause (T3's `useComposerTypingGuard`), so that the rest of the
    /// message does not land in the answer.
    pub(crate) fn answering(&self) -> Option<&ochre_core::Request> {
        let request = self.view()?.requests.iter().find(|r| {
            r.decision.is_none() && matches!(r.kind, ochre_core::RequestKind::Questions { .. })
        })?;
        self.typing_left().is_none().then_some(request)
    }

    /// The step of a questions request that is shown.
    pub(crate) fn question_step(&self, request: &ochre_core::Request) -> usize {
        let ochre_core::RequestKind::Questions { questions } = &request.kind else {
            return 0;
        };
        let step = self.question_step.get(&request.id).copied().unwrap_or(0);
        step.min(questions.len().saturating_sub(1))
    }

    /// The person typed in the message box.
    pub(crate) fn note_typing(&mut self) {
        let thread = self.subject_id();
        self.cs_mut().typed = thread.map(|t| (t, ochre_core::time::Instant::now()));
    }

    /// How long a question still waits for the message being typed.
    fn typing_left(&self) -> Option<std::time::Duration> {
        let (thread, at) = self.cs().typed.as_ref()?;
        if self.subject_id().as_ref() != Some(thread) || self.cs().edit.text.trim().is_empty() {
            return None;
        }
        TYPING_PAUSE
            .checked_sub(at.elapsed())
            .filter(|left| !left.is_zero())
    }

    /// The keyboard follows from the draft to the answer, to the next one and back.
    fn move_box_focus(&mut self) -> bool {
        let now = self.question_target();
        if self.cs().answer_shown == now {
            return false;
        }
        let was = std::mem::replace(&mut self.cs_mut().answer_shown, now.clone());
        let left = match was {
            Some(key) => self.question_answers.get_mut(&key),
            None => Some(&mut self.cs_mut().edit),
        };
        // An answer that was sent is gone, and with it whether it had the keyboard.
        let focused = left.map(|edit| std::mem::take(&mut edit.focused));
        let edit = match now {
            Some(key) => self.question_answers.entry(key).or_default(),
            None => &mut self.cs_mut().edit,
        };
        edit.focused |= focused.unwrap_or(false);
        true
    }

    /// Shows a question that waited for a pause in the typing.
    pub(crate) fn question_wait_tick(&mut self, tx: &mut Tx) -> bool {
        let panes: Vec<_> = std::iter::once(None)
            .chain(self.side_views().map(|(id, _)| Some(id.clone())))
            .collect();
        let mut changed = false;
        for pane in panes {
            changed |= self.as_pane(&pane, |state| state.move_box_focus());
            changed |= self.as_pane(&pane, |state| {
                if state.cs().typed.is_none() {
                    return false;
                }
                if let Some(left) = state.typing_left() {
                    if state.question_open() {
                        tx.wake_at(state.clock + left.as_secs_f64() + 0.01);
                    }
                    return false;
                }
                state.cs_mut().typed = None;
                state.question_open()
            });
        }
        changed
    }

    /// Next question or Submit answer for the question in the message box.
    pub(crate) fn advance_answer(&mut self) {
        let Some(request) = self.answering() else {
            return;
        };
        let ochre_core::RequestKind::Questions { questions } = &request.kind else {
            return;
        };
        let texts = questions.iter().map(|q| q.question.clone()).collect();
        self.advance_question(request.id.clone(), texts);
    }

    /// Enter alone adds a line to the answer, as the send shortcut is set.
    pub(crate) fn answer_needs_modifier(&self) -> bool {
        let text = self
            .question_target()
            .and_then(|key| self.question_answers.get(&key))
            .map_or("", |edit| edit.text.as_str());
        self.settings.send_shortcut.requires_modifier(text)
    }

    /// The thread waits for an answer to a question, folded or not.
    pub(crate) fn question_open(&self) -> bool {
        self.view().is_some_and(|thread| {
            thread.requests.iter().any(|r| {
                r.decision.is_none() && matches!(r.kind, ochre_core::RequestKind::Questions { .. })
            })
        })
    }

    /// The files saved for a question's answer.
    pub(crate) fn question_pending(&self, key: &str) -> &[crate::attachments::Pending] {
        self.question_files.get(key).map_or(&[], Vec::as_slice)
    }

    /// Files saved for the subject composer join its pending ones, within T3's limits; with a
    /// `target` they belong to that question's answer, whose request shares the 100.
    pub(crate) fn attached(
        &mut self,
        target: Option<String>,
        result: Result<Vec<crate::attachments::Pending>, String>,
    ) {
        let slot = match target {
            Some(_) => None,
            None => self.cs_mut().slots.pop_front(),
        };
        let mut files = match result {
            Ok(files) => files,
            Err(error) => return self.say(error),
        };
        let (existing, used): (Vec<crate::attachments::Pending>, usize) = match &target {
            Some(key) => {
                let prefix = key.split('\u{1f}').next().unwrap_or_default().to_owned() + "\u{1f}";
                let used = self
                    .question_files
                    .iter()
                    .filter(|(k, _)| k.starts_with(&prefix))
                    .map(|(_, v)| v.len())
                    .sum();
                (self.question_pending(key).to_vec(), used)
            }
            None => (self.cs().pending.clone(), self.cs().pending.len()),
        };
        // T3's PROVIDER_SEND_TURN_MAX_ATTACHMENTS.
        let room = 100usize.saturating_sub(used);
        if files.len() > room {
            files.truncate(room);
            self.say(t!(
                "You can attach up to 100 files per message or question response."
            ));
        }
        // T3's 80 MiB budget for a message's images.
        const IMAGES_MAX: u64 = 80 * 1024 * 1024;
        let mut images: u64 = existing.iter().filter(|p| p.image()).map(|p| p.size).sum();
        let mut over = false;
        files.retain(|f| {
            if !f.image() {
                return true;
            }
            if images + f.size > IMAGES_MAX {
                over = true;
                return false;
            }
            images += f.size;
            true
        });
        if over {
            self.say(t!(
                "Images can total up to 80 MiB per message or question response. Use smaller images or send fewer at once."
            ));
        }
        match target {
            Some(key) => self
                .question_files
                .entry(key)
                .or_default()
                .append(&mut files),
            None => self.place_attachments(files, slot),
        }
    }

    /// Shows `error` where the subject composer's errors go: the banner for the main thread,
    /// the pane's own line for a side chat.
    pub(crate) fn say(&mut self, error: String) {
        if self.subject.get_mut().is_some() {
            self.cs_mut().error = Some(error);
        } else {
            self.error = Some(error);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_attachments(
        &mut self,
        target: Option<String>,
        work: impl FnOnce() -> Result<Vec<crate::attachments::Pending>, String> + MaybeSend + 'static,
    ) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let pane = self.subject_pane();
        if target.is_none() {
            self.hold_slot();
        }
        self.spawn_blocking(move || {
            if sender
                .send(Incoming::Attached(pane, target, work()))
                .is_ok()
            {
                wake();
            }
        });
    }

    /// T3's composer paste: images and copied files attach; a paste of 32 KB or more becomes
    /// `pasted-text.txt`. Anything else pastes as text.
    pub(crate) fn composer_paste(&mut self, content: &rune::ClipboardContent) -> bool {
        #[cfg(target_arch = "wasm32")]
        if !content.web_files().is_empty() {
            let files = content.web_files().iter();
            self.attach_page_files(files.filter_map(crate::page::PageFile::pasted).collect());
            return true;
        }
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
            let name = match self.question_target() {
                Some(key) => crate::attachments::pasted_name(self.question_pending(&key)),
                None => crate::attachments::pasted_name(&self.cs().pending),
            };
            self.attach_bytes(name, text.as_bytes().to_vec());
            return true;
        }
        false
    }

    pub(crate) fn send_composer_as(&mut self, opposite: bool) {
        self.send_as(SendAs {
            opposite,
            ..SendAs::default()
        });
    }

    pub(crate) fn send_as(&mut self, how: SendAs) {
        // The person sends and may leave: the moment a page may ask to notify them.
        self.allow_toasts();
        // The message box holds the answer to a question.
        if self.answering().is_some() {
            return self.advance_answer();
        }
        // T3 holds a send while a `:skill-name` is still being read into the draft.
        if self.cs().reading_skill {
            self.toast(
                t!("Still inserting skill instructions into this message."),
                Some(t!("Send again once they appear in the draft.")),
                false,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        let draft = self.draft_key();
        if draft.is_some_and(|draft| self.cs().saves_for(&draft)) {
            self.toast(
                t!("Message not sent"),
                Some(t!("Send the message once its files are there.")),
                false,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        if self.workspace_blocks()
            || (self.subject.get_mut().is_none() && self.move_blocks_send(how))
        {
            return;
        }
        // T3: Send while dictating finishes the dictation first, then sends.
        let pane = self.subject_pane();
        if self.voice_queue_submission(&pane, how) {
            return;
        }
        // T3's `/side` and `/btw` beat an open approval or plan follow-up, which would send the
        // text to the main thread.
        let typed = crate::commands::serialize(&self.cs().edit);
        if let Some(prompt) = crate::side_chat_ui::parse_command(&typed) {
            if self.refuse_send(false) {
                return;
            }
            self.send_side_command(prompt);
            return;
        }
        // In a page: the host has been away too long for the message to wait. What starts more
        // than one thing (several models, an approval's answer first) never waits, nor does a fork.
        let simple = self.cs().multi.is_none()
            && self.pending_approval().is_none()
            && !crate::fork_command::is_command(&typed);
        if self.refuse_send(simple) || self.send_is_fork(&typed) || self.keys_block_send() {
            return;
        }
        // T3: a message typed while an approval waits declines it, with the message as feedback.
        if let Some(request) = self.pending_approval() {
            let text = self.cs().edit.text.trim().to_owned();
            if text.is_empty() {
                return;
            }
            if self.approval_takes_feedback() {
                self.cs_mut().edit.replace_text("");
                self.respond(
                    request,
                    RequestDecision::Deny {
                        message: Some(text),
                    },
                );
                return;
            }
            // The agent cannot take the reason: decline, then send the message as usual.
            self.respond(request, RequestDecision::Deny { message: None });
        }
        self.apply_reply();
        let typed = crate::commands::serialize(&self.cs().edit);
        if (typed.trim().is_empty() && self.cs().pending.is_empty())
            || (self.launching && self.subject.get_mut().is_none())
        {
            return;
        }
        // T3's `/usage-limits`: a snapshot of the provider's limits, nothing sent.
        if typed.trim().eq_ignore_ascii_case("/usage-limits") && self.cs().pending.is_empty() {
            self.cs_mut().edit.replace_text("");
            self.composer_changed();
            self.open_composer_limits();
            return;
        }
        // T3's `/logout` in an Antigravity thread signs the account out instead of sending. Only
        // here, where a person typed it: an agent's message never signs anyone out.
        if typed.trim().eq_ignore_ascii_case("/logout")
            && self.cs().pending.is_empty()
            && self
                .thread
                .as_ref()
                .is_some_and(|t| t.summary.thread.provider == ochre_core::ProviderKind::Antigravity)
        {
            self.cs_mut().edit.replace_text("");
            self.composer_changed();
            self.sign_out(&ochre_wire::auth::Target::Builtin(
                ochre_core::ProviderKind::Antigravity,
            ));
            return;
        }
        // The project's own worktree commands run only as a person approved their exact text.
        if self.thread.is_none() && self.ask_layout_approval(how) {
            return;
        }
        if self.send_multi(&typed) {
            return;
        }
        if self.prompt_too_long(&typed) {
            return;
        }
        // The edited queued message is replaced by this one.
        if let Some((queued, _)) = self.cs_mut().editing_queued.take()
            && self.queued().iter().any(|(id, ..)| *id == queued)
        {
            self.remove_queued(queued);
        }
        // A send continues on the branch checked out now.
        self.record_thread_branch(true);
        let prompt = crate::attachments::message_with(&typed, &self.cs().pending);
        let pending = std::mem::take(&mut self.cs_mut().pending);
        self.cs_mut().edit.replace_text("");
        self.composer_changed();
        if self.subject.get_mut().is_some() {
            self.cs_mut().error = None;
        } else {
            self.error = None;
        }
        if let Some(thread_id) = self.subject_id() {
            if prompt.trim() == "/clear" {
                // T3 sends nothing: the next message starts the fresh session.
                self.fresh_armed.insert(thread_id);
                return;
            }
            // T3 shows the end again on a send, wherever the reader was.
            let timeline = crate::timeline_follow::timeline_of(&pane);
            self.follow.come_to_end(&timeline);
            let steer = self.is_running() && self.steers(how.opposite);
            let fresh = self.fresh_armed.contains(&thread_id);
            let way = if steer && !fresh && !self.compacts_first() {
                crate::sent_now::Way::Steer
            } else if self.is_running() || (!fresh && self.compacts_first()) {
                crate::sent_now::Way::Queue
            } else {
                crate::sent_now::Way::Turn
            };
            self.show_sent(&prompt, &typed, &pending, way);
            let ticket = self.hold_message(&typed, &pending);
            let client = self.client.clone();
            // A provider picked for this message: the thread switches with it.
            let switch = self.provider_selection();
            let (thread, text) = (thread_id.clone(), prompt.clone());
            if self.fresh_armed.remove(&thread_id) {
                self.deliver(ticket, thread, text, async move {
                    if let Some(selection) = switch {
                        client.switch_provider(&thread_id, selection).await?;
                    }
                    client.send_fresh(&thread_id, &prompt).await.map(|_| ())
                });
                return;
            }
            if self.compacts_first() {
                // T3's "Compact and send": /compact first, the message queued behind it.
                self.deliver(ticket, thread, text, async move {
                    if let Some(selection) = switch {
                        client.switch_provider(&thread_id, selection).await?;
                    }
                    client
                        .send_idle_compaction(&thread_id, ochre_core::IdleCompaction::OnReturn)
                        .await?;
                    client.send_message(&thread_id, &prompt).await.map(|_| ())
                });
                return;
            }
            self.deliver(ticket, thread, text, async move {
                match (steer, switch) {
                    (true, _) => client.steer(&thread_id, &prompt).await,
                    (false, Some(selection)) => client
                        .send_to(&thread_id, &prompt, selection)
                        .await
                        .map(|_| ()),
                    (false, None) => client.send_message(&thread_id, &prompt).await.map(|_| ()),
                }
            });
            return;
        }
        let Some(project_id) = self.draft_project.clone() else {
            self.cs_mut().fill(&prompt);
            return;
        };
        self.launch_in_background = how.in_background;
        if !how.in_background {
            let worktree = self.draft_worktree && !self.is_scratch(&project_id);
            let way = crate::sent_now::Way::NewThread { worktree };
            self.show_sent(&prompt, &typed, &pending, way);
        }
        let ticket = self.hold_message(&typed, &pending);
        self.launching = true;
        let client = self.client.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let permission_mode = self.permission_mode;
        let provider = self.draft_provider;
        let provider_instance = (provider == ProviderKind::Acp)
            .then(|| self.draft_provider_instance.clone())
            .flatten();
        let model = self.picker_model_value();
        let options = self.cs().picker.options.clone();
        let scratch = self.is_scratch(&project_id);
        let worktree = if scratch {
            None
        } else if self.draft_worktree {
            Some(ochre_wire::threads::NewWorktree {
                // A project folder that is no repository has no branch picker: its base is named
                // in the repositories control.
                base_ref: self.draft_base_ref().or_else(|| {
                    (!self.is_git_folder())
                        .then(|| self.repos.base_branch_text())
                        .flatten()
                }),
                branch: None,
                start_from_origin: self.draft_start_from_origin,
                path: None,
                repositories: self
                    .repos
                    .launch_repositories(&project_id)
                    .filter(|_| !self.only_repository()),
                requested_by: None,
            })
        } else {
            self.draft_worktree_path
                .clone()
                .map(|path| ochre_wire::threads::NewWorktree {
                    path: Some(path),
                    ..Default::default()
                })
        };
        let group = self.draft_group();
        self.spawn(async move {
            // A page's launch waits out a short break, as a message does.
            if let Some(ticket) = ticket {
                if !ticket.leaves().await {
                    let _ = sender.send(Incoming::LaunchHeld);
                    ticket.done(crate::outage::Delivery::NotSent);
                    return;
                }
                ticket.done(crate::outage::Delivery::Sent);
            }
            let result = client
                .launch_thread_in_group(
                    LaunchThread {
                        provider_instance,
                        project_id,
                        title: String::new(),
                        provider,
                        model,
                        model_options: options,
                        permission_mode,
                        prompt: Some(prompt.clone()),
                        delegated_from: None,
                    },
                    worktree,
                    None,
                    group,
                )
                .await
                .map(|launched| launched.thread_id)
                .map_err(|error| crate::client_calls::engine_text(&error));
            if sender
                .send(Incoming::ThreadLaunched { result, prompt })
                .is_ok()
            {
                wake();
            }
        });
    }

    pub(crate) fn interrupt(&mut self) {
        let Some(thread_id) = self.subject_id() else {
            return;
        };
        self.stop_requested = Some((thread_id.clone(), self.clock));
        self.watch_stop(thread_id.clone());
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .interrupt(&thread_id)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    pub(crate) fn can_rollback(&self, turn_id: &TurnId) -> bool {
        self.rollback_in_flight.is_none()
            && !self.is_running()
            && self
                .thread
                .as_ref()
                .is_some_and(|thread| thread.turns.iter().any(|turn| &turn.id == turn_id))
    }

    /// Whether "Revert files too" can restore the turn's files: a checkpoint, and the
    /// thread's own worktree (T3's isolated restore).
    pub(crate) fn can_restore_files(&self, turn_id: &TurnId) -> bool {
        self.thread.as_ref().is_some_and(|thread| {
            thread
                .turns
                .iter()
                .any(|turn| &turn.id == turn_id && turn.has_checkpoint())
                && self.restore_isolated.as_ref() == Some(&(thread.summary.thread.id.clone(), true))
        })
    }

    pub(crate) fn request_rollback(&mut self, turn_id: TurnId) {
        if self.is_running() {
            self.error = Some(t!(
                "Interrupt the current turn before reverting checkpoints."
            ));
            return;
        }
        if self.can_rollback(&turn_id) {
            self.rollback_prompt = self.thread.as_ref().and_then(|t| {
                t.items.iter().find_map(|i| match &i.kind {
                    ochre_core::ItemKind::UserMessage { text, .. } if i.turn_id == turn_id => {
                        Some(text.clone())
                    }
                    _ => None,
                })
            });
            self.rollback_confirm = Some(turn_id);
            self.rollback_error = None;
            if let Some(thread_id) = self.selected.clone() {
                let client = self.client.clone();
                self.spawn_message(async move {
                    let value = client.restore_isolated(&thread_id).await.unwrap_or(false);
                    Incoming::RestoreIsolated(thread_id, value)
                });
            }
        }
    }

    /// Puts the message a rollback took back in the composer, its review comments, terminal
    /// excerpts and links as chips again.
    fn restore_rolled_back(&mut self) {
        if let Some(prompt) = self.rollback_prompt.take() {
            self.cs_mut().fill(&prompt);
            self.composer_changed();
        }
    }

    /// Asks the host for a thread's predicted next message.
    pub(crate) fn ask_suggestion(&self, thread_id: ThreadId) {
        let client = self.client.clone();
        self.spawn_message(async move {
            let suggestion = client.prompt_suggestion(&thread_id).await.ok().flatten();
            Incoming::Suggestion(thread_id, suggestion)
        });
    }

    pub(crate) fn cancel_rollback(&mut self) {
        if self.rollback_in_flight.is_none() {
            self.rollback_confirm = None;
            self.rollback_error = None;
        }
    }

    pub(crate) fn rollback(&mut self, restore_files: bool) {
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
        let client = self.client.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        self.spawn(async move {
            let result = client
                .rollback_report(&thread_id, &turn_id, restore_files)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error));
            let unrestored = result
                .as_ref()
                .map(|report| report.unrestored.clone())
                .unwrap_or_default();
            let result = result.map(|_| ());
            if sender
                .send(Incoming::RollbackFinished { turn_id, result })
                .is_ok()
            {
                if !unrestored.is_empty() {
                    let _ = sender.send(Incoming::Repos(
                        crate::repositories_ui::Loaded::Unrewound(unrestored),
                    ));
                }
                wake();
            }
        });
    }

    /// The key of one question's draft answer.
    pub(crate) fn answer_key(request_id: &RequestId, question: &str) -> String {
        format!("{request_id}\u{1f}{question}")
    }

    /// The answer to one question as T3 resolves it: typed text wins over picked options.
    pub(crate) fn answer_text(&self, request_id: &RequestId, question: &str) -> String {
        let key = Self::answer_key(request_id, question);
        let typed = self
            .question_answers
            .get(&key)
            .map(|t| t.text.trim().to_owned())
            .unwrap_or_default();
        if !typed.is_empty() && self.min_selections(request_id, question).is_none() {
            return typed;
        }
        self.question_picks
            .get(&key)
            .map(|p| p.join(", "))
            .unwrap_or_default()
    }

    fn min_selections(&self, request_id: &RequestId, question: &str) -> Option<u32> {
        self.thread
            .as_ref()?
            .requests
            .iter()
            .find_map(|r| match &r.kind {
                ochre_core::RequestKind::Questions { questions } if r.id == *request_id => {
                    questions
                        .iter()
                        .find(|q| q.question == question)?
                        .min_selections
                }
                _ => None,
            })
    }

    /// Whether a question has an answer: text, a pick, or (T3) attached files alone.
    pub(crate) fn answered(&self, request_id: &RequestId, question: &str) -> bool {
        // Text or files do not stand in for the options a form needs.
        if let Some(least) = self.min_selections(request_id, question) {
            return self
                .question_picks
                .get(&Self::answer_key(request_id, question))
                .is_some_and(|p| p.len() >= least as usize);
        }
        !self.answer_text(request_id, question).is_empty()
            || !self
                .question_pending(&Self::answer_key(request_id, question))
                .is_empty()
    }

    /// Picks an option (T3's `togglePendingUserInputOptionSelection`): multi-select toggles it,
    /// single-select replaces the pick and moves on to the next question. Text typed for the
    /// question is set aside in the composer.
    pub(crate) fn choose_option(
        &mut self,
        request_id: &RequestId,
        question: &str,
        label: &str,
        multi: bool,
        last: bool,
    ) {
        let key = Self::answer_key(request_id, question);
        let typed = self
            .question_answers
            .get(&key)
            .map(|t| t.text.trim().to_owned())
            .unwrap_or_default();
        if !typed.is_empty() {
            let mut draft = self.cs().edit.text.clone();
            if !draft.trim().is_empty() {
                draft.push_str("\n\n");
            }
            draft.push_str(&typed);
            self.cs_mut().edit.replace_text(&draft);
            self.question_answers.remove(&key);
            self.toast(
                t!("Your typed text was set aside"),
                Some(t!(
                    "It will be back in the composer once the question is answered."
                )),
                false,
                ochre_wire::source_control::Cta::None,
            );
        }
        let picks = self.question_picks.entry(key).or_default();
        if multi {
            match picks.iter().position(|p| p == label) {
                Some(i) => {
                    picks.remove(i);
                }
                None => picks.push(label.to_owned()),
            }
        } else {
            *picks = vec![label.to_owned()];
            if !last {
                *self.question_step.entry(request_id.clone()).or_default() += 1;
            }
        }
    }

    /// T3's Next question / Submit answer: moves on, or sends every answer on the last step.
    pub(crate) fn advance_question(&mut self, request_id: RequestId, questions: Vec<String>) {
        if self.keys_block_answer() {
            return;
        }
        let step = self.question_step.get(&request_id).copied().unwrap_or(0);
        if step + 1 < questions.len() {
            if questions
                .get(step)
                .is_some_and(|q| self.answered(&request_id, q))
            {
                self.question_step.insert(request_id, step + 1);
            }
            return;
        }
        if questions.iter().all(|q| self.answered(&request_id, q)) {
            self.submit_answers(request_id, questions);
        }
    }

    /// Picks option `index` of the open question panel's current question, if there is one.
    fn pick_question_option(&mut self, index: usize) -> bool {
        let Some((request_id, questions)) = self.thread.as_ref().and_then(|t| {
            t.requests.iter().find_map(|r| match &r.kind {
                ochre_core::RequestKind::Questions { questions } if r.decision.is_none() => {
                    Some((r.id.clone(), questions.clone()))
                }
                _ => None,
            })
        }) else {
            return false;
        };
        if self.question_folded.contains(&request_id) {
            return false;
        }
        let step = self.question_step.get(&request_id).copied().unwrap_or(0);
        let Some(q) = questions.get(step) else {
            return false;
        };
        let Some(option) = q.options.get(index) else {
            return false;
        };
        let last = step + 1 == questions.len();
        let (question, label, multi) = (q.question.clone(), option.label.clone(), q.multi_select);
        self.choose_option(&request_id, &question, &label, multi, last);
        true
    }

    pub(crate) fn previous_question(&mut self, request_id: &RequestId) {
        if let Some(step) = self.question_step.get_mut(request_id) {
            *step = step.saturating_sub(1);
        }
    }

    /// Sends every drafted answer of a questions request, with the files attached to them.
    pub(crate) fn submit_answers(&mut self, request_id: RequestId, questions: Vec<String>) {
        if self.refuse_offline() {
            return;
        }
        let answers: std::collections::BTreeMap<String, String> = questions
            .iter()
            .map(|q| (q.clone(), self.answer_text(&request_id, q)))
            .collect();
        let files: std::collections::BTreeMap<String, Vec<ochre_wire::threads::AnswerFile>> =
            questions
                .iter()
                .filter_map(|q| {
                    let list = self.question_pending(&Self::answer_key(&request_id, q));
                    (!list.is_empty()).then(|| {
                        (
                            q.clone(),
                            list.iter()
                                .map(|p| ochre_wire::threads::AnswerFile {
                                    file: p.file.clone(),
                                    name: p.name.clone(),
                                })
                                .collect(),
                        )
                    })
                })
                .collect();
        // T3's error for a file that went missing while the answer was drafted; the answer stays.
        if let Some(gone) = files
            .values()
            .flatten()
            .find(|f| self.host_fs.attachment_size(&f.file) == Some(None))
        {
            return self.say(t!(
                "Attachment ''{name}'' is no longer available. Attach it again.",
                name = gone.name.as_str()
            ));
        }
        // The keyboard is the draft's again, which the answer going away would lose.
        let shown = self
            .question_target()
            .and_then(|key| self.question_answers.get(&key));
        if shown.is_some_and(|edit| edit.focused) {
            self.cs_mut().edit.focused = true;
        }
        self.cs_mut().answer_shown = None;
        let prefix = format!("{request_id}\u{1f}");
        self.question_answers.retain(|k, _| !k.starts_with(&prefix));
        self.question_picks.retain(|k, _| !k.starts_with(&prefix));
        self.question_files.retain(|k, _| !k.starts_with(&prefix));
        self.question_step.remove(&request_id);
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .respond_answer(&request_id, answers, files)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    pub(crate) fn respond(&mut self, request_id: RequestId, decision: RequestDecision) {
        if self.refuse_offline() {
            return;
        }
        let prefix = format!("{request_id}\u{1f}");
        self.question_files.retain(|k, _| !k.starts_with(&prefix));
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .respond(&request_id, decision)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    /// T3's sidebar meta line: what the thread's latest run changed, once loaded.
    pub(crate) fn latest_diff(&self, thread_id: &ThreadId) -> Option<(u64, u64)> {
        self.latest_diff_of(self.summary_of(thread_id)?)
    }

    pub(crate) fn latest_diff_of(&self, summary: &ThreadSummary) -> Option<(u64, u64)> {
        let turn = summary.diff_turn.as_ref()?;
        let key = DiffScope::turn(summary.thread.id.clone(), turn.id.clone()).key();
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

    /// The header's right-panel button: closes whatever fills the panel, else opens the
    /// surface launcher.
    pub(crate) fn toggle_right_panel(&mut self) {
        if self.right_panel_open() || self.surfaces_open {
            self.hide_right_panel();
        } else if self.files.tabs.is_empty() {
            self.surfaces_open = true;
        } else {
            self.files.hidden = false;
        }
    }

    pub(crate) fn paste_terminal(&mut self, text: &str) {
        if let Some(id) = self.active_terminal_id() {
            self.pane_input(&id, ochre_client::TerminalInput::Write(text.to_owned()));
        }
    }

    /// T3's "Terminal write failed" toast.
    fn terminal_write_failed(&mut self, error: &str) {
        self.toast(
            t!("Terminal write failed"),
            Some(error.to_owned()),
            true,
            ochre_wire::source_control::Cta::None,
        );
    }

    pub(crate) fn terminal_key(
        &mut self,
        terminal_id: &str,
        event: &KeyEvent,
        tx: &mut Tx,
    ) -> bool {
        let backtick = matches!(&event.key, RuneKey::Text(text) if text == "`")
            || matches!(&event.key, RuneKey::Command('`'));
        if backtick && (event.mods.ctrl || event.mods.cmd) {
            return false;
        }
        // T3: bound shortcuts work from the terminal, except the sidebar's Ctrl chord (tmux's
        // prefix is Ctrl+B).
        if let Some(command) = self.bound_command(event, tx)
            && command != "sidebar.toggle"
            && !crate::keys::COMPOSER_COMMANDS.contains(&command.as_str())
            && self.run_command(&command, tx)
        {
            return true;
        }
        let Some(state) = self.pane_state(terminal_id) else {
            return false;
        };
        self.terminal_panes.selections.remove(terminal_id);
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
        let app_cursor = state.app_cursor;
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
        self.pane_input(
            terminal_id,
            ochre_client::TerminalInput::Write(String::from_utf8_lossy(&bytes).into_owned()),
        );
        true
    }

    // ---- Settings (ADR-007: a UI capability, saved on change as T3's settings route does). ----

    pub(crate) fn open_settings(&mut self) {
        self.close_usage();
        self.make_way_for_popup();
        self.settings_open = true;
        self.refresh_database_storage();
        self.refresh_all_auth();
        self.refresh_antigravity();
        self.seed_font_edits();
        self.refresh_endpoint();
        self.sync_profile_names();
        self.check_providers(false);
    }

    /// Fetches each provider's status off the UI thread (`refresh` re-runs the check).
    pub(crate) fn check_providers(&mut self, refresh: bool) {
        self.check_acp_agents();
        for kind in ProviderKind::SUPPORTED {
            self.check_provider(kind, refresh);
        }
    }

    /// One provider's status, fetched off the UI thread.
    pub(crate) fn check_provider(&mut self, kind: ProviderKind, refresh: bool) {
        let (client, sender, wake) = (self.client.clone(), self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let Ok(status) = client
                .call::<ochre_wire::method::ProviderStatusMethod>(
                    ochre_wire::providers::StatusParams { kind, refresh },
                )
                .await
            else {
                return;
            };
            if sender.send(Incoming::ProviderStatus(status)).is_ok() {
                wake();
            }
        });
    }

    pub(crate) fn toggle_provider_enabled(&mut self, kind: ProviderKind) {
        let mut p = self.settings.provider(kind);
        p.enabled = !p.enabled;
        if !p.enabled {
            // "Update all" leaves it alone from here on.
            self.bg.updates.remove(&kind);
        }
        self.settings.providers.insert(kind, p);
        self.save_settings();
        self.check_providers(true);
    }

    pub(crate) fn close_settings(&mut self) {
        // These save as they are left, which a field that goes with its page is not told.
        if self.settings_open && self.project_name_edit.focused {
            self.project_name_edit.focused = false;
            self.save_project_name();
        }
        if self.settings_open && self.source_hosts.email.focused {
            self.source_hosts.email.focused = false;
            self.save_bitbucket_email();
        }
        self.settings_open = false;
        self.phone.settings_list = None;
        self.close_diagnostics();
        self.permission_select_open = false;
    }

    pub(crate) fn toggle_settings(&mut self) {
        if self.settings_open {
            self.close_settings();
        } else {
            self.open_settings();
            self.phone.settings_list = Some(true);
        }
    }

    fn refresh_endpoint(&mut self) {
        self.call_then::<ochre_wire::method::EndpointInfoMethod>(
            Default::default(),
            |state, answer| {
                state.endpoint = answer.ok().flatten().map(|e| EndpointInfo {
                    url: e.url,
                    token: e.token,
                });
            },
        );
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

    /// The settings as the settings pages show them: the picked project's, or every project's.
    pub(crate) fn scoped(&self) -> ochre_wire::settings::Settings {
        self.scope_of(&self.settings)
    }

    pub(crate) fn scope_of(&self, settings: &Settings) -> Settings {
        match &self.settings_project {
            Some(p) => settings.for_project(p.as_str()),
            None => settings.clone(),
        }
    }

    /// Changes settings as the settings pages show them. With a project picked, what changes
    /// becomes that project's overrides (T3's project scope); the rest stays as it is.
    pub(crate) fn apply_scoped(&mut self, f: impl FnOnce(&mut ochre_wire::settings::Settings)) {
        let Some(p) = self.settings_project.clone() else {
            f(&mut self.settings);
            return;
        };
        let before = self.settings.for_project(p.as_str());
        let mut after = before.clone();
        f(&mut after);
        let o = self
            .settings
            .project_overrides
            .entry(p.as_str().to_owned())
            .or_default();
        if (
            after.default_provider,
            &after.default_model,
            &after.default_effort,
        ) != (
            before.default_provider,
            &before.default_model,
            &before.default_effort,
        ) {
            o.default_model = Some((after.default_provider, after.default_model.clone()));
            o.default_effort = Some(after.default_effort.clone());
        }
        if after.default_thread_env_mode != before.default_thread_env_mode {
            o.default_thread_env_mode = Some(after.default_thread_env_mode);
        }
        if after.auto_pull != before.auto_pull {
            o.auto_pull = Some(after.auto_pull);
        }
        if after.text_generation_model != before.text_generation_model {
            o.text_generation_model = after.text_generation_model.clone();
        }
        if after.response_streaming != before.response_streaming {
            o.response_streaming = Some(after.response_streaming);
        }
        if after.continue_threads_after_restart != before.continue_threads_after_restart {
            o.continue_threads_after_restart = Some(after.continue_threads_after_restart);
        }
        if after.remove_agent_credits_on_merge != before.remove_agent_credits_on_merge {
            o.remove_agent_credits_on_merge = Some(after.remove_agent_credits_on_merge);
        }
        if after.merge_method != before.merge_method {
            o.merge_method = Some(after.merge_method);
        }
        if after.default_permission_mode != before.default_permission_mode {
            o.default_permission_mode = Some(after.default_permission_mode);
        }
        let (a, b) = (&after.source_control, &before.source_control);
        if a.writing_style != b.writing_style {
            o.writing_style = Some(a.writing_style);
        }
        if (a.writer_provider, &a.writer_model) != (b.writer_provider, &b.writer_model) {
            o.writer_model = Some(a.writer_model.clone().map(|m| (a.writer_provider, m)));
        }
        if after.auto_settle_on_merge != before.auto_settle_on_merge {
            o.auto_settle_on_merge = Some(after.auto_settle_on_merge);
        }
        if after.auto_settle_after_days != before.auto_settle_after_days {
            o.auto_settle_after_days = Some(after.auto_settle_after_days);
        }
        if after.auto_settle_keep_prs != before.auto_settle_keep_prs {
            o.auto_settle_keep_prs = Some(after.auto_settle_keep_prs);
        }
        if after.new_worktrees_start_from_origin != before.new_worktrees_start_from_origin {
            o.start_from_origin = Some(after.new_worktrees_start_from_origin);
        }
        if after.browser.agent_access != before.browser.agent_access {
            o.agent_browser_access = Some(after.browser.agent_access);
        }
        if after.branch_naming_mode != before.branch_naming_mode {
            o.branch_naming_mode = Some(after.branch_naming_mode);
        }
        if after.branch_name_prefix != before.branch_name_prefix {
            o.branch_name_prefix = Some(after.branch_name_prefix.clone());
        }
        if after.branch_name_instructions != before.branch_name_instructions {
            o.branch_name_instructions = Some(after.branch_name_instructions.clone());
        }
        if after.thread_title_instructions != before.thread_title_instructions {
            o.thread_title_instructions = Some(after.thread_title_instructions.clone());
        }
        if (a.review_guide_provider, &a.review_guide_model)
            != (b.review_guide_provider, &b.review_guide_model)
        {
            o.review_guide_model = Some(
                a.review_guide_model
                    .clone()
                    .map(|m| (a.review_guide_provider, m)),
            );
        }
        if a.review_guide_instructions != b.review_guide_instructions {
            o.review_guide_instructions = Some(a.review_guide_instructions.clone());
        }
        if after.voice.project_words != before.voice.project_words {
            o.speech_words = Some(after.voice.project_words.clone());
        }
        if o.is_empty() {
            self.settings.project_overrides.remove(p.as_str());
        }
    }

    pub(crate) fn edit_scoped(&mut self, f: impl FnOnce(&mut ochre_wire::settings::Settings)) {
        self.apply_scoped(f);
        self.save_settings();
    }

    /// Drops the picked project's override of one setting (T3's "Reset to inherited value").
    pub(crate) fn reset_override(&mut self, key: crate::settings_view::Scoped) {
        use crate::settings_view::Scoped;
        let Some(p) = self.settings_project.clone() else {
            return;
        };
        if let Some(o) = self.settings.project_overrides.get_mut(p.as_str()) {
            match key {
                Scoped::Model => {
                    o.default_model = None;
                    o.default_effort = None;
                }
                Scoped::Permission => o.default_permission_mode = None,
                Scoped::WritingStyle => o.writing_style = None,
                Scoped::Writer => o.writer_model = None,
                Scoped::Cleanup => o.worktree_cleanup = None,
                Scoped::SettleOnMerge => o.auto_settle_on_merge = None,
                Scoped::SettleAfterDays => o.auto_settle_after_days = None,
                Scoped::SettleKeepPrs => o.auto_settle_keep_prs = None,
                Scoped::StartFromOrigin => o.start_from_origin = None,
                Scoped::AgentBrowserAccess => o.agent_browser_access = None,
                Scoped::BranchNaming => o.branch_naming_mode = None,
                Scoped::BranchPrefix => o.branch_name_prefix = None,
                Scoped::BranchInstructions => o.branch_name_instructions = None,
                Scoped::TitleInstructions => o.thread_title_instructions = None,
                Scoped::SpeechWords => o.speech_words = None,
                Scoped::GuideModel => o.review_guide_model = None,
                Scoped::GuideInstructions => o.review_guide_instructions = None,
                Scoped::Workspace => o.default_thread_env_mode = None,
                Scoped::AutoPull => o.auto_pull = None,
                Scoped::TextGeneration => o.text_generation_model = None,
                Scoped::ResponseStreaming => o.response_streaming = None,
                Scoped::ContinueAfterRestart => o.continue_threads_after_restart = None,
                Scoped::AgentCredits => o.remove_agent_credits_on_merge = None,
                Scoped::MergeMethod => o.merge_method = None,
            }
            if o.is_empty() {
                self.settings.project_overrides.remove(p.as_str());
            }
        }
        self.reseed_scoped_edits();
        self.save_settings();
    }

    /// The settings text fields a project can override show the picked scope's values.
    pub(crate) fn reseed_scoped_edits(&mut self) {
        let s = self.scoped();
        self.settings_edits
            .branch_prefix
            .replace_text(&s.branch_name_prefix);
        self.settings_edits
            .branch_instructions
            .replace_text(&s.branch_name_instructions);
        self.settings_edits
            .title_instructions
            .replace_text(&s.thread_title_instructions);
        self.settings_edits
            .review_guide_instructions
            .replace_text(&s.source_control.review_guide_instructions);
    }

    /// Folds the text fields into the saved settings and writes them at once.
    pub(crate) fn save_settings(&mut self) {
        self.save_settings_then(|state, saved| match saved {
            Ok(()) => state.settings_error = None,
            Err(error) => {
                state.settings_refused(error);
            }
        });
    }

    /// [`Self::save_settings`], with `then` hearing how the write went: it also decides what a
    /// refusal does to the page.
    pub(crate) fn save_settings_then(
        &mut self,
        then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static,
    ) {
        let prefix = self.settings_edits.branch_prefix.text.trim().to_owned();
        let branch_instructions = self
            .settings_edits
            .branch_instructions
            .text
            .trim()
            .to_owned();
        let title_instructions = self
            .settings_edits
            .title_instructions
            .text
            .trim()
            .to_owned();
        let guide_instructions = self
            .settings_edits
            .review_guide_instructions
            .text
            .trim()
            .to_owned();
        self.apply_scoped(|s| {
            s.source_control.review_guide_instructions = guide_instructions;
            s.branch_name_prefix = prefix;
            s.branch_name_instructions = branch_instructions;
            s.thread_title_instructions = title_instructions;
        });
        self.settings.worktrees_dir =
            non_empty(self.settings_edits.worktrees.text.trim()).map(std::path::PathBuf::from);
        self.settings.environment_name =
            self.settings_edits.environment_name.text.trim().to_owned();
        self.settings.add_project_base_directory =
            self.settings_edits.add_project_base.text.trim().to_owned();
        self.settings.webhook = self.webhook_from_edits();
        self.settings.source_control.custom_instructions = self
            .settings_edits
            .custom_instructions
            .text
            .trim()
            .to_owned();

        self.fold_acp_edits();
        for (kind, [binary, args, _]) in &self.settings_edits.providers {
            let mut p = self.settings.provider(*kind);
            p.binary = non_empty(binary.text.trim()).map(std::path::PathBuf::from);
            p.args = args.text.split_whitespace().map(str::to_owned).collect();
            // A number still being typed, or out of range, leaves the last good one.
            if *kind == ProviderKind::ClaudeCode
                && let Some(window) =
                    ochre_wire::settings::ProviderSettings::parse_auto_compact_window(
                        &self.settings_edits.auto_compact.text,
                    )
            {
                p.auto_compact_window = window;
            }
            if p == ochre_wire::settings::ProviderSettings::default_for(*kind) {
                self.settings.providers.remove(kind);
            } else {
                self.settings.providers.insert(*kind, p);
            }
        }
        self.write_settings(then);
        self.apply_settings();
    }

    /// Changes an appearance setting; `save` writes it out (sliders save when released).
    pub(crate) fn set_appearance(
        &mut self,
        save: bool,
        change: impl FnOnce(&mut ochre_wire::settings::Appearance),
    ) {
        change(&mut self.settings.appearance);
        if save {
            self.save_settings();
        }
    }

    /// The default model, agent and effort of the scope the settings pages show.
    pub(crate) fn set_default_selection(&mut self, pick: crate::settings_models::Selection) {
        self.edit_scoped(|s| {
            s.default_provider = pick.provider;
            s.default_model = pick.model;
            s.default_effort = pick.effort;
            if !ochre_wire::providers::capabilities(pick.provider)
                .permission_modes
                .contains(&s.default_permission_mode)
            {
                s.default_permission_mode = PermissionMode::Supervised;
            }
        });
    }

    pub(crate) fn set_default_permission(&mut self, mode: PermissionMode) {
        self.edit_scoped(|s| s.default_permission_mode = mode);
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
                    self.settings_error = Some(t!("Enter a webhook URL first."));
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
        self.cs()
            .picker
            .tab
            .unwrap_or_else(|| self.picker_provider())
    }

    /// The added ACP agent of the tab the picker shows.
    pub(crate) fn picker_tab_instance(&self) -> Option<String> {
        match self.cs().picker.tab {
            Some(_) => self.cs().picker.tab_instance.clone(),
            None => self.picker_instance(),
        }
    }

    /// The added ACP agent the picker configures: the open thread's, else the draft's.
    pub(crate) fn picker_instance(&self) -> Option<String> {
        match self.view() {
            Some(t) => match self.provider_pick() {
                Some(pick) => pick.instance.clone(),
                None => t.summary.thread.provider_instance.clone(),
            },
            None => (self.draft_provider == ProviderKind::Acp)
                .then(|| self.draft_provider_instance.clone())
                .flatten(),
        }
    }

    /// Shows a provider's (or added agent's) tab in the picker.
    pub(crate) fn show_picker_tab(&mut self, kind: ProviderKind, instance: Option<String>) {
        self.cs_mut().picker.favorites = false;
        self.cs_mut().picker.tab = Some(kind);
        self.cs_mut().picker.tab_instance = instance;
    }

    pub(crate) fn close_picker(&mut self) {
        self.cs_mut().picker.open = false;
        self.cs_mut().picker.permissions_open = false;
        // A model typed on another provider's tab and not submitted is not a pick.
        if self.picker_tab() != self.picker_provider()
            || self.picker_tab_instance() != self.picker_instance()
        {
            self.restore_picked_model();
        }
    }

    /// The model the composer holds for the thread: the pending provider's, else the thread's.
    fn restore_picked_model(&mut self) {
        let model = match self.provider_pick() {
            Some(pick) => pick.model.clone(),
            None => self.view().and_then(|t| t.summary.thread.model.clone()),
        };
        if self.view().is_some() {
            self.cs_mut()
                .picker
                .model
                .replace_text(model.as_deref().unwrap_or(""));
        }
    }

    /// A catalog model from the picker; on a draft, a model from another provider's tab
    /// switches the draft to that provider.
    pub(crate) fn pick_catalog_model(&mut self, kind: ProviderKind, slug: String) {
        let instance = self.picker_tab_instance();
        if self.view().is_none()
            && (kind != self.draft_provider || instance != self.picker_instance())
        {
            self.set_draft_provider(kind);
            self.draft_provider_instance = instance;
        } else if self.view().is_some() && !self.pick_thread_provider(kind, instance, true) {
            return;
        }
        self.cs_mut().picker.tab = None;
        self.cs_mut().multi = None;
        self.pick_model(Some(slug));
        self.sync_refs(false);
    }

    /// A typed model id (providers without a catalog).
    pub(crate) fn apply_typed_model(&mut self, kind: ProviderKind) {
        if self.view().is_none() {
            if kind != self.draft_provider {
                let typed = self.cs().picker.model.text.clone();
                self.set_draft_provider(kind);
                self.cs_mut().picker.model.replace_text(&typed);
            }
        } else {
            let instance = self.picker_tab_instance();
            let typed = self.cs().picker.model.text.clone();
            if !self.pick_thread_provider(kind, instance, true) {
                self.restore_picked_model();
                return;
            }
            self.cs_mut().picker.model.replace_text(&typed);
            self.pick_model(self.picker_model_value());
        }
        self.cs_mut().picker.tab = None;
        self.cs_mut().multi = None;
    }

    /// A pick on `kind` in an open thread: its own provider clears any pending switch, another
    /// one is only held for the next message (T3's lazy apply). `false` when the thread cannot
    /// switch, which T3 tells with a toast when the pick was forced.
    fn pick_thread_provider(
        &mut self,
        kind: ProviderKind,
        instance: Option<String>,
        forced: bool,
    ) -> bool {
        if self.thread_provider() == Some((kind, instance.clone())) {
            // Back on the thread's own provider: its options come back with it.
            if self.cs_mut().picker.provider_pick.take().is_some() {
                let options = self.view().map(|t| t.summary.thread.model_options.clone());
                self.cs_mut().picker.options = options.unwrap_or_default();
            }
            return true;
        }
        if self.provider_locked(kind, instance.as_deref()) {
            if forced {
                self.toast(
                    crate::provider_switch::LOCK_TITLE.text(),
                    Some(crate::provider_switch::LOCK_REASON.text()),
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
            return false;
        }
        self.cs_mut().picker.provider_pick = Some(crate::provider_switch::ProviderPick {
            kind,
            instance,
            model: None,
        });
        true
    }

    /// The plan waiting on the open thread (plan mode, idle, proposed by the latest turn).
    pub(crate) fn ready_plan(&self) -> Option<String> {
        let thread = self.view()?;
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
        let Some(thread_id) = self.subject_id() else {
            return;
        };
        let mode = match self.view() {
            Some(t) => {
                self.settings
                    .for_project(t.summary.thread.project_id.as_str())
                    .default_permission_mode
            }
            None => self.settings.default_permission_mode,
        };
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .implement_plan(&thread_id, mode)
                .await
                .map(|_| ())
                .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    /// T3's "Resume at reset" / "Cancel auto-resume".
    pub(crate) fn set_auto_resume(&mut self, on: bool) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .set_auto_resume(&thread_id, on)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    /// T3's "Resume now" once the limit has reset.
    /// T3's "Wake now" and "Dismiss" on the open thread's snooze.
    pub(crate) fn wake_selected(&mut self) {
        if let Some(id) = self.selected.clone() {
            self.shelve(id, ochre_wire::threads::ShelfAction::Wake);
        }
    }

    /// T3's "Snooze until reset" on the usage-limit banner.
    pub(crate) fn snooze_until_reset(&mut self) {
        let Some(thread) = &self.thread else {
            return;
        };
        let id = thread.summary.thread.id.clone();
        match thread
            .summary
            .thread
            .usage_limit
            .as_ref()
            .and_then(|l| l.reset_at)
        {
            Some(reset) if reset > crate::view::now_millis() => {
                self.shelve(id, ochre_wire::threads::ShelfAction::Snooze(Some(reset)))
            }
            _ => self.toast(
                t!("Could not snooze thread"),
                Some(t!("The reset time has passed. Retry the thread manually.")),
                true,
                ochre_wire::source_control::Cta::None,
            ),
        }
    }

    pub(crate) fn resume_after_limit(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .send_message(&thread_id, ochre_wire::threads::RESUME_PROMPT)
                .await
                .map(|_| ())
                .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    pub(crate) fn pick_permission(&mut self, mode: PermissionMode) {
        if self.view().is_some() {
            self.apply_thread_settings(Some(mode));
        } else {
            self.set_permission_mode(mode);
        }
        self.cs_mut().picker.permissions_open = false;
    }

    pub(crate) fn toggle_picker(&mut self) {
        self.cs_mut().picker.open = !self.cs().picker.open;
        if self.cs().picker.open {
            self.client.refresh_models(false);
        }
        self.cs_mut().picker.query.replace_text("");
        self.cs_mut().picker.tab = None;
        self.cs_mut().picker.more = false;
        self.cs_mut().picker.permissions_open = false;
    }

    pub(crate) fn set_draft_provider(&mut self, kind: ProviderKind) {
        self.draft_provider = kind;
        self.draft_provider_instance = None;
        if !ochre_wire::providers::capabilities(kind)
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
        self.cs_mut()
            .picker
            .model
            .replace_text(slug.as_deref().unwrap_or(""));
        let offered: Vec<String> = crate::view::model_options_for(
            &self.client,
            self.picker_provider(),
            self.picker_instance().as_deref(),
            slug.as_deref(),
        )
        .into_iter()
        .map(|o| o.id)
        .collect();
        self.cs_mut()
            .picker
            .options
            .retain(|id, _| offered.contains(id));
        if let Some(pick) = &mut self.cs_mut().picker.provider_pick {
            pick.model = slug;
        }
        if self.view().is_some() {
            self.apply_thread_settings(None);
        }
    }

    pub(crate) fn set_model_option(&mut self, id: String, value: String) {
        self.cs_mut().picker.options.insert(id, value);
        if self.view().is_some() {
            self.apply_thread_settings(None);
        }
    }

    /// The provider the picker is configuring: the open thread's, else the draft's.
    pub(crate) fn picker_provider(&self) -> ProviderKind {
        match (self.view(), self.provider_pick()) {
            (Some(_), Some(pick)) => pick.kind,
            (Some(t), None) => t.summary.thread.provider,
            (None, _) => self.draft_provider,
        }
    }

    pub(crate) fn picker_model_value(&self) -> Option<String> {
        non_empty(self.cs().picker.model.text.trim())
    }

    /// Applies the picker to the open thread: its model and permission mode. Another provider
    /// than the thread's waits for the next message, so only the permission mode travels then.
    pub(crate) fn apply_thread_settings(&mut self, mode: Option<PermissionMode>) {
        let Some(thread) = self.view() else {
            return;
        };
        let thread_id = thread.summary.thread.id.clone();
        let (model, options) = if self.provider_pick().is_some() {
            if mode.is_none() {
                return;
            }
            (
                thread.summary.thread.model.clone(),
                thread.summary.thread.model_options.clone(),
            )
        } else {
            (self.picker_model_value(), self.cs().picker.options.clone())
        };
        let permission_mode = mode.unwrap_or(thread.summary.thread.permission_mode);
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .set_thread_settings(&thread_id, model, options, permission_mode)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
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
        self.main_composer.edit.focused = false;
        let place = self.place.clone();
        let field = format!("rename-input{}", crate::owner::tag(&place));
        // One title is typed at a time.
        self.tell_window(tx, move |state, _| {
            state.main_composer.edit.focused = false;
            state.everywhere(|state| {
                if state.place != place {
                    state.rename = None;
                }
            });
        });
        tx.focus_when_shown(field, true);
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
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .rename_thread(&thread_id, &title)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    pub(crate) fn archive_thread(&mut self, thread_id: ThreadId) {
        // T3's `confirmThreadArchive`: a second click before the thread is archived.
        if self.settings.confirm_thread_archive {
            self.extra.thread_confirm =
                Some(crate::settings_dialogs::ThreadConfirm::Archive(thread_id));
            return;
        }
        self.archive_thread_now(thread_id);
    }

    pub(crate) fn archive_thread_now(&mut self, thread_id: ThreadId) {
        if let Some(shelf) = self.shelf_of(&thread_id) {
            self.note_undo(crate::shelf::UndoKind::Archived, thread_id.clone(), shelf);
        }
        let client = self.client.clone();
        self.header_menu_open = false;
        // The engine refuses while the thread runs; the error lands in the banner.
        self.spawn_unit(async move {
            client
                .set_archived(&thread_id, true)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    pub(crate) fn unarchive_thread(&mut self, thread_id: ThreadId) {
        let client = self.client.clone();
        self.header_menu_open = false;
        self.spawn_unit(async move {
            client
                .set_archived(&thread_id, false)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    pub(crate) fn request_delete(&mut self, thread_id: ThreadId) {
        self.header_menu_open = false;
        self.delete_confirm = Some(thread_id);
        // T3's `confirmThreadDelete` off: the thread goes without asking.
        if !self.settings.confirm_thread_delete {
            self.delete_thread();
        }
    }

    pub(crate) fn cancel_delete(&mut self) {
        self.delete_confirm = None;
    }

    /// Deletes the confirmed thread. As T3, when it is the only thread in a worktree and cleanup
    /// does not remove deleted threads' worktrees, first asks whether to delete the worktree too.
    pub(crate) fn delete_thread(&mut self) {
        let Some(thread_id) = self.delete_confirm.take() else {
            return;
        };
        // A thread that is the only one in its worktree asks about the folder too.
        let client = self.client.clone();
        self.spawn_message(async move {
            let sole = client.sole_worktree(&thread_id).await.ok();
            Incoming::SoleWorktree(thread_id, sole)
        });
    }

    /// The answer to "Delete the worktree too?"; the thread is deleted either way.
    pub(crate) fn finish_delete(&mut self, remove_worktree: bool) {
        let Some(left) = self.delete_worktree.take() else {
            return;
        };
        self.delete_thread_now(left.thread_id.clone(), remove_worktree.then_some(left));
    }

    pub(crate) fn delete_thread_now(
        &mut self,
        thread_id: ThreadId,
        worktree: Option<LeftWorktree>,
    ) {
        let client = self.client.clone();
        self.spawn_message(async move {
            if let Err(error) = client.delete_thread(&thread_id).await {
                return Incoming::Failed(error.to_string());
            }
            let Some(left) = worktree else {
                return Incoming::ThreadDeleted(None);
            };
            match client
                .call::<ochre_wire::method::WorktreeRemove>(ochre_wire::projects::RemoveWorktree {
                    project_id: left.project,
                    path: left.path.clone(),
                    unsaved: left.unsaved.into_iter().map(|u| u.path).collect(),
                })
                .await
            {
                Ok(_) => Incoming::ThreadDeleted(None),
                Err(error) => Incoming::ThreadDeleted(Some((left.path, error.message()))),
            }
        });
    }

    /// T3's "Delete now": one cleanup sweep with the current rules.
    pub(crate) fn run_cleanup(&mut self) {
        if self.cleanup_pending {
            return;
        }
        self.cleanup_pending = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let report = client
                .call::<ochre_wire::method::CleanupRun>(Default::default())
                .await;
            Incoming::CleanupDone(report.ok())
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
        if self.page_shown().is_none() {
            self.focus_thread(tx);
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
        // T3's pin shortcut (Ctrl+Shift+P) pins the highlighted project in a project list.
        let p_key = match &event.key {
            RuneKey::Text(text) => text.eq_ignore_ascii_case("p"),
            RuneKey::Command(c) => c.eq_ignore_ascii_case(&'p'),
            _ => false,
        };
        if p_key
            && (event.mods.ctrl || event.mods.cmd)
            && event.mods.shift
            && let Some(row) = crate::palette::rows(self)
                .into_iter()
                .nth(self.palette_active)
            && let crate::palette::Target::Project(id) = row.target
        {
            let place = row.on.unwrap_or_else(|| self.place.clone());
            self.on_row(&place, tx, |state, _| state.toggle_project_pin(id));
            return true;
        }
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
            // T3 (#58562): Escape steps back out of a submenu before it closes the palette.
            RuneKey::Escape if !self.palette_view.is_empty() && self.browse.is_none() => {
                self.palette_back(tx)
            }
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
        let place = row.on.unwrap_or_else(|| self.place.clone());
        match row.target {
            Target::Open(view) => {
                self.palette_view.push(view);
                self.palette_query.replace_text("");
                self.palette_active = 0;
                self.file_search = None;
                self.search_palette_files();
            }
            Target::File(path) => {
                self.palette_open = false;
                self.palette_view.clear();
                self.close_popup();
                self.open_file(&path, None);
            }
            Target::LocalFolder => self.open_browser(None),
            Target::CloneUrl(url) => self.open_browser(Some(url)),
            Target::CreateNamed(name) => self.create_named_project(name),
            Target::Theme(id) => {
                self.use_theme_id(&id);
                self.close_palette(tx);
            }
            Target::Machine(place) => {
                self.close_palette(tx);
                self.switch_to(&place, tx);
            }
            Target::AddMachine => {
                self.close_palette(tx);
                self.open_pairing(None, tx);
            }
            Target::Scheme(scheme) => {
                self.set_appearance(true, move |a| a.color_scheme = scheme);
                self.close_palette(tx);
            }
            Target::Action(action) => {
                self.close_palette(tx);
                self.run_action(action, tx);
            }
            Target::Thread(thread_id) => {
                self.close_palette(tx);
                self.open_on(&place, thread_id, tx);
            }
            Target::Project(project_id) => {
                self.close_palette(tx);
                self.on_row(&place, tx, |state, tx| {
                    state.in_window(tx, |state, _| state.new_thread(project_id));
                });
            }
            Target::MoveDraft(project_id) => {
                self.close_palette(tx);
                self.move_draft_on(&place, project_id, tx);
            }
        }
    }

    /// Runs a named action, shared by the palette and the keybindings.
    pub(crate) fn run_action(&mut self, action: crate::palette::PaletteAction, tx: &mut Tx) {
        use crate::palette::PaletteAction;
        // These show something of the thread, which a popup would leave behind it.
        if matches!(
            action,
            PaletteAction::ToggleTerminal
                | PaletteAction::ToggleDiff
                | PaletteAction::SearchContents
                | PaletteAction::ShowLinkedItems
                | PaletteAction::ShowSubagents
                | PaletteAction::FindInThread
                | PaletteAction::FindInBrowser
                | PaletteAction::FocusNext
                | PaletteAction::FocusPrevious
        ) {
            self.close_popup();
        }
        match action {
            PaletteAction::NewThread => self.start_new_thread(tx),
            PaletteAction::NewScratchThread => {
                self.start_scratch_thread();
            }
            PaletteAction::Triage => self.start_triage(),
            PaletteAction::CopyPromptLink => {
                self.copy_composer_prompt_link(false, tx);
                self.close_palette(tx);
            }
            PaletteAction::CopyPromptLinkWithContext => {
                self.copy_composer_prompt_link(true, tx);
                self.close_palette(tx);
            }
            PaletteAction::ToggleTerminal => self.toggle_terminal(tx),
            PaletteAction::ToggleDiff => self.toggle_diff_panel(tx),
            PaletteAction::SearchContents => {
                self.palette_open = false;
                self.toggle_project_search(tx);
            }
            PaletteAction::ToggleSettings => self.toggle_settings(),
            PaletteAction::OpenUsage => self.open_usage(),
            PaletteAction::OpenPullRequests => self.open_pull_requests(),
            PaletteAction::OpenIssues => self.open_issues(),
            PaletteAction::OpenWorkflows => {
                self.open_workflows();
                // The list is where the page's keys work; the closing palette would leave the
                // focus in a field.
                tx.focus_when_shown("workflows-list", false);
            }
            PaletteAction::ToggleThemeEditor => self.toggle_theme_editor(),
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
            PaletteAction::PinProject => {
                let current = self.draft_project.clone().or_else(|| {
                    self.thread
                        .as_ref()
                        .map(|t| t.summary.thread.project_id.clone())
                });
                if let Some(id) = current {
                    self.toggle_project_pin(id);
                }
            }
            PaletteAction::ShowLinkedItems => self.show_tab(crate::files::Tab::Linked),
            PaletteAction::ShowSubagents => self.show_tab(crate::files::Tab::Subagents),
            PaletteAction::FindInThread => {
                if self.thread.is_some() {
                    self.open_find(tx);
                }
            }
            PaletteAction::LinkPullRequest => self.open_link_pr(tx),
            PaletteAction::FindInBrowser => {
                self.close_palette(tx);
                self.find_in_browser(tx);
            }
            PaletteAction::CopyThreadReference => {
                self.copy_thread_reference(tx);
                self.close_palette(tx);
            }
            PaletteAction::CopyThreadLink => {
                if let Some(id) = self.selected.clone() {
                    self.copy_thread_link(id, tx);
                }
                self.close_palette(tx);
            }
            PaletteAction::ToggleBoringSidebar => {
                self.settings.boring_sidebar = !self.settings.boring_sidebar;
                self.save_settings();
                self.close_palette(tx);
            }
            PaletteAction::FocusNext | PaletteAction::FocusPrevious => {
                self.close_palette(tx);
                self.cycle_focus(action == PaletteAction::FocusPrevious, tx);
            }
            PaletteAction::ProjectSettings => {
                let project = self.draft_project.clone().or_else(|| {
                    self.thread
                        .as_ref()
                        .map(|t| t.summary.thread.project_id.clone())
                });
                if let Some(id) = project.or_else(|| self.projects.first().map(|p| p.id.clone())) {
                    self.open_project_settings(id);
                }
            }
            PaletteAction::OpenSetting(index) => {
                self.close_palette(tx);
                let entry = crate::settings_search::index(self).get(index).cloned();
                if let Some(entry) = entry {
                    self.open_setting(&entry);
                }
            }
            PaletteAction::UseInAnotherApp => {
                self.close_palette(tx);
                self.open_mcp_use();
            }
            PaletteAction::RestartSession => self.restart_agent_session(),
            PaletteAction::OpenSettingsPage(index) => {
                self.open_settings();
                self.settings_page = index;
            }
            PaletteAction::DeleteCurrent => {
                if let Some(thread_id) = self.selected.clone() {
                    self.request_delete(thread_id);
                }
            }
        }
    }

    pub(crate) fn handle_global_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        self.note_input();
        self.note_key_press(event);
        self.recent.ctrl = event.mods.ctrl;
        if self.recent_key(event, tx) {
            return true;
        }
        if let Some(taken) = self.menu_key(event) {
            return taken;
        }
        // T3: Esc discards a dictation, and Send while one runs waits for its transcript.
        if self.voice_key(event, tx) {
            return true;
        }
        if self.quit_key(event, tx) {
            return true;
        }
        if self.popup_shown().is_some() {
            return self.popup_key(event, tx);
        }
        if matches!(event.key, RuneKey::Escape) && self.cancel_send() {
            return true;
        }
        // T3's details popover closes on Escape unless a menu opened from it takes the key.
        if matches!(event.key, RuneKey::Escape)
            && self.details_popover
            && self.branch_picker.is_none()
            && !self.workspace_menu_open
        {
            self.details_popover = false;
            return true;
        }
        // The machines listed in the project filter take the focus from its search field.
        if matches!(event.key, RuneKey::Escape) && self.scope_picker.is_some() {
            self.close_scope_picker();
            return true;
        }
        if matches!(event.key, RuneKey::Escape) && self.has_selection() && !self.palette_open {
            self.clear_selection();
            return true;
        }
        if self.settings_search_opens(event, tx) {
            return true;
        }
        let typing = tx.focused().is_some_and(|key| {
            key.ends_with("composer")
                || key.ends_with("input")
                || key.ends_with("search")
                || key.ends_with("terminal-input")
        });
        if !self.palette_open && !self.cs().picker.open && self.usage_key(event, typing) {
            return true;
        }
        if !self.palette_open
            && !self.cs().picker.open
            && (self.pr_key(event, typing)
                || self.issues_key(event, typing)
                || self.workflows_key(event, typing, tx))
        {
            return true;
        }
        // T3's digit keys pick the open question's options while nothing has focus.
        if tx.focused().is_none()
            && !(event.mods.ctrl || event.mods.cmd || event.mods.alt)
            && let RuneKey::Text(text) = &event.key
            && let Some(n @ 1..=9) = text.chars().next().and_then(|c| c.to_digit(10))
            && self.pick_question_option(n as usize - 1)
        {
            return true;
        }
        let backtick = matches!(&event.key, RuneKey::Text(text) if text == "`")
            || matches!(&event.key, RuneKey::Command('`'));
        if backtick && (event.mods.ctrl || event.mods.cmd) {
            self.toggle_terminal(tx);
            return true;
        }
        if self.action_shortcut(event, tx) {
            return true;
        }
        let ctrl_z = (event.mods.ctrl || event.mods.cmd)
            && !event.mods.shift
            && matches!(&event.key, RuneKey::Text(t) if t == "z")
                | matches!(&event.key, RuneKey::Command('z'));
        if self.undo_shown().is_some() {
            // T3's notice claims Ctrl+Z until the next other key; after that `thread.undo` takes
            // it outside a text field.
            let fresh = |s: &AppState| s.undo.as_ref().is_some_and(|undo| undo.fresh);
            if ctrl_z && self.asker(fresh).is_some() {
                self.undo_last();
                return true;
            }
            if !ctrl_z {
                self.everywhere(|state| {
                    if let Some(undo) = &mut state.undo {
                        undo.fresh = false;
                    }
                });
            }
        }
        // T3's keybindings: the defaults merged with keybindings.json (the composer runs its own
        // commands with its keys).
        // Focus in a side chat's composer makes its context and its commands that thread's.
        let pane = match tx.focused().map(crate::composer::pane_of_focus) {
            Some(Some(pane)) => Some(pane),
            // An open picker takes the keys of the composer it belongs to.
            _ => self.open_picker_pane().unwrap_or_default(),
        };
        if let Some(command) = self.as_pane(&pane, |state| state.bound_command(event, tx))
            && !crate::keys::COMPOSER_COMMANDS.contains(&command.as_str())
            && self.as_pane(&pane, |state| state.run_command(&command, tx))
        {
            return true;
        }
        self.diff_panel
            .as_mut()
            .is_some_and(|panel| panel.view.key(event, tx))
            || self.type_to_focus(event, tx)
    }

    /// Runs a job off the UI thread.
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + MaybeSend + 'static) {
        self.platform.spawn(Box::pin(task));
    }

    /// Runs blocking work off the UI thread.
    pub(crate) fn spawn_blocking(&self, work: impl FnOnce() + MaybeSend + 'static) {
        self.platform.spawn_blocking(Box::new(work));
    }

    /// Waits for `future` on the test engine's runtime.
    #[cfg(test)]
    pub(crate) fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.rt
            .as_ref()
            .expect("a window over a test engine")
            .block_on(future)
    }

    /// Runs `operation` off the UI thread and delivers its message to `poll`.
    pub(crate) fn spawn_message(
        &self,
        operation: impl Future<Output = Incoming> + MaybeSend + 'static,
    ) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        self.spawn(async move {
            if sender.send(operation.await).is_ok() {
                wake();
            }
        });
    }

    /// T3's "Regenerate title": asks for each thread's title again, then says what changed.
    pub(crate) fn regenerate_titles(&mut self, ids: Vec<ThreadId>) {
        let previous: Vec<(ThreadId, String)> = ids
            .into_iter()
            .map(|id| {
                let title = self
                    .threads
                    .iter()
                    .find(|s| s.thread.id == id)
                    .map(|s| s.thread.title.clone())
                    .unwrap_or_default();
                (id, title)
            })
            .collect();
        let client = self.client.clone();
        self.spawn_message(async move {
            let regenerate = |id: ThreadId, before: String| {
                let client = client.clone();
                async move {
                    client
                        .regenerate_title(&id)
                        .await
                        .map(|after| after == before)
                        .map_err(|error| crate::client_calls::engine_text(&error))
                }
            };
            // A page has no runtime to spawn on: one after the other there.
            #[cfg(target_arch = "wasm32")]
            let outcomes = {
                let mut outcomes = Vec::new();
                for (id, before) in previous {
                    outcomes.push(regenerate(id, before).await);
                }
                outcomes
            };
            #[cfg(not(target_arch = "wasm32"))]
            let outcomes = {
                let tasks: Vec<_> = previous
                    .into_iter()
                    .map(|(id, before)| tokio::spawn(regenerate(id, before)))
                    .collect();
                let mut outcomes = Vec::new();
                for task in tasks {
                    outcomes.push(task.await.unwrap_or_else(|e| Err(e.to_string())));
                }
                outcomes
            };
            Incoming::TitlesRegenerated(outcomes)
        });
    }

    /// T3's `titleRegenerationToast`: failures first, then how many titles were kept.
    pub(crate) fn titles_regenerated(&mut self, outcomes: &[Result<bool, String>]) {
        let total = outcomes.len();
        let failures: Vec<&String> = outcomes.iter().filter_map(|o| o.as_ref().err()).collect();
        if let Some(first) = failures.first() {
            let title = if total == 1 {
                t!("Failed to regenerate thread title")
            } else {
                t!(
                    "{total, plural, one {Failed to regenerate {failed} of {total} thread titles} other {Failed to regenerate {failed} of {total} thread titles}}",
                    failed = failures.len(),
                    total = total
                )
            };
            let message = (*first).clone();
            self.toast(
                title,
                Some(message),
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        let kept = outcomes.iter().filter(|o| matches!(o, Ok(true))).count();
        if kept == 0 {
            return;
        }
        if total == 1 {
            self.toast(
                t!("Title kept"),
                Some(t!("The current title already fits this thread.")),
                false,
                ochre_wire::source_control::Cta::None,
            );
        } else if kept == total {
            self.toast(
                t!("Titles kept"),
                Some(t!("The current titles already fit these threads.")),
                false,
                ochre_wire::source_control::Cta::None,
            );
        } else {
            self.toast(
                t!(
                    "{total, plural, one {Kept {kept} of {total} titles} other {Kept {kept} of {total} titles}}",
                    kept = kept,
                    total = total
                ),
                Some(t!("Those titles already fit their threads.")),
                false,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    pub(crate) fn spawn_unit(
        &self,
        operation: impl Future<Output = Result<(), String>> + Send + 'static,
    ) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        // A side chat's failures show in its own pane.
        let pane = self.subject_pane();
        self.spawn(async move {
            if let Err(error) = operation.await {
                let message = match pane {
                    Some(id) => Incoming::SideChatFailed { id, error },
                    None => Incoming::Failed(error),
                };
                if sender.send(message).is_ok() {
                    wake();
                }
            }
        });
    }

    /// T3's pending Stop: asked for, and the run has not ended (it times out after 10 s).
    pub(crate) fn is_stopping(&self) -> bool {
        self.stop_requested.as_ref().is_some_and(|(id, at)| {
            self.subject_id().as_ref() == Some(id) && self.clock - at < 10.0 && self.is_running()
        })
    }

    pub(crate) fn is_running(&self) -> bool {
        self.view()
            .is_some_and(|thread| thread.summary.activity != ThreadActivity::Idle)
    }

    /// Queued messages waiting on the open thread, oldest first; not Ochre's own news to the agent
    /// (T3's `getUserQueuedThreadRuns`).
    pub(crate) fn queued(&self) -> Vec<(TurnId, String, bool)> {
        let Some(thread) = self.view() else {
            return Vec::new();
        };
        thread
            .turns
            .iter()
            .filter(|t| t.status == ochre_core::TurnStatus::Queued && t.waiting)
            .filter_map(|t| {
                let text = thread.items.iter().find_map(|i| match &i.kind {
                    ochre_core::ItemKind::UserMessage { text }
                        if i.turn_id == t.id
                            && crate::task_news_ui::notice(thread, i).is_none() =>
                    {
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
        let Some(thread) = self.view() else {
            return false;
        };
        if self.is_running() || !self.cs().edit.text.trim().is_empty() || self.workspace_blocks() {
            return false;
        }
        thread.turns.iter().any(|t| t.waiting && t.held)
            || self.message_waits_for_folder()
            || thread
                .turns
                .iter()
                .filter(|t| !t.waiting)
                .max_by_key(|t| t.created_at)
                .is_some_and(|t| t.status == ochre_core::TurnStatus::Interrupted)
    }

    pub(crate) fn resume_thread(&mut self) {
        let Some(thread_id) = self.subject_id() else {
            return;
        };
        let held = self.message_waits_for_folder()
            || self
                .view()
                .is_some_and(|t| t.turns.iter().any(|t| t.waiting && t.held));
        let client = self.client.clone();
        self.spawn_unit(async move {
            if held {
                client.resume_queue(&thread_id).await
            } else {
                // T3's continuation text.
                client
                    .send_message(&thread_id, "Continue where you left off.")
                    .await
                    .map(|_| ())
            }
            .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    pub(crate) fn send_queued_now(&mut self, turn_id: TurnId) {
        if self.workspace_blocks() {
            return;
        }
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .send_queued_now(&turn_id)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    pub(crate) fn remove_queued(&mut self, turn_id: TurnId) {
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .cancel_queued(&turn_id)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    /// T3's Edit: the message goes into the composer while its queue row says "Editing in the
    /// composer"; sending replaces the queued message, Cancel brings the draft back.
    pub(crate) fn edit_queued(&mut self, turn_id: TurnId, text: String, tx: &mut Tx) {
        let previous = match self.cs_mut().editing_queued.take() {
            // Editing another one: the draft from before the first edit is what Cancel restores.
            Some((_, previous)) => previous,
            None => self.cs().draft_text(),
        };
        self.cs_mut().fill(&text);
        self.cs_mut().editing_queued = Some((turn_id, previous));
        self.composer_changed();
        tx.focus(self.ckey("composer"), false);
    }

    pub(crate) fn cancel_queued_edit(&mut self) {
        if let Some((_, previous)) = self.cs_mut().editing_queued.take() {
            self.cs_mut().fill(&previous);
            self.composer_changed();
        }
    }

    /// T3's thread.steerQueuedMessage: the next queued message joins the running turn.
    pub(crate) fn steer_next_queued(&mut self) {
        if let Some((turn_id, _, _)) = self.queued().first().cloned() {
            self.send_queued_now(turn_id);
        }
    }

    /// T3's Ctrl+Alt+Enter: in a thread, send and start a new thread; in a draft, send and keep
    /// the draft open (composer.sendBackground).
    pub(crate) fn send_and_new_thread(&mut self, tx: &mut Tx) {
        if !self.can_send() {
            return;
        }
        // T3's `composer.sendAndNewThread` sends from any thread's composer, an embedded one
        // included, then starts a new thread in the main view.
        if self.subject.get_mut().is_some() || self.selected.is_some() {
            self.send_composer_as(false);
            self.start_new_thread(tx);
        } else {
            self.send_as(SendAs {
                in_background: true,
                ..SendAs::default()
            });
        }
    }

    /// T3's `composer.sendAndNextThread`: send, then open the thread after this one in the
    /// sidebar (settled and snoozed ones are passed over, the list does not wrap), or start a
    /// new thread at its end. While Enter alone does not send, the same chord with an empty
    /// prompt sends the first queued message instead.
    pub(crate) fn send_and_next_thread(&mut self, tx: &mut Tx) {
        let requires = self
            .settings
            .send_shortcut
            .requires_modifier(&self.cs().edit.text);
        if requires && self.cs().edit.text.trim().is_empty() && !self.queued().is_empty() {
            self.steer_next_queued();
            return;
        }
        if !self.can_send() {
            return;
        }
        if self.subject.get_mut().is_some() || self.selected.is_none() {
            self.send_and_new_thread(tx);
            return;
        }
        // Snapshot the target first: starting a turn can move this thread in the list.
        let now = now_millis();
        let order = self.sidebar_thread_order();
        let next = self
            .selected
            .as_ref()
            .and_then(|s| {
                let open = |(place, id): &(_, ThreadId)| *place == self.place && id == s;
                order.iter().position(open)
            })
            .and_then(|at| {
                order.iter().skip(at + 1).find(|(place, id)| {
                    let state = self.at(place).filter(|state| !state.row_away());
                    state
                        .and_then(|state| state.summary_of(id))
                        .is_some_and(|s| {
                            !matches!(
                                crate::shelf::place(s, now),
                                crate::shelf::Place::Settled | crate::shelf::Place::Snoozed
                            )
                        })
                })
            })
            .cloned();
        self.send_composer_as(false);
        match next {
            Some((place, id)) => self.open_on(&place, id, tx),
            None => self.start_new_thread(tx),
        }
    }

    /// The threads in sidebar order (T3's thread.previous / thread.next and Ctrl+1..9).
    pub(crate) fn sidebar_thread_order(&self) -> Vec<(crate::machines::Place, ThreadId)> {
        crate::sidebar_list::thread_order(self)
    }

    /// Opens the thread `offset` places from the open one in sidebar order.
    pub(crate) fn step_thread(&mut self, offset: isize, tx: &mut Tx) {
        let order = self.sidebar_thread_order();
        if order.is_empty() {
            return;
        }
        let at = self.selected.as_ref().and_then(|s| {
            let open = |(place, id): &(_, ThreadId)| *place == self.place && id == s;
            order.iter().position(open)
        });
        let next = match at {
            Some(i) => (i as isize + offset).clamp(0, order.len() as isize - 1) as usize,
            None if offset < 0 => order.len() - 1,
            None => 0,
        };
        let (place, id) = order[next].clone();
        self.open_on(&place, id, tx);
    }

    /// T3's thread.copyReference: the thread's pull request link, else the thread itself.
    pub(crate) fn copy_thread_reference(&mut self, tx: &mut Tx) {
        // T3 (#52141): an open right-panel surface with its own address comes first.
        if self.copy_surface_reference(tx) {
            return;
        }
        let Some(thread) = &self.thread else {
            return;
        };
        let pr = self.git.status.as_ref().and_then(|s| s.pr.clone());
        match pr {
            Some(pr) => {
                tx.copy(pr.url.clone());
                self.toast(
                    t!("PR link copied"),
                    None,
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
            None => {
                let title = thread.summary.thread.title.clone();
                tx.copy(format!("{title} (thread {})", thread.summary.thread.id));
                self.toast(
                    t!("Thread copied"),
                    None,
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
        }
    }

    /// What the active right-panel tab gives `thread.copyReference`: its browser URL, file path
    /// or folder path, with the palette row's title and the toast's. `None` when it has none.
    pub(crate) fn surface_reference(&self) -> Option<SurfaceReference> {
        use crate::files::Tab;
        if !self.right_panel_open() {
            return None;
        }
        let root = self.workspace_root();
        Some(match self.active_tab()? {
            Tab::Browser(id) => SurfaceReference {
                value: self
                    .browser
                    .tab(id)
                    .and_then(|tab| tab.nav.url())
                    .map(str::trim)
                    .filter(|url| !url.is_empty())?
                    .to_owned(),
                palette: t!("Copy browser URL"),
                copied: t!("Browser URL copied"),
                keywords: "copy browser preview url link reference",
            },
            Tab::File(path) => SurfaceReference {
                value: root?.join(path).display().to_string(),
                palette: t!("Copy file path"),
                copied: t!("File path copied"),
                keywords: "copy file path link reference",
            },
            Tab::Files => SurfaceReference {
                value: root?.display().to_string(),
                palette: t!("Copy folder path"),
                copied: t!("Folder path copied"),
                keywords: "copy folder directory path files reference",
            },
            _ => return None,
        })
    }

    fn copy_surface_reference(&mut self, tx: &mut Tx) -> bool {
        let Some(found) = self.surface_reference() else {
            return false;
        };
        tx.copy(found.value.clone());
        self.toast(
            found.copied,
            Some(found.value),
            false,
            ochre_wire::source_control::Cta::None,
        );
        true
    }

    /// T3's pullRequest.copyNumber.
    pub(crate) fn copy_pr_number(&mut self, tx: &mut Tx) -> bool {
        let Some(pr) = self.git.status.as_ref().and_then(|s| s.pr.clone()) else {
            return false;
        };
        tx.copy(format!("#{}", pr.number));
        true
    }

    /// T3's appearance.cycle: System, Light, Dark.
    pub(crate) fn cycle_appearance(&mut self) {
        use ochre_wire::settings::ColorScheme;
        self.set_appearance(true, |a| {
            a.color_scheme = match a.color_scheme {
                ColorScheme::System => ColorScheme::Light,
                ColorScheme::Light => ColorScheme::Dark,
                ColorScheme::Dark => ColorScheme::System,
            }
        });
        // T3's "Appearance: Light" toast.
        let label = match self.settings.appearance.color_scheme {
            ColorScheme::System => t!("System"),
            ColorScheme::Light => t!("Light"),
            ColorScheme::Dark => t!("Dark"),
        };
        self.toast(
            t!("Appearance: {label}", label = label),
            None,
            false,
            ochre_wire::source_control::Cta::None,
        );
    }

    /// T3's workspace.focusNext / focusPrevious (F6): sidebar, composer, terminal.
    pub(crate) fn cycle_focus(&mut self, back: bool, tx: &mut Tx) {
        let mut regions = vec!["sidebar-search".to_owned(), "composer".to_owned()];
        if let Some(id) = self.active_terminal_id() {
            regions.push(crate::terminals::input_key(&id));
        }
        let current = tx.focused().map(str::to_owned);
        let at = current
            .as_deref()
            .and_then(|f| regions.iter().position(|r| f.ends_with(r.as_str())));
        let n = regions.len();
        let next = match at {
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None if back => n - 1,
            None => 0,
        };
        tx.focus(regions[next].clone(), false);
    }

    pub(crate) fn can_send(&self) -> bool {
        (self.subject.borrow().is_some() || !self.launching)
            && (!self.cs().edit.text.trim().is_empty()
                || !self.cs().pending.is_empty()
                || self.voice_freezes(&self.subject_pane()))
            && self.has_subject()
            && !self.workspace_blocks()
    }
}

/// The archived half of every thread listed, oldest last.
fn archived_of(all: Vec<ThreadSummary>) -> Vec<ThreadSummary> {
    all.into_iter()
        .filter(|summary| summary.thread.archived)
        .collect()
}

pub(crate) fn seeded_edit(value: Option<&str>) -> TextEdit {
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
        self.importing = true;
        self.start.importing = crate::start_screen::shown(self);
        self.import_status = None;
        let client = self.client.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        self.spawn(async move {
            let done = client
                .call::<ochre_wire::method::T3Import>(ochre_wire::Empty {})
                .await
                .map_err(|error| crate::client_calls::engine_text(&error));
            if sender.send(Incoming::ImportFinished(done)).is_ok() {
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
        // These open a page or a dialog of that machine.
        let fills_window = matches!(
            picked,
            Some(
                "new-thread-on-branch"
                    | "project-settings"
                    | "fork"
                    | "tools"
                    | "turn-into-project"
                    | "move-workspace"
                    | "find"
            )
        );
        if fills_window && !self.front {
            let picked = picked.map(str::to_owned);
            self.in_window(tx, move |state, tx| {
                state.thread_menu_pick(thread_id, picked.as_deref(), tx);
            });
            return;
        }
        match picked {
            Some("rename") => self.start_rename(thread_id, tx),
            Some("archive") => self.archive_thread(thread_id),
            Some("mark-unread") => self.mark_thread_unread(thread_id),
            Some("new-thread-on-branch") => self.new_thread_on_branch(thread_id),
            Some("copy-thread") => self.copy_thread_link(thread_id, tx),
            Some("project-settings") => {
                if let Some(project) = self.project_of(&thread_id) {
                    self.open_project_settings(project);
                }
            }
            Some("unarchive") => self.unarchive_thread(thread_id),
            Some("fork") => self.fork_thread(thread_id),
            Some("tools") => self.thread_tools = Some(thread_id),
            Some("turn-into-project") => self.turn_into_project(thread_id),
            Some("move-workspace") => self.open_move_dialog(thread_id, None, tx),
            Some("retitle") => {
                self.regenerate_titles(vec![thread_id]);
            }
            Some("delete") => self.request_delete(thread_id),
            Some("pin") => self.shelve(thread_id, ochre_wire::threads::ShelfAction::Pin),
            Some("unpin") => self.shelve(thread_id, ochre_wire::threads::ShelfAction::Unpin),
            Some("settle") => self.shelve(thread_id, ochre_wire::threads::ShelfAction::Settle),
            Some("unsettle") => self.shelve(thread_id, ochre_wire::threads::ShelfAction::Unsettle),
            Some("wake") => self.shelve(thread_id, ochre_wire::threads::ShelfAction::Wake),
            Some("filter") => {
                let place = self.place.clone();
                let project = self.project_of(&thread_id).map(|project| (place, project));
                self.tell_window(tx, move |state, _| {
                    let group = project.map(|(place, id)| state.same_projects(&place, &id));
                    state.scope_to(group.unwrap_or_default());
                });
            }
            Some("filter-all") => self.tell_window(tx, |state, _| state.scope_to(Vec::new())),
            Some(choice @ ("auto-settle-follow" | "auto-settle-never")) => {
                if let Some(mut shelf) = self.shelf_of(&thread_id) {
                    shelf.never_auto_settle = choice == "auto-settle-never";
                    let client = self.client.clone();
                    self.spawn_unit(async move {
                        client
                            .set_shelf(&thread_id, shelf)
                            .await
                            .map_err(|e| crate::client_calls::engine_text(&e))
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
                self.snooze_custom_for(vec![thread_id], tx);
            }
            Some("snooze-forever") => {
                self.shelve(thread_id, ochre_wire::threads::ShelfAction::Snooze(None))
            }
            Some(id) if id.starts_with("snooze:") => {
                if let Ok(until) = id["snooze:".len()..].parse() {
                    self.shelve(
                        thread_id,
                        ochre_wire::threads::ShelfAction::Snooze(Some(until)),
                    );
                }
            }
            Some(pick) if pick == "group" || pick == "ungroup" || pick.starts_with("group:") => {
                self.group_pick(&[thread_id], pick, tx);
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
            && let Some(fold) = crate::view::fold_over(thread, self, &item)
        {
            self.expanded.insert(fold);
        }
        self.follow.jump("timeline");
        tx.scroll_into_view(item.to_string());
    }

    /// The summary of a thread the window lists, archived ones included.
    pub(crate) fn summary_of(&self, id: &ThreadId) -> Option<&ThreadSummary> {
        self.threads
            .iter()
            .chain(&self.archived)
            .find(|s| &s.thread.id == id)
    }

    /// The folder a thread works in: its worktree, else its project's.
    pub(crate) fn thread_cwd(&self, id: &ThreadId) -> Option<String> {
        let thread = &self.summary_of(id)?.thread;
        match &thread.worktree {
            Some(worktree) => Some(worktree.path.clone()),
            None => self
                .projects
                .iter()
                .find(|p| p.id == thread.project_id)
                .map(|p| p.root.clone()),
        }
    }

    /// The last finished turn the provider can branch from, if any.
    pub(crate) fn fork_point(&self, thread_id: &ThreadId) -> Option<ochre_core::TurnId> {
        self.summary_of(thread_id)?.fork_turn.clone()
    }

    /// Starts a new thread from the thread's last finished turn (T3 "Fork").
    pub(crate) fn fork_thread(&mut self, thread_id: ThreadId) {
        self.header_menu_open = false;
        let Some(turn_id) = self.fork_point(&thread_id) else {
            return;
        };
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .fork_thread(&thread_id, &turn_id, "")
                .await
                .map(|_| ())
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }
}

pub(crate) fn now_ms() -> i64 {
    ochre_core::time::now_millis()
}

#[cfg(test)]
mod tests {
    use crate::diff_sources::turn_signature;
    use ochre_core::{CheckpointRef, ThreadId, Turn, TurnId, TurnStatus};

    #[test]
    fn edit_from_here_brings_review_comments_back_as_chips() {
        let comment = crate::review::ReviewComment::for_file("c", "a.rs", 1, 1, "hm", "x\n");
        let mut sent = rune::TextEdit::default();
        sent.replace_text("fix  please");
        sent.replace_with_pill(4..4, comment.element(), &comment.label());
        let wire = crate::commands::serialize(&sent);
        assert!(wire.contains("[Review comment: "));

        let mut state = crate::browser_ui::tests::state();
        state.rollback_prompt = Some(wire.clone());
        state.restore_rolled_back();
        let edit = &state.cs().edit;
        assert_eq!(edit.text, "fix a.rs L1 please");
        assert_eq!(edit.pills().count(), 1);
        assert_eq!(crate::commands::serialize(edit), wire);
    }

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
            cancelled_steers: Vec::new(),
            provider_cursor: None,
            output: Default::default(),
            continuation: false,
            waiting: false,
            held: false,
            queue_order: None,
            idle_compaction: None,
            scheduled_task_id: None,
            notification: None,
            provider: None,
            provider_instance: None,
            selection: None,
            folder_checkpoints: Default::default(),
            checkpoint_root: None,
            own_session: false,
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
