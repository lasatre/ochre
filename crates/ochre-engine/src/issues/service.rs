//! T3's issue service (`apps/server/src/issue/IssueService.ts`): which tracker and container a
//! project's issues live in, listing across every project's scopes, and reads and writes that
//! pass through `require_writable` so an issue outside a project's own scopes is read-only.
//! A project is bound to its git host's tracker (the checkout's GitHub repository, and its
//! upstream) and to the standalone tracker scopes bound in Settings, which lead.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ochre_core::ProjectId;
use ochre_git::vcs;
use serde::Serialize;

use super::connections::{self, Descriptor};
use super::github::{self, GitHubTracker};
use super::jira::JiraTracker;
use super::linear::LinearTracker;
use super::store::Store;
use super::{
    Candidates, Capabilities, Comment, CommentsPage, Create, Created, Detail, FORGEJO, GITHUB,
    GITLAB, Involvement, JIRA, LINEAR, LinkInfo, ListQuery, ListState, Reason, Sort, Summary,
    Target, Tracker, TrackerError, Update, Whose,
};
use crate::github::Gh;

const DEFAULT_LIST_LIMIT: u64 = 50;
const SCOPE_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    ToolMissing,
    Unauthenticated,
    TrackerUnsupported,
}

/// T3's `IssueError`: the tracker cannot be read at all, or one operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueError {
    Unavailable {
        reason: Unavailable,
        tracker: Option<String>,
    },
    Operation {
        operation: String,
        detail: String,
        /// `not-found`, `read-only` or `rate-limited`.
        reason: Option<&'static str>,
        retry_at: Option<i64>,
    },
}

impl std::fmt::Display for IssueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IssueError::Unavailable { reason, .. } => f.write_str(match reason {
                Unavailable::ToolMissing => {
                    "The tool this tracker is read through is not installed or set up."
                }
                Unavailable::Unauthenticated => "This tracker has no working credentials.",
                Unavailable::TrackerUnsupported => "Issues cannot be browsed for this project yet.",
            }),
            IssueError::Operation {
                operation, detail, ..
            } => write!(f, "Issue operation {operation} failed: {detail}"),
        }
    }
}

impl std::error::Error for IssueError {}

impl IssueError {
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            IssueError::Operation {
                reason: Some("not-found"),
                ..
            }
        )
    }

    /// The error as a client words it: the operation's own detail, without the prefix.
    pub fn detail(&self) -> String {
        match self {
            IssueError::Operation { detail, .. } => detail.clone(),
            other => other.to_string(),
        }
    }
}

fn operation(operation: &str, detail: &str) -> IssueError {
    IssueError::Operation {
        operation: operation.to_owned(),
        detail: detail.to_owned(),
        reason: None,
        retry_at: None,
    }
}

fn to_issue_error(op: &str, e: TrackerError) -> IssueError {
    match e.reason {
        Reason::MissingTool => IssueError::Unavailable {
            reason: Unavailable::ToolMissing,
            tracker: Some(e.tracker.to_owned()),
        },
        Reason::Unauthenticated => IssueError::Unavailable {
            reason: Unavailable::Unauthenticated,
            tracker: Some(e.tracker.to_owned()),
        },
        reason => IssueError::Operation {
            operation: op.to_owned(),
            detail: e.text(),
            reason: match reason {
                Reason::NotFound => Some("not-found"),
                Reason::RateLimited => Some("rate-limited"),
                _ => None,
            },
            retry_at: e.retry_at,
        },
    }
}

fn read_only(op: &str) -> IssueError {
    IssueError::Operation {
        operation: op.to_owned(),
        detail: "This issue belongs to a repository outside the selected project and cannot be changed from here."
            .to_owned(),
        reason: Some("read-only"),
        retry_at: None,
    }
}

fn unsupported(op: &str, what: &str) -> IssueError {
    operation(op, &format!("This tracker does not support {what}."))
}

fn unsupported_project() -> IssueError {
    IssueError::Unavailable {
        reason: Unavailable::TrackerUnsupported,
        tracker: None,
    }
}

/// A project as the issue service sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectInfo {
    pub id: ProjectId,
    pub title: String,
    pub root: PathBuf,
    /// The project's own setting for what kind of host its remote is on.
    pub forge: Option<crate::forge::ForgeKind>,
}

/// Addresses one issue: `scope` is the tracker's own container (`owner/repo`, a team key) and
/// `key` the issue's native id in it. `host` is absent for the kind's public host. `project_id`
/// names the project whose credentials serve the read, which need not own the issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Ref {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: Option<String>,
    pub scope: String,
    pub key: String,
}

/// A scope with no issue in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScopeRef {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: Option<String>,
    pub scope: String,
}

#[derive(Clone, Debug, Default)]
pub struct ListInput {
    pub state: ListState,
    pub involvement: Involvement,
    pub project_id: Option<ProjectId>,
    pub exclude_project_ids: Vec<ProjectId>,
    pub host: Option<String>,
    pub limit: Option<u64>,
    pub cursors: Option<BTreeMap<String, String>>,
    pub query: Option<String>,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub sort: Sort,
}

/// One tracker account the workspace has projects on, and whether it can be read right now.
#[derive(Clone, Debug, Serialize)]
pub struct TrackerSummary {
    pub tracker: String,
    pub host: String,
    pub project_count: usize,
    pub capabilities: Option<Capabilities>,
    /// False when the tracker's tool or credentials are missing, with `detail` saying which.
    pub configured: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ListEntry {
    #[serde(flatten)]
    pub summary: Summary,
    pub project_id: ProjectId,
    pub project_title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProjectError {
    pub project_id: ProjectId,
    pub project_title: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ListResult {
    /// The signed-in account per host that involvement compared against.
    pub viewers: BTreeMap<String, String>,
    pub trackers: Vec<TrackerSummary>,
    pub entries: Vec<ListEntry>,
    pub errors: Vec<ProjectError>,
    /// Where each scope carries on, sent straight back as `cursors`.
    pub next_cursors: BTreeMap<String, String>,
    /// Every scope the listing covers, with one project that reads it.
    pub scopes: Vec<ScopeRef>,
}

#[derive(Clone, Debug)]
pub struct CreateInput {
    pub scope: ScopeRef,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
}

/// The tracker and container a project's own issues live in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProjectScope {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: String,
    pub scope: String,
}

/// A resolved reference: the reading project, the host the link stores, and whether the issue
/// is one of the project's own scopes.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub key: String,
    pub writable: bool,
    /// Present when resolving the URL already read the issue.
    pub issue: Option<Box<Detail>>,
}

#[derive(Clone)]
struct Bound {
    project: ProjectInfo,
    tracker: &'static str,
    host: String,
    scope: String,
    /// The standalone tracker account the scope is read with; `None` for git hosts and first
    /// accounts.
    account_id: Option<String>,
}

fn kind_of(tracker: &str) -> Option<&'static str> {
    [GITHUB, GITLAB, FORGEJO, super::AZURE, LINEAR, JIRA]
        .into_iter()
        .find(|k| *k == tracker)
}

/// Lower case, so a scope keeps its cursor whichever project's spelling is read.
fn cursor_key(b: &Bound) -> String {
    let scope = b.scope.to_lowercase();
    match &b.account_id {
        None => format!("{} {scope}", b.host),
        Some(a) => format!("{} {a}/{scope}", b.host),
    }
}

fn viewer_key(b: &Bound) -> String {
    match &b.account_id {
        None => b.host.clone(),
        Some(a) => format!("{} {a}", b.host),
    }
}

/// The repositories a checkout reads issues from: the one its branch's pull requests go to, its
/// primary remote, and an `upstream` remote (a fork reads its upstream and itself).
fn git_repositories(root: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut add = |hr: Option<(String, String)>| {
        if let Some((host, repo)) = hr {
            let key = (host.to_lowercase(), repo);
            if !out
                .iter()
                .any(|o| o.0 == key.0 && o.1.eq_ignore_ascii_case(&key.1))
            {
                out.push(key);
            }
        }
    };
    if let Ok(Some((_, host, repo))) = vcs::pr_remote(root) {
        add(Some((host, repo)));
    }
    if let Ok(Some(remote)) = vcs::primary_remote(root) {
        add(vcs::github_repo(root, &remote).ok().flatten());
    }
    add(vcs::github_repo(root, "upstream").ok().flatten());
    out
}

/// What the service needs of the app: the projects, the settings store and the GitHub CLI.
#[derive(Clone)]
pub struct Ctx {
    pub projects: Vec<ProjectInfo>,
    pub store: Store,
    pub gh_binary: Option<PathBuf>,
    pub glab_binary: Option<PathBuf>,
    /// The other hosts' CLIs and credentials, for trackers and host detection.
    pub env: crate::forge::ForgeEnv,
}

impl Ctx {
    fn project(&self, id: &ProjectId) -> Option<&ProjectInfo> {
        self.projects.iter().find(|p| &p.id == id)
    }

    fn gh(&self, root: &Path) -> Gh {
        Gh {
            binary: self.gh_binary.clone().or_else(|| which::which("gh").ok()),
            cwd: root.to_path_buf(),
        }
    }

    fn glab(&self, root: &Path) -> crate::forge::gitlab::Glab {
        crate::forge::gitlab::Glab {
            binary: self
                .glab_binary
                .clone()
                .or_else(|| which::which("glab").ok()),
            cwd: root.to_path_buf(),
        }
    }

    fn forgejo_api(&self, root: &Path) -> crate::forge::forgejo::Api {
        let e = &self.env;
        crate::forge::forgejo::Api {
            gt: e.gt.clone(),
            fj: e.fj.clone(),
            cwd: root.to_path_buf(),
            keys: e.fj_keys.clone(),
            base: e
                .bases
                .get(crate::forge::ForgeKind::Forgejo)
                .map(str::to_owned),
        }
    }

    /// Which git host kind a project's repository on `host` is on.
    fn host_kind(&self, p: &ProjectInfo, host: &str) -> Option<crate::forge::ForgeKind> {
        crate::forge::ForgeEnv {
            gh: self.gh_binary.clone().or_else(|| which::which("gh").ok()),
            glab: self
                .glab_binary
                .clone()
                .or_else(|| which::which("glab").ok()),
            kind: p.forge,
            cwd: Some(p.root.clone()),
            ..self.env.clone()
        }
        .kind_for_host(host)
    }

    fn tracker_for(&self, b: &Bound) -> Option<Box<dyn Tracker>> {
        Some(match b.tracker {
            GITHUB => Box::new(GitHubTracker {
                gh: self.gh(&b.project.root),
            }),
            GITLAB => Box::new(super::gitlab::GitLabTracker {
                glab: self.glab(&b.project.root),
            }),
            super::AZURE => Box::new(super::azure::AzureTracker {
                az: self.env.az.clone(),
                cwd: b.project.root.clone(),
            }),
            FORGEJO => Box::new(super::forgejo::ForgejoTracker {
                api: self.forgejo_api(&b.project.root),
            }),
            LINEAR => Box::new(LinearTracker {
                credential: self.store.credential(LINEAR, b.account_id.as_deref()),
            }),
            JIRA => Box::new(JiraTracker {
                credential: self.store.credential(JIRA, b.account_id.as_deref()),
            }),
            _ => return None,
        })
    }

    fn capabilities_of(tracker: &str) -> Option<Capabilities> {
        // Capabilities are constants of the tracker; read them from a credential-less one.
        Some(match tracker {
            GITHUB => GitHubTracker {
                gh: Gh {
                    binary: None,
                    cwd: PathBuf::new(),
                },
            }
            .capabilities(),
            GITLAB => super::gitlab::GitLabTracker {
                glab: crate::forge::gitlab::Glab {
                    binary: None,
                    cwd: PathBuf::new(),
                },
            }
            .capabilities(),
            FORGEJO => super::forgejo::ForgejoTracker {
                api: Default::default(),
            }
            .capabilities(),
            super::AZURE => super::azure::AzureTracker {
                az: None,
                cwd: PathBuf::new(),
            }
            .capabilities(),
            LINEAR => LinearTracker { credential: None }.capabilities(),
            JIRA => JiraTracker { credential: None }.capabilities(),
            _ => return None,
        })
    }

    /// Where each project's issues live: its bound standalone tracker, then its git host's.
    fn bound(&self, only: Option<&ProjectId>, excluded: &[ProjectId]) -> Vec<Bound> {
        let file = self.store.load();
        let mut out = vec![];
        for p in &self.projects {
            if only.is_some_and(|o| o != &p.id) || excluded.contains(&p.id) {
                continue;
            }
            if let Some(binding) = file.bindings.get(p.id.as_str())
                && let (Some(kind), Some(d)) = (
                    kind_of(&binding.tracker),
                    connections::descriptor(&binding.tracker),
                )
            {
                for scope in binding.scopes() {
                    out.push(Bound {
                        project: p.clone(),
                        tracker: kind,
                        host: d.host.to_owned(),
                        scope,
                        account_id: binding.account_id.clone(),
                    });
                }
            }
            for (host, repo) in git_repositories(&p.root) {
                let tracker = match self.host_kind(p, &host) {
                    Some(crate::forge::ForgeKind::GitHub) => GITHUB,
                    Some(crate::forge::ForgeKind::GitLab) => GITLAB,
                    Some(crate::forge::ForgeKind::Forgejo) => FORGEJO,
                    Some(crate::forge::ForgeKind::Azure) => super::AZURE,
                    _ => continue,
                };
                out.push(Bound {
                    project: p.clone(),
                    tracker,
                    host,
                    scope: repo,
                    account_id: None,
                });
            }
        }
        out
    }

    /// A standalone reference with no binding for its tracker is served by the project it
    /// names, with the tracker's first account.
    fn standalone_project(&self, r: &ScopeRef) -> Result<(Bound, bool), IssueError> {
        let d = connections::descriptor(&r.tracker).ok_or_else(unsupported_project)?;
        if r.host
            .as_deref()
            .is_some_and(|h| !h.trim().eq_ignore_ascii_case(d.host))
        {
            return Err(unsupported_project());
        }
        let project = self
            .project(&r.project_id)
            .ok_or_else(unsupported_project)?;
        Ok((
            Bound {
                project: project.clone(),
                tracker: kind_of(&r.tracker).ok_or_else(unsupported_project)?,
                host: d.host.to_owned(),
                scope: r.scope.trim().to_owned(),
                account_id: None,
            },
            true,
        ))
    }

    /// The project whose checkout and credentials serve a reference, and whether the reference
    /// is one of the project's own scopes.
    fn require_project(&self, r: &ScopeRef) -> Result<(Bound, bool), IssueError> {
        let supported = self.bound(Some(&r.project_id), &[]);
        let on_tracker: Vec<&Bound> = supported
            .iter()
            .filter(|b| b.tracker == r.tracker)
            .collect();
        if on_tracker.is_empty() && connections::descriptor(&r.tracker).is_some() {
            return self.standalone_project(r);
        }
        let host = r.host.as_deref().map(|h| h.trim().to_lowercase());
        let on_host: Vec<&Bound> = on_tracker
            .into_iter()
            .filter(|b| host.as_deref().is_none_or(|h| b.host == h))
            .collect();
        let scope = r.scope.trim();
        let own = on_host.iter().find(|b| b.scope.eq_ignore_ascii_case(scope));
        let served = own.or(on_host.first()).ok_or_else(unsupported_project)?;
        let mut b = (*served).clone();
        b.scope = scope.to_owned();
        Ok((b, own.is_some()))
    }

    fn require_writable(&self, r: &ScopeRef, op: &str) -> Result<Bound, IssueError> {
        let (b, writable) = self.require_project(r)?;
        if writable { Ok(b) } else { Err(read_only(op)) }
    }

    fn target_of(b: &Bound, key: &str) -> Target {
        Target {
            host: b.host.clone(),
            scope: b.scope.clone(),
            key: key.to_owned(),
        }
    }

    fn scope_ref(r: &Ref) -> ScopeRef {
        ScopeRef {
            project_id: r.project_id.clone(),
            tracker: r.tracker.clone(),
            host: r.host.clone(),
            scope: r.scope.clone(),
        }
    }

    pub fn list(&self, input: &ListInput) -> ListResult {
        let bound = self.bound(input.project_id.as_ref(), &input.exclude_project_ids);
        let host = input.host.as_deref().map(|h| h.trim().to_lowercase());
        let limit = input.limit.unwrap_or(DEFAULT_LIST_LIMIT);
        let mut supported: Vec<Bound> = vec![];
        let mut unimplemented: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
        for b in bound {
            if self.tracker_for(&b).is_none() {
                unimplemented
                    .entry(b.host.clone())
                    .or_insert_with(|| (b.tracker.to_owned(), BTreeSet::new()))
                    .1
                    .insert(b.project.id.to_string());
                continue;
            }
            supported.push(b);
        }
        // Worktrees of one repository are separate projects; read each scope once.
        let mut scopes: Vec<Bound> = vec![];
        let mut seen = BTreeSet::new();
        for b in &supported {
            if host.as_deref().is_some_and(|h| b.host != h) {
                continue;
            }
            if seen.insert(cursor_key(b)) {
                scopes.push(b.clone());
            }
        }
        let mut result = ListResult::default();
        let involvement = input.involvement;
        // Only a narrowed listing compares against the signed-in account.
        let mut viewers: BTreeMap<String, Result<String, TrackerError>> = BTreeMap::new();
        if involvement != Involvement::All {
            for b in &scopes {
                let key = viewer_key(b);
                if viewers.contains_key(&key) {
                    continue;
                }
                if let Some(t) = self.tracker_for(b) {
                    viewers.insert(key, t.viewer(&b.host));
                }
            }
            for (k, v) in &viewers {
                if let Ok(v) = v {
                    result.viewers.insert(k.clone(), v.clone());
                }
            }
        }
        // Every project counts once per host, including worktrees and forks.
        let mut counted = BTreeSet::new();
        let mut trackers: BTreeMap<String, TrackerSummary> = BTreeMap::new();
        for b in &supported {
            if !counted.insert(format!("{} {}", b.host, b.project.id)) {
                continue;
            }
            trackers
                .entry(b.host.clone())
                .and_modify(|t| t.project_count += 1)
                .or_insert_with(|| TrackerSummary {
                    tracker: b.tracker.to_owned(),
                    host: b.host.clone(),
                    project_count: 1,
                    capabilities: Self::capabilities_of(b.tracker),
                    configured: true,
                    detail: None,
                });
        }
        let mut host_accounts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for b in &scopes {
            host_accounts
                .entry(b.host.clone())
                .or_default()
                .insert(viewer_key(b));
        }
        let mut unusable: BTreeMap<String, String> = BTreeMap::new();
        let mut usable: BTreeSet<String> = BTreeSet::new();

        // The scopes are read four at a time.
        for chunk in scopes.chunks(SCOPE_CONCURRENCY) {
            let pages: Vec<(Bound, Option<String>, Result<super::Page, TrackerError>)> =
                std::thread::scope(|s| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|b| {
                            let viewers = &viewers;
                            s.spawn(move || {
                                let key = cursor_key(b);
                                let cursor =
                                    input.cursors.as_ref().and_then(|c| c.get(&key)).cloned();
                                // A continuation names the scopes it wants.
                                if input.cursors.is_some() && cursor.is_none() {
                                    return None;
                                }
                                let whose = if involvement == Involvement::All {
                                    Ok(Whose {
                                        involvement,
                                        viewer: String::new(),
                                    })
                                } else {
                                    match viewers.get(&viewer_key(b)) {
                                        Some(Ok(v)) => Ok(Whose {
                                            involvement,
                                            viewer: v.clone(),
                                        }),
                                        Some(Err(e)) => Err(e.clone()),
                                        None => {
                                            Err(TrackerError::failed(b.tracker, "listIssues", ""))
                                        }
                                    }
                                };
                                let page = whose.and_then(|whose| {
                                    self.tracker_for(b)
                                        .ok_or_else(|| {
                                            TrackerError::failed(b.tracker, "listIssues", "")
                                        })?
                                        .list(&ListQuery {
                                            host: b.host.clone(),
                                            scope: b.scope.clone(),
                                            state: input.state,
                                            whose,
                                            limit,
                                            query: input.query.clone(),
                                            labels: input.labels.clone(),
                                            assignee: input.assignee.clone(),
                                            sort: input.sort,
                                            cursor: cursor.clone(),
                                        })
                                });
                                Some((b.clone(), cursor, page))
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .filter_map(|h| h.join().ok().flatten())
                        .collect()
                });
            for (b, cursor, page) in pages {
                let key = cursor_key(&b);
                match page {
                    Err(failure) => {
                        if let Some(c) = cursor {
                            result.next_cursors.insert(key, c);
                        }
                        if failure.unusable() {
                            unusable.insert(viewer_key(&b), failure.text());
                        } else {
                            usable.insert(b.host.clone());
                        }
                        // A fork or a multi-team binding reads several scopes; the failure
                        // names its own.
                        let forked = supported
                            .iter()
                            .any(|o| o.project.id == b.project.id && o.scope != b.scope);
                        result.errors.push(ProjectError {
                            project_id: b.project.id.clone(),
                            project_title: if forked {
                                format!("{} ({})", b.project.title, b.scope)
                            } else {
                                b.project.title.clone()
                            },
                            message: failure.text(),
                        });
                    }
                    Ok(page) => {
                        usable.insert(b.host.clone());
                        for mut item in page.items {
                            item.tracker = b.tracker.to_owned();
                            item.host = b.host.clone();
                            item.scope = b.scope.clone();
                            result.entries.push(ListEntry {
                                summary: item,
                                project_id: b.project.id.clone(),
                                project_title: b.project.title.clone(),
                            });
                        }
                        if let Some(c) = page.next_cursor {
                            result.next_cursors.insert(key, c);
                        }
                    }
                }
            }
        }
        for (host, accounts) in &host_accounts {
            let details: Vec<Option<&String>> = accounts.iter().map(|a| unusable.get(a)).collect();
            if let Some(t) = trackers.get_mut(host)
                && !usable.contains(host)
                && !details.contains(&None)
            {
                t.configured = false;
                t.detail = details.first().copied().flatten().cloned();
            }
        }
        for (host, (tracker, projects)) in unimplemented {
            trackers.insert(
                host.clone(),
                TrackerSummary {
                    tracker,
                    host,
                    project_count: projects.len(),
                    capabilities: None,
                    configured: false,
                    detail: Some("Issues cannot be browsed for this host yet.".to_owned()),
                },
            );
        }
        let parse = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s).map_or(i64::MIN, |d| d.timestamp_millis())
        };
        let field = |e: &ListEntry| {
            if input.sort == Sort::Created {
                e.summary.created_at.clone()
            } else {
                e.summary.updated_at.clone()
            }
        };
        result.entries.sort_by(|a, b| {
            let (fa, fb) = (field(a), field(b));
            parse(&fb).cmp(&parse(&fa)).then(fb.cmp(&fa))
        });
        result.trackers = trackers.into_values().collect();
        result.scopes = scopes
            .iter()
            .map(|b| ScopeRef {
                project_id: b.project.id.clone(),
                tracker: b.tracker.to_owned(),
                host: Some(b.host.clone()),
                scope: b.scope.clone(),
            })
            .collect();
        result
    }

    fn to_detail(b: &Bound, writable: bool, mut d: Detail) -> Detail {
        d.summary.tracker = b.tracker.to_owned();
        d.summary.host = b.host.clone();
        d.summary.scope = b.scope.clone();
        d.project_id = b.project.id.to_string();
        d.project_title = b.project.title.clone();
        d.writable = writable;
        d.capabilities = Self::capabilities_of(b.tracker).unwrap_or_default();
        d
    }

    fn tracker_or_unsupported(&self, b: &Bound) -> Result<Box<dyn Tracker>, IssueError> {
        self.tracker_for(b).ok_or_else(unsupported_project)
    }

    pub fn detail(&self, r: &Ref) -> Result<Detail, IssueError> {
        let (b, writable) = self.require_project(&Self::scope_ref(r))?;
        let d = self
            .tracker_or_unsupported(&b)?
            .issue(&Self::target_of(&b, &r.key))
            .map_err(|e| to_issue_error("detail", e))?;
        Ok(Self::to_detail(&b, writable, d))
    }

    pub fn link_metadata(&self, r: &Ref) -> Result<LinkInfo, IssueError> {
        let (b, _) = self.require_project(&Self::scope_ref(r))?;
        self.tracker_or_unsupported(&b)?
            .link(&Self::target_of(&b, &r.key))
            .map_err(|e| to_issue_error("detail", e))
    }

    pub fn comments(&self, r: &Ref, cursor: &str) -> Result<CommentsPage, IssueError> {
        let (b, _) = self.require_project(&Self::scope_ref(r))?;
        self.tracker_or_unsupported(&b)?
            .comments(&Self::target_of(&b, &r.key), cursor)
            .map_err(|e| to_issue_error("comments", e))
    }

    pub fn candidates(&self, s: &ScopeRef, query: Option<&str>) -> Result<Candidates, IssueError> {
        let (b, _) = self.require_project(s)?;
        let t = self.tracker_or_unsupported(&b)?;
        let caps = t.capabilities();
        if !(caps.labels || caps.assignees) {
            return Err(unsupported("candidates", "labels or assignees"));
        }
        t.candidates(
            &b.host,
            &b.scope,
            query.map(str::trim).filter(|q| !q.is_empty()),
        )
        .map_err(|e| to_issue_error("candidates", e))
    }

    pub fn create(&self, input: &CreateInput) -> Result<Created, IssueError> {
        let b = self.require_writable(&input.scope, "create")?;
        let t = self.tracker_or_unsupported(&b)?;
        if !t.capabilities().create {
            return Err(unsupported("create", "filing issues"));
        }
        t.create(&Create {
            host: b.host.clone(),
            scope: b.scope.clone(),
            title: input.title.clone(),
            body: input.body.clone(),
            labels: input.labels.clone(),
            assignees: input.assignees.clone(),
        })
        .map_err(|e| to_issue_error("create", e))
    }

    pub fn comment(&self, r: &Ref, body: &str, audience: Option<&str>) -> Result<(), IssueError> {
        let b = self.require_writable(&Self::scope_ref(r), "comment")?;
        if body.trim().is_empty() {
            return Err(operation("comment", "A comment needs some text."));
        }
        let t = self.tracker_or_unsupported(&b)?;
        let caps = t.capabilities();
        if audience == Some("internal") && !caps.internal_comments {
            return Err(unsupported("comment", "internal notes"));
        }
        if !caps.comment {
            return Err(unsupported("comment", "comments"));
        }
        t.comment(&Self::target_of(&b, &r.key), body, audience)
            .map_err(|e| to_issue_error("comment", e))
    }

    pub fn update(&self, r: &Ref, u: &Update) -> Result<(), IssueError> {
        let b = self.require_writable(&Self::scope_ref(r), "update")?;
        let t = self.tracker_or_unsupported(&b)?;
        let caps = t.capabilities();
        let words = u.title.is_some() || u.body.is_some();
        if !words && u.labels.is_none() && u.assignees.is_none() {
            return Err(operation("update", "Nothing to change."));
        }
        if words && !caps.edit {
            return Err(unsupported("update", "editing the title or body"));
        }
        if u.labels.is_some() && !caps.labels {
            return Err(unsupported("update", "labels"));
        }
        if u.assignees.is_some() && !caps.assignees {
            return Err(unsupported("update", "assignees"));
        }
        t.update(&Self::target_of(&b, &r.key), u)
            .map_err(|e| to_issue_error("update", e))
    }

    /// Reacts to the issue (no `subject`) or one of its comments, or takes the reaction back.
    pub fn set_reaction(
        &self,
        r: &Ref,
        subject: Option<&str>,
        content: &str,
        reacted: bool,
    ) -> Result<(), IssueError> {
        let b = self.require_writable(&Self::scope_ref(r), "react")?;
        let t = self.tracker_or_unsupported(&b)?;
        if !t.capabilities().reactions {
            return Err(unsupported("react", "reactions"));
        }
        t.set_reaction(&Self::target_of(&b, &r.key), subject, content, reacted)
            .map_err(|e| to_issue_error("react", e))
    }

    pub fn set_state(&self, r: &Ref, state: &str) -> Result<(), IssueError> {
        let b = self.require_writable(&Self::scope_ref(r), "setState")?;
        self.tracker_or_unsupported(&b)?
            .set_state(&Self::target_of(&b, &r.key), state)
            .map_err(|e| to_issue_error("setState", e))
    }

    /// The tracker and container a project's own issues live in: the bound `scope` when named,
    /// else the one `key`'s prefix names, else the project's default.
    pub fn project_scope(
        &self,
        project_id: &ProjectId,
        key: Option<&str>,
        scope: Option<&str>,
    ) -> Result<ProjectScope, IssueError> {
        let supported: Vec<Bound> = self
            .bound(Some(project_id), &[])
            .into_iter()
            .filter(|b| self.tracker_for(b).is_some())
            .collect();
        if supported.is_empty() {
            return Err(unsupported_project());
        }
        let named = scope.map(|s| s.trim().to_lowercase());
        let prefix = key.map(str::to_lowercase);
        let own = match &named {
            None => supported
                .iter()
                .find(|c| {
                    prefix
                        .as_deref()
                        .is_some_and(|p| p.starts_with(&format!("{}-", c.scope.to_lowercase())))
                })
                .or(supported.first()),
            Some(n) => supported.iter().find(|c| c.scope.to_lowercase() == *n),
        };
        let own = own.ok_or_else(|| IssueError::Operation {
            operation: "scope".into(),
            detail: format!(
                "This project does not track {}. Use one of: {}.",
                scope.unwrap_or_default().trim(),
                supported
                    .iter()
                    .map(|c| c.scope.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            reason: Some("not-found"),
            retry_at: None,
        })?;
        Ok(ProjectScope {
            project_id: project_id.clone(),
            tracker: own.tracker.to_owned(),
            host: own.host.clone(),
            scope: own.scope.clone(),
        })
    }

    /// The tracker a URL names, with the issue it addresses: a git host's own link (the host a
    /// project is on), or a standalone tracker's.
    fn parse_url(
        &self,
        url: &str,
    ) -> Option<(&'static str, String, String, String, Option<String>)> {
        // (tracker, host, scope, key, workspace)
        if let Some(l) = super::linear::parse_issue_url(url) {
            return Some((LINEAR, l.host, l.scope, l.key, Some(l.workspace)));
        }
        if let Some(l) = super::jira::parse_issue_url(url) {
            return Some((JIRA, l.host, l.scope, l.key, Some(l.workspace)));
        }
        // A host whose hostname does not name it, such as GitHub Enterprise Server or a
        // self-hosted GitLab, is vouched for by a project on it.
        if let Some((host, scope, key)) = super::gitlab::parse_issue_url(url) {
            let vouched = host == "gitlab.com"
                || self
                    .bound(None, &[])
                    .iter()
                    .any(|b| b.tracker == GITLAB && b.host == host);
            return vouched.then_some((GITLAB, host, scope, key, None));
        }
        if let Some((host, scope, key)) = super::forgejo::parse_issue_url(url) {
            let vouched = crate::forge::kind_of_host(&host)
                == Some(crate::forge::ForgeKind::Forgejo)
                || self
                    .bound(None, &[])
                    .iter()
                    .any(|b| b.tracker == FORGEJO && b.host == host);
            if vouched {
                return Some((FORGEJO, host, scope, key, None));
            }
        }
        if let Some((host, scope, key)) = super::azure::parse_issue_url(url) {
            return Some((super::AZURE, host, scope, key, None));
        }
        let (host, scope, key) = github::parse_issue_url(url)?;
        let vouched = host == "github.com"
            || self
                .bound(None, &[])
                .iter()
                .any(|b| b.tracker == GITHUB && b.host == host);
        vouched.then_some((GITHUB, host, scope, key, None))
    }

    /// T3's client-side `resolveIssueLinkTarget`: where an issue link opens in the app, decided
    /// without asking a tracker. A git host's link needs a project on its host (read-only when
    /// no project's own scope matches); a Linear or Jira link needs a project bound to its
    /// team or project. `None` leaves the link to the browser.
    pub fn link_target(&self, url: &str, preferred: Option<&ProjectId>) -> Option<Resolved> {
        let (tracker, host, scope, key, _) = self.parse_url(url)?;
        let supported = self.bound(None, &[]);
        let on_tracker: Vec<&Bound> = supported
            .iter()
            .filter(|b| b.tracker == tracker && b.host == host)
            .collect();
        let scope_lc = scope.to_lowercase();
        let pick = |list: Vec<&Bound>| {
            list.iter()
                .find(|b| Some(&b.project.id) == preferred)
                .or(list.first())
                .map(|b| (*b).clone())
        };
        let own = pick(
            on_tracker
                .iter()
                .copied()
                .filter(|b| b.scope.to_lowercase() == scope_lc)
                .collect(),
        );
        let (served, writable) = match own {
            Some(b) => (b, true),
            // Another repository on a git host is lent a project on the host; a standalone
            // tracker's team must be bound.
            None if matches!(tracker, GITHUB | GITLAB | FORGEJO | super::AZURE) => {
                let mut b = pick(on_tracker.clone())?;
                b.scope = scope.clone();
                (b, false)
            }
            None => return None,
        };
        Some(Resolved {
            project_id: served.project.id,
            tracker: tracker.to_owned(),
            host: served.host,
            scope: served.scope,
            key,
            writable,
            issue: None,
        })
    }

    /// Resolves an issue URL through a matching project, preferring `preferred`; other scopes
    /// are read-only.
    pub fn resolve_url(
        &self,
        url: &str,
        preferred: Option<&ProjectId>,
    ) -> Result<Resolved, IssueError> {
        let (tracker, host, scope, key, workspace) =
            self.parse_url(url).ok_or_else(|| IssueError::Operation {
                operation: "resolveUrl".into(),
                detail: "This is not a recognised issue URL.".into(),
                reason: Some("not-found"),
                retry_at: None,
            })?;
        let supported = self.bound(None, &[]);
        let on_tracker: Vec<&Bound> = supported
            .iter()
            .filter(|b| b.tracker == tracker && b.host == host)
            .collect();
        let prefer = |list: Vec<&Bound>| -> Option<Bound> {
            list.iter()
                .find(|b| Some(&b.project.id) == preferred)
                .or(list.first())
                .map(|b| (*b).clone())
        };
        let scope_lc = scope.to_lowercase();
        let serve = |candidates: &[&Bound]| -> Option<(Bound, bool)> {
            let own = prefer(
                candidates
                    .iter()
                    .copied()
                    .filter(|b| b.scope.to_lowercase() == scope_lc)
                    .collect(),
            );
            let lender = own.clone().or_else(|| prefer(candidates.to_vec()))?;
            let mut served = lender.clone();
            if own.is_none() {
                served.scope = scope.clone();
            }
            Some((served, own.is_some()))
        };
        if workspace.is_none() {
            let Some((served, writable)) = serve(&on_tracker) else {
                return Err(operation(
                    "resolveUrl",
                    &format!(
                        "No project in Ochre is on {host}. Add any {host} project to read its issues."
                    ),
                ));
            };
            return Ok(Resolved {
                project_id: served.project.id,
                tracker: tracker.to_owned(),
                host: served.host,
                scope: served.scope,
                key,
                writable,
                issue: None,
            });
        }
        // Team keys repeat across workspaces, and each account reaches one: try the accounts in
        // preference order, and keep the one whose canonical issue URL names the link's
        // workspace.
        let workspace = workspace.unwrap_or_default();
        let canonical_matches = |url: &str| {
            match tracker {
                LINEAR => super::linear::parse_issue_url(url).map(|l| l.workspace),
                _ => super::jira::parse_issue_url(url).map(|l| l.workspace),
            }
            .is_some_and(|w| w == workspace)
        };
        let exact: Vec<&Bound> = on_tracker
            .iter()
            .copied()
            .filter(|b| b.scope.to_lowercase() == scope_lc)
            .collect();
        let preferred_first = |list: &[&Bound]| -> Vec<Bound> {
            list.iter()
                .filter(|b| Some(&b.project.id) == preferred)
                .chain(list.iter())
                .map(|b| (*b).clone())
                .collect()
        };
        let ordered: Vec<Bound> = preferred_first(&exact)
            .into_iter()
            .chain(preferred_first(&on_tracker))
            .collect();
        let mut accounts: Vec<Option<String>> = vec![];
        for b in &ordered {
            if !accounts.contains(&b.account_id) {
                accounts.push(b.account_id.clone());
            }
        }
        let not_in_workspace = || IssueError::Operation {
            operation: "resolveUrl".into(),
            detail: "This issue URL does not belong to the connected workspace.".into(),
            reason: Some("not-found"),
            retry_at: None,
        };
        if accounts.is_empty() {
            // No project is bound to the tracker: the caller's project reads the link with the
            // environment's credential.
            let project = preferred.ok_or_else(unsupported_project)?;
            let (served, _) = self.standalone_project(&ScopeRef {
                project_id: project.clone(),
                tracker: tracker.to_owned(),
                host: None,
                scope: scope.clone(),
            })?;
            let issue = self
                .tracker_or_unsupported(&served)?
                .issue(&Target {
                    host: served.host.clone(),
                    scope: scope.clone(),
                    key: key.clone(),
                })
                .map_err(|e| to_issue_error("resolveUrl", e))?;
            if !canonical_matches(&issue.summary.url) {
                return Err(not_in_workspace());
            }
            let detail = Self::to_detail(&served, true, issue);
            return Ok(Resolved {
                project_id: served.project.id,
                tracker: tracker.to_owned(),
                host: served.host,
                scope: served.scope,
                key,
                writable: true,
                issue: Some(Box::new(detail)),
            });
        }
        let mut failure: Option<IssueError> = None;
        for account in accounts {
            let group: Vec<&Bound> = on_tracker
                .iter()
                .copied()
                .filter(|b| b.account_id == account)
                .collect();
            let Some((served, writable)) = serve(&group) else {
                continue;
            };
            let read = self.tracker_or_unsupported(&served)?.issue(&Target {
                host: served.host.clone(),
                scope: scope.clone(),
                key: key.clone(),
            });
            match read {
                Err(e) => {
                    let e = to_issue_error("resolveUrl", e);
                    // Another workspace's account not having the key is a miss, not why the
                    // link failed.
                    if failure.as_ref().is_none_or(IssueError::is_not_found) {
                        failure = Some(e);
                    }
                }
                Ok(issue) if canonical_matches(&issue.summary.url) => {
                    let detail = Self::to_detail(&served, writable, issue);
                    return Ok(Resolved {
                        project_id: served.project.id,
                        tracker: tracker.to_owned(),
                        host: served.host,
                        scope: served.scope,
                        key,
                        writable,
                        issue: Some(Box::new(detail)),
                    });
                }
                Ok(_) => {}
            }
        }
        Err(failure.unwrap_or_else(not_in_workspace))
    }
}

/// Re-exported so the UI words a comment the way the tracker does.
pub type IssueComment = Comment;
/// Re-exported descriptor for settings.
pub type TrackerDescriptor = Descriptor;
