//! GitHub through the GitHub CLI. T3 calls GitHub's REST API with `gh`'s token
//! (`packages/source-control-github/src/server/GitHubSourceControlProvider.ts`); Ochre makes the
//! same calls with `gh api`, so `gh` handles sign-in. `OCHRE_GH_BIN` points at another `gh`.

pub use ochre_wire::github::{
    CheckStatus, NO_CREDENTIAL, NOT_AUTHENTICATED, NewRepository, PrDetail, PrState, PullRequest,
    RATE_LIMITED, Remark, WatchCheck,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::Value;

/// The GitHub CLI to run (`None`: not installed), and the checkout it runs in.
#[derive(Clone, Debug)]
pub struct Gh {
    pub binary: Option<PathBuf>,
    pub cwd: PathBuf,
}

static HOST_TOKENS: std::sync::RwLock<BTreeMap<String, String>> =
    std::sync::RwLock::new(BTreeMap::new());

/// Gives `gh` a token to use on `host` (T3's saved source control token), or takes it back.
pub fn set_host_token(host: &str, token: Option<String>) {
    let mut tokens = HOST_TOKENS.write().unwrap_or_else(|e| e.into_inner());
    match token {
        Some(token) => tokens.insert(host.to_lowercase(), token),
        None => tokens.remove(&host.to_lowercase()),
    };
}

/// What GitHub says went wrong. A 422's own message only names the status; the reasons are in
/// `errors`, as texts or as a field and a code.
fn refusal(answer: &Value) -> Option<String> {
    let reasons: Vec<String> = answer["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let text = e.as_str().or_else(|| e["message"].as_str());
            text.map(str::to_owned).or_else(|| {
                let (field, code) = (e["field"].as_str()?, e["code"].as_str()?);
                Some(format!("{field}: {}", code.replace('_', " ")))
            })
        })
        .collect();
    let message = answer["message"].as_str();
    match message {
        Some("Validation Failed" | "Unprocessable Entity") | None if !reasons.is_empty() => {
            Some(reasons.join("; "))
        }
        _ => message.map(str::to_owned),
    }
}

const ALLOW_ESCAPES: &str = "--allow-escape-sequences";

impl Gh {
    fn command(&self, host: &str, args: &[&str]) -> Result<Command, String> {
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
        if let Some(token) = HOST_TOKENS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host.to_lowercase())
        {
            c.env(
                if host.eq_ignore_ascii_case("github.com") {
                    "GH_TOKEN"
                } else {
                    "GH_ENTERPRISE_TOKEN"
                },
                token,
            );
        }
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        Ok(c)
    }

    /// Whether `gh` is signed in to `host` (T3's auth check).
    pub fn check_auth(&self, host: &str) -> Result<(), String> {
        let out = self
            .command(host, &["auth", "status", "--hostname", host])?
            .output()
            .map_err(|_| NO_CREDENTIAL.to_owned())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(NOT_AUTHENTICATED.to_owned())
        }
    }

    /// `gh api` on `host`, answering the raw output; `stdin` is the request body for
    /// `--input -`.
    pub(crate) fn run_api(
        &self,
        host: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let mut all = vec!["api", "--hostname", host];
        all.extend_from_slice(args);
        let mut command = self.command(host, &all)?;
        if stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().map_err(|_| NO_CREDENTIAL.to_owned())?;
        if let (Some(body), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let _ = std::io::Write::write_all(&mut pipe, body);
        }
        let out = child
            .wait_with_output()
            .map_err(|_| NO_CREDENTIAL.to_owned())?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            // Newer versions of `gh` keep back text with color codes, as most job logs have;
            // older ones do not know the flag.
            if stderr.contains(ALLOW_ESCAPES) && !args.contains(&ALLOW_ESCAPES) {
                return self.run_api(host, &[args, &[ALLOW_ESCAPES]].concat(), stdin);
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            if stderr.contains("rate limit") || stdout.contains("rate limit") {
                return Err(RATE_LIMITED.into());
            }
            if stderr.contains("gh auth login") || stderr.contains("401") {
                return Err(NOT_AUTHENTICATED.into());
            }
            let message = serde_json::from_slice::<Value>(&out.stdout)
                .ok()
                .and_then(|v| refusal(&v))
                .unwrap_or_else(|| stderr.trim().trim_start_matches("gh: ").to_owned());
            return Err(message);
        }
        Ok(out.stdout)
    }

    /// One REST call with form fields, for workflows' issue and pull request steps.
    pub fn request(
        &self,
        host: &str,
        method: &str,
        path: &str,
        fields: &[(&str, String)],
    ) -> Result<Value, String> {
        let mut args: Vec<String> = vec!["-X".into(), method.into(), path.into()];
        for (k, v) in fields {
            args.push(if v == "true" || v == "false" {
                "-F".into()
            } else {
                "-f".into()
            });
            args.push(format!("{k}={v}"));
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.api(host, &refs)
    }

    /// `gh api` on `host`, answering JSON.
    pub(crate) fn api(&self, host: &str, args: &[&str]) -> Result<Value, String> {
        let out = self.run_api(host, args, None)?;
        if out.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out).map_err(|e| e.to_string())
    }

    /// A list page, and whether the host names a next one.
    pub(crate) fn api_page(&self, host: &str, path: &str) -> Result<(Value, bool), String> {
        let out = self.run_api(host, &["--include", path], None)?;
        let text = String::from_utf8_lossy(&out);
        let (head, body) = text
            .split_once("\r\n\r\n")
            .or_else(|| text.split_once("\n\n"))
            .ok_or("GitHub sent no answer.")?;
        let more = head.lines().any(|l| {
            l.split_once(':')
                .is_some_and(|(k, v)| k.eq_ignore_ascii_case("link") && v.contains("rel=\"next\""))
        });
        Ok((serde_json::from_str(body).map_err(|e| e.to_string())?, more))
    }

    /// `gh api` on `host`, answering text (a diff, a log).
    pub(crate) fn api_text(&self, host: &str, args: &[&str]) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.run_api(host, args, None)?).into_owned())
    }

    /// A REST write with a JSON body.
    pub(crate) fn api_json(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: &Value,
    ) -> Result<Value, String> {
        let out = self.run_api(
            host,
            &["-X", method, path, "--input", "-"],
            Some(body.to_string().as_bytes()),
        )?;
        if out.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out).map_err(|e| e.to_string())
    }

    /// A GraphQL document with its variables; answers `data`, or the first error's message.
    pub(crate) fn graphql(
        &self,
        host: &str,
        query: &str,
        variables: Value,
    ) -> Result<Value, String> {
        let body = serde_json::json!({ "query": query, "variables": variables });
        let out = self.run_api(
            host,
            &["graphql", "-X", "POST", "--input", "-"],
            Some(body.to_string().as_bytes()),
        )?;
        let v: Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
        if let Some(message) = v["errors"][0]["message"].as_str() {
            return Err(message.to_owned());
        }
        Ok(v["data"].clone())
    }
}

pub(crate) fn parse_pr(v: &Value) -> Option<PullRequest> {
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

pub(crate) fn check_run_status(v: &Value) -> CheckStatus {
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

/// One check per workflow and name, the newest (an unfinished one outranks finished ones, as a
/// re-run does); names two workflows share read `workflow / name` (T3's `dedupeChecks`).
fn dedupe_checks(entries: Vec<(String, WatchCheck, String)>) -> Vec<WatchCheck> {
    let mut kept: Vec<(String, WatchCheck, String)> = vec![];
    for (workflow, check, at) in entries {
        match kept
            .iter_mut()
            .find(|(w, c, _)| *w == workflow && c.name == check.name && !check.name.is_empty())
        {
            Some(slot) => {
                if at >= slot.2 {
                    *slot = (workflow, check, at);
                }
            }
            None => kept.push((workflow, check, at)),
        }
    }
    let shared = |name: &str| kept.iter().filter(|(_, c, _)| c.name == name).count() > 1;
    let mut out: Vec<WatchCheck> = kept
        .iter()
        .map(|(w, c, _)| {
            let mut c = c.clone();
            if !w.is_empty() && shared(&c.name) {
                c.name = format!("{w} / {}", c.name);
            }
            c
        })
        .collect();
    out.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mergeability {
    Clean,
    Conflicting,
    /// GitHub is still computing after a push.
    Unknown,
}

/// What a pull request watch reads each sweep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchRead {
    pub state: PrState,
    pub title: String,
    pub base_branch: String,
    pub head_sha: Option<String>,
    pub checks: Vec<WatchCheck>,
    pub mergeability: Mergeability,
    pub rebase_required: Option<bool>,
    pub author: Option<String>,
    pub merged_by: Option<String>,
    pub merge_commit_sha: Option<String>,
}

pub(crate) fn millis(v: &Value) -> Option<i64> {
    v.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
}

impl Gh {
    /// One pull request by number.
    pub fn pull_request(&self, host: &str, repo: &str, number: u64) -> Result<PullRequest, String> {
        let v = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        parse_pr(&v).ok_or_else(|| "GitHub returned no pull request.".to_owned())
    }

    /// The pull request's state, head, checks (required ones marked) and mergeability.
    pub fn watch_read(&self, host: &str, repo: &str, number: u64) -> Result<WatchRead, String> {
        let pr = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        let parsed = parse_pr(&pr).ok_or_else(|| "GitHub returned no pull request.".to_owned())?;
        let head_sha = pr["head"]["sha"].as_str().map(str::to_owned);
        let mergeable_state = pr["mergeable_state"].as_str().unwrap_or("unknown");
        let mut read = WatchRead {
            state: parsed.state,
            title: parsed.title,
            base_branch: parsed.base_ref.clone(),
            head_sha: head_sha.clone(),
            checks: vec![],
            mergeability: match mergeable_state {
                "dirty" => Mergeability::Conflicting,
                "unknown" => Mergeability::Unknown,
                _ if pr["mergeable"].is_null() => Mergeability::Unknown,
                _ => Mergeability::Clean,
            },
            rebase_required: (mergeable_state != "unknown").then_some(mergeable_state == "behind"),
            author: pr["user"]["login"].as_str().map(str::to_owned),
            merged_by: pr["merged_by"]["login"].as_str().map(str::to_owned),
            merge_commit_sha: pr["merge_commit_sha"].as_str().map(str::to_owned),
        };
        let Some(sha) = head_sha else {
            return Ok(read);
        };
        read.checks = self.checks_of(host, repo, &sha, &parsed.base_ref)?;
        Ok(read)
    }

    /// The checks on a commit: check runs and commit statuses, required ones marked.
    pub(crate) fn checks_of(
        &self,
        host: &str,
        repo: &str,
        sha: &str,
        base_ref: &str,
    ) -> Result<Vec<WatchCheck>, String> {
        let required = self.required_checks(host, repo, base_ref);
        // Workflow names tell two jobs of one name apart (T3 keys a check by workflow and name).
        let workflows = self.workflow_names(host, repo, sha);
        let mut entries: Vec<(String, WatchCheck, String)> = vec![];
        for page in 1..=3 {
            let runs = self.api(
                host,
                &[&format!(
                    "repos/{repo}/commits/{sha}/check-runs?filter=all&per_page=100&page={page}"
                )],
            )?;
            let list = runs["check_runs"].as_array().cloned().unwrap_or_default();
            for r in &list {
                let name = r["name"].as_str().unwrap_or_default().to_owned();
                let status = check_run_status(r);
                let at = if status == CheckStatus::Pending {
                    "9999-12-31T23:59:59Z".to_owned()
                } else {
                    r["completed_at"]
                        .as_str()
                        .or_else(|| r["started_at"].as_str())
                        .unwrap_or_default()
                        .to_owned()
                };
                let workflow = r["check_suite"]["id"]
                    .as_u64()
                    .and_then(|id| workflows.get(&id).cloned())
                    .unwrap_or_default();
                entries.push((
                    workflow,
                    WatchCheck {
                        required: required.contains(&name),
                        status,
                        url: r["html_url"]
                            .as_str()
                            .or_else(|| r["details_url"].as_str())
                            .map(str::to_owned),
                        description: None,
                        name,
                    },
                    at,
                ));
            }
            if list.len() < 100 {
                break;
            }
        }
        let mut checks = dedupe_checks(entries);
        let status = self.api(host, &[&format!("repos/{repo}/commits/{sha}/status")])?;
        for s in status["statuses"].as_array().into_iter().flatten() {
            let name = s["context"].as_str().unwrap_or_default().to_owned();
            checks.push(WatchCheck {
                required: required.contains(&name),
                status: match s["state"].as_str() {
                    Some("success") => CheckStatus::Success,
                    Some("failure" | "error") => CheckStatus::Failure,
                    _ => CheckStatus::Pending,
                },
                url: s["target_url"]
                    .as_str()
                    .filter(|u| !u.is_empty())
                    .map(str::to_owned),
                description: s["description"]
                    .as_str()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned),
                name,
            });
        }
        Ok(checks)
    }

    /// The workflow each check suite of the commit belongs to, by suite id; empty when the
    /// account cannot list runs.
    fn workflow_names(
        &self,
        host: &str,
        repo: &str,
        sha: &str,
    ) -> std::collections::HashMap<u64, String> {
        let Ok(v) = self.api(
            host,
            &[&format!(
                "repos/{repo}/actions/runs?head_sha={sha}&per_page=100"
            )],
        ) else {
            return Default::default();
        };
        v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                Some((
                    r["check_suite_id"].as_u64()?,
                    r["name"].as_str()?.to_owned(),
                ))
            })
            .collect()
    }

    /// The status checks branch protection or rulesets require on `branch`; none when the
    /// account cannot read them.
    fn required_checks(&self, host: &str, repo: &str, branch: &str) -> Vec<String> {
        let mut names = vec![];
        if let Ok(v) = self.api(
            host,
            &[&format!(
                "repos/{repo}/branches/{branch}/protection/required_status_checks"
            )],
        ) {
            names.extend(
                v["contexts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c.as_str().map(str::to_owned)),
            );
            names.extend(
                v["checks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["context"].as_str().map(str::to_owned)),
            );
        }
        if let Ok(v) = self.api(host, &[&format!("repos/{repo}/rules/branches/{branch}")]) {
            for rule in v.as_array().into_iter().flatten() {
                if rule["type"] == "required_status_checks" {
                    names.extend(
                        rule["parameters"]["required_status_checks"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|c| c["context"].as_str().map(str::to_owned)),
                    );
                }
            }
        }
        names
    }

    /// Comments, review comments and reviews active at or after `since` (ms).
    pub fn remarks(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<Vec<Remark>, String> {
        self.remarks_capped(host, repo, number, since)
            .map(|(r, _)| r)
    }

    /// `remarks`, and whether a list still had pages when the reader stopped at its cap (T3's
    /// `commentsTruncated`).
    pub fn remarks_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<(Vec<Remark>, bool), String> {
        let mut capped = false;
        let since_iso = chrono::DateTime::from_timestamp_millis(since - 1_000)
            .unwrap_or_default()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mut out = vec![];
        let comment = |kind: &str, c: &Value| {
            let created = millis(&c["created_at"])?;
            let updated = millis(&c["updated_at"]).filter(|u| *u > created);
            Some(Remark {
                id: format!("{kind}:{}", c["id"]),
                author: c["user"]["login"].as_str().map(str::to_owned),
                body: c["body"].as_str().unwrap_or_default().to_owned(),
                created_at: created,
                edited_at: updated,
                path: c["path"].as_str().map(str::to_owned),
                url: c["html_url"].as_str().map(str::to_owned),
                review_state: None,
            })
        };
        for (kind, path) in [
            ("comment", format!("repos/{repo}/issues/{number}/comments")),
            (
                "review-comment",
                format!("repos/{repo}/pulls/{number}/comments"),
            ),
        ] {
            for page in 1..=5 {
                let list = self.api(
                    host,
                    &[&format!(
                        "{path}?since={since_iso}&per_page=100&page={page}"
                    )],
                )?;
                let list = list.as_array().cloned().unwrap_or_default();
                out.extend(list.iter().filter_map(|c| comment(kind, c)));
                if list.len() < 100 {
                    break;
                }
                capped |= page == 5;
            }
        }
        for page in 1..=5 {
            let list = self.api(
                host,
                &[&format!(
                    "repos/{repo}/pulls/{number}/reviews?per_page=100&page={page}"
                )],
            )?;
            let list = list.as_array().cloned().unwrap_or_default();
            for r in &list {
                let state = r["state"].as_str().unwrap_or_default().to_lowercase();
                let body = r["body"].as_str().unwrap_or_default();
                // A pending review is unsent; a bare "commented" review only holds the inline
                // comments read above.
                if state == "pending" || (state == "commented" && body.trim().is_empty()) {
                    continue;
                }
                let Some(at) = millis(&r["submitted_at"]) else {
                    continue;
                };
                if at < since - 1_000 {
                    continue;
                }
                out.push(Remark {
                    id: format!("review:{}", r["id"]),
                    author: r["user"]["login"].as_str().map(str::to_owned),
                    body: body.to_owned(),
                    created_at: at,
                    edited_at: None,
                    path: None,
                    url: r["html_url"].as_str().map(str::to_owned),
                    review_state: Some(state),
                });
            }
            if list.len() < 100 {
                break;
            }
            capped |= page == 5;
        }
        Ok((out, capped))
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

#[cfg(test)]
mod refusal_tests {
    #[test]
    fn a_422_says_why() {
        let said = |v: serde_json::Value| super::refusal(&v);
        let own = serde_json::json!({ "message": "Unprocessable Entity", "errors": ["Review Can not approve your own pull request"] });
        assert_eq!(
            said(own).as_deref(),
            Some("Review Can not approve your own pull request")
        );
        let fields = serde_json::json!({ "message": "Validation Failed", "errors": [
            { "resource": "PullRequest", "field": "head", "code": "invalid" },
            { "message": "No commits between main and main" },
        ] });
        assert_eq!(
            said(fields).as_deref(),
            Some("head: invalid; No commits between main and main")
        );
        let plain = serde_json::json!({ "message": "Not Found" });
        assert_eq!(said(plain).as_deref(), Some("Not Found"));
        let bare = serde_json::json!({ "message": "Validation Failed" });
        assert_eq!(said(bare).as_deref(), Some("Validation Failed"));
        assert_eq!(said(serde_json::json!({})), None);
    }
}
