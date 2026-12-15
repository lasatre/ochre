//! How a policy's `limits.providers` and `limits.maxRuntimeMode` shape provider launch settings
//! (T3's `managedProviders.ts`). Like settings locks, pinned fields are laid over instances on
//! every read and never written to the user's settings file.

use std::collections::{BTreeMap, BTreeSet};

use ochre_core::ProviderKind;

use super::document::{
    EnvironmentVariable, ManagedProviderInstance, ManagedProviderLimits, RuntimeMode,
    disallowed_provider_message,
};
use crate::settings::{ProviderSettings, Settings};

/// Each driver a policy may name, with the label users see (T3's `knownDriverLabels`).
/// Cursor is a T3 driver Ochre has no adapter for (it parses so a T3 policy validates).
pub const KNOWN_DRIVERS: [(&str, &str); 11] = [
    ("codex", "Codex"),
    ("claudeAgent", "Claude"),
    ("antigravity", "Antigravity"),
    ("cursor", "Cursor"),
    ("grok", "Grok"),
    ("fx", "Fx"),
    ("kiro", "Kiro"),
    ("muse", "Muse Code"),
    ("opencode", "OpenCode"),
    ("pi", "Pi"),
    ("acpRegistry", "ACP Registry"),
];

pub fn driver_label(driver: &str) -> &str {
    KNOWN_DRIVERS
        .iter()
        .find(|(id, _)| *id == driver)
        .map_or(driver, |(_, label)| label)
}

/// The T3 driver id of an Ochre provider.
pub fn driver_of(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::ClaudeCode => "claudeAgent",
        ProviderKind::Codex => "codex",
        ProviderKind::Pi => "pi",
        ProviderKind::Muse => "muse",
        ProviderKind::OpenCode => "opencode",
        ProviderKind::Kiro => "kiro",
        ProviderKind::Grok => "grok",
        ProviderKind::Fx => "fx",
        ProviderKind::Antigravity => "antigravity",
        ProviderKind::Acp => "acpRegistry",
    }
}

const ALL_KINDS: [ProviderKind; 10] = [
    ProviderKind::ClaudeCode,
    ProviderKind::Codex,
    ProviderKind::Pi,
    ProviderKind::Muse,
    ProviderKind::OpenCode,
    ProviderKind::Kiro,
    ProviderKind::Grok,
    ProviderKind::Fx,
    ProviderKind::Antigravity,
    ProviderKind::Acp,
];

/// Why a write was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderVerdict {
    /// The locked dot path.
    Locked(String),
    /// The label of the provider a policy does not allow.
    Disallowed(String),
}

/// What the administrator owns on one driver's instances.
#[derive(Clone, Debug)]
struct DriverRule {
    pin: Option<ManagedProviderInstance>,
    /// `binary` and `args` take the pin or the default, never the user's value.
    owns_launch: bool,
    /// `binary` and `args` take the pin only where the user left them empty.
    fills_launch: bool,
    environment: EnvRule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnvRule {
    /// Runs with only the pinned variables.
    All,
    /// Pinned variables win.
    Locked,
    /// Pinned variables fill gaps.
    Fill,
}

#[derive(Clone, Debug, Default)]
pub struct ManagedProviders {
    allowed: Option<BTreeSet<String>>,
    rules: BTreeMap<String, DriverRule>,
}

/// A quote-aware split of a launch-arguments string.
pub fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => current.push(c),
        }
    }
    if started || !current.is_empty() {
        out.push(current);
    }
    out
}

/// Settings keep launch arguments one word each, and the settings page joins them with spaces and
/// splits them again, so a pinned `"a b"` comes back as two words.
fn same_args(a: &[String], b: &[String]) -> bool {
    let words = |list: &[String]| -> Vec<String> {
        list.iter()
            .flat_map(|arg| arg.split_whitespace().map(str::to_owned))
            .collect()
    };
    words(a) == words(b)
}

fn same_name(a: &str, b: &str) -> bool {
    // Windows reads a variable name without regard to case, so there a lock covers every
    // spelling.
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

impl ManagedProviders {
    pub fn unmanaged() -> Self {
        Self::default()
    }

    /// Builds the overlay for `limits.providers` and `limits.maxRuntimeMode`, or says why it
    /// cannot be enforced. A ceiling takes each driver's launch fields and its whole
    /// environment, which can carry a config directory or `PATH`; a deny list would miss the
    /// next one.
    pub fn make(
        limits: &ManagedProviderLimits,
        max_mode: Option<RuntimeMode>,
    ) -> Result<Self, String> {
        let known = |driver: &str| KNOWN_DRIVERS.iter().any(|(id, _)| *id == driver);
        for driver in limits.allowed_drivers.iter().flatten() {
            if !known(driver) {
                return Err(format!(
                    "\"{driver}\" in allowedDrivers is not a known provider"
                ));
            }
        }
        let mut pins: BTreeMap<String, ManagedProviderInstance> = BTreeMap::new();
        for (driver, pin) in limits.instances.iter().flatten() {
            if !known(driver) {
                return Err(format!("\"{driver}\" in instances is not a known provider"));
            }
            let mut seen: Vec<&str> = Vec::new();
            for variable in pin.environment.iter().flatten() {
                if seen.iter().any(|n| same_name(n, &variable.name)) {
                    return Err(format!("instances.{driver}.environment repeats a variable"));
                }
                seen.push(&variable.name);
            }
            pins.insert(driver.clone(), pin.clone());
        }
        let mut rules = BTreeMap::new();
        for (driver, _) in KNOWN_DRIVERS {
            let pin = pins.get(driver).cloned();
            if max_mode.is_some() {
                rules.insert(
                    driver.to_owned(),
                    DriverRule {
                        pin,
                        owns_launch: true,
                        fills_launch: false,
                        environment: EnvRule::All,
                    },
                );
            } else if let Some(pin) = pin {
                let locked = pin.locked;
                rules.insert(
                    driver.to_owned(),
                    DriverRule {
                        pin: Some(pin),
                        owns_launch: locked,
                        fills_launch: !locked,
                        environment: if locked {
                            EnvRule::Locked
                        } else {
                            EnvRule::Fill
                        },
                    },
                );
            }
        }
        Ok(Self {
            allowed: limits
                .allowed_drivers
                .as_ref()
                .map(|list| list.iter().cloned().collect()),
            rules,
        })
    }

    pub fn is_managed(&self) -> bool {
        self.allowed.is_some() || !self.rules.is_empty()
    }

    pub fn is_driver_allowed(&self, driver: &str) -> bool {
        self.allowed.as_ref().is_none_or(|a| a.contains(driver))
    }

    pub fn is_kind_allowed(&self, kind: ProviderKind) -> bool {
        self.is_driver_allowed(driver_of(kind))
    }

    /// Per driver, the instance fields users cannot change, for clients: `config.binaryPath`,
    /// `config.launchArgs`, `environment.<NAME>`; a bare `environment` means every variable.
    pub fn locked_instance_fields(&self) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for (driver, rule) in &self.rules {
            let mut fields = Vec::new();
            if rule.owns_launch {
                fields.push("config.binaryPath".to_owned());
                fields.push("config.launchArgs".to_owned());
            }
            match rule.environment {
                EnvRule::All => fields.push("environment".to_owned()),
                EnvRule::Locked => fields.extend(
                    rule.pin
                        .iter()
                        .flat_map(|p| p.environment.iter().flatten())
                        .map(|v| format!("environment.{}", v.name)),
                ),
                EnvRule::Fill => {}
            }
            if !fields.is_empty() {
                out.insert(driver.clone(), fields);
            }
        }
        out
    }

    fn overlay(&self, rule: &DriverRule, instance: &mut Instance<'_>) {
        let pinned_binary = rule.pin.as_ref().and_then(|p| p.binary_path.clone());
        let pinned_args = rule.pin.as_ref().and_then(|p| p.launch_args.as_deref());
        if rule.owns_launch {
            *instance.binary = pinned_binary.map(Into::into);
            *instance.args = pinned_args.map(split_args).unwrap_or_default();
        } else if rule.fills_launch {
            if instance.binary.is_none() {
                *instance.binary = pinned_binary.map(Into::into);
            }
            if instance.args.is_empty() {
                *instance.args = pinned_args.map(split_args).unwrap_or_default();
            }
        }
        let pinned: &[EnvironmentVariable] = rule
            .pin
            .as_ref()
            .and_then(|p| p.environment.as_deref())
            .unwrap_or(&[]);
        match rule.environment {
            EnvRule::All => {
                instance.env.clear();
                for v in pinned {
                    instance.env.insert(v.name.clone(), v.value.clone());
                }
            }
            EnvRule::Locked => {
                for v in pinned {
                    let existing: Vec<String> = instance
                        .env
                        .keys()
                        .filter(|k| same_name(k, &v.name))
                        .cloned()
                        .collect();
                    for key in existing {
                        instance.env.remove(&key);
                    }
                    instance.env.insert(v.name.clone(), v.value.clone());
                }
            }
            EnvRule::Fill => {
                for v in pinned {
                    if !instance.env.keys().any(|k| same_name(k, &v.name)) {
                        instance.env.insert(v.name.clone(), v.value.clone());
                    }
                }
            }
        }
    }

    /// The effective settings: pinned fields over every instance of a pinned driver, and
    /// providers the policy does not allow turned off.
    pub fn apply_limits(&self, settings: &Settings) -> Settings {
        if !self.is_managed() {
            return settings.clone();
        }
        let mut out = settings.clone();
        for kind in ALL_KINDS {
            if kind == ProviderKind::Acp {
                continue;
            }
            let driver = driver_of(kind);
            let allowed = self.is_driver_allowed(driver);
            let rule = self.rules.get(driver);
            if allowed && rule.is_none() {
                continue;
            }
            let mut provider = out.provider(kind);
            if let Some(rule) = rule {
                self.overlay(
                    rule,
                    &mut Instance {
                        binary: &mut provider.binary,
                        args: &mut provider.args,
                        env: &mut provider.env,
                    },
                );
            }
            if !allowed {
                provider.enabled = false;
            }
            out.providers.insert(kind, provider);
        }
        let acp_allowed = self.is_driver_allowed("acpRegistry");
        for agent in &mut out.acp_agents {
            if let Some(rule) = self.rules.get("acpRegistry") {
                self.overlay(
                    rule,
                    &mut Instance {
                        binary: &mut agent.binary,
                        args: &mut agent.args,
                        env: &mut agent.env,
                    },
                );
            }
            if !acp_allowed {
                agent.enabled = false;
            }
        }
        // A default provider the policy does not allow falls back to the first that is.
        if !self.is_kind_allowed(out.default_provider)
            && let Some(kind) = ProviderKind::SUPPORTED
                .into_iter()
                .find(|k| self.is_kind_allowed(*k))
        {
            out.default_provider = kind;
            out.default_model = None;
        }
        // T3 clears a writer or guide model whose agent the policy does not allow, so it falls
        // back to the text generation model (and `textGenerators`, which Ochre has no field for,
        // when an allow-list exists).
        let source_control = &mut out.source_control;
        if !self.is_kind_allowed(source_control.writer_provider) {
            source_control.writer_model = None;
        }
        if !self.is_kind_allowed(source_control.review_guide_provider) {
            source_control.review_guide_model = None;
        }
        out
    }

    /// Vets a write of `next` over the stored settings `current`. Refuses enabling a provider
    /// the policy does not allow and moving a locked field off its pinned value. Pinned values a
    /// client sends back are dropped, so the user's own values return once the policy is gone.
    /// `effective` is what the client was shown.
    pub fn vet_write(
        &self,
        current: &Settings,
        effective: &Settings,
        next: &Settings,
    ) -> Result<Settings, ProviderVerdict> {
        if !self.is_managed() {
            return Ok(next.clone());
        }
        let mut out = next.clone();
        let disallowed =
            |driver: &str| ProviderVerdict::Disallowed(driver_label(driver).to_owned());
        for kind in ALL_KINDS {
            if kind == ProviderKind::Acp {
                continue;
            }
            let driver = driver_of(kind);
            let (stored, shown, sent) = (
                current.provider(kind),
                effective.provider(kind),
                next.provider(kind),
            );
            if !self.is_driver_allowed(driver) {
                if sent.enabled && !shown.enabled {
                    return Err(disallowed(driver));
                }
                let mut kept = sent.clone();
                kept.enabled = stored.enabled;
                self.restore_launch(driver, &stored, &shown, &sent, &mut kept)?;
                out.providers.insert(kind, kept);
                continue;
            }
            if self.rules.contains_key(driver) {
                let mut kept = sent.clone();
                self.restore_launch(driver, &stored, &shown, &sent, &mut kept)?;
                out.providers.insert(kind, kept);
            }
        }
        let driver = "acpRegistry";
        let acp_allowed = self.is_driver_allowed(driver);
        let shown_agents: BTreeMap<&str, &crate::settings::AcpAgent> = effective
            .acp_agents
            .iter()
            .map(|a| (a.id.as_str(), a))
            .collect();
        for agent in &mut out.acp_agents {
            let stored = current.acp_agents.iter().find(|a| a.id == agent.id);
            let shown = shown_agents.get(agent.id.as_str());
            if !acp_allowed {
                let newly_on = agent.enabled && shown.is_none_or(|s| !s.enabled);
                if newly_on {
                    return Err(disallowed(driver));
                }
                if let Some(stored) = stored {
                    agent.enabled = stored.enabled;
                }
            }
            if self.rules.contains_key(driver) {
                let as_provider =
                    |binary: &Option<std::path::PathBuf>,
                     args: &Vec<String>,
                     env: &BTreeMap<String, String>| ProviderSettings {
                        binary: binary.clone(),
                        args: args.clone(),
                        env: env.clone(),
                        ..Default::default()
                    };
                let sent = as_provider(&agent.binary, &agent.args, &agent.env);
                let stored_p = stored.map_or_else(ProviderSettings::default, |s| {
                    as_provider(&s.binary, &s.args, &s.env)
                });
                let shown_p = shown.map_or_else(ProviderSettings::default, |s| {
                    as_provider(&s.binary, &s.args, &s.env)
                });
                let mut kept = sent.clone();
                self.restore_launch(driver, &stored_p, &shown_p, &sent, &mut kept)
                    .map_err(|v| match v {
                        ProviderVerdict::Locked(path) => {
                            ProviderVerdict::Locked(format!("acp_agents.{}.{path}", agent.id))
                        }
                        other => other,
                    })?;
                agent.binary = kept.binary;
                agent.args = kept.args;
                agent.env = kept.env;
            }
        }
        Ok(out)
    }

    /// Checks the locked launch fields of `sent` against what was shown, and puts the user's
    /// stored values back into `kept`.
    fn restore_launch(
        &self,
        driver: &str,
        stored: &ProviderSettings,
        shown: &ProviderSettings,
        sent: &ProviderSettings,
        kept: &mut ProviderSettings,
    ) -> Result<(), ProviderVerdict> {
        let Some(rule) = self.rules.get(driver) else {
            return Ok(());
        };
        let path = |field: &str| format!("providers.{driver}.{field}");
        if rule.owns_launch {
            if sent.binary != shown.binary {
                return Err(ProviderVerdict::Locked(path("binary")));
            }
            if !same_args(&sent.args, &shown.args) {
                return Err(ProviderVerdict::Locked(path("args")));
            }
            kept.binary = stored.binary.clone();
            kept.args = stored.args.clone();
        } else if rule.fills_launch {
            // A pin only fills what the user left empty: the shown value is the pin or theirs.
            if sent.binary != shown.binary {
                kept.binary = sent.binary.clone();
            } else {
                kept.binary = stored.binary.clone();
            }
            if !same_args(&sent.args, &shown.args) {
                kept.args = sent.args.clone();
            } else {
                kept.args = stored.args.clone();
            }
        }
        let pinned: &[EnvironmentVariable] = rule
            .pin
            .as_ref()
            .and_then(|p| p.environment.as_deref())
            .unwrap_or(&[]);
        match rule.environment {
            EnvRule::All => {
                // Only the pinned variables were shown, so the user's own stay as stored.
                if sent.env != shown.env {
                    return Err(ProviderVerdict::Locked(path("env")));
                }
                kept.env = stored.env.clone();
            }
            EnvRule::Locked => {
                for v in pinned {
                    let sent_value = sent.env.iter().find(|(k, _)| same_name(k, &v.name));
                    let shown_value = shown.env.iter().find(|(k, _)| same_name(k, &v.name));
                    if sent_value != shown_value {
                        return Err(ProviderVerdict::Locked(format!(
                            "{}.{}",
                            path("env"),
                            v.name
                        )));
                    }
                    kept.env.retain(|k, _| !same_name(k, &v.name));
                    if let Some((k, value)) = stored.env.iter().find(|(k, _)| same_name(k, &v.name))
                    {
                        kept.env.insert(k.clone(), value.clone());
                    }
                }
            }
            EnvRule::Fill => {
                for v in pinned {
                    let echoed = sent
                        .env
                        .iter()
                        .find(|(k, _)| same_name(k, &v.name))
                        .map(|(k, value)| (k.clone(), value.clone()));
                    let stored_entry = stored
                        .env
                        .iter()
                        .find(|(k, _)| same_name(k, &v.name))
                        .map(|(k, value)| (k.clone(), value.clone()));
                    // The pin's own value coming back is not the user's choice.
                    if let Some((k, value)) = echoed
                        && stored_entry.is_none()
                        && value == v.value
                    {
                        kept.env.remove(&k);
                    }
                }
            }
        }
        Ok(())
    }
}

/// The launch fields of a provider or an added agent.
struct Instance<'a> {
    binary: &'a mut Option<std::path::PathBuf>,
    args: &'a mut Vec<String>,
    env: &'a mut BTreeMap<String, String>,
}

/// T3's `disallowedDriverReason`.
pub fn disallowed_reason(
    providers: &ManagedProviders,
    organization: Option<&str>,
    kind: ProviderKind,
) -> Option<String> {
    let driver = driver_of(kind);
    (!providers.is_driver_allowed(driver))
        .then(|| disallowed_provider_message(organization, driver_label(driver)))
}
