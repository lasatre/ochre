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
//! A package-manager install is found by where the launcher lives, as T3 does: bun
//! (`~/.bun/bin`), pnpm's global folders, yarn's `global/node_modules` and mise's installs and
//! shims. Each updates with its own command; bun, pnpm and yarn read the registry's latest tag,
//! and mise asks `mise latest <tool>`, which honours its own release-age settings.
//!
//! Not ported: T3's ownership probes (`mise ls`, `npm prefix -g`, `bun outdated`, `pnpm outdated`
//! for the release-age rules), Volta, Homebrew, WinGet, Chocolatey, Antigravity, and Pi (T3 has
//! no update check for it).

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use ochre_core::ProviderKind;
use serde::{Deserialize, Serialize};

/// T3's `NPM_REGISTRY_PROBE_TIMEOUT` / its release channel timeout.
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a found version is kept, and a missing one (T3's one hour and one minute).
pub const CACHE_TTL_MS: u64 = 60 * 60 * 1000;
pub const CACHE_MISS_TTL_MS: u64 = 60 * 1000;

pub const NPM_PACKAGE: &str = "@anthropic-ai/claude-code";
pub const CODEX_NPM_PACKAGE: &str = "@openai/codex";
/// `codex update` installs this channel's release, which can lag npm's latest tag.
pub const CODEX_NATIVE_CHANNEL: &str = "https://releases.openai.com/codex/channels/latest";
const SEEN_FILE: &str = "provider-updates.json";
const NATIVE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    Native,
    Npm,
    Bun,
    Pnpm,
    Yarn,
    Mise,
}

/// The launcher's path as T3 normalizes it: forward slashes, lower case.
fn normalized(binary: &Path) -> String {
    binary.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// T3's path rules for a package manager's global installs; any other path is an npm global.
pub fn package_install_of(binary: &Path) -> Install {
    let path = normalized(binary);
    let mise = (path.contains("/mise/installs/") && !path.contains("/mise/installs/node/"))
        || path.contains("/mise/shims/")
        || path.contains("/mise/command-wrappers/");
    let yarn = path.find("/yarn/").is_some_and(|at| {
        let rest = &path[at + "/yarn/".len()..];
        rest.starts_with("global/node_modules/") || rest.starts_with("data/global/node_modules/")
    });
    if mise {
        Install::Mise
    } else if path.contains("/.bun/bin/") {
        Install::Bun
    } else if path.contains("/.local/share/pnpm/")
        || path.contains("/library/pnpm/")
        || path.contains("/local/share/pnpm/")
        || path.contains("/appdata/local/pnpm/")
        || path.contains("/pnpm/global/")
    {
        Install::Pnpm
    } else if yarn {
        Install::Yarn
    } else {
        Install::Npm
    }
}

/// The mise tool and npm package are named alike for the providers T3 maps (`claude`, `codex`).
fn mise_tool(npm_package: &str) -> &'static str {
    if npm_package == CODEX_NPM_PACKAGE {
        "codex"
    } else {
        "claude"
    }
}

/// A lookup that asks mise instead of a web address: `mise:<tool>`.
const MISE_LOOKUP: &str = "mise:";

/// T3's `isCommandPath` for the native launcher, on the normalized path.
pub fn install_of(binary: &Path) -> Install {
    let normalized = binary.to_string_lossy().replace('\\', "/").to_lowercase();
    if normalized.ends_with("/.local/bin/claude.exe")
        || normalized.contains("/.local/share/claude/")
        || normalized.contains("/claude/versions/")
    {
        Install::Native
    } else {
        package_install_of(binary)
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
        package_install_of(binary)
    }
}

/// Where Codex's latest version is read.
pub fn codex_latest_url(install: Install) -> String {
    match install {
        Install::Native => CODEX_NATIVE_CHANNEL.to_owned(),
        Install::Mise => format!("{MISE_LOOKUP}{}", mise_tool(CODEX_NPM_PACKAGE)),
        _ => format!("https://registry.npmjs.org/{CODEX_NPM_PACKAGE}/latest"),
    }
}

/// The version in a Codex lookup: the registry's `version`, or the channel's `rust-vX.Y.Z` tag.
pub fn parse_codex_latest(install: Install, body: &str) -> Option<String> {
    match install {
        Install::Native => {
            let tag = serde_json::from_str::<serde_json::Value>(body)
                .ok()?
                .get("tag_name")?
                .as_str()?
                .to_owned();
            let version = tag.strip_prefix("rust-v")?.to_owned();
            triple(&version).map(|_| version)
        }
        _ => parse_latest(install, body),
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
        Install::Mise => format!("{MISE_LOOKUP}{}", mise_tool(NPM_PACKAGE)),
        _ => format!("https://registry.npmjs.org/{NPM_PACKAGE}/latest"),
    }
}

/// The version in a lookup's answer: the registry's `version` field, or the release channel's
/// plain `x.y.z`.
pub fn parse_latest(install: Install, body: &str) -> Option<String> {
    let version = match install {
        // `mise latest` prints the version alone.
        Install::Native | Install::Mise => body.trim().to_owned(),
        _ => serde_json::from_str::<serde_json::Value>(body)
            .ok()?
            .get("version")?
            .as_str()?
            .to_owned(),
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
    let package = format!("{npm_package}@latest");
    let args = |parts: &[&str]| parts.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
    match install {
        Install::Native => (binary.display().to_string(), vec!["update".into()]),
        Install::Npm => (
            "npm".into(),
            [args(&["install", "-g"]), vec![package]].concat(),
        ),
        Install::Bun => ("bun".into(), [args(&["i", "-g"]), vec![package]].concat()),
        Install::Pnpm => {
            // pnpm 10 skips unapproved install scripts; the approval flag needs 10.4.
            let allow = pnpm_allows_build()
                .then(|| format!("--allow-build={npm_package}"))
                .into_iter()
                .collect();
            (
                "pnpm".into(),
                [args(&["add", "-g"]), allow, vec![package]].concat(),
            )
        }
        Install::Yarn => (
            "yarn".into(),
            [args(&["global", "add"]), vec![package]].concat(),
        ),
        Install::Mise => ("mise".into(), args(&["upgrade", mise_tool(npm_package)])),
    }
}

/// Whether this pnpm takes `--allow-build` (10.4 and later). Asked once, with `pnpm --version`;
/// blocks the first time.
fn pnpm_allows_build() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| {
        let mut command =
            std::process::Command::new(which::which("pnpm").unwrap_or_else(|_| "pnpm".into()));
        command.arg("--version");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command
            .output()
            .ok()
            .and_then(|out| parse_current(&String::from_utf8_lossy(&out.stdout)))
            .is_some_and(|v| pnpm_version_allows_build(&v))
    })
}

fn pnpm_version_allows_build(version: &str) -> bool {
    triple(version).is_some_and(|(major, minor, _)| (major, minor) >= (10, 4))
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
    if let Some(tool) = url.strip_prefix(MISE_LOOKUP) {
        return mise_latest(tool);
    }
    let agent: ureq::Agent = crate::outside::agent()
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

/// `mise latest <tool>`: what `mise upgrade` would install, which can differ from the registry
/// under mise's release-age settings.
fn mise_latest(tool: &str) -> Result<String, String> {
    let mut command = std::process::Command::new(which::which("mise").map_err(|e| e.to_string())?);
    command.args(["latest", tool]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let out = command.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub use ochre_wire::providers::ProviderUpdate as Update;

/// A day: a release must stay the latest this long before it is installed, so one pulled or
/// found broken in that time never is (T3 `ProviderAutoUpdate`).
pub(crate) const DAY_MS: u64 = 86_400_000;

/// A provider's latest release as automatic updates see it: when it may be installed and how many
/// installs were tried.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenRelease {
    pub version: String,
    pub install_at: u64,
    pub attempts: u32,
}

/// The releases automatic updates wait on, in `<home>/provider-updates.json`: Ochre may never
/// run for a whole day at a time.
pub type SeenReleases = HashMap<ProviderKind, SeenRelease>;

pub fn load_seen(home: &Path) -> SeenReleases {
    std::fs::read(home.join(SEEN_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_seen(home: &Path, seen: &SeenReleases) {
    let path = home.join(SEEN_FILE);
    let tmp = path.with_extension("json.tmp");
    let written = serde_json::to_vec_pretty(seen)
        .map_err(std::io::Error::other)
        .and_then(|b| std::fs::write(&tmp, b))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if let Err(e) = written {
        tracing::warn!(error = %e, "could not save when providers may be updated");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn package_manager_installs_are_found_by_path() {
        use super::*;
        let of = |p: &str| package_install_of(Path::new(p));
        assert_eq!(of(r"C:\Users\me\.bun\bin\claude.exe"), Install::Bun);
        assert_eq!(
            of(r"C:\Users\me\AppData\Local\pnpm\claude.cmd"),
            Install::Pnpm
        );
        assert_eq!(of("/home/me/.local/share/pnpm/codex"), Install::Pnpm);
        assert_eq!(
            of("/home/me/.config/yarn/global/node_modules/.bin/codex"),
            Install::Yarn
        );
        assert_eq!(
            of("/home/me/.local/share/mise/installs/claude/latest/bin/claude"),
            Install::Mise
        );
        assert_eq!(of("/home/me/.local/share/mise/shims/codex"), Install::Mise);
        // npm globals under mise's own Node belong to npm.
        assert_eq!(
            of("/home/me/.local/share/mise/installs/node/22/bin/codex"),
            Install::Npm
        );
        assert_eq!(of("/usr/local/bin/claude"), Install::Npm);
        assert_eq!(
            install_of(Path::new("/home/me/.local/bin/claude.exe")),
            Install::Native
        );
    }

    #[test]
    fn each_manager_updates_and_looks_up_its_own_way() {
        use super::*;
        let bin = Path::new("x");
        let cmd = |i, pkg| {
            command_line(
                &update_command_for(pkg, i, bin).0,
                &update_command_for(pkg, i, bin).1,
            )
        };
        assert_eq!(
            cmd(Install::Bun, NPM_PACKAGE),
            "bun i -g @anthropic-ai/claude-code@latest"
        );
        assert_eq!(
            cmd(Install::Yarn, CODEX_NPM_PACKAGE),
            "yarn global add @openai/codex@latest"
        );
        assert_eq!(cmd(Install::Mise, CODEX_NPM_PACKAGE), "mise upgrade codex");
        assert_eq!(cmd(Install::Mise, NPM_PACKAGE), "mise upgrade claude");
        assert_eq!(latest_url(Install::Mise, "latest"), "mise:claude");
        assert_eq!(codex_latest_url(Install::Mise), "mise:codex");
        assert_eq!(
            parse_latest(Install::Mise, "2.1.341\n").as_deref(),
            Some("2.1.341")
        );
        assert_eq!(
            parse_latest(Install::Bun, r#"{"version":"2.1.341"}"#).as_deref(),
            Some("2.1.341")
        );
        assert!(pnpm_version_allows_build("10.4.0") && pnpm_version_allows_build("11.0.1"));
        assert!(!pnpm_version_allows_build("10.3.9") && !pnpm_version_allows_build("9.15.0"));
    }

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
