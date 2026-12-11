//! GitCafe (T3's `source-control-gitcafe`): `https://git.cafe/api` with a bearer token.
//! Every write is fenced by the pull request's `version`. Not ported: native stacks, labels,
//! reactions and reviewer lookups (the read and write paths below are the ones the page,
//! the agent tools and the watch use); line comments are not offered by GitCafe either.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::github::{CheckStatus, PrState, PullRequest, Remark, WatchCheck};
use crate::github_page::{CommitRow, MergeMethods};
use crate::github_pr::{MergeRequest, ReviewThread, ThreadComment};
use crate::pr_page::{Actor, Label, ListState, Mergeability};

use super::{Rest, iso, millis, render_hunks, text, trimmed};
use crate::forge::generic::{Cr, Host, ListQuery};
use crate::forge::{Capabilities, ForgeError, ForgeKind, GITCAFE_UNAUTHENTICATED};

const PAGE: u64 = 100;
const MAX_PAGES: usize = 10;
const DIFF_FILES_BATCH: usize = 64;
const CHANGES_PAGE_LIMIT: usize = 500;
const MAX_CHANGE_PAGES: usize = 20;
const HOSTS: [&str; 2] = ["git.cafe", "staging.git.cafe"];

#[derive(Clone, Debug)]
pub struct GitCafeHost {
    token: Option<String>,
    base: Option<String>,
    cwd: PathBuf,
}

impl GitCafeHost {
    pub fn new(token: Option<String>, base: Option<String>, cwd: PathBuf) -> Self {
        Self { token, base, cwd }
    }

    fn rest(&self, host: &str) -> Result<Rest, ForgeError> {
        // Remote URLs must not send tokens outside GitCafe's hosts.
        let host = host.trim().to_ascii_lowercase();
        if self.base.is_none() && !HOSTS.contains(&host.as_str()) {
            return Err(ForgeError::failed(format!(
                "GitCafe lives on {}, not {host}.",
                HOSTS.join(" and ")
            )));
        }
        Ok(Rest {
            base: self
                .base
                .clone()
                .unwrap_or_else(|| format!("https://{host}/api")),
            token: self.token.clone(),
            label: "GitCafe",
            unauthenticated: GITCAFE_UNAUTHENTICATED,
        })
    }

    fn base(repo: &str) -> Result<String, ForgeError> {
        let ok = repo.split('/').count() == 2
            && repo.split('/').all(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            });
        if ok {
            Ok(format!("repos/{repo}"))
        } else {
            Err(ForgeError::failed(
                "GitCafe serves owner/name repositories on git.cafe and staging.git.cafe.",
            ))
        }
    }

    fn pull(repo: &str, n: u64) -> Result<String, ForgeError> {
        Ok(format!("{}/pulls/{n}", Self::base(repo)?))
    }

    /// Every item of a page-token list, up to `MAX_PAGES` pages.
    fn items(&self, host: &str, path: &str) -> Result<(Vec<Value>, bool), ForgeError> {
        let rest = self.rest(host)?;
        let sep = if path.contains('?') { '&' } else { '?' };
        let (mut out, mut after) = (vec![], None::<String>);
        for _ in 0..MAX_PAGES {
            let url = match &after {
                Some(a) => format!("{path}{sep}limit={PAGE}&after={}", enc(a)),
                None => format!("{path}{sep}limit={PAGE}"),
            };
            let page = rest.get(&url)?;
            let items = page["items"].as_array().cloned().unwrap_or_default();
            let next = trimmed(&page["next"]).filter(|_| !items.is_empty());
            out.extend(items);
            match next {
                Some(n) => after = Some(n),
                None => return Ok((out, false)),
            }
        }
        Ok((out, true))
    }

    fn version(&self, host: &str, repo: &str, n: u64) -> Result<u64, ForgeError> {
        Ok(self.rest(host)?.get(&Self::pull(repo, n)?)?["version"]
            .as_u64()
            .unwrap_or(0))
    }
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn actor(a: &Value) -> Option<Actor> {
    match a["kind"].as_str()? {
        "local" => Some(Actor {
            login: trimmed(&a["handle"])?,
            name: trimmed(&a["displayName"]),
            is_bot: a["bot"].as_bool() == Some(true),
        }),
        "github" => Some(Actor {
            login: trimmed(&a["login"])?,
            name: None,
            // A mirrored GitHub account says it is a bot by its account type, not its login.
            is_bot: a["accountType"].as_str() == Some("bot"),
        }),
        _ => None,
    }
}

fn pull_cr(host: &str, repo: &str, p: &Value) -> Option<Cr> {
    let number = p["number"].as_u64()?;
    let mut cr = Cr::blank(number);
    cr.url = format!("https://{host}/{repo}/pulls/{number}");
    cr.title = text(&p["title"]);
    cr.body = p["description"].as_str().unwrap_or_default().to_owned();
    cr.author = actor(&p["author"]);
    cr.state = match p["state"].as_str() {
        Some("merged") => PrState::Merged,
        Some("closed") => PrState::Closed,
        _ => PrState::Open,
    };
    cr.is_draft = p["draft"].as_bool() == Some(true);
    cr.head_branch = text(&p["sourceBranch"]);
    cr.base_branch = text(&p["targetBranch"]);
    cr.head_sha = trimmed(&p["headOid"]);
    cr.created_at = text(&p["createdAt"]);
    cr.updated_at = text(&p["updatedAt"]);
    cr.closed_at = trimmed(&p["closedAt"]);
    cr.merged_at = trimmed(&p["mergedAt"]);
    cr.merge_commit_sha =
        trimmed(&p["mergeResultOid"]).or_else(|| trimmed(&p["providerMerge"]["mergeCommitOid"]));
    cr.head_repository = match (
        trimmed(&p["sourceRepo"]["owner"]),
        trimmed(&p["sourceRepo"]["name"]),
    ) {
        (Some(o), Some(n)) => Some(format!("{o}/{n}")),
        _ => None,
    };
    cr.reviewers = p["reviewers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| actor(&r["actor"]))
        .collect();
    cr.labels = p["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            Some(Label {
                name: trimmed(&l["name"])?,
                color: trimmed(&l["color"]).map(|c| c.trim_start_matches('#').to_owned()),
            })
        })
        .collect();
    Some(cr)
}

fn check_status(c: &Value) -> CheckStatus {
    match c["status"].as_str() {
        Some("completed") => match c["conclusion"].as_str() {
            Some("success") => CheckStatus::Success,
            Some("skipped") => CheckStatus::Skipped,
            Some("neutral" | "stale") => CheckStatus::Neutral,
            Some("cancelled") => CheckStatus::Cancelled,
            Some("action_required") => CheckStatus::ActionRequired,
            _ => CheckStatus::Failure,
        },
        _ => CheckStatus::Pending,
    }
}

impl Host for GitCafeHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitCafe
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::gitcafe()
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        self.rest(host)?
            .get("auth/principal")
            .map(|_| ())
            .map_err(Into::into)
    }

    fn viewer(&self, host: &str) -> Result<String, String> {
        let v = self.rest(host)?.get("auth/principal")?;
        trimmed(&v["handle"])
            .ok_or_else(|| "GitCafe did not name the signed-in account.".to_owned())
    }

    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        let v = self.rest(host)?.get(&Self::base(repo)?)?;
        Ok(trimmed(&v["defaultBranch"]))
    }

    fn list(&self, host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        let rest = self.rest(host)?;
        let limit = q.limit.clamp(1, PAGE);
        let mut query = format!("limit={limit}&sort=newest");
        match q.state {
            ListState::Open => query.push_str("&state=open"),
            ListState::Closed => query.push_str("&state=closed"),
            ListState::Merged => query.push_str("&state=merged"),
            ListState::All => {}
        }
        if let Some(t) = q.text {
            query.push_str(&format!("&q={}", enc(t)));
        }
        // GitCafe pages by an opaque token, so a later page is reached through the earlier ones.
        let (mut after, mut page) = (None::<String>, 1);
        loop {
            let url = match &after {
                Some(a) => format!("{}/pulls?{query}&after={}", Self::base(repo)?, enc(a)),
                None => format!("{}/pulls?{query}", Self::base(repo)?),
            };
            let body = rest.get(&url)?;
            let items = body["items"].as_array().cloned().unwrap_or_default();
            let next = trimmed(&body["next"]).filter(|_| !items.is_empty());
            if page >= q.page.max(1) {
                let mut crs: Vec<Cr> = items
                    .iter()
                    .filter_map(|p| pull_cr(host, repo, p))
                    .collect();
                if let Some(a) = q.author {
                    crs.retain(|c| {
                        c.author
                            .as_ref()
                            .is_some_and(|x| x.login.eq_ignore_ascii_case(a))
                    });
                }
                if let Some(r) = q.reviewer {
                    crs.retain(|c| c.reviewers.iter().any(|x| x.login.eq_ignore_ascii_case(r)));
                }
                if let Some(b) = q.head_branch {
                    crs.retain(|c| c.head_branch == b);
                }
                return Ok((crs, next.is_some()));
            }
            match next {
                Some(n) => {
                    after = Some(n);
                    page += 1;
                }
                None => return Ok((vec![], false)),
            }
        }
    }

    fn get(&self, host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        let v = self.rest(host)?.get(&Self::pull(repo, number)?)?;
        pull_cr(host, repo, &v)
            .ok_or_else(|| "GitCafe returned an incomplete pull request.".to_owned())
    }

    fn enrich(&self, host: &str, repo: &str, cr: &mut Cr) {
        let (Ok(rest), Ok(path)) = (self.rest(host), Self::pull(repo, cr.number)) else {
            return;
        };
        // "none" and "pending" are sent besides the documented states; only known ones map.
        if let Ok(s) = rest.get(&format!("{path}/status")) {
            cr.mergeability = match s["merge"]["conflicts"].as_str() {
                Some("conflicting") => Mergeability::Conflicting,
                Some("clean" | "none" | "mergeable") => Mergeability::Mergeable,
                _ => Mergeability::Unknown,
            };
        }
    }

    fn checks(&self, host: &str, repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        let Some(head) = &cr.head_sha else {
            return Ok((vec![], false));
        };
        let (rows, more) = self.items(
            host,
            &format!("{}/commits/{}/checks", Self::base(repo)?, enc(head)),
        )?;
        let mut checks: Vec<WatchCheck> = rows
            .iter()
            .filter_map(|c| {
                Some(WatchCheck {
                    name: trimmed(&c["name"])?,
                    status: check_status(c),
                    url: trimmed(&c["detailsUrl"]),
                    required: false,
                    description: trimmed(&c["summary"]),
                })
            })
            .collect();
        checks.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
        Ok((checks, more))
    }

    fn remarks(&self, host: &str, repo: &str, number: u64) -> Result<(Vec<Remark>, bool), String> {
        let path = Self::pull(repo, number)?;
        let (comments, c_more) = self.items(host, &format!("{path}/comments"))?;
        let (reviews, r_more) = self.items(host, &format!("{path}/reviews"))?;
        let mut out: Vec<Remark> = comments
            .iter()
            .filter_map(|c| {
                Some(Remark {
                    id: trimmed(&c["id"])?,
                    author: actor(&c["author"]).map(|a| a.login),
                    body: c["body"].as_str().unwrap_or_default().to_owned(),
                    created_at: millis(&c["createdAt"])?,
                    edited_at: None,
                    path: trimmed(&c["path"]),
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
                created_at: millis(&r["createdAt"])?,
                edited_at: None,
                path: None,
                url: None,
                review_state: Some(
                    if !r["dismissedAt"].is_null() {
                        "DISMISSED"
                    } else {
                        match r["verdict"].as_str() {
                            Some("approve") => "APPROVED",
                            Some("request_changes") => "CHANGES_REQUESTED",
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
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let (comments, more) =
            self.items(host, &format!("{}/comments", Self::pull(repo, number)?))?;
        let mut threads: Vec<ReviewThread> = vec![];
        for c in &comments {
            let (Some(thread), Some(path)) = (trimmed(&c["threadId"]), trimmed(&c["path"])) else {
                continue;
            };
            let comment = ThreadComment {
                id: None,
                author: actor(&c["author"]).map(|a| a.login),
                body: c["body"].as_str().unwrap_or_default().to_owned(),
                created_at: text(&c["createdAt"]),
            };
            match threads.iter_mut().find(|t| t.id == thread) {
                Some(t) => t.comments.push(comment),
                None => threads.push(ReviewThread {
                    id: thread,
                    path,
                    line: c["line"].as_u64().filter(|l| *l > 0),
                    is_resolved: !c["resolvedAt"].is_null(),
                    is_outdated: false,
                    comments: vec![comment],
                    next_comments_cursor: None,
                }),
            }
        }
        Ok((threads, more))
    }

    fn commits(&self, host: &str, repo: &str, number: u64) -> Result<Vec<CommitRow>, String> {
        let v = self
            .rest(host)?
            .get(&format!("{}/commits", Self::pull(repo, number)?))?;
        Ok(v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| CommitRow {
                sha: text(&c["oid"]),
                headline: text(&c["summary"]),
                committed_at: c["time"]
                    .as_f64()
                    .map(|t| iso((t * 1000.0) as i64))
                    .unwrap_or_default(),
                author: None,
            })
            .collect())
    }

    fn verdicts(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<(String, String)>, String> {
        let (reviews, _) = self.items(host, &format!("{}/reviews", Self::pull(repo, number)?))?;
        let mut out: Vec<(String, String)> = vec![];
        for r in &reviews {
            let Some(who) = actor(&r["author"]).map(|a| a.login) else {
                continue;
            };
            if !r["dismissedAt"].is_null() {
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

    /// The file list, then each page of files' hunks, as one unified diff.
    fn diff(&self, host: &str, repo: &str, number: u64) -> Result<String, String> {
        let rest = self.rest(host)?;
        let path = Self::pull(repo, number)?;
        let version = self.version(host, repo, number)?;
        let (mut files, mut after, mut pages) = (vec![], None::<String>, 0);
        loop {
            let mut url =
                format!("{path}/changes?expectedVersion={version}&limit={CHANGES_PAGE_LIMIT}");
            if let Some(a) = &after {
                url.push_str(&format!("&after={}", enc(a)));
            }
            let page = rest.get(&url)?;
            files.extend(page["items"].as_array().cloned().unwrap_or_default());
            pages += 1;
            after = trimmed(&page["next"]);
            if after.is_none() || pages >= MAX_CHANGE_PAGES {
                break;
            }
        }
        let paths: Vec<String> = files.iter().filter_map(|f| trimmed(&f["path"])).collect();
        let mut patch = String::new();
        for batch in paths.chunks(DIFF_FILES_BATCH) {
            let got = rest.send(
                "POST",
                &format!("{path}/diff-files"),
                &json!({ "paths": batch, "expectedVersion": version }),
            )?;
            for f in got["items"].as_array().into_iter().flatten() {
                let new_path = text(&f["path"]);
                let old_path = trimmed(&f["oldPath"]).unwrap_or_else(|| new_path.clone());
                let hunks = f["hunks"].as_array().cloned().unwrap_or_default();
                patch.push_str(&render_hunks(&old_path, &new_path, &hunks));
            }
        }
        Ok(patch)
    }

    fn merge_methods(&self, _host: &str, _repo: &str) -> MergeMethods {
        MergeMethods {
            merge: true,
            squash: true,
            rebase: true,
            auto_merge: false,
            delete_branch_on_merge: false,
        }
    }

    fn edit_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        let mut payload = json!({ "expectedVersion": self.version(host, repo, number)? });
        if let Some(t) = title {
            payload["title"] = json!(t);
        }
        if let Some(b) = body {
            payload["description"] = json!(b);
        }
        self.rest(host)?
            .send("PATCH", &Self::pull(repo, number)?, &payload)?;
        Ok(())
    }

    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        let version = self.version(host, repo, number)?;
        self.rest(host)?.send(
            "POST",
            &format!(
                "{}/{}",
                Self::pull(repo, number)?,
                if open { "reopen" } else { "close" }
            ),
            &json!({ "expectedVersion": version }),
        )?;
        Ok(())
    }

    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.rest(host)?.send(
            "POST",
            &format!("{}/comments/", Self::pull(repo, number)?),
            &json!({ "body": body }),
        )?;
        Ok(())
    }

    fn reply_to_thread(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<(), String> {
        if thread_id.is_empty()
            || !thread_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err("GitCafe thread ids are opaque slugs.".into());
        }
        self.rest(host)?.send(
            "POST",
            &format!("{}/comments/{thread_id}/replies", Self::pull(repo, number)?),
            &json!({ "body": body }),
        )?;
        Ok(())
    }

    fn set_thread_resolved(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        let (comments, _) = self.items(host, &format!("{}/comments", Self::pull(repo, number)?))?;
        let root = comments
            .iter()
            .find(|c| {
                c["id"].as_str() == Some(thread_id) && c["threadId"].as_str() == Some(thread_id)
            })
            .ok_or("GitCafe did not return the thread root.")?;
        if resolved == !root["resolvedAt"].is_null() {
            return Ok(());
        }
        self.rest(host)?.send(
            "POST",
            &format!(
                "{}/comments/{thread_id}/{}",
                Self::pull(repo, number)?,
                if resolved { "resolve" } else { "unresolve" }
            ),
            &json!({ "expectedVersion": root["version"].as_u64().unwrap_or(0) }),
        )?;
        Ok(())
    }

    fn submit_review(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        verdict: &str,
        body: &str,
        comments: &[crate::github_pr::LineComment],
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        if !comments.is_empty() {
            return Err("GitCafe line comments are not supported yet.".into());
        }
        let pull = self.rest(host)?.get(&Self::pull(repo, number)?)?;
        let head =
            trimmed(&pull["headOid"]).ok_or("GitCafe has not reported the pull request's head.")?;
        let mut payload = json!({
            "verdict": if verdict == "request-changes" { "request_changes" } else { verdict },
            "commitOid": expected_head_sha.unwrap_or(&head),
            "expectedVersion": pull["version"].as_u64().unwrap_or(0),
            "requestId": uuid::Uuid::new_v4().to_string(),
        });
        if !body.is_empty() {
            payload["body"] = json!(body);
        }
        self.rest(host)?.send(
            "POST",
            &format!("{}/reviews", Self::pull(repo, number)?),
            &payload,
        )?;
        Ok(())
    }

    fn merge_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        if req.stack.is_some() {
            return Err(self.unsupported("stacked merge"));
        }
        if req.auto {
            return Err(self.unsupported("auto-merge"));
        }
        let rest = self.rest(host)?;
        let pull = rest.get(&Self::pull(repo, number)?)?;
        if pull["state"].as_str() == Some("merged") {
            return Ok(());
        }
        if pull["mergeRoute"].as_str() == Some("unsupported") {
            return Err("This GitCafe pull request has no supported merge route.".into());
        }
        // Native merges fence on the current target commit; provider-routed merges supply the base.
        let base_oid = if pull["mergeRoute"].as_str() == Some("provider") {
            trimmed(&pull["observedBaseOid"])
        } else {
            let target = text(&pull["targetBranch"]);
            trimmed(
                &rest.get(&format!(
                    "{}/commit?ref={}",
                    Self::base(repo)?,
                    enc(&format!("refs/heads/{target}"))
                ))?["oid"],
            )
        };
        let head = trimmed(&pull["headOid"]);
        let (Some(head), Some(base_oid)) = (head, base_oid) else {
            return Err("GitCafe has not reported the pull request's head and base yet. Refresh and try again.".into());
        };
        let out = rest.send(
            "POST",
            &format!("{}/merge", Self::pull(repo, number)?),
            &json!({
                "requestId": uuid::Uuid::new_v4().to_string(),
                "expectedVersion": pull["version"].as_u64().unwrap_or(0),
                "headOid": if req.expected_head_sha.is_empty() { head } else { req.expected_head_sha.clone() },
                "baseOid": base_oid,
                "strategy": if req.method.is_empty() { "merge" } else { &req.method },
            }),
        )?;
        if out["state"].as_str() == Some("failed") {
            return Err(trimmed(&out["reason"])
                .unwrap_or_else(|| "GitCafe could not merge the pull request.".to_owned()));
        }
        Ok(())
    }
}

impl GitCafeHost {
    #[allow(dead_code)]
    fn _summary(_: PullRequest) {}
}
