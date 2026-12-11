//! The hosts T3 has beside the big ones, each over its own REST API with a bearer token: GitCafe
//! (`CAFE_TOKEN` or a Settings token), Cursor Origin (the `origin` CLI's session token) and
//! TanStack Source (`SRC_TOKEN` or a Settings token; a private beta behind the
//! `tanstack_source` feature flag). The credential goes only to the host's own API address.

mod gitcafe;
mod origin;
mod tanstack;

pub use gitcafe::GitCafeHost;
pub use origin::OriginHost;
pub use tanstack::TanStackHost;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::detect::ForgeEnv;
use super::generic::Generic;
use super::http::{Auth, Http, Resp};
use super::{Forge, ForgeError, ForgeErrorReason, ForgeKind};

/// A REST host's client: one base address, one token, one way of wording a refusal.
#[derive(Clone, Debug)]
pub(crate) struct Rest {
    pub base: String,
    pub token: Option<String>,
    pub label: &'static str,
    pub unauthenticated: &'static str,
}

impl Rest {
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Resp, ForgeError> {
        let Some(token) = &self.token else {
            return Err(ForgeError::new(
                ForgeErrorReason::Unauthenticated,
                self.unauthenticated,
            ));
        };
        let mut http = Http::new(&self.base, Auth::Bearer(token.clone()));
        http.timeout = Duration::from_secs(30);
        http.max_redirects = 3;
        let bytes = body.map(Value::to_string);
        let resp = http
            .request(
                method,
                path,
                bytes.as_deref().map(str::as_bytes),
                "application/json",
            )
            .map_err(|m| ForgeError::failed(format!("Could not reach {}. {m}", self.label)))?;
        if resp.ok() {
            Ok(resp)
        } else {
            Err(self.error(&resp))
        }
    }

    pub fn get(&self, path: &str) -> Result<Value, ForgeError> {
        Ok(self.call("GET", path, None)?.json())
    }

    pub fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value, ForgeError> {
        Ok(self.call(method, path, Some(body))?.json())
    }

    fn error(&self, resp: &Resp) -> ForgeError {
        let body = resp.json();
        let detail = ["detail", "message", "error"]
            .iter()
            .find_map(|k| body[*k].as_str().or_else(|| body["error"][*k].as_str()))
            .map(str::trim)
            .filter(|d| !d.is_empty());
        let label = self.label;
        match resp.status {
            401 => ForgeError::new(ForgeErrorReason::Unauthenticated, self.unauthenticated),
            403 => ForgeError::new(
                ForgeErrorReason::Forbidden,
                format!(
                    "{label} denied access (HTTP 403: Forbidden). {}",
                    detail.unwrap_or_default()
                )
                .trim_end()
                .to_owned(),
            ),
            404 => ForgeError::new(
                ForgeErrorReason::NotFound,
                format!("{label} repository or pull request was not found."),
            ),
            429 => ForgeError::new(
                ForgeErrorReason::RateLimited,
                match resp.retry_after {
                    Some(s) => format!("{label} API rate limit exceeded. Retry in {s} seconds."),
                    None => format!("{label} API rate limit exceeded."),
                },
            ),
            s => ForgeError::failed(match detail {
                Some(d) => format!("{label} returned HTTP {s}: {d}"),
                None => format!("{label} returned HTTP {s}."),
            }),
        }
    }
}

pub(crate) fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_owned()
}

pub(crate) fn trimmed(v: &Value) -> Option<String> {
    let t = text(v);
    (!t.is_empty()).then_some(t)
}

pub(crate) fn millis(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// A millisecond count as the RFC 3339 text the rest of Ochre reads.
pub(crate) fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// The forge for a REST host in a checkout.
pub fn rest_forge(env: &ForgeEnv, kind: ForgeKind, cwd: &Path) -> Arc<dyn Forge> {
    let base = env.bases.get(kind).map(str::to_owned);
    match kind {
        ForgeKind::Bitbucket => Arc::new(Generic(super::bitbucket::BitbucketHost::new(
            &env.creds,
            base.as_deref(),
            cwd.to_owned(),
        ))),
        ForgeKind::GitCafe => Arc::new(Generic(GitCafeHost::new(
            env.creds.token(kind),
            base,
            cwd.to_owned(),
        ))),
        ForgeKind::Origin => Arc::new(Generic(OriginHost::new(
            env.creds.token(kind),
            env.origin.clone(),
            base,
            cwd.to_owned(),
        ))),
        _ => Arc::new(Generic(TanStackHost::new(
            env.creds.token(kind),
            base,
            cwd.to_owned(),
        ))),
    }
}

/// A unified diff from a host that answers files with hunks of `{origin, content}` lines.
pub(crate) fn render_hunks(old_path: &str, new_path: &str, hunks: &[Value]) -> String {
    let mut out =
        format!("diff --git a/{old_path} b/{new_path}\n--- a/{old_path}\n+++ b/{new_path}\n");
    for h in hunks {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            h["oldStart"].as_u64().unwrap_or(0),
            h["oldLines"].as_u64().unwrap_or(0),
            h["newStart"].as_u64().unwrap_or(0),
            h["newLines"].as_u64().unwrap_or(0)
        ));
        for l in h["lines"].as_array().into_iter().flatten() {
            let origin = l["origin"].as_str().unwrap_or(" ");
            let content = l["content"].as_str().unwrap_or_default();
            // `=`, `>` and `<` mark a file's missing final newline.
            if matches!(origin, "=" | ">" | "<") {
                out.push_str("\\ No newline at end of file\n");
            } else {
                out.push_str(origin);
                out.push_str(content.strip_suffix('\n').unwrap_or(content));
                out.push('\n');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hunks_render_as_a_unified_diff() {
        let patch = render_hunks(
            "a.rs",
            "a.rs",
            &[
                json!({ "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 2, "lines": [
                { "origin": "-", "content": "old\n" }, { "origin": "+", "content": "new\n" },
                { "origin": "+", "content": "newer\n" }, { "origin": "=", "content": "" }] }),
            ],
        );
        assert_eq!(
            patch,
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,1 +1,2 @@\n-old\n+new\n+newer\n\\ No newline at end of file\n"
        );
        assert_eq!(
            super::super::generic::diff_files(&patch),
            [("a.rs".to_owned(), 2, 1)]
        );
    }

    #[test]
    fn times_round_trip_through_milliseconds() {
        assert_eq!(iso(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }
}
