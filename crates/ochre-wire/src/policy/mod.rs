//! The administrator's managed policy (T3's `apps/server/src/policy`): a machine-wide file or
//! registry value, read once at startup. A policy this build cannot fully enforce stops Ochre
//! instead of leaving it looking managed.
//!
//! What Ochre enforces: `limits.maxRuntimeMode` (permission modes), `limits.providers`
//! (allowed drivers, pinned launch settings), `limits.webhookTasks` (scheduled-task webhooks)
//! and locked or default `settings`. The limits for T3 Connect, remote clients, the preview
//! tunnel, browser cookie import, worktree layout commands, telemetry and updates parse and
//! validate, so a T3 policy loads, but have nothing to restrict in Ochre today.

mod document;
mod providers;
mod settings;

use std::sync::Arc;

pub use document::{
    Capability, EnvironmentVariable, ManagedPolicyLimits, ManagedProviderInstance,
    ManagedProviderLimits, ManagedSetting, ManagedUpdatesPolicy, PolicyClient, PolicyDocument,
    RuntimeMode, UpdatesMode, ceiling_message, denied_message, disallowed_provider_message,
    updates_message,
};
use ochre_core::{PermissionMode, ProviderKind};
pub use providers::{
    KNOWN_DRIVERS, ManagedProviders, ProviderVerdict, disallowed_reason, driver_label, driver_of,
    split_args,
};
pub use settings::{
    ManagedSettings, broadest_permission_under, list_manageable_settings, runtime_mode_of,
};

use crate::settings::Settings;

/// Why the policy cannot be used; startup stops with this message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "Ochre cannot use the managed policy at {path}: {reason}. It will not start until an administrator fixes this."
)]
pub struct PolicyError {
    pub path: String,
    pub reason: String,
}

impl PolicyError {
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

/// A loaded policy and what it makes of settings and providers. Cheap to clone.
#[derive(Clone, Debug)]
pub struct ManagedPolicy {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    /// Where the policy is read from, whether or not one exists there.
    path: String,
    document: Option<PolicyDocument>,
    settings: ManagedSettings,
    providers: ManagedProviders,
}

impl Default for ManagedPolicy {
    fn default() -> Self {
        Self::unmanaged()
    }
}

/// What clients are told: enough to explain a locked control, no values.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicySummary {
    pub organization: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub support_url: Option<String>,
    /// Dot paths into `settings.json` that users cannot change.
    pub locked_settings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_runtime_mode: Option<RuntimeMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_drivers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub locked_instance_fields: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_tasks: Option<bool>,
}

/// What an owner tells `ochre policy show` it loaded, to tell a restart is due.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LoadedPolicy {
    /// Whether any policy applies; the rest is empty without one.
    pub managed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

impl ManagedPolicy {
    pub fn loaded(&self) -> LoadedPolicy {
        LoadedPolicy {
            managed: self.is_managed(),
            source: self.is_managed().then(|| self.path().to_owned()),
            organization: self.organization().map(str::to_owned),
            fingerprint: self.fingerprint(),
        }
    }

    /// T3's `describePolicy`: what `ochre policy show` and `check` print.
    pub fn describe(&self) -> String {
        let Some(document) = self.document() else {
            return "No managed policy on this machine. Every setting belongs to the user.\n"
                .to_owned();
        };
        let mut lines = vec![format!(
            "Managed by {} ({}, fingerprint {}).",
            document.organization,
            self.path(),
            document.fingerprint()
        )];
        if let Some(url) = &document.support_url {
            lines.push(format!("Support: {url}"));
        }
        lines.push(String::new());
        let settings = document.settings.iter().flatten().collect::<Vec<_>>();
        lines.push(
            if settings.is_empty() {
                "No managed settings."
            } else {
                "Settings:"
            }
            .to_owned(),
        );
        for (path, setting) in settings {
            lines.push(format!(
                "  {path} = {} ({})",
                setting.value,
                if setting.locked { "locked" } else { "default" }
            ));
        }
        if let Some(limits) = &document.limits {
            lines.push(String::new());
            lines.push("Limits:".to_owned());
            lines.push(serde_json::to_string_pretty(limits).unwrap_or_default());
        }
        format!("{}\n", lines.join("\n"))
    }

    pub fn unmanaged() -> Self {
        Self {
            inner: Arc::new(Inner {
                path: String::new(),
                document: None,
                settings: ManagedSettings::unmanaged(),
                providers: ManagedProviders::unmanaged(),
            }),
        }
    }

    /// Builds the policy from a decoded document; fails when it cannot be enforced.
    pub fn from_document(
        path: &str,
        document: Option<PolicyDocument>,
    ) -> Result<Self, PolicyError> {
        let Some(document) = document else {
            return Ok(Self {
                inner: Arc::new(Inner {
                    path: path.to_owned(),
                    ..Inner::unmanaged_parts()
                }),
            });
        };
        let max_mode = document.limits.as_ref().and_then(|l| l.max_runtime_mode);
        let settings =
            ManagedSettings::make(&document.settings.clone().unwrap_or_default(), max_mode)
                .map_err(|reason| PolicyError::new(path, reason))?;
        // A ceiling alone also shapes providers: their launch configuration becomes the
        // administrator's.
        let provider_limits = document.limits.as_ref().and_then(|l| l.providers.clone());
        let providers = if provider_limits.is_none() && max_mode.is_none() {
            ManagedProviders::unmanaged()
        } else {
            ManagedProviders::make(&provider_limits.unwrap_or_default(), max_mode)
                .map_err(|reason| PolicyError::new(path, reason))?
        };
        Ok(Self {
            inner: Arc::new(Inner {
                path: path.to_owned(),
                document: Some(document),
                settings,
                providers,
            }),
        })
    }

    pub fn path(&self) -> &str {
        &self.inner.path
    }

    pub fn document(&self) -> Option<&PolicyDocument> {
        self.inner.document.as_ref()
    }

    pub fn is_managed(&self) -> bool {
        self.inner.document.is_some()
    }

    pub fn organization(&self) -> Option<&str> {
        self.inner
            .document
            .as_ref()
            .map(|d| d.organization.as_str())
    }

    pub fn support_url(&self) -> Option<&str> {
        self.inner
            .document
            .as_ref()
            .and_then(|d| d.support_url.as_deref())
    }

    pub fn fingerprint(&self) -> Option<String> {
        self.inner
            .document
            .as_ref()
            .map(PolicyDocument::fingerprint)
    }

    pub fn max_runtime_mode(&self) -> Option<RuntimeMode> {
        self.inner
            .document
            .as_ref()
            .and_then(|d| d.limits.as_ref())
            .and_then(|l| l.max_runtime_mode)
    }

    pub fn providers(&self) -> &ManagedProviders {
        &self.inner.providers
    }

    pub fn managed_settings(&self) -> &ManagedSettings {
        &self.inner.settings
    }

    /// The settings paths users cannot change.
    pub fn locked_settings(&self) -> &[String] {
        &self.inner.settings.locked_paths
    }

    /// Whether `path` is locked itself, sits inside a locked setting, or contains one (T3's
    /// `isManagedSettingPath`).
    pub fn is_locked(&self, path: &str) -> bool {
        self.locked_settings().iter().any(|locked| {
            locked == path
                || locked.starts_with(&format!("{path}."))
                || path.starts_with(&format!("{locked}."))
        })
    }

    /// The organization that locks `path`, for the "Managed by" tooltip.
    pub fn locked_by(&self, path: &str) -> Option<&str> {
        self.is_locked(path).then(|| self.organization()).flatten()
    }

    /// The organization whose policy switches `capability` off.
    pub fn denied_by(&self, capability: Capability) -> Option<&str> {
        self.inner.document.as_ref()?.denied_by(capability)
    }

    /// Why `capability` is unavailable, in T3's words, or `None` when it is allowed.
    pub fn capability_denial(&self, capability: Capability) -> Option<String> {
        self.denied_by(capability)
            .map(|org| denied_message(org, capability.label()))
    }

    /// Why `mode` is not allowed, or `None` (T3's `managedRuntimeModeDenial`).
    pub fn permission_denial(&self, mode: PermissionMode) -> Option<String> {
        let ceiling = self.max_runtime_mode()?;
        runtime_mode_of(mode)
            .above(ceiling)
            .then(|| ceiling_message(self.organization().unwrap_or("Your organization"), ceiling))
    }

    /// `mode` when the policy allows it, else the broadest allowed mode.
    pub fn clamp_permission(&self, mode: PermissionMode) -> PermissionMode {
        match self.max_runtime_mode() {
            Some(ceiling) if runtime_mode_of(mode).above(ceiling) => {
                broadest_permission_under(ceiling)
            }
            _ => mode,
        }
    }

    /// Why the policy keeps `kind` from running, in T3's words.
    pub fn provider_denial(&self, kind: ProviderKind) -> Option<String> {
        disallowed_reason(&self.inner.providers, self.organization(), kind)
    }

    /// The user's stored settings with the policy's locks and pins laid over them.
    pub fn effective(&self, stored: &Settings) -> Settings {
        let locked = self.inner.settings.apply_locks(stored);
        self.inner.providers.apply_limits(&locked)
    }

    /// Fills policy defaults into a parsed settings file.
    pub fn with_defaults(&self, persisted: serde_json::Value) -> serde_json::Value {
        self.inner.settings.with_defaults(persisted)
    }

    /// Vets a write: `current` is what is stored, `effective` what the client was shown, `next`
    /// what it sends. Returns what to store.
    pub fn vet_write(
        &self,
        current: &Settings,
        effective: &Settings,
        next: &Settings,
    ) -> Result<Settings, String> {
        let org = self.organization().unwrap_or("Your organization");
        let after_providers = self
            .inner
            .providers
            .vet_write(current, effective, next)
            .map_err(|verdict| match verdict {
                ProviderVerdict::Locked(path) => locked_message(&path, org),
                ProviderVerdict::Disallowed(label) => {
                    disallowed_provider_message(self.organization(), &label)
                }
            })?;
        self.inner
            .settings
            .vet_write(current, &after_providers)
            .map_err(|path| locked_message(&path, org))
    }

    pub fn summary(&self) -> Option<PolicySummary> {
        let document = self.inner.document.as_ref()?;
        let limits = document.limits.as_ref();
        Some(PolicySummary {
            organization: document.organization.clone(),
            support_url: document.support_url.clone(),
            locked_settings: self.locked_settings().to_vec(),
            max_runtime_mode: limits.and_then(|l| l.max_runtime_mode),
            allowed_drivers: limits
                .and_then(|l| l.providers.as_ref())
                .and_then(|p| p.allowed_drivers.clone()),
            locked_instance_fields: self.inner.providers.locked_instance_fields(),
            webhook_tasks: limits.and_then(|l| l.webhook_tasks),
        })
    }
}

impl Inner {
    fn unmanaged_parts() -> Self {
        Self {
            path: String::new(),
            document: None,
            settings: ManagedSettings::unmanaged(),
            providers: ManagedProviders::unmanaged(),
        }
    }
}

/// T3's `ServerSettingsError` for a write to a locked path.
pub fn locked_message(path: &str, organization: &str) -> String {
    format!("{path} is managed by {organization} and cannot be changed.")
}
