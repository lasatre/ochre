//! The HTTP client the REST hosts share (Forgejo through `fj`'s token, Bitbucket Cloud, GitCafe,
//! Cursor Origin, TanStack Source): a base address the credential never leaves, redirects
//! followed by hand (same origin only, method and body re-sent), a request timeout, a limit on
//! requests in flight per origin, and responses read up to a size.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

/// How a request proves who sends it.
#[derive(Clone, Debug, Default)]
pub enum Auth {
    #[default]
    None,
    /// `Authorization: Bearer <token>`.
    Bearer(String),
    /// `Authorization: token <token>` (Forgejo and Gitea).
    Token(String),
    /// `Authorization: Basic base64(user:secret)`.
    Basic(String, String),
}

impl Auth {
    fn header(&self) -> Option<String> {
        use base64::Engine as _;
        match self {
            Auth::None => None,
            Auth::Bearer(t) => Some(format!("Bearer {t}")),
            Auth::Token(t) => Some(format!("token {t}")),
            Auth::Basic(user, secret) => Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"))
            )),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Resp {
    pub status: u16,
    pub body: Vec<u8>,
    /// The `link` header says a further page exists (`rel="next"`).
    pub next: bool,
    /// The response carried a `link` header at all.
    pub link: bool,
    pub total: Option<u64>,
    /// The `x-ratelimit-reset`/`retry-after` seconds a refusal named.
    pub retry_after: Option<u64>,
    /// A log was longer than what was read of it.
    pub cut: bool,
}

impl Resp {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// Requests in flight per origin (Bitbucket's limit is 4).
struct Gate {
    open: Mutex<usize>,
    freed: Condvar,
    cap: usize,
}

fn gates() -> &'static Mutex<HashMap<String, Arc<Gate>>> {
    static G: OnceLock<Mutex<HashMap<String, Arc<Gate>>>> = OnceLock::new();
    G.get_or_init(Default::default)
}

struct Permit(Arc<Gate>);

impl Drop for Permit {
    fn drop(&mut self) {
        *self.0.open.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.freed.notify_one();
    }
}

fn acquire(origin: &str, cap: usize) -> Permit {
    let gate = gates()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(origin.to_owned())
        .or_insert_with(|| {
            Arc::new(Gate {
                open: Mutex::new(0),
                freed: Condvar::new(),
                cap,
            })
        })
        .clone();
    let mut open = gate.open.lock().unwrap_or_else(|e| e.into_inner());
    while *open >= gate.cap {
        open = gate.freed.wait(open).unwrap_or_else(|e| e.into_inner());
    }
    *open += 1;
    drop(open);
    Permit(gate)
}

#[derive(Clone, Debug)]
pub struct Http {
    /// Where relative paths start (`https://codeberg.org/api/v1/`); with the origin and path
    /// prefix it is all a redirect may stay within.
    pub base: String,
    pub auth: Auth,
    pub timeout: Duration,
    pub max_redirects: usize,
    pub max_in_flight: usize,
    pub max_bytes: usize,
    pub headers: Vec<(String, String)>,
    /// Reading a log: a redirect may lead to the host's storage, which then gets no credential,
    /// and a log over `max_bytes` is cut instead of refused.
    pub log: bool,
}

impl Http {
    pub fn new(base: impl Into<String>, auth: Auth) -> Self {
        let mut base = base.into();
        if !base.ends_with('/') {
            base.push('/');
        }
        Self {
            base,
            auth,
            timeout: Duration::from_secs(30),
            max_redirects: 5,
            max_in_flight: 8,
            max_bytes: 8 << 20,
            headers: vec![],
            log: false,
        }
    }

    /// Where a log's redirect leads outside the API: encrypted, unless the API itself is not.
    fn storage(&self, from: &url::Url, target: &str) -> Option<url::Url> {
        let url = from.join(target).ok()?;
        (self.log && (url.scheme() == "https" || self.base.starts_with("http:"))).then_some(url)
    }

    /// `target` resolved against the base, `None` when it leaves the base's origin or path (a
    /// credential is never sent anywhere else).
    pub fn resolve(&self, from: &str, target: &str) -> Option<url::Url> {
        let base = url::Url::parse(&self.base).ok()?;
        let from = url::Url::parse(from).unwrap_or_else(|_| base.clone());
        let url = from.join(target).ok()?;
        (url.origin() == base.origin()
            && url.path().starts_with(base.path())
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        content_type: &str,
    ) -> Result<Resp, String> {
        let Some(mut url) = self.resolve(&self.base, path.trim_start_matches('/')) else {
            return Err("Invalid API path.".to_owned());
        };
        let origin = url.origin().ascii_serialization();
        let _permit = acquire(&origin, self.max_in_flight);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(self.timeout))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let mut within = true;
        for hop in 0..=self.max_redirects {
            let resp = self.send_once(&agent, method, url.as_str(), body, content_type, within)?;
            let redirected = matches!(resp.0, 301 | 302 | 307 | 308);
            if redirected && let Some(location) = resp.2.as_deref() {
                // Once outside, even a redirect back carries no credential.
                let next = self
                    .resolve(url.as_str(), location)
                    .filter(|_| within)
                    .or_else(|| {
                        within = false;
                        self.storage(&url, location)
                    });
                let Some(next) = next else {
                    return Err("Redirected away from the API.".to_owned());
                };
                if hop == self.max_redirects {
                    return Err("Too many redirects.".to_owned());
                }
                url = next;
                continue;
            }
            return Ok(resp.1);
        }
        Err("Too many redirects.".to_owned())
    }

    fn send_once(
        &self,
        agent: &ureq::Agent,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
        content_type: &str,
        within: bool,
    ) -> Result<(u16, Resp, Option<String>), String> {
        let method = method.to_ascii_uppercase();
        let mut request = ureq::http::Request::builder()
            .method(method.as_str())
            .uri(url);
        if within && let Some(auth) = self.auth.header() {
            request = request.header("authorization", auth);
        }
        let accept = if self.log { "*/*" } else { "application/json" };
        request = request
            .header("accept", accept)
            .header("user-agent", "ochre");
        for (k, v) in self.headers.iter().filter(|_| within) {
            request = request.header(k.as_str(), v.as_str());
        }
        let built = match body {
            Some(b) => request
                .header("content-type", content_type)
                .body(b.to_vec()),
            None => request.body(Vec::new()),
        }
        .map_err(|e| e.to_string())?;
        let mut response = agent.run(built).map_err(describe)?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let location = header("location");
        let link_header = header("link");
        let next = link_header
            .as_deref()
            .is_some_and(|l| l.contains("rel=\"next\"") || l.contains("rel=next"));
        let has_link = link_header.is_some();
        let total = header("x-total-count").and_then(|t| t.trim().parse().ok());
        let retry_after = header("retry-after").and_then(|t| t.trim().parse().ok());
        let mut bytes = if matches!(status, 204 | 205 | 301 | 302 | 307 | 308) {
            vec![]
        } else {
            use std::io::Read as _;
            let mut bytes = Vec::new();
            response
                .body_mut()
                .as_reader()
                .take(self.max_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| describe(e.into()))?;
            bytes
        };
        let cut = bytes.len() > self.max_bytes;
        if cut && !self.log {
            return Err("The response was larger than Ochre reads.".to_owned());
        }
        bytes.truncate(self.max_bytes);
        Ok((
            status,
            Resp {
                status,
                body: bytes,
                next,
                link: has_link,
                total,
                retry_after,
                cut,
            },
            location,
        ))
    }
}

/// A transport failure in words that carry no credential.
fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "The request timed out.".to_owned(),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
            "The server's TLS certificate is not trusted.".to_owned()
        }
        _ => "The request failed.".to_owned(),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn redirects_stay_within_the_base() {
        let http = Http::new("https://git.example/api/v1", Auth::Token("t".into()));
        let from = "https://git.example/api/v1/repos/a/b";
        assert!(http.resolve(from, "/api/v1/repos/c/d").is_some());
        assert!(http.resolve(from, "https://git.example/api/v1/x").is_some());
        assert!(
            http.resolve(from, "https://evil.example/api/v1/x")
                .is_none()
        );
        assert!(http.resolve(from, "/login").is_none());
        assert!(
            http.resolve(from, "https://u:p@git.example/api/v1/x")
                .is_none()
        );
        assert_eq!(
            http.resolve(&http.base, "repos/a/b").unwrap().as_str(),
            "https://git.example/api/v1/repos/a/b"
        );
    }

    #[test]
    fn credentials_are_headers() {
        assert_eq!(Auth::Token("x".into()).header().unwrap(), "token x");
        assert_eq!(Auth::Bearer("x".into()).header().unwrap(), "Bearer x");
        assert_eq!(
            Auth::Basic("a".into(), "b".into()).header().unwrap(),
            "Basic YTpi"
        );
        assert!(Auth::None.header().is_none());
    }
}
