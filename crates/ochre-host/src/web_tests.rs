#![expect(clippy::unwrap_used, reason = "tests")]

use crate::router_with_web;
use ochre_engine::{Config, Ochre};
use std::io::Write;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Served {
    _home: ochre_testdir::TempDir,
    _web: Option<ochre_testdir::TempDir>,
    ochre: Ochre,
    port: u16,
}

fn write(dir: &Path, name: &str, bytes: &[u8]) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

async fn served(with_web: bool) -> (Served, std::path::PathBuf) {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    // The folder sits inside a parent that also holds a file the server must never give out.
    let parent = ochre_testdir::tempdir().unwrap();
    write(parent.path(), "secret.txt", b"top secret");
    let web = parent.path().join("web");
    write(&web, "index.html", b"<!doctype html><title>Ochre</title>");
    write(&web, "app.js", b"export default function init() {}");
    write(&web, "app.js.gz", b"GZIPPED-JS");
    write(&web, "app_bg.0123456789ab.wasm", b"\0asm-plain");
    write(&web, "app_bg.0123456789ab.wasm.gz", b"GZIPPED-WASM");
    write(&web, "app_bg.0123456789ab.wasm.br", b"BROTLI-WASM");
    write(&web, "snippets/rune-1/x.js", b"// snippet");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = router_with_web(
        ochre.clone(),
        "owner-token".into(),
        with_web.then(|| web.clone()),
    );
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    (
        Served {
            _home: home,
            _web: Some(parent),
            ochre,
            port,
        },
        web,
    )
}

struct Raw {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Raw {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One HTTP/1.1 request written by hand, so the path reaches the server exactly as given.
async fn raw(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> Raw {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n"
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
    let split = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a response with headers");
    let head = String::from_utf8_lossy(&bytes[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let mut body = bytes[split + 4..].to_vec();
    if headers_say_chunked(&head) {
        body = unchunk(&body);
    }
    Raw {
        status,
        headers,
        body,
    }
}

fn headers_say_chunked(head: &str) -> bool {
    head.to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
}

fn unchunk(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size =
            usize::from_str_radix(std::str::from_utf8(&rest[..line_end]).unwrap().trim(), 16)
                .unwrap_or(0);
        if size == 0 {
            break;
        }
        out.extend_from_slice(&rest[line_end + 2..line_end + 2 + size]);
        rest = &rest[line_end + 2 + size + 2..];
    }
    out
}

#[tokio::test]
async fn without_a_folder_the_root_says_this_build_has_no_browser_client() {
    let (s, _) = served(false).await;
    let root = raw(s.port, "GET", "/", &[]).await;
    assert_eq!(root.status, 404);
    assert!(root.text().contains("no browser client"), "{}", root.text());
    assert_eq!(raw(s.port, "GET", "/app/app.js", &[]).await.status, 404);
}

#[tokio::test]
async fn the_loader_is_public_and_carries_the_security_headers() {
    let (s, _) = served(true).await;
    for path in ["/", "/index.html"] {
        let page = raw(s.port, "GET", path, &[]).await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.text().contains("<title>Ochre</title>"));
        assert_eq!(
            page.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(page.header("cache-control"), Some("no-cache"));
        assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
        let csp = page.header("content-security-policy").unwrap();
        assert!(
            csp.contains("script-src 'self' 'wasm-unsafe-eval'"),
            "{csp}"
        );
        assert!(!csp.contains("script-src 'self' 'unsafe-inline'"), "{csp}");
    }
    // Public beside denied: the API still wants a credential.
    assert_eq!(
        raw(s.port, "GET", "/api/auth/session", &[]).await.status,
        401
    );
    assert_eq!(raw(s.port, "POST", "/api/ws-ticket", &[]).await.status, 401);
    assert_eq!(
        raw(s.port, "GET", "/api/auth/access", &[]).await.status,
        401
    );
}

#[tokio::test]
async fn files_have_their_mime_type_and_a_hashed_wasm_is_kept_for_good() {
    let (s, _) = served(true).await;
    let js = raw(s.port, "GET", "/app/app.js", &[]).await;
    assert_eq!(js.status, 200);
    assert_eq!(
        js.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(js.header("cache-control"), Some("no-cache"));
    let wasm = raw(s.port, "GET", "/app/app_bg.0123456789ab.wasm", &[]).await;
    assert_eq!(wasm.header("content-type"), Some("application/wasm"));
    assert!(wasm.header("cache-control").unwrap().contains("immutable"));
    assert_eq!(wasm.body, b"\0asm-plain");
    let nested = raw(s.port, "GET", "/app/snippets/rune-1/x.js", &[]).await;
    assert_eq!(nested.status, 200);
    assert_eq!(raw(s.port, "GET", "/app/nope.js", &[]).await.status, 404);
}

#[tokio::test]
async fn a_precompressed_sibling_is_chosen_by_accept_encoding() {
    let (s, _) = served(true).await;
    let path = "/app/app_bg.0123456789ab.wasm";
    let plain = raw(s.port, "GET", path, &[]).await;
    assert_eq!(
        (plain.header("content-encoding"), &plain.body[..]),
        (None, &b"\0asm-plain"[..])
    );
    let gzip = raw(s.port, "GET", path, &[("Accept-Encoding", "gzip, deflate")]).await;
    assert_eq!(gzip.header("content-encoding"), Some("gzip"));
    assert_eq!(gzip.body, b"GZIPPED-WASM");
    assert_eq!(gzip.header("content-type"), Some("application/wasm"));
    assert_eq!(gzip.header("vary"), Some("Accept-Encoding"));
    let brotli = raw(s.port, "GET", path, &[("Accept-Encoding", "gzip, br")]).await;
    assert_eq!(brotli.header("content-encoding"), Some("br"));
    assert_eq!(brotli.body, b"BROTLI-WASM");
    // No sibling for this one: the plain file, whatever the client accepts.
    let page = raw(s.port, "GET", "/", &[("Accept-Encoding", "br, gzip")]).await;
    assert_eq!(page.header("content-encoding"), None);
}

#[tokio::test]
async fn head_and_conditional_requests_are_answered_without_a_body() {
    let (s, _) = served(true).await;
    let head = raw(s.port, "HEAD", "/app/app.js", &[]).await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    let etag = head.header("etag").unwrap().to_owned();
    let get = raw(s.port, "GET", "/app/app.js", &[("If-None-Match", &etag)]).await;
    assert_eq!(get.status, 304);
    assert!(get.body.is_empty());
    let other = raw(s.port, "GET", "/app/app.js", &[("If-None-Match", "\"zz\"")]).await;
    assert_eq!(other.status, 200);
    // Only reads: anything else on a static path is refused.
    assert_eq!(raw(s.port, "POST", "/app/app.js", &[]).await.status, 405);
    assert_eq!(raw(s.port, "PUT", "/", &[]).await.status, 405);
    assert_eq!(raw(s.port, "DELETE", "/app/app.js", &[]).await.status, 405);
}

#[tokio::test]
async fn a_request_cannot_leave_the_folder() {
    let (s, web) = served(true).await;
    // Something to find: a folder-shaped name and a file next to the folder.
    assert!(web.parent().unwrap().join("secret.txt").is_file());
    for path in [
        "/app/../secret.txt",
        "/app/%2e%2e/secret.txt",
        "/app/%2E%2E%2Fsecret.txt",
        "/app/..%2fsecret.txt",
        "/app/snippets/../../secret.txt",
        "/app/..\\secret.txt",
        "/app/snippets\\rune-1\\x.js",
        "/app/index.html:stream",
        "/app/C:/Windows/win.ini",
        "/app/app.js.",
        "/app/app.js%20",
        "/app/snippets//rune-1/x.js",
        "/app/snippets",
        "/app/snippets/",
        "/app/%00",
        "/app/",
    ] {
        let r = raw(s.port, "GET", path, &[]).await;
        assert_eq!(r.status, 404, "{path}: {}", r.text());
        assert!(!r.text().contains("top secret"), "{path}");
    }
}

#[tokio::test]
async fn a_browser_request_from_another_site_is_refused_and_one_from_this_host_is_not() {
    let (s, _) = served(true).await;
    let auth = ("Authorization", "Bearer owner-token");
    let evil = [auth, ("Origin", "http://evil.example")];
    assert_eq!(
        raw(s.port, "POST", "/api/ws-ticket", &evil).await.status,
        403
    );
    assert_eq!(
        raw(
            s.port,
            "POST",
            "/api/auth/pair",
            &[("Origin", "https://evil.example")]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        raw(
            s.port,
            "GET",
            "/rpc?ticket=x",
            &[("Origin", "http://evil.example")]
        )
        .await
        .status,
        403
    );
    // The owner's token is no use through a proxy, so the rest speaks as a paired session.
    let now = crate::methods::now_ms();
    let access = s.ochre.access();
    let link = access
        .create_grant(
            now,
            &crate::Scopes::owner(),
            None,
            &[ochre_wire::Scope::Read],
        )
        .unwrap();
    let paired = access.exchange(now, &link.secret, None, None).unwrap();
    let bearer = format!("Bearer {}", paired.token);
    let auth = ("Authorization", bearer.as_str());
    // A page of this host (same authority) is let through to the credential check.
    let own = format!("http://127.0.0.1:{}", s.port);
    let ok = raw(s.port, "POST", "/api/ws-ticket", &[auth, ("Origin", &own)]).await;
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert!(ok.text().contains("ticket"));
    // A proxy that rewrites Host: the page's own host arrives as X-Forwarded-Host.
    let proxied = raw(
        s.port,
        "POST",
        "/api/ws-ticket",
        &[
            auth,
            ("Origin", "https://pc.tail1234.ts.net"),
            ("X-Forwarded-Host", "pc.tail1234.ts.net"),
        ],
    )
    .await;
    assert_eq!(proxied.status, 200);
    // No Origin (the CLI, other tools): not a browser acting for a site.
    assert_eq!(
        raw(s.port, "POST", "/api/ws-ticket", &[auth]).await.status,
        200
    );
    // Reads need no Origin check.
    assert_eq!(
        raw(
            s.port,
            "GET",
            "/api/auth/session",
            &[auth, ("Origin", "http://evil.example")]
        )
        .await
        .status,
        200
    );
}

#[tokio::test]
async fn the_environment_says_whether_plain_http_is_allowed() {
    let (s, _) = served(true).await;
    let r = raw(s.port, "GET", "/.well-known/ochre/environment", &[]).await;
    assert_eq!(r.status, 200);
    let body: serde_json::Value = serde_json::from_str(&r.text()).unwrap();
    assert_eq!(body["name"], "Ochre");
    assert_eq!(body["allow_insecure"], false);
}
