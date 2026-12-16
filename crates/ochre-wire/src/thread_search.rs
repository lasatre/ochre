//! What a search over threads asks and answers (the scoring stays with the host that holds the
//! messages).

use ochre_core::{Millis, ProjectId, ThreadId};
use serde::{Deserialize, Serialize};

pub const QUERY_MIN: usize = 2;
pub const QUERY_MAX: usize = 200;
pub const LIMIT_MAX: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Title,
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Match {
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_created_at: Option<Millis>,
}

/// `thread_search`'s arguments: the threads of any of `projects` (all when empty).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchParams {
    pub query: String,
    #[serde(default)]
    pub projects: Vec<ProjectId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matches {
    pub matches: Vec<Match>,
}
