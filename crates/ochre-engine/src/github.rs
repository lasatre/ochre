//! GitHub through the GitHub CLI. T3 calls GitHub's REST API with `gh`'s token
//! (`packages/source-control-github/src/server/GitHubSourceControlProvider.ts`); Ochre makes the
//! same calls with `gh api`, so `gh` handles sign-in. `OCHRE_GH_BIN` points at another `gh`.

use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A pull request as the git actions control shows it (T3's `VcsStatusRemoteResult.pr`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub base_ref: String,
    pub head_ref: String,
    pub state: PrState,
    pub is_draft: bool,
    /// The head commit, which a merged pull request must name for worktree cleanup.
    #[serde(default)]
    pub head_sha: String,
    /// When it merged or closed, for T3's auto-settle.
    #[serde(default)]
    pub closed_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

const NO_CREDENTIAL: &str = "No GitHub credential on the server. Set GH_TOKEN, or install the GitHub CLI (https://cli.github.com/) and run `gh auth login`.";
const NOT_AUTHENTICATED: &str =
    "GitHub is not authenticated. Run `gh auth login` (or set GH_TOKEN) and retry.";
const RATE_LIMITED: &str = "GitHub API rate limit exceeded. Requests resume when the limit resets.";

/// The GitHub CLI to run (`None`: not installed), and the checkout it runs in.
#[derive(Clone, Debug)]
pub struct Gh {
    pub binary: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl Gh {
    fn command(&self, args: &[&str]) -> Result<Command, String> {
        let gh = self
            .binary
            .clone()
            .ok_or_else(|| NO_CREDENTIAL.to_owned())?;
        let mut c = Command::new(gh);
        c.current_dir(&self.cwd)
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        Ok(c)
    }

    /// Whether `gh` is signed in to `host` (T3's auth check).
    pub fn check_auth(&self, host: &str) -> Result<(), String> {
        let out = self
            .command(&["auth", "status", "--hostname", host])?
            .output()
            .map_err(|_| NO_CREDENTIAL.to_owned())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(NOT_AUTHENTICATED.to_owned())
        }
    }

    /// `gh api` on `host`, answering JSON.
    fn api(&self, host: &str, args: &[&str]) -> Result<Value, String> {
        let mut all = vec!["api", "--hostname", host];
        all.extend_from_slice(args);
        let out = self
            .command(&all)?
            .output()
            .map_err(|_| NO_CREDENTIAL.to_owned())?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            if stderr.contains("rate limit") || stdout.contains("rate limit") {
                return Err(RATE_LIMITED.into());
            }
            if stderr.contains("gh auth login") || stderr.contains("401") {
                return Err(NOT_AUTHENTICATED.into());
            }
            let message = serde_json::from_slice::<Value>(&out.stdout)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_owned))
                .unwrap_or_else(|| stderr.trim().to_owned());
            return Err(message);
        }
        if out.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
    }
}

fn parse_pr(v: &Value) -> Option<PullRequest> {
    let state = if !v["merged_at"].is_null() && v["merged_at"].is_string() {
        PrState::Merged
    } else if v["state"].as_str() == Some("closed") {
        PrState::Closed
    } else {
        PrState::Open
    };
    Some(PullRequest {
        number: v["number"].as_u64()?,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["html_url"].as_str().unwrap_or_default().to_owned(),
        base_ref: v["base"]["ref"].as_str().unwrap_or_default().to_owned(),
        head_ref: v["head"]["ref"].as_str().unwrap_or_default().to_owned(),
        state,
        is_draft: v["draft"].as_bool().unwrap_or(false),
        head_sha: v["head"]["sha"].as_str().unwrap_or_default().to_owned(),
        closed_at: v["merged_at"]
            .as_str()
            .or_else(|| v["closed_at"].as_str())
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp_millis()),
    })
}

impl Gh {
    /// The pull requests from `owner:branch` into `repo` (`owner/name`), newest first; `open` only
    /// or every state.
    pub fn pull_requests(
        &self,
        host: &str,
        repo: &str,
        head: &str,
        open_only: bool,
    ) -> Result<Vec<PullRequest>, String> {
        let path = format!("repos/{repo}/pulls");
        let head = format!("head={head}");
        let state = format!("state={}", if open_only { "open" } else { "all" });
        let v = self.api(
            host,
            &[
                "-X",
                "GET",
                &path,
                "-f",
                &head,
                "-f",
                &state,
                "-f",
                "per_page=10",
            ],
        )?;
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(parse_pr).collect())
            .unwrap_or_default())
    }

    /// The repository's default branch.
    pub fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        let path = format!("repos/{repo}");
        let v = self.api(host, &[&path])?;
        Ok(v["default_branch"].as_str().map(str::to_owned))
    }

    /// Opens a pull request (T3's `createChangeRequest`: `maintainer_can_modify`, the body read
    /// from a file).
    pub fn create_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        let file = std::env::temp_dir().join(format!(
            "ochre-pr-body-{}-{}.md",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::write(&file, body)
            .map_err(|_| "Failed to write pull request body temp file.".to_owned())?;
        let path = format!("repos/{repo}/pulls");
        let (base, head, title, body_arg) = (
            format!("base={base}"),
            format!("head={head}"),
            format!("title={title}"),
            format!("body=@{}", file.display()),
        );
        let result = self.api(
            host,
            &[
                "-X",
                "POST",
                &path,
                "-f",
                &base,
                "-f",
                &head,
                "-f",
                &title,
                "-F",
                &body_arg,
                "-F",
                "maintainer_can_modify=true",
            ],
        );
        let _ = std::fs::remove_file(&file);
        parse_pr(&result?).ok_or_else(|| "GitHub returned no pull request.".to_owned())
    }

    /// The signed-in account's login.
    pub fn login(&self, host: &str) -> Result<String, String> {
        let v = self.api(host, &["user"])?;
        v["login"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| NOT_AUTHENTICATED.to_owned())
    }
}

/// One check on a pull request's head (T3's `PullRequestCheck.status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckStatus {
    Success,
    Failure,
    Cancelled,
    Pending,
    ActionRequired,
    Skipped,
    Neutral,
}

/// What T3's pull request hover card shows beyond the row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrDetail {
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub conflicting: bool,
    /// Each file's counts, for the breakdown by kind.
    pub files: Vec<(String, u64, u64)>,
    pub checks: Vec<CheckStatus>,
}

fn check_run_status(v: &Value) -> CheckStatus {
    if v["status"].as_str() != Some("completed") {
        return CheckStatus::Pending;
    }
    match v["conclusion"].as_str() {
        Some("success") => CheckStatus::Success,
        Some("failure" | "timed_out" | "startup_failure") => CheckStatus::Failure,
        Some("cancelled") => CheckStatus::Cancelled,
        Some("action_required") => CheckStatus::ActionRequired,
        Some("skipped") => CheckStatus::Skipped,
        _ => CheckStatus::Neutral,
    }
}

impl Gh {
    /// The pull request's counts, files, conflict state and checks (T3's pull request detail
    /// and change breakdown).
    pub fn pr_detail(&self, host: &str, repo: &str, number: u64) -> Result<PrDetail, String> {
        let pr = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        let mut detail = PrDetail {
            additions: pr["additions"].as_u64().unwrap_or(0),
            deletions: pr["deletions"].as_u64().unwrap_or(0),
            changed_files: pr["changed_files"].as_u64().unwrap_or(0),
            conflicting: pr["mergeable_state"].as_str() == Some("dirty"),
            ..Default::default()
        };
        for page in 1..=30 {
            let path = format!("repos/{repo}/pulls/{number}/files?per_page=100&page={page}");
            let files = self.api(host, &[&path])?;
            let Some(list) = files.as_array() else { break };
            for f in list {
                detail.files.push((
                    f["filename"].as_str().unwrap_or_default().to_owned(),
                    f["additions"].as_u64().unwrap_or(0),
                    f["deletions"].as_u64().unwrap_or(0),
                ));
            }
            if list.len() < 100 {
                break;
            }
        }
        if let Some(sha) = pr["head"]["sha"].as_str() {
            let runs = self.api(
                host,
                &[&format!(
                    "repos/{repo}/commits/{sha}/check-runs?per_page=100"
                )],
            );
            if let Ok(runs) = runs {
                detail.checks.extend(
                    runs["check_runs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(check_run_status),
                );
            }
            if let Ok(status) = self.api(host, &[&format!("repos/{repo}/commits/{sha}/status")]) {
                detail
                    .checks
                    .extend(
                        status["statuses"].as_array().into_iter().flatten().map(
                            |s| match s["state"].as_str() {
                                Some("success") => CheckStatus::Success,
                                Some("failure" | "error") => CheckStatus::Failure,
                                _ => CheckStatus::Pending,
                            },
                        ),
                    );
            }
        }
        Ok(detail)
    }
}

/// A repository T3's publish flow created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRepository {
    pub name_with_owner: String,
    pub url: String,
    pub ssh_url: String,
    pub clone_url: String,
}

impl Gh {
    /// Creates `owner/name` (T3's `createRepository`): under the account when `owner` is the
    /// signed-in user, else under that organization.
    pub fn create_repository(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        private: bool,
    ) -> Result<NewRepository, String> {
        let me = self.login(host)?;
        let path = if owner.eq_ignore_ascii_case(&me) {
            "user/repos".to_owned()
        } else {
            format!("orgs/{owner}/repos")
        };
        let name_arg = format!("name={name}");
        let private_arg = format!("private={private}");
        let v = self.api(host, &["-X", "POST", &path, "-f", &name_arg, "-F", &private_arg]).map_err(|e| {
        if e.contains("Not Found") && path.starts_with("orgs/") {
            format!("No organization named {owner} that this account can create repositories in.")
        } else {
            e
        }
    })?;
        Ok(NewRepository {
            name_with_owner: v["full_name"].as_str().unwrap_or_default().to_owned(),
            url: v["html_url"].as_str().unwrap_or_default().to_owned(),
            ssh_url: v["ssh_url"].as_str().unwrap_or_default().to_owned(),
            clone_url: v["clone_url"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pull_requests_parse_their_state() {
        let v = serde_json::json!({
            "number": 7, "title": "Add x", "html_url": "https://github.com/o/r/pull/7",
            "base": {"ref": "main"}, "head": {"ref": "feature/x"},
            "state": "closed", "merged_at": "2026-01-01T00:00:00Z", "draft": false
        });
        let pr = super::parse_pr(&v).expect("pr");
        assert_eq!(pr.state, super::PrState::Merged);
        assert_eq!(pr.head_ref, "feature/x");
    }
}
