//! An ACP agent's own sessions as the Agents page lists them.

use ochre_core::{ProjectId, ThreadId};
use serde::{Deserialize, Serialize};

/// One of the agent's sessions (`session/list`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeSession {
    pub session_id: String,
    pub cwd: String,
    pub title: Option<String>,
    pub updated_at: Option<String>,
    /// The Ochre thread it was imported as.
    pub thread_id: Option<ThreadId>,
}

/// What the agent can do with its sessions (T3's `nativeSessions` flags).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCapabilities {
    pub list: bool,
    pub load: bool,
    pub delete: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionPage {
    pub sessions: Vec<NativeSession>,
    pub next_cursor: Option<String>,
    pub capabilities: SessionCapabilities,
}

/// `acp_sessions`: one page of the agent's sessions in a project's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListParams {
    pub id: String,
    pub project: ProjectId,
    #[serde(default)]
    pub cursor: Option<String>,
}

/// `acp_session_import`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportParams {
    pub id: String,
    pub project: ProjectId,
    pub session: NativeSession,
}

/// The thread a session became, and whether this call made it (not an earlier import).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Imported {
    pub thread_id: ThreadId,
    pub imported: bool,
}

/// `acp_session_delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteParams {
    pub id: String,
    pub project: ProjectId,
    pub session_id: String,
}
