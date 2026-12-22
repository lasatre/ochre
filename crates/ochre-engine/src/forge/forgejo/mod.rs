//! Forgejo and Gitea (T3's `source-control-forgejo`). Calls go through `fj`'s stored token over
//! HTTP (same origin only, redirects followed by hand) when `fj` has the server, else through
//! `gt api`. Checks are commit statuses marked required by branch protection; auto-merge is read
//! from the issue timeline; there are no thread replies, resolution or draft conversion.

mod json;
mod transport;

pub use transport::{Account, Api, Via};

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::github::{PrState, Remark, WatchCheck};
use crate::github_page::{CommitRow, MergeMethods};
use crate::github_pr::{LineComment, MergeRequest, Reaction, ReviewThread};
use crate::pr_page::ListState;

use super::generic::{Cr, Host, ListQuery};
use super::{Capabilities, ForgeError, ForgeKind};

const PAGES: u64 = 10;
const TIMELINE_LIMIT: usize = 500;
const REACTIONS: [&str; 8] = [
    "+1", "-1", "laugh", "hooray", "confused", "heart", "rocket", "eyes",
];

/// Forgejo through `fj` or `gt` in a checkout.
#[derive(Clone, Debug)]
pub struct ForgejoHost {
    pub api: Api,
    pub cwd: PathBuf,
}

impl ForgejoHost {
    pub fn new(api: Api, cwd: PathBuf) -> Self {
        Self { api, cwd }
    }
}

fn path(repo: &str) -> String {
    format!(
        "repos/{}",
        repo.split('/')
            .map(|s| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>())
            .collect::<Vec<_>>()
            .join("/")
    )
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn pull(repo: &str, n: u64) -> String {
    format!("{}/pulls/{n}", path(repo))
}

fn issue(repo: &str, n: u64) -> String {
    format!("{}/issues/{n}", path(repo))
}

impl ForgejoHost {
    fn get(&self, host: &str, p: &str) -> Result<Value, ForgeError> {
        Ok(self.api.call(host, "GET", p, None)?.json())
    }

    fn send(&self, host: &str, method: &str, p: &str, body: &Value) -> Result<Value, ForgeError> {
        Ok(self.api.call(host, method, p, Some(body))?.json())
    }

    /// Every row of a paged list, up to `limit`; whether it was cut short.
    fn pages(&self, host: &str, p: &str, limit: usize) -> Result<(Vec<Value>, bool), ForgeError> {
        let sep = if p.contains('?') { '&' } else { '?' };
        let mut all = vec![];
        for page in 1..=PAGES {
            let resp =
                self.api
                    .call(host, "GET", &format!("{p}{sep}limit=50&page={page}"), None)?;
            let rows = resp.json();
            let rows = rows.as_array().cloned().unwrap_or_default();
            let empty = rows.is_empty();
            let rows_len = rows.len();
            all.extend(rows);
            if all.len() >= limit {
                all.truncate(limit);
                return Ok((all, true));
            }
            if empty || (resp.link && !resp.next) || (!resp.link && rows_len < 50) {
                return Ok((all, false));
            }
        }
        Ok((all, true))
    }

    /// The repository's labels, and its organization's.
    fn labels(&self, host: &str, repo: &str) -> Result<(Vec<Value>, Vec<Value>), ForgeError> {
        let (own, _) = self.pages(host, &format!("{}/labels", path(repo)), 500)?;
        // A personal owner answers 404 and a token without the organization scope 403.
        let org = repo
            .rsplit('/')
            .nth(1)
            .and_then(|owner| {
                self.pages(host, &format!("orgs/{}/labels", enc(owner)), 500)
                    .ok()
            })
            .map(|(rows, _)| rows)
            .unwrap_or_default();
        Ok((own, org))
    }

    fn repo(&self, host: &str, repo: &str) -> Result<Value, ForgeError> {
        self.get(host, &path(repo))
    }

    fn branch_policy(&self, host: &str, repo: &str, base: &str) -> Vec<String> {
        let b = self
            .get(
                host,
                &format!(
                    "{}/branches/{}",
                    path(repo),
                    base.split('/').map(enc).collect::<Vec<_>>().join("/")
                ),
            )
            .unwrap_or(Value::Null);
        if b["enable_status_check"].as_bool() == Some(true) {
            b["status_check_contexts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c.as_str().map(str::to_owned))
                .collect()
        } else {
            vec![]
        }
    }

    fn timeline_auto_merge(&self, host: &str, repo: &str, n: u64) -> Option<bool> {
        let (events, cut) = self
            .pages(
                host,
                &format!("{}/timeline", issue(repo, n)),
                TIMELINE_LIMIT,
            )
            .ok()?;
        if cut {
            return None;
        }
        json::auto_merge_scheduled(&events)
    }

    fn reaction_path(&self, repo: &str, n: u64, subject: Option<&str>) -> Result<String, String> {
        match subject {
            None => Ok(format!("{}/reactions", issue(repo, n))),
            Some(s) => {
                let id = s.split_once(':').map_or(s, |(_, id)| id);
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("Invalid Forgejo comment ID.".into());
                }
                Ok(format!("{}/issues/comments/{id}/reactions", path(repo)))
            }
        }
    }
}

impl Host for ForgejoHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Forgejo
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn binary(&self) -> Option<&Path> {
        self.api.binary()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::forgejo()
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        self.api.account(host).map(|_| ()).map_err(Into::into)
    }

    fn viewer(&self, host: &str) -> Result<String, String> {
        let v = self.get(host, "user")?;
        v["login"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Forgejo returned an invalid account response.".to_owned())
    }

    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        Ok(self.repo(host, repo)?["default_branch"]
            .as_str()
            .map(str::to_owned))
    }

    fn list(&self, host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        let state = match q.state {
            ListState::Open => "open",
            ListState::Closed | ListState::Merged => "closed",
            ListState::All => "all",
        };
        let mut p = format!(
            "{}/pulls?state={state}&sort=recentupdate&limit={}&page={}",
            path(repo),
            q.limit.clamp(1, 50),
            q.page.max(1)
        );
        if let Some(a) = q.author {
            p.push_str(&format!("&poster={}", enc(a)));
        }
        let mut crs: Vec<Cr> = vec![];
        let mut more;
        let mut page = q.page.max(1);
        loop {
            let resp = match self.api.call(host, "GET", &p, None) {
                Ok(r) => r,
                // A `poster` naming no account is a 400: nobody to list for.
                Err(e) if q.author.is_some() && e.message.contains("HTTP 400") => {
                    return Ok((vec![], false));
                }
                Err(e) => return Err(e.into()),
            };
            let rows = resp.json();
            let rows = rows.as_array().cloned().unwrap_or_default();
            more = resp.next;
            crs.extend(rows.iter().filter_map(json::change_request));
            // Looking for one branch's request reads a few pages: Forgejo cannot filter by head.
            let wanted = q
                .head_branch
                .is_some_and(|b| !crs.iter().any(|c| c.head_branch == b));
            if wanted && more && page < q.page.max(1) + 4 {
                page += 1;
                p = p
                    .rsplit_once("&page=")
                    .map_or(p.clone(), |(h, _)| h.to_owned());
                p.push_str(&format!("&page={page}"));
                continue;
            }
            break;
        }
        crs.retain(|c| match q.state {
            ListState::Merged => c.state == PrState::Merged,
            ListState::Closed => c.state == PrState::Closed,
            _ => true,
        });
        if let Some(b) = q.head_branch {
            crs.retain(|c| c.head_branch == b);
        }
        if let Some(t) = q.text.map(str::to_ascii_lowercase) {
            crs.retain(|c| {
                c.title.to_ascii_lowercase().contains(&t)
                    || c.body.to_ascii_lowercase().contains(&t)
            });
        }
        if let Some(r) = q.reviewer {
            crs.retain(|c| c.reviewers.iter().any(|x| x.login.eq_ignore_ascii_case(r)));
        }
        crs.retain(|c| {
            q.labels.is_empty()
                || q.labels
                    .iter()
                    .any(|l| c.labels.iter().any(|x| x.name.eq_ignore_ascii_case(l)))
        });
        Ok((crs, more))
    }

    fn get(&self, host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        let v = self.get(host, &pull(repo, number))?;
        json::change_request(&v)
            .ok_or_else(|| format!("Forgejo returned no pull request #{number}."))
    }

    fn checks(&self, host: &str, repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        let Some(sha) = cr.head_sha.as_deref() else {
            return Ok((vec![], false));
        };
        let (statuses, cut) = self.pages(
            host,
            &format!("{}/statuses/{}?sort=recentupdate", path(repo), enc(sha)),
            500,
        )?;
        let mut checks = json::checks(&statuses, &cr.url);
        let contexts = self.branch_policy(host, repo, &cr.base_branch);
        checks = json::mark_required(checks, &contexts);
        Ok((checks, cut))
    }

    fn remarks(&self, host: &str, repo: &str, number: u64) -> Result<(Vec<Remark>, bool), String> {
        let comments = self.get(host, &format!("{}/comments", issue(repo, number)))?;
        let comments = comments.as_array().cloned().unwrap_or_default();
        let (reviews, cut) = self.pages(host, &format!("{}/reviews", pull(repo, number)), 500)?;
        let mut out: Vec<Remark> = comments
            .iter()
            .take(500)
            .filter_map(|c| json::remark(c, "issue-comment"))
            .collect();
        for r in &reviews {
            if matches!(r["state"].as_str(), Some("PENDING" | "REQUEST_REVIEW")) {
                continue;
            }
            out.extend(json::review_remark(r));
        }
        for r in reviews
            .iter()
            .filter(|r| r["comments_count"].as_u64().unwrap_or(0) > 0)
            .filter(|r| r["state"].as_str() != Some("PENDING"))
        {
            let id = r["id"].as_u64().unwrap_or(0);
            if let Ok(inline) = self.get(
                host,
                &format!("{}/reviews/{id}/comments", pull(repo, number)),
            ) {
                out.extend(
                    inline
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| json::remark(c, "review-comment")),
                );
            }
        }
        out.sort_by_key(|r| r.created_at);
        Ok((out, cut || comments.len() > 500))
    }

    fn threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let (reviews, cut) = self.pages(host, &format!("{}/reviews", pull(repo, number)), 500)?;
        let mut threads = vec![];
        for r in reviews
            .iter()
            .filter(|r| r["comments_count"].as_u64().unwrap_or(0) > 0)
            .filter(|r| r["state"].as_str() != Some("PENDING"))
        {
            let id = r["id"].as_u64().unwrap_or(0);
            let inline = self.get(
                host,
                &format!("{}/reviews/{id}/comments", pull(repo, number)),
            )?;
            threads.extend(
                inline
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(json::review_thread),
            );
        }
        let capped = threads.len() > 500;
        threads.truncate(500);
        Ok((threads, cut || capped))
    }

    fn commits(&self, host: &str, repo: &str, number: u64) -> Result<Vec<CommitRow>, String> {
        let (rows, _) = self.pages(
            host,
            &format!(
                "{}/commits?files=false&verification=false",
                pull(repo, number)
            ),
            250,
        )?;
        Ok(rows.iter().map(json::commit).collect())
    }

    fn verdicts(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<(String, String)>, String> {
        let (reviews, _) = self.pages(host, &format!("{}/reviews", pull(repo, number)), 500)?;
        Ok(json::verdicts(&reviews))
    }

    fn diff(&self, host: &str, repo: &str, number: u64) -> Result<String, String> {
        Ok(self
            .api
            .call(host, "GET", &format!("{}.diff", pull(repo, number)), None)?
            .text())
    }

    fn merge_methods(&self, host: &str, repo: &str) -> MergeMethods {
        let r = self.repo(host, repo).unwrap_or(Value::Null);
        let flag = |k: &str| r[k].as_bool().unwrap_or(true);
        MergeMethods {
            merge: flag("allow_merge_commits"),
            squash: flag("allow_squash_merge"),
            rebase: flag("allow_rebase"),
            auto_merge: true,
            delete_branch_on_merge: r["default_delete_branch_after_merge"].as_bool() == Some(true),
        }
    }

    fn can_write(&self, host: &str, repo: &str) -> bool {
        self.repo(host, repo)
            .map(|r| r["permissions"]["push"].as_bool().unwrap_or(false))
            .unwrap_or(true)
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
        self.send(host, "PATCH", &pull(repo, number), &payload)?;
        Ok(())
    }

    fn set_labels(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        labels: &[String],
        applied: bool,
    ) -> Result<(), String> {
        let (own, org) = self.labels(host, repo)?;
        let at = format!("{}/labels", issue(repo, number));
        if applied {
            let ids: Vec<u64> = labels
                .iter()
                .filter_map(|name| {
                    own.iter()
                        .chain(&org)
                        .find(|l| l["name"].as_str() == Some(name.as_str()))
                        .and_then(|l| l["id"].as_u64())
                })
                .collect();
            if ids.len() != labels.len() {
                return Err("One or more requested labels could not be found.".into());
            }
            self.send(host, "POST", &at, &json!({ "labels": ids }))?;
            return Ok(());
        }
        let attached = || -> Result<Vec<(u64, String)>, ForgeError> {
            Ok(self.get(host, &pull(repo, number))?["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| Some((l["id"].as_u64()?, l["name"].as_str()?.to_owned())))
                .collect())
        };
        let (from_org, from_repo): (Vec<u64>, Vec<u64>) = attached()?
            .into_iter()
            .filter(|(_, name)| labels.contains(name))
            .map(|(id, _)| id)
            .partition(|id| org.iter().any(|l| l["id"].as_u64() == Some(*id)));
        for id in from_repo {
            self.api.call(host, "DELETE", &format!("{at}/{id}"), None)?;
        }
        if !from_org.is_empty() {
            // Forgejo 17 answers 422 to deleting an organization label by id, so only those
            // replace the set, read again right before to keep another edit's window small.
            let kept: Vec<u64> = attached()?
                .into_iter()
                .map(|(id, _)| id)
                .filter(|id| !from_org.contains(id))
                .collect();
            self.send(host, "PUT", &at, &json!({ "labels": kept }))?;
        }
        Ok(())
    }

    fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        self.send(
            host,
            "POST",
            &format!("{}/requested_reviewers", pull(repo, number)),
            &json!({ "reviewers": names }),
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
        self.api.call(
            host,
            "DELETE",
            &format!("{}/requested_reviewers", pull(repo, number)),
            Some(&json!({ "reviewers": logins })),
        )?;
        Ok(())
    }

    fn repo_labels(&self, host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String> {
        let (mut all, org) = self.labels(host, repo)?;
        all.extend(org);
        let mut seen: Vec<String> = vec![];
        Ok(all
            .iter()
            .filter_map(|l| {
                let name = l["name"].as_str()?.to_owned();
                if seen.contains(&name) {
                    return None;
                }
                seen.push(name.clone());
                Some((
                    name,
                    l["color"]
                        .as_str()
                        .map(|c| c.trim_start_matches('#').to_owned()),
                ))
            })
            .collect())
    }

    fn reviewer_candidates(&self, host: &str, repo: &str) -> Result<Vec<String>, String> {
        let users = self.get(host, &format!("{}/assignees", path(repo)))?;
        Ok(users
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u["login"].as_str().map(str::to_owned))
            .collect())
    }

    fn author_candidates(
        &self,
        host: &str,
        repo: &str,
        query: &str,
    ) -> Result<Vec<String>, String> {
        let q = query.trim();
        if q.is_empty() {
            return self.reviewer_candidates(host, repo);
        }
        let found = self.get(host, &format!("users/search?q={}&limit=50", enc(q)))?;
        Ok(found["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u["login"].as_str().map(str::to_owned))
            .collect())
    }

    fn reactions(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        viewer: &str,
    ) -> Result<Vec<Reaction>, String> {
        let p = self.reaction_path(repo, number, subject)?;
        let (rows, _) = self.pages(host, &p, 500)?;
        Ok(REACTIONS
            .iter()
            .filter_map(|emoji| {
                let matching: Vec<&Value> = rows
                    .iter()
                    .filter(|r| r["content"].as_str() == Some(emoji))
                    .collect();
                (!matching.is_empty()).then(|| Reaction {
                    content: (*emoji).to_owned(),
                    count: matching.len() as u64,
                    actors: matching
                        .iter()
                        .filter_map(|r| r["user"]["login"].as_str())
                        .filter(|l| !l.eq_ignore_ascii_case(viewer))
                        .map(str::to_owned)
                        .collect(),
                    mine: matching
                        .iter()
                        .any(|r| {
                            r["user"]["login"]
                                .as_str()
                                .is_some_and(|l| l.eq_ignore_ascii_case(viewer))
                        })
                        .then_some(1),
                })
            })
            .collect())
    }

    fn set_reaction(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        content: &str,
        on: bool,
        _viewer: &str,
    ) -> Result<(), String> {
        if !REACTIONS.contains(&content) {
            return Err("This reaction is not available on Forgejo.".into());
        }
        let p = self.reaction_path(repo, number, subject)?;
        self.api.call(
            host,
            if on { "POST" } else { "DELETE" },
            &p,
            Some(&json!({ "content": content })),
        )?;
        Ok(())
    }

    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.send(
            host,
            "PATCH",
            &pull(repo, number),
            &json!({ "state": if open { "open" } else { "closed" } }),
        )?;
        Ok(())
    }

    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.send(
            host,
            "POST",
            &format!("{}/comments", issue(repo, number)),
            &json!({ "body": body }),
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
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        // Forgejo refuses a request-changes review without a summary, even with inline comments.
        if verdict == "request-changes" && body.trim().is_empty() {
            return Err("A review that requests changes needs a summary.".into());
        }
        if verdict != "approve" && body.trim().is_empty() && comments.is_empty() {
            return Err("A review needs a summary or at least one comment.".into());
        }
        let head = match expected_head_sha {
            Some(h) => h.to_owned(),
            None => Host::get(self, host, repo, number)?
                .head_sha
                .unwrap_or_default(),
        };
        let lines: Vec<Value> = comments
            .iter()
            .map(|c| {
                let old = c.side == "LEFT";
                json!({
                    "path": c.path, "body": c.body,
                    "old_position": if old { c.line } else { 0 },
                    "new_position": if old { 0 } else { c.line },
                })
            })
            .collect();
        self.send(
            host,
            "POST",
            &format!("{}/reviews", pull(repo, number)),
            &json!({
                "event": match verdict {
                    "approve" => "APPROVED",
                    "request-changes" => "REQUEST_CHANGES",
                    _ => "COMMENT",
                },
                "body": body, "commit_id": head, "comments": lines,
            }),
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
        let delete = self.repo(host, repo)?["default_delete_branch_after_merge"]
            .as_bool()
            .unwrap_or(false);
        let mut payload = json!({
            "Do": match req.method.as_str() {
                "fast-forward" => "fast-forward-only",
                "" => "merge",
                m => m,
            },
            "delete_branch_after_merge": delete,
        });
        if !req.expected_head_sha.is_empty() {
            payload["head_commit_id"] = json!(req.expected_head_sha);
        }
        if req.auto {
            payload["merge_when_checks_succeed"] = json!(true);
        }
        match self.send(
            host,
            "POST",
            &format!("{}/merge", pull(repo, number)),
            &payload,
        ) {
            Ok(_) => Ok(()),
            // Forgejo merges before deleting the branch, so a refused deletion still merged.
            Err(e) if delete => match Host::get(self, host, repo, number) {
                Ok(cr) if cr.state == PrState::Merged => Ok(()),
                _ => Err(e.into()),
            },
            Err(e) => Err(e.into()),
        }
    }

    fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        self.api.call(
            host,
            "DELETE",
            &format!("{}/merge", pull(repo, number)),
            None,
        )?;
        Ok(())
    }

    fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        if !expected_head.is_empty() {
            let head = Host::get(self, host, repo, number)?
                .head_sha
                .unwrap_or_default();
            if !crate::github_pr::is_head_sha(&head, expected_head) {
                return Err(format!(
                    "The head is now {head}, not {expected_head}. Review the new commits first."
                ));
            }
        }
        self.api.call(
            host,
            "POST",
            &format!(
                "{}/update?style={}",
                pull(repo, number),
                if rebase { "rebase" } else { "merge" }
            ),
            None,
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
    ) -> Result<crate::github::PullRequest, String> {
        // Forgejo has no draft flag over the API: its work-in-progress title prefix stands in.
        let title = if draft && !title.to_ascii_uppercase().starts_with("WIP:") {
            format!("WIP: {title}")
        } else {
            title.to_owned()
        };
        let v = self.send(
            host,
            "POST",
            &format!("{}/pulls", path(repo)),
            &json!({ "base": base, "head": head, "title": title, "body": body }),
        )?;
        json::change_request(&v)
            .map(|c| c.summary())
            .ok_or_else(|| "Forgejo returned no pull request.".to_owned())
    }

    fn create_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<crate::github::PullRequest, String> {
        self.open_pull_request(host, repo, base, head, title, body, false)
    }

    fn enrich(&self, host: &str, repo: &str, cr: &mut Cr) {
        if cr.state == PrState::Open {
            cr.auto_merge = self
                .timeline_auto_merge(host, repo, cr.number)
                .unwrap_or(false);
        }
    }
}
