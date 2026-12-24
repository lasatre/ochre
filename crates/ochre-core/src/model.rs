use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Milliseconds since the Unix epoch.
pub type Millis = i64;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// A new time-ordered id.
            pub fn new() -> Self {
                Self(uuid::Uuid::now_v7().to_string())
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }
    };
}

id_type!(ProjectId);
id_type!(ThreadId);
id_type!(TurnId);
id_type!(ItemId);
id_type!(RequestId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    ClaudeCode,
    /// OpenAI's Codex over `codex app-server`.
    Codex,
    /// Pi (`pi --mode rpc`), its own JSON-line protocol.
    Pi,
    /// Meta's Muse Code over `muse serve` (the Muse Session Protocol).
    Muse,
    /// OpenCode over the Agent Client Protocol (`opencode acp`).
    OpenCode,
    /// Kiro CLI over ACP (`kiro-cli acp`).
    Kiro,
    /// xAI's Grok CLI over ACP (`grok agent stdio`).
    Grok,
    /// fx over ACP (`fx acp`).
    Fx,
    /// Google Antigravity's CLI over ACP (`agy acp`).
    Antigravity,
    /// An ACP agent added in Settings, from the ACP Registry or a local command; the thread's
    /// `provider_instance` names which.
    Acp,
}

impl ProviderKind {
    /// Every provider, the added-ACP-agent kind last.
    pub const ALL: [ProviderKind; 10] = [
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
    ];
}

impl ProviderKind {
    /// Providers Ochre can run today, in picker order.
    pub const SUPPORTED: [ProviderKind; 9] = [
        ProviderKind::ClaudeCode,
        ProviderKind::Codex,
        ProviderKind::Pi,
        ProviderKind::Muse,
        ProviderKind::OpenCode,
        ProviderKind::Antigravity,
        ProviderKind::Kiro,
        ProviderKind::Grok,
        ProviderKind::Fx,
    ];

    /// The provider's conversation can be rewound or branched at an earlier turn (T3's
    /// `canForkThread` and `providerCanRollbackConversation`); the others take the kept
    /// conversation again as a handoff. Kept in step with the adapters' `Capabilities.rollback`.
    pub fn can_rewind(self) -> bool {
        matches!(
            self,
            ProviderKind::ClaudeCode | ProviderKind::Codex | ProviderKind::Pi
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "Claude Code",
            ProviderKind::Codex => "Codex",
            ProviderKind::Pi => "Pi",
            ProviderKind::Muse => "Muse Code",
            ProviderKind::OpenCode => "OpenCode",
            ProviderKind::Kiro => "Kiro",
            ProviderKind::Grok => "Grok",
            ProviderKind::Fx => "fx",
            ProviderKind::Antigravity => "Antigravity",
            ProviderKind::Acp => "ACP agent",
        }
    }

    /// T3 ships these turned off until the user turns them on.
    pub fn enabled_by_default(self) -> bool {
        !matches!(
            self,
            ProviderKind::Pi
                | ProviderKind::Muse
                | ProviderKind::Kiro
                | ProviderKind::Grok
                | ProviderKind::Fx
                | ProviderKind::Antigravity
        )
    }
}

/// The thread's permission policy (T3 "runtime mode"). Adapters expose only modes the provider
/// enforces natively; an unsupported stored mode falls back to `Supervised`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    Supervised,
    AcceptEdits,
    FullAccess,
    Plan,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    /// Workspace root on this machine.
    pub root: String,
    pub created_at: Millis,
    /// T3's project actions ("project scripts"): commands run in a thread's terminal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<ProjectScript>,
    /// Pinned projects come first in project pickers (T3's `pinnedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<Millis>,
    /// Hidden from project pickers; threads and files are kept (T3's `archivedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<Millis>,
    /// The icon the user chose, over the one found in the project's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
    /// An image file the user chose as the project's icon (T3's `faviconPath`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon_path: Option<String>,
    /// Folders added to the project on this machine, besides the repositories found inside its
    /// folder (T3's `trackedFolders`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracked_folders: Vec<TrackedFolder>,
}

/// T3's `PROJECT_TRACKED_FOLDERS_MAX`.
pub const PROJECT_TRACKED_FOLDERS_MAX: usize = 128;

/// A folder someone added to a project (T3's `ProjectTrackedFolder`); removing one never
/// deletes files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedFolder {
    pub path: String,
    pub name: String,
}

/// T3's `PROJECT_ICON_COLORS` names, in order.
pub const PROJECT_ICON_COLORS: [&str; 18] = [
    "gray", "red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal", "cyan", "sky",
    "blue", "indigo", "violet", "purple", "fuchsia", "pink", "rose",
];

/// T3's `projectIcon`: a Lucide icon, an emoji or a monogram, the first and last tinted with
/// one of [`PROJECT_ICON_COLORS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ProjectIcon {
    Lucide { name: String, color: String },
    Emoji { emoji: String },
    Monogram { text: String, color: String },
}

/// A change to a project's name, pin, archive or icon; `None` fields stay as they are.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The folder the project lives in (T3's `workspaceRoot` update); a folder another project
    /// uses is refused. Threads keep the folders they work in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// `Some(None)` returns to the automatic icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Option<ProjectIcon>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon_path: Option<Option<String>>,
    /// Folders to add (T3's `trackFolders`); one already tracked keeps its place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_folders: Vec<TrackedFolder>,
    /// Paths to stop tracking (T3's `untrackFolders`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untrack_folders: Vec<String>,
}

/// T3's `ProjectScriptIcon`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptIcon {
    #[default]
    Play,
    Test,
    Lint,
    Configure,
    Build,
    Debug,
}

impl ScriptIcon {
    pub const ALL: [ScriptIcon; 6] = [
        ScriptIcon::Play,
        ScriptIcon::Test,
        ScriptIcon::Lint,
        ScriptIcon::Configure,
        ScriptIcon::Build,
        ScriptIcon::Debug,
    ];

    /// T3's icon picker label.
    pub fn label(self) -> &'static str {
        match self {
            ScriptIcon::Play => "Play",
            ScriptIcon::Test => "Test",
            ScriptIcon::Lint => "Lint",
            ScriptIcon::Configure => "Configure",
            ScriptIcon::Build => "Build",
            ScriptIcon::Debug => "Debug",
        }
    }
}

/// T3's `ProjectScript`: a named command, run in a terminal at the thread's worktree (or the
/// project root). Ochre keeps the shortcut on the action; T3 keeps it in its keybindings file.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectScript {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub icon: ScriptIcon,
    /// Runs on its own after a new thread's worktree is created (T3's setup script).
    #[serde(default)]
    pub run_on_worktree_create: bool,
    /// T3's key string, e.g. `mod+shift+t`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keybinding: Option<String>,
    /// T3's `async: false` on the setup action: the agent waits for it to finish, and a failure
    /// stops the thread from starting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait_for_setup: bool,
    /// Runs in the thread's worktree when the thread settles (T3's `runOnSettle`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_on_settle: bool,
    /// Its terminal closes when the thread settles (T3's `stopOnSettle`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_on_settle: bool,
    /// T3's `previewUrl` and `autoOpenPreview`: opened when the action runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_open_preview: bool,
}

/// T3's `MAX_SCRIPT_ID_LENGTH`.
pub const MAX_SCRIPT_ID_LENGTH: usize = 24;

/// T3's `normalizeScriptId`: lowercase, runs of other characters as `-`, at most 24.
pub fn normalize_script_id(name: &str) -> String {
    let mut id = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id: String = id
        .trim_matches('-')
        .chars()
        .take(MAX_SCRIPT_ID_LENGTH)
        .collect();
    let id = id.trim_end_matches('-').to_owned();
    if id.is_empty() {
        "script".to_owned()
    } else {
        id
    }
}

/// T3's `nextProjectScriptId`: the name's id, or `-2`, `-3`, ... until unused.
pub fn next_script_id<'a>(name: &str, taken: impl IntoIterator<Item = &'a str> + Clone) -> String {
    let base = normalize_script_id(name);
    let used = |id: &str| taken.clone().into_iter().any(|t| t == id);
    if !used(&base) {
        return base;
    }
    for n in 2..10_000 {
        let suffix = format!("-{n}");
        let keep = MAX_SCRIPT_ID_LENGTH.saturating_sub(suffix.len());
        let head: String = base.chars().take(keep).collect();
        let id = format!("{}{suffix}", head.trim_end_matches('-'));
        if !used(&id) {
            return id;
        }
    }
    base
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub provider: ProviderKind,
    /// With [`ProviderKind::Acp`]: the added agent (T3's provider instance id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instance: Option<String>,
    /// `None` means the provider's default; never send the "Default" sentinel to a provider.
    pub model: Option<String>,
    /// Per-model options from the provider's catalog, e.g. `effort` = `high`, `fastMode` = `true`.
    #[serde(default)]
    pub model_options: std::collections::BTreeMap<String, String>,
    pub permission_mode: PermissionMode,
    /// The provider's own conversation id, used to resume after the process exits.
    pub provider_session_id: Option<String>,
    /// After a rollback: the provider message the next session resumes at, once.
    #[serde(default)]
    pub provider_resume_at: Option<String>,
    /// The next session resumes `provider_session_id` as a new provider conversation (a fork).
    #[serde(default)]
    pub provider_fork: bool,
    /// The native conversations of providers the thread ran on and left, kept for a switch back
    /// (T3 keeps one provider thread per instance). The running provider's own session is
    /// `provider_session_id` and its siblings above; a switch swaps them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked_sessions: Vec<ProviderSession>,
    /// The running session is a scheduled run's own: what the thread's conversation left behind
    /// for the next message that continues it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_aside: Option<Box<SetAside>>,
    /// A `/clear` left turns up to this one out of what providers are shown (T3's context
    /// boundary): a handoff covers only later turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_boundary: Option<TurnId>,
    /// The native session was dropped without a `/clear`: the next prompt that finds the
    /// thread's history missing from the provider carries it as "Recovered context".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recover_context: bool,
    /// The next prompt carries the thread's history as a handoff with this title, though no
    /// provider switch happened: a fork that could not branch the conversation, or history
    /// imported from before the thread ran here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_context: Option<PendingContext>,
    /// The thread this one was forked from.
    #[serde(default)]
    pub forked_from: Option<ThreadId>,
    /// The git worktree the thread works in, instead of the project's own checkout.
    #[serde(default)]
    pub worktree: Option<WorktreeRef>,
    /// How full the provider's context is, as last reported.
    #[serde(default)]
    pub context: Option<ContextUsage>,
    /// The provider's usage limit stopped the thread; cleared by the next message.
    #[serde(default)]
    pub usage_limit: Option<UsageLimit>,
    /// The goal the provider is pursuing across turns (T3's `/goal`), as it last reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<crate::goal::ProviderGoal>,
    /// Where the thread sits in the sidebar: pinned, settled or snoozed.
    #[serde(default)]
    pub shelf: Shelf,
    /// The thread's own MCP server and skill switches over the settings (T3's
    /// `toolOverrides`).
    #[serde(default, skip_serializing_if = "ToolOverrides::is_empty")]
    pub tool_overrides: ToolOverrides,
    /// A delegated task's child thread: the thread that asked for it (T3's subagent lineage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_from: Option<Delegation>,
    /// A provider's own subagent (Claude's `Agent` tool): read-only, fed by its parent's
    /// session (T3's provider-subagent thread).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_subagent: Option<ProviderSubagent>,
    /// A side chat: a thread forked beside its parent to ask questions while the parent keeps
    /// working (T3's `lineage.sideChat`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat: Option<SideChat>,
    /// A workflow's agent step runs in this thread: hidden from lists, opened from the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowLink>,
    /// Pull requests linked to the thread, watched or not (T3's thread `pullRequests`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pull_requests: Vec<PullRequestLink>,
    /// Issues linked to the thread (T3's thread `issues`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<IssueLink>,
    /// The group the thread is in, with its name and icon (T3's thread `group`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<crate::ThreadGroup>,
    pub archived: bool,
    /// What the thread's links to other threads and to the user's eyes record.
    #[serde(default)]
    pub track: ThreadTrack,
    pub created_at: Millis,
    pub updated_at: Millis,
}

/// Bookkeeping for T3's outside-agent tools: where a fork branched, the context merged back
/// into the thread and when the user last looked (`lastVisitedAt`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadTrack {
    /// With `forked_from`: the last turn copied from the source; the fork's own turns are the
    /// ones after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_base: Option<TurnId>,
    /// Context merged back from forks and side chats (T3's `merge_back` context transfers).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merges: Vec<ContextMerge>,
    /// When the user last looked at the thread; a completed turn after it makes the thread
    /// unread. `None` (an imported thread) is never unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visited_at: Option<Millis>,
    /// On a delegated task's thread: which turns still owe its parent a result.
    #[serde(default, skip_serializing_if = "TaskTurns::is_empty")]
    pub task: TaskTurns,
    /// What the thread's agent runs beside its turns.
    #[serde(default, skip_serializing_if = "BackgroundWork::is_empty")]
    pub background: BackgroundWork,
}

/// The background tasks an agent's process reports (T3's `pendingBackgroundTasks`): they end
/// with the process.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundWork {
    /// Oldest first.
    pub tasks: Vec<BackgroundTask>,
    /// The agent has ended the turn, which stays open for the tasks it waits on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_over: bool,
}

impl BackgroundWork {
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && !self.turn_over
    }
}

/// In the order a list of them shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundKind {
    Subagent,
    Command,
    Monitor,
    Task,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: BackgroundKind,
    /// What the agent calls it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The tool call that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// The turn it started in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    pub started_at: Millis,
    /// The agent goes on when it ends (`background_wait`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaited: bool,
    /// Awaited, and only the user can end it, as a sign-in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_user: bool,
}

/// The turns behind a delegated task's hand-over, beside its [`Delegation`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTurns {
    /// Messages an agent sent to the task. One that waits in a held queue when a result is
    /// handed over still owes its own, for when the queue goes on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follow_ups: Vec<TurnId>,
    /// The parent's turns that carried the latest result, newest last: more than one when the
    /// parent's agent did not start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wakes: Vec<TurnId>,
}

impl TaskTurns {
    pub fn is_empty(&self) -> bool {
        self.follow_ups.is_empty() && self.wakes.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    /// The next message that sends a prompt carries it.
    Pending,
    Consumed,
    /// Replaced by a newer merge from the same thread.
    Superseded,
}

/// T3's `merge_back` context transfer: what a fork or side chat did since it branched, handed
/// to the thread it came from with that thread's next prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMerge {
    pub id: String,
    pub source_thread_id: ThreadId,
    /// The source's turn the merge runs up to.
    pub source_turn_id: TurnId,
    /// Where the source branched: its own turns after this one are merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_turn_id: Option<TurnId>,
    pub status: MergeStatus,
    pub created_at: Millis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<Millis>,
}

/// A provider's native conversation, set aside while the thread runs on another provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderSession {
    pub provider: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_at: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// How full that conversation's context was when it was set aside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
}

/// The thread's conversation while a scheduled run has a session of its own (T3 keeps one
/// provider thread per session and finds the conversation's again, `conversationProviderThread`).
/// The fields are the thread's own of the same names.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SetAside {
    /// When the latest run took its session.
    pub since: Millis,
    /// Nobody has talked in the thread but its schedule: a message continues the latest run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_resume_at: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_fork: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked_sessions: Vec<ProviderSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_boundary: Option<TurnId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recover_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_context: Option<PendingContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<crate::goal::ProviderGoal>,
}

/// A provider and model a message or a switch asks for (T3's `ModelSelection`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSelection {
    pub provider: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub model_options: std::collections::BTreeMap<String, String>,
}

impl Thread {
    /// T3's `isListedThreadLineage`: subagents and side chats live inside their parent's view,
    /// never in thread lists or search.
    pub fn is_listed(&self) -> bool {
        self.delegated_from.is_none()
            && self.provider_subagent.is_none()
            && self.side_chat.is_none()
    }

    /// The conversation waiting behind a scheduled run's own session.
    pub fn conversation_aside(&self) -> Option<&SetAside> {
        self.set_aside.as_deref().filter(|a| !a.empty)
    }

    /// Every provider conversation the thread holds: provider, added agent and session id.
    pub fn native_sessions(&self) -> impl Iterator<Item = (ProviderKind, Option<&str>, &str)> {
        let aside = self.set_aside.as_deref();
        let running = [
            self.provider_session_id.as_deref(),
            aside.and_then(|a| a.provider_session_id.as_deref()),
        ];
        running
            .into_iter()
            .flatten()
            .map(|id| (self.provider, self.provider_instance.as_deref(), id))
            .chain(
                self.parked_sessions
                    .iter()
                    .chain(aside.into_iter().flat_map(|a| &a.parked_sessions))
                    .filter_map(|s| {
                        Some((s.provider, s.instance.as_deref(), s.session_id.as_deref()?))
                    }),
            )
    }
}

/// T3's `ThreadToolOverrides`: `true` forces a server or skill on, `false` off; a name left out
/// follows the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolOverrides {
    pub mcp_servers: std::collections::BTreeMap<String, bool>,
    pub skills: std::collections::BTreeMap<String, bool>,
}

impl ToolOverrides {
    pub fn is_empty(&self) -> bool {
        self.mcp_servers.is_empty() && self.skills.is_empty()
    }
}

/// T3's sidebar placement. Pinned threads sit on top in `pin` order; a settled thread is done
/// for now; a snoozed one stays out of the way until it wakes. A new message clears settle and
/// snooze.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    #[serde(default)]
    pub pin: Option<i64>,
    #[serde(default)]
    pub settled_at: Option<Millis>,
    #[serde(default)]
    pub snooze: Option<Snooze>,
    /// Un-settled by hand: the week without activity before auto-settle counts from here.
    #[serde(default)]
    pub unsettled_at: Option<Millis>,
    /// T3's "Auto-settle behavior: Never": a week without activity leaves it where it is.
    #[serde(default)]
    pub never_auto_settle: bool,
}

/// The workflow run and step an agent thread belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowLink {
    pub run_id: String,
    pub step: String,
}

/// T3's side chat lineage: `{parentThreadId, relationshipToParent: "fork", rootThreadId,
/// sideChat: true}`, plus what Ochre keeps to feed it the parent's context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChat {
    pub parent_thread_id: ThreadId,
    pub root_thread_id: ThreadId,
    /// The parent's latest stable turn the side chat branched from, natively or by a portable
    /// handoff of the history through it; `None` when the parent had none, so the digest is
    /// the whole context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<TurnId>,
    /// The parent's activity has not been sent to the agent yet: the first message that sends
    /// a prompt carries it.
    #[serde(default)]
    pub context_pending: bool,
    /// The title is the one given at the start, which the first message replaces.
    #[serde(default)]
    pub title_from_first_message: bool,
    /// Archived by the parent's archive, so unarchiving the parent restores it.
    #[serde(default)]
    pub archived_with_parent: bool,
}

/// Why a thread's next prompt carries its history (T3's "Fork context" and "Imported context"
/// handoffs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingContext {
    /// The conversation could not be forked natively: a portable fork (or a side chat) starts a
    /// fresh session handed the source's history.
    Fork,
    /// History from before the thread ran here, with no provider session to hold it.
    Imported,
}

/// Which parent tool call a provider's subagent thread belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSubagent {
    pub parent_thread_id: ThreadId,
    /// The parent's `Agent` tool call.
    pub tool_use_id: String,
    /// The provider's id for the subagent's conversation (Codex), by which a later session knows
    /// it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
}

/// An issue linked to a thread (T3's `ThreadIssueLink`): tracker-level identity with the host
/// always written, since a link outlives the binding that supplied the default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLink {
    /// `github`, `linear` or `jira`.
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub key: String,
    /// The project the issue is read through.
    pub project_id: ProjectId,
    pub url: String,
    /// `manual` or `agent`.
    pub source: String,
    pub linked_at: Millis,
    /// As the tracker named the issue when it was linked.
    pub display_key: String,
    pub title: String,
}

impl IssueLink {
    /// T3's `threadIssueKeyOf`: the same issue linked through two projects compares equal, and
    /// so does `eng-7` with `ENG-7` (older links may hold either).
    pub fn identity(&self) -> String {
        issue_identity(&self.tracker, &self.host, &self.scope, &self.key)
    }
}

pub fn issue_identity(tracker: &str, host: &str, scope: &str, key: &str) -> String {
    format!(
        "{tracker}\0{}\0{}\0{}",
        host.trim().to_lowercase(),
        scope.trim().to_lowercase(),
        key.trim().to_lowercase()
    )
}

/// A pull request linked to a thread (T3's `ThreadPullRequestLink`), with its watch while one
/// runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestLink {
    pub url: String,
    pub host: String,
    /// `owner/name`.
    pub repository: String,
    pub number: u64,
    pub linked_at: Millis,
    /// The last read: open, closed or merged, and its title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<PullRequestWatch>,
    /// The last watch, so watching again does not repeat news it told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_watch: Option<PullRequestWatch>,
}

impl PullRequestLink {
    /// The watch holds the thread's completion (T3's awaited pull request watch task): while
    /// checks may still run, until it ends when the agent acts on it itself, and until a merge
    /// is read.
    pub fn watch_holds(&self) -> bool {
        self.watch.as_ref().is_some_and(|w| {
            w.checks_pending != Some(false)
                || w.until_merged
                || self.state.as_deref() == Some("merged")
        })
    }
}

/// What a pull request watch has told its thread (T3's `ThreadPullRequestWatch`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PullRequestWatch {
    pub started_at: Millis,
    pub head_sha: Option<String>,
    pub failed_checks: Vec<String>,
    pub passed: bool,
    pub passed_checks: Vec<String>,
    pub owed_checks: Vec<String>,
    pub awaiting_approval: Vec<String>,
    pub approval_announced: bool,
    pub remarks_through: Millis,
    pub remark_ids: Vec<String>,
    pub conflicting: bool,
    pub rebase_required: Option<bool>,
    /// Comment-only wakes in a row.
    pub wakes: u32,
    pub awaiting_baseline: Option<WatchBaseline>,
    pub checks_awaited_since: Option<Millis>,
    pub checks_pending: Option<bool>,
    /// T3's `until: "merged"`: the thread stays working until the pull request ends, not only
    /// until checks finish.
    pub until_merged: bool,
    /// On an ended watch: when Stop ended it, which its agent is told with its next message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<Millis>,
}

/// What the watch's first read records without waking (T3's `awaitingBaseline`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchBaseline {
    All,
    Checks,
}

/// Why a message woke the thread (T3's message `notification`): a pull request watch's news, a
/// delegated task's result or question ([`crate::task_news`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// `failed`, `completed` or `updated`; a delegated task's also `cancelled`, `interrupted` or
    /// `question`.
    pub outcome: String,
    pub summary: String,
    /// The watched pull requests it reports on.
    #[serde(default)]
    pub pull_requests: Vec<NotifiedPullRequest>,
    /// The delegated task it tells of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<NotifiedTask>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifiedTask {
    /// The child thread that runs it.
    pub thread_id: ThreadId,
    #[serde(default)]
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifiedPullRequest {
    pub host: String,
    pub repository: String,
    pub number: u64,
    #[serde(default)]
    pub watch_ended: bool,
}

/// Where a delegated task's result goes (T3's delegated completion delivery).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delegation {
    pub parent_thread_id: ThreadId,
    /// `false` while a `wait` call is to hand the result over itself.
    #[serde(default = "yes")]
    pub wake: bool,
    /// The result reached the parent, by a wake or by reading it.
    #[serde(default)]
    pub delivered: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snooze {
    /// When it wakes; `None` snoozes indefinitely.
    pub until: Option<Millis>,
    /// When it was snoozed: only a question asked or a failure after this wakes it early.
    #[serde(default)]
    pub at: Option<Millis>,
}

impl Shelf {
    pub fn pinned(&self, order: i64) -> Shelf {
        Shelf {
            pin: Some(order),
            settled_at: None,
            // T3: pinning wakes a snoozed thread.
            snooze: None,
            ..self.clone()
        }
    }

    pub fn unpinned(&self) -> Shelf {
        Shelf {
            pin: None,
            ..self.clone()
        }
    }

    /// Settling ends a snooze and takes the thread off the pinned list.
    pub fn settled(&self, now: Millis) -> Shelf {
        Shelf {
            pin: None,
            settled_at: Some(now),
            snooze: None,
            unsettled_at: None,
            never_auto_settle: self.never_auto_settle,
        }
    }

    pub fn unsettled(&self, now: Millis) -> Shelf {
        Shelf {
            settled_at: None,
            unsettled_at: Some(now),
            ..self.clone()
        }
    }

    pub fn snoozed(&self, until: Option<Millis>, now: Millis) -> Shelf {
        Shelf {
            settled_at: None,
            snooze: Some(Snooze {
                until,
                at: Some(now),
            }),
            ..self.clone()
        }
    }

    pub fn woken(&self) -> Shelf {
        Shelf {
            snooze: None,
            ..self.clone()
        }
    }

    /// Snoozed and not yet due at `now`.
    pub fn sleeping(&self, now: Millis) -> bool {
        self.snooze
            .as_ref()
            .is_some_and(|s| s.until.is_none_or(|at| at > now))
    }
}

/// Tokens in the provider's context (T3's context meter).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: u64,
    /// The model's context window, when the provider reported it.
    pub window: Option<u64>,
    pub at: Millis,
    /// How long the provider keeps the prompt cached (Claude: an hour or five minutes).
    #[serde(default)]
    pub cache_ttl_ms: Option<u64>,
}

/// Why Ochre compacted an idle thread (T3's `idleCompaction` on the message).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdleCompaction {
    /// "When you return": before the next message.
    OnReturn,
    /// "Before the cache expires": on its own, just before the prompt cache lapses.
    BeforeCacheExpires,
}

/// A usage limit the provider hit (T3's "Usage limit reached").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageLimit {
    /// When the limit resets, if known.
    pub reset_at: Option<Millis>,
    /// Which limit, e.g. "5-hour".
    pub label: String,
    /// Continue the thread on its own at `reset_at` (T3's "Resume at reset").
    pub auto_resume: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum TurnStatus {
    /// Committed, waiting for the provider to start (or behind another turn).
    Queued,
    Running,
    Completed,
    Interrupted,
    Failed {
        message: String,
    },
}

impl Turn {
    /// A snapshot was taken before the turn, of the thread's folder or of one of its other
    /// repositories.
    pub fn has_checkpoint(&self) -> bool {
        self.checkpoint_before.is_some()
            || self.folder_checkpoints.iter().any(|c| c.before.is_some())
    }

    /// The turn finished with snapshots to compare, of the folder or of any repository.
    pub fn has_checkpoints(&self) -> bool {
        (self.checkpoint_before.is_some() && self.checkpoint_after.is_some())
            || self
                .folder_checkpoints
                .iter()
                .any(|c| c.before.is_some() && c.after.is_some())
    }
}

impl TurnStatus {
    pub fn is_open(&self) -> bool {
        matches!(self, TurnStatus::Queued | TurnStatus::Running)
    }
}

/// A turn's result as data: the JSON Schema it was asked to match and the value an agent
/// submitted for it with `submit_output`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<Millis>,
}

impl TurnOutput {
    pub fn is_empty(&self) -> bool {
        self.schema.is_none() && self.value.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub id: TurnId,
    pub thread_id: ThreadId,
    pub status: TurnStatus,
    pub created_at: Millis,
    pub started_at: Option<Millis>,
    pub ended_at: Option<Millis>,
    /// Workspace snapshot taken right before the provider started the turn.
    #[serde(default)]
    pub checkpoint_before: Option<CheckpointRef>,
    /// Workspace snapshot taken after the turn ended.
    #[serde(default)]
    pub checkpoint_after: Option<CheckpointRef>,
    /// Snapshots of the thread's other repositories, taken around the turn as the turn's own
    /// folder is (T3's per-repository checkpoints).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folder_checkpoints: Vec<FolderCheckpoint>,
    /// The folder `checkpoint_before` and `checkpoint_after` are of, once the thread has moved
    /// to another one (T3's checkpoint scope `cwd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_root: Option<String>,
    /// The provider's id for the last message of this turn; a rollback resumes there.
    #[serde(default)]
    pub provider_cursor: Option<String>,
    /// Steers Stop or a failure ended this turn on before the agent confirmed reading them
    /// (T3's `cancelled` user message).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancelled_steers: Vec<ItemId>,
    /// The result the turn was asked to return as data, and what it returned (T3's run
    /// `outputSchema` and `output`).
    #[serde(default, skip_serializing_if = "TurnOutput::is_empty")]
    pub output: TurnOutput,
    /// Ochre started this turn itself to resume work a restart cut short.
    #[serde(default)]
    pub continuation: bool,
    /// Queued behind another turn and not yet handed to the provider (T3's queued message).
    #[serde(default)]
    pub waiting: bool,
    /// A waiting turn that stays put until the user resumes the queue (after Stop or a failure).
    #[serde(default)]
    pub held: bool,
    /// Where a waiting message stands in the queue after a reorder (T3's queue reorder); the
    /// messages never reordered follow, in send order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_order: Option<i64>,
    /// The turn is an idle compaction (its message is `/compact`).
    #[serde(default)]
    pub idle_compaction: Option<IdleCompaction>,
    /// A scheduled task's run started this turn (T3's message `scheduledTaskId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_task_id: Option<String>,
    /// A pull request watch's wake sent this turn's message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification: Option<Notification>,
    /// The turn ran in a scheduled run's session of its own, not in the thread's conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_session: bool,
    /// The provider that ran the turn, set when it was handed over (T3's run `providerInstanceId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instance: Option<String>,
    /// The provider, model and options the turn was sent with, for the divider T3 shows where a
    /// message changed the model or its effort (T3's run `modelSelection`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<ProviderSelection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ItemKind {
    UserMessage {
        text: String,
    },
    AssistantText {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        /// The provider's tool-call id, scoped to this thread.
        call_id: String,
        name: String,
        input: Value,
        output: Option<String>,
        is_error: bool,
    },
    Error {
        message: String,
    },
    /// A plan the agent proposed in plan mode (Claude's `ExitPlanMode`), as Markdown.
    ProposedPlan {
        markdown: String,
    },
    /// The provider summarized the conversation to free context (T3's compaction row).
    Compaction {
        before: Option<u64>,
        after: Option<u64>,
        running: bool,
        /// T3's "Context compaction failed" (with the reason) or "stopped".
        #[serde(default)]
        failed: Option<String>,
        #[serde(default)]
        stopped: bool,
    },
    /// The provider is retrying a failed request (T3's superseded-attempt row): one row per
    /// turn that its attempts update and the turn's end settles.
    ProviderRetry {
        attempt: u32,
        #[serde(default)]
        max_attempts: Option<u32>,
        #[serde(default)]
        delay_ms: Option<u64>,
        status: RetryStatus,
        /// What the provider said failed, such as "Claude API server error.".
        message: String,
    },
    /// The thread started a fresh provider session here (T3's "New session" divider).
    NewSession,
    /// A system notice in the turn, e.g. T3's "Native fork failed".
    Notice {
        title: String,
        message: String,
    },
    /// Ochre's own news for the agent, written into its running turn. What starts a turn is a
    /// `UserMessage` whose turn carries the notification.
    NoticeMessage {
        text: String,
        notification: Notification,
    },
    /// An MCP server the agent could not use without a sign-in (T3's `mcpSignIn` notice).
    McpSignIn {
        server: String,
        status: McpSignInStatus,
    },
    /// Why a turn was interrupted (T3's `run_interrupt_result`); part of the history a handoff
    /// carries, not a row of its own.
    Interrupt {
        message: String,
    },
    /// The history a new provider session was handed ahead of this turn's message (T3's
    /// `handoff` turn item); its id is the handoff's id.
    Handoff {
        handoff: Box<crate::handoff::ContextHandoff>,
    },
    /// An agent asks the user for a secret in a private card (T3's `secret_request` item). The
    /// value never enters the thread; only the card's status does.
    SecretRequest {
        label: String,
        reason: String,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        placeholder: Option<String>,
        /// Saved as files the agent's commands read, instead of a one-use `secret_ref`.
        #[serde(default)]
        file: bool,
        /// Several values in one card, each a file.
        #[serde(default)]
        fields: Vec<SecretField>,
        status: SecretStatus,
    },
}

/// Where a provider retry stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RetryStatus {
    Running,
    /// A later request went through.
    Recovered,
    /// The retries ran out and the turn failed.
    Failed,
    /// The turn was stopped while retrying.
    Stopped,
}

/// One value of a several-value secret card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretField {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub placeholder: Option<String>,
    /// `false` shows the typed value, e.g. an email.
    #[serde(default = "yes")]
    pub secret: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretStatus {
    Pending,
    Saved,
    Declined,
    /// The run ended, the wait timed out, or Ochre restarted with the card open.
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub kind: ItemKind,
    pub created_at: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum RequestKind {
    /// The agent asks to use a tool.
    ToolApproval {
        tool_name: String,
        input: Value,
        /// Whether the provider can remember the approval for the rest of the session
        /// (T3's "Always allow this session"). Requests saved before this existed offer it.
        #[serde(default = "session_grant_default", skip_serializing_if = "is_true")]
        session_grant: bool,
    },
    /// The agent asks the user questions and waits for answers (Claude's `AskUserQuestion`).
    Questions { questions: Vec<Question> },
}

fn session_grant_default() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    /// Suggested answers; the user may also type their own.
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
    /// What the answer field starts with (Pi's editor dialog prefill).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_answer: Option<String>,
    /// The fewest options a multi-select answer must pick; typed text does not stand in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_selections: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "kebab-case")]
pub enum RequestDecision {
    Allow,
    /// Allow, and let the provider remember it for the rest of the session (T3's
    /// `acceptForSession`): Claude's session permission update, Codex `acceptForSession`, an
    /// ACP `allow_always` option, Pi's per-session confirmations.
    AllowSession,
    Deny {
        message: Option<String>,
    },
    /// Answers to a [`RequestKind::Questions`] request: question text -> answer. Several
    /// choices for a multi-select question are joined with ", ".
    Answer {
        answers: std::collections::BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: RequestId,
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    /// The provider's own request id; passed back unchanged.
    pub native_id: String,
    pub kind: RequestKind,
    pub decision: Option<RequestDecision>,
    pub created_at: Millis,
}

impl ItemKind {
    /// The output of a command's row while it goes on after its turn (Codex).
    pub const RUNS_IN_BACKGROUND: &'static str = "Running in the background.";

    pub fn runs_in_background(&self) -> bool {
        matches!(self, ItemKind::ToolCall { output: Some(text), input, .. }
            if text == Self::RUNS_IN_BACKGROUND && input["run_in_background"] == true)
    }
}

impl Request {
    /// The start of the `native_id` of a question the agent does not wait on: it goes on, and
    /// the answer is a message to it (T3's `responseMode: "message"`).
    pub const BY_MESSAGE: &'static str = "async:";

    pub fn by_message(&self) -> bool {
        self.native_id.starts_with(Self::BY_MESSAGE)
    }
}

/// How a sign-in to an MCP server stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum McpSignInStatus {
    Needed,
    SignedIn,
    Failed { message: String },
}

/// What a thread is doing right now, derived from its turns and requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThreadActivity {
    Idle,
    Running,
    /// A turn is open and waits on at least one pending request.
    WaitingOnRequest,
}

/// A workspace snapshot stored as a commit at a hidden git ref (ADR-014).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRef {
    pub ref_name: String,
    pub commit: String,
    pub tree: String,
}

/// The snapshots of one repository around a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderCheckpoint {
    /// The repository's folder on disk.
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<CheckpointRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<CheckpointRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckpointPhase {
    Before,
    After,
}

/// A git worktree created for a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRef {
    pub path: String,
    pub branch: String,
    pub base_ref: String,
    /// The thread's folder when its project spans several repositories (T3's task folder); `path`
    /// is then where the project folder sits inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_folder: Option<TaskFolder>,
}

/// T3's `TaskFolder`: the folder a worktree thread of a multi-repository project works in, the
/// project folder and each chosen repository at the same relative places, every repository on
/// the thread's branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskFolder {
    pub root: String,
    /// The project folder this was laid out from.
    pub project_root: String,
    /// The folder `root` stands in for: a path below it sits at the same place below `root`.
    pub anchor: String,
    /// False when the project folder is not a repository: `WorktreeRef::path` then links to its
    /// files.
    pub project_is_worktree: bool,
    pub repositories: Vec<TaskFolderRepository>,
}

/// A tracked repository's own worktree inside a thread's task folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskFolderRepository {
    /// The tracked folder's path, as the project stores it.
    pub repository_path: String,
    pub worktree_path: String,
    pub name: String,
}
