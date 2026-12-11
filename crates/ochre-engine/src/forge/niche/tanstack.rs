//! TanStack Source (T3's `source-control-tanstack-source`): `https://source.tanstack.com/api/v1`
//! with a bearer token (`SRC_TOKEN` or a Settings token). T3 offers it behind a feature flag
//! while it is a private beta; so does Ochre (`OCHRE_FEATURE_FLAGS=tanstack_source`). Times are
//! epoch milliseconds. Not ported: native stacks, CI run logs and re-runs, the event stream the
//! watch could poll, and reviewer/label candidate lookups beyond the repository's labels.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::github::{CheckStatus, PrState, PullRequest, Remark, WatchCheck};
use crate::github_page::{CommitRow, MergeMethods};
use crate::github_pr::{LineComment, MergeRequest, ReviewThread, ThreadComment};
use crate::pr_page::{Actor, Label, ListState, Mergeability};

use super::{Rest, iso, text, trimmed};
use crate::forge::generic::{Cr, Host, ListQuery};
use crate::forge::{Capabilities, ForgeError, ForgeKind, TANSTACK_UNAUTHENTICATED};

pub const HOST: &str = "source.tanstack.com";
const PAGE_LIMIT: usize = 5;

#[derive(Clone, Debug)]
pub struct TanStackHost {
    token: Option<String>,
    base: Option<String>,
    cwd: PathBuf,
}

impl TanStackHost {
    pub fn new(token: Option<String>, base: Option<String>, cwd: PathBuf) -> Self {
        Self { token, base, cwd }
    }

    fn rest(&self, host: &str) -> Result<Rest, ForgeError> {
        // Remote URLs must not send tokens outside Source's own host.
        if self.base.is_none() && !host.eq_ignore_ascii_case(HOST) {
            return Err(ForgeError::failed(format!(
                "TanStack Source lives on {HOST}, not {host}."
            )));
        }
        Ok(Rest {
            base: self
                .base
                .clone()
                .unwrap_or_else(|| format!("https://{HOST}/api/v1")),
            token: self.token.clone(),
            label: "TanStack Source",
            unauthenticated: TANSTACK_UNAUTHENTICATED,
        })
    }

    /// A repository is named without the owner's `@` mark.
    fn base(repo: &str) -> Result<String, ForgeError> {
        let repo = repo.trim_start_matches('@').trim_start_matches("%40");
        let ok = repo.split('/').count() == 2 && repo.split('/').all(|s| !s.is_empty());
        if ok {
            Ok(format!("repos/{repo}"))
        } else {
            Err(ForgeError::failed(
                "TanStack Source repositories are named owner/name.",
            ))
        }
    }

    fn pull(repo: &str, n: u64) -> Result<String, ForgeError> {
        Ok(format!("{}/pulls/{n}", Self::base(repo)?))
    }
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn ms(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
}

/// A GitHub-synced pull request from a fork names its head only by its pull ref, and a private
/// one as `owner:branch`; a branch name holds no colon.
fn head_branch(head: &str) -> String {
    let h = head.strip_prefix("refs/heads/").unwrap_or(head);
    h.split_once(':').map_or(h, |(_, b)| b).to_owned()
}

fn pull_cr(host: &str, repo: &str, p: &Value) -> Option<Cr> {
    let number = p["number"].as_u64()?;
    let mut cr = Cr::blank(number);
    let repo = repo.trim_start_matches('@');
    cr.url =
        trimmed(&p["htmlUrl"]).unwrap_or_else(|| format!("https://{host}/@{repo}/pull/{number}"));
    cr.title = text(&p["title"]);
    cr.body = p["body"].as_str().unwrap_or_default().to_owned();
    cr.author = trimmed(&p["author"]).map(|login| Actor {
        is_bot: login.ends_with("[bot]"),
        login,
        name: None,
    });
    cr.state = match p["state"].as_str() {
        Some("merged") => PrState::Merged,
        Some("closed") => PrState::Closed,
        _ => PrState::Open,
    };
    cr.is_draft = p["draft"].as_bool() == Some(true);
    cr.head_branch = head_branch(&text(&p["head"]));
    cr.base_branch = text(&p["base"]);
    cr.head_repository = trimmed(&p["headRepo"]);
    cr.head_sha = trimmed(&p["headSha"]);
    cr.created_at = ms(&p["createdAt"]).map(iso).unwrap_or_default();
    cr.updated_at = cr.created_at.clone();
    cr.merged_at = ms(&p["mergedAt"]).map(iso);
    cr.merged_by = trimmed(&p["mergedBy"]).map(|login| Actor {
        login,
        name: None,
        is_bot: false,
    });
    cr.merge_commit_sha = trimmed(&p["mergeCommitSha"]);
    cr.changed_files = p["changedFiles"].as_u64().unwrap_or(0);
    cr.mergeability = match p["mergeable"].as_bool() {
        Some(true) => Mergeability::Mergeable,
        Some(false) => Mergeability::Conflicting,
        None => Mergeability::Unknown,
    };
    cr.reviewers = p["reviewRequests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            trimmed(r).map(|login| Actor {
                login,
                name: None,
                is_bot: false,
            })
        })
        .collect();
    cr.labels = p["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| trimmed(l).map(|name| Label { name, color: None }))
        .collect();
    cr.auto_merge = p["autoMerge"].is_object();
    cr.auto_merge_method = trimmed(&p["autoMerge"]["method"]);
    Some(cr)
}

fn run_status(r: &Value) -> CheckStatus {
    match r["status"].as_str() {
        Some("completed") => match r["conclusion"].as_str() {
            Some("success") => CheckStatus::Success,
            Some("skipped") => CheckStatus::Skipped,
            Some("neutral") => CheckStatus::Neutral,
            Some("cancelled") => CheckStatus::Cancelled,
            Some("action_required") => CheckStatus::ActionRequired,
            _ => CheckStatus::Failure,
        },
        _ => CheckStatus::Pending,
    }
}

fn required_state(state: &str) -> CheckStatus {
    match state {
        "success" | "passed" => CheckStatus::Success,
        "failure" | "failed" | "error" => CheckStatus::Failure,
        "skipped" => CheckStatus::Skipped,
        _ => CheckStatus::Pending,
    }
}

impl Host for TanStackHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::TanStack
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::tanstack()
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        self.rest(host)?.get("user").map(|_| ()).map_err(Into::into)
    }

    fn viewer(&self, host: &str) -> Result<String, String> {
        let v = self.rest(host)?.get("user")?;
        trimmed(&v["username"])
            .ok_or_else(|| "TanStack Source did not name the signed-in account.".to_owned())
    }

    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        let v = self.rest(host)?.get(&Self::base(repo)?)?;
        Ok(trimmed(&v["defaultBranch"]))
    }

    fn list(&self, host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        let rest = self.rest(host)?;
        let limit = q.limit.clamp(1, 100) as usize;
        let states: &[&str] = match q.state {
            ListState::Open => &["open"],
            ListState::Closed => &["closed"],
            ListState::Merged => &["merged"],
            // Source lists one state at a time: the three are read and merged by date.
            ListState::All => &["open", "closed", "merged"],
        };
        let mut crs: Vec<Cr> = vec![];
        let mut more = false;
        for state in states {
            let mut cursor: Option<String> = None;
            // A later page is reached through the earlier ones' cursors.
            for page in 1..=q.page.max(1) {
                let mut query = format!("state={state}");
                if let Some(t) = q.text {
                    query.push_str(&format!("&query={}", enc(t)));
                }
                if let Some(c) = &cursor {
                    query.push_str(&format!("&cursor={}", enc(c)));
                }
                let body = rest.get(&format!("{}/pulls?{query}", Self::base(repo)?))?;
                let next = trimmed(&body["next"]);
                if page == q.page.max(1) {
                    crs.extend(
                        body["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| pull_cr(host, repo, p)),
                    );
                    more |= next.is_some();
                    break;
                }
                match next {
                    Some(n) => cursor = Some(n),
                    None => break,
                }
            }
        }
        crs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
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
        if !q.labels.is_empty() {
            crs.retain(|c| {
                q.labels
                    .iter()
                    .any(|l| c.labels.iter().any(|x| x.name.eq_ignore_ascii_case(l)))
            });
        }
        more |= crs.len() > limit;
        crs.truncate(limit);
        Ok((crs, more))
    }

    fn get(&self, host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        let v = self.rest(host)?.get(&Self::pull(repo, number)?)?;
        pull_cr(host, repo, &v)
            .ok_or_else(|| "TanStack Source returned an incomplete pull request.".to_owned())
    }

    fn checks(&self, host: &str, repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        let rest = self.rest(host)?;
        let Some(sha) = &cr.head_sha else {
            return Ok((vec![], false));
        };
        // Source CI jobs (with a job id) and checks synced from GitHub (with a url).
        let runs = rest.get(&format!(
            "{}/check-runs?sha={}",
            Self::base(repo)?,
            enc(sha)
        ))?;
        let mut checks: Vec<WatchCheck> = runs
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                Some(WatchCheck {
                    name: trimmed(&r["name"])?,
                    status: run_status(r),
                    url: trimmed(&r["url"]),
                    required: false,
                    description: trimmed(&r["summary"]),
                })
            })
            .collect();
        // The required checks of the base branch.
        if let Ok(m) = rest.get(&format!("{}/checks", Self::pull(repo, cr.number)?)) {
            for req in m["checks"].as_array().into_iter().flatten() {
                let Some(name) = trimmed(&req["name"]) else {
                    continue;
                };
                match checks.iter_mut().find(|c| c.name == name) {
                    Some(c) => c.required = true,
                    None => checks.push(WatchCheck {
                        name,
                        status: required_state(&text(&req["state"])),
                        url: None,
                        required: true,
                        description: trimmed(&req["reason"]),
                    }),
                }
            }
        }
        checks.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
        Ok((checks, false))
    }

    fn remarks(&self, host: &str, repo: &str, number: u64) -> Result<(Vec<Remark>, bool), String> {
        let rest = self.rest(host)?;
        let base = Self::base(repo)?;
        let (mut out, mut cursor, mut more) = (vec![], None::<String>, false);
        for page in 0..PAGE_LIMIT {
            let url = match &cursor {
                Some(c) => format!("{base}/issues/{number}?cursor={}", enc(c)),
                None => format!("{base}/issues/{number}"),
            };
            let body = rest.get(&url)?;
            for e in body["timeline"].as_array().into_iter().flatten() {
                // Events such as `head_updated` sit between the comments and carry no id.
                let (Some(id), Some(at)) = (e["id"].as_u64(), ms(&e["at"])) else {
                    continue;
                };
                if e["moderation"]
                    .as_str()
                    .is_some_and(|m| m != "visible" && !m.is_empty())
                {
                    continue;
                }
                out.push(Remark {
                    id: id.to_string(),
                    author: trimmed(&e["author"]),
                    body: e["comment"].as_str().unwrap_or_default().to_owned(),
                    created_at: at,
                    edited_at: ms(&e["updatedAt"]).filter(|u| *u != at),
                    path: trimmed(&e["path"]),
                    url: None,
                    review_state: trimmed(&e["review"]).map(|r| match r.as_str() {
                        "approved" => "APPROVED".to_owned(),
                        "changes_requested" => "CHANGES_REQUESTED".to_owned(),
                        _ => "COMMENTED".to_owned(),
                    }),
                });
            }
            cursor = trimmed(&body["next"]);
            if cursor.is_none() {
                break;
            }
            more = page + 1 == PAGE_LIMIT;
        }
        out.sort_by_key(|r| r.created_at);
        Ok((out, more))
    }

    fn threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let v = self
            .rest(host)?
            .get(&format!("{}/comments", Self::pull(repo, number)?))?;
        Ok((
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    Some(ReviewThread {
                        id: t["id"].as_u64()?.to_string(),
                        path: trimmed(&t["path"])?,
                        line: t["line"].as_u64().filter(|l| *l > 0),
                        is_resolved: t["resolved"].as_bool() == Some(true),
                        is_outdated: t["outdated"].as_bool() == Some(true),
                        comments: t["comments"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|c| ThreadComment {
                                id: c["id"].as_u64(),
                                author: trimmed(&c["author"]),
                                body: c["comment"].as_str().unwrap_or_default().to_owned(),
                                created_at: ms(&c["at"]).map(iso).unwrap_or_default(),
                            })
                            .collect(),
                        next_comments_cursor: None,
                    })
                })
                .collect(),
            false,
        ))
    }

    fn commits(&self, host: &str, repo: &str, number: u64) -> Result<Vec<CommitRow>, String> {
        let v = self
            .rest(host)?
            .get(&format!("{}/commits", Self::pull(repo, number)?))?;
        Ok(v["commits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| CommitRow {
                sha: text(&c["sha"]),
                headline: text(&c["title"]),
                committed_at: ms(&c["author"]["timestamp"])
                    .map(|t| iso(if t < 100_000_000_000 { t * 1000 } else { t }))
                    .unwrap_or_default(),
                author: trimmed(&c["author"]["name"]).map(|login| Actor {
                    login,
                    name: None,
                    is_bot: false,
                }),
            })
            .collect())
    }

    fn diff(&self, host: &str, repo: &str, number: u64) -> Result<String, String> {
        let v = self
            .rest(host)?
            .get(&format!("{}/diff", Self::pull(repo, number)?))?;
        Ok(v["patch"].as_str().unwrap_or_default().to_owned())
    }

    fn merge_methods(&self, _host: &str, _repo: &str) -> MergeMethods {
        MergeMethods {
            merge: true,
            squash: true,
            rebase: false,
            auto_merge: true,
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
        let mut payload = json!({});
        if let Some(t) = title {
            payload["title"] = json!(t);
        }
        if let Some(b) = body {
            payload["body"] = json!(b);
        }
        self.rest(host)?
            .send("PATCH", &Self::pull(repo, number)?, &payload)?;
        Ok(())
    }

    fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        self.rest(host)?.send(
            "POST",
            &format!("{}/reviewers", Self::pull(repo, number)?),
            &json!({ "add": names }),
        )?;
        Ok(())
    }

    fn remove_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        self.rest(host)?.send(
            "POST",
            &format!("{}/reviewers", Self::pull(repo, number)?),
            &json!({ "remove": logins }),
        )?;
        Ok(())
    }

    fn repo_labels(&self, host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String> {
        let v = self
            .rest(host)?
            .get(&format!("{}/labels", Self::base(repo)?))?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| Some((trimmed(&l["name"])?, trimmed(&l["color"]))))
            .collect())
    }

    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.rest(host)?.send(
            "PATCH",
            &Self::pull(repo, number)?,
            &json!({ "state": if open { "open" } else { "closed" } }),
        )?;
        Ok(())
    }

    fn set_ready(&self, host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String> {
        self.rest(host)?.call(
            if ready { "PUT" } else { "DELETE" },
            &format!("{}/ready", Self::pull(repo, number)?),
            None,
        )?;
        Ok(())
    }

    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.rest(host)?.send(
            "POST",
            &format!("{}/issues/{number}/comments", Self::base(repo)?),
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
        let id: u64 = thread_id
            .parse()
            .map_err(|_| "TanStack Source thread ids are numbers.".to_owned())?;
        self.rest(host)?.send(
            "POST",
            &format!("{}/comments", Self::pull(repo, number)?),
            &json!({ "body": body, "replyTo": id }),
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
        if thread_id.is_empty() || !thread_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("TanStack Source thread ids are numbers.".into());
        }
        self.rest(host)?.send(
            "PUT",
            &format!("{}/threads/{thread_id}", Self::pull(repo, number)?),
            &json!({ "resolved": resolved }),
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
        comments: &[LineComment],
        _expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        let pull = self.rest(host)?.get(&Self::pull(repo, number)?)?;
        let head = trimmed(&pull["headSha"])
            .ok_or("TanStack Source has not reported the pull request's head yet.")?;
        let lines: Vec<Value> = comments
            .iter()
            .map(|c| {
                json!({
                    "path": c.path, "body": c.body, "commit": head,
                    "side": if c.side == "LEFT" { "old" } else { "new" },
                    "line": c.line, "startLine": c.start_line,
                })
            })
            .collect();
        let mut payload = json!({
            "verdict": match verdict { "approve" => "approved", "request-changes" => "changes_requested", _ => "commented" },
        });
        if !body.is_empty() {
            payload["body"] = json!(body);
        }
        if !lines.is_empty() {
            payload["comments"] = json!(lines);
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
        if req.method == "rebase" {
            return Err("TanStack Source has no rebase merge.".into());
        }
        let rest = self.rest(host)?;
        let pull = rest.get(&Self::pull(repo, number)?)?;
        if pull["state"].as_str() == Some("merged") {
            return Ok(());
        }
        let sha = if req.expected_head_sha.is_empty() {
            trimmed(&pull["headSha"])
        } else {
            Some(req.expected_head_sha.clone())
        }
        .ok_or("TanStack Source has not reported the pull request's head yet.")?;
        let method = if req.method == "squash" {
            "squash"
        } else {
            "merge"
        };
        if req.auto {
            rest.send(
                "PUT",
                &format!("{}/auto-merge", Self::pull(repo, number)?),
                &json!({ "merge_method": method }),
            )?;
        } else {
            rest.send(
                "PUT",
                &format!("{}/merge", Self::pull(repo, number)?),
                &json!({ "merge_method": method, "sha": sha }),
            )?;
        }
        Ok(())
    }

    fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        self.rest(host)?.call(
            "DELETE",
            &format!("{}/auto-merge", Self::pull(repo, number)?),
            None,
        )?;
        Ok(())
    }

    fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        _expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        self.rest(host)?.send(
            "POST",
            &format!("{}/update-branch", Self::pull(repo, number)?),
            &json!({ "method": if rebase { "rebase" } else { "merge" } }),
        )?;
        Ok(())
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
        let mut payload = json!({ "title": title, "head": head, "base": base });
        if !body.trim().is_empty() {
            payload["body"] = json!(body);
        }
        if draft {
            payload["draft"] = json!(true);
        }
        let v = self
            .rest(host)?
            .send("POST", &format!("{}/pulls", Self::base(repo)?), &payload)?;
        pull_cr(host, repo, &v)
            .map(|c| c.summary())
            .ok_or_else(|| "TanStack Source returned no pull request.".to_owned())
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
