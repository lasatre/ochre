//! The host API (ADR-020): a WebSocket at `/rpc` that speaks [`ochre_wire`], next to MCP on the
//! owner's loopback port. It shares the owner's one [`Ochre`]; nothing here has state of its own
//! beyond the tickets and each socket's [`Session`].
//!
//! Who may connect (docs/internals/04_environment-auth.md in T3): the owner's token from
//! `endpoint.json` is the owner, with every scope. Anyone else pairs: a one-time link made by the
//! owner (or an admin session) is exchanged at `POST /api/auth/pair` for a scoped session token,
//! also set as an HttpOnly cookie. Either credential mints a socket ticket at
//! `POST /api/ws-ticket`, good once for 30 seconds, and `GET /rpc?ticket=...` upgrades with it, so
//! no long-lived credential travels in a WebSocket URL.

mod auth;
pub mod local;
mod methods;
pub mod network;
mod relay;
mod session;
mod socket;
mod terminal;
mod throttle;
mod tickets;

pub use auth::pairing_allowed;
pub use ochre_wire::Scopes;
pub use session::Session;
pub use tickets::Tickets;

use axum::Router;
use ochre_engine::Ochre;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Host {
    ochre: Ochre,
    /// `endpoint.json`'s token: the owner.
    token: Arc<str>,
    tickets: Tickets,
    /// Failed pairing attempts, per client.
    throttle: Arc<throttle::Throttle>,
}

/// The routes to merge into the owner's server. The server must be started with
/// `into_make_service_with_connect_info::<SocketAddr>()` so pairing can see the peer.
pub fn router(ochre: Ochre, token: String) -> Router {
    let host = Host {
        ochre,
        token: token.into(),
        tickets: Tickets::default(),
        throttle: Arc::default(),
    };
    auth::routes()
        .route("/rpc", axum::routing::any(socket::upgrade))
        .with_state(host)
}

#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod ws_tests;
