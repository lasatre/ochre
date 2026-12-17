//! Claude in Chrome (T3 `ClaudeChrome.ts`, #52256). Claude Code connects Chrome in a print-mode
//! session only when asked at startup, so a new session gets `CLAUDE_CODE_ENABLE_CFC=1` when the
//! thread has browser access, the machine has the extension, and nobody chose either way.
//! Claude Code still lets its user and managed settings turn the connection off.

use std::path::{Path, PathBuf};

/// The Chrome Web Store id of Claude in Chrome.
const EXTENSION_ID: &str = "fcoeoabgfenejglbffodgkkbkcdhcgfn";

pub const ENV_NAME: &str = "CLAUDE_CODE_ENABLE_CFC";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// The Chromium-family browsers Claude Code connects to, as user data folders.
fn browser_data_roots(os: Os, home: &Path, env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    match os {
        Os::Mac => {
            let support = home.join("Library").join("Application Support");
            [
                "Google/Chrome",
                "Google/Chrome Beta",
                "Google/Chrome Canary",
                "Chromium",
                "Microsoft Edge",
                "BraveSoftware/Brave-Browser",
                "Arc/User Data",
                "Vivaldi",
                "com.operasoftware.Opera",
            ]
            .iter()
            .map(|f| support.join(f))
            .collect()
        }
        Os::Windows => {
            let local = env("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData").join("Local"));
            let roaming = env("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData").join("Roaming"));
            let mut roots: Vec<PathBuf> = [
                "Google/Chrome/User Data",
                "Google/Chrome Beta/User Data",
                "Google/Chrome SxS/User Data",
                "Chromium/User Data",
                "Microsoft/Edge/User Data",
                "BraveSoftware/Brave-Browser/User Data",
                "Vivaldi/User Data",
            ]
            .iter()
            .map(|f| local.join(f))
            .collect();
            roots.push(roaming.join("Opera Software").join("Opera Stable"));
            roots
        }
        Os::Linux => {
            // The XDG spec ignores an empty or relative XDG_CONFIG_HOME.
            let config = env("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            [
                "google-chrome",
                "google-chrome-beta",
                "google-chrome-unstable",
                "chromium",
                "microsoft-edge",
                "BraveSoftware/Brave-Browser",
                "vivaldi",
                "opera",
            ]
            .iter()
            .map(|f| config.join(f))
            .collect()
        }
    }
}

fn is_profile_folder(name: &str) -> bool {
    name == "Default"
        || name
            .strip_prefix("Profile ")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a browser profile on this machine has the extension. Claude Code itself picks which
/// browser it connects to.
pub fn has_extension(os: Os, home: &Path, env: &dyn Fn(&str) -> Option<String>) -> bool {
    browser_data_roots(os, home, env).iter().any(|root| {
        // Opera keeps its one profile in the data folder itself.
        let mut profiles = vec![root.clone()];
        if let Ok(entries) = std::fs::read_dir(root) {
            profiles.extend(
                entries
                    .flatten()
                    .filter(|e| is_profile_folder(&e.file_name().to_string_lossy()))
                    .map(|e| e.path()),
            );
        }
        profiles
            .iter()
            .any(|p| p.join("Extensions").join(EXTENSION_ID).exists())
    })
}

/// Claude Code's "Enabled by default" Chrome setting from its global config: `Some(false)` once
/// the user turned it off, `None` when unset. A config that exists but cannot be read counts as
/// off, so a read error never turns Chrome on over an opt-out.
pub fn default_enabled(account_config: &Path) -> Option<bool> {
    let text = match std::fs::read_to_string(account_config) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(false),
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => v
            .get("claudeInChromeDefaultEnabled")
            .and_then(serde_json::Value::as_bool),
        Err(_) => Some(false),
    }
}

/// Whether to start the process with `CLAUDE_CODE_ENABLE_CFC=1`. `env` is the process environment
/// as the session would see it (the instance's own entries first); `cwd` resolves a relative
/// `CLAUDE_CONFIG_DIR` as Claude does.
pub fn should_enable(
    browser_access: bool,
    extra_args: &[String],
    cwd: &Path,
    home: &Path,
    os: Os,
    env: &dyn Fn(&str) -> Option<String>,
) -> bool {
    if !browser_access || env(ENV_NAME).is_some() {
        return false;
    }
    let chose = extra_args.iter().any(|a| {
        let flag = a.split('=').next().unwrap_or(a);
        flag == "--chrome" || flag == "--no-chrome"
    });
    if chose || !has_extension(os, home, env) {
        return false;
    }
    let config = match env("CLAUDE_CONFIG_DIR").map(|d| d.trim().to_owned()) {
        Some(dir) if !dir.is_empty() => cwd.join(dir).join(".claude.json"),
        _ => home.join(".claude.json"),
    };
    default_enabled(&config) != Some(false)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use std::collections::HashMap;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ochre-chrome-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn on_only_with_the_extension_browser_access_and_no_choice() {
        let home = scratch("on");
        let cwd = home.join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let none: HashMap<String, String> = HashMap::new();
        let lookup = |m: &HashMap<String, String>| {
            let m = m.clone();
            move |k: &str| m.get(k).cloned()
        };
        let ask = |access: bool, args: &[&str], env: &HashMap<String, String>| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            should_enable(access, &args, &cwd, &home, Os::Linux, &lookup(env))
        };
        assert!(!ask(true, &[], &none), "no extension installed");
        std::fs::create_dir_all(
            home.join(".config/google-chrome/Profile 1/Extensions")
                .join(EXTENSION_ID),
        )
        .unwrap();
        assert!(ask(true, &[], &none));
        assert!(!ask(false, &[], &none), "browser access off");
        assert!(!ask(true, &["--no-chrome"], &none), "opted out by flag");
        assert!(!ask(true, &["--chrome"], &none), "already chosen by flag");
        let mut chosen = HashMap::new();
        chosen.insert(ENV_NAME.to_owned(), "0".to_owned());
        assert!(!ask(true, &[], &chosen), "an explicit env value stays");
        std::fs::write(
            home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled":false}"#,
        )
        .unwrap();
        assert!(!ask(true, &[], &none), "turned off in /chrome");
        std::fs::write(home.join(".claude.json"), "{ not json").unwrap();
        assert!(!ask(true, &[], &none), "an unreadable config counts as off");
        let mut dir = HashMap::new();
        dir.insert("CLAUDE_CONFIG_DIR".to_owned(), "acct".to_owned());
        assert!(
            ask(true, &[], &dir),
            "another account's config has no opt-out"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn profile_folder_names() {
        assert!(is_profile_folder("Default"));
        assert!(is_profile_folder("Profile 12"));
        assert!(!is_profile_folder("Profile"));
        assert!(!is_profile_folder("Profile x"));
        assert!(!is_profile_folder("Guest Profile"));
    }
}
