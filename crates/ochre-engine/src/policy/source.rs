//! Where a policy comes from (T3's `packages/shared/src/managedPolicyFile.ts`): a file an
//! administrator can write, or the Windows registry key Group Policy and Intune write to. Exactly
//! one source may exist; two are refused rather than merged, so what applies is never a mix
//! nobody wrote.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::document::{PolicyClient, PolicyDocument};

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

/// The exit code of an owner that refused a policy (T3's `SERVER_EXIT_CODE_MANAGED_POLICY`).
pub const EXIT_CODE_MANAGED_POLICY: u8 = 77;

/// The system path an administrator deploys the policy file to. Not ProgramData, where a user
/// can create the folder first and own it; and not the `ProgramFiles` variable, which a user
/// can point somewhere they write (T3's reasoning for `C:\Program Files\T3Code`).
pub fn policy_file_path() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\Program Files\Ochre\policy.json")
    } else {
        PathBuf::from("/etc/ochre/policy.json")
    }
}

const REGISTRY_SUBKEY: &str = r"SOFTWARE\Policies\Ochre\Ochre";
/// The registry key Group Policy and Intune write to: either the template's values, one per
/// control, or a `Policy` string with the whole policy as JSON.
pub const REGISTRY_KEY: &str = r"HKLM\SOFTWARE\Policies\Ochre\Ochre";

/// Each value a Group Policy control writes, and where it lands in the document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Text,
    Json,
    Boolean,
}

pub const REGISTRY_VALUES: [(&str, ValueKind, &[&str]); 14] = [
    ("Organization", ValueKind::Text, &["organization"]),
    ("SupportUrl", ValueKind::Text, &["supportUrl"]),
    ("Settings", ValueKind::Json, &["settings"]),
    (
        "MaxRuntimeMode",
        ValueKind::Text,
        &["limits", "maxRuntimeMode"],
    ),
    ("Connect", ValueKind::Boolean, &["limits", "connect"]),
    (
        "WebhookTasks",
        ValueKind::Boolean,
        &["limits", "webhookTasks"],
    ),
    ("Telemetry", ValueKind::Boolean, &["limits", "telemetry"]),
    (
        "BrowserCookieImport",
        ValueKind::Boolean,
        &["limits", "browserCookieImport"],
    ),
    (
        "PreviewTunnel",
        ValueKind::Boolean,
        &["limits", "previewTunnel"],
    ),
    (
        "WorktreeLayoutCommands",
        ValueKind::Boolean,
        &["limits", "worktreeLayoutCommands"],
    ),
    (
        "ProviderInstances",
        ValueKind::Json,
        &["limits", "providers", "instances"],
    ),
    (
        "UpdatesMode",
        ValueKind::Text,
        &["limits", "updates", "mode"],
    ),
    (
        "UpdatesFeedUrl",
        ValueKind::Text,
        &["limits", "updates", "feedUrl"],
    ),
    (
        "AllowNightly",
        ValueKind::Boolean,
        &["limits", "updates", "allowNightly"],
    ),
];

/// Subkeys of checkboxes: every value set to 1 is one entry of the list at the path.
pub const REGISTRY_LISTS: [(&str, &[&str]); 2] = [
    ("Clients", &["limits", "clients"]),
    ("AllowedDrivers", &["limits", "providers", "allowedDrivers"]),
];

/// A disabled policy still writes its checkboxes' falseValue; its own DWORD disambiguates it.
const REGISTRY_GROUPS: [(&str, &[&str]); 3] = [
    ("Clients", &["limits", "clients"]),
    ("AllowedDrivers", &["limits", "providers", "allowedDrivers"]),
    ("Updates", &["limits", "updates"]),
];

/// The names of [`REGISTRY_GROUPS`], for the template.
pub const REGISTRY_GROUPS_PUBLIC: [&str; 3] = ["Clients", "AllowedDrivers", "Updates"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryData {
    Sz(String),
    Dword(u32),
    /// REG_EXPAND_SZ and every other type.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryValue {
    pub name: String,
    pub data: RegistryData,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegistryKey {
    pub values: Vec<RegistryValue>,
    pub subkeys: Vec<String>,
}

/// Everything the loader reads from the machine, so tests can supply their own.
pub trait PolicyEnvironment {
    /// The text of a file, or `None` when it does not exist.
    fn read_file(&self, path: &Path) -> std::io::Result<Option<String>>;
    /// The values and subkey names of `HKLM\<subkey>` in the 64-bit view; `None` when the key
    /// is absent. `Err` carries what the registry said (for example a Win32 error code).
    fn read_machine_key(&self, subkey: &str) -> Result<Option<RegistryKey>, String>;
}

/// The real machine.
pub struct SystemEnvironment;

impl PolicyEnvironment for SystemEnvironment {
    fn read_file(&self, path: &Path) -> std::io::Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    #[cfg(windows)]
    fn read_machine_key(&self, subkey: &str) -> Result<Option<RegistryKey>, String> {
        super::registry::read_machine_key(subkey)
    }

    #[cfg(not(windows))]
    fn read_machine_key(&self, _subkey: &str) -> Result<Option<RegistryKey>, String> {
        Ok(None)
    }
}

/// A policy read from one place.
#[derive(Clone, Debug)]
pub struct Found {
    pub source: String,
    pub document: PolicyDocument,
}

fn decode(path: &str, raw: &Value) -> Result<PolicyDocument, PolicyError> {
    let decoded = match raw {
        Value::String(text) => PolicyDocument::decode_str(text),
        other => PolicyDocument::decode(other),
    };
    decoded.map_err(|detail| {
        PolicyError::new(
            path,
            format!("it is not valid JSON or does not match the policy schema ({detail})"),
        )
    })
}

/// Reads the policy document at `path`; a missing file means no policy.
pub fn read_policy_file(
    env: &dyn PolicyEnvironment,
    path: &Path,
) -> Result<Option<PolicyDocument>, PolicyError> {
    let shown = path.display().to_string();
    let text = env
        .read_file(path)
        .map_err(|_| PolicyError::new(&shown, "the file cannot be read"))?;
    text.map(|text| decode(&shown, &Value::String(text)))
        .transpose()
}

fn set_path(target: &mut Map<String, Value>, path: &[&str], value: Value) {
    match path {
        [] => {}
        [last] => {
            target.insert((*last).to_owned(), value);
        }
        [head, rest @ ..] => {
            let node = target
                .entry((*head).to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(map) = node {
                set_path(map, rest, value);
            }
        }
    }
}

fn dword_boolean(data: &RegistryData) -> Option<bool> {
    match data {
        RegistryData::Dword(0) => Some(false),
        RegistryData::Dword(1) => Some(true),
        _ => None,
    }
}

struct TemplateValue {
    /// The list subkey the value sits in, or "" for the policy key itself.
    key: String,
    name: String,
    data: RegistryData,
}

/// The document the Group Policy template's values describe, `Ok(None)` when they describe
/// none, or why they do not describe one.
fn template_document(
    values: Vec<TemplateValue>,
    known_drivers: &[&str],
) -> Result<Option<Value>, String> {
    // Registry names ignore case; a hand-written `organization` is still Organization.
    let canonical = |name: &str| -> String {
        REGISTRY_VALUES
            .iter()
            .map(|v| v.0)
            .chain(REGISTRY_GROUPS.iter().map(|g| g.0))
            .find(|known| known.eq_ignore_ascii_case(name))
            .unwrap_or(name)
            .to_owned()
    };
    let values: Vec<TemplateValue> = values
        .into_iter()
        .map(|v| {
            if v.key.is_empty() {
                TemplateValue {
                    name: canonical(&v.name),
                    ..v
                }
            } else {
                v
            }
        })
        .collect();
    let mut document = Map::new();
    document.insert("schemaVersion".into(), Value::from(1));
    let mut lists: Vec<(String, Vec<String>)> = Vec::new();
    let mut disabled: Vec<&[&str]> = Vec::new();
    for value in &values {
        let Some((_, group_path)) = REGISTRY_GROUPS.iter().find(|g| g.0 == value.name) else {
            continue;
        };
        if !value.key.is_empty() {
            continue;
        }
        let enabled = dword_boolean(&value.data)
            .ok_or_else(|| format!("{} must be a DWORD of 0 or 1", value.name))?;
        if !enabled {
            disabled.push(group_path);
        } else if REGISTRY_LISTS.iter().any(|l| l.0 == value.name) {
            lists.push((value.name.clone(), Vec::new()));
        }
    }
    let is_disabled = |path: &[&str]| disabled.iter().any(|prefix| path.starts_with(prefix));
    let put = |document: &mut Map<String, Value>, path: &[&str], value: Value| {
        if !is_disabled(path) {
            set_path(document, path, value);
        }
    };
    for value in &values {
        let place = if value.key.is_empty() {
            value.name.clone()
        } else {
            format!("{}\\{}", value.key, value.name)
        };
        if !value.key.is_empty() {
            let checked = dword_boolean(&value.data)
                .ok_or_else(|| format!("{place} must be a DWORD of 0 or 1"))?;
            let index = match lists.iter().position(|l| l.0 == value.key) {
                Some(i) => i,
                None => {
                    lists.push((value.key.clone(), Vec::new()));
                    lists.len() - 1
                }
            };
            if checked {
                let names: Vec<&str> = if value.key == "Clients" {
                    PolicyClient::ALL.iter().map(|c| c.id()).collect()
                } else {
                    known_drivers.to_vec()
                };
                let name = names
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(&value.name))
                    .map_or(value.name.as_str(), |n| *n);
                lists[index].1.push(name.to_owned());
            }
            continue;
        }
        if REGISTRY_GROUPS.iter().any(|g| g.0 == value.name) {
            continue;
        }
        let Some((_, kind, path)) = REGISTRY_VALUES.iter().find(|v| v.0 == value.name) else {
            return Err(format!("{} is not an Ochre policy value", value.name));
        };
        if *kind == ValueKind::Boolean {
            let flag = dword_boolean(&value.data)
                .ok_or_else(|| format!("{place} must be a DWORD of 0 or 1"))?;
            put(&mut document, path, Value::Bool(flag));
            continue;
        }
        let RegistryData::Sz(text) = &value.data else {
            return Err(format!("{place} must be a string (REG_SZ)"));
        };
        // Group Policy writes an empty string for a box left blank.
        if text.is_empty() {
            continue;
        }
        if *kind == ValueKind::Text {
            put(&mut document, path, Value::String(text.clone()));
        } else {
            let parsed: Value =
                serde_json::from_str(text).map_err(|_| format!("{place} is not valid JSON"))?;
            put(&mut document, path, parsed);
        }
    }
    for (key, list) in lists {
        if let Some((_, path)) = REGISTRY_LISTS.iter().find(|l| l.0 == key) {
            put(
                &mut document,
                path,
                Value::Array(list.into_iter().map(Value::String).collect()),
            );
        }
    }
    // Policies set to Disabled leave values behind that restrict nothing.
    if document.len() == 1 {
        return Ok(None);
    }
    // The schema would name `organization`, which an admin cannot map to a Group Policy setting.
    if !document.contains_key("organization") {
        return Err("set the Organization policy whenever another Ochre policy is set".to_owned());
    }
    Ok(Some(Value::Object(document)))
}

fn read_registry(
    env: &dyn PolicyEnvironment,
    known_drivers: &[&str],
) -> Result<Option<Found>, PolicyError> {
    let path = REGISTRY_KEY;
    let read = |subkey: &str| {
        env.read_machine_key(subkey)
            .map_err(|code| PolicyError::new(path, format!("the registry cannot be read ({code})")))
    };
    let refuse = |reason: String| PolicyError::new(path, reason);
    let Some(root) = read(REGISTRY_SUBKEY)? else {
        return Ok(None);
    };
    let json = root
        .values
        .iter()
        .find(|v| v.name.eq_ignore_ascii_case("policy"));
    if let Some(json) = json {
        // Not Configured clears a list policy's values but can leave its empty subkey behind.
        let mut template_settings = root.values.len() > 1;
        for subkey in &root.subkeys {
            if template_settings {
                break;
            }
            let child = read(&format!("{REGISTRY_SUBKEY}\\{subkey}"))?;
            template_settings =
                child.is_some_and(|c| !c.values.is_empty() || !c.subkeys.is_empty());
        }
        if template_settings {
            return Err(refuse(
                "it holds both a Policy value and Group Policy settings; deploy the policy one way"
                    .to_owned(),
            ));
        }
        let RegistryData::Sz(text) = &json.data else {
            return Err(refuse(
                "its Policy value is not a string (REG_SZ)".to_owned(),
            ));
        };
        return Ok(Some(Found {
            source: path.to_owned(),
            document: decode(path, &Value::String(text.clone()))?,
        }));
    }
    let mut values: Vec<TemplateValue> = root
        .values
        .into_iter()
        .map(|v| TemplateValue {
            key: String::new(),
            name: v.name,
            data: v.data,
        })
        .collect();
    for subkey in &root.subkeys {
        // Registry names ignore case.
        let Some((list, _)) = REGISTRY_LISTS
            .iter()
            .find(|l| l.0.eq_ignore_ascii_case(subkey))
        else {
            return Err(refuse(format!("{subkey} is not an Ochre policy key")));
        };
        let Some(checkboxes) = read(&format!("{REGISTRY_SUBKEY}\\{subkey}"))? else {
            continue;
        };
        if let Some(nested) = checkboxes.subkeys.first() {
            return Err(refuse(format!(
                "{subkey}\\{nested} is not an Ochre policy key"
            )));
        }
        values.extend(checkboxes.values.into_iter().map(|v| TemplateValue {
            key: (*list).to_owned(),
            name: v.name,
            data: v.data,
        }));
    }
    match template_document(values, known_drivers).map_err(refuse)? {
        // An empty key, or one holding only policies set to Disabled, sets nothing.
        None => Ok(None),
        Some(document) => Ok(Some(Found {
            source: path.to_owned(),
            document: decode(path, &document)?,
        })),
    }
}

/// Reads the machine's policy from wherever an administrator put it: the Policies registry key
/// or the policy file at `file_path`. Two sources are refused rather than merged.
pub fn read_policy(
    env: &dyn PolicyEnvironment,
    file_path: &Path,
    known_drivers: &[&str],
) -> Result<Option<Found>, PolicyError> {
    let registry = read_registry(env, known_drivers)?;
    let file = read_policy_file(env, file_path)?;
    match (registry, file) {
        (Some(registry), Some(_)) => Err(PolicyError::new(
            registry.source,
            format!(
                "a policy file at {} also exists; deploy the policy one way",
                file_path.display()
            ),
        )),
        (Some(registry), None) => Ok(Some(registry)),
        (None, Some(document)) => Ok(Some(Found {
            source: file_path.display().to_string(),
            document,
        })),
        (None, None) => Ok(None),
    }
}
