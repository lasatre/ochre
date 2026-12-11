//! `glab` as a REST client: every call is `glab api` with `GITLAB_HOST` named per call (T3's
//! `GitLabCli.ts`), so a checkout can read a merge request on a host other than its own.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::Value;

use crate::forge::{ForgeError, ForgeErrorReason, GITLAB_MISSING_TOOL, GITLAB_NOT_AUTHENTICATED};

/// glab's login for its default host, which it would use for any host it resolves to: a command
/// for another host runs without them and uses that host's own `glab auth login` (T3's
/// `WITHOUT_ENVIRONMENT_TOKEN`).
const TOKEN_VARIABLES: [&str; 3] = ["GITLAB_TOKEN", "GITLAB_ACCESS_TOKEN", "OAUTH_TOKEN"];

const PAGE: usize = 100;

#[derive(Clone, Debug)]
pub struct Glab {
    pub binary: Option<PathBuf>,
    pub cwd: PathBuf,
}

/// `group/sub/project` as one path segment.
pub(crate) fn project(repo: &str) -> String {
    repo.replace('/', "%2F")
}

fn host_of(value: &str) -> String {
    let v = value.trim().to_ascii_lowercase();
    let v = v.split("://").last().unwrap_or(&v);
    v.split('/').next().unwrap_or_default().to_owned()
}

/// The text of a failed call as the reason and message T3 shows (`classifyGlabFailure`, and the
/// REST error body).
fn failure(stdout: &str, stderr: &str) -> ForgeError {
    let both = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    if both.contains("glab auth login") || both.contains("invalid_grant") || both.contains("401") {
        return ForgeError::new(ForgeErrorReason::Unauthenticated, GITLAB_NOT_AUTHENTICATED);
    }
    if both.contains("rate limit") || both.contains("429") {
        return ForgeError::new(
            ForgeErrorReason::RateLimited,
            "GitLab API rate limit exceeded. Requests resume when the limit resets.",
        );
    }
    let body: Option<Value> = serde_json::from_str(stdout.trim()).ok();
    let message = body
        .as_ref()
        .and_then(|v| {
            v["message"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| v["error"].as_str().map(str::to_owned))
                .or_else(|| v["message"].is_object().then(|| v["message"].to_string()))
        })
        .unwrap_or_else(|| stderr.trim().trim_start_matches("glab: ").to_owned());
    let reason = if both.contains("403") || both.contains("forbidden") {
        ForgeErrorReason::Forbidden
    } else if both.contains("404") || both.contains("not found") {
        ForgeErrorReason::NotFound
    } else {
        ForgeErrorReason::Failed
    };
    ForgeError::new(
        reason,
        if message.is_empty() {
            "GitLab refused the request.".to_owned()
        } else {
            message
        },
    )
}

impl Glab {
    fn command(&self, host: &str, args: &[&str]) -> Result<Command, ForgeError> {
        let glab = self
            .binary
            .clone()
            .ok_or_else(|| ForgeError::new(ForgeErrorReason::MissingTool, GITLAB_MISSING_TOOL))?;
        let mut c = Command::new(glab);
        c.current_dir(&self.cwd)
            .args(args)
            .env("GITLAB_HOST", host)
            .env("NO_PROMPT", "1")
            .env("GLAB_CHECK_UPDATE", "false")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let default = host_of(&std::env::var("GITLAB_HOST").unwrap_or_default());
        let default = if default.is_empty() {
            "gitlab.com".to_owned()
        } else {
            default
        };
        if host_of(host) != default {
            for name in TOKEN_VARIABLES {
                c.env(name, "");
            }
        }
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        Ok(c)
    }

    /// Whether `glab` is signed in to `host`.
    pub fn check_auth(&self, host: &str) -> Result<(), ForgeError> {
        let out = self
            .command(host, &["auth", "status", "--hostname", host])?
            .output()
            .map_err(|_| ForgeError::new(ForgeErrorReason::MissingTool, GITLAB_MISSING_TOOL))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(ForgeError::new(
                ForgeErrorReason::Unauthenticated,
                GITLAB_NOT_AUTHENTICATED,
            ))
        }
    }

    fn run(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Vec<u8>, ForgeError> {
        let mut args = vec!["api", "-X", method, path];
        if body.is_some() {
            args.extend(["--input", "-", "-H", "Content-Type: application/json"]);
        }
        let mut command = self.command(host, &args)?;
        if body.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command
            .spawn()
            .map_err(|_| ForgeError::new(ForgeErrorReason::MissingTool, GITLAB_MISSING_TOOL))?;
        if let (Some(body), Some(mut pipe)) = (body, child.stdin.take()) {
            let _ = pipe.write_all(body.to_string().as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| ForgeError::failed(e.to_string()))?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(failure(
                &String::from_utf8_lossy(&out.stdout),
                &String::from_utf8_lossy(&out.stderr),
            ))
        }
    }

    pub fn get(&self, host: &str, path: &str) -> Result<Value, ForgeError> {
        self.json(host, "GET", path, None)
    }

    pub fn send(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: &Value,
    ) -> Result<Value, ForgeError> {
        self.json(host, method, path, Some(body))
    }

    /// A write with no body (`POST .../cancel_merge_when_pipeline_succeeds`, `DELETE`).
    pub fn post(&self, host: &str, method: &str, path: &str) -> Result<Value, ForgeError> {
        self.json(host, method, path, None)
    }

    fn json(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ForgeError> {
        let out = self.run(host, method, path, body)?;
        if out.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out).map_err(|e| ForgeError::failed(e.to_string()))
    }

    /// A diff or a job trace.
    pub fn text(&self, host: &str, path: &str) -> Result<String, ForgeError> {
        Ok(String::from_utf8_lossy(&self.run(host, "GET", path, None)?).into_owned())
    }

    /// Every page of a list (`per_page=100`), up to `max_pages`; `more` says whether the last
    /// page was full.
    pub fn pages(
        &self,
        host: &str,
        path: &str,
        max_pages: usize,
    ) -> Result<(Vec<Value>, bool), ForgeError> {
        let sep = if path.contains('?') { '&' } else { '?' };
        let mut all = vec![];
        for page in 1..=max_pages {
            let v = self.get(host, &format!("{path}{sep}per_page={PAGE}&page={page}"))?;
            let list = v.as_array().cloned().unwrap_or_default();
            let full = list.len() >= PAGE;
            all.extend(list);
            if !full {
                return Ok((all, false));
            }
        }
        Ok((all, true))
    }
}
