//! Bitbucket Cloud over its REST API (T3's `source-control-bitbucket`): a bearer access token,
//! or an Atlassian account email with an API token, from Settings or the environment. The
//! credential goes only to the API's own address; at most four requests are in flight, each is
//! cut off at 30 seconds, and a redirect is followed up to three times within the API.

mod json;
mod pipelines;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::github::{PrState, PullRequest, Remark, WatchCheck};
use crate::github_page::{CommitRow, MergeMethods};
use crate::github_pr::{CheckLog, CheckRef, CheckRerun, LineComment, MergeRequest, ReviewThread};
use crate::pr_page::ListState;

use super::creds::{BitbucketCredential, Creds};
use super::generic::{Cr, Host, ListQuery};
use super::http::{Auth, Http, Resp};
use super::{BITBUCKET_UNAUTHENTICATED, Capabilities, ForgeError, ForgeErrorReason, ForgeKind};

pub const DEFAULT_API: &str = "https://api.bitbucket.org/2.0";
const PAGE: usize = 50;
const CONVERSATION_PAGE: usize = 100;
const MAX_PAGES: usize = 10;

#[derive(Clone, Debug)]
pub struct BitbucketHost {
    pub credential: Option<BitbucketCredential>,
    /// The API's address (`OCHRE_BITBUCKET_API_BASE_URL` overrides it, for tests).
    pub base: String,
    pub cwd: PathBuf,
    /// The commit each check read here is on, by the check's link.
    check_commits: Arc<Mutex<HashMap<String, String>>>,
}

impl BitbucketHost {
    pub fn new(creds: &Creds, base: Option<&str>, cwd: PathBuf) -> Self {
        Self {
            credential: creds.bitbucket(),
            base: base.unwrap_or(DEFAULT_API).trim_end_matches('/').to_owned(),
            cwd,
            check_commits: Arc::default(),
        }
    }

    fn http(&self) -> Result<Http, ForgeError> {
        let auth = match &self.credential {
            Some(BitbucketCredential::AccessToken(t)) => Auth::Bearer(t.clone()),
            Some(BitbucketCredential::ApiToken { email, token }) => {
                Auth::Basic(email.clone(), token.clone())
            }
            None => {
                return Err(ForgeError::new(
                    ForgeErrorReason::Unauthenticated,
                    BITBUCKET_UNAUTHENTICATED,
                ));
            }
        };
        let mut http = Http::new(&self.base, auth);
        http.timeout = Duration::from_secs(30);
        http.max_redirects = 3;
        http.max_in_flight = 4;
        Ok(http)
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Resp, ForgeError> {
        let bytes = body.map(Value::to_string);
        let resp = self
            .http()?
            .request(
                method,
                path,
                bytes.as_deref().map(str::as_bytes),
                "application/json",
            )
            .map_err(|m| ForgeError::failed(format!("Bitbucket API failed. {m}")))?;
        if resp.ok() {
            Ok(resp)
        } else {
            Err(json::status_error(&resp))
        }
    }

    fn get(&self, path: &str) -> Result<Value, ForgeError> {
        Ok(self.call("GET", path, None)?.json())
    }

    fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value, ForgeError> {
        Ok(self.call(method, path, Some(body))?.json())
    }

    /// Every value of a paged resource, up to `pages` pages; whether more were left.
    fn values(&self, path: &str, pages: usize) -> Result<(Vec<Value>, bool), ForgeError> {
        let mut out = vec![];
        let mut next = Some(path.to_owned());
        for _ in 0..pages {
            let Some(url) = next.take() else {
                break;
            };
            let page = self.get(&url)?;
            out.extend(page["values"].as_array().cloned().unwrap_or_default());
            next = page["next"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
        }
        Ok((out, next.is_some()))
    }

    fn repo_path(repo: &str) -> Result<String, ForgeError> {
        let (ws, slug) = repo
            .split_once('/')
            .filter(|(w, s)| !w.is_empty() && !s.is_empty() && !s.contains('/'))
            .ok_or_else(|| {
                ForgeError::failed(
                    "Bitbucket repositories must be specified as workspace/repository.",
                )
            })?;
        Ok(format!(
            "repositories/{}/{}",
            url::form_urlencoded::byte_serialize(ws.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(slug.as_bytes()).collect::<String>()
        ))
    }

    fn pull(repo: &str, number: u64) -> Result<String, ForgeError> {
        Ok(format!("{}/pullrequests/{number}", Self::repo_path(repo)?))
    }

    fn workspace(repo: &str) -> &str {
        repo.split('/').next().unwrap_or_default()
    }

    /// The uuid of each named workspace member (Bitbucket writes reviewers by uuid).
    fn member_uuids(
        &self,
        repo: &str,
        logins: &[String],
    ) -> Result<Vec<(String, String)>, ForgeError> {
        let (members, _) = self.values(
            &format!("workspaces/{}/members?pagelen=100", Self::workspace(repo)),
            MAX_PAGES,
        )?;
        let found: Vec<(String, String)> = members
            .iter()
            .filter_map(|m| {
                let u = &m["user"];
                Some((json::login(u)?, u["uuid"].as_str()?.to_owned()))
            })
            .collect();
        logins
            .iter()
            .map(|l| {
                found
                    .iter()
                    .find(|(login, _)| login.eq_ignore_ascii_case(l))
                    .cloned()
                    .ok_or_else(|| {
                        ForgeError::new(
                            ForgeErrorReason::NotFound,
                            format!("No Bitbucket workspace member named {l}."),
                        )
                    })
            })
            .collect()
    }

    fn set_reviewers(
        &self,
        repo: &str,
        number: u64,
        logins: &[String],
        add: bool,
    ) -> Result<(), String> {
        let path = Self::pull(repo, number)?;
        let current = self.get(&path)?;
        let mut uuids: Vec<String> = current["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["uuid"].as_str().map(str::to_owned))
            .collect();
        for (_, uuid) in self.member_uuids(repo, logins)? {
            if add {
                if !uuids.contains(&uuid) {
                    uuids.push(uuid);
                }
            } else {
                uuids.retain(|u| *u != uuid);
            }
        }
        // Bitbucket replaces the entire reviewer list.
        self.send(
            "PUT",
            &path,
            &json!({ "reviewers": uuids.iter().map(|u| json!({ "uuid": u })).collect::<Vec<_>>() }),
        )?;
        Ok(())
    }
}

impl Host for BitbucketHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Bitbucket
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::bitbucket()
    }

    fn check_auth(&self, _host: &str) -> Result<(), String> {
        self.get("user").map(|_| ()).map_err(Into::into)
    }

    fn viewer(&self, _host: &str) -> Result<String, String> {
        let v = self.get("user")?;
        json::login(&v).ok_or_else(|| "Bitbucket did not name the signed-in account.".to_owned())
    }

    fn default_branch(&self, _host: &str, repo: &str) -> Result<Option<String>, String> {
        let v = self.get(&Self::repo_path(repo)?)?;
        Ok(v["mainbranch"]["name"].as_str().map(str::to_owned))
    }

    fn list(&self, _host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        let states: &[&str] = match q.state {
            ListState::Open => &["OPEN"],
            ListState::Merged => &["MERGED"],
            ListState::Closed => &["DECLINED", "SUPERSEDED"],
            ListState::All => &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
        };
        let mut filters: Vec<String> = vec![];
        if let Some(t) = q.text {
            filters.push(json::search_filter(t));
        }
        if let Some(a) = q.author {
            filters.push(json::author_filter(a));
        }
        if let Some(b) = q.head_branch {
            filters.push(format!("source.branch.name = \"{}\"", json::literal(b)));
        }
        let mut path = format!(
            "{}/pullrequests?{}&pagelen={}&page={}&sort=-updated_on&fields=%2Bvalues.reviewers",
            Self::repo_path(repo)?,
            states
                .iter()
                .map(|s| format!("state={s}"))
                .collect::<Vec<_>>()
                .join("&"),
            q.limit.clamp(1, PAGE as u64),
            q.page.max(1)
        );
        if !filters.is_empty() {
            path.push_str(&format!(
                "&q={}",
                url::form_urlencoded::byte_serialize(filters.join(" AND ").as_bytes())
                    .collect::<String>()
            ));
        }
        let page = self.get(&path)?;
        let mut crs: Vec<Cr> = page["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(json::change_request)
            .collect();
        if let Some(r) = q.reviewer {
            crs.retain(|c| c.reviewers.iter().any(|x| x.login.eq_ignore_ascii_case(r)));
        }
        Ok((crs, page["next"].as_str().is_some_and(|n| !n.is_empty())))
    }

    fn get(&self, _host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        // Settlement needs `closed_on`, omitted by default.
        let v = self.get(&format!(
            "{}?fields=%2Bclosed_on",
            Self::pull(repo, number)?
        ))?;
        json::change_request(&v)
            .ok_or_else(|| "Bitbucket returned an incomplete pull request.".to_owned())
    }

    fn enrich(&self, _host: &str, repo: &str, cr: &mut Cr) {
        let Ok(base) = Self::pull(repo, cr.number) else {
            return;
        };
        if let Ok((stat, _)) = self.values(&format!("{base}/diffstat?pagelen=100"), MAX_PAGES) {
            cr.changed_files = stat.len() as u64;
            cr.additions = stat.iter().filter_map(|f| f["lines_added"].as_u64()).sum();
            cr.deletions = stat
                .iter()
                .filter_map(|f| f["lines_removed"].as_u64())
                .sum();
        }
        // Bitbucket knows no mergeability field; a conflict list says it.
        if cr.state == PrState::Open
            && let Ok(c) = self.get(&format!("{base}/conflicts"))
        {
            cr.mergeability = if c["values"].as_array().is_some_and(|v| !v.is_empty()) {
                crate::pr_page::Mergeability::Conflicting
            } else {
                crate::pr_page::Mergeability::Mergeable
            };
        }
    }

    fn checks(&self, _host: &str, repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        let (rows, more) = self.values(
            &format!(
                "{}/statuses?pagelen={CONVERSATION_PAGE}",
                Self::pull(repo, cr.number)?
            ),
            MAX_PAGES,
        )?;
        self.check_commits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(json::check_commits(&rows));
        Ok((json::checks(&rows), more))
    }

    fn remarks(&self, _host: &str, repo: &str, number: u64) -> Result<(Vec<Remark>, bool), String> {
        let (rows, more) = self.values(
            &format!(
                "{}/comments?pagelen={CONVERSATION_PAGE}",
                Self::pull(repo, number)?
            ),
            MAX_PAGES,
        )?;
        let mut out: Vec<Remark> = rows.iter().filter_map(json::remark).collect();
        out.sort_by_key(|r| r.created_at);
        Ok((out, more))
    }

    fn threads(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let (rows, more) = self.values(
            &format!(
                "{}/comments?pagelen={CONVERSATION_PAGE}",
                Self::pull(repo, number)?
            ),
            MAX_PAGES,
        )?;
        Ok((json::threads(&rows), more))
    }

    fn commits(&self, _host: &str, repo: &str, number: u64) -> Result<Vec<CommitRow>, String> {
        let (rows, _) = self.values(
            &format!(
                "{}/commits?pagelen={CONVERSATION_PAGE}",
                Self::pull(repo, number)?
            ),
            MAX_PAGES,
        )?;
        let mut commits: Vec<CommitRow> = rows.iter().map(json::commit).collect();
        // Bitbucket lists newest first.
        commits.reverse();
        Ok(commits)
    }

    fn verdicts(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<(String, String)>, String> {
        let v = self.get(&Self::pull(repo, number)?)?;
        Ok(json::verdicts(&v))
    }

    fn diff(&self, _host: &str, repo: &str, number: u64) -> Result<String, String> {
        Ok(self
            .call("GET", &format!("{}/diff", Self::pull(repo, number)?), None)?
            .text())
    }

    fn check_logs(
        &self,
        _host: &str,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, String> {
        self.pipeline_logs(repo, checks, tail_lines)
            .map_err(Into::into)
    }

    fn rerun_checks(&self, _host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        self.rerun_pipelines(repo, checks)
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

    fn can_write(&self, _host: &str, repo: &str) -> bool {
        // The permission endpoints may answer 403/404/410; let writes enforce access.
        let q = format!("repository.full_name=\"{}\"", json::literal(repo));
        let path = format!(
            "user/workspaces/{}/permissions/repositories?q={}",
            Self::workspace(repo),
            url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>()
        );
        match self.get(&path) {
            Ok(v) => v["values"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|p| p["permission"].as_str())
                .is_none_or(|p| matches!(p, "write" | "admin")),
            Err(_) => true,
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
            payload["description"] = json!(b);
        }
        // Partial PUTs preserve concurrent edits to unchanged fields.
        self.send("PUT", &Self::pull(repo, number)?, &payload)?;
        Ok(())
    }

    fn request_reviewers(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        self.set_reviewers(repo, number, names, true)
    }

    fn remove_reviewers(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        self.set_reviewers(repo, number, logins, false)
    }

    fn reviewer_candidates(&self, _host: &str, repo: &str) -> Result<Vec<String>, String> {
        let (members, _) = self.values(
            &format!("workspaces/{}/members?pagelen=100", Self::workspace(repo)),
            MAX_PAGES,
        )?;
        Ok(members
            .iter()
            .filter_map(|m| json::login(&m["user"]))
            .collect())
    }

    fn set_open(&self, _host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        if open {
            return Err("Bitbucket cannot reopen a declined pull request.".into());
        }
        self.call(
            "POST",
            &format!("{}/decline", Self::pull(repo, number)?),
            None,
        )?;
        Ok(())
    }

    fn comment(&self, _host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.send(
            "POST",
            &format!("{}/comments", Self::pull(repo, number)?),
            &json!({ "content": { "raw": body } }),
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
        let parent: u64 = thread_id.parse().map_err(|_| {
            "The named subject did not belong to the named pull request.".to_owned()
        })?;
        self.send(
            "POST",
            &format!("{}/comments", Self::pull(repo, number)?),
            &json!({ "content": { "raw": body }, "parent": { "id": parent } }),
        )?;
        Ok(())
    }

    fn set_thread_resolved(
        &self,
        _host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        if !thread_id.bytes().all(|b| b.is_ascii_digit()) || thread_id.is_empty() {
            return Err("The named subject did not belong to the named pull request.".into());
        }
        self.call(
            if resolved { "POST" } else { "DELETE" },
            &format!("{}/comments/{thread_id}/resolve", Self::pull(repo, number)?),
            None,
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
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        if verdict != "approve" && body.trim().is_empty() && comments.is_empty() {
            return Err("A review needs a summary or at least one comment.".into());
        }
        let path = Self::pull(repo, number)?;
        if let Some(expected) = expected_head_sha {
            let head = Host::get(self, "", repo, number)?
                .head_sha
                .unwrap_or_default();
            if !crate::github_pr::is_head_sha(&head, expected) {
                return Err(format!(
                    "The head is now {head}, not {expected}. Review the new commits first."
                ));
            }
        }
        // Comments first: a partially failed review must not leave an approval.
        for c in comments {
            let inline = if c.side == "LEFT" {
                json!({ "path": c.path, "from": c.line })
            } else {
                json!({ "path": c.path, "to": c.line })
            };
            self.send(
                "POST",
                &format!("{path}/comments"),
                &json!({ "content": { "raw": c.body }, "inline": inline }),
            )?;
        }
        if !body.trim().is_empty() {
            self.send(
                "POST",
                &format!("{path}/comments"),
                &json!({ "content": { "raw": body } }),
            )?;
        }
        match verdict {
            "approve" => {
                self.call("POST", &format!("{path}/approve"), None)?;
            }
            "request-changes" => {
                self.call("POST", &format!("{path}/request-changes"), None)?;
            }
            _ => {}
        }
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
        if req.auto {
            return Err(self.unsupported("auto-merge"));
        }
        if !req.expected_head_sha.is_empty() {
            let head = Host::get(self, "", repo, number)?
                .head_sha
                .unwrap_or_default();
            if !crate::github_pr::is_head_sha(&head, &req.expected_head_sha) {
                return Err(format!(
                    "The head is now {head}, not {}. Review the new commits first.",
                    req.expected_head_sha
                ));
            }
        }
        let strategy = match req.method.as_str() {
            "squash" => "squash",
            "rebase" => "rebase_fast_forward",
            _ => "merge_commit",
        };
        self.send(
            "POST",
            &format!("{}/merge", Self::pull(repo, number)?),
            &json!({ "merge_strategy": strategy }),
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
        let v = self.send(
            "POST",
            &format!("{}/pullrequests", Self::repo_path(repo)?),
            &json!({
                "title": title, "description": body, "draft": draft,
                "source": { "branch": { "name": head } },
                "destination": { "branch": { "name": base } },
            }),
        )?;
        json::change_request(&v)
            .map(|c| c.summary())
            .ok_or_else(|| "Bitbucket returned no pull request.".to_owned())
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
