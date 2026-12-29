use crate::access;
use crate::process::Tie as _;
use crate::provider::{self, SessionConfig, SessionInput, SessionOutput};
use crate::store::{Store, StoreError};
use ochre_core::handoff;
use ochre_core::*;
pub use ochre_wire::git::RefSelection;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

#[path = "acp_auth.rs"]
pub mod acp_auth;
#[path = "acp_registry.rs"]
pub mod acp_registry;
#[path = "acp_sessions.rs"]
pub mod acp_sessions;
#[path = "agent_sessions.rs"]
pub mod agent_sessions;
#[path = "agent_sessions_codex.rs"]
pub(crate) mod agent_sessions_codex;
#[path = "agent_sessions_import.rs"]
pub mod agent_sessions_import;
#[path = "agent_tools.rs"]
pub mod agent_tools;
#[path = "antigravity.rs"]
pub mod antigravity;
#[path = "checkout_guard.rs"]
mod checkout_guard;
#[path = "claude_default.rs"]
mod claude_default;
#[path = "claude_options.rs"]
mod claude_options;
#[path = "cleanup.rs"]
pub mod cleanup;
#[path = "delegation.rs"]
pub mod delegation;
#[path = "feed_sources.rs"]
mod feed_sources;
#[path = "forge_ops.rs"]
pub mod forge_ops;
#[path = "html_render/facade.rs"]
mod html_facade;
#[path = "issues_ops.rs"]
pub mod issues_ops;
#[path = "keep_awake.rs"]
pub mod keep_awake;
#[path = "keybinding_service.rs"]
pub mod keybinding_service;
#[path = "mcp_app/facade.rs"]
mod mcp_app_facade;
#[path = "model_refresh.rs"]
mod model_refresh;
#[path = "multi_repo.rs"]
pub mod multi_repo;
#[path = "pr_page_ops.rs"]
pub mod pr_page_ops;
#[path = "pr_watch.rs"]
pub mod pr_watch;
#[path = "pull_requests.rs"]
pub mod pull_requests;
#[path = "remote_key.rs"]
pub(crate) mod remote_key;
#[path = "review_guide_ops.rs"]
pub mod review_guide_ops;
#[path = "scheduled_tasks.rs"]
pub mod scheduled_tasks;
#[path = "scheduled_webhooks.rs"]
pub mod scheduled_webhooks;
#[path = "scratch.rs"]
pub mod scratch;
#[path = "scripts.rs"]
mod scripts;
#[path = "secret_requests.rs"]
pub mod secret_requests;
#[path = "settle.rs"]
mod settle;
#[path = "source_control.rs"]
pub mod source_control;
#[path = "steers.rs"]
pub mod steers;
#[path = "theme_service.rs"]
mod theme_service;
#[path = "thread_groups.rs"]
mod thread_groups;
#[path = "thread_mcp.rs"]
pub mod thread_mcp;
#[path = "thread_run.rs"]
pub mod thread_run;
#[path = "thread_workspace.rs"]
mod thread_workspace;
#[path = "usage_service.rs"]
mod usage_service;
pub use usage_service::UsageReport;
#[path = "workflows.rs"]
pub mod workflows;
#[path = "worktree_handoff.rs"]
pub mod worktree_handoff;
#[path = "worktree_setup.rs"]
pub mod worktree_setup;

#[derive(Debug, thiserror::Error)]
pub enum OchreError {
    #[error(transparent)]
    Command(#[from] CommandError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The managed policy cannot be used (startup) or forbids this (T3's wording).
    #[error("{0}")]
    Policy(String),
    /// Threads without a project are off or could not be set up; the message is T3's.
    #[error(transparent)]
    Scratch(scratch::ScratchError),
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Data directory (ADR-004).
    pub home: PathBuf,
    /// `claude` executable; found on PATH when `None`.
    pub claude_binary: Option<PathBuf>,
    /// `opencode` executable; found on PATH when `None`.
    pub opencode_binary: Option<PathBuf>,
    /// The GitHub CLI; `gh` on PATH when `None` (`OCHRE_GH_BIN`).
    pub gh_binary: Option<PathBuf>,
    /// The GitLab CLI; `glab` on PATH when `None` (`OCHRE_GLAB_BIN`).
    pub glab_binary: Option<PathBuf>,
    /// Where Ochre's MCP server listens, known before any session starts (a turn resumed at
    /// open gets the server too); 0 when none runs.
    pub mcp_port: u16,
}

/// An instance id for a new added agent: the name, made unique (T3's instance ids: letters,
/// digits, `-` and `_`).
fn unique_instance_id(existing: &[crate::settings::AcpAgent], name: &str) -> String {
    let base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let base = if base.is_empty() {
        "agent".to_owned()
    } else {
        base
    };
    let mut id = base.clone();
    let mut n = 2;
    while existing.iter().any(|a| a.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// An `OCHRE_*_BIN` override; set but empty counts as unset.
fn bin_override(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            home: crate::paths::home(),
            claude_binary: bin_override("OCHRE_CLAUDE_BIN"),
            opencode_binary: bin_override("OCHRE_OPENCODE_BIN"),
            gh_binary: bin_override("OCHRE_GH_BIN"),
            glab_binary: bin_override("OCHRE_GLAB_BIN"),
            mcp_port: 0,
        }
    }
}

/// What [`Ochre::events_since`] found.
#[derive(Clone, Debug)]
pub enum EventsSince {
    /// The events after the cursor, with the seq of the newest one in the log.
    Events {
        head: u64,
        events: Vec<(u64, Event)>,
    },
    /// The log no longer holds the event after the cursor (trimmed, or the cursor is ahead of it):
    /// start from a snapshot.
    Gone { head: u64 },
}

pub use ochre_wire::Update;

struct LaunchSpec {
    enabled: bool,
    binary: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// Why it cannot launch (an added ACP agent that is missing or not installed).
    error: Option<String>,
    /// An added ACP agent's sign-in method.
    auth_method: Option<String>,
    /// Cleared from the inherited environment before `env` applies.
    env_remove: Vec<String>,
}

/// The git half of [`Ochre::switch_ref`]; also the project's local default branch, a base for
/// a thread moving into a worktree.
fn pick_ref(
    scope: &multi_repo::RefScope,
    name: &str,
    create: bool,
    assert_idle: &dyn Fn(&std::path::Path) -> Result<(), String>,
) -> Result<(RefSelection, Option<String>), String> {
    let text = |e: ochre_git::WorktreeError| e.to_string();
    let path_string = |p: &std::path::Path| p.to_string_lossy().into_owned();
    if create {
        assert_idle(scope.cwd())?;
        let branch = ochre_git::create_ref(scope.cwd(), name).map_err(text)?;
        let worktree_path = scope.worktree.as_deref().map(path_string);
        return Ok((
            RefSelection {
                branch,
                worktree_path,
            },
            None,
        ));
    }
    let refs = ochre_git::list_refs(scope.cwd()).map_err(text)?;
    let base = refs
        .iter()
        .find(|r| r.default && !r.remote)
        .map(|r| r.name.clone());
    let mut picked = refs
        .into_iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| ochre_git::GitRef {
            name: name.to_owned(),
            remote: false,
            current: false,
            default: false,
            worktree_path: None,
        });
    // T3's `resolveConfirmedSelectedRef`: trust "checked out there" only after a look.
    if let Some(path) = picked.worktree_path.clone() {
        let there = ochre_git::checked_out_branch(std::path::Path::new(&path))
            .ok()
            .flatten();
        if there.as_deref() != Some(name) {
            picked.worktree_path = None;
        }
    }
    let target = if scope.one_of_several {
        // The thread's other repositories stay where they are, so this one does too.
        if let Some(path) = picked.worktree_path.as_deref()
            && !ochre_git::same_folder(std::path::Path::new(path), scope.cwd())
        {
            return Err(format!(
                "{name} is checked out in {path}. Pick another branch, or work on it there."
            ));
        }
        ochre_git::SelectionTarget {
            checkout_cwd: scope.cwd().to_path_buf(),
            next_worktree: scope.worktree.clone(),
            reuse: false,
        }
    } else {
        ochre_git::selection_target(&scope.root, scope.worktree.as_deref(), &picked)
    };
    let branch = if target.reuse {
        picked.name.clone()
    } else {
        assert_idle(&target.checkout_cwd)?;
        ochre_git::switch_ref(&target.checkout_cwd, &picked.name).map_err(text)?
    };
    let worktree_path = target.next_worktree.as_deref().map(path_string);
    Ok((
        RefSelection {
            branch,
            worktree_path,
        },
        base,
    ))
}

pub use ochre_wire::threads::{LaunchThread, NewWorktree};

pub use ochre_wire::projects::ImportSummary;

pub use ochre_wire::providers::ProviderStatus;
pub use ochre_wire::thread_notify::Notice;
pub use ochre_wire::{ChildStatus, DiffTurn, ThreadSummary, ThreadView, Timing};
use ochre_wire::{LAST_REPLY_CHARS, WorkspaceMissing, turn_signature};

/// The service facade. Cheap to clone. Every user capability is a method here (ADR-007).
#[derive(Clone)]
pub struct Ochre {
    inner: Arc<Inner>,
}

struct Inner {
    config: Config,
    access: access::Access,
    reach: Arc<crate::reach::Reach>,
    mcp_port: std::sync::atomic::AtomicU16,
    tasks: scheduled_tasks::Tasks,
    hooks: scheduled_webhooks::Hooks,
    thread_tokens: Mutex<thread_mcp::ThreadTokens>,
    milestones: Arc<crate::milestones::Hub>,
    state: RwLock<State>,
    store: tokio::sync::Mutex<Store>,
    updates: broadcast::Sender<Update>,
    sessions: Mutex<HashMap<ThreadId, mpsc::UnboundedSender<SessionInput>>>,
    terminals: Arc<crate::terminals::Terminals>,
    /// Workspace file indexes for quick open and `@` mentions.
    files: crate::workspace::Indexes,
    provider_status: Mutex<HashMap<ProviderKind, ProviderStatus>>,
    model_manifest: crate::model_manifest::Service,
    outputs: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
    /// What the engine runs on: the user's settings with the managed policy laid over them.
    settings: RwLock<crate::settings::Settings>,
    /// The user's own settings, as stored in `settings.json`.
    stored_settings: RwLock<crate::settings::Settings>,
    /// Counts the settings writes, so a client can tell its copy went stale.
    settings_revision: std::sync::atomic::AtomicU64,
    /// Where a `settings.json` that did not parse was moved at start-up.
    settings_recovered: Option<std::path::PathBuf>,
    policy: crate::policy::ManagedPolicy,
    /// Claude Code's commands and skills, from a probe or the latest session's `init`.
    catalog: Mutex<Option<provider::Catalog>>,
    /// Claude Code's predicted next messages, newest last; at most [`MAX_PROMPT_SUGGESTIONS`].
    prompt_suggestions: Mutex<Vec<(ThreadId, PromptSuggestion)>>,
    /// The latest provider CLI versions found, by the URL they came from.
    latest_versions: Mutex<crate::provider_updates::LatestCache>,
    catalog_probing: std::sync::atomic::AtomicBool,
    /// OpenCode's model display names, once probed.
    /// What each ACP agent's `session/new` offered: its models and session options.
    /// Provider sign-ins in progress or finished, by target key.
    acp_auth: crate::acp_auth::Flows,
    /// Where the ACP Registry is read from.
    acp_registry: Mutex<crate::acp_registry::Source>,
    /// Keyed by provider, or `acp:<instance>` for an added agent.
    acp_catalogs: Mutex<HashMap<String, std::sync::Arc<crate::models::AcpCatalog>>>,
    acp_probing: Mutex<std::collections::HashSet<String>>,
    antigravity: Mutex<antigravity::Runtime>,
    usage: Mutex<usage_service::UsageState>,
    usage_scan: tokio::sync::Mutex<()>,
    usage_limits: Mutex<usage_service::LimitsState>,
    triage: Arc<crate::triage::TriageService>,
    /// The user's themes, read on first use.
    themes: Mutex<Option<Arc<Vec<crate::themes::Theme>>>>,
    keybindings: Mutex<keybinding_service::Cache>,
    /// The runtime the engine was opened on, for work started from a UI thread.
    runtime: tokio::runtime::Handle,
    /// The last worktree cleanup sweep, and the lock that keeps sweeps one at a time.
    cleanup_report: Mutex<Option<cleanup::CleanupReport>>,
    /// What deleted threads left, by the path of their worktree: "Delete the worktree too?" is
    /// answered after the thread, which held the record, is gone.
    left_worktrees: Mutex<HashMap<String, cleanup::LeftWorktree>>,
    cleanup_running: tokio::sync::Mutex<()>,
    favicons: crate::favicon::Cache,
    /// Terminals of "Stop this action when the thread settles" actions, by thread.
    stop_on_settle: Mutex<HashMap<ThreadId, std::collections::HashSet<String>>>,
    /// Settle actions run one at a time (T3's settle script semaphore).
    settle_slot: tokio::sync::Mutex<()>,
    /// Settled threads whose settle action waits for the last open thread in their worktree, by
    /// the worktree's path.
    held_settle_actions: Mutex<HashMap<ThreadId, String>>,
    /// Threads whose agent process has background work, as its session last said.
    background_work: Mutex<std::collections::HashSet<ThreadId>>,
    /// Threads without a project: the availability probe's answer.
    scratch: scratch::State,
    /// The `provider.turn` trace span of each open turn, closed when the turn finishes.
    turn_spans: Mutex<HashMap<TurnId, tracing::Span>>,
    /// The turn each thread's agent was asked to stop and has not said it stopped.
    stops_asked: Mutex<HashMap<ThreadId, TurnId>>,
    /// The handoffs each started turn's prompt carries, recorded once the provider starts it.
    deliveries: Mutex<HashMap<TurnId, Vec<HandoffDeliveryRecord>>>,
    /// Threads whose settings changed under a turn, by providers that read them at the start:
    /// the next turn gets a new session.
    outdated: Mutex<std::collections::HashSet<ThreadId>>,
    /// Turns whose session branches a native fork that has not reported a session yet, with the
    /// prompt they started with: a failure before then falls back to a portable fork.
    fork_starts: Mutex<HashMap<TurnId, (ThreadId, String)>>,
    /// Who wrote into which running turn, until the turn is over.
    steers: Mutex<steers::Book>,
    network: std::sync::OnceLock<provider::network_watch::NetworkReader>,
    /// Counts the times a pull request watch was called off, so one that is still being set up
    /// does not start after it.
    watch_stops: Mutex<HashMap<String, u64>>,
    /// How many times in a row Ochre resumed a thread after a usage limit and got no turn done.
    limit_resumes: Mutex<HashMap<ThreadId, usize>>,
    /// Woken when settings are saved, for tasks that follow a setting.
    settings_changed: tokio::sync::Notify,
    feeds: crate::feeds::Feeds,
    /// Prompt links waiting for the window, and whether a window has asked for them.
    prompt_links: Mutex<Vec<String>>,
    /// The GitHub repository of each project folder, read from git once.
    project_repositories: Mutex<HashMap<String, Option<crate::prompt_link::Repository>>>,
    window_attached: std::sync::atomic::AtomicBool,
    /// T3's resource monitor: the owner's process tree, sampled while someone watches.
    process_monitor: crate::process_monitor::ProcessMonitor,
    /// T3's `HostResources`: machine load and pressure, sampled while someone watches.
    host_resources: crate::host_resources::HostResources,
    /// T3's `PortDiscovery`: the dev servers threads started, polled while someone retains it.
    port_scanner: crate::port_scanner::PortScanner,
    /// T3's `PreviewManager`: the browser tabs of every thread.
    preview: crate::preview::PreviewRegistry,
    /// T3's agent browser tools over those tabs.
    automation: crate::automation::PreviewAutomation,
    pub(crate) html: crate::html_render::HtmlState,
    /// What MCP apps told each thread's agent.
    pub(crate) mcp_app_context: crate::mcp_app::context::Store,
    /// T3's browser history ("Recently used"), loaded on first use.
    browser_history: Mutex<Option<crate::preview::BrowserHistory>>,
    /// Review guide runs in flight or failed, by pull request key.
    guide_runs: Mutex<HashMap<String, crate::review_guide::Run>>,
    worktree_setups: worktree_setup::Setups,
    /// T3's workflow engine, once started; its task owns it (the engine calls back into this).
    workflows: std::sync::OnceLock<ochre_workflows::engine::WeakEngine>,
}

/// The variant name of a derived `Debug` value, without formatting its fields: the writer
/// refuses everything after the name.
fn variant_name(value: &impl std::fmt::Debug) -> String {
    struct Name(String);
    impl std::fmt::Write for Name {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for c in s.chars() {
                if !(c.is_alphanumeric() || c == '_') {
                    return Err(std::fmt::Error);
                }
                self.0.push(c);
            }
            Ok(())
        }
    }
    let mut name = Name(String::new());
    let _ = std::fmt::write(&mut name, format_args!("{value:?}"));
    name.0
}

/// What a commit leaves to do.
#[derive(Default)]
struct Done {
    effects: Vec<Effect>,
    threads_changed: bool,
}

impl Ochre {
    /// Opens the store in `config.home` and starts the worker. Must run inside a tokio runtime.
    pub async fn open(config: Config) -> Result<Self, OchreError> {
        // Agents are granted the attachments folder when they start, so it is there from the start.
        std::fs::create_dir_all(config.home.join("attachments"))?;
        // Nobody else on the machine reads the threads, tokens and settings in it.
        crate::secrets::owner_only(&config.home, 0o700);
        crate::paths::migrate_legacy_database(&config.home);
        crate::reclaim::run_requested(&config.home);
        let store = Store::open(&config.home.join("ochre.sqlite"))?;
        Self::with_store(config, store).await
    }

    /// Has sessions notice a VPN or Wi-Fi change with this reader. Set once, by the host process;
    /// without it they never do.
    pub fn watch_network(
        &self,
        read: impl Fn() -> provider::network_watch::Network + Send + Sync + 'static,
    ) {
        let reader = provider::network_watch::NetworkReader(Some(Arc::new(read)));
        let _ = self.inner.network.set(reader);
    }

    pub async fn with_store(config: Config, store: Store) -> Result<Self, OchreError> {
        let policy = crate::policy::load_system().map_err(|e| OchreError::Policy(e.to_string()))?;
        Self::with_policy(config, store, policy).await
    }

    /// [`Self::with_store`] under a policy the caller loaded (tests, and `ochre policy`).
    pub async fn with_policy(
        config: Config,
        store: Store,
        policy: crate::policy::ManagedPolicy,
    ) -> Result<Self, OchreError> {
        // The "Open in" menu reads this cache without waiting; start it looking now.
        let _ = crate::editors::available_cached();
        store.clear_outbox()?;
        store.compact()?;
        let state = store.load()?;
        let (mut settings, settings_recovered) =
            crate::settings::load_checked(&config.home, &policy);
        let renamed = theme_service::free_neutral(&config.home, &mut settings.appearance);
        if crate::secrets::forget_missing(
            &mut settings,
            &crate::secrets::SecretStore::new(&config.home),
        ) || renamed
        {
            let _ = crate::settings::save(&config.home, &settings);
        }
        // T3's `continueThreadsAfterServerUpdate`: a project can turn the resume off.
        let recover: Vec<_> = ochre_core::recovery(&state, provider::now_ms())
            .into_iter()
            .filter(|command| match command {
                Command::ContinueAfterRestart { thread_id, .. } => {
                    state.threads.get(thread_id).is_none_or(|t| {
                        settings
                            .for_project(t.project_id.as_str())
                            .continue_threads_after_restart
                    })
                }
                _ => true,
            })
            .collect();
        let (outputs, rx) = mpsc::unbounded_channel();
        let terminals = crate::terminals::Terminals::new(&config.home);
        let terminals_for_ports = terminals.clone();
        let config_home = config.home.clone();
        let mcp_port = config.mcp_port;
        let updates = broadcast::channel(4096).0;
        let access = access::Access::open(&config.home, provider::now_ms());
        let reach = crate::reach::Reach::open(&config.home, updates.clone());
        reach.set_plain_http(access.allow_insecure_pairing());
        let ochre = Self {
            inner: Arc::new(Inner {
                access,
                reach,
                config,
                mcp_port: std::sync::atomic::AtomicU16::new(mcp_port),
                thread_tokens: Default::default(),
                tasks: Default::default(),
                hooks: Default::default(),
                milestones: Arc::new(crate::milestones::Hub::new(provider::now_ms())),
                settings: RwLock::new(policy.effective(&settings)),
                stored_settings: RwLock::new(settings),
                settings_revision: std::sync::atomic::AtomicU64::new(1),
                settings_recovered,
                policy,
                state: RwLock::new(state),
                store: tokio::sync::Mutex::new(store),
                updates,
                sessions: Mutex::new(HashMap::new()),
                terminals,
                files: Default::default(),
                provider_status: Mutex::new(HashMap::new()),
                model_manifest: crate::model_manifest::Service::open(&config_home),
                outputs,
                catalog: Mutex::new(None),
                prompt_suggestions: Mutex::new(Vec::new()),
                latest_versions: Mutex::new(Default::default()),
                catalog_probing: std::sync::atomic::AtomicBool::new(false),
                acp_registry: Mutex::new(crate::acp_registry::Source::from_env()),
                acp_auth: Default::default(),
                acp_catalogs: Mutex::new(HashMap::new()),
                acp_probing: Mutex::new(std::collections::HashSet::new()),
                antigravity: Default::default(),
                usage: Default::default(),
                usage_scan: tokio::sync::Mutex::new(()),
                usage_limits: Default::default(),
                triage: Arc::new(crate::triage::TriageService::from_env(&config_home)),
                themes: Mutex::new(None),
                keybindings: Default::default(),
                runtime: tokio::runtime::Handle::current(),
                cleanup_report: Mutex::new(cleanup::load_report(&config_home)),
                left_worktrees: Mutex::new(HashMap::new()),
                cleanup_running: tokio::sync::Mutex::new(()),
                favicons: Default::default(),
                stop_on_settle: Mutex::new(HashMap::new()),
                settle_slot: tokio::sync::Mutex::new(()),
                held_settle_actions: Default::default(),
                background_work: Default::default(),
                scratch: Default::default(),
                turn_spans: Mutex::new(HashMap::new()),
                stops_asked: Mutex::new(HashMap::new()),
                deliveries: Mutex::new(HashMap::new()),
                outdated: Mutex::default(),
                fork_starts: Mutex::new(HashMap::new()),
                steers: Default::default(),
                network: Default::default(),
                watch_stops: Default::default(),
                limit_resumes: Mutex::new(HashMap::new()),
                settings_changed: tokio::sync::Notify::new(),
                feeds: Default::default(),
                prompt_links: Mutex::new(Vec::new()),
                project_repositories: Mutex::new(HashMap::new()),
                window_attached: std::sync::atomic::AtomicBool::new(false),
                process_monitor: crate::process_monitor::ProcessMonitor::new(std::process::id()),
                host_resources: crate::host_resources::HostResources::new(),
                port_scanner: crate::port_scanner::PortScanner::new({
                    let terminals = terminals_for_ports;
                    move || terminals.roots()
                }),
                preview: Default::default(),
                automation: Default::default(),
                html: Default::default(),
                mcp_app_context: crate::mcp_app::context::Store::new(
                    config_home.join("mcp-app-context"),
                ),
                browser_history: Mutex::new(None),
                guide_runs: Mutex::new(HashMap::new()),
                worktree_setups: Default::default(),
                workflows: std::sync::OnceLock::new(),
            }),
        };
        ochre.register_feeds();
        for cmd in recover {
            ochre.dispatch(cmd).await?;
        }
        tokio::spawn(ochre.clone().ingest(rx));
        // Auto-resumes armed before a restart.
        for thread_id in ochre.read(|s| {
            s.threads
                .values()
                .filter(|t| t.usage_limit.as_ref().is_some_and(|l| l.auto_resume))
                .map(|t| t.id.clone())
                .collect::<Vec<_>>()
        }) {
            ochre.schedule_resume(&thread_id);
        }
        tokio::spawn(crate::notify::run(ochre.clone()));
        tokio::spawn(crate::milestones::run(ochre.clone()));
        tokio::spawn(delegation::run(ochre.clone()));
        ochre.load_scm_tokens();
        ochre.start_secret_sweeps();
        ochre.start_scheduled_tasks();
        ochre.start_workflows();
        ochre.start_pull_request_watches();
        ochre.start_cleanup_schedule();
        ochre.start_settle_schedule();
        ochre.start_acp_updates();
        ochre.start_usage_limits();
        ochre.start_provider_auto_update();
        ochre.sync_keybindings();
        // Windows holding a copy of the rules learn of an edit to the file, which nothing else
        // would look for once they stop asking.
        let watcher = ochre.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let _ = watcher.keybindings();
            }
        });
        Ok(ochre)
    }

    fn turn_spans(&self) -> std::sync::MutexGuard<'_, HashMap<TurnId, tracing::Span>> {
        self.inner
            .turn_spans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    /// `<home>/logs`: the trace file and the background owner's output (T3's `logsDir`).
    pub fn logs_dir(&self) -> PathBuf {
        crate::trace::logs_dir(&self.inner.config.home)
    }

    /// T3's "Triage an issue" from inside the app: writes a session folder (machine facts and the
    /// playbook), starts the source clone in the background, and returns the composer text that
    /// sends an agent to the playbook. A repository that cannot be reached does not block it.
    pub async fn prepare_triage(
        &self,
        client: crate::triage::TriageClient,
    ) -> Result<crate::triage::TriagePrompt, crate::triage::TriageError> {
        let service = self.inner.triage.clone();
        tokio::task::spawn_blocking(move || service.prepare(&client))
            .await
            .unwrap_or_else(|e| Err(crate::triage::TriageError::Write(std::io::Error::other(e))))
    }

    /// T3's trace diagnostics: counts, failures, slow spans and warnings from the local trace
    /// file and its rotated backups.
    pub async fn trace_diagnostics(&self) -> crate::trace_diagnostics::TraceDiagnostics {
        let config = crate::trace::TraceConfig::from_env(&self.inner.config.home);
        tokio::task::spawn_blocking(move || {
            crate::trace_diagnostics::read_diagnostics(
                &config.path,
                config.max_files,
                crate::trace_diagnostics::SLOW_SPAN_THRESHOLD_MS,
            )
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "trace diagnostics task failed");
            crate::trace_diagnostics::read_diagnostics(
                &self
                    .inner
                    .config
                    .home
                    .join("logs")
                    .join("server.trace.ndjson"),
                0,
                crate::trace_diagnostics::SLOW_SPAN_THRESHOLD_MS,
            )
        })
    }

    /// Keeps the process monitor sampling every second until the guard is dropped.
    pub fn process_monitor_subscribe(&self) -> crate::process_monitor::ProcessMonitorGuard {
        self.inner.process_monitor.subscribe()
    }

    /// T3's host resources: CPU, memory and disk load with their pressure. Free space is read
    /// where Ochre keeps its data and its worktrees.
    pub fn host_resources(&self) -> &crate::host_resources::HostResources {
        let host = &self.inner.host_resources;
        host.set_dirs(vec![
            self.inner.config.home.clone(),
            self.settings()
                .worktrees_dir
                .unwrap_or_else(|| self.inner.config.home.join("worktrees")),
        ]);
        host
    }

    /// The machine's load now (the latest reading while under 5 s old), read off the caller's
    /// thread.
    pub async fn host_load(&self) -> std::sync::Arc<crate::host_resources::Reading> {
        let host = self.host_resources().clone();
        match tokio::task::spawn_blocking(move || host.current()).await {
            Ok(reading) => reading,
            Err(e) => {
                tracing::warn!(error = %e, "host resources task failed");
                std::sync::Arc::new(crate::host_resources::Reading::unknown(
                    crate::host_resources::now_ms(),
                ))
            }
        }
    }

    /// T3's `PortDiscovery`: keeps the dev-server scanner polling every 3 s while the guard is
    /// held. The Servers section holds it while it is on screen.
    pub fn retain_port_scanner(&self) -> crate::port_scanner::PortScannerGuard {
        self.inner.port_scanner.retain()
    }

    /// The addresses a preview's empty state also probes (a project script's `previewUrl`): a
    /// server that answers there is listed even when the scan finds nothing listening for it. An
    /// empty list stops probing.
    pub fn set_preview_server_urls(&self, urls: &[String]) {
        self.inner.port_scanner.set_configured_urls(urls);
    }

    /// The scanner's latest polled servers and a count that moves only when they changed.
    pub fn polled_servers(
        &self,
    ) -> (
        u64,
        std::sync::Arc<Vec<crate::port_scanner::DiscoveredLocalServer>>,
    ) {
        let scanner = &self.inner.port_scanner;
        let latest = scanner.latest();
        (scanner.seq(), latest)
    }

    /// The local servers threads started (T3's `discoveredServers`), read now; with a thread,
    /// only the ones its terminals and agent started. Blocks for the scan, so call it off the
    /// UI thread. Read-only: it starts nothing and signals nothing.
    pub fn discovered_servers(
        &self,
        thread_id: Option<&ThreadId>,
    ) -> Vec<crate::port_scanner::DiscoveredLocalServer> {
        let mut servers = self.inner.port_scanner.scan(&[]);
        if let Some(thread_id) = thread_id {
            servers.retain(|s| s.belongs_to(thread_id));
        }
        servers
    }

    /// T3's `stopLocalServer`: stops a listed server of a thread's. Blocks, so call it off the
    /// UI thread.
    pub fn stop_local_server(
        &self,
        pid: u32,
        port: u16,
    ) -> Result<(), crate::port_scanner::StopError> {
        self.inner.port_scanner.stop_server(pid, port)
    }

    /// The folder of the browser's own data, never the user's Edge profile.
    pub fn browser_dir(&self) -> PathBuf {
        self.inner.config.home.join("browser")
    }

    /// Where one browser profile keeps its cookies and logins.
    pub fn browser_profile_dir(&self, profile_id: &str) -> PathBuf {
        crate::browser_profile::data_dir(&self.browser_dir(), profile_id)
    }

    /// Before the first page opens: moves the folder from before profiles to the default
    /// profile's place and clears what a closed Incognito left in its folder.
    pub fn browser_prepare(&self) {
        crate::browser_profile::prepare(&self.browser_dir());
    }

    /// T3's browser profiles: the built-ins, then the user's.
    pub fn browser_profiles(&self) -> Vec<crate::browser_profile::BrowserProfile> {
        self.settings().browser.all_profiles()
    }

    /// T3's preview tabs (`PreviewManager`).
    pub fn preview_tabs(&self, thread_id: &ThreadId) -> Vec<crate::preview::PreviewTab> {
        self.inner.preview.list(thread_id)
    }

    /// The tabs of every thread that use a browser profile.
    pub fn preview_tabs_in_profile(&self, profile_id: &str) -> Vec<crate::preview::PreviewTab> {
        self.inner.preview.in_profile(profile_id)
    }

    /// Moves whenever a thread's tab opens, closes or changes, so a window can follow.
    pub fn preview_revision(&self) -> u64 {
        self.inner.preview.revision()
    }

    /// Every thread's tabs with the recordings that run, as a client keeps them.
    pub fn preview_view(&self) -> ochre_wire::preview::TabsView {
        // The revision first: a change after it shows up as a newer revision on the next read.
        let revision = self.inner.preview.revision();
        ochre_wire::preview::TabsView {
            revision,
            tabs: self.inner.preview.all(),
            recording: self
                .inner
                .automation
                .recording_all()
                .into_iter()
                .map(|(thread, tab)| ochre_wire::preview::RecordingTab { thread, tab })
                .collect(),
        }
    }

    /// Opens a browser tab in the thread, on what the address bar would open for `input` (or on
    /// nothing), in the default profile. The window shows it; agents and the CLI read it from
    /// [`Ochre::preview_tabs`].
    pub fn preview_open(
        &self,
        thread_id: &ThreadId,
        input: Option<&str>,
    ) -> Result<crate::preview::PreviewTab, crate::preview::UrlError> {
        self.preview_open_in(thread_id, input, None)
    }

    /// [`Self::preview_open`] in a profile (an id; an unknown one opens the default profile).
    pub fn preview_open_in(
        &self,
        thread_id: &ThreadId,
        input: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<crate::preview::PreviewTab, crate::preview::UrlError> {
        let browser = self.settings().browser;
        let url = input
            .map(|raw| crate::preview::resolve_address_bar_input(raw, &browser.search_template()))
            .transpose()?;
        let profiles = browser.all_profiles();
        let profile = profile_id
            .and_then(|id| crate::browser_profile::find(&profiles, id))
            .map_or_else(|| browser.default_profile(), |p| p.id.clone());
        Ok(self.inner.preview.open_with(
            thread_id,
            url.as_deref(),
            browser.default_zoom,
            &browser.default_appearance,
            browser.default_viewport,
            &profile,
        ))
    }

    /// Changes a tab's zoom, appearance or size.
    pub fn preview_adjust(
        &self,
        thread_id: &ThreadId,
        tab_id: &str,
        change: impl FnOnce(&mut crate::preview::PreviewTab),
    ) -> bool {
        self.inner.preview.adjust(thread_id, tab_id, change)
    }

    /// Records where a tab is now (the window reports it as the page moves).
    pub fn preview_report(
        &self,
        thread_id: &ThreadId,
        tab_id: &str,
        report: crate::preview::TabReport,
    ) -> bool {
        self.inner.preview.report(thread_id, tab_id, report)
    }

    pub fn preview_set_favicon(&self, thread_id: &ThreadId, tab_id: &str, favicon: &str) {
        self.inner.preview.set_favicon(thread_id, tab_id, favicon);
    }

    /// The window that shows the tabs registers itself, so the agent's browser tools can drive
    /// them; none while no window runs.
    pub fn set_preview_host(&self, host: Option<Arc<dyn crate::automation::PreviewHost>>) {
        self.inner.automation.set_host(host);
    }

    /// The window that drives the tabs now.
    pub fn preview_host(&self) -> Option<Arc<dyn crate::automation::PreviewHost>> {
        self.inner.automation.host()
    }

    /// Whether `host` is the window that drives the tabs now (a closing window gives the role
    /// up only when no newer one took it).
    pub fn preview_host_is(&self, host: &Arc<dyn crate::automation::PreviewHost>) -> bool {
        self.inner.automation.host_is(host)
    }

    /// The window's colours, for the agent's cursor and the click ring in recordings.
    pub fn set_recording_theme(&self, primary: [u8; 3], background: [u8; 3]) {
        crate::recording::set_theme(primary, background);
    }

    /// Where recordings go and how they are made, from the Browser settings.
    fn recording_env(&self, by_agent: bool) -> crate::recording::Env {
        let b = self.settings().browser;
        crate::recording::Env {
            artifacts: self.browser_artifacts_dir(),
            attachments: self.attachments_dir(),
            options: crate::recording::Options {
                fps: if b.recording_frame_rate == 60 { 60 } else { 30 },
                show_keys: b.recording_show_key_presses,
                show_mouse: b.recording_show_mouse_presses,
                // T3 records on and refuses what is over 50 MiB at the end; a margin above the limit stops a
                // runaway recording and still leaves it over, so the refusal is the same.
                max_bytes: by_agent.then_some(crate::recording::MAX_AGENT_BYTES + (1 << 20)),
            },
        }
    }

    /// The camera button: a PNG of the tab, saved with the browser artifacts.
    pub async fn preview_screenshot(
        &self,
        thread_id: &ThreadId,
        tab_id: &str,
    ) -> Result<crate::recording::Artifact, String> {
        let env = self.recording_env(false);
        self.inner
            .automation
            .capture_screenshot(&self.inner.preview, thread_id, tab_id, &env)
            .await
    }

    /// The camera button with Shift: starts recording the tab; says since when.
    pub async fn preview_recording_start(
        &self,
        thread_id: &ThreadId,
        tab_id: &str,
    ) -> Result<String, String> {
        let env = self.recording_env(false);
        self.inner
            .automation
            .start_human_recording(&self.inner.preview, thread_id, tab_id, &env)
            .await
    }

    /// Ends the recording of a tab; the video stays with the browser artifacts.
    pub async fn preview_recording_stop(
        &self,
        tab_id: &str,
    ) -> Result<crate::recording::Artifact, String> {
        self.inner
            .automation
            .stop_human_recording(&self.inner.preview, tab_id)
            .await
    }

    /// The thread's tabs being recorded now.
    pub fn preview_recording_tabs(&self, thread_id: &ThreadId) -> Vec<String> {
        self.inner.automation.recording_tabs(thread_id)
    }

    /// An agent turn began or ended: its browser tabs stay focused while one runs.
    pub fn preview_agent_turn(&self, thread_id: &ThreadId, turn_id: &str, active: bool) {
        self.inner.automation.agent_turn(thread_id, turn_id, active);
    }

    /// A person's input reached the page: they take control from the agent for a moment.
    pub fn preview_human_input(&self, thread_id: &ThreadId, tab_id: &str) {
        self.inner.automation.human_input(thread_id, tab_id);
    }

    /// T3's "Agent browser access" for a thread: the Browser setting, or its project's override.
    pub fn agent_browser_access(&self, thread_id: &ThreadId) -> bool {
        let settings = self.settings();
        let project = self.read(|s| s.threads.get(thread_id).map(|t| t.project_id.clone()));
        project
            .and_then(|p| {
                settings
                    .project_overrides
                    .get(p.as_str())
                    .and_then(|o| o.agent_browser_access)
            })
            .unwrap_or(settings.browser.agent_access)
    }

    /// One browser tool call by an agent (the Browser setting gates it).
    pub async fn preview_automation(
        &self,
        request: crate::automation::Request,
    ) -> Result<serde_json::Value, crate::automation::AutomationError> {
        if !self.agent_browser_access(&request.thread) {
            return Err(crate::automation::AutomationError::unavailable());
        }
        let settings = self.settings().browser;
        self.inner
            .automation
            .set_profiles(crate::automation::Profiles {
                all: settings.all_profiles(),
                default_id: settings.default_profile(),
            });
        let mut request = request;
        if matches!(
            request.op,
            crate::automation::Op::RecordingStart | crate::automation::Op::RecordingStop
        ) {
            request.recording = Some(self.recording_env(true));
        }
        self.inner
            .automation
            .run(&self.inner.preview, request)
            .await
    }

    /// The thread's tabs as the list tool reports them, with the registry's revision.
    pub fn preview_automation_list(&self, thread_id: &ThreadId) -> (Vec<serde_json::Value>, u64) {
        (
            self.inner.automation.list(&self.inner.preview, thread_id),
            self.inner.preview.revision(),
        )
    }

    /// Where saved screenshots go (T3's `browserArtifactsDir`).
    pub fn browser_artifacts_dir(&self) -> PathBuf {
        self.inner.config.home.join("browser").join("artifacts")
    }

    /// Closes one tab, or all of the thread's; returns the ids closed.
    pub fn preview_close(&self, thread_id: &ThreadId, tab_id: Option<&str>) -> Vec<String> {
        self.inner.preview.close(thread_id, tab_id)
    }

    fn with_browser_history<R>(
        &self,
        f: impl FnOnce(&mut crate::preview::BrowserHistory) -> R,
    ) -> R {
        let path = self.inner.config.home.join("browser").join("history.json");
        let mut guard = self
            .inner
            .browser_history
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let history = guard.get_or_insert_with(|| crate::preview::load_history(&path));
        f(history)
    }

    fn change_browser_history(&self, f: impl FnOnce(&mut crate::preview::BrowserHistory) -> bool) {
        let path = self.inner.config.home.join("browser").join("history.json");
        self.with_browser_history(|history| {
            if f(history) {
                crate::preview::save_history(history, &path);
            }
        });
    }

    /// The icon a page named, saved under `<home>/browser/favicons`; fetched once, and nothing but
    /// an image is kept or answered. Blocks, so
    /// call it off the UI thread. `href` is an http(s) or `data:` address.
    pub fn browser_favicon(&self, href: &str) -> Option<PathBuf> {
        use sha2::{Digest, Sha256};
        let name: String = Sha256::digest(href.as_bytes())
            .iter()
            .take(12)
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = self.inner.config.home.join("browser").join("favicons");
        for ext in crate::preview::FAVICON_EXTENSIONS {
            let path = dir.join(format!("{name}.{ext}"));
            if path.is_file() {
                return Some(path);
            }
        }
        let bytes = crate::preview::fetch_favicon(href)?;
        let ext = crate::preview::sniff_image_extension(&bytes)?;
        let path = dir.join(format!("{name}.{ext}"));
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, bytes).ok()?;
        Some(path)
    }

    /// T3's "Recently used": the pages a project's previews visited, newest first.
    pub fn browser_history(&self, project_id: &ProjectId) -> Vec<crate::preview::HistoryEntry> {
        self.with_browser_history(|h| h.entries(project_id.as_str()).to_vec())
    }

    pub fn browser_record_visit(&self, project_id: &ProjectId, url: &str) {
        let at = chrono::Utc::now().timestamp_millis();
        self.change_browser_history(|h| h.record_visit(project_id.as_str(), url, at));
    }

    pub fn browser_record_title(
        &self,
        project_id: &ProjectId,
        url: &str,
        title: &str,
        only_if_untitled: bool,
    ) {
        self.change_browser_history(|h| {
            h.set_title(project_id.as_str(), url, title, only_if_untitled)
        });
    }

    pub fn browser_remove_history_url(&self, project_id: &ProjectId, url: &str) {
        self.change_browser_history(|h| h.remove_url(project_id.as_str(), url));
    }

    /// The process monitor, for the latest reading, its history and readings on request.
    pub fn process_monitor(&self) -> &crate::process_monitor::ProcessMonitor {
        &self.inner.process_monitor
    }

    /// T3's `process.diagnostics`: the owner's process tree with rates, read now if no one is
    /// already sampling.
    pub async fn process_diagnostics(
        &self,
    ) -> std::sync::Arc<crate::process_monitor::ProcessSnapshot> {
        let monitor = self.inner.process_monitor.clone();
        tokio::task::spawn_blocking(move || monitor.snapshot_with_rates())
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "process diagnostics task failed");
                std::sync::Arc::new(crate::process_monitor::ProcessSnapshot {
                    sampled_at_ms: 0,
                    sample_interval_ms: 0,
                    owner_pid: std::process::id(),
                    processes: Vec::new(),
                    total: Default::default(),
                    note: Some("The process read failed.".to_owned()),
                })
            })
    }

    /// T3's `process.signal`: ends a descendant of the owner by pid and start time.
    pub async fn signal_process(
        &self,
        pid: u32,
        start_time_ms: u64,
        signal: crate::process_monitor::ProcessSignal,
    ) -> crate::process_monitor::SignalResult {
        let monitor = self.inner.process_monitor.clone();
        tokio::task::spawn_blocking(move || monitor.signal(pid, start_time_ms, signal))
            .await
            .unwrap_or_else(|e| crate::process_monitor::SignalResult {
                pid,
                signal: signal.name().to_owned(),
                signaled: false,
                message: Some(e.to_string()),
            })
    }

    /// Reads the read model. Keep `f` short: it holds a read lock.
    pub fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        let guard = self.inner.state.read().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    /// The seq of the last committed event.
    pub async fn head_seq(&self) -> Result<u64, OchreError> {
        Ok(self.inner.store.lock().await.head_seq()?)
    }

    /// Topics clients can subscribe to; whatever a topic costs runs only while someone watches.
    pub fn feeds(&self) -> &crate::feeds::Feeds {
        &self.inner.feeds
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Update> {
        self.inner.updates.subscribe()
    }

    /// Pairing links and sessions (`<home>/auth.json`).
    pub fn access(&self) -> &access::Access {
        &self.inner.access
    }

    /// `ochre auth insecure on|off`: whether other devices may use plain HTTP, which decides what
    /// the host answers and which routes a link may use.
    pub fn set_allow_insecure(&self, allow: bool) -> Result<(), access::AccessError> {
        let saved = self.inner.access.set_allow_insecure_pairing(allow);
        self.inner.reach.set_plain_http(allow);
        saved
    }

    /// How this computer introduces itself to other devices.
    pub fn about(&self) -> ochre_wire::machine::About {
        let own = {
            let settings = self.inner.settings.read();
            let settings = settings.unwrap_or_else(|e| e.into_inner());
            ochre_wire::machine::shown_name(&settings.environment_name)
        };
        ochre_wire::machine::About {
            label: own.or_else(ochre_os::machine::name).unwrap_or_default(),
            os: std::env::consts::OS.to_owned(),
            kind: ochre_os::machine::kind(),
        }
    }

    /// Network access, Tailscale and the Cloudflare tunnel (`<home>/network.json`).
    pub fn reach(&self) -> &Arc<crate::reach::Reach> {
        &self.inner.reach
    }

    /// Committed events with a seq above `since`, oldest first, at most `limit`. Remote clients
    /// follow the log by seq (ADR-020); [`Update::Committed`] only says there is more.
    pub async fn events_since(&self, since: u64, limit: usize) -> Result<EventsSince, OchreError> {
        let store = self.inner.store.lock().await;
        let head = store.head_seq()?;
        Ok(match store.events_since(since, limit)? {
            Some(events) => EventsSince::Events { head, events },
            None => EventsSince::Gone { head },
        })
    }

    /// The projects and thread summaries with the seq they are current to: no commit runs between
    /// reading the head and the state.
    pub async fn shell_at_head(&self) -> Result<(u64, ochre_wire::ShellState), OchreError> {
        let store = self.inner.store.lock().await;
        let head = store.head_seq()?;
        Ok((
            head,
            self.read(|s| ochre_wire::ShellState {
                projects: s.projects.values().cloned().collect(),
                threads: s.threads.values().map(|t| summary(s, t)).collect(),
            }),
        ))
    }

    /// One thread's history with the seq it is current to, as [`Self::shell_at_head`].
    pub async fn thread_at_head(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<(u64, ThreadView)>, OchreError> {
        let store = self.inner.store.lock().await;
        let head = store.head_seq()?;
        Ok(self.read_thread(thread_id).map(|view| (head, view)))
    }

    /// The current summary of each listed thread that still exists.
    pub fn thread_summaries(&self, ids: &[ThreadId]) -> Vec<ThreadSummary> {
        self.read(|s| {
            ids.iter()
                .filter_map(|id| s.threads.get(id))
                .map(|t| summary(s, t))
                .collect()
        })
    }

    /// Keeps only the newest `keep` events in the log, so a resume from before them has to
    /// start from a snapshot.
    pub async fn trim_event_log(&self, keep: u64) -> Result<(), OchreError> {
        self.inner.store.lock().await.trim_events_to(keep)?;
        Ok(())
    }

    /// Decides, commits and applies one command, then hands its effects to the worker.
    /// Commands are serialized by the store lock.
    #[tracing::instrument(
        name = "ochre.dispatch",
        skip_all,
        fields(command = %variant_name(&command), error = tracing::field::Empty)
    )]
    pub async fn dispatch(&self, command: Command) -> Result<(), OchreError> {
        let result = self.dispatch_command(command).await;
        if let Err(e) = &result {
            tracing::Span::current().record("error", e.to_string());
        }
        result
    }

    async fn dispatch_command(&self, mut command: Command) -> Result<(), OchreError> {
        self.check_groups(&mut command)?;
        if let Some(first) = self.choose_claude_model(&mut command) {
            Box::pin(self.dispatch_command(*first)).await?;
        }
        // The managed policy's ceiling: no thread is created in, or switched to, a mode above it.
        if let Command::CreateThread {
            permission_mode, ..
        }
        | Command::SetThreadSettings {
            permission_mode, ..
        } = &command
            && let Some(denial) = self.managed_policy().permission_denial(*permission_mode)
        {
            return Err(OchreError::Policy(denial));
        }
        // Before the commit, so that an interrupt sent meanwhile finds the turn it is meant for.
        if !ochre_os::shell_env::is_ready() {
            let starts_turn = self.read(|s| {
                decide(s, &command, provider::now_ms()).is_ok_and(|d| {
                    d.effects
                        .iter()
                        .any(|e| matches!(e, Effect::StartTurn { .. }))
                })
            });
            if starts_turn {
                Self::programs_known().await;
            }
        }
        let done = {
            let mut store = self.inner.store.lock().await;
            self.commit(&mut store, &command)?
        };
        self.after_commit(done);
        Ok(())
    }

    /// Ends a turn whose provider lost the conversation. Nothing gets between the two commits: a
    /// message sent the moment the turn is over finds the thread without the lost session.
    async fn finish_turn_and_reset(
        &self,
        thread_id: ThreadId,
        finish: &Command,
    ) -> Result<(), OchreError> {
        let reset = Command::ResetProviderSession {
            thread_id,
            clear: false,
        };
        // Held to the end: that message's turn must not start in the session about to be stopped.
        let mut store = self.inner.store.lock().await;
        let finished = self.commit(&mut store, finish)?;
        let reset = self.commit(&mut store, &reset);
        self.after_commit(finished);
        self.after_commit(reset?);
        Ok(())
    }

    /// Decides `command`, writes it down and shows it. What it sets off is for
    /// [`Self::after_commit`], once the store is free.
    fn commit(&self, store: &mut Store, command: &Command) -> Result<Done, OchreError> {
        let now = provider::now_ms();
        let decision = self.read(|s| decide(s, command, now))?;
        if decision.events.is_empty() && decision.effects.is_empty() {
            return Ok(Done::default());
        }
        store.commit(now, &decision.events, &decision.effects)?;
        {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            for e in &decision.events {
                state.apply(e);
            }
        }
        // A thread that settles runs the held actions with its own.
        let threads_changed = !matches!(command, Command::SetThreadShelf { .. })
            && decision.events.iter().any(|e| {
                matches!(
                    e,
                    Event::ThreadUpserted { .. } | Event::ThreadDeleted { .. }
                )
            });
        let _ = self
            .inner
            .updates
            .send(Update::Committed(Arc::new(decision.events)));
        if !decision.effects.is_empty() {
            store.clear_outbox()?;
        }
        Ok(Done {
            effects: decision.effects,
            threads_changed,
        })
    }

    fn after_commit(&self, done: Done) {
        for effect in done.effects {
            self.run_effect(effect);
        }
        if done.threads_changed {
            self.retry_held_settle_actions();
        }
    }

    fn run_effect(&self, effect: Effect) {
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match effect {
            Effect::StartTurn {
                thread_id,
                turn_id,
                text,
            } => {
                // Compacting only rewrites the conversation: a worktree removed after its work
                // landed stays removed until a message needs it.
                let compacting_nowhere = handoff::is_compact_command(&text)
                    && self.read(|s| {
                        let idle = s
                            .turns
                            .get(&turn_id)
                            .is_some_and(|t| t.idle_compaction.is_some());
                        let removed = s
                            .threads
                            .get(&thread_id)
                            .and_then(|t| t.worktree.as_ref())
                            .is_some_and(|w| {
                                !w.branch.is_empty() && thread_workspace::is_missing(&w.path)
                            });
                        removed && !idle
                    });
                if compacting_nowhere {
                    let _ = self.inner.outputs.send((
                        thread_id,
                        SessionOutput::TurnFinished {
                            turn_id,
                            status: TurnStatus::Failed {
                                message: COMPACT_WITHOUT_WORKTREE.into(),
                            },
                        },
                    ));
                    return;
                }
                if self.read(|s| {
                    s.threads
                        .get(&thread_id)
                        .is_some_and(|t| t.provider_fork && t.provider_session_id.is_some())
                }) {
                    self.inner
                        .fork_starts
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(turn_id.clone(), (thread_id.clone(), text.clone()));
                }
                // A thread whose provider changed carries the conversation so far ahead of the
                // user's text (T3's inline handoff); a slash command keeps it for the next one.
                let delivery = self.read(|s| {
                    let t = s.threads.get(&thread_id)?;
                    let turn = s.turns.get(&turn_id)?;
                    provider::capabilities(t.provider)
                        .inline_context
                        .then(|| handoff::deliver_for_turn(s, t, turn, &text))
                });
                let mut leading = String::new();
                let text = match delivery {
                    Some(handoff::Delivery::Context { context, delivered }) => {
                        self.inner
                            .deliveries
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(
                                turn_id.clone(),
                                delivered
                                    .into_iter()
                                    .map(|(item_id, d)| HandoffDeliveryRecord {
                                        item_id,
                                        item_ids: d.item_ids,
                                        omitted_item_ids: d.omitted_item_ids,
                                    })
                                    .collect(),
                            );
                        leading = context;
                        text
                    }
                    Some(handoff::Delivery::BudgetExhausted) => {
                        self.recover_context(thread_id, turn_id, text);
                        return;
                    }
                    _ => text,
                };
                // A side chat's first prompt carries the parent's activity after the history
                // handoff (the user's own message is what the transcript shows).
                if let Some(context) = self.read(|s| {
                    let t = s.threads.get(&thread_id)?;
                    ochre_core::side_chat::prompt_context(s, t, &text)
                }) {
                    if !leading.is_empty() {
                        leading.push_str("\n\n");
                    }
                    leading.push_str(&context);
                }
                // Context merged back from a fork or side chat (T3's `merge_back`).
                if let Some((context, _)) = self.read(|s| {
                    let t = s.threads.get(&thread_id)?;
                    ochre_core::merge::prompt_context(s, t, &text)
                }) {
                    if !leading.is_empty() {
                        leading.push_str("\n\n");
                    }
                    leading.push_str(&context);
                }
                // A slash command only works at the start of a prompt, so it is told later.
                if !handoff::is_slash_command(&text)
                    && let Some(note) = self
                        .read(|s| crate::pr_watch::stopped_watches_note(s, &thread_id, &turn_id))
                {
                    if !leading.is_empty() {
                        leading.push_str("\n\n");
                    }
                    leading.push_str(&note);
                }
                let text = handoff::with_inline_context(&leading, &text);
                // A turn asked for a result as data is told how to return it.
                let text = match self
                    .read(|s| s.turns.get(&turn_id).and_then(|t| t.output.schema.clone()))
                {
                    Some(schema) => format!("{text}\n\n{}", crate::output::instructions(&schema)),
                    None => text,
                };
                let provider = self.read(|s| s.threads.get(&thread_id).map(|t| t.provider.label()));
                let span = tracing::info_span!(
                    "provider.turn",
                    thread_id = %thread_id,
                    turn_id = %turn_id,
                    provider = provider.unwrap_or("unknown"),
                    error = tracing::field::Empty,
                    interrupted = tracing::field::Empty,
                );
                self.turn_spans().insert(turn_id.clone(), span);
                // A live session whose folder is gone starts over, which puts the folder back or
                // fails the turn with what is missing.
                if let Some(tx) = sessions.get(&thread_id)
                    && self
                        .read(|s| s.thread_cwd(&thread_id))
                        .is_some_and(|cwd| thread_workspace::is_missing(&cwd))
                {
                    let _ = tx.send(SessionInput::Stop);
                    sessions.remove(&thread_id);
                }
                if self.outdated().remove(&thread_id)
                    && let Some(tx) = sessions.remove(&thread_id)
                {
                    let _ = tx.send(SessionInput::Stop);
                    self.revoke_thread_token(&thread_id);
                }
                let tx = match sessions.get(&thread_id).filter(|tx| !tx.is_closed()) {
                    Some(tx) => {
                        self.offer_settings(&thread_id, tx);
                        if let Some(tools) = self.changed_tools_for(&thread_id) {
                            let _ = tx.send(SessionInput::Tools(Box::new(tools)));
                        }
                        tx.clone()
                    }
                    None => match self.start_session(&thread_id) {
                        Ok(tx) => {
                            sessions.insert(thread_id.clone(), tx.clone());
                            tx
                        }
                        Err(message) => {
                            let _ = self.inner.outputs.send((
                                thread_id,
                                SessionOutput::TurnFinished {
                                    turn_id,
                                    status: TurnStatus::Failed { message },
                                },
                            ));
                            return;
                        }
                    },
                };
                let suggest = self.read(|s| self.asked_by_a_person(s, &turn_id));
                let _ = tx.send(SessionInput::Turn {
                    turn_id,
                    text,
                    suggest,
                });
            }
            Effect::SteerTurn {
                thread_id,
                turn_id,
                item_id,
                text,
            } => {
                let typed = self.typed_by_a_person(&item_id);
                let steer = SessionInput::Steer {
                    turn_id: turn_id.clone(),
                    item_id: item_id.clone(),
                    text,
                    typed,
                    receipt: provider::SteerReceipt {
                        out: self.inner.outputs.clone(),
                        thread_id: thread_id.clone(),
                        item_id: item_id.clone(),
                    },
                };
                // What comes back unsent still holds the receipt, which goes last.
                let unsent = match sessions.get(&thread_id) {
                    Some(tx) => tx.send(steer).err().map(|e| e.0),
                    None => Some(steer),
                };
                if unsent.is_some() {
                    let _ = self.inner.outputs.send((
                        thread_id,
                        SessionOutput::SteersUnread {
                            turn_id,
                            item_ids: vec![item_id],
                            ended: None,
                        },
                    ));
                }
            }
            Effect::InterruptTurn { thread_id, turn_id } => {
                // A provider's subagent works in the session of the thread that started it.
                let subagent = self.read(|s| {
                    let p = s.threads.get(&thread_id)?.provider_subagent.as_ref()?;
                    Some((
                        delegation::session_owner(s, &thread_id),
                        p.tool_use_id.clone(),
                    ))
                });
                let (thread_id, input) = match subagent {
                    Some((owner, tool_use_id)) => {
                        (owner, SessionInput::InterruptSubagent { tool_use_id })
                    }
                    None => (thread_id, SessionInput::Interrupt { turn_id }),
                };
                if let Some(tx) = sessions.get(&thread_id) {
                    // A turn the agent never began has nothing to confirm.
                    if let SessionInput::Interrupt { turn_id } = &input
                        && self
                            .read(|s| s.turns.get(turn_id).is_some_and(|t| t.started_at.is_some()))
                    {
                        self.stops_asked()
                            .insert(thread_id.clone(), turn_id.clone());
                    }
                    let _ = tx.send(input);
                }
            }
            Effect::AnswerRequest {
                thread_id,
                native_id,
                decision,
                ..
            } => {
                let owner = self.read(|s| delegation::session_owner(s, &thread_id));
                if let Some(tx) = sessions.get(&owner) {
                    let _ = tx.send(SessionInput::Answer {
                        native_id,
                        decision,
                    });
                }
            }
            Effect::ApplySettings { thread_id } => {
                let Some(tx) = sessions.get(&thread_id) else {
                    return;
                };
                if self.offer_settings(&thread_id, tx) {
                    return;
                }
                if self.read(|s| s.open_turn(&thread_id).is_some()) {
                    self.outdated().insert(thread_id);
                    return;
                }
                let _ = tx.send(SessionInput::Stop);
                sessions.remove(&thread_id);
                self.revoke_thread_token(&thread_id);
            }
            Effect::StopSession { thread_id } => {
                self.outdated().remove(&thread_id);
                if let Some(tx) = sessions.remove(&thread_id) {
                    let _ = tx.send(SessionInput::Stop);
                }
                self.revoke_thread_token(&thread_id);
                let (gone, archived) = self.read(|s| match s.threads.get(&thread_id) {
                    None => (true, false),
                    Some(t) => (false, t.archived),
                });
                if gone || archived {
                    // An archived thread keeps its terminals' history for when it comes back.
                    self.inner.terminals.close_thread(&thread_id, gone);
                }
            }
            Effect::RemoveWorktree {
                repo,
                path,
                task_folder: Some(folder),
            } => {
                // Every worktree of the folder goes unless it holds uncommitted work; the
                // project's own command runs first when approved.
                if !self.is_managed_worktree(std::path::Path::new(&folder.root)) {
                    tracing::info!(root = %folder.root, "kept a task folder outside the worktrees folder");
                    return;
                }
                let project = self.project_of_folder(std::path::Path::new(&repo));
                let gate = project.map(|p| self.layout_gate(&p, None));
                let ochre = self.clone();
                tokio::task::spawn_blocking(move || {
                    let Some(gate) = gate else {
                        return;
                    };
                    if ochre.still_used(&path, Some(&folder)) {
                        tracing::info!(root = %folder.root, "kept a task folder others use");
                        return;
                    }
                    let inspect =
                        |checkout: &crate::task_folders::Checkout| crate::task_folders::Verdict {
                            keep: ochre_git::cleanup::local_changes_reason(
                                &checkout.worktree_path,
                                ochre_git::cleanup::KeepWhen::UncommittedChanges,
                            ),
                            force: false,
                        };
                    let removal = crate::task_folders::remove(
                        &folder,
                        &crate::task_folders::RemoveOptions {
                            force: false,
                            delete_branch: None,
                            keep_branch_in: &Default::default(),
                            gate: &gate,
                            inspect: Some(&inspect),
                            loose_files: false,
                            laid_out: true,
                            forget: true,
                        },
                    );
                    for (path, reason) in removal.kept {
                        tracing::warn!(path = %path.display(), %reason, "kept a task folder's worktree");
                    }
                });
            }
            Effect::RemoveWorktree { repo, path, .. } => {
                // As T3's cleanup: only worktrees inside Ochre's worktrees folder (a thread can
                // reuse one the user made by hand).
                let managed = [
                    self.settings().worktrees_dir,
                    Some(self.inner.config.home.join("worktrees")),
                ];
                let inside = managed
                    .iter()
                    .flatten()
                    .any(|dir| is_inside(std::path::Path::new(&path), dir));
                if !inside {
                    tracing::info!(%path, "kept a worktree outside the worktrees folder");
                    return;
                }
                let ochre = self.clone();
                tokio::task::spawn_blocking(move || {
                    if ochre.still_used(&path, None) {
                        tracing::info!(%path, "kept a worktree others use");
                        return;
                    }
                    // Commits on no branch go with it, and Git's status names neither those nor
                    // an ignored repository.
                    if let Some(reason) =
                        crate::task_folders::unsaved_in(std::path::Path::new(&path))
                    {
                        tracing::warn!(%reason, %path, "kept the worktree");
                        return;
                    }
                    // The project folder can hold the repository rather than be it.
                    let repo = ochre
                        .project_of_folder(std::path::Path::new(&repo))
                        .and_then(|p| ochre.git_folder(None, Some(&p)))
                        .unwrap_or_else(|| repo.into());
                    let r =
                        ochre_git::remove_worktree(&repo, std::path::Path::new(&path), true, false);
                    if let Err(e) = r {
                        tracing::warn!(error = %e, %path, "kept the worktree");
                    }
                });
            }
            Effect::DeleteCheckpoints { thread_id, root } => {
                // The pages the thread published go with it.
                let attachments = self.attachments_dir();
                let thread = thread_id.clone();
                tokio::task::spawn_blocking(move || {
                    crate::html_render::delete_thread_pages(&attachments, &thread);
                });
                self.inner.mcp_app_context.remove_thread(thread_id.as_str());
                // A multi-repository thread snapshotted each of the project's repositories.
                let added = self.read(|s| {
                    s.projects
                        .values()
                        .find(|p| ochre_core::same_path(&p.root, &root))
                        .map(|p| p.tracked_folders.clone())
                        .unwrap_or_default()
                });
                let mut roots = vec![root.clone()];
                roots.extend(
                    crate::workspace_folders::project_folders(&root, &added)
                        .into_iter()
                        .map(|(f, _)| f.path),
                );
                for root in roots {
                    tokio::spawn(crate::checkpoints::delete(root, thread_id.clone()));
                }
            }
        }
    }

    /// The MCP servers and disabled skills `thread`'s agent gets, without Ochre's own server.
    fn agent_tools(&self, thread: &Thread) -> crate::tools::AgentTools {
        crate::tools::resolve(
            &self.settings(),
            thread.project_id.as_str(),
            &thread.tool_overrides,
            &|name| std::env::var(name).ok(),
            &|n| self.secrets().get(n).ok().flatten(),
        )
    }

    /// The tools to offer a live session ahead of its next turn: Claude Code's only.
    fn changed_tools_for(&self, thread_id: &ThreadId) -> Option<crate::tools::AgentTools> {
        let thread = self.read(|s| s.threads.get(thread_id).cloned())?;
        (thread.provider == ProviderKind::ClaudeCode).then(|| self.agent_tools(&thread))
    }

    fn outdated(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<ThreadId>> {
        self.inner
            .outdated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// The settings a live session can take over: Claude Code's only.
    fn live_settings(&self, thread: &Thread) -> Option<Box<provider::SessionSettings>> {
        (thread.provider == ProviderKind::ClaudeCode).then(|| {
            Box::new(provider::SessionSettings {
                model: thread.model.clone(),
                model_options: thread.model_options.clone(),
                manifest: self.model_manifest(),
                permission_mode: thread.permission_mode,
            })
        })
    }

    /// Tells a live session what the thread shows; `false` when it needs a new one for that.
    fn offer_settings(
        &self,
        thread_id: &ThreadId,
        tx: &mpsc::UnboundedSender<SessionInput>,
    ) -> bool {
        let thread = self.read(|s| s.threads.get(thread_id).cloned());
        let Some(settings) = thread.and_then(|t| self.live_settings(&t)) else {
            return false;
        };
        tx.send(SessionInput::Settings {
            settings,
            reply: None,
        })
        .is_ok()
    }

    /// Has an idle Claude session take `mode` before the thread shows it: a stricter mode must
    /// hold by then. Without a session the next one starts in it.
    async fn hand_over_mode(
        &self,
        thread_id: &ThreadId,
        mode: PermissionMode,
    ) -> Result<(), OchreError> {
        let Some((mut thread, false)) = self.read(|s| {
            let thread = s.threads.get(thread_id)?.clone();
            Some((thread, s.open_turn(thread_id).is_some()))
        }) else {
            // The command says what is wrong.
            return Ok(());
        };
        if thread.permission_mode == mode || self.managed_policy().permission_denial(mode).is_some()
        {
            return Ok(());
        }
        thread.permission_mode = mode;
        let Some(settings) = self.live_settings(&thread) else {
            return Ok(());
        };
        let tx = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread_id)
            .cloned();
        let (reply, answer) = tokio::sync::oneshot::channel();
        let Some(tx) = tx else {
            return Ok(());
        };
        let asked = tx.send(SessionInput::Settings {
            settings,
            reply: Some(reply),
        });
        match (asked, answer.await) {
            (Ok(()), Ok(Err(refused))) => Err(CommandError::Conflict(refused).into()),
            // Taken over, or the session is gone.
            _ => Ok(()),
        }
    }

    fn start_session(
        &self,
        thread_id: &ThreadId,
    ) -> Result<mpsc::UnboundedSender<SessionInput>, String> {
        let (thread, root) = self
            .read(|s| {
                let t = s.threads.get(thread_id)?.clone();
                let root = s.thread_cwd(thread_id)?;
                Some((t, root))
            })
            .ok_or_else(|| format!("thread {thread_id} is gone"))?;
        // T3 recreates a worktree whose folder is gone before the turn starts.
        if !std::path::Path::new(&root).is_dir() || self.task_folder_incomplete(thread_id) {
            let restored = self.restore_worktree(thread_id);
            // T3's `t3_workspace_missing`, also when git would not check the worktree out again.
            if thread_workspace::is_missing(&root) {
                return Err(ochre_core::workspace::missing_workspace_message(&root));
            }
            restored?;
        }
        if let Some(denial) = self
            .managed_policy()
            .permission_denial(thread.permission_mode)
        {
            return Err(denial);
        }
        if let Some(denial) = self.managed_policy().provider_denial(thread.provider) {
            return Err(denial);
        }
        let caps = provider::capabilities(thread.provider);
        let permission_mode = if caps.permission_modes.contains(&thread.permission_mode) {
            thread.permission_mode
        } else {
            PermissionMode::Supervised
        };
        let launch = self.launch_spec_for(thread.provider, thread.provider_instance.as_deref());
        if let Some(error) = launch.error {
            return Err(error);
        }
        if !launch.enabled {
            return Err(format!(
                "{} is turned off in Settings.",
                thread.provider.label()
            ));
        }
        let auth_method = launch.auth_method.clone();
        let custom_models = self
            .acp_agent(thread.provider_instance.as_deref().unwrap_or_default())
            .map(|a| a.custom_models)
            .unwrap_or_default();
        // An added agent's ways, by its registry id or its command's name.
        let flavor = match self
            .acp_agent(thread.provider_instance.as_deref().unwrap_or_default())
            .map(|a| a.source)
        {
            Some(crate::settings::AcpSource::Registry { agent_id, .. }) => {
                provider::acp::flavor_of(&agent_id)
            }
            Some(crate::settings::AcpSource::Local { command }) => provider::acp::flavor_of(
                &command
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            None => provider::acp::Flavor::Generic,
        };
        if thread.provider == ProviderKind::Antigravity {
            self.prepare_antigravity();
        }
        let mut env: Vec<(String, String)> = launch.env;
        // As T3's 65-minute timeout for its own server: `request_secret` waits up to an hour.
        if thread.provider == ProviderKind::ClaudeCode
            && self
                .inner
                .mcp_port
                .load(std::sync::atomic::Ordering::Relaxed)
                != 0
            && !env.iter().any(|(k, _)| k == "MCP_TOOL_TIMEOUT")
            && std::env::var_os("MCP_TOOL_TIMEOUT").is_none()
        {
            env.push(("MCP_TOOL_TIMEOUT".into(), (65 * 60 * 1000).to_string()));
        }
        let mut extra_args = launch.args;
        if thread.provider == ProviderKind::ClaudeCode {
            let window = self
                .settings()
                .provider(ProviderKind::ClaudeCode)
                .auto_compact_window;
            extra_args = claude_options::auto_compact(&extra_args, root.as_ref(), window);
            if thread.delegated_from.is_some() {
                env.extend(claude_options::task_cache_ttl(&env, root.as_ref()));
                env.extend(claude_options::task_artifacts(&env));
            }
        }
        if thread.provider == ProviderKind::OpenCode {
            env.extend(provider::opencode_permission_env(permission_mode));
        }
        env.extend(provider::acp_env(thread.provider));
        let thread_folders = self.thread_folders(thread_id);
        env.push((
            crate::port_scanner::AGENT_THREAD_ENV.to_owned(),
            thread_id.as_str().to_owned(),
        ));
        provider::spawn_with(
            thread.provider,
            provider::AcpExtras {
                auth_method,
                flavor,
                custom_models,
            },
            SessionConfig {
                thread_id: thread_id.clone(),
                cwd: root.into(),
                model: thread.model.clone(),
                model_options: thread.model_options.clone(),
                manifest: self.model_manifest(),
                permission_mode,
                resume: thread.provider_session_id.clone(),
                resume_at: thread.provider_resume_at.clone(),
                fork: thread.provider_fork,
                env,
                extra_args,
                binary: launch.binary,
                attachments: self.attachments_dir(),
                skills: self.catalog().map(|c| c.skills).unwrap_or_default(),
                tools: {
                    let mut tools = self.agent_tools(&thread);
                    tools.ochre = self.thread_server(thread_id);
                    tools
                },
                checkpoints: thread.side_chat.is_none(),
                before: Default::default(),
                folders: thread_folders
                    .folders
                    .iter()
                    .filter(|f| f.is_git_repository)
                    .map(|f| f.path.clone().into())
                    .collect(),
                extra_roots: thread_folders.extra_roots.iter().map(Into::into).collect(),
                app_context: self.app_context_for(thread_id),
                prompt_suggestions: self.settings().prompt_suggestions
                    && thread.delegated_from.is_none()
                    && thread.side_chat.is_none(),
                goal: thread.goal.clone(),
                subagents: if thread.provider == ProviderKind::Codex {
                    self.known_subagents(thread_id)
                } else {
                    Vec::new()
                },
                background_compaction: self.settings().background_compaction,
                network: self.inner.network.get().cloned().unwrap_or_default(),
            },
            self.inner.outputs.clone(),
        )
    }

    /// Turns adapter output into commands. Output for a deleted thread is dropped.
    async fn ingest(self, mut rx: mpsc::UnboundedReceiver<(ThreadId, SessionOutput)>) {
        // Threads whose session is lost, until the turn that found out is over.
        let mut lost = std::collections::HashSet::<ThreadId>::new();
        while let Some((thread_id, out)) = rx.recv().await {
            let command = match out {
                SessionOutput::TextDelta {
                    turn_id,
                    item_id,
                    text,
                } => {
                    let _ = self.inner.updates.send(Update::TextDelta {
                        thread_id,
                        turn_id,
                        item_id,
                        text,
                    });
                    continue;
                }
                SessionOutput::OutputDelta {
                    turn_id,
                    item_id,
                    text,
                } => {
                    let _ = self.inner.updates.send(Update::OutputDelta {
                        thread_id,
                        turn_id,
                        item_id,
                        text,
                    });
                    continue;
                }
                SessionOutput::WakeTurn(turn_id) => {
                    Command::BeginProviderTurn { thread_id, turn_id }
                }
                SessionOutput::SessionId(session_id) => {
                    self.note_session_opened(&thread_id);
                    self.inner
                        .fork_starts
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|_, (t, _)| *t != thread_id);
                    Command::RecordProviderSession {
                        thread_id,
                        session_id,
                    }
                }
                SessionOutput::ResetSession => {
                    if self.read(|s| s.open_turn(&thread_id).is_some()) {
                        lost.insert(thread_id);
                        continue;
                    }
                    Command::ResetProviderSession {
                        thread_id,
                        clear: false,
                    }
                }
                SessionOutput::TurnStarted(turn_id) => {
                    self.preview_agent_turn(&thread_id, turn_id.as_str(), true);
                    if let Some(span) = self.turn_spans().get(&turn_id) {
                        tracing::info!(parent: span, "turn started");
                    }
                    let delivered = self
                        .inner
                        .deliveries
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&turn_id);
                    if let Some(delivered) = delivered
                        && let Err(e) = self
                            .dispatch(Command::RecordHandoffDelivery {
                                turn_id: turn_id.clone(),
                                delivered,
                            })
                            .await
                    {
                        tracing::debug!(error = %e, "dropped handoff delivery");
                    }
                    Command::MarkTurnStarted { turn_id }
                }
                SessionOutput::Catalog(catalog) => {
                    *self.inner.catalog.lock().unwrap_or_else(|e| e.into_inner()) = Some(catalog);
                    let _ = self.inner.updates.send(Update::Catalog);
                    continue;
                }
                SessionOutput::PromptSuggestion { turn_id, text } => {
                    {
                        let mut store = self
                            .inner
                            .prompt_suggestions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        store.retain(|(t, _)| *t != thread_id);
                        // Empty text withdraws the last one (ACP's list update), and a
                        // prediction not worth offering never replaces it.
                        if let Some(text) = crate::prompt_suggestion::offerable(&text) {
                            store.push((thread_id.clone(), PromptSuggestion { turn_id, text }));
                        }
                        let extra = store.len().saturating_sub(MAX_PROMPT_SUGGESTIONS);
                        store.drain(..extra);
                    }
                    let _ = self.inner.updates.send(Update::PromptSuggestion(thread_id));
                    continue;
                }
                SessionOutput::ContextUsage { used, window } => Command::RecordContextUsage {
                    thread_id,
                    used,
                    window,
                },
                SessionOutput::ModelChanged { from, to } => Command::RecordModelChange {
                    thread_id,
                    from,
                    to,
                },
                SessionOutput::Goal(goal) => Command::RecordProviderGoal {
                    thread_id: thread_id.clone(),
                    goal,
                },
                SessionOutput::RateLimits(limits) => {
                    let kind = self.read(|s| s.threads.get(&thread_id).map(|t| t.provider));
                    let provider = match kind {
                        Some(ProviderKind::Muse) => crate::usage::Provider::Muse,
                        _ => crate::usage::Provider::Codex,
                    };
                    self.note_live_limits(provider, limits);
                    continue;
                }
                SessionOutput::UsageLimit { reset_at, label } => {
                    let now = provider::now_ms();
                    // T3 #33737: right after a reset the provider can refuse again, naming the
                    // reset that just passed or none. Resuming at that time would resend at once,
                    // over and over.
                    let ahead = reset_at.filter(|at| *at > now);
                    let retry = if ahead.is_none() {
                        self.limit_resumes()
                            .get(&thread_id)
                            .and_then(|refused| limit_retry_delay(*refused))
                            .map(|delay| now + delay)
                    } else {
                        None
                    };
                    let reset_at = retry.or(reset_at);
                    let command = Command::RecordUsageLimit {
                        thread_id: thread_id.clone(),
                        reset_at,
                        label,
                    };
                    if let Err(e) = self.dispatch(command).await {
                        tracing::debug!(error = %e, "dropped usage limit");
                    }
                    if reset_at.is_some_and(|at| at > now) {
                        self.arm_limit_recovery(&thread_id).await;
                        if self.settings().auto_resume_limited {
                            // Armed and scheduled above.
                        } else if retry.is_some() {
                            let _ = self.set_auto_resume(&thread_id, true).await;
                        } else {
                            self.schedule_resume(&thread_id);
                        }
                    }
                    continue;
                }
                SessionOutput::Item(mut item) => {
                    item.kind = crate::tool_images::kept(item.kind, &self.attachments_dir()).await;
                    Command::RecordItem { item }
                }
                SessionOutput::Request(request) => Command::OpenRequest { request },
                SessionOutput::BackgroundResult { text, notification } => {
                    let listed =
                        self.read(|s| s.threads.get(&thread_id).is_some_and(|t| !t.archived));
                    if listed
                        && let Err(e) = self
                            .send_notice(&thread_id, &text, notification, false)
                            .await
                    {
                        tracing::warn!(error = %e, "could not report background work");
                    }
                    continue;
                }
                SessionOutput::RequestClosed { native_id } => {
                    self.close_request(&thread_id, &native_id).await;
                    continue;
                }
                SessionOutput::CacheTtl(ttl_ms) => Command::RecordCacheTtl {
                    thread_id: thread_id.clone(),
                    ttl_ms,
                },
                SessionOutput::Subagent { tool_use_id, event } => {
                    self.on_provider_subagent(&thread_id, &tool_use_id, event)
                        .await;
                    continue;
                }
                SessionOutput::BackgroundTasks(work) => Command::RecordBackgroundWork {
                    thread_id: thread_id.clone(),
                    work,
                },
                SessionOutput::BackgroundWork(going) => {
                    self.note_background_work(thread_id, going);
                    continue;
                }
                SessionOutput::SteerSettled(item_id) => {
                    self.steer_settled(&item_id);
                    continue;
                }
                SessionOutput::SteersUnread {
                    turn_id,
                    item_ids,
                    ended,
                } => {
                    self.steers_unread(&thread_id, &turn_id, item_ids, ended)
                        .await;
                    continue;
                }
                SessionOutput::TurnFinished { turn_id, status } => {
                    self.preview_agent_turn(&thread_id, turn_id.as_str(), false);
                    self.stop_confirmed(&thread_id, &turn_id);
                    self.inner
                        .deliveries
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&turn_id);
                    let forking = self
                        .inner
                        .fork_starts
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&turn_id);
                    // A folder that is gone says nothing about the source's conversation.
                    if let (Some((_, text)), TurnStatus::Failed { message }) = (forking, &status)
                        && ochre_core::workspace::missing_workspace_path(message).is_none()
                    {
                        lost.remove(&thread_id);
                        self.fall_back_to_portable_fork(thread_id, turn_id, message.clone(), text);
                        continue;
                    }
                    if let Some(span) = self.turn_spans().remove(&turn_id) {
                        match &status {
                            TurnStatus::Failed { message } => {
                                span.record("error", message.as_str());
                            }
                            TurnStatus::Interrupted => {
                                span.record("interrupted", true);
                            }
                            _ => {}
                        }
                    }
                    if let TurnStatus::Failed { message } = &status
                        && message == antigravity::SIGN_IN_REQUIRED
                    {
                        self.note_antigravity_signed_out();
                    }
                    // A subagent still open when its parent's turn ends ends with it (T3). Codex's
                    // go on in its process; the session says when each is done.
                    if status == TurnStatus::Interrupted
                        || self.read(|s| {
                            s.threads
                                .get(&thread_id)
                                .is_none_or(|t| t.provider != ProviderKind::Codex)
                        })
                    {
                        self.close_provider_subagents(&thread_id, &status).await;
                    }
                    let completed = status == TurnStatus::Completed;
                    self.turn_over(&thread_id, &turn_id);
                    // T3 refreshes the search index when a run ends: the turn may have added files.
                    if let Some(root) = self.read(|s| s.thread_cwd(&thread_id)) {
                        self.inner.files.invalidate(std::path::Path::new(&root));
                    }
                    let others = self.read(|s| {
                        s.turns_of(&thread_id)
                            .any(|t| t.id != turn_id && t.status.is_open() && !t.waiting)
                    });
                    let command = Command::FinishTurn { turn_id, status };
                    let ended = if !others && lost.remove(&thread_id) {
                        self.finish_turn_and_reset(thread_id.clone(), &command)
                            .await
                    } else {
                        self.dispatch(command).await
                    };
                    if let Err(e) = ended {
                        tracing::debug!(error = %e, "dropped turn finish");
                    }
                    if completed {
                        self.limit_resumes().remove(&thread_id);
                        self.schedule_idle_compaction(&thread_id);
                    }
                    continue;
                }
                SessionOutput::Checkpoint {
                    turn_id,
                    phase,
                    checkpoint,
                } => Command::RecordCheckpoint {
                    turn_id,
                    phase,
                    checkpoint,
                },
                SessionOutput::FolderCheckpoint {
                    turn_id,
                    phase,
                    folder,
                    checkpoint,
                } => Command::RecordFolderCheckpoint {
                    turn_id,
                    phase,
                    folder,
                    checkpoint,
                },
                SessionOutput::TurnCursor { turn_id, cursor } => {
                    Command::RecordTurnCursor { turn_id, cursor }
                }
            };
            if let Err(e) = self.dispatch(command).await {
                tracing::debug!(error = %e, "dropped provider output");
            }
        }
    }

    // ---- The capability surface. UI, MCP and CLI call only these. ----

    pub fn list_projects(&self) -> Vec<Project> {
        self.read(|s| s.projects.values().cloned().collect())
    }

    /// Adds a project for `root`, or returns the project that already uses that folder.
    pub async fn create_project(&self, name: &str, root: &str) -> Result<ProjectId, OchreError> {
        let root = std::fs::canonicalize(root)
            .map(|p| strip_verbatim(&p))
            .map_err(|e| CommandError::Invalid(format!("{root}: {e}")))?;
        // Adding a folder that is already a project opens that project, out of the archive.
        if let Some((existing, archived)) = self.read(|s| {
            s.projects
                .values()
                .find(|p| ochre_core::same_path(&p.root, &root))
                .map(|p| (p.id.clone(), p.archived_at.is_some()))
        }) {
            if archived {
                self.update_project(
                    &existing,
                    ProjectPatch {
                        archived: Some(false),
                        ..Default::default()
                    },
                )
                .await?;
            }
            return Ok(existing);
        }
        let project_id = ProjectId::new();
        self.dispatch(Command::CreateProject {
            project_id: project_id.clone(),
            name: name.into(),
            root,
        })
        .await?;
        Ok(project_id)
    }

    /// T3's "New project": a fresh repository named `name` under `<home>/projects`, added as a
    /// project.
    pub async fn new_project(&self, name: &str) -> Result<ProjectId, OchreError> {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err(CommandError::Invalid(format!("`{name}` is not a folder name")).into());
        }
        let dir = self.config().home.join("projects").join(name);
        if dir.exists() {
            return Err(CommandError::Conflict(format!("{} already exists", dir.display())).into());
        }
        let init = dir.clone();
        tokio::task::spawn_blocking(move || ochre_git::init_repo(&init))
            .await
            .map_err(|e| CommandError::Invalid(e.to_string()))?
            .map_err(|e| CommandError::Invalid(e.to_string()))?;
        self.create_project(name, &dir.to_string_lossy()).await
    }

    /// T3's "Git URL": clones `url` into `parent/<repository name>` and adds it, or its
    /// folder `inside`, as a project.
    pub async fn clone_project(
        &self,
        url: &str,
        parent: &str,
        inside: Option<&str>,
    ) -> Result<ProjectId, OchreError> {
        // It goes on when the window that asked for it is gone.
        let _used = crate::in_use::enter();
        let url = &*ochre_wire::forge_links::clone_url(url);
        // T3's `ghqCloneLayout`: `<host>/<owner>/<repo>` under the folder.
        if self.settings().ghq_clone_layout
            && let Some(layout) = crate::clone_layout::repository_path(url)
        {
            let target = crate::paths::expand_home(parent.trim()).join(layout);
            return self
                .clone_project_at(url, &target.to_string_lossy(), inside)
                .await;
        }
        let (url, parent) = (url.to_owned(), std::path::PathBuf::from(parent));
        let dir = tokio::task::spawn_blocking(move || ochre_git::clone_repo(&url, &parent))
            .await
            .map_err(|e| CommandError::Invalid(e.to_string()))?
            .map_err(|e| CommandError::Invalid(e.to_string()))?;
        self.add_clone(&dir, inside).await
    }

    /// T3's clone with a destination path: clones `url` into `destination` (new or empty) and
    /// adds it as a project.
    pub async fn clone_project_to(
        &self,
        url: &str,
        destination: &str,
    ) -> Result<ProjectId, OchreError> {
        self.clone_project_at(url, destination, None).await
    }

    async fn clone_project_at(
        &self,
        url: &str,
        destination: &str,
        inside: Option<&str>,
    ) -> Result<ProjectId, OchreError> {
        let _used = crate::in_use::enter();
        let target = crate::paths::expand_home(destination.trim());
        let (url, dir) = (ochre_wire::forge_links::clone_url(url), target.clone());
        tokio::task::spawn_blocking(move || ochre_git::clone_into(&url, &dir))
            .await
            .map_err(|e| CommandError::Invalid(e.to_string()))?
            .map_err(|e| CommandError::Invalid(e.to_string()))?;
        self.add_clone(&target, inside).await
    }

    /// The clone may lack the folder: what is there is then the project, as in T3.
    async fn add_clone(
        &self,
        clone: &std::path::Path,
        inside: Option<&str>,
    ) -> Result<ProjectId, OchreError> {
        let within = inside
            .map(std::path::Path::new)
            .filter(|path| {
                path.components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
            })
            .map(|path| clone.join(path))
            .filter(|path| {
                // A link in the repository may lead out of it.
                let real = std::fs::canonicalize(path).ok();
                let top = std::fs::canonicalize(clone).ok();
                path.is_dir()
                    && matches!((real, top), (Some(real), Some(top)) if real.starts_with(&top))
            });
        let root = within.as_deref().unwrap_or(clone);
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.create_project(&name, &root.to_string_lossy()).await
    }

    /// Renames, pins, archives or changes the icon of a project (T3's `project.update`).
    pub async fn update_project(
        &self,
        project_id: &ProjectId,
        patch: ProjectPatch,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::UpdateProject {
            project_id: project_id.clone(),
            patch,
        })
        .await
    }

    /// The image file that stands for a project: the one the user chose, else one found in its
    /// files (T3's favicon resolver). Cached; cheap to call per frame.
    pub fn project_favicon(&self, project_id: &ProjectId) -> Option<std::path::PathBuf> {
        let (root, chosen) = self.read(|s| {
            s.projects
                .get(project_id)
                .map(|p| (p.root.clone(), p.favicon_path.clone()))
        })?;
        self.inner.favicons.get(&root, chosen.as_deref())
    }

    pub async fn delete_project(&self, project_id: &ProjectId) -> Result<(), OchreError> {
        self.dispatch(Command::DeleteProject {
            project_id: project_id.clone(),
        })
        .await
    }

    pub fn list_threads(
        &self,
        project_id: Option<&ProjectId>,
        include_archived: bool,
    ) -> Vec<ThreadSummary> {
        self.read(|s| {
            let mut v: Vec<_> = s
                .threads
                .values()
                .filter(|t| project_id.is_none_or(|p| &t.project_id == p))
                .filter(|t| include_archived || !t.archived)
                .map(|t| summary(s, t))
                .collect();
            v.sort_by_key(|s| std::cmp::Reverse(s.thread.updated_at));
            v
        })
    }

    /// The tool approvals every side chat, delegated task and subagent under `thread` waits on
    /// (T3's child approvals, answered from the parent), at any depth, with their threads' titles.
    pub fn family_approvals(&self, thread: &ThreadId) -> Vec<(String, Request)> {
        self.read(|s| {
            ochre_core::side_chat::descendants(s.threads.values(), thread)
                .iter()
                .flat_map(|t| {
                    s.pending_requests(Some(&t.id))
                        .filter(|r| matches!(r.kind, RequestKind::ToolApproval { .. }))
                        .map(|r| (t.title.clone(), r.clone()))
                })
                .collect()
        })
    }

    /// T3's thread search for a window: titles first, then messages, in the threads of any of
    /// `projects` (all when none). Scans the newest messages, so run it off the async threads.
    pub fn search_threads(
        &self,
        query: &str,
        projects: &[ProjectId],
    ) -> Vec<crate::thread_search::Match> {
        let now = crate::provider::now_ms();
        self.read(|s| {
            crate::thread_search::search_in(
                s,
                query,
                projects,
                crate::thread_search::LIMIT_MAX,
                now,
            )
        })
    }

    pub fn read_thread(&self, thread_id: &ThreadId) -> Option<ThreadView> {
        self.read(|s| {
            let t = s.threads.get(thread_id)?;
            Some(ThreadView {
                summary: summary(s, t),
                turns: s.turns_of(thread_id).cloned().collect(),
                items: s.items_of(thread_id).cloned().collect(),
                requests: s
                    .requests
                    .values()
                    .filter(|r| &r.thread_id == thread_id)
                    .cloned()
                    .collect(),
            })
        })
    }

    pub async fn launch_thread(
        &self,
        args: LaunchThread,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        self.launch_thread_in(args, None).await
    }

    /// [`Self::launch_thread`], optionally in a new git worktree of the project (T3's
    /// "New worktree" launch). The worktree is created first; if that fails, no thread is made.
    pub async fn launch_thread_in(
        &self,
        args: LaunchThread,
        worktree: Option<NewWorktree>,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        self.launch_thread_as(ThreadId::new(), args, worktree).await
    }

    /// [`Self::launch_thread_in`] under an id the caller chose, so it can tell afterwards
    /// whether a failed launch got as far as creating the thread (T3's client-made thread ids
    /// for a multiple-model send).
    pub async fn launch_thread_as(
        &self,
        thread_id: ThreadId,
        args: LaunchThread,
        worktree: Option<NewWorktree>,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        self.launch_thread_for(thread_id, args, worktree, None, None)
            .await
    }

    /// [`Self::launch_thread_as`] for a thread that starts in a group ("New thread in group").
    pub async fn launch_thread_grouped(
        &self,
        thread_id: ThreadId,
        args: LaunchThread,
        worktree: Option<NewWorktree>,
        group: Option<ochre_core::ThreadGroup>,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        self.launch_thread_for(thread_id, args, worktree, None, group)
            .await
    }

    pub(crate) async fn launch_thread_for_task(
        &self,
        args: LaunchThread,
        worktree: Option<NewWorktree>,
        schema: Option<serde_json::Value>,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        self.launch_thread_for(ThreadId::new(), args, worktree, schema, None)
            .await
    }

    /// [`Self::launch_thread_in`] whose first message asks its turn for a result as data
    /// (T3's `outputSchema` on `t3_thread_launch`); it needs the first message.
    pub async fn launch_thread_for_output(
        &self,
        args: LaunchThread,
        worktree: Option<NewWorktree>,
        schema: serde_json::Value,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        let Some(prompt) = args.prompt.as_deref().filter(|p| !p.trim().is_empty()) else {
            return Err(CommandError::Invalid(
                "outputSchema needs a message that asks for the result.".into(),
            )
            .into());
        };
        if let Some(problem) = crate::output::request_problem(&schema, prompt) {
            return Err(CommandError::Invalid(problem).into());
        }
        self.launch_thread_for(ThreadId::new(), args, worktree, Some(schema), None)
            .await
    }

    async fn launch_thread_for(
        &self,
        thread_id: ThreadId,
        args: LaunchThread,
        worktree: Option<NewWorktree>,
        output_schema: Option<serde_json::Value>,
        group: Option<ochre_core::ThreadGroup>,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        if let Some(denial) = self.managed_policy().provider_denial(args.provider) {
            return Err(OchreError::Policy(denial));
        }
        if !self.settings().provider(args.provider).enabled {
            return Err(CommandError::Invalid(format!(
                "{} is turned off in Settings",
                args.provider.label()
            ))
            .into());
        }
        // No project: Scratch has no Git repository, so a new-worktree request becomes a launch
        // in the thread's own folder, which is then used like an existing worktree.
        let scratch = self.is_scratch_project_off_thread(&args.project_id).await;
        let worktree = worktree.filter(|w| !(scratch && w.path.is_none()));
        let scratch_folder = if scratch && worktree.is_none() {
            let text = args.prompt.clone().unwrap_or_else(|| args.title.clone());
            let (ochre, project, thread) =
                (self.clone(), args.project_id.clone(), thread_id.clone());
            tokio::task::spawn_blocking(move || {
                ochre.scratch_folder_for_thread(&project, &thread, &text)
            })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??
        } else {
            None
        };
        let mut setup: Option<worktree_setup::SetupHandle> = None;
        let reused =
            worktree.as_ref().is_some_and(|w| w.path.is_some()) || scratch_folder.is_some();
        let generated_branch = scratch_folder.is_none()
            && worktree
                .as_ref()
                .is_some_and(|w| w.path.is_none() && w.branch.is_none());
        let worktree = match (worktree, scratch_folder) {
            (_, Some(folder)) => Some(WorktreeRef {
                path: folder.to_string_lossy().into_owned(),
                branch: String::new(),
                base_ref: String::new(),
                task_folder: Default::default(),
            }),
            (None, None) => None,
            (Some(w), None) => {
                setup = w.path.is_none().then(|| {
                    worktree_setup::SetupHandle::begin(
                        &self.inner.worktree_setups,
                        &args.project_id,
                        w.start_from_origin,
                    )
                });
                match self
                    .create_worktree(&args.project_id, w, setup.as_ref())
                    .await
                {
                    Ok(made) => Some(made),
                    Err(error) => {
                        if let Some(setup) = &setup {
                            let text = error.to_string();
                            let phase = if text.ends_with(worktree_setup::CANCELLED) {
                                worktree_setup::SetupPhase::Cancelled
                            } else {
                                worktree_setup::SetupPhase::Failed
                            };
                            setup.finish(phase, Some(text));
                        }
                        return Err(error);
                    }
                }
            }
        };
        if let (Some(setup), Some(made)) = (&setup, &worktree) {
            setup.set_info(&made.branch, &made.base_ref, &made.path);
            // A task folder's worktrees are many and made already; there is nothing to take back.
            if made.task_folder.is_some() {
                setup.set_cancellable(false);
            } else if setup.cancelled() {
                let (repo, made) = (
                    self.read(|s| s.projects.get(&args.project_id).map(|p| p.root.clone())),
                    made.clone(),
                );
                if let Some(repo) = repo {
                    let _ = tokio::task::spawn_blocking(move || {
                        let repo = std::path::Path::new(&repo);
                        let path = std::path::Path::new(&made.path);
                        ochre_git::remove_worktree(repo, path, false, true)?;
                        // This launch made it, whatever its name (T3 #29781).
                        ochre_git::delete_local_branch(repo, &made.branch)
                    })
                    .await;
                }
                setup.finish(
                    worktree_setup::SetupPhase::Cancelled,
                    Some(worktree_setup::CANCELLED.to_owned()),
                );
                return Err(CommandError::Invalid(worktree_setup::CANCELLED.into()).into());
            }
        }
        let auto_title = args.title.trim().is_empty();
        let title = if auto_title {
            args.prompt
                .as_deref()
                .map(title_from_prompt)
                .unwrap_or_default()
        } else {
            args.title
        };
        if auto_title
            && let Some(prompt) = args.prompt.clone()
            && self.settings().auto_titles
        {
            let project = self.read(|s| {
                s.projects
                    .get(&args.project_id)
                    .map(|p| (p.name.clone(), p.root.clone()))
            });
            let instructions = self
                .settings_for(&args.project_id)
                .thread_title_instructions;
            let (ochre, id, placeholder) = (self.clone(), thread_id.clone(), title.clone());
            tokio::spawn(async move {
                let (name, root) = project.unwrap_or_default();
                let prompt =
                    crate::textgen::initial_title_prompt(Some(&name), &prompt, &instructions);
                ochre
                    .apply_generated_title(&id, &placeholder, &root, &prompt)
                    .await;
            });
        }
        // T3 names the worktree's branch from the first message once the agent is under way;
        // until then it works on a temporary `ochre/<hex>` branch (static mode: the prefix).
        if let (Some(w), Some(prompt)) = (&worktree, &args.prompt)
            && !reused
            && (generated_branch || ochre_git::is_temporary_branch(&w.branch))
        {
            let (ochre, id, w, prompt) =
                (self.clone(), thread_id.clone(), w.clone(), prompt.clone());
            let naming = self.settings_for(&args.project_id);
            tokio::spawn(
                async move { ochre.name_worktree_branch(&id, &w, &prompt, &naming).await },
            );
        }
        let new_worktree = worktree.is_some() && !reused;
        self.dispatch(Command::CreateThread {
            thread_id: thread_id.clone(),
            project_id: args.project_id,
            title,
            provider: args.provider,
            provider_instance: args.provider_instance,
            model: args.model,
            permission_mode: args.permission_mode,
            worktree,
            model_options: args.model_options,
            delegated_from: args.delegated_from,
            group,
        })
        .await?;
        // The thread exists: the card follows it, and the launch can no longer be cancelled.
        if let Some(setup) = &setup {
            setup.bind_thread(&thread_id);
        }
        // T3's setup script: the action marked "Run automatically on worktree creation" runs in
        // terminal `setup-<id>` while the agent starts, or first when it is waited for.
        if new_worktree && let Err(error) = self.run_setup(&thread_id, setup.as_ref()).await {
            if let Some(setup) = &setup {
                setup.finish(worktree_setup::SetupPhase::Failed, Some(error.to_string()));
            }
            return Err(error);
        }
        if let Some(setup) = &setup {
            setup.stage(
                worktree_setup::SetupStageId::Script,
                worktree_setup::SetupStatus::Skipped,
                None,
            );
            setup.stage(
                worktree_setup::SetupStageId::Agent,
                worktree_setup::SetupStatus::Running,
                None,
            );
        }
        let turn = match args.prompt {
            Some(p) => {
                match self
                    .send_with(&thread_id, &p, None, None, output_schema)
                    .await
                {
                    Ok(turn) => Some(turn),
                    Err(error) => {
                        if let Some(setup) = &setup {
                            setup.finish(
                                worktree_setup::SetupPhase::Failed,
                                Some(error.to_string()),
                            );
                        }
                        return Err(error);
                    }
                }
            }
            None => None,
        };
        if let Some(setup) = &setup {
            setup.stage(
                worktree_setup::SetupStageId::Agent,
                worktree_setup::SetupStatus::Done,
                None,
            );
            setup.finish(worktree_setup::SetupPhase::Done, None);
        }
        Ok((thread_id, turn))
    }

    /// Renames a new worktree's temporary branch to one generated from the first message. On
    /// any failure the temporary name stays, as in T3.
    async fn name_worktree_branch(
        &self,
        thread_id: &ThreadId,
        worktree: &WorktreeRef,
        message: &str,
        naming: &crate::settings::Settings,
    ) {
        let mode = naming.branch_naming_mode;
        let prompt =
            crate::textgen::branch_name_prompt(message, mode, &naming.branch_name_instructions);
        let cwd = std::path::PathBuf::from(&worktree.path);
        let temporary = worktree.branch.clone();
        let Some(fragment) = self
            .generate_short(&cwd, &prompt, &crate::textgen::branch_schema(), true)
            .await
            .and_then(|v| v["branch"].as_str().map(|b| b.trim().to_owned()))
            .filter(|b| !b.is_empty())
        else {
            return;
        };
        let wanted =
            ochre_git::format_generated_branch_name(&fragment, mode, &naming.branch_name_prefix);
        let task_folder = self.read(|s| {
            s.threads
                .get(thread_id)
                .and_then(|t| t.worktree.as_ref())
                .and_then(|w| Some((w.task_folder.clone()?, w.branch.clone())))
        });
        let renamed = tokio::task::spawn_blocking(move || {
            if let Some((folder, old)) = task_folder {
                return crate::task_folders::rename_branch(&folder, &old, &wanted).map_err(|e| {
                    ochre_git::WorktreeError::InvalidRef {
                        name: wanted.clone(),
                        reason: e,
                    }
                });
            }
            ochre_git::rename_branch_from(&cwd, &temporary, &wanted)
        })
        .await;
        match renamed {
            Ok(Ok(branch)) => {
                let _ = self
                    .dispatch(Command::SetWorktreeBranch {
                        thread_id: thread_id.clone(),
                        branch,
                    })
                    .await;
            }
            other => tracing::debug!(?other, "worktree branch not renamed"),
        }
    }

    /// T3's branch picker list (`vcs.listRefs`): the refs of the thread's folder, a draft's
    /// existing worktree, or the project folder. An error when that is not a git repository.
    pub async fn refs(
        &self,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        draft_worktree: Option<&str>,
    ) -> Result<Vec<ochre_git::GitRef>, OchreError> {
        self.refs_in(project_id, thread_id, draft_worktree, None)
            .await
            .map(|found| found.refs)
    }

    /// [`Self::refs`] of one of the repositories there, with the list of them. With none named
    /// it is the folder's own, else the first.
    pub async fn refs_in(
        &self,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        draft_worktree: Option<&str>,
        repository: Option<&str>,
    ) -> Result<ochre_wire::git::Refs, OchreError> {
        let (project_id, thread_id, draft, repository) = (
            project_id.clone(),
            thread_id.cloned(),
            draft_worktree.map(str::to_owned),
            repository.map(str::to_owned),
        );
        let ochre = self.clone();
        tokio::task::spawn_blocking(move || {
            let scope = ochre.ref_scope(
                &project_id,
                thread_id.as_ref(),
                draft.as_deref(),
                repository.as_deref(),
                true,
            )?;
            let cwd = scope.cwd().to_path_buf();
            if !ochre_git::is_repo(&cwd) {
                let why = match ochre_git::no_work_tree(&cwd) {
                    ochre_git::CheckpointError::NotARepository(_) => "not a git repository".into(),
                    unusable => unusable.to_string(),
                };
                return Err(CommandError::Invalid(why).into());
            }
            let refs =
                ochre_git::list_refs(&cwd).map_err(|e| CommandError::Invalid(e.to_string()))?;
            let folder = match &scope.home {
                Some(home) => home.clone(),
                None => ochre
                    .workspace_root(None, Some(&project_id))
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            };
            Ok(ochre_wire::git::Refs {
                refs,
                repository: Some(cwd.to_string_lossy().into_owned()),
                plain_folder: !scope
                    .repositories
                    .iter()
                    .any(|r| ochre_core::same_path(&r.path, &folder)),
                more: scope.more,
                repositories: scope.repositories,
            })
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
    }

    /// T3's branch pick (`selectBranch`) or "Create new ref" (`vcs.createRef`). A ref checked
    /// out in another worktree moves the thread there instead of checking out; the default
    /// branch picked from a worktree returns to the project folder; anything else is checked
    /// out where the thread is. Refused while the thread, or another in that checkout, works.
    /// For a draft (no thread), only returns where the draft works afterwards.
    pub async fn switch_ref(
        &self,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        draft_worktree: Option<&str>,
        name: &str,
        create: bool,
    ) -> Result<RefSelection, OchreError> {
        self.switch_ref_in(project_id, thread_id, draft_worktree, None, name, create)
            .await
    }

    /// [`Self::switch_ref`] in one of the repositories there; it must be named when the folder
    /// is none itself and holds several. Beside others a repository switches in place: a branch
    /// checked out elsewhere is refused rather than moving the thread.
    pub async fn switch_ref_in(
        &self,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        draft_worktree: Option<&str>,
        repository: Option<&str>,
        name: &str,
        create: bool,
    ) -> Result<RefSelection, OchreError> {
        if let Some(t) = thread_id
            && self.read(|s| s.open_turn(t).is_some())
        {
            return Err(
                CommandError::Conflict("Stop the current turn to switch branches.".into()).into(),
            );
        }
        let (ochre, project, thread, draft, repository, name) = (
            self.clone(),
            project_id.clone(),
            thread_id.cloned(),
            draft_worktree.map(str::to_owned),
            repository.map(str::to_owned),
            name.to_owned(),
        );
        let (selection, base, one_of_several) = tokio::task::spawn_blocking(move || {
            let scope = ochre.ref_scope(
                &project,
                thread.as_ref(),
                draft.as_deref(),
                repository.as_deref(),
                false,
            )?;
            let (mut selection, base) = pick_ref(&scope, &name, create, &|cwd| {
                ochre.assert_checkout_idle(cwd)
            })
            .map_err(|e| OchreError::from(CommandError::Invalid(e)))?;
            // Git answers with a checkout; the thread works in the folder around it.
            selection.worktree_path = selection.worktree_path.map(|path| {
                let stays = scope
                    .worktree
                    .as_deref()
                    .is_some_and(|w| ochre_git::same_folder(w, std::path::Path::new(&path)));
                match &scope.home {
                    Some(home) if stays => home.clone(),
                    _ => ochre.task_folder_at(&path).map_or(path, |w| w.path),
                }
            });
            Ok::<_, OchreError>((selection, base, scope.one_of_several))
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))??;
        if let Some(t) = thread_id {
            let current = self.read(|s| s.threads.get(t).and_then(|t| t.worktree.clone()));
            let moved =
                current.as_ref().map(|w| w.path.as_str()) != selection.worktree_path.as_deref();
            if moved {
                let worktree = selection.worktree_path.clone().map(|path| {
                    let task_folder = self.task_folder_at(&path).and_then(|w| w.task_folder);
                    WorktreeRef {
                        path,
                        branch: selection.branch.clone(),
                        base_ref: current
                            .as_ref()
                            .map(|w| w.base_ref.clone())
                            .or(base)
                            .unwrap_or_default(),
                        task_folder,
                    }
                });
                self.dispatch(Command::SetThreadWorktree {
                    thread_id: t.clone(),
                    worktree,
                })
                .await?;
            } else if current.is_some() && !one_of_several {
                self.dispatch(Command::SetWorktreeBranch {
                    thread_id: t.clone(),
                    branch: selection.branch.clone(),
                })
                .await?;
            }
        }
        Ok(selection)
    }

    /// Runs a title prompt and renames the thread, unless someone renamed it meanwhile.
    async fn apply_generated_title(
        &self,
        thread_id: &ThreadId,
        expected: &str,
        cwd: &str,
        prompt: &str,
    ) -> Option<String> {
        let title = self
            .generate_short(
                std::path::Path::new(cwd),
                prompt,
                &crate::textgen::title_schema(),
                false,
            )
            .await
            .and_then(|v| crate::textgen::clean(v["title"].as_str()?))?;
        let current = self.read(|s| s.threads.get(thread_id).map(|t| t.title.clone()))?;
        if current != expected || current == title {
            return (current == title).then_some(title);
        }
        self.rename_thread(thread_id, &title).await.ok()?;
        Some(title)
    }

    /// Asks for a better title from the whole thread (T3's "Regenerate title"). Returns the new
    /// title, or the old one when it is already accurate.
    pub async fn regenerate_title(&self, thread_id: &ThreadId) -> Result<String, OchreError> {
        let (previous, project, root, transcript) = self
            .read(|s| {
                let t = s.threads.get(thread_id)?;
                let p = s.projects.get(&t.project_id)?;
                let transcript: Vec<String> = s
                    .items_of(thread_id)
                    .filter_map(|i| match &i.kind {
                        ItemKind::UserMessage { text } => Some(format!("USER: {text}")),
                        ItemKind::AssistantText { text } => Some(format!("ASSISTANT: {text}")),
                        _ => None,
                    })
                    .collect();
                Some((
                    t.title.clone(),
                    p.name.clone(),
                    s.thread_cwd(thread_id)?,
                    transcript.join("\n\n"),
                ))
            })
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        let instructions = self
            .read(|s| s.threads.get(thread_id).map(|t| t.project_id.clone()))
            .map(|p| self.settings_for(&p).thread_title_instructions)
            .unwrap_or_default();
        let prompt = crate::textgen::regenerate_title_prompt(
            Some(&project),
            &previous,
            &transcript,
            &instructions,
        );
        self.apply_generated_title(thread_id, &previous, &root, &prompt)
            .await
            .ok_or_else(|| {
                CommandError::Invalid(
                    "no title could be generated (is Claude Code installed and enabled?)".into(),
                )
                .into()
            })
    }

    async fn create_worktree(
        &self,
        project_id: &ProjectId,
        w: NewWorktree,
        setup: Option<&worktree_setup::SetupHandle>,
    ) -> Result<WorktreeRef, OchreError> {
        let repo = self
            .read(|s| s.projects.get(project_id).map(|p| p.root.clone()))
            .ok_or_else(|| CommandError::NotFound(format!("project {project_id}")))?;
        let dir = self
            .settings()
            .worktrees_dir
            .unwrap_or_else(|| self.inner.config.home.join("worktrees"));
        if let Some(path) = &w.path {
            // A task folder's project folder is no worktree of the project; the thread that owns
            // it hands its record on.
            if let Some(owned) = self.task_folder_at(path) {
                return Ok(owned);
            }
        }
        if let Some(path) = w.path {
            let (ochre, project) = (self.clone(), project_id.clone());
            return tokio::task::spawn_blocking(move || {
                let repo = ochre
                    .git_folder(None, Some(&project))
                    .unwrap_or_else(|| repo.into());
                let repo = repo.as_path();
                let at = std::path::Path::new(&path);
                if !ochre_git::is_linked_worktree_of(repo, at).unwrap_or(false) {
                    return Err(CommandError::Invalid(format!(
                        "{path} is not a worktree of this project"
                    )));
                }
                let branch = ochre_git::checked_out_branch(at)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let base_ref = ochre_git::default_base(repo).unwrap_or_default();
                Ok(WorktreeRef {
                    path,
                    branch,
                    base_ref,
                    task_folder: Default::default(),
                })
            })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?
            .map_err(Into::into);
        }
        let setup = setup.cloned().unwrap_or_else(|| {
            worktree_setup::SetupHandle::begin(
                &self.inner.worktree_setups,
                project_id,
                w.start_from_origin,
            )
        });
        if let Some(created) = self.create_task_folder(project_id, &w, &setup).await? {
            setup.stage(
                worktree_setup::SetupStageId::Submodules,
                worktree_setup::SetupStatus::Skipped,
                None,
            );
            return Ok(created);
        }
        let naming = self.settings_for(project_id);
        let static_prefix = (naming.branch_naming_mode == ochre_git::BranchNamingMode::Static)
            .then_some(naming.branch_name_prefix);
        let created = tokio::task::spawn_blocking(move || {
            use worktree_setup::{SetupStageId as Stage, SetupStatus as Status};
            let repo = std::path::Path::new(&repo);
            let base = match w.base_ref {
                Some(b) => b,
                None => ochre_git::default_base(repo)?,
            };
            if setup.cancelled() {
                return Ok(None);
            }
            let base = if w.start_from_origin {
                setup.stage(Stage::Fetch, Status::Running, None);
                let fetched = ochre_git::fetch_worktree_base(repo, &base)?.unwrap_or(base);
                setup.stage(Stage::Fetch, Status::Done, None);
                fetched
            } else {
                base
            };
            ochre_git::check_base(repo, &base)?;
            if setup.cancelled() {
                return Ok(None);
            }
            setup.stage(Stage::Checkout, Status::Running, None);
            let made = ochre_git::create_worktree_with_prefix(
                repo,
                &dir,
                &base,
                w.branch.as_deref(),
                static_prefix.as_deref(),
            );
            let made = match made {
                Ok(made) => made,
                Err(e) => {
                    setup.stage(Stage::Checkout, Status::Failed, Some(e.to_string()));
                    return Err(e);
                }
            };
            // The submodules were checked out inside the creation: the checkout ended when they
            // began.
            let ended = crate::provider::now_ms();
            let took = made
                .submodules
                .as_ref()
                .map_or(0, |(_, took)| took.as_millis() as i64);
            setup.stage_at(
                Stage::Checkout,
                Status::Done,
                None,
                None,
                Some(ended - took),
            );
            match &made.submodules {
                Some((ochre_git::SubmoduleOutcome::Done, _)) => setup.stage_at(
                    Stage::Submodules,
                    Status::Done,
                    None,
                    Some(ended - took),
                    Some(ended),
                ),
                Some((ochre_git::SubmoduleOutcome::Incomplete(detail), _)) => setup.stage_at(
                    Stage::Submodules,
                    Status::Warning,
                    Some(detail.chars().take(200).collect()),
                    Some(ended - took),
                    Some(ended),
                ),
                Some((ochre_git::SubmoduleOutcome::Disabled, _)) => setup.stage(
                    Stage::Submodules,
                    Status::Skipped,
                    Some("disabled in t3.json".to_owned()),
                ),
                _ => setup.stage(Stage::Submodules, Status::Skipped, None),
            }
            Ok(Some(made))
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
        .map_err(|e| CommandError::Invalid(format!("could not create the worktree: {e}")))?;
        let Some(created) = created else {
            return Err(CommandError::Invalid(worktree_setup::CANCELLED.into()).into());
        };
        Ok(WorktreeRef {
            path: created.path.to_string_lossy().into_owned(),
            branch: created.branch,
            base_ref: created.base_ref,
            task_folder: Default::default(),
        })
    }

    pub async fn send(&self, thread_id: &ThreadId, text: &str) -> Result<TurnId, OchreError> {
        self.send_as(thread_id, text, None).await
    }

    /// A message, from a scheduled task's run when `scheduled_task_id` says so.
    pub async fn send_as(
        &self,
        thread_id: &ThreadId,
        text: &str,
        scheduled_task_id: Option<String>,
    ) -> Result<TurnId, OchreError> {
        self.send_with(thread_id, text, scheduled_task_id, None, None)
            .await
    }

    /// A message to another provider than the thread's runs the thread there first (T3 switches
    /// when a message's model selection names another instance); the new provider is handed
    /// the conversation so far with it.
    pub async fn send_to(
        &self,
        thread_id: &ThreadId,
        text: &str,
        selection: ProviderSelection,
    ) -> Result<TurnId, OchreError> {
        self.send_with(thread_id, text, None, Some(selection), None)
            .await
    }

    /// Sends a message that asks its turn for a result as data (T3's `outputSchema`).
    pub async fn send_for_output(
        &self,
        thread_id: &ThreadId,
        text: &str,
        schema: serde_json::Value,
    ) -> Result<TurnId, OchreError> {
        if let Some(problem) = crate::output::request_problem(&schema, text) {
            return Err(CommandError::Invalid(problem).into());
        }
        self.send_with(thread_id, text, None, None, Some(schema))
            .await
    }

    /// T3's `t3_submit_output`: the agent hands its turn's result back. The turn is the one
    /// running, or the newest finished one still owing it. A rejection says what did not fit.
    pub async fn submit_output(&self, thread_id: &ThreadId, json: &str) -> Result<TurnId, String> {
        let owed = self
            .read(|s| {
                let active = s.open_turn(thread_id)?;
                if active.output.schema.is_some() {
                    return Some(active.clone());
                }
                // A turn that ended without its result still owes it.
                s.turns_of(thread_id)
                    .filter(|t| {
                        t.output.schema.is_some() && !t.waiting && t.status != TurnStatus::Queued
                    })
                    .max_by(|a, b| a.id.cmp(&b.id))
                    .filter(|t| t.status == TurnStatus::Completed && t.output.value.is_none())
                    .cloned()
            })
            .ok_or_else(|| {
                "This turn was not asked for a result. Reply in your message instead.".to_owned()
            })?;
        let schema = owed.output.schema.clone().unwrap_or_default();
        if json.chars().count() > crate::output::MAX_OUTPUT_CHARS {
            return Err(format!(
                "`json` is longer than {} characters.",
                crate::output::MAX_OUTPUT_CHARS
            ));
        }
        let value = crate::output::check(&schema, json)?;
        self.dispatch(Command::RecordTurnOutput {
            turn_id: owed.id.clone(),
            value,
        })
        .await
        .map_err(|e| e.to_string())?;
        Ok(owed.id)
    }

    async fn send_with(
        &self,
        thread_id: &ThreadId,
        text: &str,
        scheduled_task_id: Option<String>,
        selection: Option<ProviderSelection>,
        output_schema: Option<serde_json::Value>,
    ) -> Result<TurnId, OchreError> {
        self.goal_command(thread_id, text)?;
        if let Some(selection) = &selection {
            self.check_selection(thread_id, selection)?;
        }
        self.end_resting(thread_id).await;
        let turn_id = TurnId::new();
        self.dispatch(Command::SendMessage {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            item_id: ItemId::new(),
            text: text.into(),
            scheduled_task_id,
            notification: None,
            selection,
            output_schema,
        })
        .await?;
        self.title_side_chat_from(thread_id, text).await;
        Ok(turn_id)
    }

    /// T3's `provider.switch`: the thread runs on `selection`'s provider from its next message,
    /// which carries the conversation so far. The provider it leaves keeps its session for a
    /// switch back. Refused while a turn runs.
    pub async fn switch_provider(
        &self,
        thread_id: &ThreadId,
        selection: ProviderSelection,
    ) -> Result<(), OchreError> {
        self.check_selection(thread_id, &selection)?;
        self.dispatch(Command::SwitchProvider {
            thread_id: thread_id.clone(),
            selection,
        })
        .await
    }

    /// A provider that cannot start (not set up, turned off) is not a target.
    fn check_selection(
        &self,
        thread_id: &ThreadId,
        selection: &ProviderSelection,
    ) -> Result<(), CommandError> {
        let Some((provider, instance)) = self.read(|s| {
            s.threads
                .get(thread_id)
                .map(|t| (t.provider, t.provider_instance.clone()))
        }) else {
            return Err(CommandError::NotFound(format!("thread {thread_id}")));
        };
        if (provider, instance.as_deref()) == (selection.provider, selection.instance.as_deref()) {
            return Ok(());
        }
        if !provider::capabilities(selection.provider).inline_context {
            return Err(CommandError::Invalid(format!(
                "{} cannot take the conversation so far from another provider.",
                selection.provider.label()
            )));
        }
        let launch = self.launch_spec_for(selection.provider, selection.instance.as_deref());
        if let Some(error) = launch.error {
            return Err(CommandError::Invalid(error));
        }
        if !launch.enabled {
            return Err(CommandError::Invalid(format!(
                "{} is turned off in Settings.",
                selection.provider.label()
            )));
        }
        Ok(())
    }

    /// The prompt did not fit the provider's context window (T3's `ContextHandoffBudgetError`):
    /// its session is dropped and the turn starts a fresh one, handed the thread as a bounded
    /// "Recovered context". When even that does not fit, the turn fails with T3's message.
    fn recover_context(&self, thread_id: ThreadId, turn_id: TurnId, text: String) {
        let spent = self.read(|s| {
            s.threads
                .get(&thread_id)
                .zip(s.turns.get(&turn_id))
                .is_none_or(|(t, turn)| {
                    handoff::pending(s, t, turn)
                        .iter()
                        .any(|(_, h)| h.is_recovery())
                })
        });
        let ochre = self.clone();
        tokio::spawn(async move {
            if !spent {
                let recovered = ochre
                    .dispatch(Command::RecoverContext {
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                    })
                    .await;
                if recovered.is_ok() {
                    ochre.run_effect(Effect::StartTurn {
                        thread_id,
                        turn_id,
                        text,
                    });
                    return;
                }
            }
            let _ = ochre.inner.outputs.send((
                thread_id,
                SessionOutput::TurnFinished {
                    turn_id,
                    status: TurnStatus::Failed {
                        message: handoff::BUDGET_ERROR.into(),
                    },
                },
            ));
        });
    }

    /// The source's conversation could not be forked (its session is gone): the turn starts a
    /// fresh session handed the source's history, and the thread says so (T3's "Native fork
    /// failed"). The turn's prompt goes out again without the digest the failed one carried.
    fn fall_back_to_portable_fork(
        &self,
        thread_id: ThreadId,
        turn_id: TurnId,
        failure: String,
        text: String,
    ) {
        let ochre = self.clone();
        tokio::spawn(async move {
            let fell_back = ochre
                .dispatch(Command::NativeForkFailed {
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    failure: failure.clone(),
                })
                .await;
            if fell_back.is_ok() {
                ochre.run_effect(Effect::StartTurn {
                    thread_id,
                    turn_id,
                    text,
                });
                return;
            }
            let _ = ochre.inner.outputs.send((
                thread_id,
                SessionOutput::TurnFinished {
                    turn_id,
                    status: TurnStatus::Failed { message: failure },
                },
            ));
        });
    }

    /// T3's title rule for a side chat: its first message replaces the title it started with,
    /// unless someone renamed it.
    async fn title_side_chat_from(&self, thread_id: &ThreadId, message: &str) {
        let Some((placeholder, project, instructions)) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            t.side_chat
                .as_ref()?
                .title_from_first_message
                .then_some(())?;
            let p = s.projects.get(&t.project_id)?;
            Some((
                title_from_prompt(message),
                (p.name.clone(), s.thread_cwd(thread_id)?),
                self.settings_for(&t.project_id).thread_title_instructions,
            ))
        }) else {
            return;
        };
        if self.rename_thread(thread_id, &placeholder).await.is_err()
            || !self.settings().auto_titles
        {
            return;
        }
        let (ochre, id, message) = (self.clone(), thread_id.clone(), message.to_owned());
        tokio::spawn(async move {
            let (name, root) = project;
            let prompt = crate::textgen::initial_title_prompt(Some(&name), &message, &instructions);
            ochre
                .apply_generated_title(&id, &placeholder, &root, &prompt)
                .await;
        });
    }

    /// T3's steer: the message joins the running turn when the provider can take it there;
    /// otherwise (or with nothing running) it is sent as a follow-up.
    /// A `/goal` message on a thread whose provider runs goals (Claude Code; T3's
    /// `goalDriverFor`), else `None`: elsewhere it is ordinary text. Claude cannot pause or
    /// resume a goal, which T3 refuses up front.
    fn goal_command(
        &self,
        thread_id: &ThreadId,
        text: &str,
    ) -> Result<Option<GoalCommand>, OchreError> {
        let Some(command) = parse_goal_command(text) else {
            return Ok(None);
        };
        let provider = self.read(|s| s.threads.get(thread_id).map(|t| t.provider));
        // Codex runs every goal command through its own `thread/goal/*` requests.
        if provider == Some(ProviderKind::Codex) {
            return Ok(Some(command));
        }
        if provider != Some(ProviderKind::ClaudeCode) {
            return Ok(None);
        }
        if matches!(command, GoalCommand::Pause | GoalCommand::Resume) {
            return Err(CommandError::Invalid(
                "Claude goals cannot be paused or resumed. Send /goal clear to remove the goal."
                    .into(),
            )
            .into());
        }
        Ok(Some(command))
    }

    /// Stops the running turn first when `command` replaces or ends the goal driving it
    /// (T3's `goalCommandStopsActiveRun`).
    async fn stop_for_goal(
        &self,
        thread_id: &ThreadId,
        command: &GoalCommand,
    ) -> Result<(), OchreError> {
        let (running, status) = self.read(|s| {
            (
                s.turns_of(thread_id)
                    .any(|t| t.status == TurnStatus::Running),
                s.threads
                    .get(thread_id)
                    .and_then(|t| t.goal.as_ref())
                    .map(|g| g.status),
            )
        });
        if running && goal_command_stops_active_run(command, status) {
            self.interrupt(thread_id).await?;
        }
        Ok(())
    }

    pub async fn steer(&self, thread_id: &ThreadId, text: &str) -> Result<(), OchreError> {
        // A goal command opens its own turn: it never joins the running one.
        if let Some(command) = self.goal_command(thread_id, text)? {
            self.stop_for_goal(thread_id, &command).await?;
            return self.send(thread_id, text).await.map(|_| ());
        }
        if self.read(|s| !s.threads.contains_key(thread_id)) {
            return Err(CommandError::NotFound(format!("thread {thread_id}")).into());
        }
        // Nothing runs that it could steer: it starts a turn of its own.
        if self.rests(thread_id) {
            return self.send(thread_id, text).await.map(|_| ());
        }
        match self
            .steer_running(thread_id, text, steers::SteerFrom::User)
            .await?
        {
            Some(_) => Ok(()),
            None => self.send(thread_id, text).await.map(|_| ()),
        }
    }

    /// T3's "Send now" on a queued message: into the running turn, or started at once.
    pub async fn send_queued_now(&self, turn_id: &TurnId) -> Result<(), OchreError> {
        let queued = self.read(|s| {
            let turn = s.turns.get(turn_id)?;
            let text = s.items_of(&turn.thread_id).find_map(|i| match &i.kind {
                ItemKind::UserMessage { text } if &i.turn_id == turn_id => Some(text.clone()),
                _ => None,
            })?;
            Some((turn.thread_id.clone(), text))
        });
        if let Some((thread_id, text)) = queued
            && let Some(command) = self.goal_command(&thread_id, &text)?
        {
            self.stop_for_goal(&thread_id, &command).await?;
            return self
                .dispatch(Command::StartQueuedTurn {
                    turn_id: turn_id.clone(),
                })
                .await;
        }
        let (provider, running) = self
            .read(|s| {
                let turn = s.turns.get(turn_id)?;
                let t = s.threads.get(&turn.thread_id)?;
                let running = s
                    .turns_of(&turn.thread_id)
                    .any(|t| t.status == TurnStatus::Running);
                Some((t.provider, running))
            })
            .ok_or_else(|| CommandError::NotFound(format!("turn {turn_id}")))?;
        let turn_id = turn_id.clone();
        self.note_queued_steer(&turn_id);
        if !(running && crate::provider::capabilities(provider).steer) {
            return self.dispatch(Command::StartQueuedTurn { turn_id }).await;
        }
        let item = self.note_promoted(&turn_id);
        let sent = self.dispatch(Command::SteerQueuedTurn { turn_id }).await;
        if sent.is_err()
            && let Some(item) = item
        {
            self.steer_settled(&item);
        }
        sent
    }

    pub async fn cancel_queued(&self, turn_id: &TurnId) -> Result<(), OchreError> {
        self.dispatch(Command::CancelQueuedTurn {
            turn_id: turn_id.clone(),
        })
        .await
    }

    /// T3's "Resume thread": a held queue runs again.
    pub async fn resume_queue(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        self.dispatch(Command::ResumeQueue {
            thread_id: thread_id.clone(),
        })
        .await
    }

    /// The input of the thread's running session.
    pub(crate) fn session_sender(
        &self,
        thread_id: &ThreadId,
    ) -> Option<mpsc::UnboundedSender<SessionInput>> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread_id)
            .filter(|tx| !tx.is_closed())
            .cloned()
    }

    /// Whether the thread's provider session is running (T3's `canDetachThreadProviderSession`).
    pub fn has_live_session(&self, thread_id: &ThreadId) -> bool {
        let thread_id = &self.read(|s| delegation::session_owner(s, thread_id));
        self.session_sender(thread_id).is_some()
    }

    fn stops_asked(&self) -> std::sync::MutexGuard<'_, HashMap<ThreadId, TurnId>> {
        self.inner
            .stops_asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn stop_confirmed(&self, thread_id: &ThreadId, turn_id: &TurnId) {
        let mut asked = self.stops_asked();
        if asked.get(thread_id) == Some(turn_id) {
            asked.remove(thread_id);
        }
    }

    /// The turn the thread's agent was told to stop and still works on, as far as it has said
    /// (T3 calls it unresponsive after ten seconds and offers Force stop).
    pub fn unanswered_stop(&self, thread_id: &ThreadId) -> Option<TurnId> {
        let turn = self.stops_asked().get(thread_id).cloned()?;
        if self.has_live_session(thread_id) {
            return Some(turn);
        }
        self.stops_asked().remove(thread_id);
        None
    }

    /// T3's "Disconnect agent session": stops the thread's running turn and lets go of its
    /// provider session. The thread keeps its history and starts a session again on its next
    /// message.
    pub async fn disconnect_session(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        if self.read(|s| s.open_turn(thread_id).is_some()) {
            self.dispatch(Command::Interrupt {
                thread_id: thread_id.clone(),
            })
            .await?;
        }
        self.stops_asked().remove(thread_id);
        let tx = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(thread_id);
        if let Some(tx) = tx {
            let _ = tx.send(SessionInput::Stop);
        }
        Ok(())
    }

    /// The user's Stop button, wherever it is pressed.
    pub async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        self.stop_with_tasks(thread_id, |thread_id| Command::Interrupt { thread_id })
            .await
            .map(|_| ())
    }

    /// Stops what a thread's agent left running after its turns.
    pub(crate) fn stop_background(&self, thread_id: &ThreadId) {
        if let Some(tx) = self.session_sender(thread_id) {
            let _ = tx.send(SessionInput::StopBackground);
        }
    }

    pub fn pending_requests(&self, thread_id: Option<&ThreadId>) -> Vec<Request> {
        self.read(|s| s.pending_requests(thread_id).cloned().collect())
    }

    pub async fn respond(
        &self,
        request_id: &RequestId,
        decision: RequestDecision,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::RespondRequest {
            request_id: request_id.clone(),
            decision,
        })
        .await
    }

    /// Answers a questions request with files attached to some answers (T3's question-answer
    /// attachments): each file's saved path is appended to its answer, after a blank line.
    pub async fn respond_answer(
        &self,
        request_id: &RequestId,
        mut answers: std::collections::BTreeMap<String, String>,
        files: std::collections::BTreeMap<String, Vec<provider::attachments::AnswerFile>>,
    ) -> Result<(), OchreError> {
        if files.values().map(Vec::len).sum::<usize>() > provider::attachments::MAX_ANSWER_FILES {
            return Err(CommandError::Invalid(
                "You can attach up to 100 files per message or question response.".into(),
            )
            .into());
        }
        provider::attachments::append_answer_files(&mut answers, &files, &self.attachments_dir())
            .map_err(CommandError::Invalid)?;
        self.respond(request_id, RequestDecision::Answer { answers })
            .await
    }

    /// The next message Claude Code predicted for a thread, with the turn that produced it
    /// (T3's `promptSuggestion`). Only the latest turn's is worth offering.
    pub fn prompt_suggestion(&self, thread_id: &ThreadId) -> Option<PromptSuggestion> {
        self.inner
            .prompt_suggestions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(t, _)| t == thread_id)
            .map(|(_, s)| s.clone())
    }

    /// T3's `thread.merge_back`: what a fork or side chat did since it branched goes with the
    /// next prompt of the thread it came from. `point` defaults to the source's latest
    /// completed turn.
    pub async fn merge_back(
        &self,
        source: &ThreadId,
        target: &ThreadId,
        point: Option<ochre_core::merge::SourcePoint>,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::MergeBack {
            source: source.clone(),
            target: target.clone(),
            point,
        })
        .await
    }

    /// The context transfers a thread takes part in (T3's `t3_thread_transfer` status): its own
    /// fork from another thread, merges handed to it, and merges it handed back.
    pub fn thread_transfers(&self, thread_id: &ThreadId) -> Vec<ContextTransfer> {
        self.read(|s| {
            let mut out = Vec::new();
            let Some(t) = s.threads.get(thread_id) else {
                return out;
            };
            let parent = t
                .forked_from
                .clone()
                .or_else(|| t.side_chat.as_ref().map(|c| c.parent_thread_id.clone()));
            if let Some(parent) = parent {
                // The fork's history reached its provider once a turn started.
                let started = s
                    .turns_of(thread_id)
                    .any(|x| !matches!(x.status, TurnStatus::Queued));
                out.push(ContextTransfer {
                    id: format!("fork:{parent}:{thread_id}"),
                    kind: "fork".into(),
                    source_thread_id: parent,
                    target_thread_id: thread_id.clone(),
                    status: if started { "consumed" } else { "pending" }.into(),
                });
            }
            let merge = |m: &ContextMerge, target: &ThreadId| ContextTransfer {
                id: m.id.clone(),
                kind: "merge_back".into(),
                source_thread_id: m.source_thread_id.clone(),
                target_thread_id: target.clone(),
                status: match m.status {
                    MergeStatus::Pending => "pending",
                    MergeStatus::Consumed => "consumed",
                    MergeStatus::Superseded => "superseded",
                }
                .into(),
            };
            out.extend(t.track.merges.iter().map(|m| merge(m, thread_id)));
            for other in s.threads.values().filter(|o| o.id != *thread_id) {
                out.extend(
                    other
                        .track
                        .merges
                        .iter()
                        .filter(|m| m.source_thread_id == *thread_id)
                        .map(|m| merge(m, &other.id)),
                );
            }
            out
        })
    }

    /// The user looked at the thread (T3's `lastVisitedAt`): it is no longer unread.
    pub async fn visit_thread(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        self.dispatch(Command::VisitThread {
            thread_id: thread_id.clone(),
        })
        .await
    }

    /// T3's `thread.mark-unread`.
    pub async fn mark_unread(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        self.dispatch(Command::MarkThreadUnread {
            thread_id: thread_id.clone(),
        })
        .await
    }

    pub async fn rename_thread(&self, thread_id: &ThreadId, title: &str) -> Result<(), OchreError> {
        self.dispatch(Command::RenameThread {
            thread_id: thread_id.clone(),
            title: title.into(),
        })
        .await
    }

    pub async fn set_thread_settings(
        &self,
        thread_id: &ThreadId,
        model: Option<String>,
        model_options: std::collections::BTreeMap<String, String>,
        permission_mode: PermissionMode,
    ) -> Result<(), OchreError> {
        self.hand_over_mode(thread_id, permission_mode).await?;
        let set = self
            .dispatch(Command::SetThreadSettings {
                thread_id: thread_id.clone(),
                model,
                permission_mode,
                model_options,
            })
            .await;
        if set.is_err() {
            // The session may have the mode the thread did not get.
            let sessions = self
                .inner
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = sessions.get(thread_id) {
                self.offer_settings(thread_id, tx);
            }
        }
        set
    }

    /// T3's "Implement": leaves plan mode for `mode` and asks the agent to carry out the plan
    /// its latest turn proposed.
    pub async fn implement_plan(
        &self,
        thread_id: &ThreadId,
        mode: PermissionMode,
    ) -> Result<TurnId, OchreError> {
        let (thread, plan) = self
            .read(|s| {
                let t = s.threads.get(thread_id)?;
                Some((t.clone(), ready_plan(s, t)?))
            })
            .ok_or_else(|| {
                CommandError::Conflict(format!("thread {thread_id} has no plan ready"))
            })?;
        let mode = if mode == PermissionMode::Plan {
            PermissionMode::Supervised
        } else {
            mode
        };
        self.set_thread_settings(thread_id, thread.model, thread.model_options, mode)
            .await?;
        self.send(
            thread_id,
            &format!("{IMPLEMENT_PLAN_PREFIX}{}", plan.trim()),
        )
        .await
    }

    /// Claude Code's slash commands and skills as far as they are known; starts nothing.
    pub fn catalog_known(&self) -> Option<provider::Catalog> {
        self.inner
            .catalog
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Claude Code's slash commands and skills, once known. The first call starts a probe.
    pub fn catalog(&self) -> Option<provider::Catalog> {
        let known = self.catalog_known();
        if known.is_none()
            && !self
                .inner
                .catalog_probing
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let ochre = self.clone();
            self.inner.runtime.spawn(async move {
                let spec = ochre.launch_spec(ProviderKind::ClaudeCode);
                let cwd = ochre.config().home.clone();
                if let Some(catalog) =
                    crate::textgen::probe_catalog(&spec.binary, &spec.env, &cwd).await
                {
                    // A running session's own catalog is fresher: the probe only fills a gap.
                    let mut slot = ochre
                        .inner
                        .catalog
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if slot.is_none() {
                        *slot = Some(catalog);
                        drop(slot);
                        let _ = ochre.inner.updates.send(Update::Catalog);
                    }
                }
            });
        }
        known
    }

    fn catalog_key(kind: ProviderKind, instance: Option<&str>) -> String {
        match (kind, instance) {
            (ProviderKind::Acp, Some(id)) => format!("acp:{id}"),
            _ => format!("{kind:?}"),
        }
    }

    /// What an ACP agent's sessions offer, from a probe `session/new` (the first call starts it;
    /// until it answers there is none). `None` for providers that are not ACP agents.
    pub fn acp_catalog(
        &self,
        kind: ProviderKind,
    ) -> Option<std::sync::Arc<crate::models::AcpCatalog>> {
        self.acp_catalog_for(kind, None)
    }

    /// [`Self::acp_catalog`] for a provider or an added ACP agent.
    pub fn acp_catalog_for(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
    ) -> Option<std::sync::Arc<crate::models::AcpCatalog>> {
        self.acp_catalog_with(kind, instance, true)
    }

    /// [`Self::acp_catalog_for`]; `probe` says whether an unknown catalog starts the probe.
    fn acp_catalog_with(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
        probe: bool,
    ) -> Option<std::sync::Arc<crate::models::AcpCatalog>> {
        // Codex's models come from its app-server, the same way an ACP agent's from a session.
        if !matches!(
            kind,
            ProviderKind::Codex | ProviderKind::Pi | ProviderKind::Muse
        ) {
            provider::acp_profile(kind, PermissionMode::Supervised, &[])?;
        }
        let key = Self::catalog_key(kind, instance);
        let mut known = self
            .inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        // Antigravity unpacks about 1 GB per start: its last catalog is kept on disk until a
        // refresh or a sign-in reads it again.
        if known.is_none()
            && kind == ProviderKind::Antigravity
            && let Some(saved) = std::fs::read(self.antigravity_catalog_path())
                .ok()
                .and_then(|b| serde_json::from_slice::<crate::models::AcpCatalog>(&b).ok())
        {
            let saved = std::sync::Arc::new(saved);
            self.inner
                .acp_catalogs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone(), saved.clone());
            known = Some(saved);
        }
        if known.is_none()
            && probe
            && self
                .inner
                .acp_probing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone())
        {
            let ochre = self.clone();
            let instance = instance.map(str::to_owned);
            self.inner.runtime.spawn(async move {
                let spec = ochre.launch_spec_for(kind, instance.as_deref());
                let cwd = ochre.config().home.clone();
                let mut profile =
                    provider::acp_profile(kind, PermissionMode::Supervised, &spec.env)
                        .unwrap_or_default();
                if spec.auth_method.is_some() {
                    profile.auth_method = spec.auth_method.clone();
                }
                let mut env = spec.env.clone();
                env.extend(provider::acp_env(kind));
                if kind == ProviderKind::Antigravity {
                    ochre.prepare_antigravity();
                }
                let catalog = if spec.error.is_some() {
                    None
                } else if kind == ProviderKind::Codex {
                    provider::codex_wire::probe_models(&spec.binary, &spec.args, &env, &cwd).await
                } else if kind == ProviderKind::Muse {
                    provider::muse_wire::probe_models(&spec.binary, &spec.args, &env, &cwd).await
                } else if kind == ProviderKind::Pi {
                    // Pi's own default comes first (T3's "Pi default").
                    provider::pi_wire::probe(&spec.binary, &spec.args, &env, &cwd)
                        .await
                        .map(|found| {
                            let mut catalog = found.catalog;
                            catalog.models.insert(
                                0,
                                (
                                    provider::pi_wire::INHERIT_MODEL.to_owned(),
                                    "Pi default".to_owned(),
                                ),
                            );
                            // It runs the model Pi has active, with that model's options.
                            if let Some(options) = catalog
                                .current_model
                                .as_ref()
                                .and_then(|active| catalog.per_model.get(active))
                                .cloned()
                            {
                                catalog
                                    .per_model
                                    .insert(provider::pi_wire::INHERIT_MODEL.to_owned(), options);
                            }
                            catalog.current_model =
                                Some(provider::pi_wire::INHERIT_MODEL.to_owned());
                            catalog
                        })
                } else {
                    match crate::textgen::probe_acp_models(
                        &spec.binary,
                        &profile,
                        &spec.args,
                        &env,
                        &cwd,
                    )
                    .await
                    {
                        Ok(c) => {
                            if kind == ProviderKind::Antigravity {
                                ochre.note_antigravity_signed_in();
                                if let Ok(text) = serde_json::to_vec(&c) {
                                    let _ = std::fs::write(ochre.antigravity_catalog_path(), text);
                                }
                            }
                            Some(c)
                        }
                        Err(Some((code, message))) => {
                            if let Some(id) = &instance {
                                ochre.note_probe_auth(id, code, &message);
                            }
                            if kind == ProviderKind::Antigravity
                                && (code == -32000
                                    || message.starts_with("No browser is available here"))
                            {
                                ochre.note_antigravity_signed_out();
                            }
                            None
                        }
                        Err(None) => None,
                    }
                };
                ochre
                    .inner
                    .acp_probing
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if let Some(catalog) = catalog {
                    ochre
                        .inner
                        .acp_catalogs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(key, std::sync::Arc::new(catalog));
                    let _ = ochre.inner.updates.send(Update::Catalog);
                }
            });
        }
        known
    }

    /// The models a provider offers with their options: Claude's from the model manifest, an ACP
    /// agent's probed one (every model with the session's options; the agent's current one is
    /// the default).
    pub fn models(&self, kind: ProviderKind) -> Vec<crate::models::ModelInfo> {
        self.models_for(kind, None)
    }

    /// The models a picker offers: the provider's, less those hidden in Settings, then the
    /// user's own, the favorites first (T3's model preferences).
    pub fn models_for(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
    ) -> Vec<crate::models::ModelInfo> {
        self.models_for_with(kind, instance, true)
    }

    fn models_for_with(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
        probe: bool,
    ) -> Vec<crate::models::ModelInfo> {
        let mut models = self.models_unfiltered_with(kind, instance, probe);
        if instance.is_some() {
            return models;
        }
        let settings = self.settings();
        let Some(prefs) = settings.model_prefs.get(&kind) else {
            return models;
        };
        models.retain(|m| m.default || !prefs.hidden.contains(&m.slug));
        let options = models
            .first()
            .map(|m| m.options.clone())
            .unwrap_or_default();
        for custom in &prefs.custom {
            if !models.iter().any(|m| m.slug == custom.slug) {
                models.push(crate::models::ModelInfo {
                    slug: custom.slug.clone(),
                    name: custom.name.clone(),
                    current: true,
                    options: options.clone(),
                    ..Default::default()
                });
            }
        }
        models.sort_by_key(|m| {
            !settings
                .favorite_models
                .contains(&crate::settings::favorite_model_key(kind, None, &m.slug))
        });
        models
    }

    /// Every model the provider lists, hidden ones too (what Settings > Models shows).
    pub fn models_unfiltered(&self, kind: ProviderKind) -> Vec<crate::models::ModelInfo> {
        self.models_unfiltered_for(kind, None)
    }

    fn models_unfiltered_for(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
    ) -> Vec<crate::models::ModelInfo> {
        self.models_unfiltered_with(kind, instance, true)
    }

    fn models_unfiltered_with(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
        probe: bool,
    ) -> Vec<crate::models::ModelInfo> {
        let Some(catalog) = self.acp_catalog_with(kind, instance, probe) else {
            if kind != ProviderKind::ClaudeCode {
                return vec![];
            }
            let mut models = self.claude_models();
            if let Some(model) = self.claude_env_model() {
                crate::models::set_claude_default(&self.model_manifest(), &mut models, &model);
            }
            return models;
        };
        // An agent that offers no model choice (Copilot) still has its session options.
        let mut models: Vec<crate::models::ModelInfo> = if catalog.models.is_empty() {
            vec![crate::models::ModelInfo {
                slug: String::new(),
                name: "Default".into(),
                current: true,
                default: true,
                options: catalog.options.clone(),
                ..Default::default()
            }]
        } else {
            catalog
                .models
                .iter()
                .map(|(slug, name)| crate::models::ModelInfo {
                    name: crate::models::display_name(kind, slug, name).name,
                    slug: slug.clone(),
                    current: true,
                    default: catalog.current_model.as_deref() == Some(slug.as_str()),
                    options: catalog.options_for(slug),
                    ..Default::default()
                })
                .collect()
        };
        if let Some(known) = self.model_manifest().catalog(kind) {
            crate::models::classify(known, &mut models, provider::now_ms());
        }
        // The user's own model ids follow, always shown.
        if let Some(agent) = instance.and_then(|id| self.acp_agent(id)) {
            for custom in agent.custom_models {
                if !models.iter().any(|m| m.slug == custom) {
                    models.push(crate::models::ModelInfo {
                        name: custom.clone(),
                        slug: custom,
                        current: true,
                        options: catalog.options.clone(),
                        ..Default::default()
                    });
                }
            }
        }
        models
    }

    /// A provider's model display names: Claude's from its catalog, an ACP agent's from its
    /// probe (empty until it answers).
    pub fn model_names(&self, kind: ProviderKind) -> std::sync::Arc<Vec<crate::models::ModelName>> {
        self.model_names_for(kind, None)
    }

    pub fn model_names_for(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
    ) -> std::sync::Arc<Vec<crate::models::ModelName>> {
        self.model_names_with(kind, instance, true)
    }

    fn model_names_with(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
        probe: bool,
    ) -> std::sync::Arc<Vec<crate::models::ModelName>> {
        let Some(catalog) = self.acp_catalog_with(kind, instance, probe) else {
            return std::sync::Arc::new(
                self.model_manifest()
                    .claude()
                    .models
                    .iter()
                    .filter(|_| kind == ProviderKind::ClaudeCode)
                    .map(|m| crate::models::ModelName {
                        slug: m.slug.clone(),
                        name: m.name.clone(),
                        sub_provider: None,
                    })
                    .collect(),
            );
        };
        std::sync::Arc::new(
            catalog
                .models
                .iter()
                .map(|(slug, name)| crate::models::display_name(kind, slug, name))
                .collect(),
        )
    }

    /// Every model list a client shows, read without starting a probe: the built-in providers
    /// and each added ACP agent. A list whose probe has not answered carries `known: false`.
    pub fn model_lists(&self) -> Vec<ochre_wire::models::ModelList> {
        let agents = self.acp_agents();
        let mut keys: Vec<(ProviderKind, Option<String>)> = ProviderKind::ALL
            .iter()
            .filter(|k| **k != ProviderKind::Acp)
            .map(|k| (*k, None))
            .collect();
        keys.extend(
            agents
                .iter()
                .map(|a| (ProviderKind::Acp, Some(a.id.clone()))),
        );
        keys.into_iter()
            .map(|(kind, instance)| {
                let instance_ref = instance.as_deref();
                let unfiltered = self.models_unfiltered_with(kind, instance_ref, false);
                ochre_wire::models::ModelList {
                    kind,
                    models: self.models_for_with(kind, instance_ref, false),
                    update_required: self.update_required(kind, &unfiltered),
                    unfiltered,
                    names: (*self.model_names_with(kind, instance_ref, false)).clone(),
                    known: self.model_list_known(kind, instance_ref),
                    default_from_env: kind == ProviderKind::ClaudeCode
                        && self.claude_env_model().is_some(),
                    instance,
                }
            })
            .collect()
    }

    /// Whether the catalog of this provider is settled: it needs no probe, or its probe answered.
    fn model_list_known(&self, kind: ProviderKind, instance: Option<&str>) -> bool {
        let probes = !matches!(kind, ProviderKind::ClaudeCode)
            && (matches!(
                kind,
                ProviderKind::Codex | ProviderKind::Pi | ProviderKind::Muse
            ) || provider::acp_profile(kind, PermissionMode::Supervised, &[]).is_some());
        !probes || self.acp_catalog_with(kind, instance, false).is_some()
    }

    /// Starts the probe of a provider's models when its catalog is unknown (what painting a
    /// picker did on the engine's own thread).
    pub fn load_models(&self, kind: ProviderKind, instance: Option<&str>) {
        let _ = self.acp_catalog_with(kind, instance, true);
    }

    // ---- Added ACP agents (T3's ACP Registry instances) ----

    fn acp_registry_source(&self) -> crate::acp_registry::Source {
        self.inner
            .acp_registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Reads the ACP Registry from somewhere else (development and tests); `file://` downloads
    /// are allowed from it.
    pub fn use_acp_registry(&self, url: &str) {
        *self
            .inner
            .acp_registry
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = crate::acp_registry::Source::development(url);
    }

    pub fn acp_agents(&self) -> Vec<crate::settings::AcpAgent> {
        self.settings().acp_agents
    }

    pub fn acp_agent(&self, id: &str) -> Option<crate::settings::AcpAgent> {
        self.settings().acp_agents.into_iter().find(|a| a.id == id)
    }

    /// The ACP Registry's agents this machine can run, matching `query`.
    pub async fn acp_registry_search(
        &self,
        query: &str,
    ) -> Result<Vec<crate::acp_registry::SearchResult>, OchreError> {
        let (home, query, source) = (
            self.inner.config.home.clone(),
            query.to_owned(),
            self.acp_registry_source(),
        );
        tokio::task::spawn_blocking(move || crate::acp_registry::search(&home, &source, &query))
            .await
            .map_err(|e| CommandError::Invalid(e.to_string()))?
            .map_err(|e| CommandError::Invalid(e).into())
    }

    /// Installs a registry agent (T3's Add: "Downloading" or "Preparing") and adds it as an
    /// instance named after it; an agent already added is reinstalled at the registry's version.
    pub async fn add_acp_registry_agent(
        &self,
        agent_id: &str,
        label: Option<&str>,
        distribution: crate::acp_registry::DistKind,
    ) -> Result<crate::settings::AcpAgent, OchreError> {
        let home = self.inner.config.home.clone();
        let wanted = agent_id.to_owned();
        let source = self.acp_registry_source();
        let installed = tokio::task::spawn_blocking(move || {
            let agent = crate::acp_registry::fetch(&home, &source)?
                .into_iter()
                .find(|a| a.id == wanted)
                .ok_or_else(|| format!("ACP Registry does not contain agent '{wanted}'."))?;
            crate::acp_registry::install(&home, &source, &agent, distribution).map(|r| (agent, r))
        })
        .await
        .map_err(|e| CommandError::Invalid(e.to_string()))?
        .map_err(CommandError::Invalid)?;
        let (agent, _) = installed;
        let mut settings = self.settings();
        let existing = settings.acp_agents.iter().position(|a| {
            matches!(&a.source, crate::settings::AcpSource::Registry { agent_id: id, .. } if id == agent_id)
        });
        let added = match existing {
            Some(i) => settings.acp_agents[i].clone(),
            None => {
                let id = unique_instance_id(&settings.acp_agents, &agent.id);
                let a = crate::settings::AcpAgent {
                    id,
                    label: label.map(str::to_owned).unwrap_or(agent.name.clone()),
                    enabled: true,
                    source: crate::settings::AcpSource::Registry {
                        agent_id: agent.id.clone(),
                        distribution,
                    },
                    binary: None,
                    args: vec![],
                    env: Default::default(),
                    auth_method: None,
                    custom_models: vec![],
                };
                settings.acp_agents.push(a.clone());
                self.update_settings(settings)?;
                a
            }
        };
        self.forget_acp_catalog(&added.id);
        Ok(added)
    }

    /// Adds an installed ACP executable (T3's "Local ACP command"). It runs without a shell, so
    /// a Windows batch wrapper is refused.
    pub fn add_local_acp_agent(
        &self,
        label: &str,
        command: &str,
        args: Vec<String>,
    ) -> Result<crate::settings::AcpAgent, OchreError> {
        let command = command.trim();
        if command.is_empty() {
            return Err(CommandError::Invalid("Executable is required.".into()).into());
        }
        let lower = command.to_lowercase();
        if lower.ends_with(".cmd") || lower.ends_with(".bat") {
            return Err(CommandError::Invalid("Local ACP commands launch without a shell. For a Windows batch wrapper, configure the underlying executable (for example node.exe) and pass the script path as an argument.".into()).into());
        }
        let mut settings = self.settings();
        let stem = std::path::Path::new(command)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_else(|| "local".into());
        let a = crate::settings::AcpAgent {
            id: unique_instance_id(&settings.acp_agents, &stem),
            label: if label.trim().is_empty() {
                stem.clone()
            } else {
                label.trim().to_owned()
            },
            enabled: true,
            source: crate::settings::AcpSource::Local {
                command: command.into(),
            },
            binary: None,
            args,
            env: Default::default(),
            auth_method: None,
            custom_models: vec![],
        };
        settings.acp_agents.push(a.clone());
        self.update_settings(settings)?;
        Ok(a)
    }

    /// Replaces an added agent's settings (label, switch, override, arguments, environment).
    pub fn update_acp_agent(&self, agent: crate::settings::AcpAgent) -> Result<(), OchreError> {
        let mut settings = self.settings();
        let slot = settings
            .acp_agents
            .iter_mut()
            .find(|a| a.id == agent.id)
            .ok_or_else(|| CommandError::NotFound(format!("ACP agent {}", agent.id)))?;
        *slot = agent.clone();
        self.update_settings(settings)?;
        self.forget_acp_catalog(&agent.id);
        Ok(())
    }

    /// Removes an added agent; its registry install goes too unless another instance uses it.
    /// Sessions running it stop first, so its files are free to delete.
    pub async fn remove_acp_agent(&self, id: &str) -> Result<(), OchreError> {
        let users: Vec<ThreadId> = self.read(|s| {
            s.threads
                .values()
                .filter(|t| t.provider_instance.as_deref() == Some(id))
                .map(|t| t.id.clone())
                .collect()
        });
        for thread_id in users {
            let tx = self
                .inner
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&thread_id);
            if let Some(tx) = tx {
                let _ = tx.send(SessionInput::Stop);
            }
        }
        let mut settings = self.settings();
        let Some(i) = settings.acp_agents.iter().position(|a| a.id == id) else {
            return Err(CommandError::NotFound(format!("ACP agent {id}")).into());
        };
        let removed = settings.acp_agents.remove(i);
        if let crate::settings::AcpSource::Registry { agent_id, .. } = &removed.source
            && !settings.acp_agents.iter().any(|a| {
                matches!(&a.source, crate::settings::AcpSource::Registry { agent_id: other, .. } if other == agent_id)
            })
        {
            let (home, agent_id) = (self.inner.config.home.clone(), agent_id.clone());
            let _ = tokio::task::spawn_blocking(move || {
                crate::acp_registry::uninstall(&home, &agent_id)
            })
            .await;
        }
        self.update_settings(settings)?;
        self.forget_acp_catalog(id);
        Ok(())
    }

    /// Whether an added agent can launch: its install (or command) and version.
    pub fn acp_agent_status(&self, id: &str) -> (bool, Option<String>, Option<String>) {
        let spec = self.launch_spec_for(ProviderKind::Acp, Some(id));
        let version = self.acp_agent(id).and_then(|a| match a.source {
            crate::settings::AcpSource::Registry { agent_id, .. } => {
                crate::acp_registry::receipt(&self.inner.config.home, &agent_id).map(|r| r.version)
            }
            crate::settings::AcpSource::Local { .. } => None,
        });
        (spec.error.is_none(), version, spec.error)
    }

    /// Keeps added registry agents at the registry's version: every 15 minutes (and soon after
    /// opening) the index is read again and a changed agent is reinstalled (T3 installs the
    /// index's version on its next provider refresh).
    fn start_acp_updates(&self) {
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            loop {
                ochre.update_acp_agents().await;
                // Google's current Antigravity release, at most hourly, so setup offers updates.
                if ochre.settings().provider(ProviderKind::Antigravity).enabled {
                    ochre.check_antigravity_release(false).await;
                }
                tokio::time::sleep(Duration::from_secs(15 * 60)).await;
            }
        });
    }

    /// Reinstalls the added registry agents whose registry version changed; answers which.
    pub async fn update_acp_agents(&self) -> Vec<String> {
        let agents: Vec<String> = self
            .acp_agents()
            .into_iter()
            .filter_map(|a| match a.source {
                crate::settings::AcpSource::Registry { agent_id, .. } => Some(agent_id),
                crate::settings::AcpSource::Local { .. } => None,
            })
            .collect();
        if agents.is_empty() {
            return vec![];
        }
        let (home, source) = (self.inner.config.home.clone(), self.acp_registry_source());
        let wanted: Vec<(String, crate::acp_registry::DistKind)> = self
            .acp_agents()
            .into_iter()
            .filter_map(|a| match a.source {
                crate::settings::AcpSource::Registry {
                    agent_id,
                    distribution,
                } => Some((agent_id, distribution)),
                crate::settings::AcpSource::Local { .. } => None,
            })
            .collect();
        let updated = tokio::task::spawn_blocking(move || {
            let Ok(index) = crate::acp_registry::fetch(&home, &source) else {
                return vec![];
            };
            let mut updated = vec![];
            for (id, distribution) in wanted {
                let Some(agent) = index.iter().find(|a| a.id == id) else {
                    continue;
                };
                let current = crate::acp_registry::receipt(&home, &id).map(|r| r.version);
                if current.as_deref() == Some(agent.version.as_str()) {
                    continue;
                }
                match crate::acp_registry::install(&home, &source, agent, distribution) {
                    Ok(_) => updated.push(id),
                    Err(e) => tracing::warn!(agent = %id, error = %e, "ACP agent update failed"),
                }
            }
            updated
        })
        .await
        .unwrap_or_default();
        for agent_id in &updated {
            let ids: Vec<String> = self
                .acp_agents()
                .into_iter()
                .filter(|a| matches!(&a.source, crate::settings::AcpSource::Registry { agent_id: x, .. } if x == agent_id))
                .map(|a| a.id)
                .collect();
            for id in ids {
                self.forget_acp_catalog(&id);
            }
        }
        updated
    }

    fn forget_acp_catalog(&self, id: &str) {
        self.inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&format!("acp:{id}"));
        let _ = self.inner.updates.send(Update::Catalog);
    }

    /// T3's `/clear`: the thread's next message starts a fresh provider session; earlier
    /// messages stay visible. A "New session" divider marks the place.
    pub async fn send_fresh(&self, thread_id: &ThreadId, text: &str) -> Result<TurnId, OchreError> {
        self.dispatch(Command::ResetProviderSession {
            thread_id: thread_id.clone(),
            clear: true,
        })
        .await?;
        self.inner.mcp_app_context.clear_thread(thread_id.as_str());
        let marker = ItemId::new();
        let turn_id = self.send(thread_id, text).await?;
        self.dispatch(Command::RecordItem {
            item: Item {
                id: marker,
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                kind: ItemKind::NewSession,
                created_at: provider::now_ms(),
            },
        })
        .await?;
        Ok(turn_id)
    }

    /// T3's "Resume at reset": continue the thread on its own once its usage limit resets.
    pub async fn set_auto_resume(&self, thread_id: &ThreadId, on: bool) -> Result<(), OchreError> {
        self.dispatch(Command::SetAutoResume {
            thread_id: thread_id.clone(),
            on,
        })
        .await?;
        self.schedule_resume(thread_id);
        Ok(())
    }

    /// T3's `UsageLimitRecoveryWorker` arming: with "Resume after usage limits" the thread
    /// continues at reset, with "Snooze until limits reset" it sleeps until then. Not for an
    /// archived or settled thread, one waiting on a request, or a reset over a day ago.
    async fn arm_limit_recovery(&self, thread_id: &ThreadId) {
        let settings = self.settings();
        let now = provider::now_ms();
        let Some(reset_at) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            let eligible = !t.archived
                && t.shelf.settled_at.is_none()
                && s.pending_requests(Some(thread_id)).next().is_none();
            let reset = t.usage_limit.as_ref()?.reset_at?;
            (eligible && now - reset <= 24 * 60 * 60 * 1000).then_some(reset)
        }) else {
            return;
        };
        if settings.auto_resume_limited {
            let _ = self.set_auto_resume(thread_id, true).await;
        }
        if settings.snooze_limited && reset_at > now {
            let _ = self
                .shelve(thread_id, ShelfAction::Snooze(Some(reset_at)))
                .await;
        }
    }

    /// Sends `/compact` as an idle compaction turn (T3's "Compact and send", or the one before
    /// the cache expires).
    pub async fn send_idle_compaction(
        &self,
        thread_id: &ThreadId,
        kind: ochre_core::IdleCompaction,
    ) -> Result<TurnId, OchreError> {
        self.compact_idle(thread_id, kind, None).await
    }

    async fn compact_idle(
        &self,
        thread_id: &ThreadId,
        kind: ochre_core::IdleCompaction,
        measured_at: Option<Millis>,
    ) -> Result<TurnId, OchreError> {
        let turn_id = TurnId::new();
        self.dispatch(Command::CompactIdle {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            item_id: ItemId::new(),
            kind,
            measured_at,
        })
        .await?;
        Ok(turn_id)
    }

    /// T3's "Before the cache expires": two minutes before an idle Claude thread over 200,000
    /// tokens loses its prompt cache, compact it, unless anything changed or it should rest. A
    /// scheduled task that continues the thread and fires again only after the cache expires
    /// compacts right after its run, while the cache is warm, whatever the mode but Never
    /// (T3 #51064).
    fn schedule_idle_compaction(&self, thread_id: &ThreadId) {
        const LEAD_MS: Millis = 2 * 60_000;
        let now = provider::now_ms();
        let mode = self
            .settings()
            .idle_compaction_for(ProviderKind::ClaudeCode);
        if mode == crate::settings::IdleCompactionMode::Off {
            return;
        }
        let next_scheduled = self.read(|s| {
            let id = s
                .turns_of(thread_id)
                .max_by_key(|t| t.created_at)?
                .scheduled_task_id
                .clone()?;
            let task = self.scheduled_task(&id)?;
            (task.enabled
                && task.thread_id.as_ref() == Some(thread_id)
                && task.thread_mode == crate::scheduled_tasks::ThreadMode::Continue)
                .then_some(task.next_run_at)
                .flatten()
        });
        let Some((expires, at)) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            let c = t.context.as_ref()?;
            let on = t.provider == ProviderKind::ClaudeCode
                && c.used >= ochre_core::queue::IDLE_COMPACTION_TOKENS;
            on.then_some((c.at + c.cache_ttl_ms? as Millis, c.at))
        }) else {
            return;
        };
        // The next scheduled run would miss the cache, so compact while it is warm.
        let compact_now = next_scheduled.is_some_and(|next| next > expires);
        if !compact_now && mode != crate::settings::IdleCompactionMode::BeforeCacheExpires {
            return;
        }
        if now >= expires {
            return;
        }
        let (ochre, thread_id) = (self.clone(), thread_id.clone());
        self.inner.runtime.spawn(async move {
            let wait = if compact_now {
                0
            } else {
                u64::try_from(expires - LEAD_MS - provider::now_ms()).unwrap_or(0)
            };
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            let due = ochre.read(|s| {
                ochre_core::queue::idle_compaction_due(s, &thread_id, at, provider::now_ms())
            });
            // Asked again as it is sent: a Snooze or Settle since then is not undone.
            if due
                && let Err(e) = ochre
                    .compact_idle(
                        &thread_id,
                        ochre_core::IdleCompaction::BeforeCacheExpires,
                        Some(at),
                    )
                    .await
            {
                tracing::warn!(error = %e, "idle compaction skipped");
            }
        });
    }

    fn limit_resumes(&self) -> std::sync::MutexGuard<'_, HashMap<ThreadId, usize>> {
        self.inner
            .limit_resumes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Sleeps until an armed thread's limit resets, then sends T3's continuation text.
    fn schedule_resume(&self, thread_id: &ThreadId) {
        let Some(reset_at) = self.read(|s| {
            let limit = s.threads.get(thread_id)?.usage_limit.as_ref()?;
            limit.auto_resume.then_some(limit.reset_at).flatten()
        }) else {
            return;
        };
        // T3's `MAX_OVERDUE_ARM_MS`: a limit that reset over a day ago is not resumed.
        if provider::now_ms() - reset_at > 24 * 60 * 60 * 1000 {
            return;
        }
        let (ochre, thread_id) = (self.clone(), thread_id.clone());
        self.inner.runtime.spawn(async move {
            let wait = u64::try_from(reset_at - provider::now_ms()).unwrap_or(0);
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            let still_armed = ochre.read(|s| {
                s.threads.get(&thread_id).is_some_and(|t| {
                    !t.archived
                        && t.shelf.settled_at.is_none()
                        && t.usage_limit
                            .as_ref()
                            .is_some_and(|l| l.auto_resume && l.reset_at == Some(reset_at))
                }) && s.activity(&thread_id) == ThreadActivity::Idle
            });
            if still_armed {
                *ochre.limit_resumes().entry(thread_id.clone()).or_default() += 1;
                let _ = ochre.send(&thread_id, RESUME_PROMPT).await;
            }
        });
    }

    /// Puts the thread on a sidebar shelf (T3's pin, settle and snooze); see [`Shelf`].
    pub async fn set_shelf(
        &self,
        thread_id: &ThreadId,
        shelf: ochre_core::Shelf,
    ) -> Result<(), OchreError> {
        let was_settled = self.read(|s| {
            s.threads
                .get(thread_id)
                .is_some_and(|t| t.shelf.settled_at.is_some())
        });
        let settles = shelf.settled_at.is_some();
        self.dispatch(Command::SetThreadShelf {
            thread_id: thread_id.clone(),
            shelf,
        })
        .await?;
        if settles && !was_settled {
            self.on_settled(thread_id);
            self.retry_held_settle_actions();
        }
        Ok(())
    }

    /// T3's pin, settle and snooze actions on a thread's current shelf. A new pin goes on top.
    /// T3's `settleThread` by the thread's own agent: when its turn has ended, settle the thread
    /// unless the turn failed or stopped, or a message is queued behind it (`settlesWhenTurnEnds`).
    pub fn settle_when_turn_ends(&self, thread_id: &ThreadId) {
        let ochre = self.clone();
        let thread_id = thread_id.clone();
        let mut updates = self.subscribe();
        let asked_at = provider::now_ms();
        let _wait = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60 * 60);
            let Some(turn) = ochre.read(|s| s.open_turn(&thread_id).map(|t| t.id.clone())) else {
                return;
            };
            loop {
                let state = ochre.read(|s| {
                    let me = s.turns.get(&turn)?;
                    if me.status.is_open() {
                        return Some(None);
                    }
                    let done = me.status == TurnStatus::Completed;
                    let behind = s
                        .turns_of(&thread_id)
                        .any(|t| t.id != turn && t.status.is_open());
                    // An unsettle since then calls it off, and so does a watch the agent
                    // started since: settling would end it.
                    let t = s.threads.get(&thread_id)?;
                    let taken_back = t.shelf.unsettled_at.is_some_and(|at| at >= asked_at)
                        || t.pull_requests
                            .iter()
                            .filter_map(|l| l.watch.as_ref())
                            .any(|w| w.started_at >= asked_at);
                    Some(Some(done && !behind && !taken_back))
                });
                match state {
                    // The turn is gone, or it ended in a way that leaves the thread active.
                    None | Some(Some(false)) => return,
                    Some(Some(true)) => {
                        let _ = ochre.shelve(&thread_id, ShelfAction::Settle).await;
                        return;
                    }
                    Some(None) => {}
                }
                match tokio::time::timeout_at(deadline, updates.recv()).await {
                    Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                    _ => return,
                }
            }
        });
    }

    pub async fn shelve(
        &self,
        thread_id: &ThreadId,
        action: ShelfAction,
    ) -> Result<ochre_core::Shelf, OchreError> {
        let (current, top) = self.read(|s| {
            let current = s.threads.get(thread_id).map(|t| t.shelf.clone());
            let top = s.threads.values().filter_map(|t| t.shelf.pin).min();
            (current, top)
        });
        let current =
            current.ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        let shelf = match action {
            ShelfAction::Pin => current.pinned(top.map_or(0, |t| t - 1)),
            ShelfAction::Unpin => current.unpinned(),
            ShelfAction::Settle => current.settled(provider::now_ms()),
            ShelfAction::Unsettle => current.unsettled(provider::now_ms()),
            ShelfAction::Snooze(until) => current.snoozed(until, provider::now_ms()),
            ShelfAction::Wake => current.woken(),
        };
        self.set_shelf(thread_id, shelf.clone()).await?;
        if matches!(action, ShelfAction::Settle) {
            self.end_pull_request_watches(thread_id).await?;
        }
        Ok(shelf)
    }

    pub async fn set_archived(
        &self,
        thread_id: &ThreadId,
        archived: bool,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::SetThreadArchived {
            thread_id: thread_id.clone(),
            archived,
        })
        .await
    }

    /// Deletes the thread. Its worktree stays unless the project's cleanup removes worktrees of
    /// deleted threads (T3's `worktreeOnDelete`); see [`Ochre::sole_worktree`].
    pub async fn delete_thread(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        self.delete_with(thread_id, false).await.map(|_| ())
    }

    /// T3's `thread.delete` with `onlyIfUnused`: deletes a thread that has no turns and leaves
    /// any other as it is. Whether it was deleted.
    pub async fn delete_thread_if_unused(&self, thread_id: &ThreadId) -> Result<bool, OchreError> {
        self.delete_with(thread_id, true).await
    }

    async fn delete_with(
        &self,
        thread_id: &ThreadId,
        only_if_unused: bool,
    ) -> Result<bool, OchreError> {
        let existed = self.read(|s| s.threads.contains_key(thread_id));
        let deleted = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            Some(cleanup::DeletedThread {
                worktree: t.worktree.clone()?,
                thread: t.clone(),
            })
        });
        let session = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread_id)
            .cloned();
        self.dispatch(if only_if_unused {
            Command::DeleteThreadIfUnused {
                thread_id: thread_id.clone(),
            }
        } else {
            Command::DeleteThread {
                thread_id: thread_id.clone(),
            }
        })
        .await?;
        if !existed || self.read(|s| s.threads.contains_key(thread_id)) {
            return Ok(false);
        }
        self.inner.preview.close(thread_id, None);
        if let Some(d) = &deleted {
            self.left_worktrees().insert(
                cleanup::worktree_key(&d.worktree.path),
                cleanup::LeftWorktree {
                    folder: d.worktree.task_folder.clone(),
                    session: session.clone(),
                },
            );
        }
        if let Some(d) = deleted
            && self
                .settings()
                .cleanup_for(d.thread.project_id.as_str())
                .on_delete
        {
            let ochre = self.clone();
            tokio::spawn(async move {
                // Windows cannot remove a folder the agent still works in.
                if let Some(tx) = session {
                    let _ = tokio::time::timeout(Duration::from_secs(10), tx.closed()).await;
                }
                ochre
                    .sweep(cleanup::CleanupTrigger::Automatic, vec![d])
                    .await;
            });
        }
        Ok(true)
    }

    /// What changed in the workspace during one turn, or across the whole thread when `turn_id`
    /// is `None`. A turn still running (no after-checkpoint yet) diffs against the working tree.
    /// `ignore_whitespace` hides whitespace-only edits, as T3's diff panel does by default.
    pub async fn diff(
        &self,
        thread_id: &ThreadId,
        turn_id: Option<&TurnId>,
        ignore_whitespace: bool,
    ) -> Result<Vec<ochre_git::FileDiff>, OchreError> {
        self.diff_in(thread_id, turn_id, ignore_whitespace, None)
            .await
    }

    /// [`Self::diff`] for one of the thread's repositories (T3's per-repository turn diffs);
    /// `None`, or the folder the thread works in, is that folder.
    pub async fn diff_in(
        &self,
        thread_id: &ThreadId,
        turn_id: Option<&TurnId>,
        ignore_whitespace: bool,
        repository: Option<&str>,
    ) -> Result<Vec<ochre_git::FileDiff>, OchreError> {
        let repository = self.repository_choice(thread_id, repository)?;
        let (root, from, to) = self.read(|s| {
            let t = s
                .threads
                .get(thread_id)
                .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
            let _ = t;
            let cwd = s.thread_cwd(thread_id).unwrap_or_default();
            let turns: Vec<&Turn> = match turn_id {
                Some(id) => s.turns_of(thread_id).filter(|t| &t.id == id).collect(),
                None => s.turns_of(thread_id).collect(),
            };
            if turn_id.is_some() && turns.is_empty() {
                return Err(CommandError::NotFound(format!(
                    "turn {}",
                    turn_id.map(|t| t.as_str()).unwrap_or("")
                )));
            }
            let at = |t: &&Turn, phase: CheckpointPhase| -> Option<CheckpointRef> {
                match &repository {
                    None => match phase {
                        CheckpointPhase::Before => t.checkpoint_before.clone(),
                        CheckpointPhase::After => t.checkpoint_after.clone(),
                    },
                    Some(folder) => t
                        .folder_checkpoints
                        .iter()
                        .find(|c| ochre_core::same_path(&c.folder, folder))
                        .and_then(|c| match phase {
                            CheckpointPhase::Before => c.before.clone(),
                            CheckpointPhase::After => c.after.clone(),
                        }),
                }
            };
            // The snapshots of a folder the thread has left are read there; the changes across the
            // whole thread are those in the folder it works in now.
            let home = |t: &Turn| {
                t.checkpoint_root
                    .clone()
                    .filter(|root| repository.is_none() && !ochre_core::same_path(root, &cwd))
            };
            let left = turn_id
                .and_then(|_| home(turns.first()?))
                .filter(|left| std::path::Path::new(left).is_dir());
            let turns: Vec<&Turn> = turns
                .into_iter()
                .filter(|t| turn_id.is_some() || home(t).is_none())
                .collect();
            let from = turns.iter().find_map(|t| at(t, CheckpointPhase::Before));
            // A turn that was cut off has no closing checkpoint: its changes end where a later
            // turn in the same folder began (T3 #60931).
            let to = turns.last().and_then(|last| {
                at(last, CheckpointPhase::After).or_else(|| {
                    s.turns_of(thread_id)
                        .skip_while(|t| t.id != last.id)
                        .skip(1)
                        .filter(|t| home(t) == home(last))
                        .find_map(|t| at(&t, CheckpointPhase::Before))
                })
            });
            Ok((repository.clone().or(left).unwrap_or(cwd), from, to))
        })?;
        let Some(from) = from else {
            return Ok(vec![]);
        };
        let result = tokio::task::spawn_blocking(move || {
            let from = crate::checkpoints::to_git(&from);
            let to = to.as_ref().map(crate::checkpoints::to_git);
            ochre_git::diff_with(
                std::path::Path::new(&root),
                &from,
                to.as_ref(),
                ignore_whitespace,
            )
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        result.map_err(|e| CommandError::Invalid(e.to_string()).into())
    }

    /// [`Self::diff`] across the folder the thread works in and its other repositories: each
    /// repository's files are named under the repository (T3 groups a turn's changes by
    /// repository).
    pub async fn diff_all(
        &self,
        thread_id: &ThreadId,
        turn_id: Option<&TurnId>,
        ignore_whitespace: bool,
    ) -> Result<Vec<ochre_git::FileDiff>, OchreError> {
        let mut files = self
            .diff_in(thread_id, turn_id, ignore_whitespace, None)
            .await?;
        let cwd = self.read(|s| s.thread_cwd(thread_id)).unwrap_or_default();
        for repository in self
            .thread_folders(thread_id)
            .folders
            .into_iter()
            .filter(|f| f.is_git_repository && !ochre_core::same_path(&f.path, &cwd))
        {
            // A repository inside the folder keeps its place in it, so a file's name leads there.
            let folder = std::path::Path::new(&repository.path)
                .strip_prefix(&cwd)
                .map_or(repository.name.clone(), |rest| {
                    rest.to_string_lossy().replace('\\', "/")
                });
            let more = self
                .diff_in(
                    thread_id,
                    turn_id,
                    ignore_whitespace,
                    Some(&repository.path),
                )
                .await?;
            files.extend(more.into_iter().map(|mut f| {
                f.path = format!("{folder}/{}", f.path);
                f
            }));
        }
        Ok(files)
    }

    /// The repositories of a thread whose changes can be reviewed one at a time: the folder it
    /// works in when that is a repository, then its other repositories (T3's repository picker).
    pub fn thread_repositories(&self, thread_id: &ThreadId) -> Vec<multi_repo::ThreadFolder> {
        let Some(cwd) = self.read(|s| s.thread_cwd(thread_id)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let others = self.thread_folders(thread_id).folders;
        if ochre_git::is_repo(std::path::Path::new(&cwd))
            && !others.iter().any(|f| ochre_core::same_path(&f.path, &cwd))
        {
            out.push(multi_repo::ThreadFolder {
                name: std::path::Path::new(&cwd)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| cwd.clone()),
                path: cwd.clone(),
                is_git_repository: true,
                repository_path: None,
            });
        }
        out.extend(others.into_iter().filter(|f| f.is_git_repository));
        out
    }

    /// `repository` as one of the thread's other repositories, or `None` for the folder it works
    /// in. Refuses a folder the thread does not reach.
    pub(crate) fn repository_choice(
        &self,
        thread_id: &ThreadId,
        repository: Option<&str>,
    ) -> Result<Option<String>, OchreError> {
        let Some(repository) = repository else {
            return Ok(None);
        };
        let cwd = self.read(|s| s.thread_cwd(thread_id)).unwrap_or_default();
        if ochre_core::same_path(repository, &cwd) {
            return Ok(None);
        }
        multi_repo::named_in(&self.thread_folders(thread_id).folders, repository)
            .map(|f| Some(f.path.clone()))
            .ok_or_else(|| {
                CommandError::Invalid(format!(
                    "\"{repository}\" is not one of this thread's repositories."
                ))
                .into()
            })
    }

    /// T3's git diff sources for the folder a thread works in (its worktree, else the project):
    /// Changes against the base branch, Uncommitted, or one commit.
    pub async fn review_diff(
        &self,
        thread_id: &ThreadId,
        source: ochre_git::ReviewSource,
        ignore_whitespace: bool,
    ) -> Result<ochre_git::ReviewDiff, OchreError> {
        self.review_diff_in(thread_id, source, ignore_whitespace, None)
            .await
    }

    /// [`Self::review_diff`] for one of the thread's repositories.
    pub async fn review_diff_in(
        &self,
        thread_id: &ThreadId,
        source: ochre_git::ReviewSource,
        ignore_whitespace: bool,
        repository: Option<&str>,
    ) -> Result<ochre_git::ReviewDiff, OchreError> {
        let cwd = self.review_cwd_in(thread_id, repository)?;
        tokio::task::spawn_blocking(move || {
            ochre_git::review_diff(&cwd, &source, ignore_whitespace)
                .map_err(|e| CommandError::Invalid(e.to_string()).into())
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
    }

    /// The commits on the thread's branch since it left `base` (or the automatic base branch).
    pub async fn review_commits(
        &self,
        thread_id: &ThreadId,
        base: Option<String>,
    ) -> Result<ochre_git::ReviewCommits, OchreError> {
        self.review_commits_in(thread_id, base, None).await
    }

    /// [`Self::review_commits`] for one of the thread's repositories.
    pub async fn review_commits_in(
        &self,
        thread_id: &ThreadId,
        base: Option<String>,
        repository: Option<&str>,
    ) -> Result<ochre_git::ReviewCommits, OchreError> {
        let cwd = self.review_cwd_in(thread_id, repository)?;
        tokio::task::spawn_blocking(move || {
            ochre_git::review_commits(&cwd, base.as_deref())
                .map_err(|e| CommandError::Invalid(e.to_string()).into())
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
    }

    fn review_cwd_in(
        &self,
        thread_id: &ThreadId,
        repository: Option<&str>,
    ) -> Result<std::path::PathBuf, OchreError> {
        match self.repository_choice(thread_id, repository)? {
            Some(folder) => Ok(folder.into()),
            None => self.review_cwd(thread_id),
        }
    }

    fn review_cwd(&self, thread_id: &ThreadId) -> Result<std::path::PathBuf, OchreError> {
        let cwd = self.read(|s| {
            s.threads
                .get(thread_id)
                .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
            Ok::<_, CommandError>(s.thread_cwd(thread_id).unwrap_or_default())
        })?;
        let cwd = self
            .git_folder(Some(thread_id), None)
            .unwrap_or_else(|| cwd.into());
        // Where Git's files are in place, what follows says itself if Git cannot use them.
        if ochre_git::stamp::stamp(&cwd).is_none() && !ochre_git::is_repo(&cwd) {
            let why = match ochre_git::no_work_tree(&cwd) {
                ochre_git::CheckpointError::NotARepository(_) => {
                    "Turn diffs are unavailable because this project is not a git repository."
                        .to_owned()
                }
                unusable => unusable.to_string(),
            };
            return Err(CommandError::Invalid(why).into());
        }
        Ok(cwd)
    }

    /// One of the thread's terminals (`term-1`, `term-2`, …), opened in the folder the thread
    /// works in. Reuses a live one; a shell that exited is replaced, and a new shell starts
    /// below the terminal's saved history. Output arrives as [`Update::Terminal`].
    pub fn open_terminal(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ochre_terminal::Terminal>, OchreError> {
        self.open_terminal_with(thread_id, terminal_id, cols, rows, HashMap::new())
    }

    fn open_terminal_with(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        cols: u16,
        rows: u16,
        env: HashMap<String, String>,
    ) -> Result<Arc<ochre_terminal::Terminal>, OchreError> {
        let root = self
            .read(|s| s.thread_cwd(thread_id))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        if (!std::path::Path::new(&root).is_dir() || self.task_folder_incomplete(thread_id))
            && let Err(error) = self.restore_worktree(thread_id)
        {
            tracing::warn!(%error, "failed to recreate missing worktree");
        }
        if !std::path::Path::new(&root).is_dir() {
            return Err(CommandError::Invalid(format!(
                "Terminal folder does not exist: {root}. Restore the folder at this path before retrying."
            ))
            .into());
        }
        let updates = self.inner.updates.clone();
        let (id, terminal) = (thread_id.clone(), terminal_id.to_owned());
        self.inner
            .terminals
            .open(
                thread_id,
                terminal_id,
                crate::terminals::NewShell {
                    cwd: root.into(),
                    cols,
                    rows,
                    env,
                    command: None,
                },
                Box::new(move || {
                    let _ = updates.send(Update::Terminal {
                        thread_id: id.clone(),
                        terminal_id: terminal.clone(),
                    });
                }),
            )
            .map_err(|e| std::io::Error::other(e.to_string()).into())
    }

    pub fn terminal(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
    ) -> Option<Arc<ochre_terminal::Terminal>> {
        self.inner.terminals.get(thread_id, terminal_id)
    }

    /// A shell for Welcome's install or sign-in command (T3's `onboarding-agent-setup`
    /// terminals), in the user's home folder and tied to no thread. Output arrives as
    /// [`Update::Terminal`] under [`SETUP_THREAD_ID`].
    pub fn open_setup_terminal(
        &self,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ochre_terminal::Terminal>, OchreError> {
        let updates = self.inner.updates.clone();
        let (id, terminal) = (ThreadId::from(SETUP_THREAD_ID), terminal_id.to_owned());
        let cwd = antigravity::user_home()
            .filter(|p| p.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        self.inner
            .terminals
            .open(
                &ThreadId::from(SETUP_THREAD_ID),
                terminal_id,
                crate::terminals::NewShell {
                    cwd,
                    cols,
                    rows,
                    env: HashMap::new(),
                    command: None,
                },
                Box::new(move || {
                    let _ = updates.send(Update::Terminal {
                        thread_id: id.clone(),
                        terminal_id: terminal.clone(),
                    });
                }),
            )
            .map_err(|e| std::io::Error::other(e.to_string()).into())
    }

    pub fn setup_terminal(&self, terminal_id: &str) -> Option<Arc<ochre_terminal::Terminal>> {
        self.inner
            .terminals
            .get(&ThreadId::from(SETUP_THREAD_ID), terminal_id)
    }

    /// Ends a Welcome setup shell and deletes its history.
    pub fn close_setup_terminal(&self, terminal_id: &str) {
        self.inner
            .terminals
            .close(&ThreadId::from(SETUP_THREAD_ID), terminal_id);
    }

    /// Replaces a project's actions (T3's project scripts).
    pub async fn set_project_scripts(
        &self,
        project_id: &ProjectId,
        scripts: Vec<ProjectScript>,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::SetProjectScripts {
            project_id: project_id.clone(),
            scripts,
        })
        .await
    }

    /// The project's `t3.json`: missing, invalid, or the scripts it offers for import.
    pub fn project_file(
        &self,
        project_id: &ProjectId,
    ) -> Result<crate::project_file::ProjectFile, OchreError> {
        let root = self.read(|s| s.projects.get(project_id).map(|p| p.root.clone()));
        let root = root.ok_or_else(|| CommandError::NotFound(format!("project {project_id}")))?;
        Ok(crate::project_file::read(std::path::Path::new(&root)))
    }

    /// Runs one of the project's actions in the thread's terminal `terminal_id` (opened in the
    /// thread's worktree, else the project root), as T3's `runProjectScript` does: with
    /// `T3CODE_PROJECT_ROOT` and `T3CODE_WORKTREE_PATH` set, typing the command once the shell
    /// is ready, behind a space so it stays out of the shell's history.
    pub fn run_project_script(
        &self,
        thread_id: &ThreadId,
        script_id: &str,
        terminal_id: &str,
    ) -> Result<(), OchreError> {
        let (script, root, worktree) = self.read(|s| {
            let thread = s
                .threads
                .get(thread_id)
                .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
            let project = s
                .projects
                .get(&thread.project_id)
                .ok_or_else(|| CommandError::NotFound(format!("project {}", thread.project_id)))?;
            let script = project
                .scripts
                .iter()
                .find(|x| x.id == script_id)
                .cloned()
                .ok_or_else(|| CommandError::NotFound(format!("action {script_id}")))?;
            Ok::<_, CommandError>((
                script,
                project.root.clone(),
                thread.worktree.as_ref().map(|w| w.path.clone()),
            ))
        })?;
        self.run_command_in_terminal(
            thread_id,
            terminal_id,
            &script.command,
            root,
            worktree,
            script.stop_on_settle,
        )
    }

    /// A chat code block's "Run in terminal": `command` in a terminal of the thread, as an action
    /// of the project would run.
    pub fn run_chat_command(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        command: &str,
    ) -> Result<(), OchreError> {
        let (root, worktree) = self.read(|s| {
            let thread = s
                .threads
                .get(thread_id)
                .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
            let project = s
                .projects
                .get(&thread.project_id)
                .ok_or_else(|| CommandError::NotFound(format!("project {}", thread.project_id)))?;
            Ok::<_, CommandError>((
                project.root.clone(),
                thread.worktree.as_ref().map(|w| w.path.clone()),
            ))
        })?;
        self.run_command_in_terminal(thread_id, terminal_id, command, root, worktree, false)
    }

    /// Types `command` into the thread's terminal `terminal_id`, opening it when it is not
    /// running (a new shell gets the command once it shows a prompt). T3 runs a chat code
    /// block's "Run in terminal" this way, as an action of its own.
    pub fn run_command_in_terminal(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        command: &str,
        root: String,
        worktree: Option<String>,
        stop_on_settle: bool,
    ) -> Result<(), OchreError> {
        let mut env = HashMap::from([("T3CODE_PROJECT_ROOT".to_owned(), root)]);
        if let Some(path) = worktree {
            env.insert("T3CODE_WORKTREE_PATH".to_owned(), path);
        }
        let fresh = self
            .terminal(thread_id, terminal_id)
            .is_none_or(|t| t.exit_status().is_some());
        let terminal = self.open_terminal_with(thread_id, terminal_id, 120, 30, env)?;
        if stop_on_settle {
            self.note_stop_on_settle(thread_id, terminal_id);
        }
        let input = format!(" {command}\r");
        if !fresh {
            terminal
                .write(input.as_bytes())
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            return Ok(());
        }
        // A new shell drops keys typed before its prompt; wait for its first output.
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_secs(10) {
                if terminal.exit_status().is_some() {
                    return;
                }
                if !terminal.snapshot().text().trim().is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = terminal.write(input.as_bytes());
        });
        Ok(())
    }

    /// T3's `nextTerminalId` among the thread's running terminals: the lowest unused `term-N`.
    pub fn next_terminal_id(&self, thread_id: &ThreadId) -> String {
        let live = self.terminal_ids(thread_id);
        (1..)
            .map(|n| format!("term-{n}"))
            .find(|id| !live.contains(id))
            .unwrap_or_default()
    }

    /// The folder a thread works in (its worktree, else the project), or a project's root.
    pub fn workspace_root(
        &self,
        thread_id: Option<&ThreadId>,
        project_id: Option<&ProjectId>,
    ) -> Option<std::path::PathBuf> {
        self.read(|s| match (thread_id, project_id) {
            (Some(t), _) => s.thread_cwd(t),
            (None, Some(p)) => s.projects.get(p).map(|p| p.root.clone()),
            (None, None) => None,
        })
        .map(std::path::PathBuf::from)
    }

    /// The folders Ochre works in: each project's and those it tracks, each thread's worktree and
    /// the repositories laid out beside it. Read from the state alone; nothing touches the disk.
    pub fn known_folders(&self) -> Vec<String> {
        self.read(|s| {
            let projects = s.projects.values().flat_map(|p| {
                std::iter::once(&p.root).chain(p.tracked_folders.iter().map(|f| &f.path))
            });
            let worktrees = s.threads.values().filter_map(|t| t.worktree.as_ref());
            let threads = worktrees.flat_map(|w| {
                let laid_out = w.task_folder.iter().flat_map(|f| {
                    std::iter::once(&f.root).chain(f.repositories.iter().map(|r| &r.worktree_path))
                });
                std::iter::once(&w.path).chain(laid_out)
            });
            projects.chain(threads).cloned().collect()
        })
    }

    /// T3's `projects.searchEntries`: workspace files and folders matching `query`, best first.
    pub fn search_files(
        &self,
        root: &std::path::Path,
        query: &str,
        kind: Option<crate::workspace::EntryKind>,
        limit: usize,
    ) -> crate::workspace::Search {
        self.inner.files.search(root, query, kind, limit)
    }

    /// The folder's whole file index (for the Files tree) and whether it was cut short.
    pub fn workspace_entries(
        &self,
        root: &std::path::Path,
    ) -> (Arc<Vec<crate::workspace::Entry>>, bool) {
        self.inner.files.entries(root)
    }

    /// Builds the folder's file index again on the next search.
    pub fn refresh_files(&self, root: &std::path::Path) {
        self.inner.files.invalidate(root);
    }

    pub(crate) fn running_shells(&self) -> Vec<crate::terminals::RunningShell> {
        self.inner.terminals.running()
    }

    /// The thread's running terminals, by id.
    pub fn terminal_ids(&self, thread_id: &ThreadId) -> Vec<String> {
        self.inner.terminals.ids(thread_id)
    }

    /// Ends one terminal's shell and deletes its history (T3's close).
    pub fn close_terminal(&self, thread_id: &ThreadId, terminal_id: &str) {
        self.inner.terminals.close(thread_id, terminal_id);
    }

    /// Writes the terminals' changed histories now (they are also written every half second).
    pub fn save_terminal_histories(&self) {
        self.inner.terminals.save_changed();
    }

    /// Puts the workspace and the agent's conversation back to how they were right before
    /// `turn_id`, and removes that turn and every later one. Refused before any file changes when
    /// the provider cannot rewind its conversation to that point (docs/internals/03_providers.md).
    /// T3's "Edit from here": rewinds the conversation to before `turn_id`, and with
    /// `restore_files` ("Revert files too") its files as well, which needs the thread's own
    /// worktree; "Revert and keep changes" leaves files as they are.
    /// T3's `isCheckpointRestoreIsolated`: file restore only touches the thread's own
    /// worktree, which no other thread (archived ones included) works in or around.
    pub fn restore_isolated(&self, thread_id: &ThreadId) -> bool {
        self.read(|s| {
            let Some(own) = s
                .threads
                .get(thread_id)
                .and_then(|t| t.worktree.as_ref())
                .map(|w| w.path.clone())
            else {
                return false;
            };
            let key = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_lowercase();
            let mine = key(&own);
            let overlaps = |other: &str| {
                let o = key(other);
                o == mine
                    || o.starts_with(&format!("{mine}/"))
                    || mine.starts_with(&format!("{o}/"))
            };
            !s.threads
                .values()
                .filter(|t| &t.id != thread_id)
                // An idle side chat that only answered questions never touched the folder, and
                // what a subagent of the thread did there is the thread's own.
                .filter(|t| {
                    !((ochre_core::side_chat::only_answered_questions(s, t)
                        || ochre_core::side_chat::is_stopped_subagent_of(s, t, thread_id))
                        && t.worktree.as_ref().is_some_and(|w| key(&w.path) == mine))
                })
                .any(|t| match &t.worktree {
                    Some(w) => overlaps(&w.path),
                    None => s
                        .projects
                        .get(&t.project_id)
                        .is_some_and(|p| overlaps(&p.root)),
                })
        })
    }

    pub async fn rollback(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        restore_files: bool,
    ) -> Result<(), OchreError> {
        self.rollback_report(thread_id, turn_id, restore_files)
            .await
            .map(|_| ())
    }

    /// [`Self::rollback`], saying which repositories kept their current contents because no
    /// snapshot from before the turn exists for them (T3's `rollbackUnrestored`). Plain-folder
    /// files outside repositories are never restored.
    pub async fn rollback_report(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        restore_files: bool,
    ) -> Result<multi_repo::RewindReport, OchreError> {
        let command = Command::RollbackThread {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
        };
        if !restore_files {
            self.read(|s| -> Result<(), CommandError> { decide(s, &command, 0).map(|_| ()) })?;
            self.dispatch(command).await?;
            return Ok(Default::default());
        }
        // A turn from before the thread moved: its files are in a folder others may use by now.
        let elsewhere = self.read(|s| {
            let cwd = s.thread_cwd(thread_id).unwrap_or_default();
            s.turns
                .get(turn_id)
                .and_then(|t| t.checkpoint_root.as_deref())
                .is_some_and(|root| !ochre_core::same_path(root, &cwd))
        });
        if elsewhere || !self.restore_isolated(thread_id) {
            return Err(CommandError::Invalid(SHARED_WORKSPACE_RESTORE.into()).into());
        }
        // Cleanup can have removed the worktree since (T3 #35194).
        let (ochre, id) = (self.clone(), thread_id.clone());
        tokio::task::spawn_blocking(move || ochre.restore_worktree(&id))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?
            .map_err(CommandError::Invalid)?;
        let repositories = self.thread_repositories(thread_id);
        let (restores, unrestored) = self.read(|s| -> Result<_, CommandError> {
            let t = s
                .threads
                .get(thread_id)
                .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
            decide(s, &command, 0)?;
            let turn = s.turns.get(turn_id);
            let cwd = s.thread_cwd(&t.id).unwrap_or_default();
            let mut restores: Vec<(String, CheckpointRef)> = Vec::new();
            let mut unrestored: Vec<String> = Vec::new();
            if let Some(c) = turn.and_then(|t| t.checkpoint_before.clone()) {
                restores.push((cwd.clone(), c));
            }
            for repository in &repositories {
                if ochre_core::same_path(&repository.path, &cwd) {
                    if turn.is_none_or(|t| t.checkpoint_before.is_none()) {
                        unrestored.push(repository.name.clone());
                    }
                    continue;
                }
                match turn.and_then(|t| {
                    t.folder_checkpoints
                        .iter()
                        .find(|c| ochre_core::same_path(&c.folder, &repository.path))
                        .and_then(|c| c.before.clone())
                }) {
                    Some(c) => restores.push((repository.path.clone(), c)),
                    None => unrestored.push(repository.name.clone()),
                }
            }
            if restores.is_empty() {
                return Err(CommandError::Invalid(
                    "this turn has no checkpoint to restore (not a git repository?)".into(),
                ));
            }
            Ok((restores, unrestored))
        })?;
        tokio::task::spawn_blocking(move || {
            for (root, checkpoint) in restores {
                ochre_git::restore(
                    std::path::Path::new(&root),
                    &crate::checkpoints::to_git(&checkpoint),
                )
                .map_err(|e| CommandError::Invalid(format!("restoring files failed: {e}")))?;
            }
            Ok::<_, CommandError>(())
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))??;
        self.dispatch(command).await?;
        Ok(multi_repo::RewindReport { unrestored })
    }

    /// Starts a new thread whose history is a copy of `source` up to and including `up_to`, and
    /// whose agent conversation branches from that point. The workspace is shared.
    pub async fn fork_thread(
        &self,
        source: &ThreadId,
        up_to: &TurnId,
        title: &str,
    ) -> Result<ThreadId, OchreError> {
        let new_thread_id = ThreadId::new();
        self.dispatch(Command::ForkThread {
            source: source.clone(),
            up_to: up_to.clone(),
            new_thread_id: new_thread_id.clone(),
            title: title.into(),
            grouped: self.thread_groups_enabled(),
        })
        .await?;
        Ok(new_thread_id)
    }

    /// T3's side chat: a thread forked beside `parent` to ask questions while it keeps working.
    /// It shares the parent's folder, provider and permission mode (and its model unless `model`
    /// says otherwise), shows none of its history and stays out of lists and search. Where the
    /// provider can rewind, its conversation branches from the parent's latest stable turn;
    /// otherwise the first prompt carries a digest of the parent's activity instead. `message`
    /// is sent at once.
    pub async fn start_side_chat(
        &self,
        parent: &ThreadId,
        message: Option<&str>,
        model: Option<&str>,
    ) -> Result<ThreadId, OchreError> {
        let provider = self
            .read(|s| s.threads.get(parent).map(|t| t.provider))
            .ok_or_else(|| CommandError::NotFound(format!("thread {parent}")))?;
        let side_chat_id = ThreadId::new();
        self.dispatch(Command::StartSideChat {
            source: parent.clone(),
            new_thread_id: side_chat_id.clone(),
            title: ochre_core::side_chat::SIDE_CHAT_TITLE.into(),
            model: model.map(str::to_owned),
            can_fork: provider::capabilities(provider).rollback,
        })
        .await?;
        if let Some(text) = message.filter(|m| !m.trim().is_empty()) {
            self.send(&side_chat_id, text).await?;
        }
        Ok(side_chat_id)
    }

    /// Imports projects and threads from T3 Code's database (default
    /// `~/.t3/userdata/statev2.sqlite`). Reads a copy, never the live file. Safe to repeat:
    /// threads already imported are skipped.
    /// Saves `bytes` as a message attachment named after `name` and returns its file name, for
    /// a `[name](attachment:<file>)` link (T3 keeps attachments outside the workspace too).
    pub fn save_attachment(&self, name: &str, bytes: &[u8]) -> Result<String, OchreError> {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .filter(|e| {
                !e.is_empty() && e.len() <= 10 && e.chars().all(|c| c.is_ascii_alphanumeric())
            })
            .unwrap_or_else(|| "bin".into());
        let file = format!("{}.{ext}", uuid::Uuid::now_v7());
        let dir = self.attachments_dir();
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(&file), bytes)?;
        Ok(file)
    }

    /// Saves a SnapShot as an image attachment with its captured-window data beside it, and
    /// returns the attachment's file name.
    pub fn save_snap_shot(
        &self,
        name: &str,
        png: &[u8],
        source: &crate::snapshot::Source,
    ) -> Result<String, OchreError> {
        let file = self.save_attachment(name, png)?;
        crate::snapshot::write_source(&self.attachments_dir(), &file, source)?;
        Ok(file)
    }

    /// Where message attachments live: `<home>/attachments`.
    pub fn attachments_dir(&self) -> std::path::PathBuf {
        self.config().home.join("attachments")
    }

    /// Where T3 Code keeps its database on this machine.
    fn t3_database_path() -> Option<std::path::PathBuf> {
        crate::paths::user_home().map(|h| {
            std::path::PathBuf::from(h)
                .join(".t3")
                .join("userdata")
                .join("statev2.sqlite")
        })
    }

    /// Whether T3 Code's database exists here, for the Welcome page's import row. Only checks
    /// that the file is there; it is never opened.
    pub fn t3_database_found(&self) -> bool {
        Self::t3_database_path().is_some_and(|p| p.is_file())
    }

    pub async fn import_t3(
        &self,
        state_db: Option<std::path::PathBuf>,
    ) -> Result<ImportSummary, OchreError> {
        let path = match state_db {
            Some(p) => p,
            None => Self::t3_database_path().ok_or_else(|| {
                CommandError::Invalid("no home directory to find T3 Code in".into())
            })?,
        };
        if !path.is_file() {
            return Err(
                CommandError::NotFound(format!("T3 Code database at {}", path.display())).into(),
            );
        }
        let source_attachments = path.with_file_name("attachments");
        let plan = tokio::task::spawn_blocking(move || ochre_import::read_t3(&path))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?
            .map_err(|e| CommandError::Invalid(e.to_string()))?;
        let skipped_in_source: u64 = plan.stats.skipped.values().sum();
        let skipped = |reasons: &[&str]| -> u64 {
            let count = |r: &&str| plan.stats.skipped.get(*r).copied().unwrap_or(0);
            reasons.iter().map(count).sum()
        };
        let inner_threads = skipped(&[
            "thread:subagent-internal",
            "thread:side-chat",
            "thread:workflow-step",
        ]);
        let lost_threads = skipped(&[
            "thread:provider-unsupported",
            "thread:project-skipped",
            "thread:unreadable-payload",
        ]);
        let before = self.read(|s| {
            (
                s.projects.len(),
                s.threads.len(),
                s.turns.len(),
                s.items.len(),
            )
        });
        // Copy (never move) the files imported messages link to; T3 keeps its own.
        let files = ochre_import::linked_attachments(&plan);
        let target = self.attachments_dir();
        tokio::task::spawn_blocking(move || {
            let _ = std::fs::create_dir_all(&target);
            for file in files {
                let (from, to) = (source_attachments.join(&file), target.join(&file));
                if from.is_file() && !to.exists() {
                    let _ = std::fs::copy(from, to);
                }
            }
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.dispatch(Command::ImportHistory {
            projects: plan.projects,
            threads: plan.threads,
            turns: plan.turns,
            items: plan.items,
        })
        .await?;
        let after = self.read(|s| {
            (
                s.projects.len(),
                s.threads.len(),
                s.turns.len(),
                s.items.len(),
            )
        });
        Ok(ImportSummary {
            projects: after.0 - before.0,
            threads: after.1 - before.1,
            turns: after.2 - before.2,
            items: after.3 - before.3,
            skipped_in_source,
            inner_threads,
            lost_threads,
        })
    }

    /// How a provider's CLI is launched: Settings first, then the `OCHRE_*_BIN` overrides,
    /// then the plain name on PATH (with PATHEXT, so npm `.cmd` shims resolve).
    fn launch_spec(&self, kind: ProviderKind) -> LaunchSpec {
        self.launch_spec_for(kind, None)
    }

    /// The launch of a provider, or of an added ACP agent (`instance`): its install's executable,
    /// arguments and environment, the user's additions after them.
    fn launch_spec_for(&self, kind: ProviderKind, instance: Option<&str>) -> LaunchSpec {
        if kind == ProviderKind::Acp {
            let failed = |error: String| LaunchSpec {
                enabled: false,
                binary: PathBuf::new(),
                args: vec![],
                env: vec![],
                error: Some(error),
                auth_method: None,
                env_remove: vec![],
            };
            let Some(agent) = instance.and_then(|id| self.acp_agent(id)) else {
                return failed(format!(
                    "The ACP agent '{}' is not set up on this machine. Add it in Settings → Providers.",
                    instance.unwrap_or_default()
                ));
            };
            let mut env: Vec<(String, String)> = vec![];
            let (binary, mut args) = match &agent.source {
                crate::settings::AcpSource::Local { command } => {
                    let binary = which::which(command).unwrap_or_else(|_| command.clone());
                    if !binary.is_file() {
                        return failed(
                            "Local ACP executable is not available on this environment's PATH."
                                .into(),
                        );
                    }
                    (binary, vec![])
                }
                crate::settings::AcpSource::Registry { agent_id, .. } => {
                    let Some(receipt) =
                        crate::acp_registry::receipt(&self.inner.config.home, agent_id)
                    else {
                        return failed(format!(
                            "ACP Registry agent '{agent_id}' has not been prepared on this environment."
                        ));
                    };
                    env.extend(receipt.env.clone());
                    if let Some(bin) = &receipt.bin_dir {
                        let path = std::env::var_os("PATH").unwrap_or_default();
                        let mut dirs = vec![bin.clone()];
                        dirs.extend(std::env::split_paths(&path));
                        if let Ok(joined) = std::env::join_paths(dirs) {
                            env.push(("PATH".into(), joined.to_string_lossy().into_owned()));
                        }
                    }
                    let binary = match &agent.binary {
                        Some(b) => which::which(b).unwrap_or_else(|_| b.clone()),
                        None => receipt.executable.clone(),
                    };
                    (binary, receipt.args)
                }
            };
            args.extend(agent.args.iter().cloned());
            env.extend(agent.env.clone());
            return LaunchSpec {
                enabled: agent.enabled,
                binary,
                args,
                env,
                error: None,
                auth_method: agent.auth_method.clone(),
                env_remove: vec![],
            };
        }
        let p = self.settings().provider(kind);
        let fallback = match kind {
            ProviderKind::ClaudeCode => self.inner.config.claude_binary.clone(),
            ProviderKind::OpenCode => self.inner.config.opencode_binary.clone(),
            ProviderKind::Codex => bin_override("OCHRE_CODEX_BIN"),
            ProviderKind::Pi => bin_override("OCHRE_PI_BIN"),
            ProviderKind::Muse => bin_override("OCHRE_MUSE_BIN"),
            ProviderKind::Kiro => bin_override("OCHRE_KIRO_BIN"),
            ProviderKind::Grok => bin_override("OCHRE_GROK_BIN"),
            ProviderKind::Fx => bin_override("OCHRE_FX_BIN"),
            ProviderKind::Antigravity => return self.antigravity_launch(),
            ProviderKind::Acp => None,
        };
        let name = provider::binary_name(kind);
        let binary = p.binary.or(fallback).unwrap_or_else(|| name.into());
        let binary = which::which(&binary).unwrap_or(binary);
        let mut env: Vec<(String, String)> = p.env.into_iter().collect();
        env.extend(self.sensitive_env(kind, &p.sensitive_env));
        LaunchSpec {
            enabled: p.enabled,
            binary,
            args: p.args,
            env,
            error: None,
            auth_method: None,
            env_remove: vec![],
        }
    }

    /// A provider's sensitive variables, read from the secret store or a secret provider
    /// (T3's variables kept "separately"); one that cannot be read is left out.
    fn sensitive_env(
        &self,
        kind: ProviderKind,
        vars: &std::collections::BTreeMap<String, crate::settings::SensitiveVar>,
    ) -> Vec<(String, String)> {
        use crate::settings::SensitiveVar;
        let store = self.secrets();
        let providers = self.settings().secret_providers;
        vars.iter()
            .filter_map(|(name, var)| {
                let value = match var {
                    SensitiveVar::Local => store
                        .get(&crate::settings::provider_env_secret(kind, name))
                        .ok()
                        .flatten(),
                    SensitiveVar::Provider {
                        provider,
                        reference,
                    } => {
                        let p = providers.get(provider)?;
                        if !crate::secret_providers::feature_enabled()
                            || p.kind != crate::secret_providers::ONE_PASSWORD
                        {
                            return None;
                        }
                        crate::secret_providers::read_one_password(
                            bin_override("OCHRE_OP_BIN").as_deref(),
                            &p.account,
                            reference,
                        )
                    }
                };
                value.filter(|v| !v.is_empty()).map(|v| (name.clone(), v))
            })
            .collect()
    }

    /// A saved text generator's API key.
    pub fn text_generator_key(&self, id: &str) -> Option<String> {
        self.secrets()
            .get(&crate::text_generators::key_secret(id))
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty())
    }

    /// Saves a text generator, and its key when one was typed.
    pub fn save_text_generator(
        &self,
        generator: crate::text_generators::TextGenerator,
        key: Option<String>,
    ) -> Result<(), OchreError> {
        if let Some(key) = key {
            self.secrets()
                .set(&crate::text_generators::key_secret(&generator.id), &key)?;
        }
        let mut settings = self.settings();
        match settings
            .text_generators
            .iter_mut()
            .find(|g| g.id == generator.id)
        {
            Some(existing) => *existing = generator,
            None => settings.text_generators.push(generator),
        }
        self.update_settings(settings)
    }

    /// Removes a text generator and its key; what used it falls back to the default model.
    pub fn remove_text_generator(&self, id: &str) -> Result<(), OchreError> {
        self.secrets()
            .remove(&crate::text_generators::key_secret(id))?;
        let mut settings = self.settings();
        settings.text_generators.retain(|g| g.id != id);
        if settings
            .text_generation_model
            .as_ref()
            .is_some_and(|c| c.generator.as_deref() == Some(id))
        {
            settings.text_generation_model = None;
        }
        for o in settings.project_overrides.values_mut() {
            if o.text_generation_model
                .as_ref()
                .is_some_and(|c| c.generator.as_deref() == Some(id))
            {
                o.text_generation_model = None;
            }
        }
        self.update_settings(settings)
    }

    /// Antigravity's launch: the resolved runtime with its profile, and the sign-in method's
    /// settings; a runtime that is missing, too old or misconfigured cannot launch.
    fn antigravity_launch(&self) -> LaunchSpec {
        let p = self.settings().provider(ProviderKind::Antigravity);
        let s = self.settings().antigravity;
        let home = &self.inner.config.home;
        let profile = antigravity::profile_dir(home);
        let key = self.antigravity_api_key();
        let custom = p
            .binary
            .clone()
            .or_else(|| bin_override("OCHRE_ANTIGRAVITY_BIN"));
        let (binary, error) = match antigravity::resolve(home, custom.as_deref()) {
            Ok(r) => {
                let gate = r.version.as_deref().and_then(|v| {
                    antigravity::version_gate(
                        v,
                        r.source == antigravity::RuntimeSource::Managed,
                        &r.exe,
                    )
                });
                (r.exe, gate)
            }
            Err(e) => (custom.unwrap_or_else(|| "agy".into()), Some(e)),
        };
        let error = error.or_else(|| {
            antigravity::config_issue(
                &s.auth_method,
                key.as_deref(),
                s.gcp_project.as_deref(),
                s.gcp_location.as_deref(),
            )
        });
        let mut args = antigravity::launch_args(&profile);
        args.extend(p.args);
        LaunchSpec {
            enabled: p.enabled,
            binary,
            args,
            env: antigravity::launch_env(&p.env, &profile, &s.auth_method, key.as_deref()),
            error,
            auth_method: Some(s.auth_method),
            env_remove: antigravity::env_remove(),
        }
    }

    /// Waits, off the async threads, until the login shell said where programs are. Only the
    /// first start on a machine waits; later ones have the last answer.
    pub(crate) async fn programs_known() {
        if !ochre_os::shell_env::is_ready() {
            let wait = || ochre_os::shell_env::wait(Duration::from_secs(30));
            let _ = tokio::task::spawn_blocking(wait).await;
        }
    }

    /// Looks for the providers again whenever the login shell's environment changed.
    pub fn watch_shell_env(&self, mut changes: tokio::sync::watch::Receiver<()>) {
        let ochre = self.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let known: Vec<ProviderKind> = ochre
                    .inner
                    .provider_status
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .keys()
                    .copied()
                    .collect();
                for kind in known {
                    ochre.provider_status(kind, true).await;
                }
                let _ = ochre.inner.updates.send(Update::Catalog);
            }
        });
    }

    /// Whether a provider's CLI is installed and runs, from a passive `--version` check (no
    /// session, no MCP servers, no login flow). Cached until `refresh`.
    pub async fn provider_status(&self, kind: ProviderKind, refresh: bool) -> ProviderStatus {
        if !refresh
            && let Some(s) = self
                .inner
                .provider_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&kind)
        {
            return s.clone();
        }
        Self::programs_known().await;
        self.refresh_models_in_background(kind);
        if refresh {
            self.inner
                .acp_catalogs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&Self::catalog_key(kind, None));
        }
        let spec = self.launch_spec(kind);
        if kind == ProviderKind::Antigravity {
            return self.antigravity_status(spec);
        }
        let mut status = ProviderStatus {
            provider: kind,
            enabled: spec.enabled,
            supported: ProviderKind::SUPPORTED.contains(&kind),
            installed: false,
            version: None,
            binary: spec.binary.display().to_string(),
            message: None,
            needs_sign_in: false,
            checked_at: provider::now_ms(),
        };
        let mut cmd = tokio::process::Command::new(&spec.binary);
        cmd.arg("--version")
            .envs(spec.env.clone())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        cmd.tie();
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        match tokio::time::timeout(Duration::from_secs(10), cmd.output()).await {
            Err(_) => {
                status.installed = true;
                status.message = Some("It is installed but `--version` timed out.".into());
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                status.message = Some(match kind {
                    ProviderKind::Kiro => {
                        "Kiro CLI (`kiro-cli`) is not installed or not on PATH.".into()
                    }
                    ProviderKind::Grok => {
                        "Grok CLI (`grok`) is not installed or not on PATH.".into()
                    }
                    ProviderKind::Fx => "fx is not installed or not on PATH.".into(),
                    ProviderKind::Pi => provider::pi_wire::NOT_INSTALLED.into(),
                    ProviderKind::Muse => provider::muse_wire::NOT_INSTALLED.into(),
                    _ => format!(
                        "`{}` was not found. Install it or set its path.",
                        status.binary
                    ),
                });
            }
            Ok(Err(e)) => status.message = Some(format!("It could not be started: {e}")),
            Ok(Ok(out)) => {
                status.installed = true;
                let text = String::from_utf8_lossy(&out.stdout);
                let version = text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| l.trim().to_owned());
                if out.status.success() {
                    status.version = if kind == ProviderKind::Muse {
                        // T3's `parseMuseVersion`: the release in `1.4.3-R5018.1`.
                        provider::muse_wire::parse_version(&text).or(version)
                    } else {
                        version
                    };
                } else if kind == ProviderKind::Muse {
                    let err = String::from_utf8_lossy(&out.stderr);
                    status.message = Some(provider::muse_wire::version_failure(&err));
                } else {
                    let err = String::from_utf8_lossy(&out.stderr);
                    status.message = Some(format!("`--version` failed: {}", err.trim()));
                }
            }
        }
        if kind == ProviderKind::Pi && status.version.is_some() {
            // T3's Pi status: version and Node.js requirements, the launch arguments' rules, then
            // whether Pi lists a model (it holds credentials).
            let node = provider::pi_wire::node_version(&spec.env).await;
            let version = status
                .version
                .as_deref()
                .and_then(provider::pi_wire::parse_version);
            if let Some(problem) = provider::pi_wire::problem(version, node, &spec.args) {
                status.message = Some(problem);
            } else if let Some(message) =
                provider::pi_wire::sign_in_check(&spec.binary, &spec.args, &spec.env).await
            {
                status.needs_sign_in = true;
                status.message = Some(message);
            }
        } else if kind == ProviderKind::Muse && status.version.is_some() {
            // T3's Muse status: a model catalog from a read-only host says it works. Muse has no
            // sign-in signal, and serves cached models while signed out: failures show up on the
            // first turn.
            let cwd = self.config().home.clone();
            let args = spec.args.clone();
            let env: Vec<(String, String)> = spec.env.clone();
            match provider::muse_wire::probe(&spec.binary, &args, &env, &cwd).await {
                provider::muse_wire::Probe::Models(catalog) => {
                    self.inner
                        .acp_catalogs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(Self::catalog_key(kind, None), std::sync::Arc::new(catalog));
                    let _ = self.inner.updates.send(Update::Catalog);
                }
                provider::muse_wire::Probe::Empty => {
                    status.needs_sign_in = true;
                    status.message = Some(
                        "Muse Code returned no models. Run `muse login` on this machine and refresh its status.".into(),
                    );
                }
                provider::muse_wire::Probe::Failed => {
                    status.message = Some(
                        "Muse Code SDK could not read the model catalog. Check your Muse installation and run `muse login` on this machine.".into(),
                    );
                }
            }
        } else if status.version.is_some()
            && let Some(message) = provider::sign_in_check(kind, &spec.binary, &spec.env).await
        {
            status.needs_sign_in = true;
            status.message = Some(message);
        }
        if !status.enabled {
            status
                .message
                .get_or_insert_with(|| "Turned off in Settings.".into());
        }
        let offered = |ochre: &Self| {
            (
                ochre.model_manifest_version(kind),
                ochre.claude_models().len(),
            )
        };
        let before = offered(self);
        self.inner
            .provider_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(kind, status.clone());
        // Another version of the CLI has other models.
        if before != offered(self) {
            let _ = self.inner.updates.send(Update::Catalog);
        }
        status
    }

    /// The Claude Code install to check or update: where it is, how it was installed, the version
    /// it reports and where the latest version is read (T3's provider update checks).
    fn provider_install(
        &self,
        kind: ProviderKind,
    ) -> (std::path::PathBuf, crate::provider_updates::Install, String) {
        use crate::provider_updates as updates;
        let spec = self.launch_spec(kind);
        let hook = |name: &str| {
            spec.env
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        let binary = which::which(&spec.binary).unwrap_or(spec.binary.clone());
        if kind == ProviderKind::Codex {
            let install = updates::detect(&binary, updates::codex_install_of);
            let url = hook("OCHRE_CODEX_LATEST_URL").unwrap_or_else(|| {
                updates::lookup_for(install, &binary, updates::codex_latest_url(install))
            });
            return (binary, install, url);
        }
        // The provider's environment can name the install and the version source, for installs
        // T3 would find by other means and for tests.
        let install = match hook("OCHRE_CLAUDE_INSTALL").as_deref() {
            Some("native") => updates::Install::Native,
            Some("npm") => updates::Install::Npm,
            Some("bun") => updates::Install::Bun,
            Some("pnpm") => updates::Install::Pnpm,
            Some("yarn") => updates::Install::Yarn,
            Some("mise") => updates::Install::Mise,
            _ => updates::detect(&binary, updates::install_of),
        };
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                crate::paths::user_home().map(|h| std::path::PathBuf::from(h).join(".claude"))
            });
        let settings =
            config_dir.and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok());
        let url = hook("OCHRE_CLAUDE_LATEST_URL").unwrap_or_else(|| {
            let url = updates::latest_url(install, updates::channel_of(settings.as_deref()));
            updates::lookup_for(install, &binary, url)
        });
        (binary, install, url)
    }

    /// Whether a newer Claude Code is out (T3's provider update checks). `Ok(None)` when the check
    /// or the provider is off, Claude Code is not installed, or it is current. An error is a lookup that failed
    /// just now (a recent failure is kept a minute and answers `Ok(None)`); `force` looks again.
    pub async fn provider_update(
        &self,
        kind: ProviderKind,
        force: bool,
    ) -> Result<Option<crate::provider_updates::Update>, String> {
        use crate::provider_updates as updates;
        // A check can ask the vendor or run its CLI, which one that is turned off must not do.
        if !self.settings().provider(kind).enabled {
            return Ok(None);
        }
        if kind == ProviderKind::Muse {
            return self.muse_update(force).await;
        }
        if !matches!(kind, ProviderKind::ClaudeCode | ProviderKind::Codex)
            || !self.settings().provider_update_checks
        {
            return Ok(None);
        }
        let status = self.provider_status(kind, false).await;
        let Some(current) = status.version.as_deref().and_then(updates::parse_current) else {
            return Ok(None);
        };
        let (binary, install, url) = self.provider_install(kind);
        let now = provider::now_ms() as u64;
        if force {
            self.inner
                .latest_versions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        let cached = self
            .inner
            .latest_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&url, now);
        let latest = match cached {
            Some(latest) => latest,
            None => {
                let lookup_url = url.clone();
                let codex = kind == ProviderKind::Codex;
                let looked = tokio::task::spawn_blocking(move || {
                    updates::fetch(&lookup_url).map(|body| {
                        if codex {
                            updates::parse_codex_latest(install, &body)
                        } else {
                            updates::parse_latest(install, &body)
                        }
                    })
                })
                .await
                .map_err(|e| e.to_string())?;
                let latest = looked.clone().unwrap_or(None);
                self.inner
                    .latest_versions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .put(&url, now, latest.clone());
                looked?
            }
        };
        let (program, args) = command_off_thread(kind, install, &binary).await;
        Ok(latest
            .filter(|latest| updates::is_newer(&current, latest))
            .map(|latest| updates::Update {
                current,
                latest,
                command: updates::command_line(&program, &args),
            }))
    }

    /// Whether a provider CLI may be in use: a turn running or queued, including one waiting on
    /// a person. Unlike keep-awake, a pull request watch does not count (T3's
    /// `hasProviderWork`). Other Ochre homes on this machine are not asked (T3 shares a lease
    /// directory between its servers).
    fn provider_work(&self) -> bool {
        self.read(|s| {
            s.turns.values().any(|t| t.status.is_open())
                || s.requests.values().any(|r| r.decision.is_none())
        })
    }

    /// T3's automatic CLI updates: every 30 minutes, the first after 5 so start-up's provider
    /// probes are done.
    pub(crate) fn start_provider_auto_update(&self) {
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_secs(5 * 60)).await;
            loop {
                ochre
                    .provider_auto_update_sweep(provider::now_ms() as u64)
                    .await;
                tokio::time::sleep(Duration::from_secs(30 * 60)).await;
            }
        });
    }

    /// One pass of the automatic updates (T3's `ProviderAutoUpdate.sweep`): with the setting and
    /// the update checks on and no agent working, a provider whose latest release has been the
    /// latest for a day is updated. A failed install is tried once more, a day later.
    #[doc(hidden)]
    pub async fn provider_auto_update_sweep(&self, now: u64) {
        let eligible = || {
            let settings = self.settings();
            settings.auto_update_providers
                && settings.provider_update_checks
                && !self.provider_work()
        };
        if !eligible() {
            return;
        }
        for kind in [
            ProviderKind::ClaudeCode,
            ProviderKind::Codex,
            ProviderKind::Muse,
        ] {
            let Ok(Some(update)) = self.provider_update(kind, false).await else {
                continue;
            };
            // An install Ochre cannot update itself is left alone, as T3 leaves a pinned or
            // manually installed CLI.
            if update.command.is_empty() {
                continue;
            }
            let home = &self.inner.config.home;
            let mut seen = crate::provider_updates::load_seen(home);
            if seen.get(&kind).is_none_or(|r| r.version != update.latest) {
                // Whenever the latest release changes, or comes back, its day starts again.
                seen.insert(
                    kind,
                    crate::provider_updates::SeenRelease {
                        version: update.latest.clone(),
                        install_at: now + crate::provider_updates::DAY_MS,
                        attempts: 0,
                    },
                );
                crate::provider_updates::save_seen(home, &seen);
            }
            let go = seen
                .get(&kind)
                .is_some_and(|r| now >= r.install_at && r.attempts < 2);
            if !go {
                continue;
            }
            if !eligible() {
                return;
            }
            let result = self.update_provider(kind).await;
            match &result {
                Ok(()) => {
                    tracing::info!(provider = ?kind, version = %update.latest, "updated a provider CLI")
                }
                Err(e) => {
                    tracing::warn!(provider = ?kind, error = %e, "automatic provider update failed")
                }
            }
            if let Some(r) = seen.get_mut(&kind) {
                r.attempts += 1;
                r.install_at = now + crate::provider_updates::DAY_MS;
                crate::provider_updates::save_seen(home, &seen);
            }
        }
    }

    /// Runs the install's update command and checks that the version moved (T3's "Update now").
    pub async fn update_provider(&self, kind: ProviderKind) -> Result<(), String> {
        use crate::provider_updates as updates;
        if kind == ProviderKind::Muse {
            return self.update_muse().await;
        }
        if !matches!(kind, ProviderKind::ClaudeCode | ProviderKind::Codex) {
            return Err("Only Claude Code, Codex and Muse Code can be updated from here.".into());
        }
        let before = self.provider_status(kind, false).await.version;
        let (binary, install, _) = self.provider_install(kind);
        let (program, args) = command_off_thread(kind, install, &binary).await;
        match install {
            updates::Install::NpmAsRoot => {
                return Err(format!(
                    "This install belongs to the administrator. Run `{}` in a terminal.",
                    updates::command_line(&program, &args)
                ));
            }
            updates::Install::Manual => {
                return Err(format!(
                    "Ochre did not install {} and cannot tell what did. Update it the way it was installed.",
                    binary.display()
                ));
            }
            _ => {}
        }
        let program = which::which(&program).unwrap_or_else(|_| program.into());
        let mut cmd = tokio::process::Command::new(&program);
        if kind == ProviderKind::Codex
            && let Some(home) = updates::codex_standalone_home(&binary)
        {
            cmd.env("CODEX_HOME", home);
        }
        cmd.args(&args)
            .envs(self.launch_spec(kind).env)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        cmd.tie();
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = tokio::time::timeout(Duration::from_secs(10 * 60), cmd.output())
            .await
            .map_err(|_| "The update did not finish in 10 minutes.".to_owned())?
            .map_err(|e| format!("`{}` could not be started: {e}", program.display()))?;
        if !out.status.success() {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            );
            let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = tail[tail.len().saturating_sub(3)..].join(" ");
            return Err(if tail.is_empty() {
                format!(
                    "`{}` failed.",
                    updates::command_line(&program.display().to_string(), &args)
                )
            } else {
                tail
            });
        }
        self.inner
            .latest_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // A new model usually ships with the CLI release that has it.
        self.refresh_models_soon(crate::model_manifest::Refresh::Now);
        let after = self.provider_status(kind, true).await.version;
        if after == before {
            return Err("Provider update did not finish.".into());
        }
        Ok(())
    }

    /// How T3 updates Muse Code (`maintenance.ts`): never on Windows, where Muse is updated by
    /// hand; a mise install with `mise upgrade muse`; Meta's own launcher by running it with
    /// its synchronous-refresh environment. Anything else cannot update itself.
    fn muse_update_plan(&self) -> (std::path::PathBuf, Option<MuseUpdateCommand>) {
        use crate::provider_updates as updates;
        let spec = self.launch_spec(ProviderKind::Muse);
        let binary = which::which(&spec.binary).unwrap_or(spec.binary.clone());
        if cfg!(windows) {
            return (binary, None);
        }
        let real = std::fs::canonicalize(&binary).unwrap_or_else(|_| binary.clone());
        if updates::package_install_of(&real) == updates::Install::Mise
            && real.to_string_lossy().to_lowercase().contains("mise")
        {
            return (
                binary,
                Some((
                    "mise".into(),
                    vec!["upgrade".into(), "muse".into()],
                    Vec::new(),
                )),
            );
        }
        if provider::muse_wire::is_launcher(&real) {
            let channel = spec
                .env
                .iter()
                .find(|(k, _)| k == "MUSE_CHANNEL")
                .map(|(_, v)| v.clone())
                .or_else(|| std::env::var("MUSE_CHANNEL").ok());
            let env = provider::muse_wire::update_env(channel.as_deref());
            return (
                binary.clone(),
                Some((binary.display().to_string(), vec!["--version".into()], env)),
            );
        }
        (binary, None)
    }

    /// Whether a newer Muse Code is out: Meta's release channel (`MUSE_CHANNEL`, default stable),
    /// as T3's `latestMuseVersion` reads it. The command is empty when Muse must be updated by
    /// hand.
    async fn muse_update(
        &self,
        force: bool,
    ) -> Result<Option<crate::provider_updates::Update>, String> {
        use crate::provider_updates as updates;
        if !self.settings().provider_update_checks {
            return Ok(None);
        }
        let status = self.provider_status(ProviderKind::Muse, false).await;
        let Some(current) = status.version.clone().filter(|_| status.installed) else {
            return Ok(None);
        };
        let spec = self.launch_spec(ProviderKind::Muse);
        let url = spec
            .env
            .iter()
            .find(|(k, _)| k == "OCHRE_MUSE_LATEST_URL")
            .map(|(_, v)| v.clone())
            .or_else(|| provider::muse_wire::channel_url(&spec.env));
        let Some(url) = url else {
            return Ok(None);
        };
        let now = provider::now_ms() as u64;
        if force {
            self.inner
                .latest_versions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        let cached = self
            .inner
            .latest_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&url, now);
        let latest = match cached {
            Some(latest) => latest,
            None => {
                let lookup = url.clone();
                let looked = tokio::task::spawn_blocking(move || {
                    updates::fetch(&lookup).map(|body| provider::muse_wire::parse_channel(&body))
                })
                .await
                .map_err(|e| e.to_string())?;
                let latest = looked.clone().unwrap_or(None);
                self.inner
                    .latest_versions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .put(&url, now, latest.clone());
                looked?
            }
        };
        let (_, plan) = self.muse_update_plan();
        Ok(latest
            .filter(|latest| provider::muse_wire::is_newer(&current, latest))
            .map(|latest| updates::Update {
                current,
                latest,
                command: plan
                    .map(|(program, args, env)| {
                        let prefix: String = env.iter().map(|(k, v)| format!("{k}={v} ")).collect();
                        format!("{prefix}{}", updates::command_line(&program, &args))
                    })
                    .unwrap_or_default(),
            }))
    }

    async fn update_muse(&self) -> Result<(), String> {
        use crate::provider_updates as updates;
        let before = self
            .provider_status(ProviderKind::Muse, false)
            .await
            .version;
        let (_, plan) = self.muse_update_plan();
        let Some((program, args, update_env)) = plan else {
            return Err(
                "Update Muse Code on this machine by hand; Ochre cannot update this install."
                    .into(),
            );
        };
        let program = which::which(&program).unwrap_or_else(|_| program.into());
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(&args)
            .envs(self.launch_spec(ProviderKind::Muse).env)
            .envs(update_env)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        cmd.tie();
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = tokio::time::timeout(Duration::from_secs(10 * 60), cmd.output())
            .await
            .map_err(|_| "The update did not finish in 10 minutes.".to_owned())?
            .map_err(|e| format!("`{}` could not be started: {e}", program.display()))?;
        if !out.status.success() {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            );
            let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = tail[tail.len().saturating_sub(3)..].join(" ");
            return Err(if tail.is_empty() {
                format!(
                    "`{}` failed.",
                    updates::command_line(&program.display().to_string(), &args)
                )
            } else {
                tail
            });
        }
        self.inner
            .latest_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let after = self.provider_status(ProviderKind::Muse, true).await.version;
        if after == before {
            return Err("Provider update did not finish.".into());
        }
        Ok(())
    }

    /// Antigravity's health without running it (each start unpacks about 1 GB): the runtime
    /// is found and its settings can launch; it is signed in once a sign-in or session proved it.
    fn antigravity_status(&self, spec: LaunchSpec) -> ProviderStatus {
        let s = self.settings().antigravity;
        let resolved = antigravity::resolve(
            &self.inner.config.home,
            self.settings()
                .provider(ProviderKind::Antigravity)
                .binary
                .or_else(|| bin_override("OCHRE_ANTIGRAVITY_BIN"))
                .as_deref(),
        );
        let mut status = ProviderStatus {
            provider: ProviderKind::Antigravity,
            enabled: spec.enabled,
            supported: true,
            installed: resolved.is_ok(),
            version: resolved.as_ref().ok().and_then(|r| r.version.clone()),
            binary: spec.binary.display().to_string(),
            message: None,
            needs_sign_in: false,
            checked_at: provider::now_ms(),
        };
        let signed_in =
            self.auth_confirmed(&crate::acp_auth::Target::Builtin(ProviderKind::Antigravity));
        status.message = match (&resolved, spec.error) {
            (Err(_), _) => Some(
                "Antigravity ACP runtime is not installed or its executable could not be found."
                    .into(),
            ),
            (Ok(_), Some(e)) => Some(e),
            (Ok(_), None) if !signed_in => {
                status.needs_sign_in = true;
                Some(if antigravity::browser_method(&s.auth_method) {
                    "Sign in with Google to use Antigravity.".into()
                } else {
                    format!(
                        "Connect with {} to use Antigravity and load models.",
                        antigravity::auth_label(&s.auth_method)
                    )
                })
            }
            (Ok(_), None) => None,
        };
        if !status.enabled {
            status.message = Some("Antigravity is disabled in Ochre settings.".into());
        }
        self.inner
            .provider_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ProviderKind::Antigravity, status.clone());
        status
    }

    /// Every program "Open in" can list (the installed ones are found at most once a minute),
    /// those switched off too. Reads files: call it off the async runtime.
    pub fn editors(&self) -> ochre_wire::editors::Available {
        ochre_wire::editors::Available {
            editors: ochre_os::programs::list(
                &crate::editors::available_blocking(),
                &self.settings().open_in,
                &ochre_os::file_manager::registered(),
            ),
            may_change: true,
        }
    }

    /// The icon of a program [`Self::editors`] lists with one of its own, as a PNG.
    pub fn program_icon(&self, id: &str) -> Option<Vec<u8>> {
        ochre_os::programs::icon(
            id,
            &self.settings().open_in,
            &ochre_os::file_manager::registered(),
        )
    }

    /// Opens `request` in `editor` (the preferred one when `None`) and remembers the pick, as
    /// T3's Open in picker does. Returns the editor used.
    pub fn open_in_editor(
        &self,
        editor: Option<&str>,
        request: &crate::editors::OpenRequest,
    ) -> Result<String, OchreError> {
        let current = self.settings();
        let id = match editor {
            Some(id) => id.to_owned(),
            None => self
                .editors()
                .preferred(&current.open_in, current.last_editor.as_deref())
                .map(|e| e.id.clone())
                .ok_or_else(|| CommandError::Invalid("no installed editors found".into()))?,
        };
        crate::editors::open(&id, request, &current.open_in.programs)
            .map_err(|e| CommandError::Invalid(e.to_string()))?;
        if self.settings().last_editor.as_deref() != Some(id.as_str()) {
            let mut settings = self.settings();
            settings.last_editor = Some(id.clone());
            self.update_settings(settings)?;
        }
        Ok(id)
    }

    /// Opens a thread's folder, or a file inside it (`path`, relative or absolute), in an editor.
    /// A path outside the folder is refused: agents reach this through MCP.
    pub fn open_thread_in_editor(
        &self,
        thread_id: &ThreadId,
        path: Option<&str>,
        editor: Option<&str>,
        position: Option<crate::editors::Position>,
        reveal: bool,
    ) -> Result<(String, String), OchreError> {
        let folder = self
            .read(|s| s.thread_cwd(thread_id))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        let root = std::path::PathBuf::from(&folder);
        let target = match path.map(str::trim).filter(|p| !p.is_empty()) {
            None => root.clone(),
            Some(p) => {
                let joined = root.join(p);
                let mut clean = std::path::PathBuf::new();
                for part in joined.components() {
                    match part {
                        std::path::Component::ParentDir => {
                            clean.pop();
                        }
                        std::path::Component::CurDir => {}
                        other => clean.push(other),
                    }
                }
                if !clean.starts_with(&root) {
                    return Err(CommandError::Invalid(format!(
                        "{p} is outside the thread's folder"
                    ))
                    .into());
                }
                clean
            }
        };
        let target = target.to_string_lossy().into_owned();
        let request = crate::editors::OpenRequest {
            target: target.clone(),
            // A path given here is exact; only a position may follow it.
            position: Some(position.unwrap_or_default()),
            project_root: Some(folder),
            reveal,
        };
        let used = self.open_in_editor(editor, &request)?;
        Ok((used, target))
    }

    /// The settings as one project sees them, its overrides applied.
    pub fn settings_for(&self, project_id: &ProjectId) -> crate::settings::Settings {
        self.settings().for_project(project_id.as_str())
    }

    /// The GitHub repository a project's primary remote points at, remembered after the first
    /// read.
    pub fn project_repository(
        &self,
        project: &ProjectId,
    ) -> Option<crate::prompt_link::Repository> {
        let root = self
            .git_folder(None, Some(project))?
            .to_string_lossy()
            .into_owned();
        if let Some(known) = self
            .inner
            .project_repositories
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&root)
        {
            return known.clone();
        }
        let path = std::path::Path::new(&root);
        let found = ochre_git::vcs::primary_remote(path)
            .ok()
            .flatten()
            .and_then(|remote| ochre_git::vcs::github_repo(path, &remote).ok().flatten())
            .filter(|(host, _)| host.eq_ignore_ascii_case("github.com"))
            .and_then(|(_, repo)| crate::prompt_link::parse_repository(&repo));
        self.inner
            .project_repositories
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(root, found.clone());
        found
    }

    /// The project whose primary remote is this GitHub repository (T3's prompt-link repo match);
    /// the one added most recently when several are.
    pub fn project_for_repository(
        &self,
        repository: &crate::prompt_link::Repository,
    ) -> Option<ProjectId> {
        let mut projects = self.list_projects();
        projects.sort_by_key(|p| std::cmp::Reverse(p.created_at));
        projects.into_iter().find_map(|project| {
            let found = self.project_repository(&project.id)?;
            (found.owner.eq_ignore_ascii_case(&repository.owner)
                && found.name.eq_ignore_ascii_case(&repository.name))
            .then_some(project.id)
        })
    }

    /// The project a folder belongs to: its root, a thread's worktree of it, or a repository
    /// inside either.
    pub fn project_of_folder(&self, cwd: &std::path::Path) -> Option<ProjectId> {
        let same = |p: &str| ochre_git::same_folder(std::path::Path::new(p), cwd);
        self.read(|s| {
            s.projects
                .values()
                .find(|p| same(&p.root))
                .map(|p| p.id.clone())
                .or_else(|| {
                    s.threads
                        .values()
                        .find(|t| t.worktree.as_ref().is_some_and(|w| same(&w.path)))
                        .map(|t| t.project_id.clone())
                })
                .or_else(|| {
                    let around =
                        |p: &str| crate::workspace_folders::is_within(cwd, std::path::Path::new(p));
                    let projects = s
                        .projects
                        .values()
                        .filter(|p| around(&p.root))
                        .map(|p| (p.root.len(), &p.id));
                    let worktrees = s.threads.values().filter_map(|t| {
                        let w = t.worktree.as_ref().filter(|w| around(&w.path))?;
                        Some((w.path.len(), &t.project_id))
                    });
                    projects
                        .chain(worktrees)
                        .max_by_key(|(depth, _)| *depth)
                        .map(|(_, id)| id.clone())
                })
        })
    }

    /// T3's milestone hub, which outside clients read as MCP events.
    pub fn milestones(&self) -> Arc<crate::milestones::Hub> {
        self.inner.milestones.clone()
    }

    pub fn secrets(&self) -> crate::secrets::SecretStore {
        crate::secrets::SecretStore::new(&self.inner.config.home)
    }

    /// The file a broken `settings.json` was set aside as when this run started.
    pub fn settings_recovered(&self) -> Option<&std::path::Path> {
        self.inner.settings_recovered.as_deref()
    }

    /// How many times the settings were written since this run started (starts at 1).
    pub fn settings_revision(&self) -> u64 {
        self.inner
            .settings_revision
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn settings(&self) -> crate::settings::Settings {
        self.inner
            .settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A prompt link from outside (the OS handing the app an `ochre://` URL, or another process
    /// forwarding one): queued for the window, which opens a draft and never sends it. Refused
    /// when the link cannot be read, or when no window is open to show it.
    pub fn open_prompt_link(&self, url: &str) -> Result<(), String> {
        crate::prompt_link::parse_link(url)?;
        if !self
            .inner
            .window_attached
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(
                "No Ochre window is open to show this link. Start Ochre and open the link again."
                    .to_owned(),
            );
        }
        self.queue_prompt_link(url);
        Ok(())
    }

    /// Queues a link for the window without checking that one is open yet (a link the app was
    /// started with).
    pub fn queue_prompt_link(&self, url: &str) {
        self.inner
            .prompt_links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(url.to_owned());
        let _ = self.inner.updates.send(Update::PromptLink);
    }

    /// The window's call: marks that one is open, and takes the links waiting for it.
    pub fn take_prompt_links(&self) -> Vec<String> {
        self.inner
            .window_attached
            .store(true, std::sync::atomic::Ordering::SeqCst);
        std::mem::take(
            &mut *self
                .inner
                .prompt_links
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// The managed policy this engine loaded at startup.
    pub fn managed_policy(&self) -> &crate::policy::ManagedPolicy {
        &self.inner.policy
    }

    /// Saves and applies settings. UI only; not reachable over MCP (see `settings` module).
    /// `settings` is what a client read from [`Self::settings`], edited; a write that moves a
    /// locked path or turns on a provider the policy does not allow is refused.
    pub fn update_settings(&self, settings: crate::settings::Settings) -> Result<(), OchreError> {
        let policy = self.managed_policy();
        let before = self
            .inner
            .stored_settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut settings = if policy.is_managed() {
            policy
                .vet_write(&before, &self.settings(), &settings)
                .map_err(OchreError::Policy)?
        } else {
            settings
        };
        // Sensitive values go to the secret store first; a failed settings write puts it back.
        let plan = crate::secrets::plan(&before, &mut settings);
        let store = self.secrets();
        let undo = plan.apply(&store)?;
        if let Err(e) = crate::settings::save(&self.inner.config.home, &settings) {
            crate::secrets::Plan::undo(&store, undo);
            return Err(e.into());
        }
        plan.finish(&store);
        // What a changed provider read is stale.
        if before.secret_providers != settings.secret_providers {
            crate::secret_providers::forget_reads();
        }
        // As T3, changed cleanup rules sweep at once.
        let sweep = settings.any_cleanup()
            && (before.worktree_cleanup != settings.worktree_cleanup
                || before.browser_artifacts_after_days != settings.browser_artifacts_after_days
                || before
                    .project_overrides
                    .iter()
                    .map(|(k, o)| (k, &o.worktree_cleanup))
                    .ne(settings
                        .project_overrides
                        .iter()
                        .map(|(k, o)| (k, &o.worktree_cleanup))));
        *self
            .inner
            .settings
            .write()
            .unwrap_or_else(|e| e.into_inner()) = policy.effective(&settings);
        *self
            .inner
            .stored_settings
            .write()
            .unwrap_or_else(|e| e.into_inner()) = settings;
        self.inner
            .settings_revision
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.settings_changed.notify_one();
        let _ = self.inner.updates.send(Update::Settings);
        if sweep {
            self.sweep_soon(vec![]);
        }
        self.settle_soon();
        Ok(())
    }

    pub async fn wait(
        &self,
        thread_id: &ThreadId,
        timeout: Duration,
    ) -> Result<ThreadActivity, OchreError> {
        let mut rx = self.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let activity = self.read(|s| {
                s.threads
                    .contains_key(thread_id)
                    .then(|| s.activity(thread_id))
            });
            match activity {
                None => return Err(CommandError::NotFound(format!("thread {thread_id}")).into()),
                Some(ThreadActivity::Running) => {}
                Some(a) => return Ok(a),
            }
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Err(_) => return Ok(ThreadActivity::Running),
                Ok(Err(broadcast::error::RecvError::Closed)) => return Ok(ThreadActivity::Running),
                Ok(_) => {}
            }
        }
    }
}

fn summary(s: &State, t: &Thread) -> ThreadSummary {
    let derived = Derived::of(s, t);
    let notice = notice_of(s, t);
    ThreadSummary {
        timing: derived.timing,
        last_failed: derived.last_failed,
        has_completed_turn: derived.has_completed_turn,
        has_user_message: t.side_chat.is_some()
            && s.items_of(&t.id)
                .any(|i| matches!(i.kind, ItemKind::UserMessage { .. })),
        child_status: derived.child_status,
        fork_turn: derived.fork_turn,
        diff_turn: derived.diff_turn,
        last_reply: derived.child.then(|| last_reply(s, &t.id)).flatten(),
        workspace_missing: s.missing_workspace(&t.id).map(|m| WorkspaceMissing {
            turn_id: m.turn.id.clone(),
            path: m.path.to_owned(),
        }),
        thread: t.clone(),
        activity: s.activity(&t.id),
        pending_requests: s.pending_requests(Some(&t.id)).count(),
        pending_questions: s
            .pending_requests(Some(&t.id))
            .filter(|r| matches!(r.kind, RequestKind::Questions { .. }))
            .count(),
        plan_ready: ready_plan(s, t).is_some(),
        woke_at: ochre_core::merge::raised_hand(s, t),
        // T3: neither a stopped run nor a scheduled check that said nothing reads as unread.
        unread: !notice.quiet && ochre_core::merge::is_unread(s, t),
        failed: ochre_core::merge::has_unseen_failure(s, t),
        notice,
        latest_user_message_at: s
            .turns_of(&t.id)
            .filter(|turn| !turn.continuation && turn.idle_compaction.is_none())
            .map(|turn| turn.created_at)
            .max(),
    }
}

/// One look at a thread's turns, for the summary fields that read them.
struct Derived {
    timing: Option<Timing>,
    last_failed: bool,
    has_completed_turn: bool,
    child_status: Option<ChildStatus>,
    fork_turn: Option<TurnId>,
    diff_turn: Option<DiffTurn>,
    child: bool,
}

/// The start of what a child thread last said.
fn last_reply(s: &State, thread: &ThreadId) -> Option<String> {
    s.items
        .values()
        .rev()
        .filter(|i| &i.thread_id == thread)
        .find_map(|i| match &i.kind {
            ItemKind::AssistantText { text } => Some(text),
            _ => None,
        })
        .map(|text| text.chars().take(LAST_REPLY_CHARS).collect())
}

impl Derived {
    fn of(s: &State, t: &Thread) -> Self {
        let mut start: Option<Millis> = None;
        let mut end: Option<Millis> = None;
        let (mut live, mut open, mut queued) = (false, false, false);
        let mut completed = false;
        let mut newest: Option<&Turn> = None;
        let mut last: Option<&Turn> = None;
        let mut fork_turn: Option<&Turn> = None;
        let mut diff_turn: Option<(&Turn, String)> = None;
        for turn in s.turns_of(&t.id) {
            let began = turn.started_at.unwrap_or(turn.created_at);
            start = Some(start.map_or(began, |at| at.min(began)));
            if turn.status.is_open() {
                live = true;
                if !turn.waiting && !open {
                    open = true;
                    queued = turn.status == TurnStatus::Queued;
                }
            } else if let Some(ended) = turn.ended_at {
                end = Some(end.map_or(ended, |at| at.max(ended)));
            }
            completed |= turn.status == TurnStatus::Completed;
            if !turn.status.is_open() {
                fork_turn = Some(turn);
                if let Some(signature) = turn_signature(turn)
                    && diff_turn
                        .as_ref()
                        .is_none_or(|(best, _)| turn.created_at >= best.created_at)
                {
                    diff_turn = Some((turn, signature));
                }
            }
            if newest.is_none_or(|n| turn.created_at >= n.created_at) {
                newest = Some(turn);
            }
            last = Some(turn);
        }
        let timing = start.and_then(|start| match (live, end) {
            (true, _) => Some(Timing { start, end: None }),
            (false, Some(end)) => Some(Timing {
                start,
                end: Some(end),
            }),
            (false, None) => None,
        });
        let is_child = t.provider_subagent.is_some() || t.delegated_from.is_some();
        let child_status = is_child.then(|| {
            let waiting = s.pending_requests(Some(&t.id)).next().is_some();
            match (open, last.map(|l| &l.status)) {
                (true, _) if queued => ChildStatus::Queued,
                (true, _) if waiting => ChildStatus::Waiting,
                (true, _) => ChildStatus::Running,
                (false, Some(TurnStatus::Completed)) => ChildStatus::Completed,
                (false, Some(TurnStatus::Failed { .. })) => ChildStatus::Failed,
                (false, Some(_)) => ChildStatus::Stopped,
                (false, None) => ChildStatus::Queued,
            }
        });
        Self {
            timing,
            last_failed: newest.is_some_and(|n| matches!(n.status, TurnStatus::Failed { .. })),
            has_completed_turn: completed,
            child_status,
            fork_turn: fork_turn.map(|turn| turn.id.clone()),
            diff_turn: diff_turn.map(|(turn, signature)| DiffTurn {
                id: turn.id.clone(),
                signature,
            }),
            child: is_child,
        }
    }
}

/// The notifier's view of a thread, as the summary carries it (see `see`).
fn notice_of(s: &State, t: &Thread) -> Notice {
    crate::thread_notify::see(s, &t.id, 0)
        .map(|seen| Notice {
            observation: seen.observation,
            need: seen.need,
            quiet: seen.options.quiet,
        })
        .unwrap_or_default()
}

/// The plan the thread's latest turn proposed, while the thread is in plan mode and idle.
pub fn ready_plan(s: &State, t: &Thread) -> Option<String> {
    if t.permission_mode != PermissionMode::Plan || s.activity(&t.id) != ThreadActivity::Idle {
        return None;
    }
    let latest = s
        .turns
        .values()
        .filter(|turn| turn.thread_id == t.id)
        .max_by_key(|turn| (turn.created_at, turn.id.clone()))?;
    s.items
        .values()
        .rev()
        .filter(|i| i.turn_id == latest.id)
        .find_map(|i| match &i.kind {
            ItemKind::ProposedPlan { markdown } => Some(markdown.clone()),
            _ => None,
        })
}

/// The thread id Welcome's install and sign-in terminals live under (T3's
/// `AGENT_ONBOARDING_THREAD_ID`); no such thread exists.
pub use ochre_wire::SETUP_THREAD_ID;

/// T3's continuation after a usage limit resets.
/// One context transfer between threads (T3's `OrchestrationV2ContextTransfer`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextTransfer {
    pub id: String,
    /// `fork` or `merge_back`.
    #[serde(rename = "type")]
    pub kind: String,
    pub source_thread_id: ThreadId,
    pub target_thread_id: ThreadId,
    /// `pending`, `consumed` or `superseded`.
    pub status: String,
}

/// T3's `MAX_PROMPT_SUGGESTIONS`.
const MAX_PROMPT_SUGGESTIONS: usize = 256;

pub use ochre_wire::threads::PromptSuggestion;

pub use ochre_wire::threads::RESUME_PROMPT;

/// T3's refusal of a `/compact` on a thread whose worktree was removed.
const COMPACT_WITHOUT_WORKTREE: &str =
    "This thread's worktree was removed. Send a message to recreate it before compacting.";

/// T3's `refusedContinuationRetryAt`: how long to wait after the `refused`th resume in a row the
/// provider refused. It gives up after three.
fn limit_retry_delay(refused: usize) -> Option<Millis> {
    const MINUTES: [Millis; 3] = [2, 5, 15];
    Some(MINUTES.get(refused.checked_sub(1)?)? * 60_000)
}

/// T3's `SHARED_WORKSPACE_RESTORE_MESSAGE`.
pub const SHARED_WORKSPACE_RESTORE: &str = "File restore requires an isolated worktree. This workspace may contain changes from another thread or a side chat. Rewind the conversation without restoring files instead, or delete side chats you no longer need.";

/// T3's implementation prompt (`PLAN_IMPLEMENTATION_PROMPT_PREFIX`).
pub const IMPLEMENT_PLAN_PREFIX: &str = "PLEASE IMPLEMENT THIS PLAN:\n";

fn title_from_prompt(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    title
}

/// `canonicalize` on Windows returns `\\?\C:\...`; providers and users expect `C:\...`.
fn strip_verbatim(p: &std::path::Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

pub use ochre_wire::threads::ShelfAction;

/// `path` lies under `dir`, compared as Windows does: case-insensitive, either separator.
fn is_inside(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| {
        p.to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    let (path, dir) = (norm(path), norm(dir));
    path.strip_prefix(&dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// [`update_command_of`] where it may ask `pnpm --version`.
async fn command_off_thread(
    kind: ProviderKind,
    install: crate::provider_updates::Install,
    binary: &std::path::Path,
) -> (String, Vec<String>) {
    let binary = binary.to_path_buf();
    tokio::task::spawn_blocking(move || update_command_of(kind, install, &binary))
        .await
        .unwrap_or_default()
}

fn update_command_of(
    kind: ProviderKind,
    install: crate::provider_updates::Install,
    binary: &std::path::Path,
) -> (String, Vec<String>) {
    use crate::provider_updates as updates;
    if kind == ProviderKind::Codex {
        updates::update_command_for(updates::CODEX_NPM_PACKAGE, install, binary)
    } else {
        updates::update_command(install, binary)
    }
}

/// A program, its arguments and the environment it runs with.
type MuseUpdateCommand = (String, Vec<String>, Vec<(String, String)>);

#[cfg(test)]
mod inside_tests {
    #[test]
    fn worktree_cleanup_stays_inside_the_worktrees_folder() {
        use std::path::Path;
        let dir = Path::new("C:/Users/me/.ochre/worktrees");
        assert!(super::is_inside(
            Path::new("c:/users/me/.ochre/worktrees/app/fix-1"),
            dir
        ));
        assert!(!super::is_inside(
            Path::new("C:/Users/me/.ochre/worktrees-old/x"),
            dir
        ));
        assert!(!super::is_inside(Path::new("C:/src/app-hand-made"), dir));
        assert!(!super::is_inside(dir, dir));
    }
}

#[cfg(test)]
mod limit_retry_tests {
    use super::limit_retry_delay;

    #[test]
    fn a_refused_resume_waits_longer_each_time_and_gives_up() {
        let minutes: Vec<_> = (0..=4)
            .map(|refused| limit_retry_delay(refused).map(|ms| ms / 60_000))
            .collect();
        assert_eq!(minutes, [None, Some(2), Some(5), Some(15), None]);
    }
}
