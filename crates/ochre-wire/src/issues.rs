//! The neutral issue types the issues page and the settings share (T3's issue tracker contract).

use serde::{Deserialize, Serialize};

pub const GITHUB: &str = "github";
pub const GITLAB: &str = "gitlab";
pub const FORGEJO: &str = "forgejo";
pub const AZURE: &str = "azure-devops";
pub const LINEAR: &str = "linear";
pub const JIRA: &str = "jira";

fn is_false(b: &bool) -> bool {
    !*b
}

/// A person or an integration (T3's `PullRequestActor`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Actor {
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub is_bot: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Label {
    pub name: String,
    pub color: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    #[default]
    Open,
    Closed,
}

/// Where an issue stands: the tracker's own name for the state, and its category.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub category: Category,
    pub name: String,
    pub close_reason: Option<String>,
}

impl State {
    pub fn open(name: &str) -> State {
        State {
            category: Category::Open,
            name: name.to_owned(),
            close_reason: None,
        }
    }

    pub fn closed(name: &str, reason: Option<&str>) -> State {
        State {
            category: Category::Closed,
            name: name.to_owned(),
            close_reason: reason.map(str::to_owned),
        }
    }
}

/// One row of a listing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Summary {
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub key: String,
    /// How the tracker writes the key for people: `#123`, `ENG-123`.
    pub display_key: String,
    pub title: String,
    pub url: String,
    pub author: Option<Actor>,
    pub state: State,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
    pub assignees: Vec<Actor>,
    pub labels: Vec<Label>,
    pub comment_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Comment {
    pub id: String,
    pub author: Option<Actor>,
    pub body: String,
    pub created_at: String,
    pub url: Option<String>,
    /// Hidden from the customer: a Jira Service Management internal note.
    #[serde(skip_serializing_if = "is_false")]
    pub internal: bool,
    /// Absent from a tracker with no reactions, which differs from none on this comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reactions: Option<Vec<crate::github_pr::Reaction>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventRef {
    pub repository: String,
    pub number: u64,
    /// `issue` or `pull-request`.
    pub kind: String,
    pub url: String,
}

/// Something that happened to an issue that nobody wrote words for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    pub id: String,
    /// `closed`, `reopened`, `labeled`, `unlabeled`, `assigned`, `unassigned`, `renamed`,
    /// `referenced`, `state-changed`.
    pub kind: String,
    pub actor: Option<Actor>,
    pub created_at: String,
    pub detail: Option<String>,
    pub reference: Option<EventRef>,
}

/// A change request the tracker says closes or mentions the issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkedPullRequest {
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub is_draft: bool,
    pub closes_issue: bool,
}

/// What a tracker can do at all, so a surface never offers an action that would fail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    pub create: bool,
    pub edit: bool,
    pub comment: bool,
    pub labels: bool,
    pub assignees: bool,
    pub linked_pull_requests: bool,
    pub events: bool,
    pub search: bool,
    pub internal_comments: bool,
    /// Reactions can be read and written on the issue and its comments.
    pub reactions: bool,
}

/// What the signed-in account may do with this issue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewerPermissions {
    pub set_state: bool,
    pub comment: bool,
    pub edit: bool,
    pub labels: bool,
    pub assignees: bool,
}

impl Default for ViewerPermissions {
    fn default() -> Self {
        ViewerPermissions::everything()
    }
}

impl ViewerPermissions {
    pub fn everything() -> Self {
        ViewerPermissions {
            set_state: true,
            comment: true,
            edit: true,
            labels: true,
            assignees: true,
        }
    }
}

/// An issue with its first page of conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    #[serde(flatten)]
    pub summary: Summary,
    pub project_id: String,
    pub project_title: String,
    /// False for an issue outside every project's scope: read-only through Ochre.
    pub writable: bool,
    pub capabilities: Capabilities,
    pub viewer_permissions: ViewerPermissions,
    /// Every state the issue can be in, in the tracker's workflow order. Empty: it cannot change.
    pub states: Vec<State>,
    pub viewer: Option<String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reactions: Option<Vec<crate::github_pr::Reaction>>,
    pub comments: Vec<Comment>,
    /// A new comment here is an internal note unless its audience is public.
    #[serde(skip_serializing_if = "is_false")]
    pub comment_audiences: bool,
    /// Where older comments carry on; `None` once the conversation is whole.
    pub comments_cursor: Option<String>,
    pub events: Vec<Event>,
    pub linked_pull_requests: Vec<LinkedPullRequest>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentsPage {
    pub comments: Vec<Comment>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<Summary>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub key: String,
    pub display_key: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub display_key: String,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LabelCandidate {
    pub name: String,
    pub color: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssigneeCandidate {
    #[serde(flatten)]
    pub actor: Actor,
    /// How the tracker addresses this person on a write.
    pub id: String,
}

/// The labels and people a scope offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Candidates {
    pub labels: Vec<LabelCandidate>,
    pub assignees: Vec<AssigneeCandidate>,
    /// `assignees` is incomplete, and the tracker searches the rest by a query.
    pub assignee_search: bool,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListState {
    All,
    #[default]
    Open,
    Closed,
}

impl ListState {
    pub fn parse(s: &str) -> Option<ListState> {
        match s {
            "all" => Some(Self::All),
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Involvement {
    #[default]
    All,
    Assigned,
    Authored,
    Mentioned,
}

impl Involvement {
    pub fn parse(s: &str) -> Option<Involvement> {
        match s {
            "all" => Some(Self::All),
            "assigned" => Some(Self::Assigned),
            "authored" => Some(Self::Authored),
            "mentioned" => Some(Self::Mentioned),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Updated,
    Created,
}

pub mod connections;
pub mod prefs;
pub mod service;

/// The present fields are written; `labels` and `assignees` are the whole set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    pub title: Option<String>,
    pub body: Option<String>,
    pub labels: Option<Vec<String>>,
    pub assignees: Option<Vec<String>>,
}
