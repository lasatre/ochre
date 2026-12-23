//! The source-control hosts Ochre reads and how each words its change requests.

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
pub const BITBUCKET_UNAUTHENTICATED: &str =
    "Bitbucket isn't connected. Add your Bitbucket token in Settings → Source control.";
pub const BITBUCKET_REJECTED: &str = "Bitbucket rejected the configured credentials. Check Settings → Source control (an access token there takes precedence over an API token); API tokens require \"Create API token with scopes\" for Bitbucket, not classic Atlassian API tokens.";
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

/// Where Settings keeps each host token (the secret store, never `settings.json`).
pub const SECRET_BITBUCKET_ACCESS: &str = "source-control.bitbucket.access-token";
pub const SECRET_BITBUCKET_API: &str = "source-control.bitbucket.api-token";
pub const SECRET_GITCAFE: &str = "source-control.gitcafe.token";
pub const SECRET_TANSTACK: &str = "source-control.tanstack-source.token";

/// Feature flags (`OCHRE_FEATURE_FLAGS=tanstack_source,...`, T3's `T3CODE_FEATURE_FLAGS`).
pub fn feature_flag(name: &str) -> bool {
    std::env::var("OCHRE_FEATURE_FLAGS")
        .unwrap_or_default()
        .split(',')
        .any(|f| f.trim().eq_ignore_ascii_case(name))
}
