//! Provider adapters. An adapter turns a provider's native protocol into adapter-neutral
//! [`SessionOutput`]s and takes [`SessionInput`]s; orchestration never sees provider names
//! beyond picking the adapter (docs/internals/03_providers.md).

pub mod acp;
pub mod acp_extras;
pub mod acp_forms;
pub mod acp_terminals;
pub mod antigravity_outcome;
pub mod attachments;
pub mod claude;
pub mod claude_chrome;
mod claude_exit;
mod claude_live;
mod claude_moves;
pub mod claude_shim;
pub mod codex;
pub mod codex_wire;
pub mod muse;
pub mod muse_wire;
pub mod network_watch;
pub mod pi;
pub mod pi_wire;

use crate::process::Tie as _;
use ochre_core::{
    CheckpointPhase, CheckpointRef, Item, ItemId, PermissionMode, ProviderKind, Request,
    RequestDecision, ThreadId, TurnId, TurnStatus,
};
use std::path::PathBuf;
use tokio::sync::mpsc;

pub use ochre_wire::providers::{Capabilities, capabilities};

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub thread_id: ThreadId,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub model_options: std::collections::BTreeMap<String, String>,
    /// What the options and aliases of a Claude model mean, for as long as the session runs.
    pub manifest: std::sync::Arc<crate::model_manifest::Manifest>,
    pub permission_mode: PermissionMode,
    /// The provider's conversation id to resume.
    pub resume: Option<String>,
    /// With `resume`: rewind the conversation to this provider message first.
    pub resume_at: Option<String>,
    /// With `resume`: continue as a new provider conversation (fork) instead of the original.
    pub fork: bool,
    /// Extra environment for the provider process.
    pub env: Vec<(String, String)>,
    /// Extra arguments appended after the adapter's own (from Settings).
    pub extra_args: Vec<String>,
    pub binary: PathBuf,
    /// Where message attachments live (`<home>/attachments`).
    pub attachments: PathBuf,
    /// Skills the provider knows, for `$skill` in messages (Claude Code).
    pub skills: Vec<String>,
    /// The MCP servers and disabled skills the session gets (T3's agent tools).
    pub tools: crate::tools::AgentTools,
    /// Snapshot the folder around each turn. A side chat shares its parent's folder, so a
    /// snapshot would capture the parent's edits (T3 takes none).
    pub checkpoints: bool,
    pub before: std::sync::Arc<crate::checkpoints::Before>,
    /// The thread's other repositories (T3's `WorkspaceFolders.forThread`): snapshot around each
    /// turn as `cwd` is, so a turn's changes and a rewind are per repository.
    pub folders: Vec<PathBuf>,
    /// Folders outside `cwd` the agent is granted (Claude Code's `--add-dir`).
    pub extra_roots: Vec<PathBuf>,
    /// What MCP apps told the agent, read when a message is sent (Claude Code).
    pub app_context: AppContext,
    /// Ask Claude Code or Codex (`thread/sample`) for a predicted next message after each turn (T3's Labs setting; never
    /// for delegated threads or side chats).
    pub prompt_suggestions: bool,
    /// The goal the thread was pursuing when this session starts (T3's `/goal`).
    pub goal: Option<ochre_core::ProviderGoal>,
    /// The subagents earlier sessions of the thread started (Codex).
    pub subagents: Vec<codex::KnownSubagent>,
    /// Compact beside the turn instead of stopping it (Codex; T3's Labs setting).
    pub background_compaction: bool,
    /// How the machine reaches the internet, to notice a connection that died with its network
    /// (Claude Code and Codex, as in T3).
    pub network: network_watch::NetworkReader,
}

/// The settings of a thread that a session can take over while it lives.
#[derive(Clone, Debug)]
pub struct SessionSettings {
    pub model: Option<String>,
    pub model_options: std::collections::BTreeMap<String, String>,
    pub manifest: std::sync::Arc<crate::model_manifest::Manifest>,
    pub permission_mode: PermissionMode,
}

impl SessionSettings {
    pub fn of(config: &SessionConfig) -> Self {
        Self {
            model: config.model.clone(),
            model_options: config.model_options.clone(),
            manifest: config.manifest.clone(),
            permission_mode: config.permission_mode,
        }
    }

    fn adopt(self, config: &mut SessionConfig) {
        config.model = self.model;
        config.model_options = self.model_options;
        config.manifest = self.manifest;
        config.permission_mode = self.permission_mode;
    }

    fn same(&self, other: &Self) -> bool {
        self.model == other.model
            && self.model_options == other.model_options
            && self.permission_mode == other.permission_mode
            && std::sync::Arc::ptr_eq(&self.manifest, &other.manifest)
    }
}

/// The notes MCP apps left for the agent (`ui/update-model-context`), read by the session each
/// time it sends the agent a message.
#[derive(Clone, Default)]
pub struct AppContext(
    pub Option<std::sync::Arc<dyn Fn() -> Vec<crate::mcp_app::context::ProviderNote> + Send + Sync>>,
);

impl AppContext {
    pub fn notes(&self) -> Vec<crate::mcp_app::context::ProviderNote> {
        self.0.as_ref().map(|read| read()).unwrap_or_default()
    }
}

impl std::fmt::Debug for AppContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppContext")
    }
}

pub const LATE_CHECKPOINT_TITLE: &str = "File changes in this turn can't be reverted";
const LATE_CHECKPOINT: &str = "Saving the project's files took too long, so the agent started without waiting. This usually means a large folder, such as build output, is missing from .gitignore.";

impl SessionConfig {
    /// A snapshot of the folder, unless the session takes none. The one before a turn is given up
    /// when it takes too long ([`crate::checkpoints::Before`]).
    pub async fn checkpoint(
        &self,
        thread: &ThreadId,
        turn: &TurnId,
        phase: CheckpointPhase,
    ) -> Option<ochre_core::CheckpointRef> {
        if !self.checkpoints {
            return None;
        }
        match phase {
            CheckpointPhase::Before => {
                let folder = std::slice::from_ref(&self.cwd);
                self.before.capture(folder, thread, turn).await.pop()?
            }
            CheckpointPhase::After => {
                crate::checkpoints::capture_after(&self.cwd, thread, turn).await
            }
        }
    }

    /// The same snapshot of each of the thread's other repositories, sent as output, and a notice
    /// when the turn starts without one of its snapshots.
    pub async fn folder_checkpoints(
        &self,
        thread: &ThreadId,
        turn: &TurnId,
        phase: CheckpointPhase,
        send: &(dyn Fn(SessionOutput) + Sync),
    ) {
        if !self.checkpoints {
            return;
        }
        let taken = match phase {
            CheckpointPhase::Before => self.before.capture(&self.folders, thread, turn).await,
            CheckpointPhase::After => {
                let mut taken = Vec::new();
                for folder in &self.folders {
                    taken.push(crate::checkpoints::capture_after(folder, thread, turn).await);
                }
                taken
            }
        };
        for (folder, checkpoint) in self.folders.iter().zip(taken) {
            if let Some(checkpoint) = checkpoint {
                send(SessionOutput::FolderCheckpoint {
                    turn_id: turn.clone(),
                    phase,
                    folder: folder.to_string_lossy().into_owned(),
                    checkpoint,
                });
            }
        }
        if self.before.was_late(turn) {
            send(SessionOutput::Item(Item {
                id: ItemId::new(),
                thread_id: thread.clone(),
                turn_id: turn.clone(),
                kind: ochre_core::ItemKind::Notice {
                    title: LATE_CHECKPOINT_TITLE.into(),
                    message: LATE_CHECKPOINT.into(),
                },
                created_at: ochre_core::time::now_millis(),
            }));
        }
    }
}

pub use ochre_wire::threads::Catalog;

/// Tells the engine when a session's background work starts and ends, the latest with the session.
pub(crate) struct BackgroundWork {
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
    thread_id: ThreadId,
    told: bool,
    listed: ochre_core::BackgroundWork,
}

impl BackgroundWork {
    pub(crate) fn new(
        out: &mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
        thread_id: &ThreadId,
    ) -> Self {
        Self {
            out: out.clone(),
            thread_id: thread_id.clone(),
            told: false,
            listed: Default::default(),
        }
    }

    /// The tasks a window shows.
    pub(crate) fn list(&mut self, work: ochre_core::BackgroundWork) {
        if self.listed != work {
            self.listed = work.clone();
            let news = SessionOutput::BackgroundTasks(work);
            let _ = self.out.send((self.thread_id.clone(), news));
        }
    }

    pub(crate) fn is(&mut self, going: bool) {
        if self.told != going {
            self.told = going;
            let news = SessionOutput::BackgroundWork(going);
            let _ = self.out.send((self.thread_id.clone(), news));
        }
    }
}

impl Drop for BackgroundWork {
    fn drop(&mut self) {
        self.is(false);
        self.list(Default::default());
    }
}

/// Reports a steer as settled when it is dropped, however the session came to be done with it.
#[derive(Debug)]
pub struct SteerReceipt {
    pub(crate) out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
    pub(crate) thread_id: ThreadId,
    pub(crate) item_id: ItemId,
}

impl Drop for SteerReceipt {
    fn drop(&mut self) {
        let settled = SessionOutput::SteerSettled(self.item_id.clone());
        let _ = self.out.send((self.thread_id.clone(), settled));
    }
}

#[derive(Debug)]
pub enum SessionInput {
    Turn {
        turn_id: TurnId,
        text: String,
        /// Whether a suggested next prompt is wanted after it.
        suggest: bool,
    },
    Interrupt {
        turn_id: TurnId,
    },
    Answer {
        native_id: String,
        decision: RequestDecision,
    },
    /// Stops the commands that went on after the thread's turns (Claude Code and Codex).
    StopBackground,
    /// Stops one of the provider's own subagents, by the call that runs it (Codex).
    InterruptSubagent {
        tool_use_id: String,
    },
    /// A message for the running turn.
    Steer {
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
        /// Whether a person wrote it just now, so that somebody waits for it to be read.
        typed: bool,
        /// Goes with the input once the session dealt with it.
        receipt: SteerReceipt,
    },
    /// The MCP servers and disabled skills as the settings have them now, sent ahead of a turn
    /// (Claude Code, which reads them only when it starts).
    Tools(Box<crate::tools::AgentTools>),
    /// What the thread is to run with now, sent ahead of a turn and when it changed (Claude Code,
    /// which can change without a new process). `reply`, only between turns: `Ok` once it holds.
    Settings {
        settings: Box<SessionSettings>,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    /// A control request for the provider's own protocol (Claude Code's `mcp_status` and the
    /// like), answered with its reply body.
    Control {
        request: serde_json::Value,
        reply: tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    },
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionOutput {
    SessionId(String),
    /// Whether the agent's process has work that goes on without a turn, when that changed.
    BackgroundWork(bool),
    /// The background tasks the process has now, when that changed.
    BackgroundTasks(ochre_core::BackgroundWork),
    /// The session took the steer or refused it: whatever it has to say of an unread one, but at
    /// the end of the turn, went ahead of this.
    SteerSettled(ItemId),
    /// Steers the agent did not read before their turn ended as `ended`, sent ahead of its
    /// [`SessionOutput::TurnFinished`]; `None` when the turn was over before they came.
    SteersUnread {
        turn_id: TurnId,
        item_ids: Vec<ItemId>,
        ended: Option<TurnStatus>,
    },
    /// The provider's slash commands and skills, as its session reported them.
    Catalog(Catalog),
    /// Tokens in the context now, and the model's window when reported.
    ContextUsage {
        used: u64,
        window: Option<u64>,
    },
    /// How long the provider keeps the prompt cached, from the latest request.
    CacheTtl(u64),
    /// The provider's goal changed (`None`: it has none now).
    Goal(Option<ochre_core::ProviderGoal>),
    /// The provider's live subscription limit windows (Codex's `account/rateLimits/updated`),
    /// for the Usage page.
    RateLimits(crate::usage::limits::Limits),
    /// The provider went on with another model than the session was given: a safeguard's
    /// fallback, or one the organization allows.
    ModelChanged {
        from: Option<String>,
        to: String,
    },
    /// The provider's usage limit stopped the turn.
    UsageLimit {
        reset_at: Option<ochre_core::Millis>,
        label: String,
    },
    TurnStarted(TurnId),
    /// Streaming text for an assistant item not yet recorded; transient, never persisted.
    TextDelta {
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// Live output of a running command, for the row of `item_id`; transient, never persisted.
    OutputDelta {
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// The provider started a turn of its own (a subagent finished, a background command
    /// exited): a turn of the thread without a message.
    WakeTurn(TurnId),
    Item(Item),
    Request(Request),
    /// The provider no longer waits for an answer to a request it sent.
    RequestClosed {
        native_id: String,
    },
    TurnFinished {
        turn_id: TurnId,
        status: TurnStatus,
    },
    Checkpoint {
        turn_id: TurnId,
        phase: CheckpointPhase,
        checkpoint: CheckpointRef,
    },
    /// A snapshot of one of the thread's other repositories.
    FolderCheckpoint {
        turn_id: TurnId,
        phase: CheckpointPhase,
        folder: String,
        checkpoint: CheckpointRef,
    },
    /// The provider's id for the turn's last message; sent before `TurnFinished`.
    TurnCursor {
        turn_id: TurnId,
        cursor: String,
    },
    /// The provider's saved conversation cannot go on: the thread's next message starts a fresh
    /// provider session. Sent ahead of the `TurnFinished` of the turn that found out, so that both
    /// take effect together.
    ResetSession,
    /// A provider's own subagent, by the parent tool call that runs it (T3's provider-native
    /// subagent).
    Subagent {
        tool_use_id: String,
        event: SubagentEvent,
    },
    /// Work that went on after the thread's turn ended: the agent is told as a message of Ochre's.
    BackgroundResult {
        text: String,
        notification: ochre_core::Notification,
    },
    /// The predicted next message (Claude Code, Codex), which arrives after the turn's result.
    PromptSuggestion {
        turn_id: TurnId,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SubagentEvent {
    /// `prompt_item` is minted here, so the prompt sorts before the subagent's own items.
    Started {
        title: String,
        prompt: String,
        prompt_item: ItemId,
        /// The provider's id for the subagent's conversation, when it can be taken up again.
        native_id: Option<String>,
        /// The call that runs the subagent which started this one; `None` for the thread's own.
        parent: Option<String>,
    },
    /// One of its items, recorded again as it changes (a tool call gets its result).
    Item {
        id: ItemId,
        kind: ochre_core::ItemKind,
        created_at: ochre_core::Millis,
    },
    /// It asks the user while its parent has no turn to ask on.
    Request {
        native_id: String,
        kind: ochre_core::RequestKind,
        created_at: ochre_core::Millis,
    },
    Finished {
        status: TurnStatus,
        /// The final answer the parent's tool call got.
        result: Option<String>,
    },
}

/// Every adapter captures a [`CheckpointPhase::Before`] snapshot right before it hands a turn to
/// the provider and an [`CheckpointPhase::After`] one once the turn ended, with
/// [`SessionConfig::checkpoint`], so queued turns line up behind the capture (ADR-014).
///
/// Starts a session task for the provider. The task ends when `Stop` arrives, the input channel
/// closes or the process exits; open turns are finished before it ends.
pub fn spawn(
    kind: ProviderKind,
    config: SessionConfig,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> Result<mpsc::UnboundedSender<SessionInput>, String> {
    spawn_with(kind, AcpExtras::default(), config, out)
}

/// What an added ACP agent brings to its sessions beyond its kind.
#[derive(Clone, Debug, Default)]
pub struct AcpExtras {
    pub auth_method: Option<String>,
    pub flavor: acp::Flavor,
    pub custom_models: Vec<String>,
}

/// [`spawn`], with an added ACP agent's auth method, flavor and custom models.
pub fn spawn_with(
    kind: ProviderKind,
    extras: AcpExtras,
    config: SessionConfig,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> Result<mpsc::UnboundedSender<SessionInput>, String> {
    match kind {
        ProviderKind::ClaudeCode => Ok(claude::spawn(config, out)),
        ProviderKind::OpenCode
        | ProviderKind::Kiro
        | ProviderKind::Grok
        | ProviderKind::Fx
        | ProviderKind::Antigravity
        | ProviderKind::Acp => {
            let mut profile =
                acp_profile(kind, config.permission_mode, &config.env).unwrap_or_default();
            if extras.auth_method.is_some() {
                profile.auth_method = extras.auth_method;
            }
            if kind != ProviderKind::Antigravity {
                profile.flavor = extras.flavor;
            }
            profile.custom_models = extras.custom_models;
            Ok(acp::spawn(config, profile, out))
        }
        ProviderKind::Codex => Ok(codex::spawn(config, out)),
        ProviderKind::Pi => Ok(pi::spawn(config, out)),
        ProviderKind::Muse => Ok(muse::spawn(config, out)),
    }
}

pub use ochre_wire::providers::binary_name;

/// How an ACP agent is launched and set up for a permission mode (T3's per-driver
/// `acpSupport.ts`); `None` for providers that are not ACP agents. `env` is the launch
/// environment's additions, which pick Grok's sign-in.
pub fn acp_profile(
    kind: ProviderKind,
    mode: PermissionMode,
    env: &[(String, String)],
) -> Option<acp::Profile> {
    let full = mode == PermissionMode::FullAccess;
    Some(match kind {
        ProviderKind::OpenCode => acp::Profile {
            args: vec!["acp".into()],
            ..Default::default()
        },
        // Kiro's v3 engine takes its mode and model per session; `autopilot` runs tools
        // without asking.
        ProviderKind::Kiro => acp::Profile {
            args: vec![
                "acp".into(),
                "--agent-engine=v3".into(),
                "--auth-method=cli".into(),
            ],
            config: vec![(
                "autopilot".into(),
                serde_json::json!(if full { "on" } else { "off" }),
            )],
            ..Default::default()
        },
        ProviderKind::Grok => {
            let api_key = env.iter().any(|(k, v)| k == "XAI_API_KEY" && !v.is_empty())
                || std::env::var_os("XAI_API_KEY").is_some_and(|v| !v.is_empty());
            acp::Profile {
                args: if full {
                    vec!["agent".into(), "--always-approve".into(), "stdio".into()]
                } else {
                    vec![
                        "--permission-mode".into(),
                        "default".into(),
                        "agent".into(),
                        "stdio".into(),
                    ]
                },
                initialize_meta: Some(serde_json::json!({ "clientType": "extension" })),
                auth_method: Some(
                    if api_key {
                        "xai.api_key"
                    } else {
                        "cached_token"
                    }
                    .into(),
                ),
                ..Default::default()
            }
        }
        // fx reads its own MCP servers too, and takes the mode as a session option.
        ProviderKind::Fx => acp::Profile {
            args: vec!["acp".into()],
            session_meta: Some(serde_json::json!({ "fx": { "profileMcpServers": true } })),
            mode: Some(if full { "full-access" } else { "ask" }.into()),
            ..Default::default()
        },
        // The launch (`agy acp` with its profile) comes with the launch spec; agy rejects its
        // own auto-approving modes, so it always asks and Ochre answers.
        ProviderKind::Antigravity => acp::Profile {
            flavor: acp::Flavor::Antigravity,
            mode: Some("default".into()),
            auth_method: Some(crate::ochre::antigravity::DEFAULT_AUTH_METHOD.into()),
            env_remove: crate::ochre::antigravity::env_remove(),
            ..Default::default()
        },
        // The install's own arguments come with its launch.
        ProviderKind::Acp => acp::Profile::default(),
        ProviderKind::ClaudeCode | ProviderKind::Codex | ProviderKind::Pi | ProviderKind::Muse => {
            return None;
        }
    })
}

/// T3's `ClaudeProvider` message for a Claude Code that is not signed in.
pub const CLAUDE_SIGNED_OUT: &str =
    "Claude Code is not authenticated. Run `claude auth login` and try again.";

/// Whether `claude auth status --json` (its output lowercased) says signed out: `loggedIn` is
/// false, or a failing run says so in words. An older CLI without the command, or any output
/// that says nothing of the sort, is not read as signed out.
fn claude_signed_out(stdout: &str, success: bool) -> bool {
    if let Ok(status) = serde_json::from_str::<serde_json::Value>(stdout) {
        return status["loggedin"] == false;
    }
    !success && stdout.contains("not logged in")
}

/// Whether an installed CLI is signed out, from its own status command (T3's driver `status.ts`
/// probes); the message says how to sign in. `None` when signed in or when it cannot tell.
pub async fn sign_in_check(
    kind: ProviderKind,
    binary: &std::path::Path,
    env: &[(String, String)],
) -> Option<String> {
    // Codex says it in its account: the app-server answers `account/read`.
    if kind == ProviderKind::Codex {
        return codex_wire::sign_in_check(binary, env).await;
    }
    // Pi is signed in when it lists a model; the status check passes its extra arguments.
    if kind == ProviderKind::Pi {
        return pi_wire::sign_in_check(binary, &[], env).await;
    }
    let args: &[&str] = match kind {
        ProviderKind::ClaudeCode => &["auth", "status", "--json"],
        ProviderKind::Kiro => &["whoami", "--format", "json"],
        ProviderKind::Grok => &["models"],
        ProviderKind::Fx => &["status", "--json"],
        _ => return None,
    };
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    cmd.tie();
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(std::time::Duration::from_secs(15), cmd.output())
        .await
        .ok()?
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_lowercase();
    let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
    match kind {
        ProviderKind::ClaudeCode => {
            claude_signed_out(&stdout, out.status.success()).then(|| CLAUDE_SIGNED_OUT.to_owned())
        }
        // Signed out: exit 1 with `"account": null`.
        ProviderKind::Kiro => {
            let account_null = serde_json::from_str::<serde_json::Value>(&stdout)
                .is_ok_and(|v| v["account"].is_null());
            (!out.status.success() && (account_null || stdout.trim().is_empty())).then(|| {
                "Kiro CLI is installed but not signed in. Run `kiro-cli login`.".to_owned()
            })
        }
        // `grok models` always exits 0 and says whether you are logged in.
        ProviderKind::Grok => {
            let text = format!("{stdout}\n{stderr}");
            (!text.contains("you are logged in")
                && (text.contains("not authenticated") || text.contains("not logged in")))
            .then(|| "Grok CLI is installed but not logged in. Run `grok login`.".to_owned())
        }
        ProviderKind::Fx => serde_json::from_str::<serde_json::Value>(&stdout)
            .ok()
            .filter(|v| v["auth"] == "missing")
            .map(|_| "Run `fx login` to sign in.".to_owned()),
        _ => None,
    }
}

/// Environment an ACP agent's launch adds (T3's driver spawn env).
pub fn acp_env(kind: ProviderKind) -> Vec<(String, String)> {
    match kind {
        ProviderKind::Grok => vec![("GROK_OAUTH2_REFERRER".into(), "ochre".into())],
        _ => vec![],
    }
}

/// OpenCode enforces permissions from its own config, not from ACP. T3's OpenCode driver sets
/// the same rules per session (`provider-opencode` adapter); Ochre passes them through
/// `OPENCODE_CONFIG_CONTENT` so the ACP adapter stays agent-neutral. A user's own
/// `OPENCODE_CONFIG_CONTENT` is left alone, and then OpenCode's config decides.
pub(crate) fn opencode_permission_env(mode: PermissionMode) -> Option<(String, String)> {
    if std::env::var_os("OPENCODE_CONFIG_CONTENT").is_some() {
        return None;
    }
    let (edit, bash, other) = match mode {
        PermissionMode::Supervised | PermissionMode::Plan => ("ask", "ask", "ask"),
        PermissionMode::AcceptEdits => ("allow", "ask", "ask"),
        PermissionMode::FullAccess => ("allow", "allow", "allow"),
    };
    let config = serde_json::json!({
        "permission": {
            "edit": edit,
            "bash": bash,
            "webfetch": other,
            "external_directory": other,
        }
    });
    Some(("OPENCODE_CONFIG_CONTENT".into(), config.to_string()))
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod claude_sign_in_tests {
    use super::claude_signed_out;

    #[test]
    fn claude_auth_status_json_says_who_is_signed_out() {
        let out = r#"{"loggedIn": false, "authMethod": "none"}"#.to_lowercase();
        assert!(claude_signed_out(&out, false));
        assert!(claude_signed_out(&out, true));
        let signed_in = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#.to_lowercase();
        assert!(!claude_signed_out(&signed_in, true));
    }

    #[test]
    fn claude_auth_status_text_and_unknown_output() {
        assert!(claude_signed_out("not logged in\n", false));
        assert!(!claude_signed_out("not logged in\n", true));
        // An older CLI without `auth status`, or an empty failure, cannot tell.
        assert!(!claude_signed_out("", false));
        assert!(!claude_signed_out("error: unknown command 'auth'", false));
    }
}

#[cfg(test)]
mod checkpoint_tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn config(cwd: &std::path::Path, checkpoints: bool) -> SessionConfig {
        SessionConfig {
            thread_id: ThreadId::new(),
            cwd: cwd.to_path_buf(),
            model: None,
            model_options: Default::default(),
            manifest: crate::model_manifest::bundled(),
            permission_mode: PermissionMode::Supervised,
            resume: None,
            resume_at: None,
            fork: false,
            env: vec![],
            extra_args: vec![],
            binary: "claude".into(),
            attachments: std::env::temp_dir(),
            skills: Vec::new(),
            subagents: Default::default(),
            background_compaction: false,
            network: Default::default(),
            tools: Default::default(),
            checkpoints,
            before: Default::default(),
            app_context: Default::default(),
            prompt_suggestions: false,
            goal: None,
            extra_roots: Default::default(),
            folders: Default::default(),
        }
    }

    #[tokio::test]
    async fn a_side_chat_session_takes_no_checkpoints_of_the_shared_folder() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                    .args(args)
                    .current_dir(dir.path())
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        let (thread, turn) = (ThreadId::new(), TurnId::new());
        let on = config(dir.path(), true);
        assert!(
            on.checkpoint(&thread, &turn, CheckpointPhase::Before)
                .await
                .is_some()
        );
        let mut hasty = config(dir.path(), true);
        hasty.before = std::sync::Arc::new(crate::checkpoints::Before::within(
            std::time::Duration::ZERO,
        ));
        let taken = hasty.checkpoint(&thread, &turn, CheckpointPhase::Before);
        assert!(taken.await.is_none());
        let said = std::sync::Mutex::new(Vec::new());
        let send = |news| said.lock().unwrap().push(news);
        for _ in 0..2 {
            let folders = hasty.folder_checkpoints(&thread, &turn, CheckpointPhase::Before, &send);
            folders.await;
        }
        let said = said.into_inner().unwrap();
        let [SessionOutput::Item(notice)] = &said[..] else {
            panic!("one notice, not {said:?}");
        };
        assert_eq!(notice.turn_id, turn);
        assert!(
            matches!(&notice.kind, ochre_core::ItemKind::Notice { title, .. } if title == LATE_CHECKPOINT_TITLE)
        );
        let off = config(dir.path(), false);
        assert!(
            off.checkpoint(&thread, &turn, CheckpointPhase::Before)
                .await
                .is_none()
        );
    }
}

#[cfg(test)]
mod rewind_tests {
    use super::capabilities;
    use ochre_core::ProviderKind;

    /// The core decides forks and rollbacks from `can_rewind`; it must say what the adapters do.
    #[test]
    fn the_core_knows_which_providers_can_rewind() {
        for kind in [
            ProviderKind::ClaudeCode,
            ProviderKind::Codex,
            ProviderKind::Pi,
            ProviderKind::Muse,
            ProviderKind::OpenCode,
            ProviderKind::Kiro,
            ProviderKind::Grok,
            ProviderKind::Fx,
            ProviderKind::Antigravity,
            ProviderKind::Acp,
        ] {
            assert_eq!(capabilities(kind).rollback, kind.can_rewind(), "{kind:?}");
        }
    }
}
