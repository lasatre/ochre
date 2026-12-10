use crate::Host;
use crate::methods::{access_error, now_ms};
use axum::Json;
use axum::Router;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use ochre_engine::access::SESSION_IDLE_MS;
use ochre_wire::{CreateGrantParams, PairParams, Scope, Scopes, WireError};
use serde_json::json;
use std::net::SocketAddr;

pub const COOKIE: &str = "ochre_session";

/// Who a request is.
pub(crate) struct Principal {
    pub scopes: Scopes,
    /// The paired session, `None` for the owner.
    pub session_id: Option<String>,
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

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(&format!("{COOKIE}=")))
}

impl Host {
    /// The owner's token, a paired session's bearer token, or its cookie.
    pub(crate) fn principal(&self, headers: &HeaderMap) -> Option<Principal> {
        let token = bearer(headers).or_else(|| cookie(headers))?;
        if same(token, &self.token) {
            return Some(Principal {
                scopes: Scopes::owner(),
                session_id: None,
            });
        }
        let session = self.ochre.access().authenticate(now_ms(), token)?;
        Some(Principal {
            scopes: Scopes::only(session.scopes),
            session_id: Some(session.id),
        })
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
        _ => StatusCode::BAD_REQUEST,
    }
}

/// T3's never-downgrade rule: a pairing link is not redeemed from another machine over plain
/// HTTP unless the owner chose to allow it. A peer on this machine is fine, as is a reverse proxy
/// on it (a tunnel or `tailscale serve`) as long as it does not say the client used `http`.
pub fn pairing_allowed(
    peer_is_loopback: bool,
    forwarded_proto: Option<&str>,
    opted_in: bool,
) -> bool {
    if opted_in {
        return true;
    }
    peer_is_loopback && !forwarded_proto.is_some_and(|p| p.eq_ignore_ascii_case("http"))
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
    if !pairing_allowed(
        peer.ip().is_loopback(),
        forwarded,
        access.allow_insecure_pairing(),
    ) {
        return error(
            StatusCode::FORBIDDEN,
            WireError::new(
                "forbidden",
                "pairing over plain HTTP from another machine is off; use HTTPS, or allow it with `ochre auth insecure on`",
            ),
        );
    }
    let paired = match access.exchange(
        now_ms(),
        &params.secret,
        params.label,
        params.scopes.as_deref(),
    ) {
        Ok(p) => p,
        Err(e) => {
            let e = access_error(e);
            return error(status_of(&e), e);
        }
    };
    let secure = forwarded.is_some_and(|p| p.eq_ignore_ascii_case("https"));
    let cookie = format!(
        "{COOKIE}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        paired.token,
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
        "owner": p.session_id.is_none(),
        "session_id": p.session_id,
        "scopes": p.scopes.iter().collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn mint_ticket(State(host): State<Host>, headers: HeaderMap) -> Response {
    let Some(p) = host.principal(&headers) else {
        return denied();
    };
    let ticket = host.tickets.mint(p.scopes, p.session_id);
    Json(json!({ "ticket": ticket, "expires_in": crate::tickets::TTL.as_secs() })).into_response()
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
    let ended = host
        .ochre
        .access()
        .revoke_other_sessions(now_ms(), p.session_id.as_deref());
    Json(json!({ "revoked": ended })).into_response()
}

async fn insecure_pairing(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(params): Json<serde_json::Value>,
) -> Response {
    if let Err(r) = admin(&host, &headers) {
        return *r;
    }
    let allow = params["allow"].as_bool().unwrap_or(false);
    host.ochre.access().set_allow_insecure_pairing(allow);
    Json(json!({ "allow_insecure_pairing": allow })).into_response()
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

/// Where a pairing link lands until the browser client (7.4) exists: it reads the secret from the
/// fragment (never sent to a server or logged), exchanges it and says so.
async fn pair_page() -> Html<&'static str> {
    Html(include_str!("pair.html"))
}

pub(crate) fn routes() -> Router<Host> {
    Router::new()
        .route("/api/ws-ticket", post(mint_ticket))
        .route("/api/auth/pair", post(pair))
        .route("/api/auth/session", get(who))
        .route("/api/auth/access", get(list))
        .route("/api/auth/grants", post(create_grant))
        .route("/api/auth/sessions/{id}/revoke", post(revoke_session))
        .route("/api/auth/grants/{id}/revoke", post(revoke_grant))
        .route("/api/auth/revoke-others", post(revoke_others))
        .route("/api/auth/insecure-pairing", post(insecure_pairing))
        .route("/pair", get(pair_page))
}
