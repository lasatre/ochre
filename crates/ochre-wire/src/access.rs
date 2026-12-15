//! What the host tells a client about who may connect: paired sessions and pairing links. Only
//! metadata: the raw secrets are returned once, when a link is created, and never stored.

use crate::scope::Scope;
use ochre_core::Millis;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub label: Option<String>,
    pub scopes: Vec<Scope>,
    pub created_at: Millis,
    pub last_seen: Millis,
    /// Set once revoked; revoked sessions are not listed.
    #[serde(default)]
    pub revoked_at: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantInfo {
    pub id: String,
    pub label: Option<String>,
    pub scopes: Vec<Scope>,
    pub created_at: Millis,
    pub expires_at: Millis,
}

/// A new pairing link's credential. The secret is shown once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedGrant {
    pub id: String,
    pub secret: String,
    pub label: Option<String>,
    pub scopes: Vec<Scope>,
    pub created_at: Millis,
    pub expires_at: Millis,
}

/// Open pairing links and live sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessList {
    pub sessions: Vec<SessionInfo>,
    pub grants: Vec<GrantInfo>,
    /// Pairing from a non-loopback address over plain HTTP is allowed (T3 refuses by default).
    #[serde(default)]
    pub allow_insecure_pairing: bool,
}

/// What `POST /api/auth/pair` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedSession {
    pub session: SessionInfo,
    /// The bearer token; browsers also get it as an HttpOnly cookie.
    pub token: String,
}

/// Where a pairing link points: the secret rides in the fragment, which browsers never send to a
/// server and proxies and access logs never see.
pub fn pairing_url(base: &str, secret: &str) -> String {
    format!("{}/pair#{secret}", base.trim_end_matches('/'))
}
