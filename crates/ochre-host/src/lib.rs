//! The host API (ADR-020): a WebSocket at `/rpc` that speaks [`ochre_wire`], next to MCP on the
//! owner's loopback port. It shares the owner's one [`Ochre`]; nothing here has state of its own
//! beyond the tickets and each socket's [`Session`].
//!
//! Connecting takes two steps, as T3's: an authenticated `POST /api/ws-ticket` mints a ticket
//! that is good once for 30 seconds, and `GET /rpc?ticket=...` upgrades with it. The credential
//! never travels in a WebSocket URL, which browsers cannot put headers on and logs keep.

mod methods;
mod session;
mod socket;
mod terminal;
mod tickets;

pub use session::{Scopes, Session};
pub use tickets::Tickets;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{any, post};
use ochre_engine::Ochre;
use std::sync::Arc;

#[derive(Clone)]
struct Host {
    ochre: Ochre,
    /// `endpoint.json`'s token: 7.2 replaces it with paired sessions.
    token: Arc<str>,
    tickets: Tickets,
}

/// The routes to merge into the owner's server: `POST /api/ws-ticket` and `GET /rpc`.
pub fn router(ochre: Ochre, token: String) -> Router {
    let host = Host {
        ochre,
        token: token.into(),
        tickets: Tickets::default(),
    };
    Router::new()
        .route("/api/ws-ticket", post(mint_ticket))
        .route("/rpc", any(socket::upgrade))
        .with_state(host)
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

async fn mint_ticket(State(host): State<Host>, headers: HeaderMap) -> impl IntoResponse {
    if !bearer(&headers).is_some_and(|t| same(t, &host.token)) {
        return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
    }
    let ticket = host.tickets.mint(Scopes::owner());
    axum::Json(serde_json::json!({
        "ticket": ticket,
        "expires_in": tickets::TTL.as_secs(),
    }))
    .into_response()
}

#[cfg(test)]
mod tests;
