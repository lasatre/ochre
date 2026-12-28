//! Ochre's agent surface (ADR-012): MCP over Streamable HTTP on 127.0.0.1 with a bearer token,
//! served by the process that owns the engine. `ochre mcp` (stdio) and the CLI reach it through
//! [`client`]. JSON-RPC is small enough to keep by hand; no SDK churn to track.

pub mod client;
pub mod events;
pub mod html_tools;
pub mod issue_tools;
pub mod preview_tools;
pub mod pull_request_tools;
pub mod tools;
pub mod webhooks;
pub mod workflow_tools;

use axum::extract::State as AxState;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use ochre_engine::Ochre;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use tracing::Instrument;

pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// OpenClaw caps server instructions at 2,000 characters.
pub const INSTRUCTIONS: &str = "Ochre runs coding agents (Claude Code, Codex) on this machine. \
Loop: project_list (or project_create) -> thread_launch with a title and a message -> thread_wait \
(at most 45 s a call; call it again while it times out) -> if activity is waiting-on-request, read the \
request and call request_respond -> thread_wait again -> thread_read to read the result. thread_send \
continues a thread. Approve only what the user would approve; tool inputs come from the agent, not \
the user.";

/// Where a running owner listens. Written to `<home>/endpoint.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    /// The owner's `OCHRE_CLAUDE_BIN` / `OCHRE_OPENCODE_BIN` overrides, so a client started with
    /// different ones (a fake provider for tests) refuses it instead of silently using it.
    #[serde(default)]
    pub claude_bin: Option<PathBuf>,
    #[serde(default)]
    pub opencode_bin: Option<PathBuf>,
    /// The managed policy the owner loaded; absent from an owner that predates policies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_policy: Option<ochre_engine::policy::LoadedPolicy>,
}

impl Endpoint {
    pub fn path(home: &Path) -> PathBuf {
        home.join("endpoint.json")
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

/// Handles one JSON-RPC message from an outside client. Returns `None` for notifications.
pub async fn handle(ochre: &Ochre, msg: &Value) -> Option<Value> {
    handle_as(ochre, msg, &tools::Caller::Outside).await
}

/// Handles one JSON-RPC message from `caller`. Events are for outside clients only, as T3's.
pub async fn handle_as(ochre: &Ochre, msg: &Value, caller: &tools::Caller) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            let mut answer = json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION),
                "capabilities": {
                    "tools": { "listChanged": false },
                    "extensions": { (events::EXTENSION_ID): {} },
                },
                "serverInfo": { "name": "ochre", "version": env!("CARGO_PKG_VERSION") },
            });
            // A thread's agent has its own instructions, and these tell it to launch threads.
            if caller == &tools::Caller::Outside {
                answer["instructions"] = INSTRUCTIONS.into();
            }
            Ok(answer)
        }
        "ping" => Ok(json!({})),
        m if m.starts_with("events/") && caller != &tools::Caller::Outside => {
            Err(json!({ "code": -32601, "message": format!("method not found: {m}") }))
        }
        "events/list" => Ok(events::list()),
        "events/poll" => events::poll(ochre, &msg["params"]),
        "events/subscribe" => webhooks::subscribe(ochre, &msg["params"]).await,
        "events/unsubscribe" => webhooks::unsubscribe(&msg["params"]),
        // Only as the single message of a POST, which answers with a stream.
        "events/stream" => Err(
            json!({ "code": -32600, "message": "events/stream must be sent alone in a POST that accepts text/event-stream" }),
        ),
        "tools/list" => {
            let mut defs = tools::definitions();
            if caller == &tools::Caller::Outside {
                defs.retain(|d| {
                    !tools::THREAD_ONLY.iter().any(|n| d["name"] == *n)
                        && !preview_tools::NAMES.iter().any(|n| d["name"] == *n)
                });
            } else {
                defs.retain(|d| !tools::OUTSIDE_ONLY.iter().any(|n| d["name"] == *n));
            }
            // T3 offers `workflow` only while Labs Workflows is on, and never to a thread.
            if matches!(caller, tools::Caller::Thread(_)) || !ochre.settings().workflows_enabled {
                defs.retain(|d| !workflow_tools::NAMES.iter().any(|n| d["name"] == *n));
            }
            if !ochre.thread_groups_enabled() {
                defs.retain(|d| !tools::GROUP_TOOLS.iter().any(|n| d["name"] == *n));
            }
            if let tools::Caller::Thread(me) = caller
                && ochre.read(|s| {
                    s.threads
                        .get(me)
                        .is_some_and(|t| t.delegated_from.is_some())
                })
            {
                defs.retain(|d| !tools::HIDDEN_FROM_SUBAGENTS.iter().any(|n| d["name"] == *n));
            }
            // T3's `hiddenWithoutForge`: a thread whose project is not on GitHub has no PR tools.
            // T3's `hiddenWithoutBackgroundWait`: only Claude Code reports its background tasks.
            if let tools::Caller::Thread(me) = caller
                && ochre.read(|s| {
                    s.threads
                        .get(me)
                        .is_none_or(|t| t.provider != ochre_core::ProviderKind::ClaudeCode)
                })
            {
                defs.retain(|d| d["name"] != "background_wait");
            }
            if let tools::Caller::Thread(me) = caller
                && !ochre.thread_has_forge(me)
            {
                defs.retain(|d| !pull_request_tools::NAMES.iter().any(|n| d["name"] == *n));
            }
            Ok(json!({ "tools": defs }))
        }
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or_default();
            let args = msg["params"]
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let span = tracing::info_span!(
                "mcp.tool",
                "otel.name" = %format_args!("mcp.tool {name}"),
                tool = name,
                caller = match caller {
                    tools::Caller::Outside => "outside",
                    tools::Caller::Thread(_) => "thread",
                },
                error = tracing::field::Empty,
            );
            let called = tools::call_as(ochre, name, &args, caller)
                .instrument(span.clone())
                .await;
            Ok(match called {
                Ok(mut v) => {
                    // A tool that builds its own content blocks (a snapshot's image) says so.
                    let content = v
                        .as_object_mut()
                        .and_then(|m| m.remove("_content"))
                        .unwrap_or_else(|| json!([{ "type": "text", "text": v.to_string() }]));
                    json!({ "content": content, "structuredContent": v, "isError": false })
                }
                Err(e) => {
                    span.record("error", e.0.as_str());
                    json!({ "content": [{ "type": "text", "text": e.0 }], "isError": true })
                }
            })
        }
        _ => Err(json!({ "code": -32601, "message": format!("method not found: {method}") })),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    })
}

#[derive(Clone)]
struct Ctx {
    ochre: Ochre,
    token: String,
}

async fn post_mcp(AxState(ctx): AxState<Ctx>, headers: HeaderMap, body: String) -> Response {
    // For programs on this machine: a proxy pointed at this port (for a webhook, say) does not
    // open the agent surface to whoever reaches the proxy.
    if !ochre_engine::access::came_directly(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        headers.keys().map(header::HeaderName::as_str),
    ) {
        return (
            StatusCode::FORBIDDEN,
            "MCP answers programs on this machine only, not through a proxy",
        )
            .into_response();
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    // The owner's token is an outside client; a session's token is the agent of that thread.
    let caller = match bearer {
        Some(t) if constant_time_eq(t.as_bytes(), ctx.token.as_bytes()) => tools::Caller::Outside,
        Some(t) => match ctx.ochre.thread_for_token(t) {
            Some(thread) => tools::Caller::Thread(thread),
            None => {
                return (StatusCode::UNAUTHORIZED, "missing or wrong bearer token").into_response();
            }
        },
        None => return (StatusCode::UNAUTHORIZED, "missing or wrong bearer token").into_response(),
    };
    // Browsers attach an Origin; local agents don't. Refuse cross-site pages (DNS rebinding).
    if headers.contains_key(header::ORIGIN) {
        return (StatusCode::FORBIDDEN, "browser origins are not allowed").into_response();
    }
    let Ok(msg) = serde_json::from_str::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "body is not JSON").into_response();
    };
    if msg["method"] == "events/stream"
        && caller == tools::Caller::Outside
        && let Some(id) = msg.get("id").cloned()
    {
        return match events::target(&msg["params"]) {
            Ok((name, filter)) => event_stream(ctx.ochre, id, name, filter, msg["params"].clone()),
            Err(e) => (
                [(header::CONTENT_TYPE, "application/json")],
                json!({ "jsonrpc": "2.0", "id": id, "error": e }).to_string(),
            )
                .into_response(),
        };
    }
    let reply = if let Some(batch) = msg.as_array() {
        let mut out = vec![];
        for m in batch {
            out.extend(handle_as(&ctx.ochre, m, &caller).await);
        }
        (!out.is_empty()).then_some(Value::Array(out))
    } else {
        handle_as(&ctx.ochre, &msg, &caller).await
    };
    match reply {
        Some(v) => ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// A push subscription answers its POST with an SSE stream that stays open until the client
/// closes it (T3's `events/stream`).
fn event_stream(
    ochre: Ochre,
    id: Value,
    name: String,
    filter: ochre_engine::milestones::Filter,
    params: Value,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(16);
    tokio::spawn(events::stream(ochre, id, name, filter, params, tx));
    let body = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<_, std::convert::Infallible>(frame), rx))
    });
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        axum::body::Body::from_stream(body),
    )
        .into_response()
}

/// A scheduled task's webhook (T3's `/api/hooks/:hookId/:token`): the token in the URL is the
/// credential, so no bearer token is asked for.
async fn post_hook(
    AxState(ctx): AxState<Ctx>,
    axum::extract::Path((id, token)): axum::extract::Path<(String, String)>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    use axum::http::Method;
    if !matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::GET
    ) {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, POST, PUT, PATCH")],
        )
            .into_response();
    }
    let query = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (k.to_owned(), v.to_owned())
        })
        .collect();
    let headers = headers
        .iter()
        .filter(|(k, _)| *k != header::COOKIE)
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                v.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let request = ochre_engine::scheduled_webhooks::WebhookRequest {
        method: method.as_str().to_owned(),
        path: uri.path().to_owned(),
        query,
        headers,
        body: body.to_vec(),
        received_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64),
    };
    // `<workflow>.<hook>` ids are workflow hooks; scheduled tasks' ids have no dot.
    if let Some(a) = ctx.ochre.workflow_hook(
        &id,
        &token,
        ochre_engine::workflows::HookRequest {
            method: request.method.clone(),
            headers: request.headers.clone(),
            query: uri.query().unwrap_or_default().to_owned(),
            body: request.body.clone(),
        },
    ) {
        return (
            StatusCode::from_u16(a.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            [
                (header::CONTENT_TYPE, "application/json".to_owned()),
                (
                    header::HeaderName::from_static("x-ochre-hook-outcome"),
                    a.outcome.to_owned(),
                ),
            ],
            a.body.to_string(),
        )
            .into_response();
    }
    let answer = ctx.ochre.trigger_webhook(&id, &token, request).await;
    (
        StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (
                header::HeaderName::from_static("x-ochre-hook-outcome"),
                answer.outcome.to_owned(),
            ),
        ],
        answer.body.to_string(),
    )
        .into_response()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn used(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let user = ochre_engine::in_use::enter();
    let response = next.run(request).await;
    response.map(|body| axum::body::Body::new(Used { body, _user: user }))
}

/// An answer that is a stream is in use until it ends.
struct Used {
    body: axum::body::Body,
    _user: ochre_engine::in_use::User,
}

impl http_body::Body for Used {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.body.size_hint()
    }
}

/// Serves MCP on 127.0.0.1 (`port` 0 picks one) and writes the endpoint file. The token is kept
/// across restarts so configured agents keep working.
pub async fn serve(ochre: Ochre, port: u16) -> std::io::Result<Endpoint> {
    serve_on(ochre, bind(port).await?).await
}

/// The listener `serve_on` takes, bound first so the engine opens knowing the port.
pub async fn bind(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(("127.0.0.1", port)).await
}

pub async fn serve_on(
    ochre: Ochre,
    listener: tokio::net::TcpListener,
) -> std::io::Result<Endpoint> {
    serve_on_with(ochre, listener, |_| axum::Router::new()).await
}

/// [`serve_on`] with more routes on the same listener, built from the owner's bearer token (the
/// host API's `/rpc` and ticket routes).
pub async fn serve_on_with(
    ochre: Ochre,
    listener: tokio::net::TcpListener,
    extra: impl FnOnce(&str) -> axum::Router,
) -> std::io::Result<Endpoint> {
    let home = ochre.config().home.clone();
    let token = load_or_create_token(&home)?;
    let endpoint = Endpoint {
        port: listener.local_addr()?.port(),
        token: token.clone(),
        pid: std::process::id(),
        claude_bin: ochre.config().claude_binary.clone(),
        opencode_bin: ochre.config().opencode_binary.clone(),
        managed_policy: Some(ochre.managed_policy().loaded()),
    };
    // It holds the token that lets its reader do anything Ochre can.
    ochre_engine::secrets::write_private(
        &Endpoint::path(&home),
        &serde_json::to_vec_pretty(&endpoint)?,
    )?;
    ochre.set_mcp_port(endpoint.port);
    let app = axum::Router::new()
        .route("/mcp", post(post_mcp))
        .route("/api/hooks/{id}/{token}", axum::routing::any(post_hook))
        // A webhook body may be up to 1 MiB; one byte more is how a larger one is told apart.
        .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(Ctx {
            ochre,
            token: token.clone(),
        })
        .merge(extra(&token))
        .layer(axum::middleware::from_fn(used));
    tokio::spawn(async move {
        if let Err(e) = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        {
            tracing::error!(error = %e, "MCP server stopped");
        }
    });
    Ok(endpoint)
}

pub fn load_or_create_token(home: &Path) -> std::io::Result<String> {
    let path = home.join("mcp-token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim();
        if !t.is_empty() {
            return Ok(t.to_owned());
        }
    }
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    ochre_engine::secrets::write_private(&path, token.as_bytes())?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn only_an_outside_client_is_told_how_to_run_threads() {
        let (_home, ochre) = throwaway().await;
        let hello = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"});
        for (caller, told) in [
            (super::tools::Caller::Outside, true),
            (super::tools::Caller::Thread("t".into()), false),
        ] {
            let answer = super::handle_as(&ochre, &hello, &caller)
                .await
                .expect("an answer");
            assert_eq!(answer["result"]["instructions"].is_string(), told);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nobody_else_reads_the_token_the_threads_or_the_home_folder() {
        use std::os::unix::fs::PermissionsExt as _;
        let (home, ochre) = throwaway().await;
        super::serve(ochre, 0).await.expect("serves");
        let mode = |name: &str| {
            let meta = std::fs::metadata(home.path().join(name)).expect(name);
            meta.permissions().mode() & 0o777
        };
        assert_eq!(mode(""), 0o700);
        for name in [
            "endpoint.json",
            "mcp-token",
            "ochre.sqlite",
            "ochre.sqlite-wal",
        ] {
            assert_eq!(mode(name), 0o600, "{name}");
        }
    }

    #[test]
    fn instructions_fit_openclaw_cap_and_tools_are_unique() {
        assert!(super::INSTRUCTIONS.len() < 2000);
        let defs = super::tools::definitions();
        let mut names: Vec<_> = defs
            .iter()
            .map(|d| d["name"].as_str().unwrap_or_default())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), defs.len());
    }

    #[tokio::test]
    async fn environment_read_carries_the_machine_block() {
        let home = ochre_testdir::tempdir().expect("temp dir");
        let ochre = ochre_engine::Ochre::open(ochre_engine::Config {
            home: home.path().to_path_buf(),
            claude_binary: None,
            opencode_binary: None,
            gh_binary: None,
            glab_binary: None,
            mcp_port: 0,
        })
        .await
        .expect("open");
        let out = super::tools::call(&ochre, "environment_read", &serde_json::json!({}))
            .await
            .unwrap_or_default();
        let machine = &out["machine"];
        for kind in ["memory", "cpu", "io", "disk"] {
            assert!(
                ["none", "elevated", "severe"]
                    .contains(&machine["pressure"][kind].as_str().unwrap_or("")),
                "{kind}"
            );
        }
        assert!(machine["cpu_count"].as_u64().unwrap_or(0) > 0);
        assert!(machine["memory_total_gb"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(machine["memory_available_gb"].is_number());
        assert!(machine["cpu_used_percent"].is_number() || machine["cpu_used_percent"].is_null());
        assert!(machine["disk_free_gb"].is_number());
        assert!(out["preferences"].is_object());
    }

    async fn throwaway() -> (ochre_testdir::TempDir, ochre_engine::Ochre) {
        let home = ochre_testdir::tempdir().expect("temp dir");
        let ochre = ochre_engine::Ochre::open(ochre_engine::Config {
            home: home.path().to_path_buf(),
            claude_binary: None,
            opencode_binary: None,
            gh_binary: None,
            glab_binary: None,
            mcp_port: 0,
        })
        .await
        .expect("open");
        (home, ochre)
    }

    #[tokio::test]
    async fn a_proxy_pointed_at_the_port_does_not_open_mcp() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (_home, ochre) = throwaway().await;
        let endpoint = super::serve(ochre, 0).await.expect("serve");
        let (port, token) = (endpoint.port, endpoint.token.clone());
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let ask = async |head: String| {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");
            let text = format!(
                "POST /mcp HTTP/1.1\r\n{head}Authorization: Bearer {token}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{ping}",
                ping.len()
            );
            s.write_all(text.as_bytes()).await.expect("write");
            let mut out = String::new();
            s.read_to_string(&mut out).await.expect("read");
            out[9..12].to_owned()
        };
        assert_eq!(ask(format!("Host: 127.0.0.1:{port}\r\n")).await, "200");
        assert_eq!(ask(format!("Host: localhost:{port}\r\n")).await, "200");
        assert_eq!(ask("Host: hooks.example.com\r\n".into()).await, "403");
        let forwarded = format!("Host: 127.0.0.1:{port}\r\nX-Forwarded-For: 203.0.113.9\r\n");
        assert_eq!(ask(forwarded).await, "403");
    }

    #[tokio::test]
    async fn browser_tools_are_gated_by_the_browser_setting_and_the_project_override() {
        let (_home, ochre) = throwaway().await;
        let folder = ochre_testdir::tempdir().expect("temp dir");
        let project = ochre
            .create_project("", folder.path().to_str().expect("utf8"))
            .await
            .expect("project");
        let (thread, _) = ochre
            .launch_thread(ochre_engine::LaunchThread {
                project_id: project.clone(),
                title: "Browser".into(),
                provider: ochre_core::ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: ochre_core::PermissionMode::Supervised,
                prompt: None,
                delegated_from: None,
            })
            .await
            .expect("thread");
        let caller = super::tools::Caller::Thread(thread.clone());
        let ask = |name: &'static str| {
            let (ochre, caller) = (ochre.clone(), caller.clone());
            async move {
                super::tools::call_as(&ochre, name, &serde_json::json!({}), &caller)
                    .await
                    .expect_err("an error")
                    .0
            }
        };
        // On by default; with no window running, the host is what is missing.
        assert!(
            ask("preview_status")
                .await
                .starts_with("No preview automation host is available for status.")
        );
        // The Browser setting turns it off for every thread.
        let mut settings = ochre.settings();
        settings.browser.agent_access = false;
        ochre.update_settings(settings.clone()).expect("settings");
        let off = ask("preview_status").await;
        assert_eq!(
            off,
            "Browser preview tools are off for this thread. Do not retry them. To check a page, use a headless browser from the shell, such as Playwright, or curl. The user can turn on \"Agent browser access\" in Settings."
        );
        assert_eq!(ask("preview_list").await, off);
        // A project's own switch wins over the setting.
        settings
            .project_overrides
            .entry(project.to_string())
            .or_default()
            .agent_browser_access = Some(true);
        ochre.update_settings(settings.clone()).expect("settings");
        assert!(
            ask("preview_status")
                .await
                .starts_with("No preview automation host")
        );
        settings.browser.agent_access = true;
        settings
            .project_overrides
            .entry(project.to_string())
            .or_default()
            .agent_browser_access = Some(false);
        ochre.update_settings(settings).expect("settings");
        assert_eq!(ask("preview_status").await, off);
    }

    #[tokio::test]
    async fn browser_tools_belong_to_threads_only() {
        let (_home, ochre) = throwaway().await;
        let outside = super::handle(
            &ochre,
            &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await
        .expect("answer");
        let names = |v: &serde_json::Value| -> Vec<String> {
            v["result"]["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["name"].as_str().map(str::to_owned))
                .collect()
        };
        assert!(!names(&outside).iter().any(|n| n.starts_with("preview_")));
        let refused = super::tools::call(&ochre, "preview_status", &serde_json::json!({}))
            .await
            .expect_err("outside");
        assert_eq!(
            refused.0,
            "Browser preview tools are for an agent inside a thread."
        );
        let defs = super::tools::definitions();
        assert_eq!(
            defs.iter()
                .filter(|d| d["name"]
                    .as_str()
                    .is_some_and(|n| n.starts_with("preview_")))
                .count(),
            14
        );
    }

    #[tokio::test]
    async fn thread_list_leaves_side_chats_out() {
        let (_home, ochre) = throwaway().await;
        let folder = ochre_testdir::tempdir().expect("temp dir");
        let project = ochre
            .create_project("", folder.path().to_str().expect("utf8"))
            .await
            .expect("project");
        let (parent, _) = ochre
            .launch_thread(ochre_engine::LaunchThread {
                project_id: project,
                title: "Parent".into(),
                provider: ochre_core::ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: ochre_core::PermissionMode::Supervised,
                prompt: None,
                delegated_from: None,
            })
            .await
            .expect("thread");
        let side = ochre
            .start_side_chat(&parent, None, None)
            .await
            .expect("side chat");
        assert!(ochre.read_thread(&side).is_some());
        for args in [
            serde_json::json!({}),
            serde_json::json!({ "include_subagents": true }),
        ] {
            let out = super::tools::call(&ochre, "thread_list", &args)
                .await
                .unwrap_or_default();
            let listed = out.to_string();
            assert!(listed.contains(parent.as_str()), "{listed}");
            assert!(!listed.contains(side.as_str()), "{listed}");
        }
    }

    #[tokio::test]
    async fn scratch_launch_picks_its_own_project_and_refuses_a_project() {
        let (_home, ochre) = throwaway().await;
        let refused = super::tools::call(
            &ochre,
            "thread_launch",
            &serde_json::json!({ "scratch": true, "project_id": "p", "title": "t" }),
        )
        .await
        .expect_err("conflict");
        assert_eq!(
            refused.0,
            "scratch:true picks its own project and folder; omit project_id and workspace_strategy."
        );
        let refused = super::tools::call(
            &ochre,
            "thread_launch",
            &serde_json::json!({ "scratch": true, "title": "t", "workspace_strategy": { "type": "worktree" } }),
        )
        .await
        .expect_err("conflict");
        assert!(refused.0.starts_with("scratch:true picks its own project"));
        // The CLI sends the unset options as false or null; they do not conflict.
        let out = super::tools::call(
            &ochre,
            "thread_launch",
            &serde_json::json!({ "scratch": true, "project_id": null, "workspace_strategy": null, "title": "t" }),
        )
        .await
        .unwrap_or_else(|e| panic!("launch: {}", e.0));
        let thread = ochre_core::ThreadId::from(out["thread_id"].as_str().expect("thread id"));
        let view = ochre.read_thread(&thread).expect("thread");
        let folder = view.summary.thread.worktree.expect("own folder").path;
        let root = ochre.scratch_root().expect("available");
        assert!(std::path::Path::new(&folder).starts_with(&root), "{folder}");
        assert!(ochre.is_scratch_project(&view.summary.thread.project_id));
    }

    #[tokio::test]
    async fn the_scratch_project_cannot_be_deleted_through_mcp() {
        let (_home, ochre) = throwaway().await;
        let id = ochre.ensure_scratch_project().await.expect("scratch");
        let refused = super::tools::call(
            &ochre,
            "project_delete",
            &serde_json::json!({ "project_id": id }),
        )
        .await
        .expect_err("guarded");
        assert_eq!(
            refused.0,
            "\"No project\" is the built-in scratch project and cannot be deleted through MCP. The user can remove it in Settings."
        );
        assert!(ochre.list_projects().iter().any(|p| p.id == id));
    }
}
