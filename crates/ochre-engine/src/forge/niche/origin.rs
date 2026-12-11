//! Cursor Origin (T3's `source-control-cursor-origin`): `https://api.cursor.com/v1/origin` with
//! the bearer token `origin auth token` prints. Minimal capabilities as T3's: merge and squash,
//! ready/draft, close/reopen, comments, threads and review; no reviewer requests, labels,
//! reactions, auto-merge or branch updates.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::{Value, json};

use crate::github::{CheckStatus, PrState, PullRequest, Remark, WatchCheck};
use crate::github_page::{CommitRow, MergeMethods};
use crate::github_pr::{LineComment, MergeRequest, ReviewThread, ThreadComment};
use crate::pr_page::{Actor, Label, ListState, Mergeability};

use super::{Rest, millis, text, trimmed};
use crate::forge::generic::{Cr, Host, ListQuery};
use crate::forge::{Capabilities, ForgeError, ForgeErrorReason, ForgeKind, ORIGIN_UNAUTHENTICATED};

pub const API: &str = "https://api.cursor.com/v1/origin";
const SESSION_TTL: Duration = Duration::from_secs(300);
const MISSING_TOKEN_TTL: Duration = Duration::from_secs(10);
const MAX_PAGES: usize = 10;

#[derive(Clone, Debug)]
pub struct OriginHost {
    token: Option<String>,
    origin: Option<PathBuf>,
    base: Option<String>,
    cwd: PathBuf,
}

type Cache = Mutex<Option<(Instant, Option<String>, PathBuf)>>;

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

impl OriginHost {
    pub fn new(
        token: Option<String>,
        origin: Option<PathBuf>,
        base: Option<String>,
        cwd: PathBuf,
    ) -> Self {
        Self {
            token,
            origin,
            base,
            cwd,
        }
    }

    /// The session token: a saved one, else what `origin auth token` prints (kept five
    /// minutes, a miss ten seconds).
    fn bearer(&self) -> Option<String> {
        if self.token.is_some() {
            return self.token.clone();
        }
        let bin = self.origin.clone()?;
        {
            let c = cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, tok, who)) = c.as_ref()
                && *who == bin
                && at.elapsed()
                    < if tok.is_some() {
                        SESSION_TTL
                    } else {
                        MISSING_TOKEN_TTL
                    }
            {
                return tok.clone();
            }
        }
        let mut c = Command::new(&bin);
        c.args(["auth", "token"])
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        let tok = c
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|t| !t.is_empty());
        *cache().lock().unwrap_or_else(|e| e.into_inner()) =
            Some((Instant::now(), tok.clone(), bin));
        tok
    }

    fn rest(&self) -> Rest {
        Rest {
            base: self.base.clone().unwrap_or_else(|| API.to_owned()),
            token: self.bearer(),
            label: "Cursor Origin",
            unauthenticated: ORIGIN_UNAUTHENTICATED,
        }
    }

    fn repo(repo: &str) -> Result<String, ForgeError> {
        let ok = repo.split('/').count() == 2 && repo.split('/').all(|s| !s.is_empty());
        if ok {
            Ok(format!(
                "repos/{}",
                repo.split('/')
                    .map(|s| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("/")
            ))
        } else {
            Err(ForgeError::failed(
                "Specify an Origin repository as owner/name or a Cursor Origin URL.",
            ))
        }
    }

    fn pull(repo: &str, n: u64, suffix: &str) -> Result<String, ForgeError> {
        Ok(format!("{}/pulls/{n}{suffix}", Self::repo(repo)?))
    }

    /// Every item of a page-token list under `key`, up to `MAX_PAGES`.
    fn items(&self, path: &str, key: &str) -> Result<(Vec<Value>, bool), ForgeError> {
        let rest = self.rest();
        let sep = if path.contains('?') { '&' } else { '?' };
        let (mut out, mut token) = (vec![], None::<String>);
        for _ in 0..MAX_PAGES {
            let url = match &token {
                Some(t) => format!("{path}{sep}pageToken={}", enc(t)),
                None => path.to_owned(),
            };
            let page = rest.get(&url)?;
            out.extend(page[key].as_array().cloned().unwrap_or_default());
            match trimmed(&page["nextPageToken"]) {
                Some(t) => token = Some(t),
                None => return Ok((out, false)),
            }
        }
        Ok((out, true))
    }
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Int64 fields arrive as strings.
fn int(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn actor(a: &Value) -> Option<Actor> {
    if let Some(u) = a["user"].as_object().map(|_| &a["user"]) {
        let login = trimmed(&u["handle"])
            .or_else(|| trimmed(&u["email"]))
            .or_else(|| trimmed(&u["displayName"]));
        if let Some(login) = login {
            return Some(Actor {
                login,
                name: trimmed(&u["displayName"]),
                is_bot: false,
            });
        }
    }
    let bot = if a["app"].is_object() {
        &a["app"]
    } else {
        &a["serviceAccount"]
    };
    let name = trimmed(&bot["displayName"]).or_else(|| trimmed(&bot["id"]))?;
    Some(Actor {
        login: name.clone(),
        name: Some(name),
        is_bot: true,
    })
}

fn pull_cr(p: &Value) -> Option<Cr> {
    let number = int(&p["number"])?;
    let mut cr = Cr::blank(number);
    cr.url = text(&p["webUrl"]);
    cr.title = text(&p["title"]);
    cr.body = p["body"].as_str().unwrap_or_default().to_owned();
    cr.author = actor(&p["author"]);
    cr.state = if p["merged"].as_bool() == Some(true)
        || !p["mergedAt"].is_null()
        || p["state"].as_str() == Some("merged")
    {
        PrState::Merged
    } else if p["state"].as_str() == Some("closed") {
        PrState::Closed
    } else {
        PrState::Open
    };
    cr.is_draft = p["draft"].as_bool() == Some(true);
    cr.head_branch = text(&p["head"]["ref"]);
    cr.base_branch = text(&p["base"]["ref"]);
    cr.head_sha = trimmed(&p["head"]["sha"]);
    cr.created_at = text(&p["createdAt"]);
    cr.updated_at = trimmed(&p["updatedAt"]).unwrap_or_else(|| cr.created_at.clone());
    cr.closed_at = trimmed(&p["closedAt"]);
    cr.merged_at = trimmed(&p["mergedAt"]);
    cr.additions = int(&p["additions"]).unwrap_or(0);
    cr.deletions = int(&p["deletions"]).unwrap_or(0);
    cr.changed_files = int(&p["changedFiles"]).unwrap_or(0);
    cr.labels = p["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            Some(Label {
                name: trimmed(&l["name"])?,
                color: trimmed(&l["color"]),
            })
        })
        .collect();
    // Whether the head merges cleanly into the base, from the merge commit Origin prepared for
    // the latest version: it only answers while that version is built on the current head.
    let version_head = trimmed(&p["version"]["headSha"]);
    cr.mergeability = if cr.head_sha.is_none() || version_head != cr.head_sha {
        Mergeability::Unknown
    } else {
        match p["version"]["potentialMergeCommit"]["state"].as_str() {
            Some("prepared") => Mergeability::Mergeable,
            Some("merge_conflict") => Mergeability::Conflicting,
            _ => Mergeability::Unknown,
        }
    };
    Some(cr)
}

fn check(run: &Value) -> Option<WatchCheck> {
    let status = if run["status"].as_str() != Some("completed") {
        if run["status"].as_str() == Some("failing") {
            CheckStatus::Failure
        } else {
            CheckStatus::Pending
        }
    } else {
        match run["conclusion"].as_str() {
            Some("success") => CheckStatus::Success,
            Some("skipped") => CheckStatus::Skipped,
            Some("neutral" | "stale") => CheckStatus::Neutral,
            Some("cancelled") => CheckStatus::Cancelled,
            Some("action_required") => CheckStatus::ActionRequired,
            _ => CheckStatus::Failure,
        }
    };
    Some(WatchCheck {
        name: trimmed(&run["name"])?,
        status,
        url: trimmed(&run["detailsUrl"]),
        required: false,
        description: trimmed(&run["output"]["title"]),
    })
}

impl Host for OriginHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Origin
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::origin()
    }

    fn check_auth(&self, _host: &str) -> Result<(), String> {
        match self.bearer() {
            Some(_) => Ok(()),
            None => Err(ORIGIN_UNAUTHENTICATED.to_owned()),
        }
    }

    fn viewer(&self, _host: &str) -> Result<String, String> {
        let v = self.rest().get("user")?;
        trimmed(&v["handle"])
            .or_else(|| trimmed(&v["user"]["handle"]))
            .or_else(|| trimmed(&v["email"]))
            .ok_or_else(|| "Cursor Origin did not name the signed-in account.".to_owned())
    }

    fn default_branch(&self, _host: &str, repo: &str) -> Result<Option<String>, String> {
        Ok(trimmed(
            &self.rest().get(&Self::repo(repo)?)?["defaultBranch"],
        ))
    }

    fn list(&self, _host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        let rest = self.rest();
        let limit = q.limit.clamp(1, 100);
        let mut query = format!(
            "state={}&pageSize={limit}&sortBy=updated",
            match q.state {
                ListState::Open => "open",
                ListState::Closed => "closed",
                ListState::Merged => "merged",
                ListState::All => "all",
            }
        );
        if let Some(a) = q.author {
            query.push_str(&format!("&author={}", enc(a)));
        }
        let (mut token, mut page) = (None::<String>, 1);
        loop {
            let url = match &token {
                Some(t) => format!("{}/pulls?{query}&pageToken={}", Self::repo(repo)?, enc(t)),
                None => format!("{}/pulls?{query}", Self::repo(repo)?),
            };
            let body = rest.get(&url)?;
            let next = trimmed(&body["nextPageToken"]);
            if page >= q.page.max(1) {
                let mut crs: Vec<Cr> = body["pullRequests"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(pull_cr)
                    .collect();
                if let Some(b) = q.head_branch {
                    crs.retain(|c| c.head_branch == b);
                }
                if let Some(t) = q.text.map(str::to_ascii_lowercase) {
                    crs.retain(|c| c.title.to_ascii_lowercase().contains(&t));
                }
                return Ok((crs, next.is_some()));
            }
            match next {
                Some(n) => {
                    token = Some(n);
                    page += 1;
                }
                None => return Ok((vec![], false)),
            }
        }
    }

    fn get(&self, _host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        let v = self.rest().get(&Self::pull(repo, number, "")?)?;
        pull_cr(&v).ok_or_else(|| "Cursor Origin returned an incomplete pull request.".to_owned())
    }

    fn checks(&self, _host: &str, repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        let Some(sha) = &cr.head_sha else {
            return Ok((vec![], false));
        };
        let (runs, more) = self.items(
            &format!("{}/commits/{}/check-runs", Self::repo(repo)?, enc(sha)),
            "checkRuns",
        )?;
        let mut checks: Vec<WatchCheck> = runs.iter().filter_map(check).collect();
        checks.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
        Ok((checks, more))
    }

    fn remarks(&self, _host: &str, repo: &str, number: u64) -> Result<(Vec<Remark>, bool), String> {
        let (comments, c_more) = self.items(&Self::pull(repo, number, "/comments")?, "comments")?;
        let (reviews, r_more) = self.items(&Self::pull(repo, number, "/reviews")?, "reviews")?;
        let mut out: Vec<Remark> = comments
            .iter()
            .filter_map(|c| {
                Some(Remark {
                    id: trimmed(&c["id"])?,
                    author: actor(&c["author"]).map(|a| a.login),
                    body: c["body"].as_str().unwrap_or_default().to_owned(),
                    created_at: millis(&c["createdAt"])?,
                    edited_at: millis(&c["updatedAt"])
                        .filter(|u| Some(*u) != millis(&c["createdAt"])),
                    path: trimmed(&c["thread"]["path"]),
                    url: None,
                    review_state: None,
                })
            })
            .collect();
        out.extend(reviews.iter().filter_map(|r| {
            Some(Remark {
                id: format!("review:{}", trimmed(&r["id"])?),
                author: actor(&r["author"]).map(|a| a.login),
                body: r["body"].as_str().unwrap_or_default().to_owned(),
                created_at: millis(&r["submittedAt"])?,
                edited_at: None,
                path: None,
                url: None,
                review_state: Some(
                    if !r["dismissal"]["dismissedAt"].is_null() {
                        "DISMISSED"
                    } else {
                        match r["verdict"].as_str().unwrap_or_default() {
                            "approve" => "APPROVED",
                            "request_changes" => "CHANGES_REQUESTED",
                            _ => "COMMENTED",
                        }
                    }
                    .to_owned(),
                ),
            })
        }));
        out.sort_by_key(|r| r.created_at);
        Ok((out, c_more || r_more))
    }

    fn threads(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let (comments, more) = self.items(&Self::pull(repo, number, "/comments")?, "comments")?;
        let mut threads: Vec<ReviewThread> = vec![];
        for c in &comments {
            let t = &c["thread"];
            let (Some(id), Some(path)) = (trimmed(&t["id"]), trimmed(&t["path"])) else {
                continue;
            };
            let comment = ThreadComment {
                id: None,
                author: actor(&c["author"]).map(|a| a.login),
                body: c["body"].as_str().unwrap_or_default().to_owned(),
                created_at: text(&c["createdAt"]),
            };
            match threads.iter_mut().find(|x| x.id == id) {
                Some(x) => x.comments.push(comment),
                None => threads.push(ReviewThread {
                    id,
                    path,
                    line: int(&t["endLine"])
                        .or_else(|| int(&t["startLine"]))
                        .filter(|l| *l > 0),
                    is_resolved: !t["resolvedAt"].is_null(),
                    is_outdated: false,
                    comments: vec![comment],
                    next_comments_cursor: None,
                }),
            }
        }
        Ok((threads, more))
    }

    fn commits(&self, _host: &str, repo: &str, number: u64) -> Result<Vec<CommitRow>, String> {
        let (rows, _) = self.items(&Self::pull(repo, number, "/commits")?, "commits")?;
        Ok(rows
            .iter()
            .map(|c| CommitRow {
                sha: text(&c["sha"]),
                headline: c["commit"]["message"]
                    .as_str()
                    .and_then(|m| m.lines().next())
                    .unwrap_or_default()
                    .to_owned(),
                committed_at: text(&c["commit"]["committer"]["date"]),
                author: None,
            })
            .collect())
    }

    fn verdicts(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<(String, String)>, String> {
        let (reviews, _) = self.items(&Self::pull(repo, number, "/reviews")?, "reviews")?;
        let mut out: Vec<(String, String)> = vec![];
        for r in &reviews {
            let Some(who) = actor(&r["author"]).map(|a| a.login) else {
                continue;
            };
            if !r["dismissal"]["dismissedAt"].is_null() {
                continue;
            }
            let outcome = match r["verdict"].as_str() {
                Some("approve") => "approved",
                Some("request_changes") => "changes-requested",
                _ => continue,
            };
            out.retain(|(w, _)| !w.eq_ignore_ascii_case(&who));
            out.push((who, outcome.to_owned()));
        }
        Ok(out)
    }

    /// A unified patch for the files the pull request touches, from GitHub-style hunks.
    fn diff(&self, _host: &str, repo: &str, number: u64) -> Result<String, String> {
        let (files, _) = self.items(&Self::pull(repo, number, "/files")?, "files")?;
        let mut out = String::new();
        for f in &files {
            let new = text(&f["filename"]);
            let old = trimmed(&f["previousFilename"]).unwrap_or_else(|| new.clone());
            out.push_str(&format!(
                "diff --git a/{old} b/{new}\n--- a/{old}\n+++ b/{new}\n"
            ));
            let patch = f["patch"].as_str().unwrap_or_default();
            out.push_str(patch);
            if !patch.is_empty() && !patch.ends_with('\n') {
                out.push('\n');
            }
        }
        Ok(out)
    }

    fn merge_methods(&self, _host: &str, repo: &str) -> MergeMethods {
        let r = Self::repo(repo)
            .ok()
            .and_then(|p| self.rest().get(&p).ok())
            .unwrap_or(Value::Null);
        // Origin merges with a merge commit or a squash; it has no rebase merge.
        MergeMethods {
            merge: r["allowMergeCommit"].as_bool().unwrap_or(true),
            squash: r["allowSquashMerge"].as_bool().unwrap_or(true),
            rebase: false,
            auto_merge: false,
            delete_branch_on_merge: false,
        }
    }

    fn edit_pull_request(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        let mut payload = json!({});
        if let Some(t) = title {
            payload["title"] = json!(t);
        }
        if let Some(b) = body {
            payload["body"] = json!(b);
        }
        self.rest()
            .send("PATCH", &Self::pull(repo, number, "")?, &payload)?;
        Ok(())
    }

    fn set_open(&self, _host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.rest().send(
            "PATCH",
            &Self::pull(repo, number, "")?,
            &json!({ "state": if open { "open" } else { "closed" } }),
        )?;
        Ok(())
    }

    fn set_ready(&self, _host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String> {
        self.rest().send(
            "PATCH",
            &Self::pull(repo, number, "")?,
            &json!({ "draft": !ready }),
        )?;
        Ok(())
    }

    fn comment(&self, _host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.rest().send(
            "POST",
            &Self::pull(repo, number, "/comments")?,
            &json!({ "body": body }),
        )?;
        Ok(())
    }

    fn reply_to_thread(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<(), String> {
        self.rest().send(
            "POST",
            &Self::pull(repo, number, "/comments")?,
            &json!({ "body": body, "threadId": thread_id }),
        )?;
        Ok(())
    }

    fn set_thread_resolved(
        &self,
        _host: &str,
        repo: &str,
        _number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        self.rest().send(
            "PATCH",
            &format!("{}/pulls/threads/{}", Self::repo(repo)?, enc(thread_id)),
            &json!({ "resolved": resolved }),
        )?;
        Ok(())
    }

    fn submit_review(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        verdict: &str,
        body: &str,
        comments: &[LineComment],
        _expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        let lines: Vec<Value> = comments
            .iter()
            .map(|c| {
                json!({
                    "body": c.body,
                    "inline": {
                        "path": c.path,
                        "side": if c.side == "LEFT" { "left" } else { "right" },
                        "startLine": c.start_line.unwrap_or(c.line), "endLine": c.line,
                    },
                })
            })
            .collect();
        self.rest().send(
            "POST",
            &Self::pull(repo, number, "/reviews")?,
            &json!({
                "verdict": if verdict == "request-changes" { "request_changes" } else { verdict },
                "body": body, "comments": lines,
            }),
        )?;
        Ok(())
    }

    fn merge_pull_request(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        if req.stack.is_some() {
            return Err(self.unsupported("stacked merge"));
        }
        if req.auto || req.method == "rebase" {
            return Err(self.unsupported("this merge"));
        }
        self.rest().send(
            "POST",
            &Self::pull(repo, number, "/merge")?,
            &json!({ "mergeMethod": if req.method == "squash" { "squash" } else { "merge" } }),
        )?;
        Ok(())
    }

    fn open_pull_request(
        &self,
        _host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<PullRequest, String> {
        // Origin creates drafts unless told otherwise, so `draft` is always sent.
        let v = self.rest().send(
            "POST",
            &format!("{}/pulls", Self::repo(repo)?),
            &json!({ "title": title, "body": body, "head": head, "base": base, "draft": draft }),
        )?;
        match pull_cr(&v) {
            Some(c) => Ok(c.summary()),
            None => Err(ForgeError::new(
                ForgeErrorReason::Failed,
                "Cursor Origin returned no pull request.",
            )
            .message),
        }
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
        self.open_pull_request(host, repo, base, head, title, body, false)
    }
}
