//! Pull request page data the issues and settings closures share.

/// GitHub's reaction kinds in the order its picker lists them.
use serde::{Deserialize, Serialize};

use crate::github::PrState;

pub const REACTION_ORDER: [&str; 8] = [
    "+1", "-1", "laugh", "hooray", "confused", "heart", "rocket", "eyes",
];

/// One kind of reaction on a subject.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Reaction {
    pub content: String,
    pub count: u64,
    /// Logins of who reacted, in the order the host listed them (the tooltip's names).
    pub actors: Vec<String>,
    /// The id of the viewer's own, when they reacted.
    pub mine: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadComment {
    /// The REST id, for reacting (`review-comment:<id>`).
    pub id: Option<u64>,
    pub author: Option<String>,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: String,
    pub path: String,
    pub line: Option<u64>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub comments: Vec<ThreadComment>,
    /// Where the rest of the thread's comments begin, when it has more than one page.
    pub next_comments_cursor: Option<String>,
}

/// The stack a pull request belongs to (GitHub's stacked pull requests).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stack {
    pub number: u64,
    pub base: String,
    /// Bottom to top.
    pub layers: Vec<StackLayer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StackLayer {
    pub number: u64,
    pub head_branch: String,
    pub head_sha: Option<String>,
    pub state: PrState,
    pub is_draft: bool,
}
