use crate::Host;
use crate::methods::{access_error, now_ms};
use axum::Json;
use axum::Router;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ochre_engine::access::SESSION_IDLE_MS;
use ochre_wire::{CreateGrantParams, PairParams, Scope, Scopes, WireError};
use serde_json::json;
use std::net::SocketAddr;

const BODY_WITHIN: std::time::Duration = std::time::Duration::from_secs(15);

pub const COOKIE: &str = "ochre_session";

/// Who a request is.
pub(crate) struct Principal {
    pub scopes: Scopes,
    /// The paired session, `None` for the owner.
    pub session_id: Option<String>,
}

impl Principal {
    fn of(session: ochre_wire::SessionInfo) -> Self {
        Self {
            scopes: Scopes::only(session.scopes).without_owner(),
            session_id: Some(session.id),
        }
    }
}

/// Equal strings, in time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn direct(headers: &HeaderMap) -> bool {
    ochre_engine::access::came_directly(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        headers.keys().map(header::HeaderName::as_str),
    )
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(&format!("{COOKIE}=")))
}

impl Host {
    /// The owner's token (only on the owner's own port, straight from this machine), a paired
    /// session's bearer token, or a browser's cookie with its page's key.
    pub(crate) fn principal(&self, headers: &HeaderMap) -> Option<Principal> {
        let access = self.ochre.access();
        let Some(token) = bearer(headers) else {
            let key = headers.get(ochre_wire::PAGE_KEY_HEADER)?.to_str().ok()?;
            let session = access.authenticate_page(now_ms(), cookie(headers)?, key)?;
            return Some(Principal::of(session));
        };
        if self.owner_token.as_deref().is_some_and(|t| same(token, t)) && direct(headers) {
            return Some(Principal {
                scopes: Scopes::owner(),
                session_id: None,
            });
        }
        Some(Principal::of(access.authenticate(now_ms(), token)?))
    }
}

fn denied() -> Response {
    (StatusCode::UNAUTHORIZED, "sign in first").into_response()
}

fn error(status: StatusCode, e: WireError) -> Response {
    (status, Json(e)).into_response()
}

fn status_of(e: &WireError) -> StatusCode {
    match e.code.as_str() {
        "forbidden" => StatusCode::FORBIDDEN,
        "not-found" => StatusCode::NOT_FOUND,
        "not-saved" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

/// Whether a request may carry a credential over the connection it came by: from this machine, or
/// from a proxy on it (a tunnel, `tailscale serve`) unless that says the client used `http`.
/// Ochre itself speaks only plain HTTP, so any other peer would send a session across the network
/// for all to read; that takes the owner's word (`ochre auth insecure on`). HTTPS through
/// Tailscale or a tunnel is the supported way.
pub fn transport_allowed(
    peer: std::net::IpAddr,
    forwarded_proto: Option<&str>,
    opted_in: bool,
) -> bool {
    opted_in
        || (peer.is_loopback()
            && !forwarded_proto.is_some_and(|p| p.trim().eq_ignore_ascii_case("http")))
}

/// Keeps [`transport_allowed`] on everything that takes a credential. The pages and the descriptor
/// stay readable, so a browser can be told why.
pub(crate) async fn transport(
    State(host): State<Host>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = request.uri().path();
    let guarded = path == "/rpc" || path.starts_with("/api/");
    let signing_in = path.starts_with("/api/auth/");
    let forwarded = request
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    let opted_in = host.ochre.access().allow_insecure_pairing();
    if guarded && !transport_allowed(peer.ip(), forwarded, opted_in) {
        return error(
            StatusCode::FORBIDDEN,
            WireError::new(
                "insecure",
                "other devices reach Ochre over HTTPS only (Tailscale HTTPS or a tunnel); on a network you trust, allow plain HTTP with `ochre auth insecure on`",
            ),
        );
    }
    if !signing_in {
        return next.run(request).await;
    }
    // These take a small body before they know who asks; one that trickles in ends here.
    match tokio::time::timeout(BODY_WITHIN, next.run(request)).await {
        Ok(response) => response,
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

/// Who a request says it is, for the pairing brake: the client behind a local proxy when the
/// proxy names it (Tailscale appends to `X-Forwarded-For`, Cloudflare sets `CF-Connecting-IP`),
/// else the peer.
fn client_key(peer: std::net::IpAddr, headers: &HeaderMap) -> String {
    if peer.is_loopback() {
        let named = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .or_else(|| {
                headers
                    .get("x-forwarded-for")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.rsplit(',').next())
                    .map(str::trim)
            })
            .filter(|v| !v.is_empty() && v.len() <= 64);
        if let Some(named) = named {
            return named.to_owned();
        }
    }
    peer.to_string()
}

async fn pair(
    State(host): State<Host>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(params): Json<PairParams>,
) -> Response {
    let forwarded = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    let access = host.ochre.access();
    let client = client_key(peer.ip(), &headers);
    // A good link pairs however many bad ones were tried: the secret is 192 random bits, so
    // holding one back guards nothing and would let anyone who has the address lock pairing.
    let tried = access.exchange(
        now_ms(),
        &params.secret,
        params.label,
        params.scopes.as_deref(),
    );
    if tried.is_err()
        && let Err(wait) = host.throttle.check(&client, std::time::Instant::now())
    {
        let mut response = error(
            StatusCode::TOO_MANY_REQUESTS,
            WireError::new(
                "too-many-attempts",
                "too many failed pairing attempts; wait a minute and try again",
            ),
        );
        if let Ok(v) = HeaderValue::from_str(&wait.as_secs().max(1).to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return response;
    }
    let paired = match tried {
        Ok(p) => p,
        Err(e) => {
            host.throttle.failed(&client, std::time::Instant::now());
            let e = access_error(e);
            return error(status_of(&e), e);
        }
    };
    host.throttle.succeeded(&client);
    let secure = forwarded.is_some_and(|p| p.eq_ignore_ascii_case("https"));
    let cookie = format!(
        "{COOKIE}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        paired.cookie,
        SESSION_IDLE_MS / 1000,
        if secure { "; Secure" } else { "" }
    );
    let mut response = Json(paired).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn who(State(host): State<Host>, headers: HeaderMap) -> Response {
    let Some(p) = host.principal(&headers) else {
        return denied();
    };
    Json(json!({
        "home_id": host.ochre.reach().home_id(),
        "owner": p.session_id.is_none(),
        "session_id": p.session_id,
        "scopes": p.scopes.iter().collect::<Vec<_>>(),
        // A page's first frame, painted before its link is up, looks like the desktop.
        "opening": p.scopes.allows(Scope::Read).then(|| ochre_wire::Slices::opening(
            &host.ochre.settings(),
            p.scopes.allows(Scope::Admin),
            &host.ochre.custom_themes(),
        )),
    }))
    .into_response()
}

async fn mint_ticket(State(host): State<Host>, headers: HeaderMap) -> Response {
    let Some(p) = host.principal(&headers) else {
        return denied();
    };
    let ticket = host.tickets.mint(p.scopes, p.session_id.clone());
    // Whose ticket it is, so a page that keeps a copy of its lists knows whose copy they are.
    Json(json!({
        "ticket": ticket,
        "expires_in": crate::tickets::TTL.as_secs(),
        "home_id": host.ochre.reach().home_id(),
        "session_id": p.session_id,
    }))
    .into_response()
}

/// Ends the session that asks (a browser's "Sign out") and takes its cookie back. The cookie goes
/// even when the session was already over.
async fn sign_out(State(host): State<Host>, headers: HeaderMap) -> Response {
    if let Some(id) = host.principal(&headers).and_then(|p| p.session_id) {
        let _ = host.ochre.access().revoke_session(now_ms(), &id);
    }
    let mut response = Json(json!({})).into_response();
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"
    )) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// The principal, if it holds `admin`.
fn admin(host: &Host, headers: &HeaderMap) -> Result<Principal, Box<Response>> {
    let p = host.principal(headers).ok_or_else(|| Box::new(denied()))?;
    if p.scopes.allows(Scope::Admin) {
        Ok(p)
    } else {
        Err(Box::new(error(
            StatusCode::FORBIDDEN,
            WireError::new("forbidden", "this needs the admin scope"),
        )))
    }
}

async fn list(State(host): State<Host>, headers: HeaderMap) -> Response {
    match admin(&host, &headers) {
        Ok(_) => Json(host.ochre.access().list(now_ms())).into_response(),
        Err(r) => *r,
    }
}

async fn create_grant(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(params): Json<CreateGrantParams>,
) -> Response {
    let p = match admin(&host, &headers) {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match host
        .ochre
        .access()
        .create_grant(now_ms(), &p.scopes, params.label, &params.scopes)
    {
        Ok(created) => Json(created).into_response(),
        Err(e) => {
            let e = access_error(e);
            error(status_of(&e), e)
        }
    }
}

async fn revoke_session(
    State(host): State<Host>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = admin(&host, &headers) {
        return *r;
    }
    match host.ochre.access().revoke_session(now_ms(), &id) {
        Ok(()) => Json(json!({})).into_response(),
        Err(e) => {
            let e = access_error(e);
            error(status_of(&e), e)
        }
    }
}

async fn revoke_others(State(host): State<Host>, headers: HeaderMap) -> Response {
    let p = match admin(&host, &headers) {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match host
        .ochre
        .access()
        .revoke_other_sessions(now_ms(), p.session_id.as_deref())
    {
        Ok(ended) => Json(json!({ "revoked": ended })).into_response(),
        Err(e) => {
            let e = access_error(e);
            error(status_of(&e), e)
        }
    }
}

async fn insecure_pairing(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(params): Json<serde_json::Value>,
) -> Response {
    if let Err(r) = local_owner(&host, &headers) {
        return *r;
    }
    let allow = params["allow"].as_bool().unwrap_or(false);
    match host.ochre.set_allow_insecure(allow) {
        Ok(()) => Json(json!({ "allow_insecure_pairing": allow })).into_response(),
        Err(e) => {
            let e = access_error(e);
            error(status_of(&e), e)
        }
    }
}

async fn revoke_grant(
    State(host): State<Host>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = admin(&host, &headers) {
        return *r;
    }
    match host.ochre.access().revoke_grant(now_ms(), &id) {
        Ok(()) => Json(json!({})).into_response(),
        Err(e) => {
            let e = access_error(e);
            error(status_of(&e), e)
        }
    }
}

/// Where a pairing link lands: its script reads the secret from the fragment (never sent to a
/// server or logged), exchanges it and goes on to the browser client.
async fn pair_page(headers: HeaderMap) -> Response {
    crate::web::page(include_str!("pair.html"), &headers)
}

async fn pair_script() -> Response {
    crate::web::script(include_str!("pair.js"))
}

/// Who a probe sees: only this Ochre's data folder answers with its id, so another app or another
/// Ochre on a Serve port or a tunnel's name is told apart before any credential goes there.
///
/// Anyone with the address reads this, so it holds what a person needs to tell their computers
/// apart and no more: the rest of [`ochre_wire::machine::About`] comes after pairing.
async fn environment(State(host): State<Host>) -> Response {
    let about = host.ochre.about();
    Json(json!({
        "name": "Ochre",
        "label": about.label,
        "os": about.os,
        "home_id": host.ochre.reach().home_id(),
        // The browser client's loader reads this before it has a credential: over plain HTTP from
        // another machine it runs only when the owner opted in (`ochre auth insecure on`).
        "allow_insecure": host.ochre.access().allow_insecure_pairing(),
    }))
    .into_response()
}

/// The owner, whom [`Host::principal`] only knows on this machine: network exposure is decided
/// where the process runs, not by a paired device (T3: "must be controlled where the server
/// process is launched").
fn local_owner(host: &Host, headers: &HeaderMap) -> Result<(), Box<Response>> {
    let p = host.principal(headers).ok_or_else(|| Box::new(denied()))?;
    if p.session_id.is_some() {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            WireError::new(
                "forbidden",
                "network settings are changed on this machine by its owner",
            ),
        )));
    }
    Ok(())
}

async fn network_view(State(host): State<Host>, headers: HeaderMap) -> Response {
    match local_owner(&host, &headers) {
        Ok(()) => Json(host.ochre.reach().view()).into_response(),
        Err(r) => *r,
    }
}

async fn network_change(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(patch): Json<ochre_engine::reach::Patch>,
) -> Response {
    if let Err(r) = local_owner(&host, &headers) {
        return *r;
    }
    let reach = host.ochre.reach();
    if let Err(message) = reach.apply(patch) {
        return error(StatusCode::BAD_REQUEST, WireError::new("invalid", message));
    }
    // The listeners follow the settings a moment later; answer with what they settled on.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let status = reach.status();
        let wanted: Vec<_> = reach.wanted_addresses().iter().map(|c| c.ip).collect();
        let bound: Vec<_> = status.listening.iter().map(|l| l.ip).collect();
        let mut sorted = wanted.clone();
        sorted.sort();
        let mut have = bound;
        have.sort();
        if sorted == have || status.network_error.is_some() || std::time::Instant::now() > deadline
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Json(reach.view()).into_response()
}

pub(crate) fn routes() -> Router<Host> {
    Router::new()
        .route("/.well-known/ochre/environment", get(environment))
        .route("/api/network", get(network_view).post(network_change))
        .route("/api/ws-ticket", post(mint_ticket))
        .route("/api/auth/pair", post(pair))
        .route("/api/auth/session", get(who))
        .route("/api/auth/sign-out", post(sign_out))
        .route("/api/auth/access", get(list))
        .route("/api/auth/grants", post(create_grant))
        .route("/api/auth/sessions/{id}/revoke", post(revoke_session))
        .route("/api/auth/grants/{id}/revoke", post(revoke_grant))
        .route("/api/auth/revoke-others", post(revoke_others))
        .route("/api/auth/insecure-pairing", post(insecure_pairing))
        .route("/pair", get(pair_page))
        .route("/pair.js", get(pair_script))
}
