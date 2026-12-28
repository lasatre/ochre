//! T3's git actions as a client sees them: the status the actions control decides from, the
//! stacked actions with their progress and result, and the follow-up a completed one offers.

use serde::{Deserialize, Serialize};

use crate::forge::ForgeKind;
use crate::github::PullRequest;

/// What the git actions control shows (T3's local and remote status together).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcsStatus {
    pub is_repo: bool,
    pub local: crate::git::LocalStatus,
    pub has_upstream: bool,
    pub ahead: u64,
    pub behind: u64,
    /// Commits on the branch that the default branch lacks.
    pub ahead_of_default: Option<u64>,
    /// The "Changes" row: the branch against its base, or uncommitted work.
    pub changes: Option<BranchChanges>,
    pub pr: Option<PullRequest>,
    /// The source-control host the primary remote is on (where Ochre opens change requests),
    /// `None` when it is on none Ochre knows.
    pub forge: Option<ForgeKind>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchChanges {
    /// What the totals compare against; `None` for uncommitted work.
    pub base_ref: Option<String>,
    pub insertions: u64,
    pub deletions: u64,
    /// Each file's counts, for T3's breakdown by kind.
    pub files: Vec<crate::git::ChangedFile>,
}

/// T3's `GitStackedAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackedAction {
    Commit,
    Push,
    CreatePr,
    CommitPush,
    CommitPushPr,
}

/// A step of a stacked action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Branch,
    Commit,
    Push,
    Pr,
}

/// What an action reports while it runs (T3's `GitActionProgressEvent`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionProgress {
    Started { phases: Vec<Phase> },
    Phase { phase: Phase, label: String },
    HookStarted { hook: String },
    HookOutput { text: String },
    HookFinished { hook: String },
}

/// A request to run an action.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackedRequest {
    pub commit_message: Option<String>,
    pub feature_branch: bool,
    /// Only these files; every change when `None`.
    pub files: Option<Vec<String>>,
    /// The branch the user was shown; nothing is done when another is checked out by now.
    #[serde(default)]
    pub expected_branch: Option<String>,
}

/// What a completed action did, and T3's summary of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    pub created_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub commit_subject: Option<String>,
    pub pushed_branch: Option<String>,
    pub upstream_branch: Option<String>,
    pub pr: Option<PullRequest>,
    /// `created` or `opened_existing` when a pull request step ran.
    pub pr_status: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub cta: Cta,
}

/// The follow-up a completed action offers (T3's toast CTA).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cta {
    #[default]
    None,
    OpenPr {
        label: String,
        url: String,
    },
    RunAction {
        label: String,
        action: StackedAction,
    },
}

/// A failed action: the step it failed in and a branch it had already made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionError {
    pub phase: Option<Phase>,
    pub message: String,
    pub created_branch: Option<String>,
}

impl StackedAction {
    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitPush | Self::CommitPushPr)
    }
    pub fn opens_pr(self) -> bool {
        matches!(self, Self::CreatePr | Self::CommitPushPr)
    }
}

impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

// ---- Method parameters and answers ------------------------------------------------------------

use crate::workspace::Root;

/// `vcs_status`: the checkout `root` names; `remote` also fetches the upstream and looks up the
/// pull request. A host setting may then pull a clean, behind branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusParams {
    pub root: Root,
    #[serde(default)]
    pub remote: bool,
    /// The last answer will do if Git's own files did not change since and, with `remote`, its
    /// pull request need not be looked up again. Edited files then do not show until the next
    /// full read.
    #[serde(default)]
    pub unless_changed: bool,
}

/// `git_action_run`: one of T3's stacked actions in the checkout `root` names. Its steps arrive as
/// `Push::Progress` with an [`ActionProgress`] each; a failure answers code `git-action`, whose
/// `data` is the [`ActionError`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRunParams {
    pub root: Root,
    #[serde(default)]
    pub thread_id: Option<ochre_core::ThreadId>,
    pub action: StackedAction,
    pub request: StackedRequest,
}

/// `vcs_publish`: a new repository for the checkout, then its remote and a push.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishParams {
    pub root: Root,
    pub provider: ForgeKind,
    pub owner: String,
    pub name: String,
    pub private: bool,
    pub remote: String,
    pub ssh: bool,
}

/// `vcs_publish`'s answer: the repository made and, when the push went, the branch pushed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    pub repository: crate::github::NewRepository,
    pub pushed: Option<String>,
}

/// `publish_login` and `publish_namespaces`: a host that can publish, for the checkout `root`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishHostParams {
    pub root: Root,
    pub provider: ForgeKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub login: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Namespaces {
    pub namespaces: Vec<String>,
}

/// `pr_detail`: what the hover card shows of pull request `number` of the checkout's host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailParams {
    pub root: Root,
    pub number: u64,
}

/// Where a new repository is published: GitHub, or GitLab's default host (`GITLAB_HOST`).
pub fn publish_host(provider: ForgeKind) -> String {
    match provider {
        ForgeKind::GitLab => std::env::var("GITLAB_HOST")
            .ok()
            .map(|h| {
                h.trim()
                    .trim_start_matches("https://")
                    .trim_end_matches('/')
                    .to_owned()
            })
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "gitlab.com".to_owned()),
        _ => "github.com".to_owned(),
    }
}
