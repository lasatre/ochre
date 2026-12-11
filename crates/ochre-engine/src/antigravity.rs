//! Google Antigravity (T3's `AntigravityInstallation.ts`, `antigravityCliRelease.ts` and
//! `antigravityAuthSupport.ts`): Google's `agy` CLI speaks ACP (`agy acp`). Ochre installs
//! Google's own build into its folder, checked against the manifest's SHA-512 and by an ACP
//! handshake before it is used, and gives every launch a profile folder of its own.
//!
//! The runtime is a one-file bundle that unpacks about 1 GB on every start, so nothing here runs
//! it to check health: the install record says which version is there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest as _;

use ochre_core::{CommandError, ProviderKind, ThreadId};

use crate::acp_registry::Source;
use crate::provider::SessionInput;
use crate::{Ochre, OchreError, Update};

pub const MANIFEST_BASE: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";
/// The first release that serves editors other than Google's own ("open model access").
pub const MIN_VERSION: (u64, u64, u64) = (1, 5, 1);
pub const SIGN_IN_REQUIRED: &str = "Sign in to Antigravity in Settings before you continue.";
pub const INSTANCE_ID: &str = "antigravity";
const MAX_BYTES: u64 = 512 << 20;
const RECORD_MAX_BYTES: u64 = 8 << 10;
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(90);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(45 * 60);
pub const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const RECORD: &str = ".install-complete.json";

/// The sign-in methods (T3's `authMethod` setting), with their setting labels.
pub const AUTH_METHODS: [(&str, &str); 4] = [
    ("oauth-personal", "Google account"),
    ("oauth-business", "Gemini Enterprise"),
    ("gemini-api-key", "Gemini API key"),
    ("agent-platform", "Agent Platform (Vertex AI)"),
];
pub const DEFAULT_AUTH_METHOD: &str = "oauth-personal";

/// The method's name in status lines.
pub fn auth_label(method: &str) -> &'static str {
    match method {
        "oauth-business" => "Gemini Enterprise",
        "gemini-api-key" => "Gemini API key",
        "agent-platform" => "Agent Platform",
        _ => "Google account",
    }
}

/// Signs in through Google in the browser (the others take a key or a project).
pub fn browser_method(method: &str) -> bool {
    matches!(method, "oauth-personal" | "oauth-business")
}

/// The secret the API key is kept under.
pub const API_KEY_SECRET: &str = "antigravity-api-key";

/// Removed from every launch: each method gets exactly its own credentials.
pub const STRIPPED_ENV: [&str; 18] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
    "BROWSER",
    "PYTHONUNBUFFERED",
    "ELECTRON_RUN_AS_NODE",
    "CHROME_CRASHPAD_PIPE_NAME",
];

/// This machine's build of the CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
    /// The manifest's name, e.g. `windows_amd64`.
    pub manifest: String,
    /// The download's folder, e.g. `windows-x64`.
    folder: String,
    /// The download's file, e.g. `cli_windows_x64.exe`.
    file: String,
    pub exe: &'static str,
    /// Windows' download is the executable itself; the others are a `.tar.gz` of it.
    raw: bool,
    /// The install folder's name, e.g. `win32-x64`.
    pub dir: String,
}

pub fn platform() -> Option<Platform> {
    let (os, file_os, dir_os) = match std::env::consts::OS {
        "windows" => ("windows", "windows", "win32"),
        "macos" => ("darwin", "mac", "darwin"),
        "linux" => ("linux", "linux", "linux"),
        _ => return None,
    };
    let (cpu, file_cpu, folder_cpu, dir_cpu) = match std::env::consts::ARCH {
        "x86_64" => ("amd64", "x64", "x64", "x64"),
        "aarch64" => ("arm64", "arm64", "arm", "arm64"),
        _ => return None,
    };
    let musl = os == "linux"
        && Path::new(if cpu == "arm64" {
            "/lib/libc.musl-aarch64.so.1"
        } else {
            "/lib/libc.musl-x86_64.so.1"
        })
        .exists();
    let m = if musl { "_musl" } else { "" };
    Some(Platform {
        manifest: format!("{os}_{cpu}{m}"),
        folder: format!("{os}-{folder_cpu}{}", if musl { "-musl" } else { "" }),
        file: format!(
            "cli_{file_os}_{file_cpu}{m}.{}",
            if os == "windows" { "exe" } else { "tar.gz" }
        ),
        exe: if os == "windows" {
            "agy.exe"
        } else {
            "antigravity"
        },
        raw: os == "windows",
        dir: format!("{dir_os}-{dir_cpu}"),
    })
}

fn unsupported() -> String {
    format!(
        "Google does not publish an Antigravity runtime for {}-{}. Use a supported environment or a custom executable.",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Where the manifest comes from: Google's updater, or a development manifest (a URL or file,
/// `OCHRE_ANTIGRAVITY_MANIFEST_URL`) whose downloads may be local files.
pub fn source_from_env() -> Source {
    match std::env::var("OCHRE_ANTIGRAVITY_MANIFEST_URL") {
        Ok(s) if !s.is_empty() => Source::development(&s),
        _ => Source {
            url: MANIFEST_BASE.to_owned(),
            development: false,
        },
    }
}

/// One release in the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha512: String,
}

impl Release {
    /// The install folder's name: the first 64 hex digits of the download's SHA-512.
    fn id(&self) -> &str {
        &self.sha512[..64]
    }
}

/// `1.5.1`, `v1.5.1` or `agy_acp_server_1.5.1` (anything after the third number is ignored).
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim();
    let v = v
        .strip_prefix("agy_acp_server_")
        .or_else(|| v.strip_prefix('v'))
        .unwrap_or(v);
    let mut parts = v.splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let rest = parts.next()?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((major, minor, digits.parse().ok()?))
}

/// The refusal for a runtime older than [`MIN_VERSION`]; an unreadable version passes.
pub fn version_gate(version: &str, managed: bool, exe: &Path) -> Option<String> {
    let v = parse_version(version)?;
    if v >= MIN_VERSION {
        return None;
    }
    let action = if managed {
        "Update it in Antigravity setup".to_owned()
    } else {
        format!("Update the Antigravity executable at {}", exe.display())
    };
    Some(format!(
        "Antigravity {version} only serves allowlisted editors, not Ochre. {action} to 1.5.1 or newer, then retry."
    ))
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The manifest's release, when it is Google's download for this platform.
fn valid_release(r: &Release, p: &Platform, development: bool) -> bool {
    let strict_version = {
        let parts: Vec<&str> = r.version.split('.').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    if !strict_version || !is_hex(&r.sha512, 128) {
        return false;
    }
    if development && !r.url.starts_with("https://") {
        return true;
    }
    let prefix = format!(
        "https://storage.googleapis.com/antigravity-public/antigravity-cli/{}-",
        r.version
    );
    let Some(rest) = r.url.strip_prefix(&prefix) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    parts.len() == 3
        && !parts[0].is_empty()
        && parts[0].bytes().all(|b| b.is_ascii_digit())
        && parts[1] == p.folder
        && parts[2] == p.file
}

/// The manifest's current release for this platform; any failure is "no release".
pub fn fetch_release(source: &Source, p: &Platform) -> Option<Release> {
    let url = if source.development {
        source.url.clone()
    } else {
        format!("{}/{}.json", source.url, p.manifest)
    };
    let mut body = vec![];
    if source.development && !url.contains("://") {
        body = std::fs::read(&url).ok()?;
    } else {
        crate::acp_registry::fetch_url(source, &url, 64 << 10, Duration::from_secs(10), &mut body)
            .ok()?;
    }
    let mut r: Release = serde_json::from_slice(&body).ok()?;
    r.sha512 = r.sha512.to_lowercase();
    valid_release(&r, p, source.development).then_some(r)
}

pub fn managed_dir(home: &Path, p: &Platform) -> PathBuf {
    home.join("tools").join("antigravity-acp").join(&p.dir)
}

/// The folder Antigravity keeps its sign-in, settings and sessions in.
pub fn profile_dir(home: &Path) -> PathBuf {
    home.join("providers")
        .join("antigravity")
        .join(crate::acp_registry::sha256_hex(INSTANCE_ID.as_bytes()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RecordExe {
    name: String,
    bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    #[serde(rename = "releaseId")]
    release_id: String,
    version: String,
    executable: RecordExe,
}

fn read_small(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > RECORD_MAX_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

/// The installed managed runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Managed {
    pub exe: PathBuf,
    pub version: String,
}

/// A finished install in `dir` (the record is there and the executable is as recorded).
/// T3's room for an install: the largest download, the largest runtime and a margin.
const FREE_SPACE_REQUIRED: u64 = (512 + 512 + 256) * 1024 * 1024;

/// An install is refused when the volume has less than [`FREE_SPACE_REQUIRED`] free.
fn free_space_check(free: u64) -> Result<(), String> {
    if free < FREE_SPACE_REQUIRED {
        return Err(format!(
            "Antigravity needs at least {} MiB of free space to install.",
            FREE_SPACE_REQUIRED.div_ceil(1024 * 1024)
        ));
    }
    Ok(())
}

fn installed_at(dir: &Path, release_id: &str, p: &Platform) -> Result<Managed, String> {
    let record: Record = read_small(&dir.join(RECORD))
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("The managed Antigravity runtime is incomplete. Reinstall it.")?;
    if record.release_id != release_id {
        return Err("The managed runtime record is invalid. Reinstall Antigravity.".into());
    }
    if record.executable.name != p.exe {
        return Err(format!(
            "Antigravity {} predates the Antigravity CLI and no longer works with this Ochre release. Update it in Antigravity setup.",
            record.version
        ));
    }
    let exe = dir.join(p.exe);
    let ok = std::fs::symlink_metadata(&exe)
        .is_ok_and(|m| m.is_file() && m.len() == record.executable.bytes);
    if !ok {
        return Err(
            "The managed Antigravity runtime changed on disk. Reinstall it in Antigravity setup."
                .into(),
        );
    }
    Ok(Managed {
        exe,
        version: record.version,
    })
}

/// The active managed runtime (`active.json`), `None` when none is installed.
pub fn managed(home: &Path) -> Result<Option<Managed>, String> {
    let Some(p) = platform() else {
        return Ok(None);
    };
    let dir = managed_dir(home, &p);
    let active = dir.join("active.json");
    if !active.exists() {
        return Ok(None);
    }
    let id = read_small(&active)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["releaseId"].as_str().map(str::to_owned))
        .filter(|id| is_hex(id, 64))
        .ok_or("The managed runtime record is invalid. Reinstall Antigravity.")?;
    installed_at(&dir.join("versions").join(&id), &id, &p).map(Some)
}

/// Where a runtime came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeSource {
    Custom,
    Managed,
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub exe: PathBuf,
    pub source: RuntimeSource,
    /// Known without running it: the managed install's record.
    pub version: Option<String>,
}

/// `agy` or `antigravity` (with a Windows extension): anything else is not the CLI.
fn agy_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let stem = ["exe", "cmd", "bat"]
        .iter()
        .find_map(|ext| name.strip_suffix(&format!(".{ext}")))
        .unwrap_or(&name);
    stem == "agy" || stem == "antigravity"
}

fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\"))
        && let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(p)
}

/// The runtime to launch: the custom path, else the managed install, else `agy` on PATH.
pub fn resolve(home: &Path, custom: Option<&Path>) -> Result<Resolved, String> {
    if let Some(custom) = custom
        .map(|c| c.to_string_lossy().trim().to_owned())
        .filter(|c| !c.is_empty())
    {
        let wanted = expand_home(&custom);
        return which::which(&wanted)
            .ok()
            .filter(|p| p.is_file() && (agy_name(&wanted) || agy_name(p)))
            .map(|exe| Resolved {
                exe,
                source: RuntimeSource::Custom,
                version: None,
            })
            .ok_or_else(|| {
                "The custom Antigravity executable is missing or not executable, or it is not the agy CLI."
                    .to_owned()
            });
    }
    if let Some(m) = managed(home)? {
        return Ok(Resolved {
            exe: m.exe,
            source: RuntimeSource::Managed,
            version: Some(m.version),
        });
    }
    if let Some(exe) = which::which("agy").ok().filter(|p| agy_name(p)) {
        return Ok(Resolved {
            exe,
            source: RuntimeSource::Path,
            version: None,
        });
    }
    Err(if platform().is_some() {
        "Antigravity ACP runtime is not installed. Install it in this environment's provider settings or set a custom ACP executable path. The Antigravity app, IDE, and CLI are separate installations.".to_owned()
    } else {
        unsupported()
    })
}

/// `agy acp` with the profile; the app-data folder is relative on purpose (the CLI puts it
/// under the profile).
pub fn launch_args(profile: &Path) -> Vec<String> {
    vec![
        "acp".into(),
        "--gemini-dir".into(),
        profile.display().to_string(),
        "--app-data-dir".into(),
        "antigravity-acp".into(),
    ]
}

/// Why the sign-in method cannot launch as configured.
pub fn config_issue(
    method: &str,
    api_key: Option<&str>,
    project: Option<&str>,
    location: Option<&str>,
) -> Option<String> {
    let has = |v: Option<&str>| v.is_some_and(|v| !v.trim().is_empty());
    match method {
        "oauth-business" if !(has(project) && has(location)) => Some(
            "Gemini Enterprise needs a GCP project and location in the Antigravity provider settings."
                .into(),
        ),
        "gemini-api-key" if !has(api_key) => {
            Some("Enter a Gemini API key in the Antigravity provider settings.".into())
        }
        "agent-platform" if !has(api_key) && !(has(project) && has(location)) => Some(
            "Agent Platform needs an API key, or a GCP project and location, in the Antigravity provider settings."
                .into(),
        ),
        _ => None,
    }
}

/// The launch's environment: the user's additions without Google credentials, then the
/// profile's own settings and the method's key.
pub fn launch_env(
    user_env: &BTreeMap<String, String>,
    profile: &Path,
    method: &str,
    api_key: Option<&str>,
) -> Vec<(String, String)> {
    let stripped = |k: &str| STRIPPED_ENV.iter().any(|s| s.eq_ignore_ascii_case(k));
    let mut env: Vec<(String, String)> = user_env
        .iter()
        .filter(|(k, _)| !stripped(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.push(("GEMINI_HOME".into(), profile.display().to_string()));
    env.push(("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into()));
    env.push(("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()));
    env.push(("PYTHONUNBUFFERED".into(), "1".into()));
    let key = api_key.map(str::trim).filter(|k| !k.is_empty());
    match method {
        // The 1.5 CLI keeps a Google sign-in in one shared OS keyring entry unless it thinks
        // it runs over SSH; then it uses the profile's own file.
        "oauth-personal" => {
            let ssh = user_env
                .get("SSH_CONNECTION")
                .cloned()
                .or_else(|| std::env::var("SSH_CONNECTION").ok())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "127.0.0.1 0 127.0.0.1 0".into());
            env.retain(|(k, _)| k != "SSH_CONNECTION");
            env.push(("SSH_CONNECTION".into(), ssh));
        }
        "gemini-api-key" => {
            if let Some(k) = key {
                env.push(("GEMINI_API_KEY".into(), k.into()));
            }
        }
        "agent-platform" => {
            if let Some(k) = key {
                env.push(("GOOGLE_API_KEY".into(), k.into()));
            }
        }
        _ => {}
    }
    // The bundled Python has no CA paths of its own on Linux.
    if cfg!(target_os = "linux")
        && std::env::var_os("SSL_CERT_FILE").is_none()
        && std::env::var_os("SSL_CERT_DIR").is_none()
        && let Some(bundle) = std::env::var("NIX_SSL_CERT_FILE")
            .ok()
            .into_iter()
            .chain(
                [
                    "/etc/ssl/certs/ca-bundle.crt",
                    "/etc/ssl/certs/ca-certificates.crt",
                    "/etc/pki/tls/certs/ca-bundle.crt",
                    "/etc/ssl/cert.pem",
                ]
                .map(str::to_owned),
            )
            .find(|p| Path::new(p).is_absolute() && Path::new(p).is_file())
    {
        env.push(("SSL_CERT_FILE".into(), bundle));
    }
    env
}

/// The env keys to clear from the inherited environment before [`launch_env`] applies.
pub fn env_remove() -> Vec<String> {
    STRIPPED_ENV.iter().map(|s| (*s).to_owned()).collect()
}

pub(crate) fn user_home() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                let mut p = PathBuf::from(drive);
                p.push(path);
                Some(p)
            })
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Makes the profile ready for a launch: its folders, and `settings.json` naming the method
/// (never a credential), so the CLI's sign-out clears only that method. The user's `~/.gemini`
/// skills and rules are linked in.
pub fn prepare_profile(
    profile: &Path,
    method: &str,
    project: Option<&str>,
    location: Option<&str>,
) -> std::io::Result<()> {
    let data = profile.join("antigravity-acp");
    std::fs::create_dir_all(&data)?;
    crate::secrets::owner_only(profile, 0o700);
    crate::secrets::owner_only(&data, 0o700);
    let mut settings = json!({ "auth": { "type": method } });
    let mut gcp = serde_json::Map::new();
    for (k, v) in [("project", project), ("location", location)] {
        if let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) {
            gcp.insert(k.into(), json!(v));
        }
    }
    if !gcp.is_empty() {
        settings["gcp"] = Value::Object(gcp);
    }
    std::fs::write(data.join("settings.json"), format!("{settings}\n"))?;
    if let Some(home) = user_home() {
        link_user_config(&home.join(".gemini"), profile);
    }
    Ok(())
}

fn is_link(path: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if m.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    m.file_type().is_symlink()
}

fn link_dir(target: &Path, link: &Path) {
    if !target.is_dir() {
        // The user has none: a link left from before goes.
        if is_link(link) {
            let _ = std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link));
        }
        return;
    }
    if is_link(link) {
        return;
    }
    // An empty placeholder folder gives way; a real one is the profile's own.
    if link.exists() && std::fs::remove_dir(link).is_err() {
        return;
    }
    if let Some(parent) = link.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let _ = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(target, link);
    }
}

/// The user's skills and rules in `~/.gemini`, seen from the profile: folders linked, rule
/// files linked (copied on Windows, where file links need privileges; a copy the profile
/// changed is left alone).
fn link_user_config(gemini: &Path, profile: &Path) {
    for rel in ["config/skills", "antigravity-cli/skills"] {
        link_dir(&gemini.join(rel), &profile.join(rel));
    }
    let files = ["AGENTS.md", "GEMINI.md", "config/skills.json"];
    #[cfg(unix)]
    for rel in files {
        let (target, link) = (gemini.join(rel), profile.join(rel));
        if target.is_file() {
            if !link.exists() && !is_link(&link) {
                if let Some(parent) = link.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::os::unix::fs::symlink(&target, &link);
            }
        } else if is_link(&link) {
            let _ = std::fs::remove_file(&link);
        }
    }
    #[cfg(windows)]
    {
        let manifest_path = profile.join(".ochre-rule-copies.json");
        let mut manifest: BTreeMap<String, String> = std::fs::read(&manifest_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let hash = |p: &Path| {
            std::fs::read(p)
                .ok()
                .map(|b| crate::acp_registry::sha256_hex(&b))
        };
        for rel in files {
            let (source, copy) = (gemini.join(rel), profile.join(rel));
            let ours = match (hash(&copy), manifest.get(rel)) {
                (None, _) => true,
                (Some(h), Some(recorded)) => h == *recorded,
                (Some(_), None) => false,
            };
            if !ours {
                continue;
            }
            match std::fs::read(&source) {
                Ok(bytes) => {
                    if let Some(parent) = copy.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&copy, &bytes).is_ok() {
                        manifest.insert(rel.into(), crate::acp_registry::sha256_hex(&bytes));
                    }
                }
                Err(_) => {
                    if manifest.remove(rel).is_some() {
                        let _ = std::fs::remove_file(&copy);
                    }
                }
            }
        }
        if let Ok(text) = serde_json::to_string(&manifest) {
            let _ = std::fs::write(manifest_path, text);
        }
    }
}

/// Spawns a runtime in a throwaway profile and checks it is Google's release `version` (T3's
/// handshake): name, version, protocol and the capabilities Ochre relies on.
pub async fn validate(exe: &Path, version: &str) -> Result<(), String> {
    let temp = std::env::temp_dir().join(format!(
        "ochre-antigravity-validate-{}",
        uuid::Uuid::new_v4()
    ));
    let profile = temp.join("profile");
    std::fs::create_dir_all(profile.join("antigravity-acp")).map_err(|e| e.to_string())?;
    let env = launch_env(&BTreeMap::new(), &profile, DEFAULT_AUTH_METHOD, None);
    let result = async {
        let mut conn = crate::acp_auth::Conn::spawn_clean(
            exe,
            &launch_args(&profile),
            &env,
            &env_remove(),
            &temp,
        )
        .map_err(|_| "The downloaded Antigravity runtime could not start in this environment.".to_owned())?;
        let init = tokio::time::timeout(VALIDATION_TIMEOUT, conn.initialize()).await;
        let stderr = conn.stderr_tail();
        conn.close().await;
        let init = match init {
            Err(_) => return Err("Antigravity runtime verification timed out after 90 seconds. Check Ochre's logs for startup errors, then retry installation.".to_owned()),
            Ok(Err(_)) => {
                return Err(if stderr.contains("AF_INET6") || stderr.contains("enforce_kernel_ipv6_support") {
                    "Antigravity requires IPv6 socket support. Enable IPv6 in this environment. On WSL, remove ipv6.disable=1 from .wslconfig and run wsl --shutdown.".to_owned()
                } else if stderr.contains("page-size.cc") || stderr.contains("Compile-time page size does not match") {
                    "Google's linux-arm64 Antigravity runtime needs a kernel with 4 KiB memory pages, and this kernel uses larger pages (as on Asahi Linux or Raspberry Pi 5). Use a remote environment or a custom Antigravity executable.".to_owned()
                } else {
                    "The downloaded Antigravity runtime could not start in this environment.".to_owned()
                });
            }
            Ok(Ok(v)) => v,
        };
        let caps = &init["agentCapabilities"];
        let ok = init["agentInfo"]["name"] == "Antigravity ACP Server"
            && init["agentInfo"]["version"].as_str() == Some(version)
            && matches!(init["protocolVersion"].as_i64(), Some(1 | 2))
            && caps["loadSession"] == true
            && !caps["sessionCapabilities"]["resume"].is_null()
            && caps["sessionCapabilities"]["resume"] != false
            && !caps["auth"]["logout"].is_null()
            && caps["auth"]["logout"] != false
            && init["authMethods"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|m| m["id"] == DEFAULT_AUTH_METHOD);
        if ok {
            Ok(())
        } else {
            Err("The downloaded runtime did not identify as the expected Google Antigravity release.".to_owned())
        }
    }
    .await;
    remove_dir_retrying(&temp);
    result
}

/// Windows keeps a just-killed process's files open for a moment (and antivirus scans new
/// executables), so removal retries for a while.
fn remove_dir_retrying(dir: &Path) -> bool {
    for _ in 0..if cfg!(windows) { 40 } else { 1 } {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
    false
}

/// The managed runtime's installation, as setup shows it (T3's `ProviderInstallState`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    #[default]
    Idle,
    Downloading,
    Extracting,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct InstallState {
    pub phase: InstallPhase,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    /// Google's current release.
    pub version: Option<String>,
    pub installed_version: Option<String>,
    pub can_remove: bool,
    pub message: Option<String>,
    /// Google publishes a runtime for this machine.
    pub supported: bool,
}

impl InstallState {
    pub fn installing(&self) -> bool {
        matches!(
            self.phase,
            InstallPhase::Downloading | InstallPhase::Extracting | InstallPhase::Verifying
        )
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    state: Option<InstallState>,
    cancel: Option<Arc<AtomicBool>>,
    checked_at: Option<Instant>,
    source: Option<Source>,
}

const CANCELLED: &str = "Installation cancelled. The previous runtime is unchanged.";

/// Hashes, counts and caps a download as it is written, and stops when cancelled.
struct Sink<'a> {
    file: std::fs::File,
    hash: sha2::Sha512,
    bytes: u64,
    cancel: &'a AtomicBool,
    progress: &'a dyn Fn(u64),
    last: Instant,
}

impl std::io::Write for Sink<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other(CANCELLED));
        }
        self.bytes += buf.len() as u64;
        if self.bytes > MAX_BYTES {
            return Err(std::io::Error::other(
                "The Antigravity download exceeded its allowed size.",
            ));
        }
        self.hash.update(buf);
        self.file.write_all(buf)?;
        if self.last.elapsed() >= Duration::from_millis(250) {
            self.last = Instant::now();
            (self.progress)(self.bytes);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// Downloads and unpacks a release into `staging/runtime`; answers the executable.
fn download(
    source: &Source,
    release: &Release,
    p: &Platform,
    staging: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
    extracting: &dyn Fn(),
) -> Result<PathBuf, String> {
    let archive = staging.join("download");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&archive)
        .map_err(|e| e.to_string())?;
    let mut sink = Sink {
        file,
        hash: sha2::Sha512::new(),
        bytes: 0,
        cancel,
        progress,
        last: Instant::now(),
    };
    let fetched = crate::acp_registry::fetch_url(
        source,
        &release.url,
        MAX_BYTES,
        DOWNLOAD_TIMEOUT,
        &mut sink,
    );
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    if let Err(e) = fetched {
        return Err(if e.contains("exceeded its allowed size") {
            e
        } else {
            "Could not download Antigravity from Google. Check the network connection and any proxy settings, then try again.".into()
        });
    }
    progress(sink.bytes);
    let digest: String = sink
        .hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    drop(sink.file);
    if digest != release.sha512 {
        return Err(
            "The Antigravity download failed its size or checksum check. Nothing was installed."
                .into(),
        );
    }
    extracting();
    let runtime = staging.join("runtime");
    std::fs::create_dir_all(&runtime).map_err(|e| e.to_string())?;
    let exe = runtime.join(p.exe);
    if p.raw {
        std::fs::rename(&archive, &exe).map_err(|e| e.to_string())?;
    } else {
        let tar = crate::acp_registry::tar();
        let listing =
            crate::acp_registry::run(std::process::Command::new(&tar).arg("-tzf").arg(&archive))
                .map_err(|_| "Could not extract the Antigravity executable.".to_owned())?;
        let verbose =
            crate::acp_registry::run(std::process::Command::new(&tar).arg("-tvzf").arg(&archive))
                .map_err(|_| "Could not extract the Antigravity executable.".to_owned())?;
        let names: Vec<&str> = listing.lines().filter(|l| !l.is_empty()).collect();
        let entries: Vec<&str> = verbose.lines().filter(|l| !l.is_empty()).collect();
        if names != [p.exe] || entries.len() != 1 || !entries[0].starts_with('-') {
            return Err("The Antigravity archive must contain one regular executable.".into());
        }
        let out = std::process::Command::new(&tar)
            .arg("-xOzf")
            .arg(&archive)
            .arg(p.exe)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|_| "Could not extract the Antigravity executable.".to_owned())?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err("Could not extract the Antigravity executable.".into());
        }
        if out.stdout.len() as u64 > MAX_BYTES {
            return Err("The Antigravity executable exceeded its size limit.".into());
        }
        std::fs::write(&exe, &out.stdout).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&archive);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
        }
    }
    Ok(exe)
}

/// Moves a verified runtime into `versions/<id>` with its record, points `active.json` at it,
/// and removes the other versions.
fn publish(dir: &Path, staged: &Path, release: &Release, p: &Platform) -> Result<(), String> {
    let versions = dir.join("versions");
    let exe = staged.join(p.exe);
    let bytes = std::fs::metadata(&exe).map_err(|e| e.to_string())?.len();
    let record = Record {
        release_id: release.id().to_owned(),
        version: release.version.clone(),
        executable: RecordExe {
            name: p.exe.to_owned(),
            bytes,
        },
    };
    std::fs::write(
        staged.join(RECORD),
        serde_json::to_vec(&record).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let dest = versions.join(release.id());
    if dest.exists() && !remove_dir_retrying(&dest) {
        return Err(
            "Could not finish the Antigravity installation. Check disk space and directory access."
                .into(),
        );
    }
    std::fs::rename(staged, &dest).map_err(|_| {
        "Could not finish the Antigravity installation. Check disk space and directory access."
            .to_owned()
    })?;
    activate(dir, release.id())
}

fn activate(dir: &Path, id: &str) -> Result<(), String> {
    let tmp = dir.join(format!("active.json.{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, json!({ "releaseId": id }).to_string())
        .and_then(|()| std::fs::rename(&tmp, dir.join("active.json")))
        .map_err(|_| {
            let _ = std::fs::remove_file(&tmp);
            "Could not finish the Antigravity installation. Check disk space and directory access."
                .to_owned()
        })?;
    // Other versions go; one still running stays until next time.
    if let Ok(entries) = std::fs::read_dir(dir.join("versions")) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if is_hex(&name, 64) && name != id {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(())
}

impl Ochre {
    fn ag(&self) -> std::sync::MutexGuard<'_, Runtime> {
        self.inner
            .antigravity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn antigravity_source(&self) -> Source {
        self.ag().source.clone().unwrap_or_else(source_from_env)
    }

    /// Reads Antigravity's manifest from somewhere else (development and tests); its
    /// downloads may be local files.
    pub fn use_antigravity_manifest(&self, url: &str) {
        self.ag().source = Some(Source::development(url));
    }

    fn installed_state(&self) -> InstallState {
        let home = &self.inner.config.home;
        let managed = managed(home);
        InstallState {
            supported: platform().is_some(),
            can_remove: platform().is_some_and(|p| managed_dir(home, &p).exists()),
            installed_version: managed.as_ref().ok().cloned().flatten().map(|m| m.version),
            ..Default::default()
        }
    }

    /// The managed runtime's installation.
    pub fn antigravity_install(&self) -> InstallState {
        let mut ag = self.ag();
        if ag.state.is_none() {
            ag.state = Some(self.installed_state());
        }
        ag.state.clone().unwrap_or_default()
    }

    fn set_install(&self, f: impl FnOnce(&mut InstallState)) {
        {
            let mut ag = self.ag();
            if ag.state.is_none() {
                ag.state = Some(self.installed_state());
            }
            if let Some(s) = ag.state.as_mut() {
                f(s);
            }
        }
        let _ = self.inner.updates.send(Update::Antigravity);
    }

    /// Reads Google's current release (`force`, or at most hourly) so setup can offer an update.
    pub async fn check_antigravity_release(&self, force: bool) -> Option<Release> {
        let due = force
            || self
                .ag()
                .checked_at
                .is_none_or(|t| t.elapsed() >= UPDATE_CHECK_INTERVAL);
        if !due {
            return None;
        }
        self.ag().checked_at = Some(Instant::now());
        let p = platform()?;
        let source = self.antigravity_source();
        let release = tokio::task::spawn_blocking(move || fetch_release(&source, &p))
            .await
            .ok()
            .flatten();
        if let Some(r) = &release {
            let version = r.version.clone();
            self.set_install(|s| s.version = Some(version));
        }
        release
    }

    /// Installs (or updates to) Google's current release; progress shows in
    /// [`Ochre::antigravity_install`].
    pub fn install_antigravity(&self) -> Result<(), OchreError> {
        if self.antigravity_install().installing() {
            return Ok(());
        }
        let Some(p) = platform() else {
            return Err(CommandError::Invalid(unsupported()).into());
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.ag().cancel = Some(cancel.clone());
        self.set_install(|s| {
            s.phase = InstallPhase::Downloading;
            s.downloaded_bytes = 0;
            s.total_bytes = None;
            s.message = Some("Downloading Google's official Antigravity runtime.".into());
        });
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            let outcome = ochre.run_install(&p, &cancel).await;
            ochre.ag().cancel = None;
            let home = ochre.inner.config.home.clone();
            ochre.set_install(|s| {
                let fresh = InstallState {
                    version: s.version.clone(),
                    ..Default::default()
                };
                *s = InstallState {
                    supported: true,
                    can_remove: managed_dir(&home, &p).exists(),
                    installed_version: managed(&home).ok().flatten().map(|m| m.version),
                    ..fresh
                };
                match outcome {
                    Ok(()) => s.phase = InstallPhase::Succeeded,
                    Err(m) if cancel.load(Ordering::Relaxed) || m == CANCELLED => {
                        s.phase = InstallPhase::Cancelled;
                        s.message = Some(CANCELLED.into());
                    }
                    Err(m) => {
                        s.phase = InstallPhase::Failed;
                        s.message = Some(m);
                    }
                }
            });
            ochre.provider_status(ProviderKind::Antigravity, true).await;
        });
        Ok(())
    }

    async fn run_install(&self, p: &Platform, cancel: &Arc<AtomicBool>) -> Result<(), String> {
        let home = self.inner.config.home.clone();
        let dir = managed_dir(&home, p);
        let versions = dir.join("versions");
        if is_link(&dir) || is_link(&versions) {
            return Err(
                "The managed Antigravity directory is a symbolic link. Remove it and reinstall."
                    .into(),
            );
        }
        std::fs::create_dir_all(&versions).map_err(|e| e.to_string())?;
        let release = self.check_antigravity_release(true).await;
        let installed = managed(&home).ok().flatten();
        let verify_installed = |m: Managed| async move {
            self.set_install(|s| {
                s.phase = InstallPhase::Verifying;
                s.message = Some("Checking the installed runtime.".into());
            });
            validate(&m.exe, &m.version).await
        };
        let Some(release) = release else {
            // Nothing to download; a runtime already here is checked again instead.
            return match installed {
                Some(m) => verify_installed(m).await,
                None => Err("Could not find a native Antigravity CLI release. Check the network connection and try again.".into()),
            };
        };
        // A newer runtime than Google's current one stays.
        if let Some(m) = installed.clone()
            && parse_version(&m.version) > parse_version(&release.version)
        {
            return verify_installed(m).await;
        }
        // This release is already unpacked: check it and point at it.
        let existing = versions.join(release.id());
        if let Ok(m) = installed_at(&existing, release.id(), p)
            && m.version == release.version
        {
            verify_installed(m).await?;
            return activate(&dir, release.id());
        }
        if let Some((_, free)) = crate::host_resources::volume_free_space(&versions) {
            free_space_check(free)?;
        }
        let staging = versions.join(format!(".install-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let result = async {
            let (source, r, plat, stage, flag) = (
                self.antigravity_source(),
                release.clone(),
                p.clone(),
                staging.clone(),
                cancel.clone(),
            );
            let ochre = self.clone();
            let exe = tokio::task::spawn_blocking(move || {
                let progress = |bytes: u64| {
                    ochre.set_install(|s| s.downloaded_bytes = bytes);
                };
                let extracting = || {
                    ochre.set_install(|s| {
                        s.phase = InstallPhase::Extracting;
                        s.message = Some("Extracting the verified runtime.".into());
                    });
                };
                download(&source, &r, &plat, &stage, &flag, &progress, &extracting)
            })
            .await
            .map_err(|e| e.to_string())??;
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.to_owned());
            }
            self.set_install(|s| {
                s.phase = InstallPhase::Verifying;
                s.message = Some("Checking the downloaded runtime.".into());
            });
            validate(&exe, &release.version).await?;
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.to_owned());
            }
            let (dir, staged, r, plat) = (
                dir.clone(),
                staging.join("runtime"),
                release.clone(),
                p.clone(),
            );
            tokio::task::spawn_blocking(move || publish(&dir, &staged, &r, &plat))
                .await
                .map_err(|e| e.to_string())?
        }
        .await;
        let _ = tokio::task::spawn_blocking(move || remove_dir_retrying(&staging)).await;
        result
    }

    pub fn cancel_antigravity_install(&self) {
        if let Some(c) = &self.ag().cancel {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// Antigravity threads with a live session.
    pub(crate) fn stop_antigravity_sessions(&self) {
        let users: Vec<ThreadId> = self.read(|s| {
            s.threads
                .values()
                .filter(|t| t.provider == ProviderKind::Antigravity)
                .map(|t| t.id.clone())
                .collect()
        });
        for thread_id in users {
            let tx = self
                .inner
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&thread_id);
            if let Some(tx) = tx {
                let _ = tx.send(SessionInput::Stop);
            }
        }
    }

    /// Removes the downloaded runtime; Google sign-in and thread history are kept.
    pub async fn remove_antigravity_runtime(&self) -> Result<(), OchreError> {
        let invalid = |m: &str| -> OchreError { CommandError::Invalid(m.into()).into() };
        let Some(p) = platform() else {
            return Ok(());
        };
        let auth = self.auth_state(&crate::acp_auth::Target::Builtin(ProviderKind::Antigravity));
        if self.antigravity_install().installing() || auth.active() {
            return Err(invalid(
                "Stop Antigravity sessions and sign-in flows before removing its managed runtime.",
            ));
        }
        let dir = managed_dir(&self.inner.config.home, &p);
        if let Some(custom) = self.settings().provider(ProviderKind::Antigravity).binary
            && expand_home(&custom.to_string_lossy()).starts_with(&dir)
        {
            return Err(invalid(
                "A provider instance has a custom path inside this managed runtime. Clear that path before removing it.",
            ));
        }
        self.stop_antigravity_sessions();
        let removed = tokio::task::spawn_blocking(move || remove_dir_retrying(&dir))
            .await
            .unwrap_or(false);
        if !removed {
            return Err(invalid(
                "Could not remove the Antigravity runtime. Stop Antigravity sessions and try again.",
            ));
        }
        self.set_install(|s| {
            s.phase = InstallPhase::Idle;
            s.installed_version = None;
            s.can_remove = false;
            s.message = None;
        });
        self.provider_status(ProviderKind::Antigravity, true).await;
        Ok(())
    }

    /// The Antigravity settings' profile, prepared for a launch.
    pub(crate) fn prepare_antigravity(&self) {
        let s = self.settings().antigravity;
        if let Err(e) = prepare_profile(
            &profile_dir(&self.inner.config.home),
            &s.auth_method,
            s.gcp_project.as_deref(),
            s.gcp_location.as_deref(),
        ) {
            tracing::warn!(error = %e, "antigravity: could not prepare the profile");
        }
    }

    /// A session opened: for an Antigravity thread that proves its sign-in (T3 counts any real
    /// session).
    pub(crate) fn note_session_opened(&self, thread_id: &ThreadId) {
        let antigravity = self.read(|s| s.threads.get(thread_id).map(|t| t.provider))
            == Some(ProviderKind::Antigravity);
        if antigravity {
            self.note_antigravity_signed_in();
        }
    }

    pub(crate) fn note_antigravity_signed_in(&self) {
        let target = crate::acp_auth::Target::Builtin(ProviderKind::Antigravity);
        if !self.auth_confirmed(&target) {
            self.set_confirmed(&target, true);
            self.set_auth(&target.key(), |_| {});
            let ochre = self.clone();
            self.inner.runtime.spawn(async move {
                ochre.provider_status(ProviderKind::Antigravity, true).await;
            });
        }
    }

    /// Antigravity refused a session for want of a sign-in.
    pub(crate) fn note_antigravity_signed_out(&self) {
        let target = crate::acp_auth::Target::Builtin(ProviderKind::Antigravity);
        self.forget_sign_in(&target, None);
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            ochre.provider_status(ProviderKind::Antigravity, true).await;
        });
    }

    pub(crate) fn antigravity_catalog_path(&self) -> PathBuf {
        profile_dir(&self.inner.config.home).join("ochre-models.json")
    }

    /// Forgets Antigravity's models; the next look reads them from a session again.
    pub fn forget_antigravity_catalog(&self) {
        let _ = std::fs::remove_file(self.antigravity_catalog_path());
        self.inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&format!("{:?}", ProviderKind::Antigravity));
        let _ = self.inner.updates.send(Update::Catalog);
    }

    /// The API key the Gemini API key and Agent Platform methods use.
    pub fn antigravity_api_key(&self) -> Option<String> {
        self.secrets()
            .get(API_KEY_SECRET)
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty())
    }

    pub fn set_antigravity_api_key(&self, key: Option<&str>) -> Result<(), OchreError> {
        let store = self.secrets();
        match key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => store.set(API_KEY_SECRET, k),
            None => store.remove(API_KEY_SECRET),
        }
        .map_err(|e| CommandError::Invalid(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn windows_x64() -> Platform {
        Platform {
            manifest: "windows_amd64".into(),
            folder: "windows-x64".into(),
            file: "cli_windows_x64.exe".into(),
            exe: "agy.exe",
            raw: true,
            dir: "win32-x64".into(),
        }
    }

    #[test]
    fn only_googles_download_for_this_platform_is_a_release() {
        let p = windows_x64();
        let good = Release {
            version: "1.5.21".into(),
            url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.21-6662629461196800/windows-x64/cli_windows_x64.exe".into(),
            sha512: "a".repeat(128),
        };
        assert!(valid_release(&good, &p, false));
        for url in [
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-66/windows-x64/cli_windows_x64.exe",
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.21-66/linux-x64/cli_windows_x64.exe",
            "https://example.com/antigravity-public/antigravity-cli/1.5.21-66/windows-x64/cli_windows_x64.exe",
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.21-x6/windows-x64/cli_windows_x64.exe",
            "file:///C:/agy.exe",
        ] {
            let r = Release {
                url: url.into(),
                ..good.clone()
            };
            assert!(!valid_release(&r, &p, false), "{url}");
        }
        let bad_hash = Release {
            sha512: "z".repeat(128),
            ..good.clone()
        };
        assert!(!valid_release(&bad_hash, &p, false));
        let local = Release {
            url: "file:///C:/agy.exe".into(),
            ..good
        };
        assert!(valid_release(&local, &p, true));
    }

    #[test]
    fn an_install_needs_room_for_the_download_the_runtime_and_a_margin() {
        let need = FREE_SPACE_REQUIRED;
        assert_eq!(need, (512 + 512 + 256) * 1024 * 1024);
        assert!(free_space_check(need).is_ok());
        assert_eq!(
            free_space_check(need - 1).unwrap_err(),
            "Antigravity needs at least 1280 MiB of free space to install."
        );
    }

    #[test]
    fn versions_and_the_minimum() {
        assert_eq!(parse_version("agy_acp_server_1.5.1"), Some((1, 5, 1)));
        assert_eq!(parse_version("v1.4.9-beta"), Some((1, 4, 9)));
        assert_eq!(parse_version("nightly"), None);
        assert!(version_gate("1.5.1", true, Path::new("agy")).is_none());
        assert!(version_gate("dev", true, Path::new("agy")).is_none());
        assert_eq!(
            version_gate("1.4.0", true, Path::new("agy")).unwrap(),
            "Antigravity 1.4.0 only serves allowlisted editors, not Ochre. Update it in Antigravity setup to 1.5.1 or newer, then retry."
        );
    }

    #[test]
    fn launch_env_strips_google_credentials_and_adds_the_profile() {
        let user: BTreeMap<String, String> = [
            ("gemini_api_key".to_owned(), "leak".to_owned()),
            ("KEEP".to_owned(), "1".to_owned()),
        ]
        .into();
        let env = launch_env(&user, Path::new("/p"), "gemini-api-key", Some(" k "));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("gemini_api_key"), None);
        assert_eq!(get("KEEP"), Some("1"));
        assert_eq!(get("GEMINI_API_KEY"), Some("k"));
        assert_eq!(get("GEMINI_HOME"), Some("/p"));
        assert_eq!(get("AGY_CLI_DISABLE_AUTO_UPDATE"), Some("true"));
        let personal = launch_env(&BTreeMap::new(), Path::new("/p"), "oauth-personal", None);
        assert!(personal.iter().any(|(k, _)| k == "SSH_CONNECTION"));
        assert!(!personal.iter().any(|(k, _)| k == "GEMINI_API_KEY"));
    }

    #[test]
    fn method_settings_that_cannot_launch() {
        assert!(config_issue("oauth-personal", None, None, None).is_none());
        assert!(config_issue("oauth-business", None, Some("p"), None).is_some());
        assert!(config_issue("gemini-api-key", Some(" "), None, None).is_some());
        assert!(config_issue("agent-platform", None, Some("p"), Some("us")).is_none());
    }

    #[test]
    fn profile_settings_name_the_method_only() {
        let dir = tempfile::tempdir().unwrap();
        prepare_profile(
            dir.path(),
            "oauth-business",
            Some("proj"),
            Some("us-central1"),
        )
        .unwrap();
        let text =
            std::fs::read_to_string(dir.path().join("antigravity-acp/settings.json")).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            json!({ "auth": { "type": "oauth-business" }, "gcp": { "project": "proj", "location": "us-central1" } })
        );
    }
}
