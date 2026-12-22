//! Stand-ins for the hosts' servers, for tests and headless checks: a route table (the answers
//! the fake command line tools give) and a loopback HTTP server over the same table (the hosts
//! Ochre reaches over REST). No real forge is ever called.
//!
//! A table is a JSON array of routes: `{ "method": "GET", "path": "/repos/o/r/pulls/1", "status":
//! 200, "body": {...} }`. A `path` matches the request's path and query exactly, or by prefix
//! when it ends in `*`; the first route that matches answers. `text` answers raw text instead of
//! JSON; `headers` adds response headers (`link`, `x-total-count`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// What a route answers.
#[derive(Clone, Debug)]
pub struct Hit {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

/// One request a fake saw.
#[derive(Clone, Debug)]
pub struct Logged {
    pub method: String,
    pub target: String,
    pub body: String,
    pub authorization: Option<String>,
}

fn matches(route: &Value, method: &str, target: &str) -> bool {
    if !route["method"]
        .as_str()
        .unwrap_or("GET")
        .eq_ignore_ascii_case(method)
    {
        return false;
    }
    let path = route["path"].as_str().unwrap_or_default();
    if let Some(prefix) = path.strip_suffix('*') {
        return target.starts_with(prefix);
    }
    target == path || (!path.contains('?') && target.split('?').next() == Some(path))
}

/// Reads a fake's state file; `None` when there is none. Windows can refuse while another fake
/// puts a new one in place.
pub fn load_state(path: &std::path::Path) -> Option<Value> {
    for _ in 0..100 {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                if let Ok(state) = serde_json::from_str(&text) {
                    return Some(state);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    None
}

/// Writes a fake's state file in one step: Ochre runs several fakes at once, and one that read a
/// half-written file would answer as if it knew no routes.
pub fn save_state(path: &std::path::Path, state: &Value) {
    let mut own = path.as_os_str().to_owned();
    let thread = std::thread::current().id();
    own.push(format!(".{}-{thread:?}", std::process::id()));
    let own = std::path::PathBuf::from(own);
    if std::fs::write(
        &own,
        serde_json::to_string_pretty(state).unwrap_or_default(),
    )
    .is_err()
    {
        return;
    }
    // Windows refuses while another fake reads it.
    for _ in 0..50 {
        if std::fs::rename(&own, path).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = std::fs::remove_file(&own);
}

/// The first route that answers `method target`.
pub fn lookup(routes: &Value, method: &str, target: &str) -> Option<Hit> {
    let route = routes
        .as_array()?
        .iter()
        .find(|r| matches(r, method, target))?;
    let status = route["status"].as_u64().unwrap_or(200) as u16;
    let body = match route["text"].as_str() {
        Some(t) => t.to_owned(),
        None if route["body"].is_null() => String::new(),
        None => route["body"].to_string(),
    };
    let headers = route["headers"]
        .as_object()
        .map(|h| {
            h.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    Some(Hit {
        status,
        body,
        headers,
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        307 => "Temporary Redirect",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        _ => "Status",
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Logged> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let (mut length, mut authorization) = (0usize, None);
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((k, v)) = header.split_once(':') {
            match k.to_ascii_lowercase().as_str() {
                "content-length" => length = v.trim().parse().unwrap_or(0),
                "authorization" => authorization = Some(v.trim().to_owned()),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Logged {
        method,
        target,
        body: String::from_utf8_lossy(&body).into_owned(),
        authorization,
    })
}

/// A loopback HTTP server answering from a route table. Dropping it stops it.
pub struct MockServer {
    pub base: String,
    routes: Arc<Mutex<Value>>,
    log: Arc<Mutex<Vec<Logged>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl MockServer {
    pub fn start(routes: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let routes = Arc::new(Mutex::new(routes));
        let log: Arc<Mutex<Vec<Logged>>> = Arc::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (r, l, s) = (routes.clone(), log.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let (r, l) = (r.clone(), l.clone());
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let Some(req) = read_request(&mut stream) else {
                                return;
                            };
                            let hit = lookup(
                                &r.lock().unwrap_or_else(|e| e.into_inner()),
                                &req.method,
                                &req.target,
                            );
                            l.lock().unwrap_or_else(|e| e.into_inner()).push(req);
                            let hit = hit.unwrap_or(Hit {
                                status: 404,
                                body: r#"{"message":"no such route"}"#.to_owned(),
                                headers: vec![],
                            });
                            let mut out = format!(
                                "HTTP/1.1 {} {}\r\ncontent-length: {}\r\nconnection: close\r\n",
                                hit.status,
                                reason(hit.status),
                                hit.body.len()
                            );
                            for (k, v) in &hit.headers {
                                out.push_str(&format!("{k}: {v}\r\n"));
                            }
                            out.push_str("\r\n");
                            out.push_str(&hit.body);
                            let _ = stream.write_all(out.as_bytes());
                        });
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            routes,
            log,
            stop,
        }
    }

    pub fn set_routes(&self, routes: Value) {
        *self.routes.lock().unwrap_or_else(|e| e.into_inner()) = routes;
    }

    pub fn log(&self) -> Vec<Logged> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The requests so far as `METHOD target`.
    pub fn calls(&self) -> Vec<String> {
        self.log()
            .iter()
            .map(|l| format!("{} {}", l.method, l.target))
            .collect()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routes_match_exactly_or_by_prefix() {
        let routes = json!([
            { "method": "GET", "path": "/a?x=1", "body": { "n": 1 } },
            { "method": "GET", "path": "/b", "status": 404, "text": "gone" },
            { "method": "POST", "path": "/c/*", "status": 201 },
        ]);
        assert_eq!(lookup(&routes, "GET", "/a?x=1").unwrap().body, r#"{"n":1}"#);
        assert!(lookup(&routes, "GET", "/a?x=2").is_none());
        assert_eq!(lookup(&routes, "GET", "/b?q=1").unwrap().status, 404);
        assert_eq!(lookup(&routes, "POST", "/c/d/e").unwrap().status, 201);
        assert!(lookup(&routes, "DELETE", "/c/d").is_none());
    }

    #[test]
    fn the_server_answers_and_logs() {
        let server = MockServer::start(json!([{ "path": "/ping", "body": { "ok": true } }]));
        let http = crate::forge::http::Http::new(
            format!("{}/", server.base),
            crate::forge::http::Auth::Bearer("tok".into()),
        );
        let resp = http.request("GET", "ping", None, "").unwrap();
        assert_eq!(resp.json()["ok"], true);
        let gone = http.request("GET", "missing", None, "").unwrap();
        assert_eq!(gone.status, 404);
        assert_eq!(server.log()[0].authorization.as_deref(), Some("Bearer tok"));
    }

    #[test]
    fn fakes_that_run_together_never_read_an_empty_state() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("state.json");
        let state = serde_json::json!({ "pulls": vec!["x".repeat(50); 2_000] });
        save_state(&path, &state);
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| (0..40).for_each(|_| save_state(&path, &state)));
            }
            for _ in 0..4 {
                s.spawn(|| {
                    (0..100).for_each(|_| assert_eq!(load_state(&path).as_ref(), Some(&state)));
                });
            }
        });
    }
}
