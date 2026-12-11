//! Source-control hosts behind one seam (T3's `PullRequestProvider` and per-host
//! `definition.ts`). A [`Forge`] answers the pull request (merge request) operations Ochre's
//! page, agent tools, git actions and watch call; [`Capabilities`] says which of them a host
//! has so the rest can hide or refuse what is absent, with the host's own wording
//! ([`ForgeKind::change_request`]).

use std::collections::BTreeMap;
use std::path::Path;

use crate::github::{NewRepository, PrDetail, PullRequest, Remark, WatchRead};
use crate::github_page::{Activity, Detail, SearchInput, SearchOut};
use crate::github_pr::{
    CheckLog, CheckRef, CheckRerun, DiffPage, LineComment, MergeRequest, PrPage, PrView, Reaction,
    ReviewThread, Stack, ThreadComment,
};

pub mod azure;
pub mod bitbucket;
pub mod creds;
pub mod detect;
pub mod fakes;
pub mod forgejo;
pub mod generic;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod niche;
pub mod viewed;

pub use detect::{ForgeEnv, ForgeTarget, kind_of_host};
pub use github::GitHubForge;
pub use gitlab::GitLabForge;

/// T3's `UNAVAILABLE_REQUIREMENT` for GitLab.
pub const GITLAB_MISSING_TOOL: &str = "GitLab CLI (`glab`) is required to browse change requests on this host. Install it from https://gitlab.com/gitlab-org/cli and reload.";
pub const GITLAB_NOT_AUTHENTICATED: &str =
    "GitLab CLI is not authenticated. Run `glab auth login` and retry.";
/// T3's `UNAVAILABLE_REQUIREMENT` for Forgejo and Gitea.
pub const FORGEJO_MISSING_TOOL: &str = "Install Forgejo CLI (`fj` 0.6 or later) from https://codeberg.org/forgejo-contrib/forgejo-cli or Gitea CLI (`gt` 2.0 or later) from https://gitea.com/gitea/cli to browse Forgejo pull requests.";
pub const FORGEJO_NOT_AUTHENTICATED: &str = "Authenticate your Forgejo or Gitea server with `fj --host <server-url> auth add-token` on this computer. If fj is missing or unconfigured for that server, use `gt auth login`. A configured fj account must be repaired with fj.";
/// T3's `UNAVAILABLE_REQUIREMENT` for Azure DevOps.
pub const AZURE_MISSING_TOOL: &str = "Azure CLI (`az`) with the Azure DevOps extension is required. Install `az`, then run `az extension add --name azure-devops`.";
pub const AZURE_NOT_AUTHENTICATED: &str = "Azure CLI is not signed in. Run `az login` and retry.";
pub const BITBUCKET_UNAUTHENTICATED: &str = "Bitbucket needs an API token. Add one in Settings under Source control, or set BITBUCKET_API_TOKEN (with BITBUCKET_EMAIL for an Atlassian API token).";
pub const GITCAFE_UNAUTHENTICATED: &str = "GitCafe needs a token. Add one in Settings under Source control, set CAFE_TOKEN, or install the GitCafe CLI and run `cafe auth login`.";
pub const ORIGIN_UNAUTHENTICATED: &str =
    "Cursor Origin is not signed in. Run `origin auth login` and retry.";
pub const TANSTACK_UNAUTHENTICATED: &str =
    "TanStack Source needs a token. Add one in Settings under Source control, or set SRC_TOKEN.";

/// A source-control host Ochre can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeKind {
    GitHub,
    GitLab,
    Forgejo,
    #[serde(rename = "azure-devops")]
    Azure,
    Bitbucket,
    #[serde(rename = "gitcafe")]
    GitCafe,
    #[serde(rename = "cursor-origin")]
    Origin,
    #[serde(rename = "tanstack-source")]
    TanStack,
}

/// The hosts, in the order a picker lists them.
pub const ALL_KINDS: [ForgeKind; 8] = [
    ForgeKind::GitHub,
    ForgeKind::GitLab,
    ForgeKind::Forgejo,
    ForgeKind::Azure,
    ForgeKind::Bitbucket,
    ForgeKind::GitCafe,
    ForgeKind::Origin,
    ForgeKind::TanStack,
];

/// How a host words its change requests (T3's `changeRequest` labels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wording {
    /// `PR` / `MR`.
    pub short: &'static str,
    /// `pull request` / `merge request`.
    pub singular: &'static str,
    pub plural: &'static str,
    /// The text of a bare reference to one: `#12` / `!12`.
    pub sigil: &'static str,
}

impl Wording {
    /// `a PR` / `an MR` (T3's `shortLabelWithArticle`).
    pub fn with_article(&self) -> String {
        let article = if self.short.starts_with(['M', 'A', 'E', 'I', 'O', 'U']) {
            "an"
        } else {
            "a"
        };
        format!("{article} {}", self.short)
    }
}

impl ForgeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
            Self::Azure => "Azure DevOps",
            Self::Bitbucket => "Bitbucket",
            Self::GitCafe => "GitCafe",
            Self::Origin => "Cursor Origin",
            Self::TanStack => "TanStack Source",
        }
    }

    /// T3's `pickerLabel`.
    pub fn picker_label(self) -> &'static str {
        match self {
            Self::Forgejo => "Forgejo / Gitea",
            other => other.label(),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Forgejo => "forgejo",
            Self::Azure => "azure-devops",
            Self::Bitbucket => "bitbucket",
            Self::GitCafe => "gitcafe",
            Self::Origin => "cursor-origin",
            Self::TanStack => "tanstack-source",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.trim().to_ascii_lowercase();
        ALL_KINDS
            .into_iter()
            .find(|k| k.key() == key)
            .or(match key.as_str() {
                "gitea" => Some(Self::Forgejo),
                "azure" => Some(Self::Azure),
                "origin" => Some(Self::Origin),
                "tanstack" => Some(Self::TanStack),
                _ => None,
            })
    }

    pub fn change_request(self) -> Wording {
        match self {
            Self::GitLab => Wording {
                short: "MR",
                singular: "merge request",
                plural: "merge requests",
                sigil: "!",
            },
            _ => Wording {
                short: "PR",
                singular: "pull request",
                plural: "pull requests",
                sigil: "#",
            },
        }
    }

    /// The command line tool that signs in to this host.
    pub fn cli_name(self) -> &'static str {
        match self {
            Self::GitHub => "gh",
            Self::GitLab => "glab",
            Self::Forgejo => "gt",
            Self::Azure => "az",
            Self::Bitbucket => "",
            Self::GitCafe => "cafe",
            Self::Origin => "origin",
            Self::TanStack => "src",
        }
    }

    /// The path of change request `number` below a repository's web address.
    pub fn change_request_path(self, number: u64) -> String {
        match self {
            Self::GitHub | Self::GitCafe | Self::Origin | Self::TanStack => {
                format!("pull/{number}")
            }
            Self::GitLab => format!("-/merge_requests/{number}"),
            Self::Forgejo => format!("pulls/{number}"),
            Self::Azure => format!("pullrequest/{number}"),
            Self::Bitbucket => format!("pull-requests/{number}"),
        }
    }

    /// The ref a host serves a change request's head from.
    pub fn head_ref(self, number: u64) -> String {
        match self {
            Self::GitLab => format!("refs/merge-requests/{number}/head"),
            _ => format!("refs/pull/{number}/head"),
        }
    }

    /// What `git fetch` asks for to get a change request's head: the host's head ref, or the
    /// head branch itself where the host serves none (Azure DevOps, Bitbucket Cloud).
    pub fn fetch_refspec(self, number: u64, head_branch: &str) -> String {
        match self {
            Self::Azure | Self::Bitbucket => format!("refs/heads/{head_branch}"),
            other => other.head_ref(number),
        }
    }

    /// T3's `checkoutCommand`.
    pub fn checkout_command(self, number: u64) -> String {
        match self {
            Self::GitHub => format!("gh pr checkout {number}"),
            Self::GitLab => format!("glab mr checkout {number}"),
            Self::Forgejo => format!(
                "git fetch origin {} && git checkout -B pulls/{number} FETCH_HEAD",
                self.head_ref(number)
            ),
            Self::Azure => format!("az repos pr checkout --id {number}"),
            Self::Bitbucket => "git fetch origin <head branch>".to_owned(),
            Self::GitCafe => format!("cafe pr checkout {number}"),
            Self::Origin => format!("origin pr checkout {number}"),
            Self::TanStack => format!("src pr checkout {number}"),
        }
    }

    /// The host-neutral capabilities this kind has.
    pub fn capabilities(self) -> Capabilities {
        match self {
            Self::GitHub => Capabilities::github(),
            Self::GitLab => Capabilities::gitlab(),
            Self::Forgejo => Capabilities::forgejo(),
            Self::Azure => Capabilities::azure(),
            Self::Bitbucket => Capabilities::bitbucket(),
            Self::GitCafe => Capabilities::gitcafe(),
            Self::Origin => Capabilities::origin(),
            Self::TanStack => Capabilities::tanstack(),
        }
    }

    /// The message when the host's command line tool is not installed (T3's
    /// `UNAVAILABLE_REQUIREMENT.missing`).
    pub fn missing_tool(self) -> &'static str {
        match self {
            Self::GitHub => crate::github::NO_CREDENTIAL,
            Self::GitLab => GITLAB_MISSING_TOOL,
            Self::Forgejo => FORGEJO_MISSING_TOOL,
            Self::Azure => AZURE_MISSING_TOOL,
            Self::Bitbucket => BITBUCKET_UNAUTHENTICATED,
            Self::GitCafe => GITCAFE_UNAUTHENTICATED,
            Self::Origin => ORIGIN_UNAUTHENTICATED,
            Self::TanStack => TANSTACK_UNAUTHENTICATED,
        }
    }

    pub fn unauthenticated(self) -> &'static str {
        match self {
            Self::GitHub => crate::github::NOT_AUTHENTICATED,
            Self::GitLab => GITLAB_NOT_AUTHENTICATED,
            Self::Forgejo => FORGEJO_NOT_AUTHENTICATED,
            Self::Azure => AZURE_NOT_AUTHENTICATED,
            Self::Bitbucket => BITBUCKET_UNAUTHENTICATED,
            Self::GitCafe => GITCAFE_UNAUTHENTICATED,
            Self::Origin => ORIGIN_UNAUTHENTICATED,
            Self::TanStack => TANSTACK_UNAUTHENTICATED,
        }
    }
}

/// A message the engine words for an agent, in the host's own terms.
pub fn reword(kind: ForgeKind, text: String) -> String {
    match kind {
        ForgeKind::GitLab => {
            ochre_i18n::wording::apply_for(ochre_i18n::wording::Term::Merge, &text)
        }
        _ => text,
    }
}

/// Where a host keeps which files a reader marked viewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewedFiles {
    /// On the change request itself.
    Host,
    /// In this app (GitLab's marks live in the browser).
    Environment,
}

/// What a host supports (T3's `PullRequestCapabilities`); the UI hides and the tools refuse what
/// is `false`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub merge: bool,
    pub merge_commit: bool,
    pub squash: bool,
    pub rebase_merge: bool,
    pub ready: bool,
    pub draft: bool,
    pub close: bool,
    pub reopen: bool,
    /// Bring the branch up to date with its base (`rebase`; GitHub also merges the base in).
    pub update_branch: bool,
    pub update_branch_merge: bool,
    pub auto_merge: bool,
    pub revert: bool,
    pub delete_branch: bool,
    pub approve_workflows: bool,
    pub reactions: bool,
    pub inline_comment: bool,
    pub range_comment: bool,
    pub reply: bool,
    pub resolve: bool,
    /// Plain comments on the change request (Azure DevOps has none through `az`).
    pub comment: bool,
    pub review_verdicts: bool,
    /// A review can ask for changes (GitLab has approve and comment only).
    pub request_changes: bool,
    pub reviewers: bool,
    pub labels: bool,
    pub maintainer_edits: bool,
    pub stacks: bool,
    pub check_logs: bool,
    pub rerun_checks: bool,
    pub viewed_files: ViewedFiles,
    /// Search text and qualifiers run on the host.
    pub search: bool,
    /// The host can create a repository (the Publish flow).
    pub publish: bool,
    pub issues: bool,
}

impl Capabilities {
    pub fn github() -> Self {
        Self {
            merge: true,
            merge_commit: true,
            squash: true,
            rebase_merge: true,
            ready: true,
            draft: true,
            close: true,
            reopen: true,
            update_branch: true,
            update_branch_merge: true,
            auto_merge: true,
            revert: true,
            delete_branch: true,
            approve_workflows: true,
            reactions: true,
            inline_comment: true,
            range_comment: true,
            reply: true,
            resolve: true,
            comment: true,
            review_verdicts: true,
            request_changes: true,
            reviewers: true,
            labels: true,
            maintainer_edits: true,
            stacks: true,
            check_logs: true,
            rerun_checks: true,
            viewed_files: ViewedFiles::Host,
            search: true,
            publish: true,
            issues: true,
        }
    }

    /// T3's `GitLabPullRequestProvider` capabilities: no merge-target-into-source (rebase
    /// only), no workflow approvals or stacks, viewed marks kept by the app.
    pub fn gitlab() -> Self {
        Self {
            update_branch_merge: false,
            approve_workflows: false,
            request_changes: false,
            stacks: false,
            viewed_files: ViewedFiles::Environment,
            publish: true,
            ..Self::github()
        }
    }

    /// T3's `ForgejoPullRequestProvider`: no draft, reply, resolve, logs or reruns; merge
    /// styles include fast-forward; inline comments but no ranges.
    pub fn forgejo() -> Self {
        Self {
            ready: false,
            draft: false,
            revert: false,
            delete_branch: false,
            approve_workflows: false,
            range_comment: false,
            reply: false,
            resolve: false,
            maintainer_edits: false,
            stacks: false,
            check_logs: false,
            rerun_checks: false,
            viewed_files: ViewedFiles::Environment,
            search: false,
            publish: false,
            ..Self::github()
        }
    }

    /// T3's `AzureDevOpsPullRequestProvider`: a diff, merge and squash, close and reopen,
    /// draft, auto-complete, reviewer requests; no comments, review, labels or reactions.
    pub fn azure() -> Self {
        Self {
            rebase_merge: false,
            update_branch: false,
            update_branch_merge: false,
            revert: false,
            delete_branch: false,
            approve_workflows: false,
            reactions: false,
            inline_comment: false,
            range_comment: false,
            reply: false,
            resolve: false,
            comment: false,
            review_verdicts: false,
            request_changes: false,
            labels: false,
            maintainer_edits: false,
            stacks: false,
            check_logs: false,
            rerun_checks: false,
            viewed_files: ViewedFiles::Environment,
            search: false,
            publish: false,
            ..Self::github()
        }
    }

    /// T3's `BitbucketPullRequestProvider`: merge, squash, rebase; comments, replies and
    /// resolution; no reactions or labels; no draft; a declined request stays declined.
    pub fn bitbucket() -> Self {
        Self {
            ready: false,
            draft: false,
            reopen: false,
            update_branch: false,
            update_branch_merge: false,
            auto_merge: false,
            revert: false,
            delete_branch: false,
            approve_workflows: false,
            reactions: false,
            range_comment: false,
            maintainer_edits: false,
            labels: false,
            stacks: false,
            check_logs: false,
            rerun_checks: false,
            viewed_files: ViewedFiles::Environment,
            publish: false,
            ..Self::github()
        }
    }

    /// T3's `GitCafePullRequestProvider`: native stacks, labels and reactions; branch updates
    /// restack by rebase; no line comments.
    pub fn gitcafe() -> Self {
        Self {
            ready: false,
            draft: false,
            update_branch_merge: false,
            auto_merge: false,
            revert: false,
            delete_branch: false,
            approve_workflows: false,
            inline_comment: false,
            range_comment: false,
            reactions: false,
            labels: false,
            maintainer_edits: false,
            stacks: false,
            check_logs: false,
            rerun_checks: false,
            viewed_files: ViewedFiles::Environment,
            publish: false,
            ..Self::github()
        }
    }

    /// T3's `OriginPullRequestProvider`: merge and squash, ready/draft, close/reopen,
    /// comments and review; nothing else.
    pub fn origin() -> Self {
        Self {
            rebase_merge: false,
            update_branch: false,
            update_branch_merge: false,
            auto_merge: false,
            revert: false,
            delete_branch: false,
            approve_workflows: false,
            reactions: false,
            range_comment: false,
            reviewers: false,
            labels: false,
            maintainer_edits: false,
            stacks: false,
            check_logs: false,
            rerun_checks: false,
            viewed_files: ViewedFiles::Environment,
            search: false,
            publish: false,
            ..Self::github()
        }
    }

    /// T3's `TanStackSourcePullRequestProvider`: stacks, CI runs, auto-merge, revert, ranges.
    pub fn tanstack() -> Self {
        Self {
            rebase_merge: false,
            reactions: false,
            approve_workflows: false,
            delete_branch: false,
            maintainer_edits: false,
            stacks: false,
            check_logs: false,
            rerun_checks: false,
            range_comment: true,
            viewed_files: ViewedFiles::Environment,
            publish: false,
            ..Self::github()
        }
    }
}

/// Why a host call failed (T3's `PullRequestProviderError.reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeErrorReason {
    MissingTool,
    Unauthenticated,
    Forbidden,
    RateLimited,
    NotFound,
    Failed,
}

impl ForgeErrorReason {
    pub fn key(self) -> &'static str {
        match self {
            Self::MissingTool => "missing-tool",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::RateLimited => "rate-limited",
            Self::NotFound => "not-found",
            Self::Failed => "failed",
        }
    }

    /// The reason a failure's text names (the CLIs report in prose and HTTP statuses).
    pub fn classify(text: &str) -> Self {
        let t = text.to_ascii_lowercase();
        if t.contains("is required to browse")
            || t.contains("is required.")
            || t.contains("no github credential")
            || (t.starts_with("install ") && t.contains(" to browse "))
        {
            Self::MissingTool
        } else if t.contains("not authenticated")
            || t.contains("is not signed in")
            || t.contains(" needs a token")
            || t.contains(" needs an api token")
            || t.contains("401")
            || t.contains("auth login")
            || t.contains("unauthorized")
        {
            Self::Unauthenticated
        } else if t.contains("rate limit") || t.contains("429") {
            Self::RateLimited
        } else if t.contains("403") || t.contains("forbidden") || t.contains("not permitted") {
            Self::Forbidden
        } else if t.contains("404") || t.contains("not found") {
            Self::NotFound
        } else {
            Self::Failed
        }
    }
}

/// A host failure: its reason and the message the reader sees.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ForgeError {
    pub reason: ForgeErrorReason,
    pub message: String,
}

impl ForgeError {
    pub fn new(reason: ForgeErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(ForgeErrorReason::Failed, message)
    }

    /// A failure whose reason is read from its text.
    pub fn from_text(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            reason: ForgeErrorReason::classify(&message),
            message,
        }
    }
}

impl From<ForgeError> for String {
    fn from(e: ForgeError) -> Self {
        e.message
    }
}

/// The operations of a source-control host's change requests. Errors are the message a reader
/// sees; [`ForgeErrorReason::classify`] recovers the reason. Optional operations (those a
/// [`Capabilities`] flag guards) answer an "unsupported" refusal unless a host has them.
#[allow(unused_variables, clippy::too_many_arguments)]
pub trait Forge: Send + Sync {
    fn kind(&self) -> ForgeKind;
    /// The checkout the host's command line runs in.
    fn cwd(&self) -> &Path;
    /// The command line tool's binary, `None` when it is not installed.
    fn binary(&self) -> Option<&Path>;

    fn capabilities(&self) -> Capabilities {
        self.kind().capabilities()
    }

    fn unsupported(&self, what: &str) -> String {
        format!("{} does not support this ({what}).", self.kind().label())
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        Err(self.unsupported("check_auth"))
    }
    fn login(&self, host: &str) -> Result<String, String> {
        Err(self.unsupported("login"))
    }
    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        Err(self.unsupported("default_branch"))
    }
    fn pull_requests(
        &self,
        host: &str,
        repo: &str,
        head: &str,
        open_only: bool,
    ) -> Result<Vec<PullRequest>, String> {
        Err(self.unsupported("pull_requests"))
    }
    fn pull_request(&self, host: &str, repo: &str, number: u64) -> Result<PullRequest, String> {
        Err(self.unsupported("pull_request"))
    }
    fn pr_detail(&self, host: &str, repo: &str, number: u64) -> Result<PrDetail, String> {
        Err(self.unsupported("pr_detail"))
    }
    fn watch_read(&self, host: &str, repo: &str, number: u64) -> Result<WatchRead, String> {
        Err(self.unsupported("watch_read"))
    }
    fn remarks(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<Vec<Remark>, String> {
        Err(self.unsupported("remarks"))
    }
    fn page_search(&self, host: &str, input: &SearchInput<'_>) -> Result<SearchOut, String> {
        Err(self.unsupported("page_search"))
    }
    fn page_detail(&self, host: &str, repo: &str, number: u64) -> Result<Detail, String> {
        Err(self.unsupported("page_detail"))
    }
    fn page_activity(&self, host: &str, repo: &str, number: u64) -> Result<Activity, String> {
        Err(self.unsupported("page_activity"))
    }
    fn pr_view(&self, host: &str, repo: &str, number: u64) -> Result<PrView, String> {
        Err(self.unsupported("pr_view"))
    }
    fn search_pull_requests(
        &self,
        host: &str,
        repo: &str,
        state: &str,
        involvement: &str,
        query: Option<&str>,
        limit: u64,
        after: Option<&str>,
    ) -> Result<PrPage, String> {
        Err(self.unsupported("search_pull_requests"))
    }
    fn review_threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        Err(self.unsupported("review_threads"))
    }
    fn thread_comments(
        &self,
        host: &str,
        thread_id: &str,
        after: &str,
    ) -> Result<(Vec<ThreadComment>, Option<String>), String> {
        Err(self.unsupported("thread_comments"))
    }
    fn pr_diff(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        cursor: Option<&str>,
    ) -> Result<DiffPage, String> {
        Err(self.unsupported("pr_diff"))
    }
    fn edit_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        Err(self.unsupported("edit_pull_request"))
    }
    fn set_labels(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        labels: &[String],
        applied: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_labels"))
    }
    fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        Err(self.unsupported("request_reviewers"))
    }
    fn remove_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        Err(self.unsupported("remove_reviewers"))
    }
    fn repo_labels(&self, host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String> {
        Err(self.unsupported("repo_labels"))
    }
    fn reviewer_candidates(&self, host: &str, repo: &str) -> Result<Vec<String>, String> {
        Err(self.unsupported("reviewer_candidates"))
    }
    fn author_candidates(
        &self,
        host: &str,
        repo: &str,
        query: &str,
    ) -> Result<Vec<String>, String> {
        Err(self.unsupported("author_candidates"))
    }
    fn reactions(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        viewer: &str,
    ) -> Result<Vec<Reaction>, String> {
        Err(self.unsupported("reactions"))
    }
    fn set_reaction(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        content: &str,
        on: bool,
        viewer: &str,
    ) -> Result<(), String> {
        Err(self.unsupported("set_reaction"))
    }
    fn set_maintainer_edits(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        allow: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_maintainer_edits"))
    }
    fn set_ready(&self, host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String> {
        Err(self.unsupported("set_ready"))
    }
    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        Err(self.unsupported("set_open"))
    }
    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        Err(self.unsupported("comment"))
    }
    fn reply_to_thread(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<(), String> {
        Err(self.unsupported("reply_to_thread"))
    }
    fn set_thread_resolved(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_thread_resolved"))
    }
    fn submit_review(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        verdict: &str,
        body: &str,
        comments: &[LineComment],
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        Err(self.unsupported("submit_review"))
    }
    fn stack_of(&self, host: &str, repo: &str, number: u64) -> Result<Option<Stack>, String> {
        Err(self.unsupported("stack_of"))
    }
    fn merge_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        Err(self.unsupported("merge_pull_request"))
    }
    fn check_logs(
        &self,
        host: &str,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, String> {
        Err(self.unsupported("check_logs"))
    }
    fn rerun_checks(&self, host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        let detail = self.unsupported("rerun_checks");
        checks
            .iter()
            .map(|c| CheckRerun {
                name: c.name.clone(),
                rerun: false,
                detail: Some(detail.clone()),
            })
            .collect()
    }
    fn conversation_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<Remark>, bool), String> {
        Err(self.unsupported("conversation_capped"))
    }
    fn open_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<PullRequest, String> {
        Err(self.unsupported("open_pull_request"))
    }
    fn approve_workflows(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
    ) -> Result<usize, String> {
        Err(self.unsupported("approve_workflows"))
    }
    fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("update_branch"))
    }
    fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        Err(self.unsupported("disable_auto_merge"))
    }
    fn revert_pull_request(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        Err(self.unsupported("revert_pull_request"))
    }
    fn delete_branch(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        Err(self.unsupported("delete_branch"))
    }
    fn files_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<BTreeMap<String, String>, String> {
        Err(self.unsupported("files_viewed"))
    }
    fn set_file_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        path: &str,
        viewed: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_file_viewed"))
    }
    fn rebase_stack(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        stack_number: u64,
        pinned: &[(u64, String)],
        remote_url: &str,
        scratch: &Path,
    ) -> Result<usize, String> {
        Err(self.unsupported("rebase_stack"))
    }
    fn create_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        Err(self.unsupported("create_pull_request"))
    }
    fn create_repository(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        private: bool,
    ) -> Result<NewRepository, String> {
        Err(self.unsupported("create_repository"))
    }
    /// The namespaces a new repository can be created in (GitLab's user and groups).
    fn publish_namespaces(&self, host: &str) -> Result<Vec<String>, String> {
        Err(self.unsupported("publish_namespaces"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_classify_into_t3_reasons() {
        let cases = [
            (GITLAB_MISSING_TOOL, ForgeErrorReason::MissingTool),
            (crate::github::NO_CREDENTIAL, ForgeErrorReason::MissingTool),
            (GITLAB_NOT_AUTHENTICATED, ForgeErrorReason::Unauthenticated),
            (
                crate::github::NOT_AUTHENTICATED,
                ForgeErrorReason::Unauthenticated,
            ),
            (crate::github::RATE_LIMITED, ForgeErrorReason::RateLimited),
            ("HTTP 403: Forbidden", ForgeErrorReason::Forbidden),
            ("404 Not Found", ForgeErrorReason::NotFound),
            ("something broke", ForgeErrorReason::Failed),
        ];
        for (text, reason) in cases {
            assert_eq!(ForgeError::from_text(text).reason, reason, "{text}");
        }
        assert_eq!(ForgeErrorReason::RateLimited.key(), "rate-limited");
    }

    #[test]
    fn hosts_word_their_change_requests() {
        assert_eq!(ForgeKind::GitHub.change_request().short, "PR");
        assert_eq!(ForgeKind::GitLab.change_request().singular, "merge request");
        assert_eq!(ForgeKind::GitLab.change_request().sigil, "!");
        assert_eq!(
            ForgeKind::GitLab.change_request_path(7),
            "-/merge_requests/7"
        );
        assert_eq!(ForgeKind::GitHub.checkout_command(7), "gh pr checkout 7");
    }

    #[test]
    fn gitlab_lacks_what_t3_says_it_lacks() {
        let c = Capabilities::gitlab();
        assert!(c.merge && c.auto_merge && c.revert && c.reactions);
        assert!(!c.update_branch_merge && !c.approve_workflows && !c.stacks);
        assert_eq!(c.viewed_files, ViewedFiles::Environment);
        assert_eq!(Capabilities::github().viewed_files, ViewedFiles::Host);
    }
}
