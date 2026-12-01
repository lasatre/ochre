//! Provider adapters. An adapter turns a provider's native protocol into adapter-neutral
//! [`SessionOutput`]s and takes [`SessionInput`]s; orchestration never sees provider names
//! beyond picking the adapter (docs/internals/03_providers.md).

pub mod acp;
pub mod attachments;
pub mod claude;

use ochre_core::{
    CheckpointPhase, CheckpointRef, Item, ItemId, PermissionMode, ProviderKind, Request,
    RequestDecision, ThreadId, TurnId, TurnStatus,
};
use std::path::PathBuf;
use tokio::sync::mpsc;

/// What a provider declares it supports. Orchestration and UI read these, never the kind.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Capabilities {
    pub permission_modes: &'static [PermissionMode],
    pub interrupt: bool,
    pub resume: bool,
    /// The conversation can be rewound to the end of an earlier turn, or branched from it.
    pub rollback: bool,
    /// A message can join the running turn (T3's steer).
    pub steer: bool,
}

pub fn capabilities(kind: ProviderKind) -> Capabilities {
    match kind {
        ProviderKind::ClaudeCode => claude::CAPABILITIES,
        ProviderKind::OpenCode => acp::CAPABILITIES,
        ProviderKind::Codex => Capabilities {
            permission_modes: &[PermissionMode::Supervised],
            interrupt: false,
            resume: false,
            rollback: false,
            steer: false,
        },
    }
}

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub thread_id: ThreadId,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub model_options: std::collections::BTreeMap<String, String>,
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
}

/// A provider's slash commands and skills (Claude Code's `init`).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Catalog {
    pub commands: Vec<String>,
    pub skills: Vec<String>,
}

#[derive(Debug)]
pub enum SessionInput {
    Turn {
        turn_id: TurnId,
        text: String,
    },
    Interrupt {
        turn_id: TurnId,
    },
    Answer {
        native_id: String,
        decision: RequestDecision,
    },
    /// A message for the running turn.
    Steer {
        turn_id: TurnId,
        text: String,
    },
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionOutput {
    SessionId(String),
    /// The provider's slash commands and skills, as its session reported them.
    Catalog(Catalog),
    /// Tokens in the context now, and the model's window when reported.
    ContextUsage {
        used: u64,
        window: Option<u64>,
    },
    /// How long the provider keeps the prompt cached, from the latest request.
    CacheTtl(u64),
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
    Item(Item),
    Request(Request),
    TurnFinished {
        turn_id: TurnId,
        status: TurnStatus,
    },
    Checkpoint {
        turn_id: TurnId,
        phase: CheckpointPhase,
        checkpoint: CheckpointRef,
    },
    /// The provider's id for the turn's last message; sent before `TurnFinished`.
    TurnCursor {
        turn_id: TurnId,
        cursor: String,
    },
    /// A provider's own subagent, by the parent tool call that runs it (T3's provider-native
    /// subagent).
    Subagent {
        tool_use_id: String,
        event: SubagentEvent,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SubagentEvent {
    /// `prompt_item` is minted here, so the prompt sorts before the subagent's own items.
    Started {
        title: String,
        prompt: String,
        prompt_item: ItemId,
    },
    /// One of its items, recorded again as it changes (a tool call gets its result).
    Item {
        id: ItemId,
        kind: ochre_core::ItemKind,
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
/// [`crate::checkpoints::capture`], so queued turns line up behind the capture (ADR-014).
///
/// Starts a session task for the provider. The task ends when `Stop` arrives, the input channel
/// closes or the process exits; open turns are finished before it ends.
pub fn spawn(
    kind: ProviderKind,
    config: SessionConfig,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> Result<mpsc::UnboundedSender<SessionInput>, String> {
    match kind {
        ProviderKind::ClaudeCode => Ok(claude::spawn(config, out)),
        ProviderKind::OpenCode => {
            let profile = acp_profile(kind, config.permission_mode).unwrap_or_default();
            Ok(acp::spawn(config, profile, out))
        }
        ProviderKind::Codex => Err("Codex is not supported yet in Ochre.".into()),
    }
}

/// How an ACP agent is launched and set up for a permission mode; `None` for providers that are
/// not ACP agents.
pub fn acp_profile(kind: ProviderKind, _mode: PermissionMode) -> Option<acp::Profile> {
    match kind {
        ProviderKind::OpenCode => Some(acp::Profile {
            args: vec!["acp".into()],
            ..Default::default()
        }),
        ProviderKind::ClaudeCode | ProviderKind::Codex => None,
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
