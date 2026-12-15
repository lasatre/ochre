//! Provider CLI health and update shapes.

use ochre_core::{Millis, ProviderKind};
use serde::{Deserialize, Serialize};

/// A provider CLI's health, from [`Ochre::provider_status`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub provider: ProviderKind,
    pub enabled: bool,
    /// Ochre has an adapter for it.
    pub supported: bool,
    pub installed: bool,
    pub version: Option<String>,
    /// The executable that would be launched.
    pub binary: String,
    /// Why it is not ready, when it is not.
    pub message: Option<String>,
    /// Installed, but its CLI is signed out (T3's "Not authenticated").
    pub needs_sign_in: bool,
    pub checked_at: Millis,
}

/// A newer version of a provider CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUpdate {
    pub current: String,
    pub latest: String,
    /// What running the update does, as typed.
    pub command: String,
}

/// `provider_status`: one provider's health, from the cache unless `refresh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusParams {
    pub kind: ProviderKind,
    #[serde(default)]
    pub refresh: bool,
}

/// `provider_update_check`: whether a newer version exists; `force` skips the check interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub kind: ProviderKind,
    #[serde(default)]
    pub force: bool,
}

/// `provider_update_check`'s answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFound {
    pub update: Option<ProviderUpdate>,
}

/// `provider_update_run`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRun {
    pub kind: ProviderKind,
}
