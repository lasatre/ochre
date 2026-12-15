//! The Antigravity runtime's install state, its releases and its sign-in methods.

use serde::{Deserialize, Serialize};

/// The sign-in methods (T3's `authMethod` setting), with their setting labels.
pub const AUTH_METHODS: [(&str, &str); 4] = [
    ("oauth-personal", "Google account"),
    ("oauth-business", "Gemini Enterprise"),
    ("gemini-api-key", "Gemini API key"),
    ("agent-platform", "Agent Platform (Vertex AI)"),
];

/// Signs in through Google in the browser (the others take a key or a project).
pub fn browser_method(method: &str) -> bool {
    matches!(method, "oauth-personal" | "oauth-business")
}

/// One release in the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha512: String,
}

impl Release {
    /// The install folder's name: the first 64 hex digits of the download's SHA-512.
    pub fn id(&self) -> &str {
        &self.sha512[..64]
    }
}

/// The managed runtime's installation, as setup shows it (T3's `ProviderInstallState`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    #[default]
    Idle,
    Downloading,
    Extracting,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InstallState {
    pub phase: InstallPhase,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    /// Google's current release.
    pub version: Option<String>,
    pub installed_version: Option<String>,
    pub can_remove: bool,
    pub message: Option<String>,
    /// Google publishes a runtime for this machine.
    pub supported: bool,
}

impl InstallState {
    pub fn installing(&self) -> bool {
        matches!(
            self.phase,
            InstallPhase::Downloading | InstallPhase::Extracting | InstallPhase::Verifying
        )
    }
}

/// `antigravity_release_check`: reads Google's current release (`force`, or at most hourly).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseCheck {
    #[serde(default)]
    pub force: bool,
}

/// The API key the Gemini API key and Agent Platform methods use; none when unset.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKey {
    pub key: Option<String>,
}
