//! T3's pull request and CI agent tools (`apps/server/src/mcp/toolkits/pullRequests`) on the
//! facade. Each answers the JSON the MCP tool and the CLI return; failures are T3's messages.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use ochre_core::ThreadId;
use ochre_git::vcs;
use serde_json::{Value, json};

use crate::forge::{Forge, ForgeEnv, ForgeKind};
use crate::github::{CheckStatus, PrState, WatchCheck};
use crate::github_pr::{
    self as api, CheckRef, LineComment, MergeRequest, ReviewThread, check_status_name, iso,
    state_name,
};
use crate::pr_watch::{Target, TargetInput, change_request_url, parse_change_request_url};
use crate::source_control::{forget_pr_cache, lookup_pr, open_pr_into};

pub use ochre_wire::pull_requests::ReviewLine;

use crate::pr_page_ops::PageRefUrl as _;

use super::Ochre;

/// A delegated child's report is how its parent learns the PR, so the create result asks for it
/// (T3's `CHILD_PULL_REQUEST_REPORT_NEXT`).
pub const CHILD_PULL_REQUEST_REPORT_NEXT: &str =
    "End your reply with: PR <full URL>, head <SHA>, checks and reviews <state>.";

const BRANCH_HAS_NONE: &str =
    "This thread's branch has no known PR. Pass number, or open one with pull_request_create.";
const CURSOR_INVALID: &str =
    "This cursor is not from this tool. Pass a nextCursor from its last result.";
const CONVERSATION_PAGE_CHARS: usize = 32_000;
const THREAD_COMMENT_PAGES: usize = 4;
/// Diff pages searched for review comment lines; a PR past this is too big to review by line.
const REVIEW_DIFF_PAGES: usize = 10;
const DEFAULT_CHECK_LOGS: usize = 5;
pub const READ_SECTIONS: [&str; 6] = ["body", "checks", "threads", "comments", "diff", "artifacts"];

/// The longest artifact body a tool gets.
const ARTIFACT_BODY_CHARS: usize = 32_000;

/// Where a pull request tool works: the folder `gh` runs in, and the thread it acts for.
#[derive(Clone, Debug)]
pub struct PrScope {
    pub cwd: PathBuf,
    pub thread: Option<ThreadId>,
}

fn encode_cursor(v: &Value) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string())
}

fn decode_cursor(cursor: &str) -> Result<Value, String> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| CURSOR_INVALID.to_owned())?;
    serde_json::from_slice(&bytes).map_err(|_| CURSOR_INVALID.to_owned())
}

fn identity(t: &Target) -> Value {
    json!({ "host": t.host, "repository": t.repository, "number": t.number, "url": t.url })
}

/// What a pull request tool runs against: the host the checkout's remote is on, and how to
/// find that host again for a target on another.
pub(crate) struct PrCtx {
    pub env: ForgeEnv,
    pub forge: std::sync::Arc<dyn Forge>,
}

impl std::ops::Deref for PrCtx {
    type Target = dyn Forge;
    fn deref(&self) -> &Self::Target {
        &*self.forge
    }
}

impl PrCtx {
    /// The forge a target on `host` is read through: the checkout's own, unless the host is
    /// another's.
    fn forge_for(&self, host: &str) -> std::sync::Arc<dyn Forge> {
        match self.env.kind_for_host(host) {
            Some(kind) if kind != self.forge.kind() => self.env.forge_of(kind, self.forge.cwd()),
            _ => self.forge.clone(),
        }
    }
}

/// The host and repository the checkout points at.
pub(crate) fn default_repo(env: &ForgeEnv, cwd: &Path) -> Option<(String, String)> {
    env.target(cwd).map(|t| (t.host, t.repo))
}

/// The PR a tool acts on: a URL, a repository and number, or the checkout's branch (T3's
/// `locate`), with the forge that reads it.
fn locate(gh: &PrCtx, input: &TargetInput) -> Result<(Target, std::sync::Arc<dyn Forge>), String> {
    if let Some(url) = &input.url {
        let (_, target) = parse_change_request_url(url).ok_or_else(|| {
            format!(
                "{url} is not a {} URL.",
                gh.forge.kind().change_request().singular
            )
        })?;
        let forge = gh.forge_for(&target.host);
        return Ok((target, forge));
    }
    let default = default_repo(&gh.env, gh.cwd());
    if let Some(number) = input.number {
        let (host, repository) = match (&input.repository, &default) {
            (Some(r), d) => {
                let depth = r.split('/').count();
                if depth < 2
                    || r.split('/').any(str::is_empty)
                    || (gh.forge.kind() == ForgeKind::GitHub && depth != 2)
                {
                    return Err(format!("{r} is not an owner/name repository."));
                }
                let host = input
                    .host
                    .clone()
                    .or_else(|| d.as_ref().map(|(h, _)| h.clone()))
                    .unwrap_or_else(|| "github.com".to_owned());
                (host, r.clone())
            }
            (None, Some((h, r))) => (input.host.clone().unwrap_or_else(|| h.clone()), r.clone()),
            (None, None) => {
                return Err(
                    "Pass `url`, or `repository` with `number`: this folder is not a checkout of a GitHub or GitLab repository."
                        .into(),
                );
            }
        };
        let host = host.to_lowercase();
        let forge = gh.forge_for(&host);
        return Ok((
            Target {
                url: change_request_url(forge.kind(), &host, &repository, number),
                host,
                repository,
                number,
            },
            forge,
        ));
    }
    if input.repository.is_some() {
        return Err("Pass `number` with `repository`.".into());
    }
    let branch = vcs::current_branch(gh.cwd())
        .ok()
        .flatten()
        .ok_or_else(|| BRANCH_HAS_NONE.to_owned())?;
    let pr = match lookup_pr(&gh.env, gh.cwd(), &branch, true)? {
        Some(pr) => pr,
        None => lookup_pr(&gh.env, gh.cwd(), &branch, false)?
            .ok_or_else(|| BRANCH_HAS_NONE.to_owned())?,
    };
    let (host, repository) = default.ok_or_else(|| BRANCH_HAS_NONE.to_owned())?;
    Ok((
        Target {
            url: pr.url.clone(),
            host,
            repository,
            number: pr.number,
        },
        gh.forge.clone(),
    ))
}

fn check_json(c: &WatchCheck) -> Value {
    json!({
        "name": c.name,
        "status": check_status_name(c.status),
        "description": c.description,
        "url": c.url,
        "required": c.required,
    })
}

fn is_failed(c: &WatchCheck) -> bool {
    matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled)
}

/// One page of the read's conversation: review threads first, then comments, up to a size
/// budget (T3's `conversationPage`). Offsets index the unfiltered lists.
struct ConversationPage {
    threads: Vec<usize>,
    comments: Vec<usize>,
    next: Option<(Option<usize>, Option<usize>)>,
}

fn conversation_page(
    thread_items: &[Value],
    resolved: &[bool],
    comment_items: &[Value],
    start: (Option<usize>, Option<usize>),
    include_resolved: bool,
) -> ConversationPage {
    let (mut thread, mut comment) = (
        start.0.map(|t| t.min(thread_items.len())),
        start.1.map(|c| c.min(comment_items.len())),
    );
    let mut size = 0;
    let (mut threads, mut comments) = (vec![], vec![]);
    let mut fits = |item: &Value, taken: usize| {
        let next = size + item.to_string().chars().count();
        if next > CONVERSATION_PAGE_CHARS && taken > 0 {
            return false;
        }
        size = next;
        true
    };
    // Review threads come first: they hold the feedback an agent acts on.
    while let Some(t) = thread.filter(|t| *t < thread_items.len()) {
        if include_resolved || !resolved[t] {
            if !fits(&thread_items[t], threads.len() + comments.len()) {
                break;
            }
            threads.push(t);
        }
        thread = Some(t + 1);
    }
    let threads_done = thread.is_none_or(|t| t == thread_items.len());
    if threads_done {
        while let Some(c) = comment.filter(|c| *c < comment_items.len()) {
            if !fits(&comment_items[c], threads.len() + comments.len()) {
                break;
            }
            comments.push(c);
            comment = Some(c + 1);
        }
    }
    let done = threads_done && comment.is_none_or(|c| c == comment_items.len());
    ConversationPage {
        threads,
        comments,
        next: (!done).then_some((thread, comment)),
    }
}

/// A line a patch shows.
struct PatchLine {
    /// The file's name in the base, when the change renamed it.
    old_path: Option<String>,
    /// The number the line has on the other side, for a line that did not change.
    other_line: Option<u64>,
}

/// Where a line of `path` sits in a unified patch: the side it was asked on, when the patch
/// shows it (T3's `reviewPositionInPatch`).
fn line_in_patch(patch: &str, path: &str, line: u64, new_side: bool) -> Option<PatchLine> {
    let header_path = |text: &str, prefix: &str| -> Option<String> {
        let p = text[4..].split('\t').next()?.trim();
        let p = p.trim_matches('"');
        (p != "/dev/null").then(|| p.strip_prefix(prefix).unwrap_or(p).to_owned())
    };
    let hunk = |text: &str| -> Option<(u64, u64)> {
        let rest = text.strip_prefix("@@ -")?;
        let (old, rest) = rest.split_once(" +")?;
        let (new, _) = rest.split_once(" @@")?;
        let first = |s: &str| s.split(',').next()?.parse().ok();
        Some((first(old)?, first(new)?))
    };
    let (mut old_path, mut in_file, mut in_hunks) = (None::<String>, false, false);
    let (mut old_line, mut new_line) = (0u64, 0u64);
    let found = |old_path: Option<&String>, other_line| {
        Some(PatchLine {
            old_path: old_path.filter(|p| *p != path).cloned(),
            other_line,
        })
    };
    for text in patch.split('\n') {
        if text.starts_with("diff --git ") {
            (old_path, in_file, in_hunks) = (None, false, false);
        } else if !in_hunks && text.starts_with("--- ") {
            old_path = header_path(text, "a/");
        } else if !in_hunks && text.starts_with("+++ ") {
            in_file = header_path(text, "b/")
                .or_else(|| old_path.clone())
                .as_deref()
                == Some(path);
        } else if text.starts_with("@@") {
            let Some((o, n)) = hunk(text) else { continue };
            (in_hunks, old_line, new_line) = (true, o, n);
        } else if in_file && in_hunks {
            if text.starts_with('+') {
                if new_side && new_line == line {
                    return found(old_path.as_ref(), None);
                }
                new_line += 1;
            } else if text.starts_with('-') {
                if !new_side && old_line == line {
                    return found(old_path.as_ref(), None);
                }
                old_line += 1;
            } else if text.starts_with(' ') {
                let (own, other) = if new_side {
                    (new_line, old_line)
                } else {
                    (old_line, new_line)
                };
                if own == line {
                    return found(old_path.as_ref(), Some(other));
                }
                old_line += 1;
                new_line += 1;
            }
        }
    }
    None
}

/// The checks a tool names, or a pull request's failing ones (T3's `selectChecks`).
fn select_checks(checks: &[WatchCheck], named: Option<&str>) -> Result<Vec<CheckRef>, String> {
    let named = named.map(str::trim).map(str::to_lowercase);
    let matches: Vec<&WatchCheck> = match &named {
        None => checks.iter().filter(|c| is_failed(c)).collect(),
        Some(n) => checks
            .iter()
            .filter(|c| c.name.to_lowercase() == *n)
            .collect(),
    };
    if named.is_some() && matches.is_empty() {
        let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
        return Err(format!(
            "No check is named {}. Checks: {}.",
            named.unwrap_or_default(),
            if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(", ")
            }
        ));
    }
    Ok(matches
        .into_iter()
        .map(|c| CheckRef {
            name: c.name.clone(),
            url: c.url.clone(),
        })
        .collect())
}

/// The tool's arguments for `pull_request_read`.
#[derive(Clone, Debug, Default)]
pub struct ReadArgs {
    pub include: Vec<String>,
    pub include_resolved: bool,
    pub cursor: Option<String>,
    /// One artifact, by its number or its name, with its body.
    pub artifact: Option<String>,
}

/// Said about a listing with a query and more pages on a host that cannot search: Ochre matches
/// its rows after reading them, so a page without a match says nothing about the ones behind it.
/// (T3 passes such rows on unfiltered and says that instead, #63162.)
fn page_match_note(host: &str, can: crate::forge::Capabilities) -> Option<String> {
    (!can.search).then(|| {
        format!(
            "{host} cannot search PRs, so query was matched against this page only. Follow next_cursor for more, also when this page is empty."
        )
    })
}

/// What `pull_request_list` filters by.
#[derive(Clone, Debug, Default)]
pub struct ListArgs {
    pub state: Option<String>,
    pub involvement: Option<String>,
    pub query: Option<String>,
    pub limit: Option<u64>,
    pub cursor: Option<String>,
}

/// What `pull_request_create` opens.
#[derive(Clone, Debug, Default)]
pub struct CreateArgs {
    pub title: String,
    pub body: String,
    pub base: Option<String>,
    pub draft: bool,
    pub private: bool,
    pub labels: Option<Vec<String>>,
}

/// What `pull_request_update` changes.
#[derive(Clone, Debug, Default)]
pub struct UpdateArgs {
    pub title: Option<String>,
    pub body: Option<String>,
    pub ready: Option<bool>,
    pub state: Option<String>,
    pub add_labels: Option<Vec<String>>,
    pub remove_labels: Option<Vec<String>>,
    pub request_reviewers: Option<Vec<String>>,
}

/// What `pull_request_respond` posts.
#[derive(Clone, Debug, Default)]
pub struct RespondArgs {
    pub review_thread_id: Option<String>,
    pub body: Option<String>,
    pub resolved: Option<bool>,
}

/// What `pull_request_review` submits.
#[derive(Clone, Debug, Default)]
pub struct ReviewArgs {
    pub verdict: String,
    pub expected_head_sha: Option<String>,
    pub body: Option<String>,
    pub comments: Vec<ReviewLine>,
}

/// What `pull_request_merge` does.
#[derive(Clone, Debug, Default)]
pub struct MergeArgs {
    pub expected_head_sha: String,
    pub method: Option<String>,
    pub auto: bool,
    pub stack: bool,
}

fn blocking_error(e: tokio::task::JoinError) -> String {
    e.to_string()
}

impl Ochre {
    fn pr_ctx(&self, scope: &PrScope) -> PrCtx {
        let env = self.forge_env(&scope.cwd);
        let forge = env.forge(&scope.cwd);
        PrCtx { env, forge }
    }

    /// The folder a thread's pull request tools work in, or the project's.
    pub fn pr_scope(
        &self,
        thread: Option<&ThreadId>,
        project: Option<&ochre_core::ProjectId>,
    ) -> Result<PrScope, String> {
        match self.git_folder(thread, project) {
            Some(cwd) => Ok(PrScope {
                cwd,
                thread: thread.cloned(),
            }),
            None => Err(
                "Pass thread_id (or project_id): this MCP client is not running inside an Ochre thread."
                    .into(),
            ),
        }
    }

    /// [`Self::pr_scope`] for a tool that names a pull request's repository (`owner/name`) or its
    /// URL: the checkout of that repository among those the folder holds, else the folder's own.
    /// A folder that is none itself and holds several leaves it open without a name.
    pub fn pr_scope_of(
        &self,
        thread: Option<&ThreadId>,
        project: Option<&ochre_core::ProjectId>,
        repository: Option<&str>,
        url: Option<&str>,
    ) -> Result<PrScope, String> {
        let own = self.pr_scope(thread, project)?;
        let repositories = self.repositories_at(thread, project);
        if repositories.is_empty() {
            return Ok(own);
        }
        let named = url
            .and_then(parse_change_request_url)
            .map(|(_, t)| t.repository)
            .or_else(|| repository.map(str::to_owned));
        let plain = !crate::workspace_folders::in_repository(&own.cwd);
        let repo_of = |cwd: &Path| default_repo(&self.forge_env(cwd), cwd).map(|(_, repo)| repo);
        let Some(named) = named else {
            if !plain {
                return Ok(own);
            }
            let names: Vec<String> = repositories
                .iter()
                .filter_map(|r| repo_of(Path::new(&r.path)))
                .collect();
            return Err(format!(
                "This folder holds several repositories. Name one with `repository`: {}.",
                names.join(", ")
            ));
        };
        let is = |cwd: &Path| repo_of(cwd).is_some_and(|r| r.eq_ignore_ascii_case(&named));
        if !plain && is(&own.cwd) {
            return Ok(own);
        }
        let found = repositories.iter().find(|r| is(Path::new(&r.path)));
        Ok(match found.or(repositories.first().filter(|_| plain)) {
            Some(r) => PrScope {
                cwd: r.path.clone().into(),
                thread: own.thread,
            },
            None => own,
        })
    }

    /// Whether the thread's project is on a forge Ochre reads (GitHub); T3 hides the pull
    /// request tools from a thread whose project is not.
    pub fn thread_has_forge(&self, thread: &ThreadId) -> bool {
        let on_forge = |cwd: &Path| default_repo(&self.forge_env(cwd), cwd).is_some();
        self.git_folder(Some(thread), None).is_some_and(|cwd| {
            on_forge(&cwd)
                || (!crate::workspace_folders::in_repository(&cwd)
                    && self
                        .repositories_at(Some(thread), None)
                        .iter()
                        .any(|r| on_forge(Path::new(&r.path))))
        })
    }

    async fn pr_job<T: Send + 'static>(
        &self,
        scope: &PrScope,
        job: impl FnOnce(&PrCtx) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let gh = self.pr_ctx(scope);
        let cwd = scope.cwd.clone();
        let out = tokio::task::spawn_blocking(move || job(&gh))
            .await
            .map_err(blocking_error)?;
        // A write changes the pull request the checkout's status shows.
        if let Ok(Some(branch)) = vcs::current_branch(&cwd) {
            forget_pr_cache(&cwd, &branch);
        }
        out
    }

    /// `pull_request_read`: the PR's state and check counts, with `include` for detail.
    pub async fn pr_read(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        args: &ReadArgs,
    ) -> Result<Value, String> {
        let (input, args) = (input.clone(), args.clone());
        self.pr_job(scope, move |gh| read_pull_request(gh, &input, &args))
            .await
    }

    /// `pull_request_list`: the repository's PRs, recently updated first.
    pub async fn pr_list(&self, scope: &PrScope, args: &ListArgs) -> Result<Value, String> {
        let args = args.clone();
        self.pr_job(scope, move |gh| {
            let (host, repo) = default_repo(&gh.env, gh.cwd()).ok_or_else(|| {
                "No project in this environment is a checkout of a GitHub or GitLab repository, so its pull requests cannot be read here."
                    .to_owned()
            })?;
            let after = match &args.cursor {
                Some(c) => Some(
                    decode_cursor(c)?["after"]
                        .as_str()
                        .ok_or_else(|| CURSOR_INVALID.to_owned())?
                        .to_owned(),
                ),
                None => None,
            };
            let page = gh.search_pull_requests(
                &host,
                &repo,
                args.state.as_deref().unwrap_or("open"),
                args.involvement.as_deref().unwrap_or("all"),
                args.query.as_deref(),
                args.limit.unwrap_or(30),
                after.as_deref(),
            )?;
            let mut listed = json!({
                "pull_requests": page.rows.iter().map(|r| json!({
                    "number": r.number,
                    "title": r.title,
                    "url": r.url,
                    "author": r.author,
                    "head_branch": r.head_branch,
                    "base_branch": r.base_branch,
                    "state": state_name(r.state),
                    "is_draft": r.is_draft,
                    "review_decision": r.review_decision,
                    "checks_state": r.checks_state,
                    "updated_at": r.updated_at,
                })).collect::<Vec<_>>(),
                "truncated": page.truncated,
                "next_cursor": page.next_cursor.map(|c| encode_cursor(&json!({ "after": c }))),
            });
            if args.query.is_some()
                && !listed["next_cursor"].is_null()
                && let Some(note) = page_match_note(&host, gh.capabilities())
            {
                listed["note"] = json!(note);
            }
            Ok(listed)
        })
        .await
    }

    /// `pull_request_create`: pushes the thread's branch, then opens its PR and links it, or
    /// answers its open PR.
    pub async fn pr_create(&self, thread: &ThreadId, args: &CreateArgs) -> Result<Value, String> {
        let scope = self.pr_scope(Some(thread), None)?;
        let args = args.clone();
        let delegated = self.read(|s| {
            s.threads
                .get(thread)
                .is_some_and(|t| t.delegated_from.is_some() || t.provider_subagent.is_some())
        });
        let created = self
            .pr_job(&scope, move |gh| create_pull_request(gh, &args))
            .await?;
        let (target, was_created, note) = created;
        self.link_pull_requests(thread, std::slice::from_ref(&target))
            .await
            .map_err(|e| e.to_string())?;
        let mut v = identity(&target);
        v["created"] = json!(was_created);
        if let Some(note) = note {
            v["note"] = json!(note);
        }
        if delegated {
            v["next"] = json!(CHILD_PULL_REQUEST_REPORT_NEXT);
        }
        Ok(v)
    }

    /// `pull_request_update`: title, body, labels, reviewers, draft state, close and reopen.
    pub async fn pr_update(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        args: &UpdateArgs,
    ) -> Result<Value, String> {
        if args.title.is_none()
            && args.body.is_none()
            && args.ready.is_none()
            && args.state.is_none()
            && args.add_labels.is_none()
            && args.remove_labels.is_none()
            && args.request_reviewers.is_none()
        {
            return Err(
                "Pass title, body, ready, state, add_labels, remove_labels, or request_reviewers."
                    .into(),
            );
        }
        let (input, args) = (input.clone(), args.clone());
        self.pr_job(scope, move |gh| {
            let (t, gh) = locate(gh, &input)?;
            let (h, r, n) = (t.host.as_str(), t.repository.as_str(), t.number);
            if args.title.is_some() || args.body.is_some() {
                gh.edit_pull_request(h, r, n, args.title.as_deref(), args.body.as_deref())?;
            }
            for (labels, applied) in [(&args.add_labels, true), (&args.remove_labels, false)] {
                if let Some(labels) = labels {
                    gh.set_labels(h, r, n, labels, applied)?;
                }
            }
            if let Some(names) = &args.request_reviewers {
                gh.request_reviewers(h, r, n, names)?;
            }
            if let Some(ready) = args.ready {
                gh.set_ready(h, r, n, ready)?;
            }
            if let Some(state) = &args.state {
                gh.set_open(h, r, n, state != "closed")?;
            }
            Ok(identity(&t))
        })
        .await
    }

    /// `pull_request_respond`: reply to, resolve or reopen a review thread, or comment on the
    /// PR.
    pub async fn pr_respond(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        args: &RespondArgs,
    ) -> Result<Value, String> {
        if args.body.is_none() && (args.review_thread_id.is_none() || args.resolved.is_none()) {
            return Err("Pass body, or review_thread_id with resolved.".into());
        }
        if args.review_thread_id.is_none() && args.resolved.is_some() {
            return Err("resolved needs review_thread_id.".into());
        }
        let (input, args) = (input.clone(), args.clone());
        self.pr_job(scope, move |gh| {
            let (t, gh) = locate(gh, &input)?;
            let (h, r, n) = (t.host.as_str(), t.repository.as_str(), t.number);
            if let Some(body) = &args.body {
                match &args.review_thread_id {
                    None => gh.comment(h, r, n, body)?,
                    Some(thread) => gh.reply_to_thread(h, r, n, thread, body)?,
                }
            }
            if let (Some(thread), Some(resolved)) = (&args.review_thread_id, args.resolved) {
                gh.set_thread_resolved(h, r, n, thread, resolved)
                    .map_err(|e| {
                        if args.body.is_none() {
                            e
                        } else {
                            // A retry with the body would post the reply twice.
                            format!(
                                "The reply was posted, but setting resolved failed: {e} Retry without body."
                            )
                        }
                    })?;
            }
            let mut v = identity(&t);
            v["replied"] = json!(args.body.is_some());
            v["resolved"] = json!(args.resolved);
            Ok(v)
        })
        .await
    }

    /// `pull_request_review`: approve, request changes or comment, with line comments.
    pub async fn pr_review(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        args: &ReviewArgs,
    ) -> Result<Value, String> {
        if args.verdict == "approve" && args.expected_head_sha.is_none() {
            return Err("Approving needs expected_head_sha: the head_sha pull_request_read reported for the commits you reviewed.".into());
        }
        let (input, args) = (input.clone(), args.clone());
        self.pr_job(scope, move |gh| {
            let (t, gh) = locate(gh, &input)?;
            let comments = place_review_comments(&*gh, &t, &args.comments)?;
            gh.submit_review(
                &t.host,
                &t.repository,
                t.number,
                &args.verdict,
                args.body.as_deref().unwrap_or_default(),
                &comments,
                args.expected_head_sha.as_deref(),
            )?;
            Ok(identity(&t))
        })
        .await
    }

    /// `pull_request_merge`: merges, arms auto-merge, or merges the stack below too.
    pub async fn pr_merge(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        args: &MergeArgs,
    ) -> Result<Value, String> {
        let (input, args) = (input.clone(), args.clone());
        let remove_agent_credits = self
            .folder_settings(&scope.cwd)
            .remove_agent_credits_on_merge;
        self.pr_job(scope, move |gh| {
            let (t, gh) = locate(gh, &input)?;
            let stack = if args.stack {
                Some(stack_merge_scope(&*gh, &t, &args.expected_head_sha)?)
            } else {
                None
            };
            gh.merge_pull_request(
                &t.host,
                &t.repository,
                t.number,
                &MergeRequest {
                    method: args.method.clone().unwrap_or_else(|| "merge".into()),
                    auto: args.auto,
                    expected_head_sha: args.expected_head_sha.clone(),
                    remove_agent_credits,
                    stack,
                },
            )?;
            let mut v = identity(&t);
            match gh.pull_request(&t.host, &t.repository, t.number) {
                Ok(after) => v["state"] = json!(state_name(after.state)),
                // The host has acted by now: an error here would invite a second merge.
                Err(e) => {
                    let (done, again) = if args.auto {
                        ("Auto-merge is on", "enable it")
                    } else {
                        ("The host accepted the merge", "merge")
                    };
                    v["state"] = Value::Null;
                    v["note"] = json!(format!(
                        "{done}, but reading the PR afterwards failed: {e} Do not {again} again. pull_request_read shows its state."
                    ));
                }
            }
            Ok(v)
        })
        .await
    }

    /// `ci_logs`: the tail of the failing checks' logs, or one named check's.
    pub async fn ci_logs(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        check: Option<&str>,
        tail_lines: Option<u64>,
    ) -> Result<Value, String> {
        let (input, check) = (input.clone(), check.map(str::to_owned));
        let tail = tail_lines.unwrap_or(200) as usize;
        self.pr_job(scope, move |gh| {
            let (t, gh) = locate(gh, &input)?;
            let view = gh.pr_view(&t.host, &t.repository, t.number)?;
            let checks = select_checks(&view.checks, check.as_deref())?;
            // Many failing checks would flood the agent's context; the rest stay a name away.
            let (shown, rest) = if check.is_none() && checks.len() > DEFAULT_CHECK_LOGS {
                checks.split_at(DEFAULT_CHECK_LOGS)
            } else {
                (&checks[..], &checks[..0])
            };
            let mut logs = if shown.is_empty() {
                vec![]
            } else {
                gh.check_logs(&t.host, &t.repository, shown, tail)?
            };
            logs.extend(rest.iter().map(|c| api::CheckLog {
                name: c.name.clone(),
                url: c.url.clone(),
                log: None,
                truncated: false,
                detail: Some(
                    "Not read, to keep the reply short. Ask for this check by name.".into(),
                ),
            }));
            let mut v = identity(&t);
            v["checks"] = json!(
                logs.iter()
                    .map(|l| json!({
                        "name": l.name, "url": l.url, "log": l.log,
                        "truncated": l.truncated, "detail": l.detail,
                    }))
                    .collect::<Vec<_>>()
            );
            Ok(v)
        })
        .await
    }

    /// `ci_rerun`: re-runs the failing checks, or one named check.
    pub async fn ci_rerun(
        &self,
        scope: &PrScope,
        input: &TargetInput,
        check: Option<&str>,
    ) -> Result<Value, String> {
        let (input, check) = (input.clone(), check.map(str::to_owned));
        let result = self
            .pr_job(scope, move |gh| {
                let (t, gh) = locate(gh, &input)?;
                let view = gh.pr_view(&t.host, &t.repository, t.number)?;
                let checks = select_checks(&view.checks, check.as_deref())?;
                let reruns = if checks.is_empty() {
                    vec![]
                } else {
                    gh.rerun_checks(&t.host, &t.repository, &checks)
                };
                Ok((t, reruns))
            })
            .await?;
        let (t, reruns) = result;
        // Like a push, a re-run makes a watch's finished checks stale, so the thread keeps
        // working until a read sees them run.
        if reruns.iter().any(|c| c.rerun)
            && let Some(thread) = &scope.thread
        {
            let _ = self.reopen_watch_checks(thread).await;
        }
        let mut v = identity(&t);
        v["checks"] = json!(
            reruns
                .iter()
                .map(|c| json!({
                    "name": c.name, "rerun": c.rerun, "detail": c.detail,
                }))
                .collect::<Vec<_>>()
        );
        Ok(v)
    }

    /// The pull request a guide tool names, as the page reads it.
    async fn guide_target(
        &self,
        scope: &PrScope,
        input: &TargetInput,
    ) -> Result<crate::pr_page_ops::PageRef, String> {
        let input = input.clone();
        let (t, _) = self.pr_job(scope, move |gh| locate(gh, &input)).await?;
        let project_id = self
            .project_of_folder(&scope.cwd)
            .or_else(|| {
                scope
                    .thread
                    .as_ref()
                    .and_then(|t| self.read(|s| s.threads.get(t).map(|t| t.project_id.clone())))
            })
            .ok_or("No project reads this pull request.")?;
        Ok(crate::pr_page_ops::PageRef {
            project_id,
            host: t.host,
            repository: t.repository,
            number: t.number,
        })
    }

    /// `write_pull_request_guides`: starts a run per pull request and returns at once.
    pub async fn pr_guides_write(
        &self,
        scope: &PrScope,
        inputs: &[TargetInput],
    ) -> Result<Value, String> {
        let mut guides = vec![];
        for input in inputs {
            let r = match self.guide_target(scope, input).await {
                Ok(r) => r,
                Err(detail) => {
                    guides.push(json!({
                        "host": input.host.clone().unwrap_or_default(),
                        "repository": input.repository.clone().unwrap_or_default(),
                        "number": input.number.unwrap_or(0),
                        "url": input.url.clone().unwrap_or_default(),
                        "outcome": "failed",
                        "detail": detail,
                    }));
                    continue;
                }
            };
            let (outcome, detail) = match self.guide_generate(&r).await {
                Ok((_, true)) => ("started", Value::Null),
                Ok((_, false)) => ("running", Value::Null),
                Err(detail) => ("failed", json!(detail)),
            };
            guides.push(json!({
                "host": r.host, "repository": r.repository, "number": r.number, "url": r.url(),
                "outcome": outcome, "detail": detail,
            }));
        }
        Ok(json!({ "guides": guides }))
    }

    /// `read_pull_request_guide`: the stored guide and run state; never starts a run.
    pub async fn pr_guide_read(
        &self,
        scope: &PrScope,
        input: &TargetInput,
    ) -> Result<Value, String> {
        let r = self.guide_target(scope, input).await?;
        let result = self.guide_get(&r).await?;
        let stale = match (&result.guide, &result.current_head_sha) {
            (Some(g), Some(head)) => g.head_sha != *head,
            _ => false,
        };
        Ok(json!({
            "host": r.host, "repository": r.repository, "number": r.number, "url": r.url(),
            "guide": result.guide,
            "run": result.run,
            "current_head_sha": result.current_head_sha,
            "stale": stale,
        }))
    }

    /// Forgets which way a thread's watches last found their checks (T3's
    /// `thread.pull-request-watch.checks-reopen`).
    pub async fn reopen_watch_checks(&self, thread: &ThreadId) -> Result<(), String> {
        let mut links = self
            .thread_pull_requests(thread)
            .map_err(|e| e.to_string())?;
        if !links
            .iter()
            .any(|l| l.watch.as_ref().is_some_and(|w| w.checks_pending.is_some()))
        {
            return Ok(());
        }
        for link in &mut links {
            if let Some(w) = &mut link.watch {
                w.checks_pending = None;
            }
        }
        self.set_pull_request_links(thread, links)
            .await
            .map_err(|e| e.to_string())
    }
}

fn read_pull_request(gh: &PrCtx, input: &TargetInput, args: &ReadArgs) -> Result<Value, String> {
    let cursor = args.cursor.as_deref().map(decode_cursor).transpose()?;
    let (t, gh) = locate(gh, input)?;
    let gh = &*gh;
    let (h, r, n) = (t.host.as_str(), t.repository.as_str(), t.number);
    // A cursor continues the one section it came from, with that read's options.
    let (sections, include_resolved, start): (Vec<String>, bool, _) = match &cursor {
        None => (args.include.clone(), args.include_resolved, (None, None)),
        Some(c) if c.get("artifacts").is_some() => (vec!["artifacts".into()], false, (None, None)),
        Some(c) if c.get("diff").is_some() => (vec!["diff".into()], false, (None, None)),
        Some(c) => {
            let at = |k: &str| c.get(k).and_then(Value::as_u64).map(|v| v as usize);
            let (threads, comments) = (at("threads"), at("comments"));
            if !c.is_object() || c.get("include_resolved").is_none() {
                return Err(CURSOR_INVALID.into());
            }
            let mut s = vec![];
            if threads.is_some() {
                s.push("threads".to_owned());
            }
            if comments.is_some() {
                s.push("comments".to_owned());
            }
            (s, c["include_resolved"] == true, (threads, comments))
        }
    };
    let wants = |s: &str| sections.iter().any(|x| x == s);
    let view = gh.pr_view(h, r, n)?;
    let (threads, threads_truncated) = gh.review_threads(h, r, n)?;
    let diff = if wants("diff") {
        let diff_cursor = cursor
            .as_ref()
            .and_then(|c| c["diff"].as_str())
            .map(str::to_owned);
        Some(gh.pr_diff(h, r, n, diff_cursor.as_deref())?)
    } else {
        None
    };
    let mut v = identity(&t);
    v["title"] = json!(view.title);
    v["state"] = json!(state_name(view.state));
    v["is_draft"] = json!(view.is_draft);
    v["author"] = json!(view.author);
    v["head_branch"] = json!(view.head_branch);
    v["base_branch"] = json!(view.base_branch);
    v["head_sha"] = json!(view.head_sha);
    v["mergeability"] = json!(view.mergeability);
    v["behind_by"] = json!(view.behind_by);
    v["auto_merge_enabled"] = json!(view.auto_merge_enabled);
    v["checks"] = api::checks_summary(&view.checks, view.checks_incomplete);
    v["unresolved_threads"] = json!(threads.iter().filter(|t| !t.is_resolved).count());
    if threads_truncated {
        v["unresolved_threads_truncated"] = json!(true);
    }
    if wants("body") {
        v["body"] = json!(view.body);
    }
    if wants("checks") {
        v["check_runs"] = json!(view.checks.iter().map(check_json).collect::<Vec<_>>());
    }
    let (wants_threads, wants_comments) = (wants("threads"), wants("comments"));
    if wants_threads || wants_comments {
        let start = if cursor.as_ref().is_some_and(|c| c.get("threads").is_some()) {
            start
        } else {
            (wants_threads.then_some(0), wants_comments.then_some(0))
        };
        let (remarks, comments_capped) = if wants_comments {
            gh.conversation_capped(h, r, n)?
        } else {
            (vec![], false)
        };
        let resolved: Vec<bool> = threads.iter().map(|t| t.is_resolved).collect();
        let comment_json: Vec<Value> = remarks
            .iter()
            .map(|c| {
                let kind = if c.id.starts_with("review-comment:") {
                    "review-comment"
                } else if c.id.starts_with("review:") {
                    "review"
                } else {
                    "issue-comment"
                };
                json!({
                    "id": c.id,
                    "kind": kind,
                    "author": c.author,
                    "body": c.body,
                    "created_at": iso(c.created_at),
                    "path": c.path,
                    "review_state": c.review_state,
                })
            })
            .collect();
        let start = (
            start.0.filter(|_| wants_threads),
            start.1.filter(|_| wants_comments),
        );
        // Every thread is read for the count, but only the page's are expanded.
        let slim_threads: Vec<Value> = if wants_threads {
            threads.iter().map(thread_summary).collect()
        } else {
            vec![]
        };
        let page = conversation_page(
            &slim_threads,
            &resolved[..if wants_threads { resolved.len() } else { 0 }],
            &comment_json,
            start,
            include_resolved,
        );
        let mut conversation = json!({
            "truncated": (wants_comments && comments_capped) || (wants_threads && threads_truncated),
            "next_cursor": page.next.map(|(t, c)| encode_cursor(&json!({
                "threads": t, "comments": c, "include_resolved": include_resolved
            }))),
        });
        if wants_threads {
            conversation["review_threads"] = json!(
                page.threads
                    .iter()
                    .map(|i| thread_json(gh, h, &threads[*i]))
                    .collect::<Vec<_>>()
            );
        }
        if wants_comments {
            conversation["comments"] = json!(
                page.comments
                    .iter()
                    .map(|i| comment_json[*i].clone())
                    .collect::<Vec<_>>()
            );
        }
        v["conversation"] = conversation;
    }
    let artifact = match &cursor {
        Some(c) => c["artifact"].as_str().map(str::to_owned),
        None => args.artifact.clone(),
    };
    if wants("artifacts") || artifact.is_some() {
        // A cursor belongs to the commit it was read for.
        if cursor
            .as_ref()
            .is_some_and(|c| c["head_sha"] != json!(view.head_sha))
        {
            return Err(CURSOR_INVALID.into());
        }
        let page = cursor.as_ref().and_then(|c| c["artifacts"].as_u64());
        if let Some(read) = artifacts_json(
            gh,
            &t,
            view.head_sha.as_deref().unwrap_or(""),
            page,
            artifact.as_deref(),
        )? {
            v["artifacts"] = read;
        }
    }
    if let Some(d) = diff {
        v["diff"] = json!({
            "patch": d.patch,
            "truncated": d.truncated,
            "next_cursor": d.next_cursor.map(|c| encode_cursor(&json!({ "diff": c }))),
        });
    }
    Ok(v)
}

/// The `artifacts` section (T3's `readArtifacts`): names without bodies, or the one named with
/// its body. Nothing where the host has none or keeps them from this account.
fn artifacts_json(
    gh: &dyn Forge,
    t: &Target,
    head: &str,
    page: Option<u64>,
    named: Option<&str>,
) -> Result<Option<Value>, String> {
    if gh.kind() != crate::forge::ForgeKind::GitHub || t.host != "github.com" {
        return Ok(None);
    }
    let page = page.unwrap_or(1);
    let head_sha = Some(head).filter(|h| !h.is_empty());
    let read = match gh.artifacts(&t.host, &t.repository, t.number, page, head_sha) {
        Ok(read) => read,
        Err(e) => {
            use crate::forge::ForgeErrorReason::{Forbidden, NotFound};
            return match crate::forge::ForgeError::from_text(&e).reason {
                Forbidden | NotFound => Ok(None),
                _ => Err(e),
            };
        }
    };
    let items: Vec<Value> = read
        .items
        .iter()
        .filter(|a| named.is_none_or(|n| a.name == n || a.number.to_string() == n))
        .take(if named.is_some() { 1 } else { usize::MAX })
        .map(|a| {
            let mut row = json!({
                "number": a.number, "name": a.name, "type": a.kind,
                "commit_sha": a.commit_sha, "updated_at": a.updated_at,
            });
            if named.is_some() {
                row["body"] = json!(a.body.chars().take(ARTIFACT_BODY_CHARS).collect::<String>());
                if a.body.chars().nth(ARTIFACT_BODY_CHARS).is_some() {
                    row["truncated"] = json!(true);
                }
            }
            row
        })
        .collect();
    let more = read.has_next_page && (named.is_none() || items.is_empty());
    let next = more.then(|| {
        encode_cursor(&json!({ "artifacts": page + 1, "artifact": named, "head_sha": head }))
    });
    Ok(Some(json!({ "items": items, "next_cursor": next })))
}

/// What a thread costs a page: its own text, not the comments read past its first page.
fn thread_summary(t: &ReviewThread) -> Value {
    json!({
        "id": t.id, "path": t.path, "line": t.line,
        "is_resolved": t.is_resolved, "is_outdated": t.is_outdated,
        "comments": t.comments.iter().map(|c| json!({
            "author": c.author, "body": c.body, "created_at": c.created_at
        })).collect::<Vec<_>>(),
    })
}

/// A thread with its comments past the first page read too (T3's `restOfThread`).
fn thread_json(gh: &dyn Forge, host: &str, t: &ReviewThread) -> Value {
    let mut comments = t.comments.clone();
    let mut cursor = t.next_comments_cursor.clone();
    for _ in 0..THREAD_COMMENT_PAGES {
        let Some(after) = cursor.clone() else { break };
        match gh.thread_comments(host, &t.id, &after) {
            Ok((more, next)) => {
                comments.extend(more);
                cursor = next;
            }
            Err(_) => break,
        }
    }
    json!({
        "id": t.id, "path": t.path, "line": t.line,
        "is_resolved": t.is_resolved, "is_outdated": t.is_outdated,
        "comments": comments.iter().map(|c| json!({
            "author": c.author, "body": c.body, "created_at": c.created_at
        })).collect::<Vec<_>>(),
        "more_comments": cursor.is_some(),
    })
}

/// Pushes the branch and opens its PR, or finds the open one (T3's `createPullRequest`).
fn create_pull_request(
    gh: &PrCtx,
    args: &CreateArgs,
) -> Result<(Target, bool, Option<String>), String> {
    let terms = gh.forge.kind().change_request();
    if args.private {
        return Err(format!(
            "{} has no private {}. Nothing was pushed. Leave out private to open a public one.",
            gh.forge.kind().label(),
            terms.plural
        ));
    }
    let cwd = gh.cwd().to_owned();
    let target = gh
        .env
        .target(&cwd)
        .ok_or_else(|| crate::source_control::no_forge_reason(&cwd))?;
    let (host, repo) = (target.host.clone(), target.repo.clone());
    gh.check_auth(&host)?;
    let local = vcs::local_status(&cwd).map_err(|e| e.0)?;
    let branch = local
        .ref_name
        .clone()
        .ok_or("Cannot create a pull request from detached HEAD.")?;
    let provider_default = gh.default_branch(&host, &repo).ok().flatten();
    let base = match &args.base {
        Some(b) => b.clone(),
        None => vcs::pr_base(&cwd, &branch, provider_default.as_deref()).map_err(|e| e.0)?,
    };
    let head = crate::source_control::Head::of(&cwd, &branch, &target);
    if !head.cross && base == head.branch {
        return Err(format!(
            "{base} is the base branch. Check out a feature branch to create a pull request."
        ));
    }
    let elsewhere = vcs::pushes_elsewhere(&cwd, &branch).map_err(|e| e.0)?;
    if local.upstream.is_none() || local.ahead > 0 || elsewhere {
        vcs::push_branch(&cwd, Some(&branch)).map_err(|e| e.0)?;
    }
    let target_of = |number: u64| Target {
        url: change_request_url(gh.forge.kind(), &host, &repo, number),
        host: host.clone(),
        repository: repo.clone(),
        number,
    };
    let (pr, created) = match open_pr_into(&gh.env, &cwd, &branch, &base)? {
        Some(existing) => (existing, false),
        None => (
            gh.open_pull_request(
                &host,
                &repo,
                &base,
                head.name(),
                &args.title,
                &args.body,
                args.draft,
            )?,
            true,
        ),
    };
    let target = target_of(pr.number);
    if args.draft && !created && !pr.is_draft {
        // A retry finds the open PR and drafts it then.
        gh.set_ready(&host, &repo, pr.number, false)
            .map_err(|e| format!("Opened the pull request, but could not make it a draft: {e}"))?;
    }
    let note = args.labels.as_ref().and_then(|labels| {
        gh.set_labels(&host, &repo, pr.number, labels, true)
            .err()
            .map(|_| "Its labels could not be added. Add them with pull_request_update, which says why if it fails.".to_owned())
    });
    Ok((target, created, note))
}

fn place_review_comments(
    gh: &dyn Forge,
    t: &Target,
    comments: &[ReviewLine],
) -> Result<Vec<LineComment>, String> {
    let mut placed: Vec<Option<LineComment>> = vec![None; comments.len()];
    // Comments whose end line some page showed, so a failure names the line that is missing.
    let mut line_shown = vec![false; comments.len()];
    let mut cursor: Option<String> = None;
    for _ in 0..REVIEW_DIFF_PAGES {
        if placed.iter().all(Option::is_some) {
            break;
        }
        let diff = gh.pr_diff(&t.host, &t.repository, t.number, cursor.as_deref())?;
        for (i, c) in comments.iter().enumerate() {
            if placed[i].is_some() {
                continue;
            }
            let new_side = c.side.as_deref() != Some("old");
            let end = line_in_patch(&diff.patch, &c.path, c.line, new_side);
            let start = c
                .start_line
                .is_none_or(|s| line_in_patch(&diff.patch, &c.path, s, new_side).is_some());
            line_shown[i] |= end.is_some();
            if let (Some(end), true) = (end, start) {
                placed[i] = Some(LineComment {
                    path: c.path.clone(),
                    line: c.line,
                    start_line: c.start_line,
                    side: if new_side { "RIGHT" } else { "LEFT" },
                    old_path: end.old_path,
                    other_line: end.other_line,
                    body: c.body.clone(),
                });
            }
        }
        match diff.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    if let Some(i) = placed.iter().position(Option::is_none) {
        let c = &comments[i];
        let line = match c.start_line {
            Some(s) if line_shown[i] => s,
            _ => c.line,
        };
        return Err(format!(
            "{} line {line} ({} side) is not in this PR's diff. Comment on a changed line or one shown around it.",
            c.path,
            c.side.as_deref().unwrap_or("new")
        ));
    }
    Ok(placed.into_iter().flatten().collect())
}

/// The layers a stack merge is pinned to: every open layer from the bottom to this PR, at the
/// heads read now (T3's `stackMergeScope`).
fn stack_merge_scope(
    gh: &dyn Forge,
    t: &Target,
    expected_head_sha: &str,
) -> Result<(u64, Vec<(u64, String)>), String> {
    let not_in_stack = || {
        format!(
            "PR #{} is not in a stack this host can merge. Merge it without stack.",
            t.number
        )
    };
    let stack = gh
        .stack_of(&t.host, &t.repository, t.number)?
        .ok_or_else(not_in_stack)?;
    let end = stack
        .layers
        .iter()
        .position(|l| l.number == t.number)
        .ok_or_else(not_in_stack)?;
    let mut heads = vec![];
    for layer in &stack.layers[..=end] {
        if layer.state == PrState::Merged {
            continue;
        }
        let names_expected = layer
            .head_sha
            .as_deref()
            .is_some_and(|h| api::is_head_sha(h, expected_head_sha));
        let head = if layer.number != t.number || names_expected {
            layer.head_sha.clone()
        } else {
            Some(expected_head_sha.to_owned())
        };
        let head = head.ok_or_else(|| {
            format!(
                "The host did not report PR #{}'s head, so the stack cannot be pinned. Try again.",
                layer.number
            )
        })?;
        heads.push((layer.number, head));
    }
    Ok((stack.number, heads))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,4 @@\n fn a() {}\n-fn b() {}\n+fn b() { 1; }\n+fn c() {}\n fn d() {}\ndiff --git a/new.rs b/new.rs\n--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1,2 @@\n+x\n+y\n";

    #[test]
    fn lines_are_placed_on_the_side_the_diff_shows_them() {
        let line_in_patch = |patch: &str, path: &str, line, new_side| {
            super::line_in_patch(patch, path, line, new_side).is_some()
        };
        assert!(line_in_patch(PATCH, "src/lib.rs", 2, true), "added");
        assert!(line_in_patch(PATCH, "src/lib.rs", 3, true), "added");
        assert!(line_in_patch(PATCH, "src/lib.rs", 1, true), "context");
        assert!(line_in_patch(PATCH, "src/lib.rs", 4, true), "context after");
        assert!(
            line_in_patch(PATCH, "src/lib.rs", 2, false),
            "removed (old)"
        );
        assert!(!line_in_patch(PATCH, "src/lib.rs", 5, true));
        assert!(
            !line_in_patch(PATCH, "src/lib.rs", 4, false),
            "old has 3 lines"
        );
        assert!(line_in_patch(PATCH, "new.rs", 2, true));
        assert!(!line_in_patch(PATCH, "other.rs", 1, true));
    }

    #[test]
    fn a_conversation_page_stops_at_its_budget_and_continues() {
        let big = json!({ "body": "x".repeat(20_000) });
        let threads = vec![big.clone(), big.clone(), big];
        let page = conversation_page(&threads, &[false, true, false], &[], (Some(0), None), false);
        assert_eq!(page.threads, [0], "the next thread would pass the budget");
        assert_eq!(
            page.next,
            Some((Some(2), None)),
            "a resolved thread is stepped over"
        );
        let page = conversation_page(&threads, &[false, true, false], &[], (Some(2), None), false);
        assert_eq!(page.threads, [2], "a resolved thread is skipped");
        assert_eq!(page.next, None);
        let page = conversation_page(&threads, &[false, true, false], &[], (Some(1), None), true);
        assert_eq!(page.threads, [1], "resolved ones come with includeResolved");
    }

    #[test]
    fn cursors_round_trip_and_reject_strangers() {
        let c = encode_cursor(&json!({ "after": "x" }));
        assert_eq!(decode_cursor(&c).expect("round trip")["after"], "x");
        assert!(decode_cursor("not a cursor!").is_err());
    }

    #[test]
    fn a_host_that_cannot_search_says_that_a_page_is_not_everything() {
        use crate::forge::Capabilities;
        assert!(page_match_note("dev.azure.com", Capabilities::azure()).is_some());
        assert!(page_match_note("codeberg.org", Capabilities::forgejo()).is_some());
        assert!(page_match_note("github.com", Capabilities::github()).is_none());
        assert!(page_match_note("gitlab.com", Capabilities::gitlab()).is_none());
    }
}
