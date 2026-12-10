//! T3's provider update checks for Claude Code: is a newer version out, and the command that
//! installs it (`ClaudeMaintenance.ts`, `maintenanceResolver.ts`).
//!
//! A native install (`~/.local/bin/claude.exe`, the folders `claude/versions`) looks its latest
//! version up at Anthropic's release channel and updates with `claude update`; an npm install asks
//! the registry and runs `npm install -g @anthropic-ai/claude-code@latest`. Lookups time out after
//! 4 seconds and are cached for an hour, a missing answer for a minute. The pure parts take
//! their input as arguments, so tests need no network.
//!
//! Codex is checked the same way (`CodexDriver.ts`): a standalone install (`.../packages/standalone/`)
//! reads OpenAI's release channel and updates with `codex update`; an npm install asks the
//! registry for `@openai/codex`.
//!
//! Not ported: T3's other package managers (pnpm, bun, yarn, mise), Antigravity, and Pi (T3 has
//! no update check for it).

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// T3's `NPM_REGISTRY_PROBE_TIMEOUT` / its release channel timeout.
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a found version is kept, and a missing one (T3's one hour and one minute).
pub const CACHE_TTL_MS: u64 = 60 * 60 * 1000;
pub const CACHE_MISS_TTL_MS: u64 = 60 * 1000;

pub const NPM_PACKAGE: &str = "@anthropic-ai/claude-code";
pub const CODEX_NPM_PACKAGE: &str = "@openai/codex";
/// `codex update` installs this channel's release, which can lag npm's latest tag.
pub const CODEX_NATIVE_CHANNEL: &str = "https://releases.openai.com/codex/channels/latest";
const NATIVE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    Native,
    Npm,
}

/// T3's `isCommandPath` for the native launcher, on the normalized path.
pub fn install_of(binary: &Path) -> Install {
    let normalized = binary.to_string_lossy().replace('\\', "/").to_lowercase();
    if normalized.ends_with("/.local/bin/claude.exe")
        || normalized.contains("/.local/share/claude/")
        || normalized.contains("/claude/versions/")
    {
        Install::Native
    } else {
        Install::Npm
    }
}

/// T3's `codexStandaloneHome`: the folder a standalone Codex lives under, which `codex update`
/// needs as `CODEX_HOME`.
pub fn codex_standalone_home(binary: &Path) -> Option<String> {
    let normalized = binary.to_string_lossy().replace('\\', "/");
    let at = normalized.to_lowercase().find("/packages/standalone/")?;
    Some(normalized[..at].to_owned())
}

pub fn codex_install_of(binary: &Path) -> Install {
    if codex_standalone_home(binary).is_some() {
        Install::Native
    } else {
        Install::Npm
    }
}

/// Where Codex's latest version is read.
pub fn codex_latest_url(install: Install) -> String {
    match install {
        Install::Native => CODEX_NATIVE_CHANNEL.to_owned(),
        Install::Npm => format!("https://registry.npmjs.org/{CODEX_NPM_PACKAGE}/latest"),
    }
}

/// The version in a Codex lookup: the registry's `version`, or the channel's `rust-vX.Y.Z` tag.
pub fn parse_codex_latest(install: Install, body: &str) -> Option<String> {
    match install {
        Install::Npm => parse_latest(install, body),
        Install::Native => {
            let tag = serde_json::from_str::<serde_json::Value>(body)
                .ok()?
                .get("tag_name")?
                .as_str()?
                .to_owned();
            let version = tag.strip_prefix("rust-v")?.to_owned();
            triple(&version).map(|_| version)
        }
    }
}

/// `autoUpdatesChannel` of Claude's settings file: `latest` unless it says `stable`.
pub fn channel_of(settings_json: Option<&str>) -> &'static str {
    let channel = settings_json
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|v| v["autoUpdatesChannel"].as_str().map(str::to_owned));
    match channel.as_deref() {
        Some("stable") => "stable",
        _ => "latest",
    }
}

/// Where the latest version is read.
pub fn latest_url(install: Install, channel: &str) -> String {
    match install {
        Install::Native => format!("{NATIVE_RELEASES}/{channel}"),
        Install::Npm => format!("https://registry.npmjs.org/{NPM_PACKAGE}/latest"),
    }
}

/// The version in a lookup's answer: the registry's `version` field, or the release channel's
/// plain `x.y.z`.
pub fn parse_latest(install: Install, body: &str) -> Option<String> {
    let version = match install {
        Install::Npm => serde_json::from_str::<serde_json::Value>(body)
            .ok()?
            .get("version")?
            .as_str()?
            .to_owned(),
        Install::Native => body.trim().to_owned(),
    };
    triple(&version).map(|_| version)
}

/// The first `x.y.z` in `claude --version`'s output (`2.1.340 (Claude Code)`).
pub fn parse_current(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches('v');
        triple(word).map(|_| word.to_owned())
    })
}

fn triple(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

/// Whether `latest` is newer than `current`; versions that do not read as `x.y.z` are not.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (triple(current), triple(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// The program and arguments that install the latest version.
pub fn update_command(install: Install, binary: &Path) -> (String, Vec<String>) {
    update_command_for(NPM_PACKAGE, install, binary)
}

/// [`update_command`] for the npm package of another provider.
pub fn update_command_for(
    npm_package: &str,
    install: Install,
    binary: &Path,
) -> (String, Vec<String>) {
    match install {
        Install::Native => (binary.display().to_string(), vec!["update".into()]),
        Install::Npm => (
            "npm".into(),
            vec![
                "install".into(),
                "-g".into(),
                format!("{npm_package}@latest"),
            ],
        ),
    }
}

/// The command as the user would type it.
pub fn command_line(program: &str, args: &[String]) -> String {
    std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Latest versions by URL with the time they were looked up.
#[derive(Default)]
pub struct LatestCache(HashMap<String, (u64, Option<String>)>);

impl LatestCache {
    /// The cached answer when it is still fresh: `Some(None)` is a recent miss.
    pub fn get(&self, key: &str, now_ms: u64) -> Option<Option<String>> {
        let (at, version) = self.0.get(key)?;
        let ttl = if version.is_some() {
            CACHE_TTL_MS
        } else {
            CACHE_MISS_TTL_MS
        };
        (now_ms.saturating_sub(*at) < ttl).then(|| version.clone())
    }

    pub fn put(&mut self, key: &str, now_ms: u64, version: Option<String>) {
        self.0.insert(key.to_owned(), (now_ms, version));
    }

    /// A refresh asked for by hand drops what was kept.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Reads `url` (blocking, [`LOOKUP_TIMEOUT`]).
pub fn fetch(url: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(LOOKUP_TIMEOUT))
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// A newer version of a provider CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub current: String,
    pub latest: String,
    /// What running the update does, as typed.
    pub command: String,
}

#[cfg(test)]
mod tests {
    #[test]
    fn codex_installs_and_releases_read_as_t3_reads_them() {
        use super::*;
        let standalone =
            Path::new("C:\\Users\\a\\.codex\\packages\\standalone\\releases\\codex.exe");
        assert_eq!(codex_install_of(standalone), Install::Native);
        assert_eq!(
            codex_standalone_home(standalone).as_deref(),
            Some("C:/Users/a/.codex")
        );
        assert_eq!(codex_install_of(Path::new("/usr/bin/codex")), Install::Npm);
        assert_eq!(
            parse_codex_latest(Install::Native, r#"{"tag_name":"rust-v0.170.1"}"#).as_deref(),
            Some("0.170.1")
        );
        assert_eq!(
            parse_codex_latest(Install::Native, r#"{"tag_name":"v1"}"#),
            None
        );
        assert_eq!(
            update_command_for(CODEX_NPM_PACKAGE, Install::Npm, Path::new("codex")).1,
            ["install", "-g", "@openai/codex@latest"]
        );
    }

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_install_is_told_from_the_path() {
        let native = |p: &str| install_of(&PathBuf::from(p)) == Install::Native;
        assert!(native(r"C:\Users\me\.local\bin\claude.exe"));
        assert!(native("/home/me/.local/share/claude/versions/2.1.0"));
        assert!(!native(r"C:\Users\me\AppData\Roaming\npm\claude.cmd"));
        assert!(!native("claude"));
    }

    #[test]
    fn lookups_read_the_registry_and_the_channel() {
        assert_eq!(
            parse_latest(Install::Npm, r#"{"name":"x","version":"2.1.341"}"#),
            Some("2.1.341".into())
        );
        assert_eq!(parse_latest(Install::Npm, "<html>"), None);
        assert_eq!(
            parse_latest(Install::Native, " 2.1.341\n"),
            Some("2.1.341".into())
        );
        assert_eq!(parse_latest(Install::Native, "Not found"), None);
        assert_eq!(
            latest_url(Install::Npm, "latest"),
            "https://registry.npmjs.org/@anthropic-ai/claude-code/latest"
        );
        assert_eq!(
            latest_url(Install::Native, "stable"),
            "https://downloads.claude.ai/claude-code-releases/stable"
        );
        assert_eq!(
            channel_of(Some(r#"{"autoUpdatesChannel":"stable"}"#)),
            "stable"
        );
        assert_eq!(channel_of(Some("{")), "latest");
        assert_eq!(channel_of(None), "latest");
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(
            parse_current("2.1.340 (Claude Code)"),
            Some("2.1.340".into())
        );
        assert_eq!(parse_current("claude"), None);
        assert!(is_newer("2.1.340", "2.1.341"));
        assert!(is_newer("2.1.9", "2.1.10"));
        assert!(is_newer("2.9.0", "3.0.0"));
        assert!(!is_newer("2.1.340", "2.1.340"));
        assert!(!is_newer("2.1.341", "2.1.340"));
        assert!(!is_newer("weird", "2.1.340"));
    }

    #[test]
    fn the_update_command_follows_the_install() {
        let binary = PathBuf::from(r"C:\Users\me\.local\bin\claude.exe");
        let (program, args) = update_command(Install::Native, &binary);
        assert_eq!(
            command_line(&program, &args),
            format!("{} update", binary.display())
        );
        let (program, args) = update_command(Install::Npm, &binary);
        assert_eq!(
            command_line(&program, &args),
            "npm install -g @anthropic-ai/claude-code@latest"
        );
    }

    #[test]
    fn the_cache_keeps_a_version_an_hour_and_a_miss_a_minute() {
        let mut cache = LatestCache::default();
        assert_eq!(cache.get("u", 0), None);
        cache.put("u", 0, Some("2.1.341".into()));
        assert_eq!(
            cache.get("u", CACHE_TTL_MS - 1),
            Some(Some("2.1.341".into()))
        );
        assert_eq!(cache.get("u", CACHE_TTL_MS), None);
        cache.put("m", 0, None);
        assert_eq!(cache.get("m", CACHE_MISS_TTL_MS - 1), Some(None));
        assert_eq!(cache.get("m", CACHE_MISS_TTL_MS), None);
        cache.clear();
        assert_eq!(cache.get("u", 1), None);
    }
}
