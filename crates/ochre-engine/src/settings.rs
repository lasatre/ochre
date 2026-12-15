//! Environment settings, stored as `<home>/settings.json`. Settings are a UI capability only:
//! they are deliberately not exposed over MCP, so a connected agent cannot raise the default
//! permission mode or redirect notifications (ADR-007 exclusion).

use ochre_core::ProviderKind;
use std::path::{Path, PathBuf};

pub use ochre_wire::settings::*;

/// The secret a provider variable's own value is kept under.
pub fn provider_env_secret(kind: ProviderKind, name: &str) -> String {
    format!(
        "provider-env-{}-{}",
        crate::provider::binary_name(kind),
        crate::secrets::encode(name)
    )
}

pub(crate) fn path(home: &Path) -> PathBuf {
    home.join("settings.json")
}

/// Missing or unreadable settings fall back to defaults; a broken file is kept aside, not lost.
/// The policy's unlocked defaults fill what the file leaves out.
/// The stored settings, and the path a broken `settings.json` was moved to, when it was.
pub(crate) fn load_checked(
    home: &Path,
    policy: &crate::policy::ManagedPolicy,
) -> (Settings, Option<PathBuf>) {
    let p = path(home);
    let from_value =
        |value: serde_json::Value| serde_json::from_value::<Settings>(policy.with_defaults(value));
    let Ok(bytes) = std::fs::read(&p) else {
        return (from_value(serde_json::json!({})).unwrap_or_default(), None);
    };
    let value = serde_json::from_slice::<serde_json::Value>(&bytes);
    match value
        .as_ref()
        .map_err(|e| e.to_string())
        .and_then(|v| from_value(v.clone()).map_err(|e| e.to_string()))
    {
        Ok(mut s) => {
            // Before profiles, the Git fetch interval was its own setting.
            if let Some(secs) = value
                .ok()
                .filter(|v| v.get("background_activity").is_none())
                .and_then(|v| v["source_control"]["fetch_interval_secs"].as_u64())
                .filter(|secs| *secs != 30)
            {
                s.background_activity = s
                    .background_activity
                    .with_overrides(|r| r.git_fetch_secs = secs);
            }
            (s, None)
        }
        Err(e) => {
            tracing::warn!(error = %e, "settings.json does not parse; using defaults");
            let aside = home.join("settings.invalid.json");
            let moved = std::fs::rename(&p, &aside).is_ok();
            (Settings::default(), Some(if moved { aside } else { p }))
        }
    }
}

pub(crate) fn save(home: &Path, settings: &Settings) -> std::io::Result<()> {
    let tmp = home.join("settings.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    std::fs::rename(tmp, path(home))
}

#[cfg(test)]
mod browser_tests {
    use super::*;

    #[test]
    fn browser_settings_default_as_t3s_do_and_survive_a_round_trip() {
        let settings = Settings::default();
        let b = &settings.browser;
        assert!(b.agent_access && b.auto_show_floating_preview);
        assert_eq!(b.default_viewport, crate::preview::Viewport::Fill);
        assert_eq!(
            (b.default_zoom, b.default_appearance.as_str()),
            (1.0, "system")
        );
        assert_eq!(
            (b.link_target.as_str(), b.search_engine.as_str()),
            ("system", "duckduckgo")
        );
        assert_eq!(b.search_template(), crate::preview::DEFAULT_SEARCH_URL);
        assert_eq!(
            (
                b.recording_frame_rate,
                b.recording_show_key_presses,
                b.recording_show_mouse_presses,
                settings.browser_artifacts_after_days
            ),
            (30, false, false, None)
        );
        let mut changed = settings.clone();
        changed.browser.search_engine = "custom".into();
        changed.browser.custom_search_url = "https://s.example/?q=%s".into();
        changed.browser.default_viewport = crate::preview::Viewport::Preset {
            id: "pixel-7".into(),
            width: 412,
            height: 915,
        };
        let text = serde_json::to_string(&changed).expect("json");
        let back: Settings = serde_json::from_str(&text).expect("parses");
        assert_eq!(back.browser, changed.browser);
        assert_eq!(back.browser.search_template(), "https://s.example/?q=%s");
        // A settings file from before the browser page has none of it.
        let old: Settings = serde_json::from_str("{}").expect("parses");
        assert_eq!(old.browser, BrowserSettings::default());
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    fn load(home: &Path) -> Settings {
        load_checked(home, &crate::policy::ManagedPolicy::unmanaged()).0
    }

    #[test]
    fn a_broken_settings_file_is_set_aside_and_reported() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(path(home.path()), "{ nope").expect("write");
        let policy = crate::policy::ManagedPolicy::unmanaged();
        let (settings, aside) = load_checked(home.path(), &policy);
        let aside = aside.expect("reported");
        assert_eq!(aside, home.path().join("settings.invalid.json"));
        assert!(aside.exists() && !path(home.path()).exists());
        assert_eq!(settings, Settings::default());
        assert!(load_checked(home.path(), &policy).1.is_none());
    }

    #[test]
    fn an_old_git_fetch_interval_becomes_an_override() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(
            path(home.path()),
            r#"{"source_control":{"fetch_interval_secs":45}}"#,
        )
        .expect("write");
        let loaded = load(home.path());
        assert!(loaded.background_activity.is_custom());
        assert_eq!(loaded.background_activity.resolve().git_fetch_secs, 45);
        // The default value, and a file that already has a profile, change nothing.
        std::fs::write(
            path(home.path()),
            r#"{"source_control":{"fetch_interval_secs":30}}"#,
        )
        .expect("write");
        assert_eq!(load(home.path()).background_activity, Default::default());
        std::fs::write(
            path(home.path()),
            r#"{"background_activity":{"profile":"performance"},"source_control":{"fetch_interval_secs":45}}"#,
        )
        .expect("write");
        assert_eq!(
            load(home.path())
                .background_activity
                .resolve()
                .git_fetch_secs,
            15
        );
        assert!(Settings::default().provider_update_checks);
    }
}

#[cfg(test)]
mod naming_tests {
    use super::*;

    #[test]
    fn send_shortcut_needs_a_modifier_by_prompt() {
        assert!(!SendShortcut::Enter.requires_modifier("a\nb"));
        assert!(SendShortcut::ModEnter.requires_modifier("a"));
        assert!(!SendShortcut::ModEnterMultiline.requires_modifier("a"));
        assert!(SendShortcut::ModEnterMultiline.requires_modifier("a\nb"));
    }

    #[test]
    fn branch_naming_defaults_and_project_overrides() {
        let mut settings = Settings::default();
        assert_eq!(
            settings.branch_naming_mode,
            ochre_git::BranchNamingMode::Static
        );
        assert_eq!(settings.branch_name_prefix, "ochre");
        assert!(settings.thread_title_instructions.is_empty());
        settings.project_overrides.insert(
            "p1".into(),
            ProjectOverrides {
                branch_naming_mode: Some(ochre_git::BranchNamingMode::Custom),
                branch_name_instructions: Some("Use the issue id.".into()),
                thread_title_instructions: Some("Short.".into()),
                ..ProjectOverrides::default()
            },
        );
        let p = settings.for_project("p1");
        assert_eq!(p.branch_naming_mode, ochre_git::BranchNamingMode::Custom);
        assert_eq!(p.branch_name_instructions, "Use the issue id.");
        assert_eq!(p.thread_title_instructions, "Short.");
        assert_eq!(p.branch_name_prefix, "ochre");
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).expect("json")).expect("parses");
        assert_eq!(back, settings);
    }
}

#[cfg(test)]
mod golden_tests {
    use super::*;

    /// `settings.json` on disk must not change by a byte when the types move between crates.
    #[test]
    fn default_settings_serialize_as_they_always_did() {
        let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/settings-default.json");
        let text = serde_json::to_string_pretty(&Settings::default()).expect("json");
        if std::env::var_os("OCHRE_WRITE_GOLDEN").is_some() {
            std::fs::create_dir_all(golden.parent().expect("dir")).expect("mkdir");
            std::fs::write(&golden, &text).expect("write");
        }
        assert_eq!(
            text,
            std::fs::read_to_string(&golden)
                .expect("golden")
                .replace("\r\n", "\n")
        );
        let back: Settings = serde_json::from_str(&text).expect("parses");
        assert_eq!(back, Settings::default());
    }
}
