//! When the model manifest is looked at again (T3's `ProviderRegistry` and drivers): with every
//! provider check, when someone opens a model picker, when they press Refresh, after a provider
//! update, and on a timer for an owner nobody has a window on. "Provider update checks" turns all
//! of it off, a managed policy's value for that setting included.
//!
//! A new manifest changes what pickers offer and what a thread without a model is given. It never
//! moves a conversation: a thread keeps the model id it has (`claude_default.rs`), an alias such as
//! `opus` goes to Claude Code as typed, and a running session keeps the manifest it started with.

use super::{Ochre, Update, provider};
use crate::model_manifest::{Manifest, Refresh, Source};
use crate::models::{ModelInfo, UpdateRequired};
use ochre_core::ProviderKind;
use std::sync::Arc;
use std::time::Duration;

const TIMER: Duration = Duration::from_secs(15 * 60);
/// The providers the manifest says something about.
const LISTED: [ProviderKind; 3] = [
    ProviderKind::ClaudeCode,
    ProviderKind::Codex,
    ProviderKind::Antigravity,
];

impl Ochre {
    pub fn model_manifest(&self) -> Arc<Manifest> {
        self.inner.model_manifest.current()
    }

    /// Turns the download on. Until then the built-in manifest and the home's copy are all there is.
    pub fn use_model_manifest(&self, source: Source) {
        let off = source == Source::Off;
        self.inner.model_manifest.set_source(source);
        if off {
            return;
        }
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            loop {
                if LISTED
                    .iter()
                    .any(|kind| ochre.settings().provider(*kind).enabled)
                {
                    ochre.refresh_models(Refresh::Due).await;
                }
                tokio::time::sleep(TIMER).await;
            }
        });
    }

    /// Fetches the manifest when it is due, and tells every client when it changed.
    pub async fn refresh_models(&self, how: Refresh) -> bool {
        let changed = self
            .inner
            .model_manifest
            .refresh(how, provider::now_ms(), || {
                self.settings().provider_update_checks
            })
            .await;
        if changed {
            // A new model usually ships with the CLI release that has it.
            self.inner
                .latest_versions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            let _ = self.inner.updates.send(Update::Catalog);
        }
        changed
    }

    /// [`Self::refresh_models`] without waiting for the network.
    pub fn refresh_models_soon(&self, how: Refresh) {
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            ochre.refresh_models(how).await;
        });
    }

    pub(super) fn refresh_models_in_background(&self, kind: ProviderKind) {
        if LISTED.contains(&kind) && self.settings().provider(kind).enabled {
            self.refresh_models_soon(Refresh::Due);
        }
    }

    /// The version its last check found, for a provider the manifest knows.
    pub(super) fn model_manifest_version(&self, kind: ProviderKind) -> Option<String> {
        if !LISTED.contains(&kind) {
            return None;
        }
        self.inner
            .provider_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&kind)
            .and_then(|s| s.version.as_deref())
            .and_then(crate::provider_updates::parse_current)
    }

    /// Claude's models for the installed Claude Code.
    pub(super) fn claude_models(&self) -> Vec<ModelInfo> {
        crate::models::claude_catalog(
            &self.model_manifest(),
            self.model_manifest_version(ProviderKind::ClaudeCode)
                .as_deref(),
            provider::now_ms(),
        )
    }

    /// The current models a newer CLI would add to `listed`.
    pub(super) fn update_required(
        &self,
        kind: ProviderKind,
        listed: &[ModelInfo],
    ) -> Vec<UpdateRequired> {
        // Before Codex answers with its list, every model would look missing.
        if listed.is_empty() || kind == ProviderKind::Antigravity {
            return vec![];
        }
        self.model_manifest()
            .catalog(kind)
            .map(|known| {
                crate::models::update_required(
                    known,
                    self.model_manifest_version(kind).as_deref(),
                    listed,
                )
            })
            .unwrap_or_default()
    }
}
