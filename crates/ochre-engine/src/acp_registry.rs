//! The ACP Registry (T3's `provider-acp-registry`): agents listed at agentclientprotocol.com,
//! installed into Ochre's own folder and run as provider instances.
//!
//! An agent comes as a binary archive per platform (checked against its SHA-256 when the
//! registry gives one), an npm package or a Python package. Packages install with the user's
//! own npm or uv into a folder of Ochre's; nothing runs through `npx` or `uvx` at launch.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

pub use ochre_wire::acp_registry::DistKind;
pub use ochre_wire::acp_registry::{
    BinaryTarget, Distribution, PackageDist, RegistryAgent, SearchResult,
};
pub use ochre_wire::hash::sha256_hex;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

pub const REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
const MAX_REGISTRY_BYTES: u64 = 1 << 20;
const MAX_AGENTS: usize = 512;
const MAX_ARCHIVE_BYTES: u64 = 1 << 30;
/// T3's own providers, kept out of registry search (`providerClients.ts`).
pub const FIRST_CLASS_IDS: [&str; 8] = [
    "codex-acp",
    "claude-acp",
    "antigravity-acp",
    "cursor",
    "grok-build",
    "opencode",
    "opencode-v2",
    "pi-acp",
];

/// What an install left behind and how to launch it (T3's install receipt).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub agent_id: String,
    pub version: String,
    pub distribution: DistKind,
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Put first on PATH at launch (npm and uv installs).
    #[serde(default)]
    pub bin_dir: Option<PathBuf>,
}

/// This machine's registry platform target (Windows on ARM runs the x86-64 build when there is
/// no ARM one).
pub fn platform_targets() -> Vec<&'static str> {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "darwin",
        _ => "linux",
    };
    match (os, std::env::consts::ARCH) {
        ("windows", "aarch64") => vec!["windows-aarch64", "windows-x86_64"],
        ("windows", _) => vec!["windows-x86_64"],
        ("darwin", "aarch64") => vec!["darwin-aarch64"],
        ("darwin", _) => vec!["darwin-x86_64"],
        (_, "aarch64") => vec!["linux-aarch64"],
        _ => vec!["linux-x86_64"],
    }
}

fn binary_target(agent: &RegistryAgent) -> Option<&BinaryTarget> {
    platform_targets()
        .into_iter()
        .find_map(|t| agent.distribution.binary.get(t))
}

fn on_path(name: &str) -> Option<PathBuf> {
    which::which(name).ok()
}

/// The distribution to use: the wanted one when it is there, else binary, npm, then uv. One this
/// machine can run comes first; without any, the first there is, so that the agent stays listed
/// and adding it says which runner is missing.
pub fn choose(agent: &RegistryAgent, wanted: DistKind) -> Option<DistKind> {
    choose_with(agent, wanted, |tool| on_path(tool).is_some())
}

fn choose_with(
    agent: &RegistryAgent,
    wanted: DistKind,
    has: impl Fn(&str) -> bool,
) -> Option<DistKind> {
    let offered = |k: DistKind| match k {
        DistKind::Binary => binary_target(agent).is_some(),
        DistKind::Npx => agent.distribution.npx.is_some(),
        DistKind::Uvx => agent.distribution.uvx.is_some(),
        DistKind::Auto => false,
    };
    let runs = |k: DistKind| match k {
        DistKind::Npx => has("npm"),
        DistKind::Uvx => has("uv"),
        DistKind::Binary | DistKind::Auto => true,
    };
    if wanted != DistKind::Auto {
        return offered(wanted).then_some(wanted);
    }
    let kinds = [DistKind::Binary, DistKind::Npx, DistKind::Uvx].map(|k| offered(k).then_some(k));
    let mut kinds = kinds.into_iter().flatten();
    kinds.clone().find(|k| runs(*k)).or_else(|| kinds.next())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

/// `name@x.y.z` for npm, `name@x.y.z` or `name==x.y.z` for uv: an exact version only.
fn exact_package(spec: &str, uv: bool) -> Option<(String, String)> {
    let (name, version) = if uv && spec.contains("==") {
        spec.split_once("==")?
    } else {
        // npm scopes start with `@`, so the version is after the last one.
        let at = spec.rfind('@').filter(|i| *i > 0)?;
        (&spec[..at], &spec[at + 1..])
    };
    let exact = !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        && version.chars().next().is_some_and(|c| c.is_ascii_digit());
    (exact && !name.is_empty()).then(|| (name.to_owned(), version.to_owned()))
}

/// Where the registry comes from: the CDN, or a development registry (a URL or a local file,
/// from `OCHRE_ACP_REGISTRY_URL`), whose `file://` downloads are allowed too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub url: String,
    pub development: bool,
}

impl Source {
    pub fn from_env() -> Source {
        match std::env::var("OCHRE_ACP_REGISTRY_URL") {
            Ok(s) if !s.is_empty() => Source::development(&s),
            _ => Source {
                url: REGISTRY_URL.to_owned(),
                development: false,
            },
        }
    }

    pub fn development(url: &str) -> Source {
        Source {
            url: url.to_owned(),
            development: true,
        }
    }
}

/// Download access: https only, except the local files a development registry points at.
pub(crate) fn fetch_url(
    source: &Source,
    url: &str,
    limit: u64,
    timeout: std::time::Duration,
    mut sink: impl std::io::Write,
) -> Result<u64, String> {
    // `file:///C:/x` on Windows; elsewhere the third slash starts the path.
    let local = url.strip_prefix("file://").map(|path| {
        path.strip_prefix('/')
            .filter(|_| cfg!(windows))
            .unwrap_or(path)
    });
    if let Some(path) = local {
        if !source.development {
            return Err("Only https downloads are allowed.".into());
        }
        let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        return std::io::copy(&mut (&mut f).take(limit + 1), &mut sink).map_err(|e| e.to_string());
    }
    if !url.starts_with("https://") {
        return Err(format!("{url} is not an https URL."));
    }
    let agent = crate::outside::agent()
        .timeout_global(Some(timeout))
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .header("User-Agent", "ochre")
        .call()
        .map_err(|e| e.to_string())?;
    let mut reader = response.body_mut().as_reader().take(limit + 1);
    std::io::copy(&mut reader, &mut sink).map_err(|e| e.to_string())
}

fn registry_dir(home: &Path) -> PathBuf {
    home.join("acp-registry")
}

/// The registry's agents, fetched (and cached) or from the cache when the network fails.
pub fn fetch(home: &Path, source: &Source) -> Result<Vec<RegistryAgent>, String> {
    let url = &source.url;
    let cache = registry_dir(home).join("registry.json");
    let mut body = vec![];
    let fetched = if source.development && Path::new(url).is_file() {
        std::fs::read(url)
            .map(|b| body = b)
            .map_err(|e| e.to_string())
    } else {
        fetch_url(
            source,
            url,
            MAX_REGISTRY_BYTES,
            std::time::Duration::from_secs(20 * 60),
            &mut body,
        )
        .map(|_| ())
    };
    let body = match fetched {
        Ok(()) if body.len() as u64 <= MAX_REGISTRY_BYTES => {
            let _ = std::fs::create_dir_all(registry_dir(home));
            let _ = std::fs::write(&cache, &body);
            body
        }
        Ok(()) => return Err("The ACP Registry is larger than 1 MiB.".into()),
        Err(e) => {
            std::fs::read(&cache).map_err(|_| format!("The ACP Registry is unavailable: {e}"))?
        }
    };
    let v: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| format!("The ACP Registry is invalid: {e}"))?;
    Ok(v["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_AGENTS)
        .filter_map(|a| serde_json::from_value::<RegistryAgent>(a.clone()).ok())
        .filter(|a| valid_id(&a.id) && safe_segment(&a.version))
        .collect())
}

/// Agents with a distribution for this machine whose name, id or description matches, without T3's own
/// providers.
pub fn search(home: &Path, source: &Source, query: &str) -> Result<Vec<SearchResult>, String> {
    let q = query.trim().to_lowercase();
    Ok(fetch(home, source)?
        .into_iter()
        .filter(|a| !FIRST_CLASS_IDS.contains(&a.id.as_str()))
        .filter(|a| {
            q.is_empty()
                || a.id.contains(&q)
                || a.name.to_lowercase().contains(&q)
                || a.description.to_lowercase().contains(&q)
        })
        .filter_map(|agent| {
            let distribution = choose(&agent, DistKind::Auto)?;
            let integrity = if distribution == DistKind::Binary
                && binary_target(&agent).is_some_and(|t| t.sha256.is_some())
            {
                "sha256"
            } else {
                "registry"
            };
            Some(SearchResult {
                agent,
                distribution,
                integrity: integrity.to_owned(),
            })
        })
        .collect())
}

fn receipt_path(home: &Path, agent_id: &str) -> PathBuf {
    registry_dir(home)
        .join("installs")
        .join(format!("{agent_id}.json"))
}

pub fn receipt(home: &Path, agent_id: &str) -> Option<Receipt> {
    let r: Receipt =
        serde_json::from_slice(&std::fs::read(receipt_path(home, agent_id)).ok()?).ok()?;
    r.executable.is_file().then_some(r)
}

fn tools_dir(home: &Path, agent_id: &str) -> PathBuf {
    home.join("tools").join(agent_id)
}

/// Removes an agent's install and its receipt. Blocking: a process that just stopped may hold
/// its executable for a moment (Windows), so removal is retried for a few seconds.
pub fn uninstall(home: &Path, agent_id: &str) {
    if !valid_id(agent_id) {
        return;
    }
    let _ = std::fs::remove_file(receipt_path(home, agent_id));
    let dir = tools_dir(home, agent_id);
    for _ in 0..20 {
        if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    tracing::warn!(
        agent_id,
        "could not remove the agent's install; it may still be running"
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Windows' own bsdtar reads zip as well as tar archives; Git's GNU tar on PATH does not.
pub(crate) fn tar() -> PathBuf {
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        let p = PathBuf::from(root).join("System32").join("tar.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("tar")
}

pub(crate) fn run(cmd: &mut std::process::Command) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let out = crate::process::Tie::tie(cmd)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn install_binary(home: &Path, source: &Source, agent: &RegistryAgent) -> Result<Receipt, String> {
    let target = binary_target(agent)
        .ok_or_else(|| format!("{} has no build for this platform.", agent.name))?;
    let platform = platform_targets()
        .into_iter()
        .find(|t| agent.distribution.binary.contains_key(*t))
        .unwrap_or_default();
    let root = tools_dir(home, &agent.id)
        .join(&agent.version)
        .join(platform);
    let staging = tools_dir(home, &agent.id).join(format!(".staging-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let result = (|| {
        let name = target
            .archive
            .split(['?', '#'])
            .next()
            .and_then(|u| u.rsplit('/').next())
            .filter(|n| safe_segment(n))
            .unwrap_or("download")
            .to_owned();
        let download = staging.join(format!(".{name}"));
        let mut file = std::fs::File::create(&download).map_err(|e| e.to_string())?;
        let mut hasher = sha2::Sha256::new();
        struct Tee<'a>(&'a mut std::fs::File, &'a mut sha2::Sha256);
        impl std::io::Write for Tee<'_> {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.1.update(b);
                self.0.write_all(b).map(|()| b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.0.flush()
            }
        }
        let size = fetch_url(
            source,
            &target.archive,
            MAX_ARCHIVE_BYTES,
            std::time::Duration::from_secs(20 * 60),
            Tee(&mut file, &mut hasher),
        )
        .map_err(|e| format!("The download of {} failed: {e}", agent.name))?;
        drop(file);
        if size > MAX_ARCHIVE_BYTES {
            return Err(format!("{}'s download is larger than 1 GiB.", agent.name));
        }
        if let Some(want) = &target.sha256
            && !hex(&hasher.finalize()).eq_ignore_ascii_case(want.trim())
        {
            return Err(format!(
                "{}'s download did not match its declared SHA-256.",
                agent.name
            ));
        }
        let lower = name.to_lowercase();
        let archive = [
            ".zip", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".tar",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext));
        #[cfg(target_os = "linux")]
        if lower.ends_with(".zip") {
            crate::unzip::unpack(&download, &staging)
                .map_err(|e| format!("{}'s archive could not be unpacked: {e}", agent.name))?;
            let _ = std::fs::remove_file(&download);
            return Ok(());
        }
        if archive {
            // Every entry must stay inside the install folder.
            // A virus scanner can still hold the file it has just seen written: ask again.
            let mut listed = run(std::process::Command::new(tar()).arg("-tf").arg(&download));
            for _ in 0..8 {
                if listed.is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
                listed = run(std::process::Command::new(tar()).arg("-tf").arg(&download));
            }
            let listing = listed?;
            for entry in listing.lines() {
                let e = entry.replace('\\', "/");
                if e.starts_with('/') || e.contains(':') || e.split('/').any(|s| s == "..") {
                    return Err(format!(
                        "{}'s archive has an unsafe path: {entry}",
                        agent.name
                    ));
                }
            }
            run(std::process::Command::new(tar())
                .arg("-xf")
                .arg(&download)
                .arg("-C")
                .arg(&staging))
            .map_err(|e| format!("{}'s archive could not be unpacked: {e}", agent.name))?;
            let _ = std::fs::remove_file(&download);
        } else {
            std::fs::rename(&download, staging.join(&name)).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&root);
    if let Some(parent) = root.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&staging, &root).map_err(|e| e.to_string())?;
    let segments: Vec<&str> = target
        .cmd
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segments.contains(&"..") || segments.is_empty() {
        return Err(format!("{} declares an unsafe command path.", agent.name));
    }
    let mut executable = root.clone();
    executable.extend(&segments);
    if !executable.is_file() {
        // `cmd` may leave out `.exe`.
        let exe = executable.with_extension("exe");
        if exe.is_file() {
            executable = exe;
        } else {
            return Err(format!(
                "{}'s archive did not contain '{}'.",
                agent.name, target.cmd
            ));
        }
    }
    let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
    let canonical = executable.canonicalize().map_err(|e| e.to_string())?;
    if !canonical.starts_with(&canonical_root) {
        return Err(format!("{} declares an unsafe command path.", agent.name));
    }
    // A bare download has no executable bit, and some archives forget it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut mode = std::fs::metadata(&executable)
            .map_err(|e| e.to_string())?
            .permissions();
        mode.set_mode(mode.mode() | 0o755);
        std::fs::set_permissions(&executable, mode).map_err(|e| e.to_string())?;
    }
    Ok(Receipt {
        agent_id: agent.id.clone(),
        version: agent.version.clone(),
        distribution: DistKind::Binary,
        executable,
        args: target.args.clone(),
        env: target.env.clone(),
        bin_dir: None,
    })
}

/// npm's `bin` command for a package: its only one, or the one named like the package or agent.
fn npm_command(manifest: &serde_json::Value, package: &str, agent_id: &str) -> Option<String> {
    let unscoped = package.rsplit('/').next().unwrap_or(package);
    match &manifest["bin"] {
        serde_json::Value::String(_) => Some(unscoped.to_owned()),
        serde_json::Value::Object(map) if map.len() == 1 => map.keys().next().cloned(),
        serde_json::Value::Object(map) => [unscoped, agent_id]
            .into_iter()
            .find(|n| map.contains_key(*n))
            .map(str::to_owned),
        _ => None,
    }
}

fn install_npm(home: &Path, agent: &RegistryAgent, dist: &PackageDist) -> Result<Receipt, String> {
    let (name, _) = exact_package(&dist.package, false)
        .ok_or_else(|| format!("{} does not pin an exact npm version.", agent.name))?;
    let npm = on_path("npm").ok_or("npm is not on PATH. Install Node.js to add this agent.")?;
    let prefix = tools_dir(home, &agent.id).join(&agent.version).join("npm");
    std::fs::create_dir_all(&prefix).map_err(|e| e.to_string())?;
    run(std::process::Command::new(&npm)
        .args(["install", "--global", &dist.package, "--prefix"])
        .arg(&prefix)
        .env("npm_config_prefix", &prefix))
    .map_err(|e| format!("npm could not install {}: {e}", dist.package))?;
    let modules = if cfg!(windows) {
        prefix.join("node_modules")
    } else {
        prefix.join("lib").join("node_modules")
    };
    let mut package_root = modules;
    package_root.extend(name.split('/'));
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(package_root.join("package.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let command = npm_command(&manifest, &name, &agent.id)
        .ok_or_else(|| format!("{} has no command to run.", dist.package))?;
    let bin_dir = if cfg!(windows) {
        prefix.clone()
    } else {
        prefix.join("bin")
    };
    let executable = which::which_in(&command, Some(&bin_dir), &bin_dir).map_err(|_| {
        format!(
            "npm installed {} without its `{command}` command.",
            dist.package
        )
    })?;
    Ok(Receipt {
        agent_id: agent.id.clone(),
        version: agent.version.clone(),
        distribution: DistKind::Npx,
        executable,
        args: dist.args.clone(),
        env: dist.env.clone(),
        bin_dir: Some(bin_dir),
    })
}

fn install_uv(home: &Path, agent: &RegistryAgent, dist: &PackageDist) -> Result<Receipt, String> {
    let (name, _) = exact_package(&dist.package, true).ok_or_else(|| {
        format!(
            "{} does not pin an exact Python package version.",
            agent.name
        )
    })?;
    let uv = on_path("uv").ok_or("uv is not on PATH. Install uv to add this agent.")?;
    let root = tools_dir(home, &agent.id)
        .join(&agent.version)
        .join("python");
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    run(std::process::Command::new(&uv)
        .args(["tool", "install", "--force", &dist.package])
        .env("UV_TOOL_DIR", &root)
        .env("UV_TOOL_BIN_DIR", &bin_dir))
    .map_err(|e| format!("uv could not install {}: {e}", dist.package))?;
    let normalized = name.to_lowercase().replace(['_', '.'], "-");
    let executable = [name.as_str(), normalized.as_str(), agent.id.as_str()]
        .into_iter()
        .find_map(|c| which::which_in(c, Some(&bin_dir), &bin_dir).ok())
        .or_else(|| {
            // A package whose command is named otherwise: its only command.
            let mut found = std::fs::read_dir(&bin_dir)
                .ok()?
                .flatten()
                .map(|e| e.path());
            let first = found.next()?;
            found.next().is_none().then_some(first)
        })
        .ok_or_else(|| format!("uv installed {} without a command to run.", dist.package))?;
    Ok(Receipt {
        agent_id: agent.id.clone(),
        version: agent.version.clone(),
        distribution: DistKind::Uvx,
        executable,
        args: dist.args.clone(),
        env: dist.env.clone(),
        bin_dir: Some(bin_dir),
    })
}

/// Installs (or reinstalls) an agent and records its receipt. Blocking.
pub fn install(
    home: &Path,
    source: &Source,
    agent: &RegistryAgent,
    wanted: DistKind,
) -> Result<Receipt, String> {
    let kind = choose(agent, wanted).ok_or_else(|| {
        format!(
            "ACP Registry agent '{}' has no compatible distribution for this environment.",
            agent.id
        )
    })?;
    let receipt = match kind {
        DistKind::Binary => install_binary(home, source, agent)?,
        DistKind::Npx => install_npm(
            home,
            agent,
            agent.distribution.npx.as_ref().ok_or("no npm package")?,
        )?,
        DistKind::Uvx => install_uv(
            home,
            agent,
            agent.distribution.uvx.as_ref().ok_or("no Python package")?,
        )?,
        DistKind::Auto => unreachable!("choose never answers Auto"),
    };
    let path = receipt_path(home, &agent.id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    // Older versions of the agent go.
    if let Ok(entries) = std::fs::read_dir(tools_dir(home, &agent.id)) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy() != agent.version {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_pin_exact_versions() {
        assert_eq!(
            exact_package("@github/copilot@1.0.117", false),
            Some(("@github/copilot".into(), "1.0.117".into()))
        );
        assert_eq!(exact_package("@github/copilot", false), None);
        assert_eq!(exact_package("pkg@latest", false), None);
        assert_eq!(
            exact_package("fast-agent-acp==0.10.66", true),
            Some(("fast-agent-acp".into(), "0.10.66".into()))
        );
        assert!(valid_id("github-copilot-cli") && !valid_id("../x") && !valid_id("Up"));
        let manifest = serde_json::json!({ "bin": { "copilot": "x.js" } });
        assert_eq!(
            npm_command(&manifest, "@github/copilot", "github-copilot-cli").as_deref(),
            Some("copilot")
        );
    }

    /// T3 #62643: the missing runner is named when the agent is added, not by hiding the agent.
    #[test]
    fn an_agent_whose_runner_is_missing_stays_listed() {
        let agent = |distribution: serde_json::Value| -> RegistryAgent {
            serde_json::from_value(serde_json::json!({
                "id": "a", "name": "A", "version": "1.0.0", "description": "",
                "distribution": distribution
            }))
            .expect("agent")
        };
        let npm = serde_json::json!({ "package": "a@1.0.0" });
        let uv = serde_json::json!({ "package": "a==1.0.0" });
        let both = agent(serde_json::json!({ "npx": npm, "uvx": uv }));
        let only_uv = agent(serde_json::json!({ "uvx": uv }));
        let choose =
            |agent, wanted, tools: &[&str]| choose_with(agent, wanted, |t| tools.contains(&t));
        assert_eq!(choose(&both, DistKind::Auto, &[]), Some(DistKind::Npx));
        assert_eq!(
            choose(&only_uv, DistKind::Auto, &["npm"]),
            Some(DistKind::Uvx)
        );
        assert_eq!(choose(&both, DistKind::Npx, &[]), Some(DistKind::Npx));
        // One that runs here comes first.
        assert_eq!(choose(&both, DistKind::Auto, &["uv"]), Some(DistKind::Uvx));
        assert_eq!(choose(&only_uv, DistKind::Npx, &["npm"]), None);
        assert_eq!(
            choose(&agent(serde_json::json!({})), DistKind::Auto, &["npm"]),
            None
        );
    }
}
