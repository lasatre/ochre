//! `ochre policy check|show|settings|templates` (T3's `t3 policy`). None of them start an owner:
//! they read the policy the way startup does.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::Subcommand;
use ochre_engine::policy::{windows_adml, windows_admx};
use ochre_mcp::Endpoint;
use ochre_wire::policy::list_manageable_settings;

#[derive(Subcommand)]
pub enum PolicyCmd {
    /// Show the policy installed on this machine, and whether the running owner loaded it.
    Show,
    /// Validate a policy file before deploying it.
    Check {
        /// Policy file to validate.
        file: PathBuf,
    },
    /// List the settings a policy can manage, with their defaults.
    Settings,
    /// Write the Windows Group Policy template (ochre.admx and its en-US ochre.adml).
    Templates {
        /// Directory to write the templates to.
        directory: PathBuf,
    },
}

/// Whether the owner running from this data dir loaded the installed policy, which waits for a
/// restart (T3's `describeRunningServer`).
pub fn describe_running(
    endpoint: Option<&Endpoint>,
    alive: bool,
    installed_fingerprint: Option<&str>,
) -> String {
    let Some(endpoint) = endpoint.filter(|_| alive) else {
        return "No Ochre owner is running from this data directory. The installed policy applies when one starts."
            .to_owned();
    };
    let owner = format!("The running owner (pid {})", endpoint.pid);
    let Some(loaded) = &endpoint.managed_policy else {
        return format!(
            "{owner} does not report which policy it loaded. Restart it to apply the installed policy."
        );
    };
    if loaded.fingerprint.as_deref() == installed_fingerprint {
        return if loaded.managed {
            format!("{owner} loaded this policy.")
        } else {
            format!("{owner} runs without a policy, as installed.")
        };
    }
    let what = match (&loaded.organization, &loaded.source, &loaded.fingerprint) {
        (Some(org), Some(source), Some(fp)) if loaded.managed => {
            format!("{org}'s policy from {source} (fingerprint {fp})")
        }
        _ => "no policy".to_owned(),
    };
    format!("{owner} loaded {what}. Restart Ochre to apply the installed policy.")
}

pub fn run(rt: &tokio::runtime::Runtime, cmd: PolicyCmd) -> anyhow::Result<()> {
    match cmd {
        PolicyCmd::Show => {
            let policy = ochre_engine::policy::load_system()?;
            println!("{}", policy.describe());
            let endpoint = crate::owner::read_endpoint();
            let alive = match &endpoint {
                Some(e) => rt.block_on(crate::owner::alive(e)),
                None => false,
            };
            println!(
                "{}",
                describe_running(endpoint.as_ref(), alive, policy.fingerprint().as_deref())
            );
        }
        PolicyCmd::Check { file } => {
            // Startup treats a missing file as no policy; a draft that is not there checks nothing.
            if !file.exists() {
                bail!("No policy file at {}.", file.display());
            }
            println!("{}", ochre_engine::policy::load_file(&file)?.describe());
        }
        PolicyCmd::Settings => {
            for (path, value) in list_manageable_settings() {
                println!("{path} = {value}");
            }
        }
        PolicyCmd::Templates { directory } => {
            // `join("", ..)` writes into the current folder, which the user did not name.
            if directory.as_os_str().is_empty() || directory.to_string_lossy().trim().is_empty() {
                bail!("The output directory cannot be empty.");
            }
            for path in write_templates(&directory)? {
                println!("{}", path.display());
            }
        }
    }
    Ok(())
}

/// Writes the template files under `directory`; returns their paths.
pub fn write_templates(directory: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let files = [
        (directory.join("windows").join("ochre.admx"), windows_admx()),
        (
            directory.join("windows").join("en-US").join("ochre.adml"),
            windows_adml(),
        ),
    ];
    let mut written = Vec::new();
    for (path, contents) in files {
        let parent = path.parent().context("a template path has a folder")?;
        std::fs::create_dir_all(parent).with_context(|| parent.display().to_string())?;
        std::fs::write(&path, contents).with_context(|| path.display().to_string())?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use ochre_wire::policy::{LoadedPolicy, ManagedPolicy, PolicyDocument};

    fn policy(org: &str) -> ManagedPolicy {
        let doc =
            PolicyDocument::decode_str(&format!(r#"{{"schemaVersion":1,"organization":"{org}"}}"#))
                .unwrap();
        ManagedPolicy::from_document("C:/policy.json", Some(doc)).unwrap()
    }

    fn endpoint(loaded: Option<LoadedPolicy>) -> Endpoint {
        Endpoint {
            port: 1,
            token: String::new(),
            pid: 42,
            claude_bin: None,
            opencode_bin: None,
            managed_policy: loaded,
        }
    }

    #[test]
    fn a_running_owner_is_compared_with_the_installed_policy() {
        let installed = policy("Example Corp");
        let fp = installed.fingerprint();
        let text = |e: Option<&Endpoint>, alive| describe_running(e, alive, fp.as_deref());
        assert!(text(None, false).starts_with("No Ochre owner is running"));
        assert!(text(Some(&endpoint(None)), false).starts_with("No Ochre owner is running"));
        assert!(
            text(Some(&endpoint(None)), true)
                .contains("does not report which policy it loaded. Restart it")
        );
        assert_eq!(
            text(Some(&endpoint(Some(installed.loaded()))), true),
            "The running owner (pid 42) loaded this policy."
        );
        let old = policy("Old Corp").loaded();
        let stale = text(Some(&endpoint(Some(old.clone()))), true);
        assert!(
            stale.contains("loaded Old Corp's policy from C:/policy.json")
                && stale.ends_with("Restart Ochre to apply the installed policy."),
            "{stale}"
        );
        let none = LoadedPolicy {
            managed: false,
            source: None,
            organization: None,
            fingerprint: None,
        };
        assert!(text(Some(&endpoint(Some(none.clone()))), true).contains("loaded no policy."));
        assert_eq!(
            describe_running(Some(&endpoint(Some(none))), true, None),
            "The running owner (pid 42) runs without a policy, as installed."
        );
    }

    #[test]
    fn describe_names_the_organization_settings_and_limits() {
        let doc = PolicyDocument::decode_str(
            r#"{"schemaVersion":1,"organization":"Example Corp","supportUrl":"https://it.example",
               "settings":{"auto_titles":{"value":false,"locked":true}},
               "limits":{"maxRuntimeMode":"auto-accept-edits"}}"#,
        )
        .unwrap();
        let text = ManagedPolicy::from_document("C:/p.json", Some(doc))
            .unwrap()
            .describe();
        assert!(text.starts_with("Managed by Example Corp (C:/p.json, fingerprint "));
        assert!(text.contains("Support: https://it.example"));
        assert!(text.contains("  auto_titles = false (locked)"));
        assert!(text.contains("\"maxRuntimeMode\": \"auto-accept-edits\""));
        assert!(
            ManagedPolicy::unmanaged()
                .describe()
                .starts_with("No managed policy on this machine.")
        );
    }

    #[test]
    fn templates_are_written_under_windows() {
        let dir = tempfile::tempdir().unwrap();
        let written = write_templates(dir.path()).unwrap();
        assert_eq!(written.len(), 2);
        let admx = std::fs::read_to_string(dir.path().join("windows").join("ochre.admx")).unwrap();
        assert!(admx.contains("Ochre.Policies.Ochre"));
        assert!(
            dir.path()
                .join("windows")
                .join("en-US")
                .join("ochre.adml")
                .exists()
        );
    }
}
