//! The host API (ADR-020): a WebSocket at `/rpc` that speaks [`ochre_wire`], next to MCP on the
//! owner's loopback port. It shares the owner's one [`Ochre`]; nothing here has state of its own
//! beyond the tickets, the answers to keyed requests and each socket's [`Session`].
//!
//! Who may connect (docs/internals/04_environment-auth.md in T3): the owner's token from
//! `endpoint.json` is the owner, with every scope, on the owner's port only. Anyone else pairs: a one-time link made by the
//! owner (or an admin session) is exchanged at `POST /api/auth/pair` for a scoped session token,
//! also set as an HttpOnly cookie. Either credential mints a socket ticket at
//! `POST /api/ws-ticket`, good once for 30 seconds, and `GET /rpc?ticket=...` upgrades with it, so
//! no long-lived credential travels in a WebSocket URL.

mod answers;
mod auth;
mod files;
pub mod local;
mod media_files;
mod methods;
mod named;
pub mod network;
mod redact;
mod relay;
mod session;
mod socket;
mod terminal;
mod throttle;
mod tickets;
pub mod web;

pub use auth::transport_allowed;
pub use ochre_wire::Scopes;
pub use session::Session;
pub use tickets::Tickets;

use axum::Router;
use ochre_engine::Ochre;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Host {
    ochre: Ochre,
    /// `endpoint.json`'s token, on the owner's own port alone. The listeners a tunnel, Tailscale
    /// or the network reach have none, so there it opens nothing, whoever presents it.
    owner_token: Option<Arc<str>>,
    tickets: Tickets,
    /// Failed pairing attempts, per client.
    throttle: Arc<throttle::Throttle>,
    /// What keyed requests were answered, for clients that ask again on another socket.
    answers: Arc<answers::Answers>,
    /// The browser client's files, when there are any to serve.
    web: Option<Arc<std::path::Path>>,
}

/// The routes to merge into the owner's server, which listens on this machine's loopback for its
/// window, CLI and agents; nothing may forward to it, `ochre over-ssh` included (see [`network_router`]). The server must be started with
/// `into_make_service_with_connect_info::<SocketAddr>()` so pairing can see the peer.
pub fn router(ochre: Ochre, token: String) -> Router {
    router_with_web(ochre, token, None)
}

/// [`router`] that also serves the browser client from `web` (a folder `dev/web-build.sh` made;
/// see [`web::locate`]). Without one, `GET /` says this build has no browser client.
pub fn router_with_web(ochre: Ochre, token: String, web: Option<std::path::PathBuf>) -> Router {
    build(ochre, Some(token.into()), web)
}

/// The routes of the listeners other machines can reach ([`network::start`]), directly or through
/// a proxy on this one: the same routes, for paired sessions only. Its tickets are its own, so one
/// the owner's token bought on the owner's port opens nothing here.
pub fn network_router(ochre: Ochre, web: Option<std::path::PathBuf>) -> Router {
    build(ochre, None, web)
}

fn build(ochre: Ochre, owner_token: Option<Arc<str>>, web: Option<std::path::PathBuf>) -> Router {
    let host = Host {
        ochre,
        owner_token,
        tickets: Tickets::default(),
        throttle: Arc::default(),
        answers: Arc::default(),
        web: web.map(Into::into),
    };
    auth::routes()
        .merge(web::routes())
        .merge(files::routes())
        .route("/rpc", axum::routing::any(socket::upgrade))
        .layer(axum::middleware::from_fn(web::same_origin))
        .layer(axum::middleware::from_fn_with_state(
            host.clone(),
            auth::transport,
        ))
        .with_state(host)
}

#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod machines_ssh_tests;
#[cfg(test)]
mod machines_tests;
#[cfg(test)]
mod remote_tests;
#[cfg(test)]
mod sec_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod web_tests;
#[cfg(test)]
mod ws_tests;
