//! Azure DevOps through `az repos pr` and `az devops invoke` (T3's `source-control-azure-devops`).
//! Reduced capabilities as T3's: a diff, merge, squash and rebase, close and reopen, draft, auto-complete
//! and reviewer requests; no comments, review, labels or reactions through `az`, and no
//! permissions answer (everything is offered, and Azure refuses what the account may not do).
//! Scope (organization and project) comes from the checkout (`--detect true`).

mod cli;
mod json;

pub(crate) use json::change_request;

pub use cli::{Az, TextArg, install_of};

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::github::{PullRequest, WatchCheck};
use crate::github_page::{CommitRow, MergeMethods};
use crate::github_pr::MergeRequest;
use crate::pr_page::ListState;

use super::generic::{Cr, Host, ListQuery};
use super::{Capabilities, ForgeError, ForgeKind};

const POLICY_PAGE: usize = 100;
const MAX_POLICIES: usize = 500;

#[derive(Clone, Debug)]
pub struct AzureHost {
    pub az: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl AzureHost {
    pub fn new(az: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self { az, cwd }
    }

    fn az(&self) -> Az {
        Az {
            binary: self.az.clone(),
            cwd: self.cwd.clone(),
        }
    }

    fn json(&self, args: &[&str]) -> Result<Value, ForgeError> {
        let mut full: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        full.extend(["--only-show-errors", "--output", "json"].map(str::to_owned));
        let text = self.az().run(&full)?;
        let text = text.trim();
        if text.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(text)
            .map_err(|_| ForgeError::failed("Azure DevOps returned an invalid response."))
    }

    fn pr(&self, number: u64) -> Result<Value, ForgeError> {
        let v = self.json(&[
            "repos",
            "pr",
            "show",
            "--detect",
            "true",
            "--id",
            &number.to_string(),
        ])?;
        if v["pullRequestId"].as_u64().is_none() {
            return Err(ForgeError::new(
                super::ForgeErrorReason::NotFound,
                "Azure DevOps pull request was not found.",
            ));
        }
        Ok(v)
    }

    /// `az repos pr update --id N <options>`; each option value is passed so that no shell or
    /// batch launcher sees a title or description.
    fn update(
        &self,
        number: u64,
        options: &[&str],
        text: &[(&str, &str)],
    ) -> Result<Value, ForgeError> {
        let args: Vec<TextArg> = text
            .iter()
            .map(|(o, v)| TextArg::new(o, v))
            .collect::<Result<_, _>>()
            .map_err(|e| ForgeError::failed(e.to_string()))?;
        let mut full: Vec<String> = ["repos", "pr", "update", "--detect", "true", "--id"]
            .map(str::to_owned)
            .into();
        full.push(number.to_string());
        full.extend(options.iter().map(|o| (*o).to_owned()));
        full.extend(args.iter().map(|a| a.arg.clone()));
        full.extend(["--only-show-errors", "--output", "json"].map(str::to_owned));
        let out = self.az().run(&full)?;
        Ok(serde_json::from_str(out.trim()).unwrap_or(Value::Null))
    }

    fn repository_name(repo: &str) -> &str {
        repo.rsplit('/').next().unwrap_or(repo)
    }

    /// The remote of this checkout that is `repo` on `host`, as it was normalized.
    fn remote_of(&self, host: &str, repo: &str) -> Option<String> {
        let mut c = Command::new("git");
        c.current_dir(&self.cwd)
            .arg("remote")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
        let out = c.output().ok()?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .find(|remote| {
                ochre_git::vcs::github_repo(&self.cwd, remote)
                    .ok()
                    .flatten()
                    .is_some_and(|(h, r)| {
                        let (h, r) = super::detect::normalize(ForgeKind::Azure, h, r);
                        h.eq_ignore_ascii_case(host) && r.eq_ignore_ascii_case(repo)
                    })
            })
            .map(str::to_owned)
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    c.current_dir(cwd).args(args).stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

impl Host for AzureHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Azure
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn binary(&self) -> Option<&Path> {
        self.az.as_deref()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::azure()
    }

    fn check_auth(&self, _host: &str) -> Result<(), String> {
        // `az account show` fails for a PAT login, which the extension still accepts.
        if self.json(&["account", "show"]).is_ok() {
            return Ok(());
        }
        self.json(&[
            "repos", "pr", "list", "--detect", "true", "--status", "all", "--top", "1",
        ])
        .map(|_| ())
        .map_err(Into::into)
    }

    fn viewer(&self, _host: &str) -> Result<String, String> {
        if let Ok(v) = self.json(&["account", "show", "--query", "user"])
            && let Some(name) = v["name"].as_str().filter(|n| !n.is_empty())
        {
            return Ok(name.to_owned());
        }
        // `az account show` cannot identify PAT logins; the extension resolves `--creator me`.
        let v = self.json(&[
            "repos",
            "pr",
            "list",
            "--detect",
            "true",
            "--creator",
            "me",
            "--status",
            "all",
            "--top",
            "1",
        ])?;
        v[0]["createdBy"]["uniqueName"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Azure DevOps did not name the signed-in account.".to_owned())
    }

    fn default_branch(&self, _host: &str, repo: &str) -> Result<Option<String>, String> {
        let v = self.json(&[
            "repos",
            "show",
            "--detect",
            "true",
            "--repository",
            Self::repository_name(repo),
        ])?;
        Ok(v["defaultBranch"].as_str().map(json::branch))
    }

    fn list(&self, _host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        let limit = q.limit.clamp(1, 100) as usize;
        let skip = (q.page.max(1) as usize - 1) * limit;
        let (skip_s, top) = (skip.to_string(), (limit + 1).to_string());
        let name = Self::repository_name(repo).to_owned();
        let mut args: Vec<&str> = vec![
            "repos",
            "pr",
            "list",
            "--detect",
            "true",
            "--repository",
            &name,
            "--status",
            match q.state {
                ListState::Open => "active",
                ListState::Merged => "completed",
                ListState::Closed => "abandoned",
                ListState::All => "all",
            },
            "--include-links",
        ];
        if let Some(a) = q.author {
            args.extend(["--creator", a]);
        }
        if let Some(r) = q.reviewer {
            args.extend(["--reviewer", r]);
        }
        if let Some(b) = q.head_branch {
            args.extend(["--source-branch", b]);
        }
        if skip > 0 {
            args.extend(["--skip", &skip_s]);
        }
        args.extend(["--top", &top]);
        let v = self.json(&args)?;
        let rows = v.as_array().cloned().unwrap_or_default();
        let more = rows.len() > limit;
        let mut crs: Vec<Cr> = rows
            .iter()
            .take(limit)
            .filter_map(json::change_request)
            .collect();
        // `az repos pr list` has no text filter.
        if let Some(t) = q.text.map(str::to_ascii_lowercase) {
            crs.retain(|c| c.title.to_ascii_lowercase().contains(&t));
        }
        Ok((crs, more))
    }

    fn get(&self, _host: &str, _repo: &str, number: u64) -> Result<Cr, String> {
        let v = self.pr(number)?;
        json::change_request(&v)
            .ok_or_else(|| "Azure DevOps returned an incomplete pull request.".to_owned())
    }

    fn checks(&self, _host: &str, _repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        let policies = self.policies(cr.number, cr.is_draft)?;
        Ok((policies.checks, policies.incomplete))
    }

    fn checks_and_merge_methods(
        &self,
        _host: &str,
        _repo: &str,
        cr: &Cr,
    ) -> (Result<(Vec<WatchCheck>, bool), String>, MergeMethods) {
        // Unread policies hide nothing: Azure still refuses a merge type its policy forbids.
        let policies = self.policies(cr.number, cr.is_draft);
        let forbids = |strategy: &str| {
            policies
                .as_ref()
                .is_ok_and(|p| p.forbidden.contains(&strategy))
        };
        let methods = MergeMethods {
            merge: !forbids("noFastForward"),
            squash: !forbids("squash"),
            // Rebase stands for both of Azure's, with and without a merge commit.
            rebase: !(forbids("rebase") && forbids("rebaseMerge")),
            auto_merge: true,
            delete_branch_on_merge: false,
        };
        (
            policies
                .map(|p| (p.checks, p.incomplete))
                .map_err(Into::into),
            methods,
        )
    }

    fn commits(&self, _host: &str, _repo: &str, _number: u64) -> Result<Vec<CommitRow>, String> {
        Ok(vec![])
    }

    /// The patch is built by git from the two branches (T3 assembles it from file revisions
    /// over the REST API; Ochre already has the repository).
    fn diff(&self, host: &str, repo: &str, number: u64) -> Result<String, String> {
        let cr = Host::get(self, host, repo, number)?;
        let remote = self.remote_of(host, repo).ok_or(
            "This checkout has no remote for the pull request's repository, so Ochre cannot build its diff.",
        )?;
        let (head, base) = (
            format!("refs/ochre/azure/{number}/head"),
            format!("refs/ochre/azure/{number}/base"),
        );
        let specs = [
            format!("+refs/heads/{}:{head}", cr.head_branch),
            format!("+refs/heads/{}:{base}", cr.base_branch),
        ];
        git(
            &self.cwd,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--",
                &remote,
                &specs[0],
                &specs[1],
            ],
        )
        .map_err(|e| format!("Could not fetch the pull request's branches: {e}"))?;
        let patch = git(
            &self.cwd,
            &["diff", "--no-color", &format!("{base}...{head}")],
        );
        for r in [&head, &base] {
            let _ = git(&self.cwd, &["update-ref", "-d", r]);
        }
        patch
    }

    fn edit_pull_request(
        &self,
        _host: &str,
        _repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        for (option, value) in [("--title", title), ("--description", body)] {
            if let Some(v) = value {
                self.update(number, &[], &[(option, v)])?;
            }
        }
        Ok(())
    }

    fn request_reviewers(
        &self,
        _host: &str,
        _repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        self.reviewers("add", number, names)
    }

    fn remove_reviewers(
        &self,
        _host: &str,
        _repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        self.reviewers("remove", number, logins)
    }

    fn set_ready(&self, _host: &str, _repo: &str, number: u64, ready: bool) -> Result<(), String> {
        self.update(
            number,
            &["--draft", if ready { "false" } else { "true" }],
            &[],
        )?;
        Ok(())
    }

    fn set_open(&self, _host: &str, _repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.update(
            number,
            &["--status", if open { "active" } else { "abandoned" }],
            &[],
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
        if !matches!(req.method.as_str(), "merge" | "squash" | "rebase" | "") {
            return Err("Azure DevOps cannot fast-forward a pull request.".into());
        }
        if !req.expected_head_sha.is_empty() {
            let head = Host::get(self, host, repo, number)?
                .head_sha
                .unwrap_or_default();
            if !crate::github_pr::is_head_sha(&head, &req.expected_head_sha) {
                return Err(format!(
                    "The head is now {head}, not {}. Review the new commits first.",
                    req.expected_head_sha
                ));
            }
        }
        if req.method == "rebase" {
            self.rebase(number, req.auto)?;
            if req.auto {
                // Without `--squash` it leaves the strategy just set alone.
                self.update(number, &["--auto-complete", "true"], &[])?;
            }
            return Ok(());
        }
        let squash = if req.method == "squash" {
            "true"
        } else {
            "false"
        };
        if req.auto {
            self.update(
                number,
                &["--auto-complete", "true", "--squash", squash],
                &[],
            )?;
        } else {
            self.update(number, &["--status", "completed", "--squash", squash], &[])?;
        }
        Ok(())
    }

    fn disable_auto_merge(&self, _host: &str, _repo: &str, number: u64) -> Result<(), String> {
        self.update(number, &["--auto-complete", "false"], &[])?;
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
        let (title_arg, body_arg) = (
            TextArg::new("--title", title).map_err(|e| e.to_string())?,
            TextArg::new("--description", body).map_err(|e| e.to_string())?,
        );
        let mut args: Vec<String> = [
            "repos",
            "pr",
            "create",
            "--detect",
            "true",
            "--repository",
            Self::repository_name(repo),
            "--source-branch",
            head,
            "--target-branch",
            base,
        ]
        .map(str::to_owned)
        .into();
        args.extend([title_arg.arg.clone(), body_arg.arg.clone()]);
        if draft {
            args.extend(["--draft".to_owned(), "true".to_owned()]);
        }
        args.extend(["--only-show-errors", "--output", "json"].map(str::to_owned));
        let out = self.az().run(&args)?;
        let v: Value = serde_json::from_str(out.trim())
            .map_err(|_| "Azure DevOps returned an invalid response.".to_owned())?;
        json::change_request(&v)
            .map(|c| c.summary())
            .ok_or_else(|| "Azure DevOps returned no pull request.".to_owned())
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

/// What the target branch's policies say about a pull request.
#[derive(Default)]
struct Policies {
    checks: Vec<WatchCheck>,
    /// There were more than this reads.
    incomplete: bool,
    forbidden: Vec<&'static str>,
}

impl AzureHost {
    fn policies(&self, number: u64, is_draft: bool) -> Result<Policies, ForgeError> {
        let mut found = Policies::default();
        let mut skip = 0;
        while skip < MAX_POLICIES {
            let page = self.json(&[
                "repos",
                "pr",
                "policy",
                "list",
                "--detect",
                "true",
                "--id",
                &number.to_string(),
                "--top",
                &POLICY_PAGE.to_string(),
                "--skip",
                &skip.to_string(),
            ])?;
            let rows = page.as_array().cloned().unwrap_or_default();
            found
                .checks
                .extend(rows.iter().filter_map(|p| json::policy_check(p, is_draft)));
            found
                .forbidden
                .extend(rows.iter().flat_map(json::forbidden_strategies));
            if rows.len() < POLICY_PAGE {
                found.checks.sort_by_key(|c| {
                    !matches!(
                        c.status,
                        crate::github::CheckStatus::Failure | crate::github::CheckStatus::Cancelled
                    )
                });
                return Ok(found);
            }
            skip += POLICY_PAGE;
        }
        found.incomplete = true;
        Ok(found)
    }

    /// `az repos pr update` can only say squash or not, and drops a strategy already set when it
    /// completes, so a rebase goes to the REST API (T3's `rebasePullRequest`). `auto` only sets
    /// the strategy.
    fn rebase(&self, number: u64, auto: bool) -> Result<(), ForgeError> {
        let pr = self.pr(number)?;
        let name = |v: &Value| {
            v.as_str()
                .filter(|n| !n.trim().is_empty())
                .map(str::to_owned)
        };
        let (Some(project), Some(repository)) = (
            name(&pr["repository"]["project"]["name"]),
            name(&pr["repository"]["name"]),
        ) else {
            return Err(ForgeError::failed(
                "Azure DevOps returned an incomplete pull request.",
            ));
        };
        // Unread policies leave the plain rebase, which Azure refuses where it is forbidden.
        let forbidden = self
            .policies(number, false)
            .map(|p| p.forbidden)
            .unwrap_or_default();
        let strategy = if forbidden.contains(&"rebase") && !forbidden.contains(&"rebaseMerge") {
            "rebaseMerge"
        } else {
            "rebase"
        };
        // Azure replaces the options as a whole, so the ones already set go along.
        let mut options = pr["completionOptions"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        options.retain(|_, v| !v.is_null());
        options.insert("mergeStrategy".into(), strategy.into());
        let mut body = serde_json::json!({ "completionOptions": options });
        if !auto {
            body["status"] = "completed".into();
            if let Some(head) = name(&pr["lastMergeSourceCommit"]["commitId"]) {
                body["lastMergeSourceCommit"] = serde_json::json!({ "commitId": head });
            }
        }
        let file =
            std::env::temp_dir().join(format!("ochre-az-merge-{}.json", uuid::Uuid::now_v7()));
        std::fs::write(&file, body.to_string())
            .map_err(|_| ForgeError::failed("Could not write the Azure DevOps request body."))?;
        // For `pullRequests`, invoke always picks the project's route, which is read-only. It puts
        // route values in the URL as they are, so the repository's route reaches the rest.
        let sent = self.json(&[
            "devops",
            "invoke",
            "--detect",
            "true",
            "--area",
            "git",
            "--resource",
            "repositories",
            "--api-version",
            "7.1",
            "--route-parameters",
            &format!("project={project}"),
            &format!("repositoryId={repository}/pullRequests/{number}"),
            "--http-method",
            "PATCH",
            "--in-file",
            &file.display().to_string(),
        ]);
        let _ = std::fs::remove_file(&file);
        sent.map(|_| ())
    }

    fn reviewers(&self, op: &str, number: u64, names: &[String]) -> Result<(), String> {
        if names
            .iter()
            .any(|n| n.trim().is_empty() || n.starts_with('-'))
        {
            return Err(
                "Azure DevOps reviewers are named by account, and a name cannot start with a dash."
                    .into(),
            );
        }
        let mut args: Vec<String> = ["repos", "pr", "reviewer", op, "--detect", "true", "--id"]
            .map(str::to_owned)
            .into();
        args.push(number.to_string());
        // Repeating `--reviewers` replaces the earlier list.
        args.push("--reviewers".to_owned());
        args.extend(names.iter().cloned());
        args.extend(["--only-show-errors", "--output", "json"].map(str::to_owned));
        self.az().run(&args)?;
        Ok(())
    }
}
