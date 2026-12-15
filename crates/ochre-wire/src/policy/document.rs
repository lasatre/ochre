//! The policy file's schema (T3's `packages/contracts/src/managedPolicy.ts`). Decoded with
//! unknown keys rejected: a key this build does not know might be a restriction it cannot
//! enforce, and starting anyway would look managed without being managed.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

fn trimmed_non_empty<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(serde::de::Error::custom("expected a non-empty string"));
    }
    Ok(text.to_owned())
}

fn optional_trimmed<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    trimmed_non_empty(d).map(Some)
}

fn https_url<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let text = trimmed_non_empty(d)?;
    let rest = text
        .get(..8)
        .filter(|head| head.eq_ignore_ascii_case("https://"))
        .map(|_| &text[8..]);
    match rest {
        Some(rest)
            if rest
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && c != '/') =>
        {
            Ok(Some(text))
        }
        _ => Err(serde::de::Error::custom("expected an https URL")),
    }
}

fn env_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = trimmed_non_empty(d)?;
    let ok = name.len() <= 128
        && name
            .chars()
            .enumerate()
            .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()));
    if ok {
        Ok(name)
    } else {
        Err(serde::de::Error::custom(
            "expected an environment variable name",
        ))
    }
}

fn non_empty_list<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let list = Vec::<T>::deserialize(d)?;
    if list.is_empty() {
        return Err(serde::de::Error::custom("expected at least one entry"));
    }
    Ok(Some(list))
}

/// Only `1` is a schema this build knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SchemaVersion(u32);

impl Default for SchemaVersion {
    fn default() -> Self {
        Self(1)
    }
}

impl<'de> Deserialize<'de> for SchemaVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match u32::deserialize(d) {
            Ok(1) => Ok(Self(1)),
            _ => Err(serde::de::Error::custom("expected the literal 1")),
        }
    }
}

/// T3's four runtime modes (`RuntimeMode`), narrowest first. Ochre's permission modes map onto
/// them: Supervised is `approval-required`, Accept edits `auto-accept-edits`, Full access
/// `full-access`. Ochre has no `auto` mode, so a ceiling of `auto` allows up to Accept edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RuntimeMode {
    #[serde(rename = "approval-required")]
    ApprovalRequired,
    #[serde(rename = "auto-accept-edits")]
    AutoAcceptEdits,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "full-access")]
    FullAccess,
}

impl RuntimeMode {
    pub const ALL: [RuntimeMode; 4] = [
        RuntimeMode::ApprovalRequired,
        RuntimeMode::AutoAcceptEdits,
        RuntimeMode::Auto,
        RuntimeMode::FullAccess,
    ];

    pub fn id(self) -> &'static str {
        match self {
            RuntimeMode::ApprovalRequired => "approval-required",
            RuntimeMode::AutoAcceptEdits => "auto-accept-edits",
            RuntimeMode::Auto => "auto",
            RuntimeMode::FullAccess => "full-access",
        }
    }

    /// T3's `RUNTIME_MODE_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            RuntimeMode::ApprovalRequired => "Supervised",
            RuntimeMode::AutoAcceptEdits => "Auto-accept edits",
            RuntimeMode::Auto => "Auto",
            RuntimeMode::FullAccess => "Full access",
        }
    }

    /// Whether `self` grants the agent more than `ceiling`.
    pub fn above(self, ceiling: RuntimeMode) -> bool {
        self > ceiling
    }
}

/// One server setting an administrator manages, keyed in the policy by its dot path in
/// `settings.json`. `locked: false` replaces the built-in default; `locked: true` also stops
/// users and agents from changing it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedSetting {
    pub value: Value,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentVariable {
    #[serde(deserialize_with = "env_name")]
    pub name: String,
    pub value: String,
}

/// Fields an administrator pins on every instance of one driver. `locked: false` fills only
/// what the user left empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ManagedProviderInstance {
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Vec<EnvironmentVariable>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_trimmed"
    )]
    pub binary_path: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_trimmed"
    )]
    pub launch_args: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ManagedProviderLimits {
    /// Only these drivers run; instances of any other driver show as unavailable.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "non_empty_list"
    )]
    pub allowed_drivers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances: Option<BTreeMap<String, ManagedProviderInstance>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdatesMode {
    Auto,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ManagedUpdatesPolicy {
    pub mode: UpdatesMode,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "https_url"
    )]
    pub feed_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_nightly: Option<bool>,
}

/// A kind of client a T3 server accepts. Ochre has no remote clients; the names parse so a
/// T3 policy validates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyClient {
    #[serde(rename = "desktop")]
    Desktop,
    #[serde(rename = "local-browser")]
    LocalBrowser,
    #[serde(rename = "remote")]
    Remote,
}

impl PolicyClient {
    pub const ALL: [PolicyClient; 3] = [
        PolicyClient::Desktop,
        PolicyClient::LocalBrowser,
        PolicyClient::Remote,
    ];

    pub fn id(self) -> &'static str {
        match self {
            PolicyClient::Desktop => "desktop",
            PolicyClient::LocalBrowser => "local-browser",
            PolicyClient::Remote => "remote",
        }
    }
}

/// Restrictions that are not settings: users cannot opt out of them anywhere. For the boolean
/// capabilities, omitted means allowed and only `false` restricts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ManagedPolicyLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runtime_mode: Option<RuntimeMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "non_empty_list"
    )]
    pub clients: Option<Vec<PolicyClient>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_tasks: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_cookie_import: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_tunnel: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_layout_commands: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<ManagedProviderLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<ManagedUpdatesPolicy>,
}

/// The machine-wide policy an administrator deploys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PolicyDocument {
    pub schema_version: SchemaVersion,
    /// Shown to users as "Managed by <organization>".
    #[serde(deserialize_with = "trimmed_non_empty")]
    pub organization: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_trimmed"
    )]
    pub support_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, ManagedSetting>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ManagedPolicyLimits>,
}

impl PolicyDocument {
    /// Decodes JSON text or an already parsed value; the error names the offending key as
    /// serde reports it.
    pub fn decode(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|e| e.to_string())
    }

    pub fn decode_str(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| e.to_string())
    }

    /// What `ochre policy show` compares to tell whether a running owner loaded the installed
    /// policy: the first 12 hex digits of the SHA-256 of its canonical JSON.
    pub fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let json = serde_json::to_string(self).unwrap_or_default();
        let digest = Sha256::digest(json.as_bytes());
        digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
    }

    /// `limits.<capability>: false`: the organization whose policy switches it off.
    pub fn denied_by(&self, capability: Capability) -> Option<&str> {
        let limits = self.limits.as_ref()?;
        let value = match capability {
            Capability::WebhookTasks => limits.webhook_tasks,
            Capability::Telemetry => limits.telemetry,
            Capability::BrowserCookieImport => limits.browser_cookie_import,
            Capability::PreviewTunnel => limits.preview_tunnel,
            Capability::WorktreeLayoutCommands => limits.worktree_layout_commands,
        };
        (value == Some(false)).then_some(self.organization.as_str())
    }
}

/// The boolean limits, named by T3's `CAPABILITY_LABELS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    WebhookTasks,
    Telemetry,
    BrowserCookieImport,
    PreviewTunnel,
    WorktreeLayoutCommands,
}

impl Capability {
    /// T3's wording of what the policy does not allow.
    pub fn label(self) -> &'static str {
        match self {
            Capability::WebhookTasks => "webhook tasks",
            Capability::Telemetry => "product usage data",
            Capability::BrowserCookieImport => "importing browser cookies",
            Capability::PreviewTunnel => "opening this machine's local servers on other devices",
            Capability::WorktreeLayoutCommands => "project worktree layout commands",
        }
    }
}

/// T3's `managedPolicyDeniedMessage`.
pub fn denied_message(organization: &str, capability: &str) -> String {
    format!("{organization}'s policy does not allow {capability}.")
}

/// T3's `managedRuntimeModeCeilingMessage`.
pub fn ceiling_message(organization: &str, ceiling: RuntimeMode) -> String {
    format!("{organization} limits threads to {}.", ceiling.label())
}

/// T3's `disallowedProviderMessage`.
pub fn disallowed_provider_message(organization: Option<&str>, label: &str) -> String {
    let who = organization.map_or_else(|| "Your organization".to_owned(), |o| format!("{o}'s"));
    format!("{who} policy does not allow the {label} provider.")
}

/// T3's `managedUpdatesMessage`.
pub fn updates_message(organization: &str) -> String {
    format!("{organization} manages Ochre updates.")
}
