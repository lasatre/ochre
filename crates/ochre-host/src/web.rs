//! The browser client's static files (7.4, ADR-034): `GET /` is the loader, `GET /app/{*path}`
//! the wasm bundle `dev/web-build.sh` makes, served from a folder (`ochre serve --web-dir`,
//! `OCHRE_WEB_DIR`, `<exe dir>/web`, `<home>/web`). The files hold no secrets and are public;
//! everything under `/api` and `/rpc` still needs a credential. Path handling is the part that
//! matters: a request may name only a file below the folder.

use crate::Host;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use std::path::{Component, PathBuf};
use std::time::UNIX_EPOCH;

/// What the pages are allowed to do: their own scripts and the wasm the loader starts
/// (`wasm-unsafe-eval` compiles WebAssembly, not strings), styles the canvas sets, workers and
/// blobs the math and image paths make, and this host's own socket, named because older browsers
/// do not count `ws:` as `'self'`. No other page may frame them.
fn csp(request: &HeaderMap) -> HeaderValue {
    let host = ["x-forwarded-host", "host"]
        .into_iter()
        .find_map(|name| request.get(name)?.to_str().ok())
        .filter(|h| {
            h.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
        });
    let socket = host.map_or_else(String::new, |h| format!(" ws://{h} wss://{h}"));
    let text = format!(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self'{socket}; img-src 'self' blob: data:; font-src 'self' data: blob:; worker-src 'self' blob:; frame-src 'self' blob:; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'"
    );
    HeaderValue::from_str(&text).unwrap_or(HeaderValue::from_static(
        "default-src 'none'; frame-ancestors 'none'",
    ))
}

/// A page built into the program, with the headers every page gets.
pub(crate) fn page(html: &'static str, request: &HeaderMap) -> Response {
    let mut headers = headers_of("text/html; charset=utf-8", "no-cache");
    headers.insert(header::CONTENT_SECURITY_POLICY, csp(request));
    (headers, html).into_response()
}

/// A script built into the program.
pub(crate) fn script(text: &'static str) -> Response {
    (
        headers_of("text/javascript; charset=utf-8", "no-cache"),
        text,
    )
        .into_response()
}

const NO_CLIENT: &str = concat!(
    "<!doctype html><meta charset=utf-8><title>Ochre</title><body style=\"font:16px system-ui;max-width:32rem;margin:3rem auto;padding:0 1rem\"><h1>Ochre</h1><p>This build has no browser client for Ochre ",
    env!("CARGO_PKG_VERSION"),
    ". The release packages bring one in the <code>web</code> folder beside <code>ochre.exe</code>. From source, build it with <code>dev/web-build.sh</code> and start the host with <code>ochre serve --web-dir &lt;folder&gt;</code>.</p>"
);

/// Whether a folder's files are this program's: `dev/web-build.sh` writes their version into
/// `version.txt`, and files of another one would not understand this host.
fn fits(dir: &std::path::Path) -> bool {
    let version = std::fs::read_to_string(dir.join("version.txt")).unwrap_or_default();
    let fits = version.trim() == env!("CARGO_PKG_VERSION");
    if !fits {
        tracing::warn!(
            folder = %dir.display(),
            files = %version.trim(),
            ours = env!("CARGO_PKG_VERSION"),
            "not serving browser files of another Ochre version"
        );
    }
    fits
}

/// The first folder that holds an `index.html` of this version: `explicit`, `<exe dir>/web`,
/// `<home>/web`.
pub fn locate(explicit: Option<PathBuf>, home: &std::path::Path) -> Option<PathBuf> {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("web")));
    [explicit, exe, Some(home.join("web"))]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("index.html").is_file() && fits(dir))
}

pub(crate) fn routes() -> Router<Host> {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/app/{*path}", get(asset))
}

fn headers_of(mime: &'static str, cache: &'static str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h
}

async fn index(State(host): State<Host>, request: HeaderMap) -> Response {
    let Some(dir) = host.web.as_deref() else {
        return (StatusCode::NOT_FOUND, page(NO_CLIENT, &request)).into_response();
    };
    let mut response = file(dir, "index.html", &request).await;
    if response.status().is_success() {
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, csp(&request));
    }
    response
}

async fn asset(State(host): State<Host>, Path(path): Path<String>, request: HeaderMap) -> Response {
    match host.web.as_deref() {
        Some(dir) => {
            let mut response = file(dir, &path, &request).await;
            if path == "sw.js" {
                // The worker that keeps the static files answers for `/` too, not only `/app/`.
                response.headers_mut().insert(
                    "service-worker-allowed",
                    axum::http::HeaderValue::from_static("/"),
                );
            }
            response
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "ttf" => "font/ttf",
        "woff2" => "font/woff2",
        "json" | "webmanifest" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ogg" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "css" => "text/css; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `app_bg.<12 hex>.wasm`: named by its content, so it may be kept for good.
fn hashed(name: &str) -> bool {
    name.strip_prefix("app_bg.")
        .and_then(|rest| rest.strip_suffix(".wasm"))
        .is_some_and(|hash| hash.len() == 12 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The file `request` names below `dir`, or why not. Segments are checked one by one (no
/// `..`, no separators, drive letters or alternate streams), then the resolved path must still
/// lie inside the resolved folder, which catches links that point out.
fn resolve(dir: &std::path::Path, request: &str) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    for segment in request.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(['\\', ':', '\0'])
            || segment.ends_with([' ', '.'])
        {
            return None;
        }
        let parts: Vec<_> = std::path::Path::new(segment).components().collect();
        if !matches!(parts.as_slice(), [Component::Normal(_)]) {
            return None;
        }
        path.push(segment);
    }
    let (resolved, root) = (path.canonicalize().ok()?, dir.canonicalize().ok()?);
    (resolved.starts_with(root) && resolved.is_file()).then_some(path)
}

async fn file(dir: &std::path::Path, name: &str, request: &HeaderMap) -> Response {
    let Some(path) = resolve(dir, name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let wanted = request
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let accepts = |coding: &str| {
        wanted
            .split(',')
            .any(|c| c.split(';').next().is_some_and(|c| c.trim() == coding))
    };
    let (served, encoding) = ["br", "gzip"]
        .into_iter()
        .filter(|coding| accepts(coding))
        .find_map(|coding| {
            resolve(dir, &name_with(name, coding)).map(|sibling| (sibling, Some(coding)))
        })
        .unwrap_or((path.clone(), None));
    let Ok(meta) = tokio::fs::metadata(&served).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = format!(
        "\"{:x}-{:x}\"",
        meta.len(),
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs())
    );
    let base = name.rsplit('/').next().unwrap_or(name);
    let cache = if hashed(base) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut headers = headers_of(mime(base), cache);
    if let Ok(value) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, value);
    }
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if let Some(coding) = encoding {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(coding));
    }
    if request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag))
    {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    match tokio::fs::read(&served).await {
        Ok(bytes) => (headers, bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn name_with(name: &str, coding: &str) -> String {
    format!("{name}.{}", if coding == "br" { "br" } else { "gz" })
}

/// The authority of an `Origin` header (`https://host:port` gives `host:port`).
fn origin_authority(origin: &str) -> Option<&str> {
    origin
        .split_once("://")
        .map(|(_, rest)| rest.trim_end_matches('/'))
}

/// Whether an origin could be a public name that its owner's DNS server points at this machine
/// (DNS rebinding). Ochre's port speaks plain HTTP only, so a page loaded straight from it over
/// such a name has an `http` origin. An `https` one had a certificate for its name, so a real
/// proxy stands in front. Addresses, and names public DNS does not serve, cannot be rebound.
fn rebindable(origin: &str) -> bool {
    let Some(authority) = origin.strip_prefix("http://") else {
        return false;
    };
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    let local = [
        ".localhost",
        ".local",
        ".lan",
        ".internal",
        ".home.arpa",
        // Tailscale's own zone, which names tailnet machines only.
        ".ts.net",
    ];
    host.contains('.')
        && host.parse::<std::net::Ipv4Addr>().is_err()
        && !host.starts_with('[')
        && !local.iter().any(|zone| host.ends_with(zone))
}

/// Refuses a browser request that names another site: `Origin` must be this host's own
/// authority (`Host`, or `X-Forwarded-Host` behind a proxy that rewrites it) on the socket
/// upgrade and on every request that changes something, which ends cross-site socket hijacking,
/// and must not be a name an attacker can point here ([`rebindable`]), which ends DNS rebinding
/// (there both headers carry the attacker's name). A page cannot forge `Origin`. Requests without `Origin` (the CLI, tests, plain navigation) pass: they are not a
/// browser acting for another site.
pub(crate) async fn same_origin(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let guarded = request.uri().path() == "/rpc"
        || !matches!(
            *request.method(),
            axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
        );
    if guarded && let Some(origin) = request.headers().get(header::ORIGIN) {
        let text = |name: header::HeaderName| {
            request
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_ascii_lowercase)
        };
        let origin = origin.to_str().ok().map(str::to_ascii_lowercase);
        let own = [
            text(header::HOST),
            text(header::HeaderName::from_static("x-forwarded-host")),
        ];
        let same = origin
            .as_deref()
            .and_then(origin_authority)
            .is_some_and(|authority| own.iter().flatten().any(|host| host == authority));
        if !same || origin.as_deref().is_none_or(rebindable) {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(ochre_wire::WireError::new(
                    "forbidden",
                    "this request came from another site",
                )),
            )
                .into_response();
        }
    }
    next.run(request).await
}
