//! A saved screenshot or recording of a browser tab.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A saved screenshot or recording (T3's `DesktopPreviewRecordingArtifact`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub tab_id: String,
    pub path: std::path::PathBuf,
    pub mime_type: String,
    pub size_bytes: u64,
    pub created_at: String,
}

impl Artifact {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "tabId": self.tab_id,
            "path": self.path.display().to_string(),
            "mimeType": self.mime_type,
            "sizeBytes": self.size_bytes,
            "createdAt": self.created_at,
        })
    }
}

/// `preview_recording_start`'s answer: since when the tab is recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub since: String,
}

/// `preview_recording_stop`: the tab whose recording ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopParams {
    pub tab: String,
}
