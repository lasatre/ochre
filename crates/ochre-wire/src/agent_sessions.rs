//! Claude Code history a scan finds on the host and an import brings in (T3's `agentSessions`).

use ochre_core::{ProjectId, ProviderKind};
use serde::{Deserialize, Serialize};

/// A project's git identity (T3's `AgentSessionProjectGit`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionGit {
    /// `host/owner/repo`, one spelling for every way of writing the remote.
    pub remote_key: Option<String>,
    /// `owner/repo` as the remote writes it.
    pub repository: Option<String>,
}

/// A folder the user worked in with an agent (T3's `AgentSessionProjectCandidate`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionCandidate {
    pub path: String,
    /// The folder's name.
    pub title: String,
    /// The Ochre project of this folder, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    pub sources: Vec<ProviderKind>,
    pub thread_count: usize,
    /// ISO time of the newest transcript.
    pub last_active_at: Option<String>,
    pub already_imported: bool,
    pub git: Option<AgentSessionGit>,
}

/// What a scan found (T3's `AgentSessionScanResult`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionScan {
    pub candidates: Vec<AgentSessionCandidate>,
    pub scanned_at: String,
    /// A limit stopped the scan before it saw everything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// What an import did (T3's `AgentSessionImportResult`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionImport {
    pub imported_count: usize,
    /// Sessions that could not be imported: unreadable, changed while read, over a limit.
    pub skipped_count: usize,
}

/// `agent_sessions_import`: a project's sessions, for the folder the scan showed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportParams {
    pub project_id: ProjectId,
    #[serde(default)]
    pub expected_root: Option<String>,
}
