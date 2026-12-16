//! In-app triage over the wire.

use serde::{Deserialize, Serialize};

/// The client that asked for in-app triage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageClient {
    pub label: Option<String>,
    pub app_version: Option<String>,
    pub os: Option<String>,
}

impl TriageClient {
    /// T3's `describeClient`: "Ochre desktop version 0.1.0 on windows".
    pub fn describe(&self) -> String {
        [
            Some(
                self.label
                    .clone()
                    .unwrap_or_else(|| "an unknown client".to_owned()),
            ),
            self.app_version.as_ref().map(|v| format!("version {v}")),
            self.os.as_ref().map(|os| format!("on {os}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
    }
}

/// What the host prepared: the text for the composer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triaged {
    pub prompt: String,
}

/// This build's version; its release tag is `v<VERSION>`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
