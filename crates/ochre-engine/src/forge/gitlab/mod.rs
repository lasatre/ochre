//! GitLab merge requests through `glab api` (T3's `source-control-gitlab`). Reads and writes
//! are the REST calls T3 makes; a merge request's checks are its head pipeline's jobs.

mod cli;
mod json;

pub use cli::Glab;
pub(crate) use cli::project;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::github::{
    CheckStatus, Mergeability as WatchMergeability, PrDetail, PrState, PullRequest, Remark,
    WatchCheck, WatchRead,
};
use crate::github_page::{
    Activity, CommitRow, Detail, MergeMethods, Permissions, SearchInput, SearchOut,
};
use crate::github_pr::{
    CheckLog, CheckRef, CheckRerun, DiffPage, LineComment, MergeRequest, PrPage, PrRow, PrView,
    Reaction, ReviewThread, Stack, ThreadComment, is_head_sha, tail_log_lines,
};
use crate::pr_page::{
    ChecksState, DraftFilter, Involvement, ListEntry, ListState, Mergeability, ReviewDecision,
};

use super::{Capabilities, Forge, ForgeError, ForgeKind};

const DIFF_MAX_BYTES: usize = 8 * 1024 * 1024;
const LOG_MAX_BYTES: usize = 16 * 1024 * 1024;
const LABEL_REFUSAL: &str = "You need triage access on this repository to change its labels.";
const DRAFT_PREFIX: &str = "Draft: ";
/// GitHub's reaction names as GitLab's award emoji.
const AWARDS: [(&str, &str); 8] = [
    ("+1", "thumbsup"),
    ("-1", "thumbsdown"),
    ("laugh", "smile"),
    ("hooray", "tada"),
    ("confused", "confused"),
    ("heart", "heart"),
    ("rocket", "rocket"),
    ("eyes", "eyes"),
];

/// `glab` in a checkout.
#[derive(Clone, Debug)]
pub struct GitLabForge {
    pub binary: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl GitLabForge {
    pub fn new(binary: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self { binary, cwd }
    }

    fn glab(&self) -> Glab {
        Glab {
            binary: self.binary.clone(),
            cwd: self.cwd.clone(),
        }
    }
}

fn mr_path(repo: &str, number: u64) -> String {
    format!("projects/{}/merge_requests/{number}", project(repo))
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// A title without GitLab's draft markers.
fn undrafted(title: &str) -> String {
    let t = title.trim_start();
    for marker in ["[draft]", "(draft)", "draft:", "[wip]", "wip:"] {
        if t.get(..marker.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(marker))
        {
            return t[marker.len()..].trim_start().to_owned();
        }
    }
    t.to_owned()
}

fn user_id(g: &Glab, host: &str, login: &str) -> Result<u64, ForgeError> {
    let v = g.get(host, &format!("users?username={}", enc(login)))?;
    v[0]["id"].as_u64().ok_or_else(|| {
        ForgeError::new(
            super::ForgeErrorReason::NotFound,
            format!("No GitLab user named {login}."),
        )
    })
}

fn award_name(content: &str) -> Option<&'static str> {
    AWARDS.iter().find(|(c, _)| *c == content).map(|(_, a)| *a)
}

fn award_path(repo: &str, number: u64, subject: Option<&str>) -> Result<String, String> {
    let mr = mr_path(repo, number);
    Ok(match subject {
        None => format!("{mr}/award_emoji"),
        Some(s) => match s.split_once(':') {
            Some(("comment" | "review-comment", id)) if id.bytes().all(|b| b.is_ascii_digit()) => {
                format!("{mr}/notes/{id}/award_emoji")
            }
            _ => return Err("This cannot be reacted to.".into()),
        },
    })
}

impl GitLabForge {
    fn project_id(&self, host: &str, repo: &str) -> Result<u64, String> {
        self.glab()
            .get(host, &format!("projects/{}", project(repo)))?["id"]
            .as_u64()
            .ok_or_else(|| format!("GitLab returned no project for {repo}."))
    }

    fn mr(&self, host: &str, repo: &str, number: u64) -> Result<Value, ForgeError> {
        let v = self.glab().get(
            host,
            &format!(
                "{}?include_diverged_commits_count=true&include_rebase_in_progress=true",
                mr_path(repo, number)
            ),
        )?;
        if v["iid"].as_u64().is_none() {
            return Err(ForgeError::new(
                super::ForgeErrorReason::NotFound,
                format!("Merge request !{number} was not found."),
            ));
        }
        Ok(v)
    }

    /// The head pipeline's jobs as checks; a pipeline without jobs is one check.
    fn checks(
        &self,
        host: &str,
        repo: &str,
        mr: &Value,
    ) -> Result<(Vec<WatchCheck>, bool), ForgeError> {
        let pipeline = if mr["head_pipeline"].is_object() {
            &mr["head_pipeline"]
        } else {
            &mr["pipeline"]
        };
        let Some(id) = pipeline["id"].as_u64() else {
            return Ok((vec![], false));
        };
        let (jobs, more) = self.glab().pages(
            host,
            &format!("projects/{}/pipelines/{id}/jobs", project(repo)),
            5,
        )?;
        let mut checks: Vec<WatchCheck> = jobs.iter().filter_map(json::job_check).collect();
        if checks.is_empty()
            && let Some(status) = pipeline["status"].as_str()
        {
            checks.push(WatchCheck {
                name: "pipeline".into(),
                status: json::check_status(status, false),
                url: pipeline["web_url"].as_str().map(str::to_owned),
                required: true,
                description: None,
            });
        }
        checks.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
        Ok((checks, more))
    }

    fn notes(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        pages: usize,
    ) -> Result<(Vec<Value>, bool), ForgeError> {
        self.glab().pages(
            host,
            &format!(
                "{}/notes?sort=asc&order_by=created_at",
                mr_path(repo, number)
            ),
            pages,
        )
    }

    fn remarks_of(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<(Vec<Remark>, bool), ForgeError> {
        let (notes, capped) = self.notes(host, repo, number, 5)?;
        let url = self
            .mr(host, repo, number)
            .map(|m| json::text(&m["web_url"]))
            .unwrap_or_default();
        let floor = since - 1_000;
        let out = notes
            .iter()
            .filter_map(|n| json::remark(n, &url))
            .filter(|r| r.created_at >= floor || r.edited_at.is_some_and(|e| e >= floor))
            .collect();
        Ok((out, capped))
    }

    fn require_triage(&self, host: &str, repo: &str, refusal: &str) -> Result<(), String> {
        let Ok(p) = self
            .glab()
            .get(host, &format!("projects/{}", project(repo)))
        else {
            return Ok(());
        };
        let level = [
            &p["permissions"]["project_access"]["access_level"],
            &p["permissions"]["group_access"]["access_level"],
        ]
        .iter()
        .filter_map(|l| l.as_u64())
        .max();
        match level {
            Some(l) if l < 20 => Err(refusal.to_owned()),
            _ => Ok(()),
        }
    }

    /// Waits for a rebase GitLab runs in the background.
    fn wait_for_rebase(&self, host: &str, repo: &str, number: u64) -> Result<Value, ForgeError> {
        let mut last = Value::Null;
        for _ in 0..30 {
            last = self.glab().get(
                host,
                &format!("{}?include_rebase_in_progress=true", mr_path(repo, number)),
            )?;
            if last["rebase_in_progress"].as_bool() != Some(true) {
                if let Some(e) = last["merge_error"].as_str().filter(|e| !e.is_empty()) {
                    return Err(ForgeError::failed(e));
                }
                return Ok(last);
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        Ok(last)
    }

    fn pin(&self, host: &str, repo: &str, number: u64, expected: &str) -> Result<String, String> {
        let mr = self.mr(host, repo, number)?;
        let head = json::head_sha(&mr).unwrap_or_default();
        if !head.is_empty() && is_head_sha(&head, expected) {
            Ok(head)
        } else {
            Err(format!(
                "The head is now {}, not {expected}. Review the new commits first.",
                if head.is_empty() { "unknown" } else { &head }
            ))
        }
    }

    fn set_title(&self, host: &str, repo: &str, number: u64, title: &str) -> Result<(), String> {
        self.glab().send(
            host,
            "PUT",
            &mr_path(repo, number),
            &json!({ "title": title }),
        )?;
        Ok(())
    }
}

impl Forge for GitLabForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn binary(&self) -> Option<&Path> {
        self.binary.as_deref()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::gitlab()
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        Ok(self.glab().check_auth(host)?)
    }

    fn login(&self, host: &str) -> Result<String, String> {
        let v = self.glab().get(host, "user")?;
        v["username"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "GitLab did not name the signed-in user.".to_owned())
    }

    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        let v = self
            .glab()
            .get(host, &format!("projects/{}", project(repo)))?;
        Ok(v["default_branch"].as_str().map(str::to_owned))
    }

    fn pull_requests(
        &self,
        host: &str,
        repo: &str,
        head: &str,
        open_only: bool,
    ) -> Result<Vec<PullRequest>, String> {
        let (source, branch) = head.split_once(':').unwrap_or(("", head));
        // A fork is named by its path, the project's own branch by its owner. Other forks can have
        // a branch of the same name.
        let source = match source.contains('/') {
            true => Some(self.project_id(host, source)?),
            false => None,
        };
        let path = format!(
            "projects/{}/merge_requests?source_branch={}&state={}&order_by=updated_at&sort=desc&per_page=10",
            project(repo),
            enc(branch),
            if open_only { "opened" } else { "all" }
        );
        let v = self.glab().get(host, &path)?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter(|mr| {
                let from = mr["source_project_id"].as_u64();
                let into = mr["project_id"].as_u64();
                from.is_none() || from == source.or(into)
            })
            .filter_map(json::pull_request)
            .collect())
    }

    fn pull_request(&self, host: &str, repo: &str, number: u64) -> Result<PullRequest, String> {
        json::pull_request(&self.mr(host, repo, number)?)
            .ok_or_else(|| format!("Merge request !{number} was not found."))
    }

    fn pr_detail(&self, host: &str, repo: &str, number: u64) -> Result<PrDetail, String> {
        let mr = self.mr(host, repo, number)?;
        let changes = self.glab().get(
            host,
            &format!("{}/changes?access_raw_diffs=true", mr_path(repo, number)),
        )?;
        let files: Vec<(String, u64, u64)> = changes["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let (a, d) = json::diff_counts(&json::text(&c["diff"]));
                (json::text(&c["new_path"]), a, d)
            })
            .collect();
        let (checks, _) = self.checks(host, repo, &mr).unwrap_or_default();
        Ok(PrDetail {
            additions: files.iter().map(|f| f.1).sum(),
            deletions: files.iter().map(|f| f.2).sum(),
            changed_files: files.len() as u64,
            conflicting: json::mergeability(&mr) == Mergeability::Conflicting,
            files,
            checks: checks.iter().map(|c| c.status).collect(),
        })
    }

    fn watch_read(&self, host: &str, repo: &str, number: u64) -> Result<WatchRead, String> {
        let mr = self.mr(host, repo, number)?;
        let (checks, _) = self.checks(host, repo, &mr)?;
        Ok(WatchRead {
            state: json::state_of(&mr),
            title: json::text(&mr["title"]),
            base_branch: json::text(&mr["target_branch"]),
            head_sha: json::head_sha(&mr),
            checks,
            mergeability: match json::mergeability(&mr) {
                Mergeability::Conflicting => WatchMergeability::Conflicting,
                Mergeability::Unknown => WatchMergeability::Unknown,
                Mergeability::Mergeable => WatchMergeability::Clean,
            },
            rebase_required: json::rebase_required(&mr),
            author: mr["author"]["username"].as_str().map(str::to_owned),
            merged_by: mr["merged_by"]["username"].as_str().map(str::to_owned),
            merge_commit_sha: mr["merge_commit_sha"]
                .as_str()
                .or_else(|| mr["squash_commit_sha"].as_str())
                .map(str::to_owned),
        })
    }

    fn remarks(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<Vec<Remark>, String> {
        Ok(self.remarks_of(host, repo, number, since)?.0)
    }

    fn conversation_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<Remark>, bool), String> {
        let (mut all, capped) = self.remarks_of(host, repo, number, 1_000)?;
        all.sort_by_key(|r| r.created_at);
        Ok((all, capped))
    }

    fn pr_view(&self, host: &str, repo: &str, number: u64) -> Result<PrView, String> {
        let mr = self.mr(host, repo, number)?;
        let (checks, checks_incomplete) = match self.checks(host, repo, &mr) {
            Ok(c) => c,
            Err(_) => (vec![], true),
        };
        Ok(PrView {
            number,
            title: json::text(&mr["title"]),
            url: json::text(&mr["web_url"]),
            state: json::state_of(&mr),
            is_draft: json::is_draft(&mr),
            author: mr["author"]["username"].as_str().map(str::to_owned),
            head_branch: json::text(&mr["source_branch"]),
            base_branch: json::text(&mr["target_branch"]),
            head_sha: json::head_sha(&mr),
            mergeability: match json::mergeability(&mr) {
                Mergeability::Conflicting => "conflicting",
                Mergeability::Unknown => "unknown",
                Mergeability::Mergeable => "mergeable",
            },
            behind_by: mr["diverged_commits_count"].as_u64(),
            auto_merge_enabled: Some(mr["merge_when_pipeline_succeeds"].as_bool() == Some(true)),
            body: json::text(&mr["description"]),
            checks,
            checks_incomplete,
        })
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
        let g = self.glab();
        let viewer = g.get(host, "user")?["username"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let page: u64 = after.and_then(|a| a.parse().ok()).unwrap_or(1);
        let limit = limit.clamp(1, 100);
        let mut path = format!(
            "projects/{}/merge_requests?state={}&order_by=updated_at&sort=desc&per_page={limit}&page={page}",
            project(repo),
            match state {
                "open" => "opened",
                "merged" => "merged",
                "closed" => "closed",
                _ => "all",
            }
        );
        match involvement {
            "authored" => path.push_str(&format!("&author_username={}", enc(&viewer))),
            "reviewing" => path.push_str(&format!("&reviewer_username={}", enc(&viewer))),
            _ => {}
        }
        if let Some(q) = query.map(str::trim).filter(|q| !q.is_empty()) {
            path.push_str(&format!("&search={}&in=title,description", enc(q)));
        }
        let list = g.get(host, &path)?;
        let list = list.as_array().cloned().unwrap_or_default();
        let more = list.len() as u64 >= limit;
        let rows = list
            .iter()
            .filter_map(|v| {
                Some(PrRow {
                    number: v["iid"].as_u64()?,
                    title: json::text(&v["title"]),
                    url: json::text(&v["web_url"]),
                    author: v["author"]["username"].as_str().map(str::to_owned),
                    head_branch: json::text(&v["source_branch"]),
                    base_branch: json::text(&v["target_branch"]),
                    state: json::state_of(v),
                    is_draft: json::is_draft(v),
                    review_decision: None,
                    checks_state: json::pipeline_state(v["head_pipeline"]["status"].as_str()),
                    updated_at: json::text(&v["updated_at"]),
                })
            })
            .collect();
        Ok(PrPage {
            rows,
            next_cursor: more.then(|| (page + 1).to_string()),
            truncated: false,
        })
    }

    fn page_search(&self, host: &str, input: &SearchInput<'_>) -> Result<SearchOut, String> {
        let g = self.glab();
        let page: u64 = input.after.and_then(|a| a.parse().ok()).unwrap_or(1);
        let first = input.first.clamp(1, 100);
        let mut entries: Vec<ListEntry> = vec![];
        let mut more = false;
        for repo in input.repos {
            let mut path = format!(
                "projects/{}/merge_requests?order_by=updated_at&sort=desc&with_labels_details=true&per_page={first}&page={page}&state={}",
                project(repo),
                match input.state {
                    ListState::Open => "opened",
                    ListState::Closed => "closed",
                    ListState::Merged => "merged",
                    ListState::All => "all",
                }
            );
            match input.involvement {
                Involvement::Authored => {
                    path.push_str(&format!("&author_username={}", enc(input.viewer)))
                }
                Involvement::Reviewing => {
                    path.push_str(&format!("&reviewer_username={}", enc(input.viewer)))
                }
                Involvement::All => {}
            }
            let text = input.text.trim();
            if !text.is_empty() {
                path.push_str(&format!("&search={}&in=title,description", enc(text)));
            }
            let f = input.filters;
            let included: Vec<String> = f.labels.iter().flatten().map(|l| enc(l)).collect();
            if !included.is_empty() {
                path.push_str(&format!("&labels={}", included.join(",")));
            }
            if !f.excluded_labels.is_empty() {
                let ex: Vec<String> = f.excluded_labels.iter().map(|l| enc(l)).collect();
                path.push_str(&format!("&not[labels]={}", ex.join(",")));
            }
            if let Some(author) = &f.author {
                path.push_str(&format!(
                    "&author_username={}",
                    enc(&crate::pr_page::resolve_author(author, Some(input.viewer)))
                ));
            }
            if let Some(d) = f.draft {
                path.push_str(&format!(
                    "&draft={}",
                    if d == DraftFilter::Only { "yes" } else { "no" }
                ));
            }
            let list = g.get(host, &path)?;
            let list = list.as_array().cloned().unwrap_or_default();
            more |= list.len() as u64 >= first;
            for v in &list {
                let Some(number) = v["iid"].as_u64() else {
                    continue;
                };
                let decision = None::<ReviewDecision>;
                entries.push(ListEntry {
                    project_id: String::new(),
                    project_title: String::new(),
                    host: host.to_owned(),
                    repository: repo.clone(),
                    number,
                    title: json::text(&v["title"]),
                    url: json::text(&v["web_url"]),
                    author: json::actor(&v["author"]),
                    head_branch: json::text(&v["source_branch"]),
                    base_branch: json::text(&v["target_branch"]),
                    state: json::state_of(v),
                    is_draft: json::is_draft(v),
                    mergeability: json::mergeability(v),
                    additions: 0,
                    deletions: 0,
                    created_at: json::text(&v["created_at"]),
                    updated_at: json::text(&v["updated_at"]),
                    viewer_review_requested: v["reviewers"].as_array().into_iter().flatten().any(
                        |r| {
                            r["username"]
                                .as_str()
                                .is_some_and(|u| u.eq_ignore_ascii_case(input.viewer))
                        },
                    ),
                    labels: json::labels(&v["labels"]),
                    review_decision: decision,
                    checks_state: json::pipeline_state(v["head_pipeline"]["status"].as_str())
                        .and_then(ChecksState::from_key),
                });
            }
        }
        entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(SearchOut {
            entries,
            next_cursor: more.then(|| (page + 1).to_string()),
            truncated: false,
        })
    }

    fn page_detail(&self, host: &str, repo: &str, number: u64) -> Result<Detail, String> {
        let g = self.glab();
        let v = self.mr(host, repo, number)?;
        let state = json::state_of(&v);
        let viewer = g
            .get(host, "user")
            .ok()
            .and_then(|u| u["username"].as_str().map(str::to_owned));
        let p = g
            .get(host, &format!("projects/{}", project(repo)))
            .unwrap_or(Value::Null);
        let level = [
            &p["permissions"]["project_access"]["access_level"],
            &p["permissions"]["group_access"]["access_level"],
        ]
        .iter()
        .filter_map(|l| l.as_u64())
        .max();
        let author = json::actor(&v["author"]);
        let is_author =
            matches!((&author, &viewer), (Some(a), Some(me)) if a.login.eq_ignore_ascii_case(me));
        let (checks, checks_incomplete) = match self.checks(host, repo, &v) {
            Ok(c) => c,
            Err(_) => (vec![], true),
        };
        let head_repository = match v["source_project_id"].as_u64() {
            // GitLab keeps no source project once the fork is deleted.
            None => None,
            Some(id) if Some(id) != v["project_id"].as_u64() => g
                .get(host, &format!("projects/{id}"))
                .ok()
                .and_then(|s| s["path_with_namespace"].as_str().map(str::to_owned)),
            _ => Some(repo.to_owned()),
        };
        let commits = g
            .pages(host, &format!("{}/commits", mr_path(repo, number)), 3)
            .map(|(c, _)| c.len() as u64)
            .unwrap_or(0);
        let changed = v["changes_count"]
            .as_str()
            .and_then(|c| c.trim_end_matches('+').parse().ok())
            .or_else(|| v["changes_count"].as_u64())
            .unwrap_or(0);
        Ok(Detail {
            forge: ForgeKind::GitLab,
            number,
            title: json::text(&v["title"]),
            body: json::text(&v["description"]),
            url: json::text(&v["web_url"]),
            author,
            state,
            is_draft: json::is_draft(&v),
            mergeability: json::mergeability(&v),
            additions: 0,
            deletions: 0,
            changed_files: changed,
            head_branch: json::text(&v["source_branch"]),
            head_repository,
            head_sha: json::head_sha(&v),
            base_branch: json::text(&v["target_branch"]),
            created_at: json::text(&v["created_at"]),
            updated_at: json::text(&v["updated_at"]),
            merged_at: v["merged_at"].as_str().map(str::to_owned),
            merged_by: json::actor(&v["merged_by"]),
            closed_at: v["closed_at"].as_str().map(str::to_owned),
            reviewers: v["reviewers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(json::actor)
                .collect(),
            labels: json::labels(&v["labels"]),
            checks,
            checks_incomplete,
            merge_methods: MergeMethods {
                merge: true,
                squash: p["squash_option"].as_str() != Some("never"),
                rebase: true,
                auto_merge: true,
                delete_branch_on_merge: p["remove_source_branch_after_merge"].as_bool()
                    == Some(true),
            },
            viewer,
            permissions: Permissions {
                write: level.is_none_or(|l| l >= 30),
                author: is_author,
                // Only GitHub ignores an approval without write access.
                approval_advisory: false,
            },
            behind_by: v["diverged_commits_count"].as_u64(),
            auto_merge_enabled: v["merge_when_pipeline_succeeds"].as_bool() == Some(true),
            auto_merge_method: v["merge_when_pipeline_succeeds"]
                .as_bool()
                .filter(|a| *a)
                .map(|_| {
                    if v["squash"].as_bool() == Some(true) {
                        "squash".into()
                    } else {
                        "merge".into()
                    }
                }),
            workflow_approvals_required: 0,
            maintainer_can_modify: v["allow_collaboration"].as_bool().unwrap_or(false),
            comment_count: v["user_notes_count"].as_u64().unwrap_or(0),
            commit_count: commits,
            stack: None,
        })
    }

    fn page_activity(&self, host: &str, repo: &str, number: u64) -> Result<Activity, String> {
        let g = self.glab();
        let comments = self.conversation_capped(host, repo, number)?.0;
        let (threads, threads_truncated) = self.review_threads(host, repo, number)?;
        let (commits, _) = g.pages(host, &format!("{}/commits", mr_path(repo, number)), 5)?;
        let commits = commits
            .iter()
            .map(|c| CommitRow {
                sha: json::text(&c["id"]),
                headline: json::text(&c["title"]),
                committed_at: c["committed_date"]
                    .as_str()
                    .or_else(|| c["created_at"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                author: c["author_name"].as_str().map(|n| crate::pr_page::Actor {
                    login: n.to_owned(),
                    name: None,
                    is_bot: false,
                }),
            })
            .collect();
        let approvals = g
            .get(host, &format!("{}/approvals", mr_path(repo, number)))
            .unwrap_or(Value::Null);
        let verdicts = approvals["approved_by"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["user"]["username"].as_str())
            .map(|u| (u.to_owned(), "approved".to_owned()))
            .collect();
        Ok(Activity {
            comments,
            threads,
            threads_truncated,
            commits,
            verdicts,
        })
    }

    fn review_threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let (list, capped) =
            self.glab()
                .pages(host, &format!("{}/discussions", mr_path(repo, number)), 10)?;
        Ok((
            list.iter()
                .filter_map(|d| json::review_thread(repo, number, d))
                .collect(),
            capped,
        ))
    }

    fn thread_comments(
        &self,
        host: &str,
        thread_id: &str,
        after: &str,
    ) -> Result<(Vec<ThreadComment>, Option<String>), String> {
        let (repo, number, discussion) = json::parse_thread_id(thread_id)
            .ok_or("The named subject did not belong to the named merge request.")?;
        let d = self.glab().get(
            host,
            &format!("{}/discussions/{}", mr_path(repo, number), enc(discussion)),
        )?;
        let skip: usize = after.parse().unwrap_or(0);
        let all: Vec<ThreadComment> = d["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["system"].as_bool() != Some(true))
            .map(|n| ThreadComment {
                id: n["id"].as_u64(),
                author: n["author"]["username"].as_str().map(str::to_owned),
                body: json::text(&n["body"]),
                created_at: json::text(&n["created_at"]),
            })
            .skip(skip)
            .collect();
        Ok((all, None))
    }

    fn pr_diff(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        _cursor: Option<&str>,
    ) -> Result<DiffPage, String> {
        let mut patch = self
            .glab()
            .text(host, &format!("{}/raw_diffs", mr_path(repo, number)))?;
        let truncated = patch.len() > DIFF_MAX_BYTES;
        if truncated {
            let mut end = DIFF_MAX_BYTES;
            while !patch.is_char_boundary(end) {
                end -= 1;
            }
            patch.truncate(end);
        }
        Ok(DiffPage {
            patch,
            truncated,
            next_cursor: None,
        })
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
            payload["description"] = json!(b);
        }
        self.glab()
            .send(host, "PUT", &mr_path(repo, number), &payload)?;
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
        self.require_triage(host, repo, LABEL_REFUSAL)?;
        let g = self.glab();
        if applied {
            for l in labels {
                let found = g.get(
                    host,
                    &format!("projects/{}/labels/{}", project(repo), enc(l)),
                );
                if found.is_err() {
                    return Err(format!("{l} is not a label of this repository."));
                }
            }
        }
        g.send(
            host,
            "PUT",
            &mr_path(repo, number),
            &json!({ if applied { "add_labels" } else { "remove_labels" }: labels.join(",") }),
        )?;
        Ok(())
    }

    fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        let g = self.glab();
        let mr = self.mr(host, repo, number)?;
        let mut ids: Vec<u64> = mr["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["id"].as_u64())
            .collect();
        for name in names {
            let id = user_id(&g, host, name)?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        g.send(
            host,
            "PUT",
            &mr_path(repo, number),
            &json!({ "reviewer_ids": ids }),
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
        let g = self.glab();
        let mr = self.mr(host, repo, number)?;
        let gone: Vec<u64> = logins
            .iter()
            .filter_map(|l| user_id(&g, host, l).ok())
            .collect();
        let ids: Vec<u64> = mr["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["id"].as_u64())
            .filter(|id| !gone.contains(id))
            .collect();
        g.send(
            host,
            "PUT",
            &mr_path(repo, number),
            &json!({ "reviewer_ids": ids }),
        )?;
        Ok(())
    }

    fn repo_labels(&self, host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String> {
        let (labels, _) =
            self.glab()
                .pages(host, &format!("projects/{}/labels", project(repo)), 5)?;
        Ok(labels
            .iter()
            .filter_map(|l| {
                Some((
                    l["name"].as_str()?.to_owned(),
                    l["color"]
                        .as_str()
                        .map(|c| c.trim_start_matches('#').to_owned()),
                ))
            })
            .collect())
    }

    fn reviewer_candidates(&self, host: &str, repo: &str) -> Result<Vec<String>, String> {
        let (users, _) =
            self.glab()
                .pages(host, &format!("projects/{}/users", project(repo)), 5)?;
        Ok(users
            .iter()
            .filter_map(|u| u["username"].as_str().map(str::to_owned))
            .collect())
    }

    fn author_candidates(
        &self,
        host: &str,
        repo: &str,
        query: &str,
    ) -> Result<Vec<String>, String> {
        let v = self.glab().get(
            host,
            &format!(
                "projects/{}/users?search={}&per_page=50",
                project(repo),
                enc(query)
            ),
        )?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u["username"].as_str().map(str::to_owned))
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
        let path = award_path(repo, number, subject)?;
        let (list, _) = self.glab().pages(host, &path, 2)?;
        let mut out: Vec<Reaction> = AWARDS
            .iter()
            .map(|(c, _)| Reaction {
                content: (*c).to_owned(),
                count: 0,
                actors: vec![],
                mine: None,
            })
            .collect();
        for r in &list {
            let Some(name) = r["name"].as_str() else {
                continue;
            };
            let Some(slot) = AWARDS.iter().position(|(_, a)| *a == name) else {
                continue;
            };
            out[slot].count += 1;
            let login = r["user"]["username"].as_str();
            if login.is_some_and(|u| u.eq_ignore_ascii_case(viewer)) {
                out[slot].mine = r["id"].as_u64();
            } else if let Some(login) = login {
                out[slot].actors.push(login.to_owned());
            }
        }
        out.retain(|r| r.count > 0);
        Ok(out)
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
        let path = award_path(repo, number, subject)?;
        let name = award_name(content).ok_or("This reaction is not available on GitLab.")?;
        if on {
            self.glab()
                .send(host, "POST", &path, &json!({ "name": name }))?;
            return Ok(());
        }
        let mine = self
            .reactions(host, repo, number, subject, viewer)?
            .into_iter()
            .find(|r| r.content == content)
            .and_then(|r| r.mine)
            .ok_or("You have not reacted with that.")?;
        self.glab()
            .post(host, "DELETE", &format!("{path}/{mine}"))?;
        Ok(())
    }

    fn set_maintainer_edits(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        allow: bool,
    ) -> Result<(), String> {
        self.glab().send(
            host,
            "PUT",
            &mr_path(repo, number),
            &json!({ "allow_collaboration": allow }),
        )?;
        Ok(())
    }

    fn set_ready(&self, host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String> {
        let mr = self.mr(host, repo, number)?;
        let title = json::text(&mr["title"]);
        let clean = undrafted(&title);
        self.set_title(
            host,
            repo,
            number,
            &if ready {
                clean
            } else {
                format!("{DRAFT_PREFIX}{clean}")
            },
        )
    }

    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.glab().send(
            host,
            "PUT",
            &mr_path(repo, number),
            &json!({ "state_event": if open { "reopen" } else { "close" } }),
        )?;
        Ok(())
    }

    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.glab().send(
            host,
            "POST",
            &format!("{}/notes", mr_path(repo, number)),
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
        if body.trim().is_empty() {
            return Err("A reply cannot be empty.".into());
        }
        let discussion = self.own_thread(repo, number, thread_id)?;
        self.glab().send(
            host,
            "POST",
            &format!(
                "{}/discussions/{}/notes",
                mr_path(repo, number),
                enc(discussion)
            ),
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
        let discussion = self.own_thread(repo, number, thread_id)?;
        self.glab().send(
            host,
            "PUT",
            &format!("{}/discussions/{}", mr_path(repo, number), enc(discussion)),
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
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        if verdict != "approve" && body.trim().is_empty() && comments.is_empty() {
            return Err("A review needs a summary or at least one comment.".into());
        }
        if verdict == "request-changes" {
            return Err("GitLab has no request-changes verdict here. Use a comment review and say what must change.".into());
        }
        if let Some(expected) = expected_head_sha {
            self.pin(host, repo, number, expected)?;
        }
        let g = self.glab();
        let mr = self.mr(host, repo, number)?;
        let refs = &mr["diff_refs"];
        for (posted, c) in comments.iter().enumerate() {
            let mut position = json!({
                "position_type": "text",
                "base_sha": refs["base_sha"], "start_sha": refs["start_sha"], "head_sha": refs["head_sha"],
                "new_path": c.path, "old_path": c.old_path.as_ref().unwrap_or(&c.path),
            });
            let (own, other) = if c.side == "LEFT" {
                ("old_line", "new_line")
            } else {
                ("new_line", "old_line")
            };
            position[own] = json!(c.line);
            // GitLab places a line that did not change by both of its numbers.
            if let Some(line) = c.other_line {
                position[other] = json!(line);
            }
            g.send(
                host,
                "POST",
                &format!("{}/discussions", mr_path(repo, number)),
                &json!({ "body": c.body, "position": position }),
            )
            .map_err(|e| {
                if posted > 0 {
                    format!("{e} ({posted} of {} comments were already posted; GitLab has no pending review.)", comments.len())
                } else {
                    e.message
                }
            })?;
        }
        if !body.trim().is_empty() {
            self.comment(host, repo, number, body)?;
        }
        if verdict == "approve" {
            let head = json::head_sha(&mr).unwrap_or_default();
            g.send(
                host,
                "POST",
                &format!("{}/approve", mr_path(repo, number)),
                &json!({ "sha": head }),
            )?;
        }
        Ok(())
    }

    fn merge_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        if req.method == "fast-forward" {
            return Err("This host cannot merge with the fast-forward strategy.".into());
        }
        if req.stack.is_some() {
            return Err(self.unsupported("stacked merge"));
        }
        self.require_triage(
            host,
            repo,
            "You need write access on this repository to merge.",
        )?;
        let mut head = self.pin(host, repo, number, &req.expected_head_sha)?;
        let g = self.glab();
        if req.method == "rebase" {
            g.post(host, "PUT", &format!("{}/rebase", mr_path(repo, number)))?;
            let rebased = self.wait_for_rebase(host, repo, number)?;
            head = json::head_sha(&rebased).unwrap_or(head);
        }
        let mut payload = json!({ "sha": head });
        if req.method == "squash" {
            payload["squash"] = json!(true);
        }
        if req.auto {
            payload["merge_when_pipeline_succeeds"] = json!(true);
        }
        g.send(
            host,
            "PUT",
            &format!("{}/merge", mr_path(repo, number)),
            &payload,
        )?;
        Ok(())
    }

    fn check_logs(
        &self,
        host: &str,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, String> {
        let g = self.glab();
        checks
            .iter()
            .map(|check| {
                let blank = |detail: String| CheckLog {
                    name: check.name.clone(),
                    url: check.url.clone(),
                    log: None,
                    truncated: false,
                    detail: Some(detail),
                };
                let Some(job) = check.url.as_deref().and_then(json::job_id) else {
                    return Ok(blank(
                        "This check is not a GitLab job, so GitLab holds no trace for it.".into(),
                    ));
                };
                match g.text(
                    host,
                    &format!("projects/{}/jobs/{job}/trace", project(repo)),
                ) {
                    Ok(text) => {
                        let too_big = text.len() > LOG_MAX_BYTES;
                        let text = if too_big {
                            let mut end = LOG_MAX_BYTES;
                            while !text.is_char_boundary(end) {
                                end -= 1;
                            }
                            &text[..end]
                        } else {
                            &text
                        };
                        let (log, truncated) = tail_log_lines(text, tail_lines);
                        Ok(CheckLog {
                            name: check.name.clone(),
                            url: check.url.clone(),
                            log: Some(log),
                            truncated: truncated || too_big,
                            detail: too_big
                                .then(|| "The trace is too large; this is from its start.".into()),
                        })
                    }
                    Err(e)
                        if matches!(
                            e.reason,
                            super::ForgeErrorReason::Unauthenticated
                                | super::ForgeErrorReason::RateLimited
                                | super::ForgeErrorReason::MissingTool
                        ) =>
                    {
                        Err(e.message)
                    }
                    Err(e) => Ok(blank(format!(
                        "GitLab returned no trace for this job: {}",
                        e.message
                    ))),
                }
            })
            .collect()
    }

    fn rerun_checks(&self, host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        let g = self.glab();
        checks
            .iter()
            .map(|check| {
                let Some(job) = check.url.as_deref().and_then(json::job_id) else {
                    return CheckRerun {
                        name: check.name.clone(),
                        rerun: false,
                        detail: Some(
                            "This check is not a GitLab job, so GitLab cannot retry it.".into(),
                        ),
                    };
                };
                match g.post(
                    host,
                    "POST",
                    &format!("projects/{}/jobs/{job}/retry", project(repo)),
                ) {
                    Ok(_) => CheckRerun {
                        name: check.name.clone(),
                        rerun: true,
                        detail: None,
                    },
                    Err(e) => CheckRerun {
                        name: check.name.clone(),
                        rerun: false,
                        detail: Some(e.message),
                    },
                }
            })
            .collect()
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
        let title = if draft {
            format!("{DRAFT_PREFIX}{}", undrafted(title))
        } else {
            title.to_owned()
        };
        let mut body = json!({
            "source_branch": head, "target_branch": base, "title": title,
            "description": body, "allow_collaboration": true
        });
        // A request from a fork is made in the fork (T3 #23439).
        let mut from = repo;
        if let Some((fork, branch)) = head.split_once(':') {
            from = fork;
            body["source_branch"] = json!(branch);
            body["target_project_id"] = json!(self.project_id(host, repo)?);
        }
        let v = self.glab().send(
            host,
            "POST",
            &format!("projects/{}/merge_requests", project(from)),
            &body,
        )?;
        json::pull_request(&v).ok_or_else(|| "GitLab returned no merge request.".to_owned())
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

    fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        if !rebase {
            return Err("GitLab has no merge-target-into-source operation. Rebase instead.".into());
        }
        self.pin(host, repo, number, expected_head)?;
        self.glab()
            .post(host, "PUT", &format!("{}/rebase", mr_path(repo, number)))?;
        self.wait_for_rebase(host, repo, number)?;
        Ok(())
    }

    fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        self.glab().post(
            host,
            "POST",
            &format!(
                "{}/cancel_merge_when_pipeline_succeeds",
                mr_path(repo, number)
            ),
        )?;
        Ok(())
    }

    fn revert_pull_request(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        let g = self.glab();
        let mr = self.mr(host, repo, number)?;
        let sha = mr["merge_commit_sha"]
            .as_str()
            .or_else(|| mr["squash_commit_sha"].as_str())
            .filter(|s| !s.is_empty())
            .ok_or("Only a merged merge request can be reverted.")?
            .to_owned();
        let target = json::text(&mr["target_branch"]);
        let branch = format!("revert-{}", &sha[..sha.len().min(8)]);
        let p = project(repo);
        g.post(
            host,
            "POST",
            &format!(
                "projects/{p}/repository/branches?branch={}&ref={}",
                enc(&branch),
                enc(&target)
            ),
        )?;
        g.send(
            host,
            "POST",
            &format!("projects/{p}/repository/commits/{sha}/revert"),
            &json!({ "branch": branch }),
        )?;
        g.send(
            host,
            "POST",
            &format!("projects/{p}/merge_requests"),
            &json!({
                "source_branch": branch, "target_branch": target,
                "title": format!("Revert \"{}\"", json::text(&mr["title"])),
                "description": format!("Reverts !{number}."),
            }),
        )?;
        Ok(())
    }

    fn delete_branch(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        let mr = self.mr(host, repo, number)?;
        if json::state_of(&mr) == PrState::Open {
            return Err("Only a merged or closed merge request's branch can be deleted.".into());
        }
        let branch = json::text(&mr["source_branch"]);
        self.glab().post(
            host,
            "DELETE",
            &format!(
                "projects/{}/repository/branches/{}",
                project(repo),
                enc(&branch)
            ),
        )?;
        Ok(())
    }

    fn stack_of(&self, _host: &str, _repo: &str, _number: u64) -> Result<Option<Stack>, String> {
        Ok(None)
    }

    /// T3's `GitLabCli.createRepository`: the namespace's id, then the project in it.
    fn create_repository(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        private: bool,
    ) -> Result<crate::github::NewRepository, String> {
        let g = self.glab();
        let mut body = json!({
            "path": name, "name": name,
            "visibility": if private { "private" } else { "public" },
        });
        if !owner.is_empty() {
            let ns = g.get(host, &format!("namespaces/{}", enc(owner)))?;
            let id = ns["id"]
                .as_u64()
                .ok_or("GitLab CLI returned invalid namespace JSON.")?;
            body["namespace_id"] = json!(id);
        }
        let v = g.send(host, "POST", "projects", &body)?;
        let text = |k: &str| json::text(&v[k]);
        Ok(crate::github::NewRepository {
            name_with_owner: text("path_with_namespace"),
            url: text("web_url"),
            ssh_url: text("ssh_url_to_repo"),
            clone_url: text("http_url_to_repo"),
        })
    }

    fn publish_namespaces(&self, host: &str) -> Result<Vec<String>, String> {
        let (list, _) = self.glab().pages(host, "namespaces", 3)?;
        Ok(list
            .iter()
            .filter_map(|n| n["full_path"].as_str().map(str::to_owned))
            .collect())
    }

    fn files_viewed(
        &self,
        _host: &str,
        _repo: &str,
        _number: u64,
    ) -> Result<BTreeMap<String, String>, String> {
        // GitLab keeps viewed marks in the browser; Ochre keeps them itself.
        Ok(BTreeMap::new())
    }
}

impl GitLabForge {
    /// The discussion id of a thread id that belongs to this merge request.
    fn own_thread<'a>(
        &self,
        repo: &str,
        number: u64,
        thread_id: &'a str,
    ) -> Result<&'a str, String> {
        match json::parse_thread_id(thread_id) {
            Some((r, n, d)) if r.eq_ignore_ascii_case(repo) && n == number => Ok(d),
            _ => Err("The named subject did not belong to the named merge request.".into()),
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn draft_markers_come_off_titles() {
        assert_eq!(undrafted("Draft: Add x"), "Add x");
        assert_eq!(undrafted("[draft] Add x"), "Add x");
        assert_eq!(undrafted("1234…"), "1234…");
        assert_eq!(undrafted("wip: Add x"), "Add x");
        assert_eq!(undrafted("Drafting tools"), "Drafting tools");
        assert_eq!(project("g/s/p"), "g%2Fs%2Fp");
    }

    #[test]
    fn reactions_map_to_award_emoji() {
        assert_eq!(award_name("+1"), Some("thumbsup"));
        assert_eq!(award_name("rocket"), Some("rocket"));
        assert!(award_path("g/p", 1, Some("review:7")).is_err());
        assert_eq!(
            award_path("g/p", 1, Some("comment:9")).unwrap(),
            "projects/g%2Fp/merge_requests/1/notes/9/award_emoji"
        );
    }
}
