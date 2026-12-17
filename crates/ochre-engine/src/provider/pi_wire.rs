//! What Pi's adapter needs that is not its event loop: the launch-argument rules, the arguments and
//! environment of a session, the model catalog Pi reports, native session files (resume, rollback
//! and fork work on Pi's own JSON-line session files), the extension Ochre hands Pi, and one-shot
//! probes. T3's `packages/provider-pi` is the reference (`mcpInjection.ts`, `modelCapabilities.ts`,
//! `status.ts`, `usage.ts`).

use crate::models::{AcpCatalog, Choice, ModelOption};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

/// T3 supports Pi 0.84.3 and later.
pub const MIN_VERSION: (u64, u64, u64) = (0, 84, 3);
/// Pi runs on Node.js 22.19 or newer.
pub const MIN_NODE: (u64, u64) = (22, 19);
pub use ochre_wire::providers::PI_INSTALL_COMMAND as INSTALL_COMMAND;
pub const NOT_INSTALLED: &str = "Pi CLI (`pi`) is not installed or not on PATH. Install with `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`.";
pub const NO_MODELS: &str = "Pi has no usable models. Run `pi` in a terminal and use /login, or configure an API key in ~/.pi/agent.";

/// The model slug that leaves Pi on its own default.
pub const INHERIT_MODEL: &str = "default";
/// Selecting Standard sends no `service_tier`.
pub const STANDARD_TIER: &str = "default";
pub const SERVICE_TIER_COMMAND: &str = "ochre-service-tier";
/// Extension tools that ask for approval as file changes; Auto-accept edits lets them through.
pub const FILE_CHANGE_TOOLS: [&str; 2] = ["edit", "write"];

pub const MCP_URL_ENV: &str = "OCHRE_MCP_URL";
pub const MCP_TOKEN_ENV: &str = "OCHRE_MCP_BEARER_TOKEN";
pub const RUNTIME_MODE_ENV: &str = "OCHRE_PI_RUNTIME_MODE";
pub const EXTENSION_PATH_ENV: &str = "OCHRE_PI_EXTENSION_PATH";

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

// ---- launch arguments ----

/// Flags that change Pi's execution mode or session selection; Ochre manages them.
const RESERVED: [&str; 17] = [
    "--continue",
    "-c",
    "--export",
    "--fork",
    "--help",
    "-h",
    "--list-models",
    "--mode",
    "--no-session",
    "--print",
    "-p",
    "--resume",
    "-r",
    "--session",
    "--session-id",
    "--version",
    "-v",
];

const WITH_VALUES: [&str; 21] = [
    "--api-key",
    "--append-system-prompt",
    "--exclude-tools",
    "-xt",
    "--extension",
    "-e",
    "--model",
    "--models",
    "--name",
    "-n",
    "--prompt-template",
    "--provider",
    "--session-dir",
    "--skill",
    "--system-prompt",
    "--theme",
    "--thinking",
    "--tools",
    "-t",
    "--tui-mode",
    "--use-theme",
];

const WITHOUT_VALUES: [&str; 19] = [
    "--approve",
    "-a",
    "--no-approve",
    "-na",
    "--no-builtin-tools",
    "-nbt",
    "--no-context-files",
    "-nc",
    "--no-extensions",
    "-ne",
    "--no-prompt-templates",
    "-np",
    "--no-skills",
    "-ns",
    "--no-themes",
    "--no-tools",
    "-nt",
    "--offline",
    "--verbose",
];

/// T3's `resolvePiLaunchArgs`: the user's extra arguments, or why Pi cannot launch with them.
/// `--provider` needs `--model`; mode and session flags are Ochre's own.
pub fn resolve_launch_args(raw: &[String]) -> Result<Vec<String>, String> {
    // Pi treats equals-form tokens as extension flags; only its own options are split.
    let mut args: Vec<String> = Vec::new();
    for arg in raw.iter().flat_map(|a| a.split_whitespace()) {
        match arg.split_once('=') {
            Some((option, value)) if option.len() > 1 && WITH_VALUES.contains(&option) => {
                args.push(option.to_owned());
                args.push(value.to_owned());
            }
            _ => args.push(arg.to_owned()),
        }
    }
    let (mut provider, mut model) = (false, false);
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(reserved) = RESERVED
            .iter()
            .find(|r| arg == **r || (r.starts_with("--") && arg.starts_with(&format!("{}=", **r))))
        {
            return Err(format!(
                "Pi launch argument '{reserved}' is controlled by Ochre and cannot be overridden."
            ));
        }
        if arg == "--" {
            return Err("Pi launch arguments cannot include positional prompts.".into());
        }
        if WITH_VALUES.contains(&arg) {
            if args.get(i + 1).is_none() {
                return Err(format!("Pi launch argument '{arg}' requires a value."));
            }
            provider |= arg == "--provider";
            model |= arg == "--model";
            i += 2;
            continue;
        }
        if WITHOUT_VALUES.contains(&arg) || (arg.starts_with("--") && arg.contains('=')) {
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            // An extension's flag may take the next token when it is not a flag or an @file.
            if args
                .get(i + 1)
                .is_some_and(|n| !n.starts_with('-') && !n.starts_with('@'))
            {
                i += 1;
            }
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(format!(
                "Pi launch argument '{arg}' is not supported by Ochre."
            ));
        }
        return Err(format!(
            "Pi launch arguments cannot include positional prompt '{arg}'."
        ));
    }
    if provider && !model {
        return Err("Pi launch argument '--provider' requires '--model'.".into());
    }
    Ok(args)
}

/// The value of an option in resolved launch arguments.
fn option_value<'a>(args: &'a [String], option: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == option)?;
    args.get(at + 1).map(String::as_str)
}

fn without_options(args: &[String], drop: &[&str], flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if drop.contains(&arg) {
            i += 2;
            continue;
        }
        if flags.contains(&arg) || drop.iter().any(|d| arg.starts_with(&format!("{d}="))) {
            i += 1;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_owned();
    norm(a) == norm(b)
}

/// What a Pi process is started for.
#[derive(Default)]
pub struct Launch<'a> {
    /// Resolved launch arguments.
    pub args: &'a [String],
    pub session: Option<&'a Path>,
    pub extension: Option<&'a Path>,
    /// A probe: no session file, offline (Pi's startup catalog refresh renews OAuth tokens, and a
    /// stop mid-request would lose the rotated one), and the user's own extensions unless asked.
    pub probe: bool,
    /// No session file, but online (a one-shot that asks a model).
    pub ephemeral: bool,
    pub disable_extensions: bool,
    pub disable_tools: bool,
    /// A prompt-suggestion copy: fork this snapshot into `session_dir`, with the guard extension.
    pub fork: Option<&'a Path>,
    pub session_dir: Option<&'a Path>,
    pub guard: Option<&'a Path>,
}

/// T3's `buildPiRpcLaunch`: the arguments of `pi --mode rpc` for a session.
pub fn launch_args(l: &Launch) -> Vec<String> {
    let mut user: Vec<String> = l.args.to_vec();
    if l.session_dir.is_some() {
        user = without_options(&user, &["--session-dir"], &[]);
    }
    if l.disable_extensions {
        user = without_options(&user, &["--extension", "-e"], &[]);
    }
    if l.disable_tools {
        user = without_options(
            &user,
            &["--tools", "-t", "--exclude-tools", "-xt"],
            &["--no-tools", "-nt", "--no-builtin-tools", "-nbt"],
        );
    }
    let mut args: Vec<String> = vec!["--mode".into(), "rpc".into()];
    if l.probe || l.ephemeral {
        args.push("--no-session".into());
    } else if let Some(session) = l.session {
        args.push("--session".into());
        args.push(session.display().to_string());
    }
    if let (Some(dir), Some(snapshot)) = (l.session_dir, l.fork) {
        args.extend([
            "--session-dir".into(),
            dir.display().to_string(),
            "--fork".into(),
            snapshot.display().to_string(),
        ]);
    }
    args.extend(user);
    if l.probe && !args.iter().any(|a| a == "--offline") {
        args.push("--offline".into());
    }
    // Restrictions follow the user's flags so they cannot re-enable unattended tools.
    if l.disable_extensions {
        args.push("--no-extensions".into());
    }
    if l.disable_tools {
        args.push("--no-tools".into());
    }
    if let Some(ext) = l.extension.filter(|_| !l.disable_extensions) {
        let shown = ext.display().to_string();
        let mut explicit = false;
        let mut i = 0;
        while i < args.len() {
            if (args[i] == "--extension" || args[i] == "-e")
                && args.get(i + 1).is_some_and(|c| same_path(c, &shown))
            {
                explicit = true;
            }
            i += 1;
        }
        if !explicit {
            args.push("--extension".into());
            args.push(shown);
        }
    }
    if let Some(guard) = l.guard {
        args.extend(["--extension".into(), guard.display().to_string()]);
    }
    args
}

/// The `--session-dir` the launch arguments set, if any.
pub fn launch_session_dir(args: &[String]) -> Option<String> {
    option_value(args, "--session-dir").map(str::to_owned)
}

/// The session environment: the instance's own, minus inherited Ochre credentials, plus the
/// extension's path, the permission mode and (when Ochre's server runs) its URL and bearer token.
pub fn launch_env(
    base: &[(String, String)],
    extension: Option<&Path>,
    mode: ochre_core::PermissionMode,
    mcp: Option<(&str, &str)>,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = base
        .iter()
        .filter(|(k, _)| {
            ![
                MCP_URL_ENV,
                MCP_TOKEN_ENV,
                RUNTIME_MODE_ENV,
                EXTENSION_PATH_ENV,
            ]
            .contains(&k.as_str())
        })
        .cloned()
        .collect();
    if let Some(ext) = extension {
        env.push((EXTENSION_PATH_ENV.into(), ext.display().to_string()));
        // Auto behaves as Supervised; Plan is not offered.
        let mode = match mode {
            ochre_core::PermissionMode::AcceptEdits => "auto-accept-edits",
            ochre_core::PermissionMode::FullAccess => "full-access",
            _ => "approval-required",
        };
        env.push((RUNTIME_MODE_ENV.into(), mode.into()));
        if let Some((url, authorization)) = mcp {
            env.push((MCP_URL_ENV.into(), url.to_owned()));
            let token = authorization
                .strip_prefix("Bearer ")
                .unwrap_or(authorization);
            env.push((MCP_TOKEN_ENV.into(), token.to_owned()));
        }
    }
    env
}

// ---- the extension ----

const EXTENSION_SOURCE: &str = include_str!("../../resources/pi-ochre-extension.ts");
pub const EXTENSION_FILE: &str = "pi-ochre-extension.ts";

/// Writes the extension (with Ochre's agent instructions) under `dir`, replacing it only when it
/// differs; the file is staged and renamed so concurrent launches never read a partial one.
pub fn materialize_extension(dir: &Path, instructions: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let text = EXTENSION_SOURCE.replace(
        "__OCHRE_INSTRUCTIONS__",
        &serde_json::to_string(instructions.trim()).unwrap_or_else(|_| "\"\"".into()),
    );
    let dest = dir.join(EXTENSION_FILE);
    if std::fs::read_to_string(&dest).is_ok_and(|existing| existing == text) {
        return Ok(dest);
    }
    let staging = dir.join(format!("{EXTENSION_FILE}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&staging, text)?;
    let mut last = Ok(());
    for _ in 0..4 {
        last = std::fs::rename(&staging, &dest);
        if last.is_ok() {
            break;
        }
    }
    if last.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    last?;
    Ok(dest)
}

// ---- models ----

/// `provider/id` of a model Pi reports.
pub fn slug_of(model: &Value) -> Option<String> {
    let provider = model["provider"]
        .as_str()
        .filter(|s| !s.trim().is_empty())?;
    let id = model["id"].as_str().filter(|s| !s.trim().is_empty())?;
    Some(format!("{provider}/{id}"))
}

/// T3's `resolvePiModelSlug`: provider names and model ids may both hold `/`, so a slug splits
/// reliably only through the pairs Pi reported.
pub fn resolve_slug(slug: &str, reported: &[Value]) -> Option<(String, String)> {
    for model in reported {
        if slug_of(model).as_deref() == Some(slug) {
            return Some((
                model["provider"].as_str()?.to_owned(),
                model["id"].as_str()?.to_owned(),
            ));
        }
    }
    let at = slug.find('/').filter(|&i| i > 0 && i + 1 < slug.len())?;
    Some((slug[..at].to_owned(), slug[at + 1..].to_owned()))
}

fn thinking_label(level: &str) -> &str {
    match level {
        "off" => "Off",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        other => other,
    }
}

/// The thinking levels a model supports: `xhigh` and `max` only when its `thinkingLevelMap` opts
/// in, and any level the map nulls is out.
fn supported_levels(model: &Value) -> Vec<&'static str> {
    if model["reasoning"] != true {
        return Vec::new();
    }
    let map = model["thinkingLevelMap"].as_object();
    THINKING_LEVELS
        .iter()
        .copied()
        .filter(|level| {
            let mapped = map.and_then(|m| m.get(*level));
            if mapped.is_some_and(Value::is_null) {
                return false;
            }
            !matches!(*level, "xhigh" | "max") || mapped.is_some()
        })
        .collect()
}

/// T3's `clampPiThinkingLevel`: Pi's current level, or the nearest the model supports (higher
/// first).
fn clamp_level(level: &str, available: &[&'static str]) -> Option<&'static str> {
    let at = THINKING_LEVELS.iter().position(|l| *l == level)?;
    if let Some(exact) = available.iter().find(|l| **l == level) {
        return Some(exact);
    }
    for higher in &THINKING_LEVELS[at + 1..] {
        if let Some(found) = available.iter().find(|l| *l == higher) {
            return Some(found);
        }
    }
    for lower in THINKING_LEVELS[..at].iter().rev() {
        if let Some(found) = available.iter().find(|l| *l == lower) {
            return Some(found);
        }
    }
    available.first().copied()
}

/// T3's `piModelCapabilities`: the Thinking select, and the service tiers a provider extension
/// advertises on the model (`Standard` first).
pub fn model_options(model: &Value, default_thinking: Option<&str>) -> Vec<ModelOption> {
    let mut options = Vec::new();
    let levels = supported_levels(model);
    if !levels.is_empty() {
        let default = default_thinking.and_then(|d| clamp_level(d, &levels));
        options.push(ModelOption {
            id: "thinking".into(),
            label: "Thinking".into(),
            kind: "select".into(),
            choices: levels
                .iter()
                .map(|l| Choice {
                    id: (*l).into(),
                    label: thinking_label(l).into(),
                    is_default: Some(*l) == default,
                })
                .collect(),
            role: Some("reasoning".into()),
        });
    }
    let mut seen = vec![STANDARD_TIER.to_owned()];
    let mut tiers = Vec::new();
    for tier in model["serviceTiers"].as_array().into_iter().flatten() {
        let Some(id) = tier["id"].as_str().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if seen.iter().any(|s| s == id) {
            continue;
        }
        seen.push(id.to_owned());
        let label = tier["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id);
        tiers.push(Choice {
            id: id.into(),
            label: label.into(),
            is_default: false,
        });
    }
    if !tiers.is_empty() {
        let mut choices = vec![Choice {
            id: STANDARD_TIER.into(),
            label: "Standard".into(),
            is_default: true,
        }];
        choices.extend(tiers);
        options.push(ModelOption {
            id: "serviceTier".into(),
            label: "Service Tier".into(),
            kind: "select".into(),
            choices,
            role: None,
        });
    }
    options
}

/// T3's `parseDiscoveredModels`: the catalog from `get_available_models` and `get_state`.
pub fn catalog(models: &Value, state: &Value) -> Option<AcpCatalog> {
    let list = models["models"].as_array()?;
    let active = &state["model"];
    let active_slug = slug_of(active);
    let mut out = AcpCatalog::default();
    for model in list {
        let Some(slug) = slug_of(model) else { continue };
        if out.models.iter().any(|(s, _)| *s == slug) {
            continue;
        }
        let name = model["name"].as_str().unwrap_or(&slug).to_owned();
        let default_level = (active_slug.as_deref() == Some(slug.as_str()))
            .then(|| state["thinkingLevel"].as_str())
            .flatten();
        out.per_model
            .insert(slug.clone(), model_options(model, default_level));
        out.models.push((slug, name));
    }
    out.current_model = active_slug.filter(|s| out.models.iter().any(|(m, _)| m == s));
    Some(out)
}

pub fn context_window(model: &Value) -> Option<u64> {
    model["contextWindow"].as_u64().filter(|w| *w > 0)
}

// ---- versions ----

/// `0.84.3` out of `pi --version`'s first line (which may carry a name or a `v`).
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let token = text.split_whitespace().find(|t| {
        t.trim_start_matches('v')
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })?;
    let mut parts = token
        .trim_start_matches('v')
        .split(|c: char| !c.is_ascii_digit())
        .map(|p| p.parse::<u64>().ok());
    Some((
        parts.next()??,
        parts.next()??,
        parts.next().flatten().unwrap_or(0),
    ))
}

/// Why Pi cannot run, from its version, Node.js's and the launch arguments; `None` when it can.
pub fn problem(
    version: Option<(u64, u64, u64)>,
    node: Option<(u64, u64)>,
    args: &[String],
) -> Option<String> {
    if let Some(v) = version
        && v < MIN_VERSION
    {
        return Some(format!(
            "Pi {}.{}.{} is older than {}.{}.{}. Update Pi with `pi update`, then refresh its status.",
            v.0, v.1, v.2, MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2
        ));
    }
    if version.is_none() {
        return Some(
            "Ochre could not determine the Pi version. Update Pi, then refresh its status.".into(),
        );
    }
    if let Some(n) = node
        && n < MIN_NODE
    {
        return Some(format!(
            "Pi needs Node.js {}.{} or newer; found {}.{}. Update Node.js, then refresh its status.",
            MIN_NODE.0, MIN_NODE.1, n.0, n.1
        ));
    }
    resolve_launch_args(args).err()
}

/// Node.js's version from `node --version`.
pub async fn node_version(env: &[(String, String)]) -> Option<(u64, u64)> {
    let mut cmd = tokio::process::Command::new("node");
    cmd.arg("--version")
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .ok()?
        .ok()?;
    let v = parse_version(&String::from_utf8_lossy(&out.stdout))?;
    Some((v.0, v.1))
}

// ---- native sessions ----

/// Where Pi keeps session files for an environment (T3's `resolvePiSessionsDir`).
pub fn sessions_dir(env: &[(String, String)], launch_dir: Option<&str>) -> PathBuf {
    let get = |k: &str| {
        env.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.trim().to_owned())
            .or_else(|| std::env::var(k).ok().map(|v| v.trim().to_owned()))
            .filter(|v| !v.is_empty())
    };
    let home = || {
        get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .unwrap_or_default()
    };
    let expand = |p: String| match p.strip_prefix('~') {
        Some(rest) => home().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(p),
    };
    if let Some(dir) = launch_dir {
        return expand(dir.to_owned());
    }
    if let Some(dir) = get("PI_CODING_AGENT_SESSION_DIR") {
        return expand(dir);
    }
    match get("PI_CODING_AGENT_DIR") {
        Some(dir) => expand(dir).join("sessions"),
        None => home().join(".pi").join("agent").join("sessions"),
    }
}

/// A new session file holding the conversation of `source` up to the entry `leaf` (its last when
/// `None`): the path from the root to `leaf`, under a fresh header that names `source` as its
/// parent. Pi's fork does the same; the file goes beside the source so Pi finds it for the cwd.
pub fn branch_session(source: &Path, leaf: Option<&str>, cwd: &Path) -> std::io::Result<PathBuf> {
    let text = std::fs::read_to_string(source)?;
    let mut header = None;
    let mut entries: Vec<(String, Option<String>, &str)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] == "session" && header.is_none() {
            header = Some(v);
            continue;
        }
        if let Some(id) = v["id"].as_str() {
            entries.push((
                id.to_owned(),
                v["parentId"].as_str().map(str::to_owned),
                line,
            ));
        }
    }
    let invalid = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_owned());
    let mut header = header.ok_or_else(|| invalid("The Pi session file has no header."))?;
    let leaf_id = match leaf {
        Some(l) => l.to_owned(),
        None => entries
            .last()
            .map(|e| e.0.clone())
            .ok_or_else(|| invalid("The Pi session has no entries."))?,
    };
    let mut path_lines = Vec::new();
    let mut at = Some(leaf_id.clone());
    while let Some(id) = at {
        let (_, parent, line) = entries
            .iter()
            .find(|e| e.0 == id)
            .ok_or_else(|| invalid("The Pi session no longer has that entry."))?;
        path_lines.push(*line);
        at = parent.clone();
    }
    path_lines.reverse();
    let now = chrono::Utc::now();
    let id = uuid::Uuid::new_v4().to_string();
    header["id"] = json!(id);
    header["timestamp"] = json!(now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    header["cwd"] = json!(cwd.display().to_string());
    header["parentSession"] = json!(source.display().to_string());
    let name = format!(
        "{}_{id}.jsonl",
        now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .replace([':', '.'], "-")
    );
    let dest = source.parent().unwrap_or(Path::new(".")).join(name);
    let mut body = header.to_string();
    for line in path_lines {
        body.push('\n');
        body.push_str(line);
    }
    body.push('\n');
    std::fs::write(&dest, body)?;
    Ok(dest)
}

/// The last entry id of a session file, when RPC cannot say.
pub fn last_entry(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] != "session")
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .next_back()
}

// ---- one-shot probes ----

/// A `pi --mode rpc` started for a question or two: asked in turn and killed when dropped.
pub struct OneShot {
    _child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    next_id: u64,
}

impl OneShot {
    pub async fn start(
        binary: &Path,
        extra: &[String],
        env: &[(String, String)],
        cwd: &Path,
    ) -> Option<OneShot> {
        Self::start_with(
            binary,
            extra,
            env,
            cwd,
            Launch {
                probe: true,
                ..Default::default()
            },
        )
        .await
    }

    /// A one-shot with the given launch rules (`args` is filled in from `extra`).
    pub async fn start_with(
        binary: &Path,
        extra: &[String],
        env: &[(String, String)],
        cwd: &Path,
        launch: Launch<'_>,
    ) -> Option<OneShot> {
        let args = resolve_launch_args(extra).ok()?;
        let mut cmd = tokio::process::Command::new(binary);
        cmd.args(launch_args(&Launch {
            args: &args,
            ..launch
        }))
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd.spawn().ok()?;
        let stdin = child.stdin.take()?;
        let lines = tokio::io::BufReader::new(child.stdout.take()?).lines();
        Some(OneShot {
            _child: child,
            stdin,
            lines,
            next_id: 0,
        })
    }

    /// A line to Pi that expects no response (an extension dialog's answer).
    pub async fn send(&mut self, value: &Value) -> Result<(), String> {
        self.stdin
            .write_all(format!("{value}\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        self.stdin.flush().await.map_err(|e| e.to_string())
    }

    /// The next event Pi sends (anything that is not a response).
    pub async fn next_event(&mut self) -> Result<Value, String> {
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| e.to_string())?
                .ok_or("Pi exited.")?;
            if let Ok(v) = serde_json::from_str::<Value>(line.trim_end_matches('\r'))
                && v["type"] != "response"
            {
                return Ok(v);
            }
        }
    }

    /// The data of a command's response, or the error's text.
    pub async fn request(&mut self, mut command: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = format!("ochre-{}", self.next_id);
        command["id"] = json!(id);
        self.stdin
            .write_all(format!("{command}\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        self.stdin.flush().await.map_err(|e| e.to_string())?;
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| e.to_string())?
                .ok_or("Pi exited.")?;
            let Ok(v) = serde_json::from_str::<Value>(line.trim_end_matches('\r')) else {
                continue;
            };
            if v["type"] == "response" && v["id"] == json!(id) {
                return if v["success"] == true {
                    Ok(v["data"].clone())
                } else {
                    Err(v["error"].as_str().unwrap_or("request failed").to_owned())
                };
            }
        }
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// T3's `T3_PI_CACHE_SESSION_ID_ENV`.
pub const CACHE_SESSION_ID_ENV: &str = "OCHRE_PI_CACHE_SESSION_ID";

/// T3's `PI_PROMPT_SUGGESTION_TIMEOUT`.
const SUGGESTION_TIMEOUT: Duration = Duration::from_secs(120);

/// Loaded into a prompt-suggestion copy of a session (T3's `PI_T3_SUGGESTION_GUARD_EXTENSION_SOURCE`):
/// nothing the prediction asks for may run, and requests carry the live session's id, which
/// providers like OpenAI key their cache on.
const SUGGESTION_GUARD_SOURCE: &str = r#"const LIVE_SESSION_ID = process.env["OCHRE_PI_CACHE_SESSION_ID"];

export default function ochreSuggestionGuard(pi) {
  pi.on("tool_call", () => ({
    block: true,
    reason: "Tools are unavailable while predicting the next prompt.",
  }));
  if (!LIVE_SESSION_ID) return;
  const own = (ctx) => ctx.sessionManager.getSessionId();
  pi.on("before_provider_request", (event, ctx) =>
    event.payload?.prompt_cache_key === own(ctx)
      ? { ...event.payload, prompt_cache_key: LIVE_SESSION_ID }
      : undefined,
  );
  pi.on("before_provider_headers", (event, ctx) => {
    for (const [name, value] of Object.entries(event.headers)) {
      if (value === own(ctx)) event.headers[name] = LIVE_SESSION_ID;
    }
  });
}
"#;

/// T3's `PROMPT_SUGGESTION_INSTRUCTION`, sent to a copy of the session.
pub const PROMPT_SUGGESTION_INSTRUCTION: &str = "Predict the human user's next message in their own words, under 20 words. Never mimic automatic notifications. If there's no clear follow-up, reply with nothing. Output only the message. Do not use tools.";

/// A folder under the system's temp folder, removed on drop.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new() -> Option<Self> {
        let dir =
            std::env::temp_dir().join(format!("ochre-pi-suggestion-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok()?;
        Some(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a prediction copy of a session needs from the live one.
pub struct SuggestionRequest<'a> {
    pub binary: &'a Path,
    pub extra: &'a [String],
    pub env: &'a [(String, String)],
    pub cwd: &'a Path,
    /// The live session's file; the copy forks a snapshot of it.
    pub session_file: &'a Path,
    /// Ochre's own extension, so the copy loads what the live Pi does.
    pub extension: Option<&'a Path>,
    /// The live Pi's model (`provider/id`) and thinking level.
    pub model: Option<&'a str>,
    pub thinking: Option<&'a str>,
}

/// T3's `samplePromptSuggestion`: Pi has no native prediction, so a copy of the session answers
/// one prompt. The copy loads what the live Pi does, so its request can reuse the turn's prompt
/// cache, and a guard extension blocks every tool call before it runs. `None` when there is
/// nothing to offer.
pub async fn sample_suggestion(r: SuggestionRequest<'_>) -> Option<String> {
    // Complete lines only: Pi repairs a torn last line by appending to the file it reads.
    let bytes = std::fs::read(r.session_file).ok()?;
    let end = bytes.iter().rposition(|b| *b == b'\n')?;
    let live_id = std::str::from_utf8(&bytes[..=end])
        .ok()
        .and_then(|t| t.lines().next())
        .and_then(|l| serde_json::from_str::<Value>(l).ok())
        .and_then(|h| (h["type"] == "session").then(|| h["id"].as_str().map(str::to_owned))?);
    let dir = ScratchDir::new()?;
    let snapshot = dir.path().join("snapshot.jsonl");
    std::fs::write(&snapshot, &bytes[..=end]).ok()?;
    let guard = dir.path().join("suggestion-guard.ts");
    std::fs::write(&guard, SUGGESTION_GUARD_SOURCE).ok()?;
    let mut env = r.env.to_vec();
    if let Some(id) = live_id {
        env.push((CACHE_SESSION_ID_ENV.into(), id));
    }
    let work = async {
        let mut shot = OneShot::start_with(
            r.binary,
            r.extra,
            &env,
            r.cwd,
            Launch {
                extension: r.extension,
                fork: Some(&snapshot),
                session_dir: Some(dir.path()),
                guard: Some(&guard),
                ..Default::default()
            },
        )
        .await?;
        if let Some(model) = r.model {
            let inventory = shot
                .request(json!({ "type": "get_available_models" }))
                .await
                .unwrap_or(Value::Null);
            let reported = inventory["models"].as_array().cloned().unwrap_or_default();
            let (provider, id) = resolve_slug(model, &reported)?;
            shot.request(json!({ "type": "set_model", "provider": provider, "modelId": id }))
                .await
                .ok()?;
        }
        if let Some(level) = r.thinking {
            let _ = shot
                .request(json!({ "type": "set_thinking_level", "level": level }))
                .await;
        }
        shot.request(json!({ "type": "prompt", "message": PROMPT_SUGGESTION_INSTRUCTION }))
            .await
            .ok()?;
        let mut reply: Option<String> = None;
        let mut streamed: std::collections::BTreeMap<u64, String> = Default::default();
        loop {
            let event = shot.next_event().await.ok()?;
            match event["type"].as_str() {
                Some("extension_ui_request")
                    if matches!(
                        event["method"].as_str(),
                        Some("select" | "confirm" | "input" | "editor")
                    ) =>
                {
                    // A dialog would wait for a user who never sees it.
                    shot.send(
                        &json!({ "type": "extension_ui_response", "id": event["id"], "cancelled": true }),
                    )
                    .await
                    .ok()?;
                }
                Some("message_start") if event["message"]["role"] == "assistant" => {
                    streamed.clear();
                    reply = None;
                }
                Some("message_update") => {
                    let update = &event["assistantMessageEvent"];
                    let index = update["contentIndex"].as_u64().unwrap_or(0);
                    match update["type"].as_str() {
                        Some("text_start") => {
                            streamed.insert(index, String::new());
                        }
                        Some("text_delta") => streamed
                            .entry(index)
                            .or_default()
                            .push_str(update["delta"].as_str().unwrap_or_default()),
                        Some("text_end") => {
                            streamed.insert(
                                index,
                                update["content"].as_str().unwrap_or_default().to_owned(),
                            );
                        }
                        _ => {}
                    }
                }
                Some("message_end") if event["message"]["role"] == "assistant" => {
                    // Extensions can edit the final message after Pi streams the model's reply.
                    reply = (event["message"]["stopReason"] == "stop").then(|| {
                        if streamed.is_empty() {
                            event["message"]["content"]
                                .as_array()
                                .map(|parts| {
                                    parts
                                        .iter()
                                        .filter_map(|p| p["text"].as_str())
                                        .collect::<String>()
                                })
                                .unwrap_or_default()
                        } else {
                            streamed.values().cloned().collect()
                        }
                    });
                    streamed.clear();
                }
                Some("agent_settled") => break,
                _ => {}
            }
        }
        reply
    };
    let text = tokio::time::timeout(SUGGESTION_TIMEOUT, work)
        .await
        .ok()??;
    // Stripping ANSI alone would leave any decorated extension text in the suggestion.
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return None;
    }
    crate::prompt_suggestion::offerable(&text)
}

/// T3's `PiTextGeneration`: one prompt in an ephemeral Pi with no extensions and no tools, whose
/// last assistant text is returned. `model` is `provider/id` or `default`.
pub async fn generate_text(
    binary: &Path,
    extra: &[String],
    env: &[(String, String)],
    cwd: &Path,
    prompt: &str,
    model: &str,
    timeout: Duration,
) -> Result<String, String> {
    let work = async {
        let mut shot = OneShot::start_with(
            binary,
            extra,
            env,
            cwd,
            Launch {
                ephemeral: true,
                disable_extensions: true,
                disable_tools: true,
                ..Default::default()
            },
        )
        .await
        .ok_or("Could not start Pi.")?;
        if model != INHERIT_MODEL && !model.is_empty() {
            let inventory = shot
                .request(json!({ "type": "get_available_models" }))
                .await
                .unwrap_or(Value::Null);
            let reported = inventory["models"].as_array().cloned().unwrap_or_default();
            let (provider, id) = resolve_slug(model, &reported)
                .ok_or_else(|| format!("Pi model '{model}' must use provider/model format."))?;
            shot.request(json!({ "type": "set_model", "provider": provider, "modelId": id }))
                .await
                .map_err(|e| {
                    format!(
                        "Pi rejected model '{model}': {e}. A model from a Pi extension or package cannot be used here, because text generation runs Pi with --no-extensions."
                    )
                })?;
        }
        shot.request(json!({ "type": "prompt", "message": prompt }))
            .await?;
        // A provider failure arrives on the assistant's message end; the latest one counts.
        let mut failure: Option<String> = None;
        loop {
            let event = shot.next_event().await?;
            if event["type"] == "agent_settled" {
                break;
            }
            if event["type"] == "message_end" && event["message"]["role"] == "assistant" {
                failure = (event["message"]["stopReason"] == "error").then(|| {
                    // The raw text can echo credentials: only a leading HTTP status is kept.
                    let status = event["message"]["errorMessage"]
                        .as_str()
                        .and_then(|m| m.get(..3))
                        .filter(|s| {
                            s.starts_with(['4', '5']) && s.chars().all(|c| c.is_ascii_digit())
                        });
                    match status {
                        Some(code) => format!(
                            "Pi could not generate text: the model provider returned HTTP {code}."
                        ),
                        None => "Pi could not generate text: the model provider reported an error."
                            .to_owned(),
                    }
                });
            }
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
        let data = shot
            .request(json!({ "type": "get_last_assistant_text" }))
            .await?;
        let text = data["text"].as_str().unwrap_or_default().trim().to_owned();
        if text.is_empty() {
            return Err("Pi returned empty output.".into());
        }
        Ok(text)
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(r) => r,
        Err(_) => Err("Pi request timed out.".into()),
    }
}

/// What Pi reports without a turn: its models and their options, the active one, and the slash
/// commands and skills it knows (`None` when it cannot start or answer).
pub struct Inventory {
    pub catalog: AcpCatalog,
    pub commands: Vec<String>,
    pub skills: Vec<String>,
}

pub async fn probe(
    binary: &Path,
    extra: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> Option<Inventory> {
    let work = async {
        let mut shot = OneShot::start(binary, extra, env, cwd).await?;
        let state = shot.request(json!({ "type": "get_state" })).await.ok()?;
        let models = shot
            .request(json!({ "type": "get_available_models" }))
            .await
            .ok()?;
        let commands = shot
            .request(json!({ "type": "get_commands" }))
            .await
            .unwrap_or(Value::Null);
        let catalog = catalog(&models, &state)?;
        let (commands, skills) = parse_commands(&commands);
        Some(Inventory {
            catalog,
            commands,
            skills,
        })
    };
    tokio::time::timeout(PROBE_TIMEOUT, work)
        .await
        .ok()
        .flatten()
}

/// T3's `parsePiDiscoveredCommands`: slash commands and skills (`skill:` stripped), and `/compact`
/// first, which Pi's RPC omits.
pub fn parse_commands(data: &Value) -> (Vec<String>, Vec<String>) {
    let mut commands = vec!["compact".to_owned()];
    let mut skills = Vec::new();
    for command in data["commands"].as_array().into_iter().flatten() {
        let Some(name) = command["name"].as_str().filter(|n| !n.is_empty()) else {
            continue;
        };
        if command["source"] == "skill" {
            let skill = name.strip_prefix("skill:").unwrap_or(name);
            if !skill.is_empty() {
                skills.push(skill.to_owned());
            }
        } else if name != "compact" {
            commands.push(name.to_owned());
        }
    }
    (commands, skills)
}

/// T3's sign-in check for Pi: it holds credentials when it lists a model. The message names what
/// to do; `None` when it lists models or cannot be asked.
pub async fn sign_in_check(
    binary: &Path,
    extra: &[String],
    env: &[(String, String)],
) -> Option<String> {
    let cwd = std::env::temp_dir();
    let found = probe(binary, extra, env, &cwd).await?;
    found
        .catalog
        .models
        .is_empty()
        .then(|| NO_MODELS.to_owned())
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn s(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn provider_needs_a_model() {
        let err = resolve_launch_args(&s(&["--provider", "openai"])).unwrap_err();
        assert_eq!(err, "Pi launch argument '--provider' requires '--model'.");
        assert!(resolve_launch_args(&s(&["--provider", "openai", "--model", "gpt"])).is_ok());
        assert!(resolve_launch_args(&s(&["--provider=openai --model=gpt"])).is_ok());
    }

    #[test]
    fn mode_and_session_flags_are_rejected() {
        for flag in [
            "--mode",
            "--session",
            "--fork",
            "-c",
            "--print",
            "--session-id",
        ] {
            let err = resolve_launch_args(&s(&[flag, "x"])).unwrap_err();
            assert!(err.contains("controlled by Ochre"), "{flag}: {err}");
        }
        assert!(
            resolve_launch_args(&s(&["--session=abc"]))
                .unwrap_err()
                .contains("'--session'")
        );
        assert!(
            resolve_launch_args(&s(&["hello"]))
                .unwrap_err()
                .contains("positional prompt")
        );
        assert!(
            resolve_launch_args(&s(&["--model"]))
                .unwrap_err()
                .contains("requires a value")
        );
        assert!(
            resolve_launch_args(&s(&["-z"]))
                .unwrap_err()
                .contains("not supported")
        );
        // An extension's own flags pass.
        assert!(resolve_launch_args(&s(&["--my-flag", "value", "--no-approve"])).is_ok());
    }

    #[test]
    fn session_arguments_follow_the_rules() {
        let session = PathBuf::from("/s/a.jsonl");
        let ext = PathBuf::from("/x/ext.ts");
        let args = launch_args(&Launch {
            args: &s(&["--no-skills"]),
            session: Some(&session),
            extension: Some(&ext),
            ..Default::default()
        });
        assert_eq!(
            args,
            s(&[
                "--mode",
                "rpc",
                "--session",
                "/s/a.jsonl",
                "--no-skills",
                "--extension",
                "/x/ext.ts"
            ])
        );
        // A probe takes no session, goes offline, and may skip extensions and tools.
        let probe = launch_args(&Launch {
            args: &s(&["-e", "mine.ts", "--tools", "read", "--model", "m"]),
            extension: Some(&ext),
            probe: true,
            disable_extensions: true,
            disable_tools: true,
            ..Default::default()
        });
        assert_eq!(
            probe,
            s(&[
                "--mode",
                "rpc",
                "--no-session",
                "--model",
                "m",
                "--offline",
                "--no-extensions",
                "--no-tools"
            ])
        );
        // The extension is not added twice.
        let twice = launch_args(&Launch {
            args: &s(&["--extension", "/x/ext.ts"]),
            extension: Some(&ext),
            ..Default::default()
        });
        assert_eq!(twice.iter().filter(|a| *a == "--extension").count(), 1);
    }

    #[test]
    fn environment_carries_the_mode_and_credentials() {
        let base = vec![
            ("KEEP".to_owned(), "1".to_owned()),
            (MCP_TOKEN_ENV.to_owned(), "stale".to_owned()),
        ];
        let ext = PathBuf::from("/x/ext.ts");
        let env = launch_env(
            &base,
            Some(&ext),
            ochre_core::PermissionMode::AcceptEdits,
            Some(("http://127.0.0.1:1/mcp", "Bearer tok")),
        );
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("KEEP"), Some("1"));
        assert_eq!(get(RUNTIME_MODE_ENV), Some("auto-accept-edits"));
        assert_eq!(get(MCP_TOKEN_ENV), Some("tok"));
        assert_eq!(get(MCP_URL_ENV), Some("http://127.0.0.1:1/mcp"));
        let plan = launch_env(&base, Some(&ext), ochre_core::PermissionMode::Plan, None);
        assert_eq!(
            plan.iter()
                .find(|(n, _)| n == RUNTIME_MODE_ENV)
                .map(|(_, v)| v.as_str()),
            Some("approval-required")
        );
        assert!(plan.iter().all(|(n, _)| n != MCP_TOKEN_ENV));
    }

    #[test]
    fn models_get_thinking_and_speed_options() {
        let state = json!({ "model": { "provider": "anthropic", "id": "sonnet" }, "thinkingLevel": "high" });
        let models = json!({ "models": [
            { "provider": "anthropic", "id": "sonnet", "name": "Sonnet", "reasoning": true,
              "contextWindow": 200000,
              "serviceTiers": [{ "id": "fast", "name": "Fast" }, { "id": "default" }] },
            { "provider": "openai", "id": "o/x", "reasoning": true,
              "thinkingLevelMap": { "minimal": null, "xhigh": "max" } },
            { "provider": "local", "id": "tiny" },
            { "provider": "local", "id": "tiny" },
            { "provider": "", "id": "bad" },
        ]});
        let c = catalog(&models, &state).unwrap();
        assert_eq!(c.current_model.as_deref(), Some("anthropic/sonnet"));
        assert_eq!(
            c.models.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
            ["anthropic/sonnet", "openai/o/x", "local/tiny"]
        );
        let sonnet = &c.per_model["anthropic/sonnet"];
        let thinking = &sonnet[0];
        assert_eq!(thinking.id, "thinking");
        // xhigh and max need the model's opt-in.
        assert_eq!(
            thinking
                .choices
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["off", "minimal", "low", "medium", "high"]
        );
        assert_eq!(
            thinking
                .choices
                .iter()
                .find(|c| c.is_default)
                .map(|c| c.id.as_str()),
            Some("high")
        );
        let tier = &sonnet[1];
        assert_eq!(tier.id, "serviceTier");
        assert_eq!(
            tier.choices
                .iter()
                .map(|c| c.label.as_str())
                .collect::<Vec<_>>(),
            ["Standard", "Fast"]
        );
        let other = &c.per_model["openai/o/x"][0];
        assert!(other.choices.iter().all(|c| c.id != "minimal"));
        assert!(other.choices.iter().any(|c| c.id == "xhigh"));
        assert!(c.per_model["local/tiny"].is_empty());
        assert_eq!(context_window(&models["models"][0]), Some(200000));
    }

    #[test]
    fn slugs_split_through_the_reported_pairs() {
        let reported = vec![json!({ "provider": "a/b", "id": "c" })];
        assert_eq!(
            resolve_slug("a/b/c", &reported),
            Some(("a/b".into(), "c".into()))
        );
        assert_eq!(
            resolve_slug("x/y/z", &reported),
            Some(("x".into(), "y/z".into()))
        );
        assert_eq!(resolve_slug("nope", &reported), None);
    }

    #[test]
    fn versions_and_problems() {
        assert_eq!(parse_version("0.84.3\n"), Some((0, 84, 3)));
        assert_eq!(parse_version("pi v1.2.0"), Some((1, 2, 0)));
        assert_eq!(parse_version("garbage"), None);
        assert!(
            problem(Some((0, 84, 2)), None, &[])
                .unwrap()
                .contains("older than 0.84.3")
        );
        assert!(
            problem(Some((0, 84, 3)), Some((22, 18)), &[])
                .unwrap()
                .contains("Node.js 22.19")
        );
        assert!(
            problem(None, None, &[])
                .unwrap()
                .contains("could not determine")
        );
        assert!(
            problem(Some((1, 0, 0)), Some((22, 19)), &s(&["--mode", "rpc"]))
                .unwrap()
                .contains("--mode")
        );
        assert_eq!(problem(Some((1, 0, 0)), Some((24, 0)), &[]), None);
    }

    #[test]
    fn commands_split_into_slash_commands_and_skills() {
        let data = json!({ "commands": [
            { "name": "skill:review", "source": "skill" },
            { "name": "deploy" },
            { "name": "compact" },
        ]});
        let (commands, skills) = parse_commands(&data);
        assert_eq!(commands, ["compact", "deploy"]);
        assert_eq!(skills, ["review"]);
    }

    #[test]
    fn a_session_branches_at_an_entry() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.jsonl");
        let lines = [
            json!({ "type": "session", "version": 3, "id": "s1", "timestamp": "t", "cwd": "/old" }),
            json!({ "type": "message", "id": "e1", "parentId": null, "message": { "role": "user" } }),
            json!({ "type": "message", "id": "e2", "parentId": "e1", "message": { "role": "assistant" } }),
            json!({ "type": "message", "id": "e3", "parentId": "e2", "message": { "role": "user" } }),
            json!({ "type": "message", "id": "e4", "parentId": "e3", "message": { "role": "assistant" } }),
            json!({ "type": "message", "id": "x1", "parentId": "e1", "message": { "role": "user" } }),
        ];
        std::fs::write(
            &source,
            lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let ids = |file: &Path| -> Vec<String> {
            std::fs::read_to_string(file)
                .unwrap()
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect()
        };
        let upto = branch_session(&source, Some("e2"), Path::new("/new")).unwrap();
        assert_ne!(upto, source);
        assert_eq!(ids(&upto)[1..], ["e1", "e2"]);
        let first = std::fs::read_to_string(&upto).unwrap();
        let header: Value = serde_json::from_str(first.lines().next().unwrap()).unwrap();
        assert_eq!(header["cwd"], "/new");
        assert_eq!(header["parentSession"], source.display().to_string());
        assert_ne!(header["id"], "s1");
        // The last entry written is the leaf; the other branch is not carried over.
        let whole = branch_session(&source, None, Path::new("/new")).unwrap();
        assert_eq!(ids(&whole)[1..], ["e1", "x1"]);
        let all = branch_session(&source, Some("e4"), Path::new("/new")).unwrap();
        assert_eq!(ids(&all)[1..], ["e1", "e2", "e3", "e4"]);
        assert!(branch_session(&source, Some("gone"), Path::new("/new")).is_err());
        assert_eq!(last_entry(&source).as_deref(), Some("x1"));
    }

    #[test]
    fn sessions_live_where_pi_looks() {
        let env = vec![("PI_CODING_AGENT_DIR".to_owned(), "/agent".to_owned())];
        assert_eq!(
            sessions_dir(&env, None),
            PathBuf::from("/agent").join("sessions")
        );
        let env = vec![("PI_CODING_AGENT_SESSION_DIR".to_owned(), "/s".to_owned())];
        assert_eq!(sessions_dir(&env, None), PathBuf::from("/s"));
        assert_eq!(sessions_dir(&env, Some("/other")), PathBuf::from("/other"));
    }

    #[test]
    fn the_extension_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = materialize_extension(dir.path(), "be \"nice\"").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#"const INSTRUCTIONS = "be \"nice\"";"#));
        assert!(!text.contains("__OCHRE_INSTRUCTIONS__"));
        let again = materialize_extension(dir.path(), "be \"nice\"").unwrap();
        assert_eq!(path, again);
    }
}
