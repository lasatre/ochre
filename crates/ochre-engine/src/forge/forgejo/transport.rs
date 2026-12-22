//! How a Forgejo call is sent (T3's `ForgejoCli`): through `fj`'s stored token over HTTP when
//! `fj` knows the server, else `gt api`. The token is read from `fj`'s `keys.json` and only ever
//! sent to that server's API (same origin, same path prefix, redirects followed by hand).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::Value;

use crate::forge::http::{Auth, Http, Resp};
use crate::forge::{FORGEJO_MISSING_TOOL, FORGEJO_NOT_AUTHENTICATED, ForgeError, ForgeErrorReason};

/// What `gt api` and `fj` may print (a Gitea list page can hold 50 pull request bodies).
const MAX_BYTES: usize = 16 << 20;

#[derive(Clone, Debug, Default)]
pub struct Api {
    pub gt: Option<PathBuf>,
    pub fj: Option<PathBuf>,
    pub cwd: PathBuf,
    /// `fj`'s `keys.json` (`OCHRE_FJ_KEYS`); found by platform when `None`.
    pub keys: Option<PathBuf>,
    /// The server's address, for tests and for a server whose remote is not on its web address.
    pub base: Option<String>,
}

/// How one server is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    Fj { token: String },
    Gt { user: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub via: Via,
    pub base: String,
}

fn keys_paths(over: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = over {
        return vec![p.to_owned()];
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    if cfg!(windows) {
        let app = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
        ["forgejo-cli", "Cyborus"]
            .iter()
            .map(|org| {
                app.join(org)
                    .join("forgejo-cli")
                    .join("data")
                    .join("keys.json")
            })
            .collect()
    } else if cfg!(target_os = "macos") {
        ["forgejo-cli", "Cyborus"]
            .iter()
            .map(|org| {
                home.join("Library")
                    .join("Application Support")
                    .join(format!("{org}.forgejo-cli"))
                    .join("keys.json")
            })
            .collect()
    } else {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local").join("share"));
        vec![data.join("forgejo-cli").join("keys.json")]
    }
}

/// `host[:port]` of a server address or remote, lowercased, no scheme, path or userinfo.
fn authority(value: &str) -> String {
    let v = value.trim().to_ascii_lowercase();
    let v = v.split("://").last().unwrap_or(&v);
    let v = v.rsplit_once('@').map_or(v, |(_, h)| h);
    v.split('/').next().unwrap_or_default().to_owned()
}

fn keys_token(over: Option<&Path>, host: &str) -> Result<Option<String>, ForgeError> {
    for path in keys_paths(over) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let keys: Value = serde_json::from_str(&text).map_err(|_| {
            ForgeError::new(
                ForgeErrorReason::Unauthenticated,
                "fj authentication storage is invalid. Authenticate again with fj.",
            )
        })?;
        let want = authority(host);
        let aliased = keys["aliases"]
            .as_object()
            .and_then(|a| a.get(&want))
            .and_then(Value::as_str)
            .map_or(want.clone(), str::to_owned);
        let token = keys["hosts"][&aliased]["token"]
            .as_str()
            .or_else(|| keys["hosts"][&want]["token"].as_str());
        return Ok(token.filter(|t| !t.is_empty()).map(str::to_owned));
    }
    Ok(None)
}

fn scheme_of_remote(cwd: &Path, host: &str) -> &'static str {
    let mut c = Command::new("git");
    c.current_dir(cwd)
        .args(["config", "--get-regexp", r"^remote\..*\.url$"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let out = c
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    // Only an explicit HTTP remote on the same host opts into HTTP.
    match out {
        Ok(text)
            if text.lines().any(|l| {
                let url = l.split_whitespace().nth(1).unwrap_or_default();
                url.to_ascii_lowercase().starts_with("http://") && authority(url) == authority(host)
            }) =>
        {
            "http"
        }
        _ => "https",
    }
}

fn cache() -> &'static Mutex<HashMap<String, Instant>> {
    static C: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn silent(c: &mut Command) {
    c.stdin(Stdio::null());
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
}

/// A failed response as T3 words it.
pub fn status_error(status: u16, body: &str, retry_after: Option<u64>) -> ForgeError {
    let body = body.trim();
    match status {
        401 => ForgeError::new(ForgeErrorReason::Unauthenticated, FORGEJO_NOT_AUTHENTICATED),
        403 => ForgeError::new(
            ForgeErrorReason::Forbidden,
            "Forgejo denied access (HTTP 403: Forbidden). Check this server's credentials and permissions.",
        ),
        404 => ForgeError::new(
            ForgeErrorReason::NotFound,
            "Forgejo repository or pull request was not found.",
        ),
        429 => ForgeError::new(
            ForgeErrorReason::RateLimited,
            match retry_after {
                Some(s) => format!("Forgejo API rate limit exceeded. Retry in {s} seconds."),
                None => "Forgejo API rate limit exceeded.".to_owned(),
            },
        ),
        s => ForgeError::failed(if body.is_empty() {
            format!("Forgejo API request failed (HTTP {s}).")
        } else {
            let text: String = body.chars().take(600).collect();
            format!("Forgejo API request failed (HTTP {s}): {text}")
        }),
    }
}

impl Api {
    pub fn binary(&self) -> Option<&Path> {
        self.gt.as_deref().or(self.fj.as_deref())
    }

    fn base_of(&self, host: &str) -> String {
        match &self.base {
            Some(b) => b.trim_end_matches('/').to_owned(),
            None => format!(
                "{}://{}",
                scheme_of_remote(&self.cwd, host),
                authority(host)
            ),
        }
    }

    /// `fj` renews an expired OAuth token itself, so ask it once in a while.
    fn refresh_fj(&self, base: &str) {
        let Some(fj) = &self.fj else {
            return;
        };
        {
            let seen = cache().lock().unwrap_or_else(|e| e.into_inner());
            if seen
                .get(base)
                .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
            {
                return;
            }
        }
        let mut c = Command::new(fj);
        c.args(["--host", base, "whoami"])
            .current_dir(std::env::temp_dir())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        silent(&mut c);
        let _ = c.status();
        cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(base.to_owned(), Instant::now());
    }

    fn gt_accounts(&self) -> Result<Vec<(String, String, bool)>, ForgeError> {
        let Some(gt) = &self.gt else {
            return Err(ForgeError::new(
                ForgeErrorReason::MissingTool,
                FORGEJO_MISSING_TOOL,
            ));
        };
        let mut c = Command::new(gt);
        c.current_dir(&self.cwd)
            .args(["auth", "status", "--json", "host,user,active"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        silent(&mut c);
        let out = c
            .output()
            .map_err(|_| ForgeError::new(ForgeErrorReason::MissingTool, FORGEJO_MISSING_TOOL))?;
        let rows: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        Ok(rows
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some((
                    a["host"].as_str()?.to_owned(),
                    a["user"].as_str().unwrap_or_default().to_owned(),
                    a["active"].as_bool().unwrap_or(false),
                ))
            })
            .collect())
    }

    /// The login that reaches `host`: `fj`'s token when it has one, else a `gt` account.
    pub fn account(&self, host: &str) -> Result<Account, ForgeError> {
        let base = self.base_of(host);
        if let Some(token) = keys_token(self.keys.as_deref(), host)? {
            self.refresh_fj(&base);
            let token = keys_token(self.keys.as_deref(), host)?.unwrap_or(token);
            return Ok(Account {
                via: Via::Fj { token },
                base,
            });
        }
        let want = authority(host);
        let accounts = self.gt_accounts();
        let accounts = match accounts {
            Ok(a) => a,
            Err(e) if e.reason == ForgeErrorReason::MissingTool && self.fj.is_some() => {
                return Err(ForgeError::new(
                    ForgeErrorReason::Unauthenticated,
                    FORGEJO_NOT_AUTHENTICATED,
                ));
            }
            Err(e) => return Err(e),
        };
        let mut matching: Vec<_> = accounts
            .into_iter()
            .filter(|(h, _, _)| authority(h) == want)
            .collect();
        matching.sort_by_key(|(_, _, active)| !active);
        match matching.first() {
            Some((_, user, _)) => Ok(Account {
                via: Via::Gt {
                    user: Some(user.clone()).filter(|u| !u.is_empty()),
                },
                base,
            }),
            None => Err(ForgeError::new(
                ForgeErrorReason::Unauthenticated,
                FORGEJO_NOT_AUTHENTICATED,
            )),
        }
    }

    /// One request to `host`'s API; a response outside 2xx is the error T3 words.
    pub fn call(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Resp, ForgeError> {
        let account = self.account(host)?;
        let path = path.trim_start_matches('/');
        let resp = match &account.via {
            Via::Fj { token } => {
                let mut http = Http::new(
                    format!("{}/api/v1/", account.base),
                    Auth::Token(token.clone()),
                );
                http.max_bytes = 8 << 20;
                let bytes = body.map(|b| b.to_string());
                http.request(
                    method,
                    path,
                    bytes.as_deref().map(str::as_bytes),
                    "application/json",
                )
                .map_err(|m| ForgeError::failed(format!("Forgejo API request failed. {m}")))?
            }
            Via::Gt { user } => self.gt_call(&account.base, user.as_deref(), method, path, body)?,
        };
        if resp.ok() {
            Ok(resp)
        } else {
            Err(status_error(resp.status, &resp.text(), resp.retry_after))
        }
    }

    fn gt_call(
        &self,
        base: &str,
        user: Option<&str>,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Resp, ForgeError> {
        let gt = self
            .gt
            .clone()
            .ok_or_else(|| ForgeError::new(ForgeErrorReason::MissingTool, FORGEJO_MISSING_TOOL))?;
        let mut c = Command::new(gt);
        c.current_dir(&self.cwd)
            .args(["api", "--include", "--host", base]);
        if let Some(u) = user {
            c.args(["--user", u]);
        }
        c.args(["--method", method]);
        if body.is_some() {
            c.args(["--input", "-"]);
        }
        c.arg(format!("{base}/api/v1/{path}"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        silent(&mut c);
        if body.is_some() {
            c.stdin(Stdio::piped());
        }
        let mut child = c
            .spawn()
            .map_err(|_| ForgeError::new(ForgeErrorReason::MissingTool, FORGEJO_MISSING_TOOL))?;
        if let (Some(b), Some(mut pipe)) = (body, child.stdin.take()) {
            let _ = pipe.write_all(b.to_string().as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| ForgeError::failed(e.to_string()))?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        let status = stderr
            .lines()
            .find_map(|l| {
                let rest = l.strip_prefix("HTTP/")?;
                rest.split_whitespace().nth(1)?.parse::<u16>().ok()
            })
            .unwrap_or(0);
        // Exit code 4 without a response: gt holds no usable credential for this server.
        if status == 0 {
            return Err(if out.status.code() == Some(4) {
                ForgeError::new(ForgeErrorReason::Unauthenticated, FORGEJO_NOT_AUTHENTICATED)
            } else {
                ForgeError::failed("Forgejo API request failed without an HTTP status.")
            });
        }
        if out.stdout.len() > MAX_BYTES {
            return Err(ForgeError::failed(
                "Forgejo API response exceeded the output size limit.",
            ));
        }
        let header = |name: &str| {
            stderr.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case(name)
                    .then(|| v.trim().to_owned())
            })
        };
        // gt exits non-zero on an HTTP failure; a failed exit after a 2xx means it did not arrive.
        if (200..300).contains(&status) && !out.status.success() {
            return Err(ForgeError::failed(format!(
                "Forgejo CLI failed after the server answered (HTTP {status})."
            )));
        }
        Ok(Resp {
            status,
            body: out.stdout,
            next: header("link")
                .is_some_and(|l| l.contains("rel=\"next\"") || l.contains("rel=next")),
            link: header("link").is_some(),
            total: header("x-total-count").and_then(|t| t.parse().ok()),
            retry_after: header("retry-after").and_then(|t| t.parse().ok()),
            cut: false,
        })
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn authorities_drop_scheme_path_and_userinfo() {
        assert_eq!(
            authority("https://Git.Example.com:3000/x/y"),
            "git.example.com:3000"
        );
        assert_eq!(authority("git@codeberg.org"), "codeberg.org");
        assert_eq!(authority("codeberg.org"), "codeberg.org");
    }

    #[test]
    fn fj_keys_name_a_token_by_host_or_alias() {
        let dir = tempfile::tempdir().unwrap();
        let keys = dir.path().join("keys.json");
        std::fs::write(
            &keys,
            r#"{"hosts":{"codeberg.org":{"type":"Application","token":"tok"}},"aliases":{"cb":"codeberg.org"}}"#,
        )
        .unwrap();
        assert_eq!(
            keys_token(Some(&keys), "codeberg.org").unwrap().as_deref(),
            Some("tok")
        );
        assert_eq!(
            keys_token(Some(&keys), "cb").unwrap().as_deref(),
            Some("tok")
        );
        assert_eq!(keys_token(Some(&keys), "other.example").unwrap(), None);
        std::fs::write(&keys, "not json").unwrap();
        assert!(keys_token(Some(&keys), "codeberg.org").is_err());
    }

    #[test]
    fn statuses_become_t3s_reasons() {
        assert_eq!(
            status_error(401, "", None).reason,
            ForgeErrorReason::Unauthenticated
        );
        assert_eq!(
            status_error(404, "", None).message,
            "Forgejo repository or pull request was not found."
        );
        assert_eq!(
            status_error(429, "", Some(7)).reason,
            ForgeErrorReason::RateLimited
        );
        assert!(
            status_error(500, "boom", None)
                .message
                .ends_with("(HTTP 500): boom")
        );
        assert_eq!(
            ForgeErrorReason::classify(&status_error(403, "", None).message),
            ForgeErrorReason::Forbidden
        );
    }
}
