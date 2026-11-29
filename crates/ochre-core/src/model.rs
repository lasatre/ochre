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
    /// Not supported yet; kept so stored threads keep decoding.
    Codex,
    /// OpenCode over the Agent Client Protocol (`opencode acp`).
    OpenCode,
}

impl ProviderKind {
    /// Providers Ochre can run today, in picker order.
    pub const SUPPORTED: [ProviderKind; 2] = [ProviderKind::ClaudeCode, ProviderKind::OpenCode];

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "Claude Code",
            ProviderKind::Codex => "Codex",
            ProviderKind::OpenCode => "OpenCode",
        }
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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub provider: ProviderKind,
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
    pub archived: bool,
    pub created_at: Millis,
    pub updated_at: Millis,
}

/// Tokens in the provider's context (T3's context meter).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: u64,
    /// The model's context window, when the provider reported it.
    pub window: Option<u64>,
    pub at: Millis,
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

impl TurnStatus {
    pub fn is_open(&self) -> bool {
        matches!(self, TurnStatus::Queued | TurnStatus::Running)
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
    /// The provider's id for the last message of this turn; a rollback resumes there.
    #[serde(default)]
    pub provider_cursor: Option<String>,
    /// Ochre started this turn itself to resume work a restart cut short.
    #[serde(default)]
    pub continuation: bool,
    /// Queued behind another turn and not yet handed to the provider (T3's queued message).
    #[serde(default)]
    pub waiting: bool,
    /// A waiting turn that stays put until the user resumes the queue (after Stop or a failure).
    #[serde(default)]
    pub held: bool,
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
    },
    /// The thread started a fresh provider session here (T3's "New session" divider).
    NewSession,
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
    ToolApproval { tool_name: String, input: Value },
    /// The agent asks the user questions and waits for answers (Claude's `AskUserQuestion`).
    Questions { questions: Vec<Question> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    /// Suggested answers; the user may also type their own.
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckpointPhase {
    Before,
    After,
}

/// A git worktree created for a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRef {
    pub path: String,
    pub branch: String,
    pub base_ref: String,
}
