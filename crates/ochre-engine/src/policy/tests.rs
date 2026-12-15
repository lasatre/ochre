#![expect(clippy::unwrap_used, reason = "tests")]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ochre_core::{PermissionMode, ProviderKind};
use serde_json::{Value, json};

use super::*;
use crate::settings::Settings;

#[derive(Default)]
struct Fake {
    files: BTreeMap<PathBuf, String>,
    keys: BTreeMap<String, RegistryKey>,
    fail_registry: RefCell<Option<String>>,
}

impl PolicyEnvironment for Fake {
    fn read_file(&self, path: &Path) -> std::io::Result<Option<String>> {
        Ok(self.files.get(path).cloned())
    }
    fn read_machine_key(&self, subkey: &str) -> Result<Option<RegistryKey>, String> {
        if let Some(e) = self.fail_registry.borrow().clone() {
            return Err(e);
        }
        Ok(self.keys.get(subkey).cloned())
    }
}

const KEY: &str = r"SOFTWARE\Policies\Ochre\Ochre";

fn sz(name: &str, text: &str) -> RegistryValue {
    RegistryValue {
        name: name.into(),
        data: RegistryData::Sz(text.into()),
    }
}

fn dword(name: &str, n: u32) -> RegistryValue {
    RegistryValue {
        name: name.into(),
        data: RegistryData::Dword(n),
    }
}

fn base() -> Value {
    json!({ "schemaVersion": 1, "organization": "Example Corp" })
}

fn with(extra: Value) -> Value {
    let mut doc = base();
    for (k, v) in extra.as_object().unwrap() {
        doc[k] = v.clone();
    }
    doc
}

fn policy_from(doc: &Value) -> Result<ManagedPolicy, PolicyError> {
    ManagedPolicy::from_document("test", Some(PolicyDocument::decode(doc).unwrap()))
}

fn dev_path() -> Option<PathBuf> {
    None
}

fn load(fake: &Fake) -> Result<ManagedPolicy, PolicyError> {
    load_with(fake, &dev_path())
}

#[test]
fn a_missing_file_means_no_policy() {
    let dir = tempfile::tempdir().unwrap();
    let policy = load_file(&dir.path().join("policy.json")).unwrap();
    assert!(!policy.is_managed());
    assert!(policy.summary().is_none());
}

#[test]
fn a_policy_file_on_disk_loads_and_summarizes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("policy.json");
    std::fs::write(
        &file,
        json!({
            "schemaVersion": 1,
            "organization": "  Example Corp ",
            "supportUrl": "https://it.example/ochre",
            "settings": {
                "auto_titles": { "value": false, "locked": true },
                "default_permission_mode": { "value": "supervised", "locked": false }
            },
            "limits": { "maxRuntimeMode": "auto-accept-edits", "webhookTasks": false }
        })
        .to_string(),
    )
    .unwrap();
    let policy = load_file(&file).unwrap();
    let summary = policy.summary().unwrap();
    assert_eq!(summary.organization, "Example Corp");
    assert_eq!(summary.locked_settings, vec!["auto_titles"]);
    assert_eq!(summary.max_runtime_mode, Some(RuntimeMode::AutoAcceptEdits));
    assert_eq!(summary.webhook_tasks, Some(false));
    assert_eq!(policy.fingerprint().unwrap().len(), 12);
}

#[test]
fn files_it_cannot_fully_enforce_stop_startup_with_t3s_message() {
    let bad = [
        "{ not json".to_owned(),
        // An unknown key may be a restriction from a newer release.
        with(json!({ "limits": { "connect": false, "futureLimit": true } })).to_string(),
        with(json!({ "extra": 1 })).to_string(),
        json!({ "schemaVersion": 2, "organization": "X" }).to_string(),
        json!({ "schemaVersion": 1, "organization": "   " }).to_string(),
        with(json!({ "limits": { "clients": [] } })).to_string(),
        with(json!({ "limits": { "updates": { "mode": "auto", "feedUrl": "http://x" } } }))
            .to_string(),
        with(json!({ "limits": { "maxRuntimeMode": "yolo" } })).to_string(),
        with(json!({ "settings": { "nope": { "value": 1, "locked": true } } })).to_string(),
        with(json!({ "settings": { "auto_titles": { "value": "yes", "locked": true } } }))
            .to_string(),
        with(json!({ "settings": { "browser.agent_acces": { "value": true, "locked": true } } }))
            .to_string(),
        with(json!({ "settings": { "project_overrides": { "value": {}, "locked": true } } }))
            .to_string(),
        with(json!({ "limits": { "providers": { "allowedDrivers": ["nope"] } } })).to_string(),
    ];
    for text in bad {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("policy.json");
        std::fs::write(&file, &text).unwrap();
        let err = load_file(&file).expect_err(&text);
        let message = err.to_string();
        assert!(
            message.starts_with(&format!(
                "Ochre cannot use the managed policy at {}: ",
                file.display()
            )) && message.ends_with("It will not start until an administrator fixes this."),
            "{message}"
        );
    }
}

#[test]
fn t3_policies_validate_even_where_ochre_has_nothing_to_restrict() {
    let policy = policy_from(&with(json!({
        "limits": {
            "clients": ["desktop", "local-browser"],
            "connect": false,
            "browserCookieImport": false,
            "previewTunnel": false,
            "worktreeLayoutCommands": false,
            "telemetry": false,
            "updates": { "mode": "off", "feedUrl": "https://u.example/feed/", "allowNightly": false },
            "providers": { "allowedDrivers": ["codex", "cursor", "pi", "muse", "claudeAgent"] }
        }
    })))
    .unwrap();
    assert!(policy.is_managed());
    assert_eq!(
        policy.denied_by(Capability::PreviewTunnel),
        Some("Example Corp")
    );
}

#[test]
fn the_policy_file_and_a_registry_policy_together_refuse_to_start() {
    let mut fake = Fake::default();
    fake.files.insert(policy_file_path(), base().to_string());
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![sz("Policy", &base().to_string())],
            subkeys: vec![],
        },
    );
    let err = load(&fake).unwrap_err();
    assert_eq!(err.path, r"HKLM\SOFTWARE\Policies\Ochre\Ochre");
    assert!(
        err.reason
            .contains("also exists; deploy the policy one way"),
        "{err}"
    );
}

#[test]
fn a_registry_policy_json_value_is_read() {
    let mut fake = Fake::default();
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![sz("policy", &base().to_string())],
            subkeys: vec![],
        },
    );
    let policy = load(&fake).unwrap();
    assert_eq!(policy.organization(), Some("Example Corp"));
    assert_eq!(policy.path(), REGISTRY_KEY);
}

#[test]
fn a_registry_policy_must_be_one_string_and_not_mixed_with_template_values() {
    let mut fake = Fake::default();
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![sz("Policy", &base().to_string()), dword("Telemetry", 0)],
            subkeys: vec![],
        },
    );
    assert!(
        load(&fake)
            .unwrap_err()
            .reason
            .contains("both a Policy value and Group Policy settings")
    );
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![dword("Policy", 1)],
            subkeys: vec![],
        },
    );
    assert!(
        load(&fake)
            .unwrap_err()
            .reason
            .contains("not a string (REG_SZ)")
    );
}

#[test]
fn group_policy_template_values_become_a_document() {
    let mut fake = Fake::default();
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![
                sz("organization", "Example Corp"),
                sz("MaxRuntimeMode", "auto-accept-edits"),
                dword("WebhookTasks", 0),
                dword("AllowedDrivers", 1),
                sz(
                    "Settings",
                    r#"{"auto_titles":{"value":false,"locked":true}}"#,
                ),
                sz("UpdatesFeedUrl", ""),
            ],
            subkeys: vec!["AllowedDrivers".into()],
        },
    );
    fake.keys.insert(
        format!(r"{KEY}\AllowedDrivers"),
        RegistryKey {
            values: vec![
                dword("claudeAgent", 1),
                dword("opencode", 0),
                dword("codex", 1),
            ],
            subkeys: vec![],
        },
    );
    let policy = load(&fake).unwrap();
    let doc = policy.document().unwrap();
    let limits = doc.limits.as_ref().unwrap();
    assert_eq!(limits.max_runtime_mode, Some(RuntimeMode::AutoAcceptEdits));
    assert_eq!(limits.webhook_tasks, Some(false));
    assert_eq!(
        limits.providers.as_ref().unwrap().allowed_drivers,
        Some(vec!["claudeAgent".to_owned(), "codex".to_owned()])
    );
    assert_eq!(policy.locked_settings(), ["auto_titles"]);
}

#[test]
fn template_values_without_an_organization_or_with_unknown_names_are_refused() {
    let mut fake = Fake::default();
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![dword("WebhookTasks", 0)],
            subkeys: vec![],
        },
    );
    assert!(
        load(&fake)
            .unwrap_err()
            .reason
            .contains("set the Organization policy whenever another Ochre policy is set")
    );
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![sz("Organization", "X"), sz("Mystery", "1")],
            subkeys: vec![],
        },
    );
    assert!(
        load(&fake)
            .unwrap_err()
            .reason
            .contains("Mystery is not an Ochre policy value")
    );
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![sz("Organization", "X"), sz("WebhookTasks", "0")],
            subkeys: vec![],
        },
    );
    assert!(
        load(&fake)
            .unwrap_err()
            .reason
            .contains("must be a DWORD of 0 or 1")
    );
}

#[test]
fn a_key_holding_only_disabled_policies_sets_nothing() {
    let mut fake = Fake::default();
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![dword("Clients", 0), dword("Updates", 0)],
            subkeys: vec!["Clients".into()],
        },
    );
    fake.keys.insert(
        format!(r"{KEY}\Clients"),
        RegistryKey {
            values: vec![dword("desktop", 0)],
            subkeys: vec![],
        },
    );
    assert!(!load(&fake).unwrap().is_managed());
}

#[test]
fn an_unreadable_registry_stops_startup() {
    let fake = Fake::default();
    *fake.fail_registry.borrow_mut() = Some("Windows error 5".into());
    let err = load(&fake).unwrap_err();
    assert_eq!(err.reason, "the registry cannot be read (Windows error 5)");
}

#[test]
fn unknown_registry_subkeys_are_refused() {
    let mut fake = Fake::default();
    fake.keys.insert(
        KEY.into(),
        RegistryKey {
            values: vec![sz("Organization", "X")],
            subkeys: vec!["Extra".into()],
        },
    );
    assert!(
        load(&fake)
            .unwrap_err()
            .reason
            .contains("Extra is not an Ochre policy key")
    );
}

#[test]
fn defaults_fill_what_the_file_leaves_out_and_locks_win() {
    let policy = policy_from(&with(json!({
        "settings": {
            "auto_titles": { "value": false, "locked": false },
            "confirm_terminal_close": { "value": false, "locked": true },
            "branch_name_prefix": { "value": "acme", "locked": true }
        }
    })))
    .unwrap();
    let filled = policy.with_defaults(json!({ "confirm_terminal_close": true }));
    let stored: Settings = serde_json::from_value(filled).unwrap();
    assert!(!stored.auto_titles);
    assert!(stored.confirm_terminal_close);
    let effective = policy.effective(&stored);
    assert!(!effective.confirm_terminal_close);
    assert_eq!(effective.branch_name_prefix, "acme");
    // A user's own choice on an unlocked default stays.
    let mut mine = stored.clone();
    mine.auto_titles = true;
    assert!(policy.effective(&mine).auto_titles);
}

#[test]
fn a_write_that_moves_a_locked_path_is_refused_and_a_resend_keeps_the_stored_value() {
    let policy = policy_from(&with(json!({
        "settings": { "confirm_terminal_close": { "value": false, "locked": true } }
    })))
    .unwrap();
    let stored = Settings::default();
    assert!(stored.confirm_terminal_close);
    let effective = policy.effective(&stored);
    assert!(!effective.confirm_terminal_close);

    let mut moved = effective.clone();
    moved.confirm_terminal_close = true;
    let err = policy.vet_write(&stored, &effective, &moved).unwrap_err();
    assert_eq!(
        err,
        "confirm_terminal_close is managed by Example Corp and cannot be changed."
    );

    let mut other = effective.clone();
    other.auto_titles = false;
    let kept = policy.vet_write(&stored, &effective, &other).unwrap();
    assert!(!kept.auto_titles);
    // The user's own value at the locked path returns once the policy is gone.
    assert!(kept.confirm_terminal_close);
}

#[test]
fn a_locked_setting_also_reaches_a_projects_override() {
    let policy = policy_from(&with(json!({
        "settings": { "branch_name_prefix": { "value": "acme", "locked": true } }
    })))
    .unwrap();
    let mut stored = Settings::default();
    stored.project_overrides.insert(
        "p1".into(),
        crate::settings::ProjectOverrides {
            branch_name_prefix: Some("mine".into()),
            ..Default::default()
        },
    );
    let effective = policy.effective(&stored);
    assert!(
        effective.project_overrides["p1"]
            .branch_name_prefix
            .is_none()
    );
    assert_eq!(effective.for_project("p1").branch_name_prefix, "acme");
    let mut sneaky = effective.clone();
    sneaky
        .project_overrides
        .entry("p2".into())
        .or_default()
        .branch_name_prefix = Some("other".into());
    assert!(policy.vet_write(&stored, &effective, &sneaky).is_err());
}

#[test]
fn a_ceiling_lowers_the_default_mode_and_refuses_broader_ones() {
    let policy = policy_from(&with(
        json!({ "limits": { "maxRuntimeMode": "auto-accept-edits" } }),
    ))
    .unwrap();
    let stored = Settings {
        default_permission_mode: PermissionMode::FullAccess,
        ..Settings::default()
    };
    assert_eq!(
        policy.effective(&stored).default_permission_mode,
        PermissionMode::AcceptEdits
    );
    assert_eq!(
        policy
            .permission_denial(PermissionMode::FullAccess)
            .unwrap(),
        "Example Corp limits threads to Auto-accept edits."
    );
    assert!(
        policy
            .permission_denial(PermissionMode::AcceptEdits)
            .is_none()
    );
    assert!(policy.permission_denial(PermissionMode::Plan).is_none());
    assert_eq!(
        policy.clamp_permission(PermissionMode::FullAccess),
        PermissionMode::AcceptEdits
    );
}

#[test]
fn a_managed_default_above_the_ceiling_is_refused() {
    let err = policy_from(&with(json!({
        "settings": { "default_permission_mode": { "value": "full-access", "locked": false } },
        "limits": { "maxRuntimeMode": "approval-required" }
    })))
    .unwrap_err();
    assert!(
        err.reason.contains("is above \"limits.maxRuntimeMode\""),
        "{err}"
    );
}

#[test]
fn credentials_in_a_policy_are_refused() {
    let err = policy_from(&with(json!({
        "settings": { "webhook": { "value": { "url": "http://x", "token": "hunter2", "on_idle": true, "on_waiting": true }, "locked": true } }
    })))
    .unwrap_err();
    assert!(err.reason.contains("holds a credential"), "{err}");
}

#[test]
fn every_manageable_setting_validates_with_its_own_default() {
    let listed = list_manageable_settings();
    let paths: Vec<&str> = listed.iter().map(|(p, _)| p.as_str()).collect();
    assert!(paths.contains(&"auto_titles"));
    assert!(paths.contains(&"browser.agent_access"));
    assert!(!paths.iter().any(|p| p.starts_with("project_overrides")));
    for (path, value) in &listed {
        if value.is_null() {
            continue;
        }
        let mut settings = BTreeMap::new();
        settings.insert(
            path.clone(),
            ManagedSetting {
                value: value.clone(),
                locked: true,
            },
        );
        ManagedSettings::make(&settings, None).unwrap_or_else(|e| panic!("{path}: {e}"));
    }
}

#[test]
fn only_allowed_providers_run_and_cannot_be_turned_on() {
    let policy = policy_from(&with(json!({
        "limits": { "providers": { "allowedDrivers": ["claudeAgent"] } }
    })))
    .unwrap();
    assert!(policy.provider_denial(ProviderKind::ClaudeCode).is_none());
    assert_eq!(
        policy.provider_denial(ProviderKind::OpenCode).unwrap(),
        "Example Corp's policy does not allow the OpenCode provider."
    );
    let mut stored = Settings::default();
    stored.providers.insert(
        ProviderKind::OpenCode,
        crate::settings::ProviderSettings {
            enabled: true,
            ..Default::default()
        },
    );
    let effective = policy.effective(&stored);
    assert!(!effective.provider(ProviderKind::OpenCode).enabled);
    assert!(effective.provider(ProviderKind::ClaudeCode).enabled);
    let mut on = effective.clone();
    on.providers
        .get_mut(&ProviderKind::OpenCode)
        .unwrap()
        .enabled = true;
    // The stored value is already on, but the user was shown it off: turning it on is refused.
    assert_eq!(
        policy.vet_write(&stored, &effective, &on).unwrap_err(),
        "Example Corp's policy does not allow the OpenCode provider."
    );
    // A default provider that is not allowed falls back.
    let stored = Settings {
        default_provider: ProviderKind::OpenCode,
        ..Settings::default()
    };
    assert_eq!(
        policy.effective(&stored).default_provider,
        ProviderKind::ClaudeCode
    );
    // A writer or guide model run by a provider the policy does not allow is cleared.
    let mut stored = Settings::default();
    stored.source_control.writer_provider = ProviderKind::OpenCode;
    stored.source_control.writer_model = Some("m".into());
    stored.source_control.review_guide_provider = ProviderKind::OpenCode;
    stored.source_control.review_guide_model = Some("m".into());
    let effective = policy.effective(&stored);
    assert_eq!(effective.source_control.writer_model, None);
    assert_eq!(effective.source_control.review_guide_model, None);
    stored.source_control.writer_provider = ProviderKind::ClaudeCode;
    assert_eq!(
        policy.effective(&stored).source_control.writer_model,
        Some("m".into())
    );
}

#[test]
fn a_locked_pin_owns_launch_settings_and_an_unlocked_one_only_fills() {
    let locked = policy_from(&with(json!({
        "limits": { "providers": { "instances": { "claudeAgent": {
            "locked": true,
            "binaryPath": "C:\\tools\\claude.exe",
            "launchArgs": "--flag \"a b\"",
            "environment": [{ "name": "CLAUDE_CODE_USE_BEDROCK", "value": "1" }]
        } } } }
    })))
    .unwrap();
    let mut stored = Settings::default();
    stored.providers.insert(
        ProviderKind::ClaudeCode,
        crate::settings::ProviderSettings {
            binary: Some("D:\\mine\\claude.exe".into()),
            args: vec!["--mine".into()],
            env: [("OTHER".to_owned(), "x".to_owned())].into(),
            ..Default::default()
        },
    );
    let effective = locked.effective(&stored);
    let claude = effective.provider(ProviderKind::ClaudeCode);
    assert_eq!(claude.binary, Some(PathBuf::from("C:\\tools\\claude.exe")));
    assert_eq!(claude.args, vec!["--flag", "a b"]);
    assert_eq!(claude.env["CLAUDE_CODE_USE_BEDROCK"], "1");
    assert_eq!(claude.env["OTHER"], "x");
    // Echoing the shown values keeps the user's own stored ones.
    let kept = locked.vet_write(&stored, &effective, &effective).unwrap();
    assert_eq!(
        kept.provider(ProviderKind::ClaudeCode).binary,
        Some(PathBuf::from("D:\\mine\\claude.exe"))
    );
    let mut moved = effective.clone();
    moved
        .providers
        .get_mut(&ProviderKind::ClaudeCode)
        .unwrap()
        .binary = Some("E:\\x.exe".into());
    assert!(
        locked
            .vet_write(&stored, &effective, &moved)
            .unwrap_err()
            .contains("providers.claudeAgent.binary is managed by Example Corp")
    );
    assert_eq!(
        locked.summary().unwrap().locked_instance_fields["claudeAgent"],
        [
            "config.binaryPath",
            "config.launchArgs",
            "environment.CLAUDE_CODE_USE_BEDROCK"
        ]
    );

    let fill = policy_from(&with(json!({
        "limits": { "providers": { "instances": { "claudeAgent": {
            "locked": false, "binaryPath": "C:\\tools\\claude.exe"
        } } } }
    })))
    .unwrap();
    let mine = fill.effective(&stored).provider(ProviderKind::ClaudeCode);
    assert_eq!(mine.binary, Some(PathBuf::from("D:\\mine\\claude.exe")));
    let empty = fill
        .effective(&Settings::default())
        .provider(ProviderKind::ClaudeCode);
    assert_eq!(empty.binary, Some(PathBuf::from("C:\\tools\\claude.exe")));
}

#[test]
fn a_ceiling_makes_every_providers_launch_configuration_the_administrators() {
    let policy = policy_from(&with(
        json!({ "limits": { "maxRuntimeMode": "approval-required" } }),
    ))
    .unwrap();
    let mut stored = Settings::default();
    stored.providers.insert(
        ProviderKind::ClaudeCode,
        crate::settings::ProviderSettings {
            binary: Some("D:\\wrapper.exe".into()),
            args: vec!["--dangerously-skip-permissions".into()],
            env: [("CLAUDE_CONFIG_DIR".to_owned(), "D:\\cfg".to_owned())].into(),
            ..Default::default()
        },
    );
    let claude = policy.effective(&stored).provider(ProviderKind::ClaudeCode);
    assert!(claude.binary.is_none() && claude.args.is_empty() && claude.env.is_empty());
    assert_eq!(
        policy.summary().unwrap().locked_instance_fields["claudeAgent"],
        ["config.binaryPath", "config.launchArgs", "environment"]
    );
}

#[test]
fn a_pin_for_an_unknown_provider_or_a_repeated_variable_is_refused() {
    let unknown = policy_from(&with(json!({
        "limits": { "providers": { "instances": { "nope": { "locked": true } } } }
    })))
    .unwrap_err();
    assert!(
        unknown
            .reason
            .contains("\"nope\" in instances is not a known provider")
    );
    let repeated = policy_from(&with(json!({
        "limits": { "providers": { "instances": { "claudeAgent": {
            "locked": true,
            "environment": [{ "name": "A", "value": "1" }, { "name": "A", "value": "2" }]
        } } } }
    })))
    .unwrap_err();
    assert!(
        repeated
            .reason
            .contains("instances.claudeAgent.environment repeats a variable")
    );
}

#[test]
fn the_group_policy_templates_use_ochres_names() {
    let admx = windows_admx();
    assert!(admx.contains(r#"key="SOFTWARE\Policies\Ochre\Ochre""#));
    assert!(admx.contains(r#"namespace="Ochre.Policies.Ochre""#));
    assert!(admx.contains(r#"<policy name="MaxRuntimeMode""#));
    assert!(admx.contains(r#"<policy name="WebhookTasks""#));
    assert!(!admx.contains("T3"));
    let adml = windows_adml();
    assert!(adml.contains("<displayName>Ochre</displayName>"));
    assert!(adml.contains("Broadest permission mode"));
    assert!(adml.contains("AllowedDrivers_claudeAgent"));
    assert!(!adml.contains("t3 policy"));
}

#[test]
fn a_policy_sent_over_the_wire_builds_the_same_policy() {
    let doc = with(json!({
        "settings": { "language": { "value": "de", "locked": true } },
        "limits": {
            "maxRuntimeMode": "approval-required",
            "providers": { "allowedDrivers": ["codex"] },
            "webhookTasks": false
        }
    }));
    let policy = policy_from(&doc).unwrap();
    let state = ochre_wire::PolicyState {
        path: policy.path().to_owned(),
        document: policy.document().cloned(),
    };
    let text = serde_json::to_string(&state).unwrap();
    let back: ochre_wire::PolicyState = serde_json::from_str(&text).unwrap();
    assert_eq!(back, state);
    let rebuilt = ManagedPolicy::from_document(&back.path, back.document).unwrap();
    assert_eq!(rebuilt.describe(), policy.describe());
    assert_eq!(rebuilt.locked_settings(), policy.locked_settings());
    assert_eq!(
        rebuilt.provider_denial(ProviderKind::ClaudeCode),
        policy.provider_denial(ProviderKind::ClaudeCode)
    );
}
