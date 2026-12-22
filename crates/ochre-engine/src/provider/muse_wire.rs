//! What Muse Code's adapter needs that is not a state machine: how `muse serve` is launched, the
//! Muse Session Protocol's connection (NDJSON JSON-RPC 2.0 on stdio, frames up to 10 MiB, client
//! command ids with idempotent acknowledgements), the model catalog, approval choices, tool rows,
//! usage windows, versions and the update channel, and one-shot runs for probes and text
//! generation. Ported from T3's `packages/provider-muse` (`sdk.ts`, `modelCatalog.ts`,
//! `protocol.ts`, `itemPresentation.ts`, `usageLimits.ts`, `maintenance.ts`, `textGeneration.ts`)
//! and Meta's MIT-licensed `@muse-code/sdk` transport.

use crate::models::{AcpCatalog, Choice, ModelOption};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// The model slug that means "let Muse pick the account's default" (T3's `MUSE_DEFAULT_MODEL`).
pub const DEFAULT_MODEL: &str = "default";
pub const NOT_INSTALLED: &str =
    "Muse Code CLI (`muse`) was not found. Install Muse Code and run `muse login` on this machine.";
pub const DOCS_URL: &str = "https://dev.meta.ai/docs/muse-code";
/// The longest inbound frame the protocol allows.
pub const FRAME_LIMIT: usize = 10 * 1024 * 1024;
/// How long Muse gets to leave after its input closes.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// T3's reasoning effort fallback for a model that reports no variants.
const FALLBACK_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const FALLBACK_DEFAULT_EFFORT: &str = "high";
/// T3's `DEFAULT_TEXT_GENERATION_REASONING_EFFORT`.
pub const TEXT_EFFORT: &str = "low";

/// A fresh UUIDv7, the shape of every client command id and of a session id Ochre mints.
pub fn mint_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

// ---- launch ----

/// T3's `museServeArgs`.
pub fn serve_args(read_only: bool, session_logging: bool, full_access: bool) -> Vec<String> {
    let mut args = vec!["serve".to_owned()];
    if read_only {
        args.push("--disable-shell".into());
        args.push("--disable-write".into());
        if !session_logging {
            args.push("--no-session-log".into());
        }
    } else {
        args.push("--trust-workspace".into());
        if full_access {
            args.push("--disable-sandbox".into());
        }
    }
    args
}

/// T3's `museApprovalMode`.
pub fn approval_mode(full_access: bool) -> &'static str {
    if full_access {
        "allowAll"
    } else {
        "promptUnmatched"
    }
}

/// Selected explicitly: Muse's defaults may let an AI reviewer decide approvals.
pub fn permission_profile(full_access: bool) -> &'static str {
    if full_access {
        ":unrestricted"
    } else {
        ":ask-me"
    }
}

/// T3's `museInitializeParams`.
pub fn initialize_params(read_only: bool) -> Value {
    json!({
        "clientInfo": { "name": "ochre", "title": "Ochre", "version": "1" },
        "capabilities": { "requestedCapabilities": if read_only { json!([]) } else { json!(["sessionMcp"]) } },
    })
}

/// A Windows `.cmd` or `.bat` launcher runs under `cmd.exe` (T3's `museLaunch`): `/d` keeps
/// AutoRun output off stdout, and a bare `@` keeps a quoted path from being unquoted.
pub fn launch_of(binary: &Path, windows: bool, comspec: Option<&str>) -> (PathBuf, Vec<String>) {
    let text = binary.to_string_lossy();
    let lower = text.to_lowercase();
    if !windows || !(lower.ends_with(".cmd") || lower.ends_with(".bat")) {
        return (binary.to_path_buf(), Vec::new());
    }
    let shell = comspec.filter(|c| !c.is_empty()).unwrap_or("cmd.exe");
    let mut args = vec!["/d".to_owned(), "/c".to_owned()];
    if text.chars().any(char::is_whitespace) {
        args.push("@".into());
        args.push(text.into_owned());
    } else {
        let mut escaped = String::new();
        for c in text.chars() {
            if "()&<>@^|".contains(c) {
                escaped.push('^');
            }
            escaped.push(c);
        }
        args.push(escaped);
    }
    (PathBuf::from(shell), args)
}

/// The program and leading arguments `muse` is started with here.
pub fn launch(binary: &Path) -> (PathBuf, Vec<String>) {
    let resolved = which::which(binary).unwrap_or_else(|_| binary.to_path_buf());
    launch_of(
        &resolved,
        cfg!(windows),
        std::env::var("ComSpec").ok().as_deref(),
    )
}

/// How a process is started: `muse serve` with T3's flags, the inherited `META_API_KEY` dropped
/// (a provider environment setting wins) and `MUSE_NO_AUTO_UPDATE=1`.
pub fn command(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    serve: &[String],
) -> Command {
    let (program, prefix) = launch(binary);
    let mut cmd = Command::new(program);
    cmd.args(prefix)
        .args(extra_args)
        .args(serve)
        .env_remove("META_API_KEY")
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env("MUSE_NO_AUTO_UPDATE", "1")
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// A workspace root as Muse validates it: the filesystem's own spelling, without the Windows
/// verbatim prefix (T3's `museCanonicalPath`, for launching and `session/start`).
pub fn canonical_plain(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => resolved,
    }
}

/// A turn's workspace root: Windows wants the verbatim form (T3's `museVerbatimPath`).
pub fn workspace_root(path: &Path) -> String {
    let plain = canonical_plain(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        if plain.starts_with(r"\\?\") {
            plain
        } else if let Some(rest) = plain.strip_prefix(r"\\") {
            format!(r"\\?\UNC\{rest}")
        } else {
            format!(r"\\?\{plain}")
        }
    } else {
        plain
    }
}

/// The process and everything it started, ended.
pub fn kill_tree(child: &Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    let _ = child;
}

/// Muse's home folder by binary, once a read-only host has said (`None`: being asked).
pub fn homes() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<PathBuf>>> {
    static HOMES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<PathBuf>>>,
    > = std::sync::OnceLock::new();
    HOMES.get_or_init(Default::default)
}

// ---- errors and frames ----

/// A JSON-RPC error with the protocol's `data.kind`.
#[derive(Clone, Debug, PartialEq)]
pub struct WireError {
    pub code: i64,
    pub kind: String,
    pub message: String,
}

impl WireError {
    pub fn from_frame(frame: &Value) -> Self {
        let e = &frame["error"];
        WireError {
            code: e["code"].as_i64().unwrap_or(0),
            kind: e["data"]["kind"].as_str().unwrap_or("unknown").to_owned(),
            message: e["message"].as_str().unwrap_or("request failed").to_owned(),
        }
    }

    /// Nothing was admitted and the same command may be sent again (the SDK's retry rule).
    pub fn retryable(&self) -> bool {
        (self.code == -32001 && self.kind == "overloaded")
            || (self.code == -32031 && self.kind == "backpressured")
    }

    /// The session is not there any more.
    pub fn session_missing(&self) -> bool {
        self.kind == "sessionNotFound" || self.kind == "notFound"
    }
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Whether a frame is a response (it has an id and no method).
pub fn is_response(frame: &Value) -> bool {
    frame.get("method").is_none() && !frame["id"].is_null()
}

/// A command's params with its client UUIDv7 `commandId` (a retry keeps it).
pub fn with_command_id(mut params: Value, command_id: &str) -> Value {
    if let Some(o) = params.as_object_mut() {
        o.insert("commandId".into(), json!(command_id));
    }
    params
}

/// Schema version 1 is the only envelope Ochre reads (T3's check).
pub fn check_initialize(result: &Value) -> Result<(), String> {
    if result["schema"]["version"] != 1 {
        return Err("Muse returned an unsupported protocol envelope version.".into());
    }
    if result["schema"]["fingerprint"].as_str().is_none() {
        return Err("Muse's initialize result has no schema fingerprint.".into());
    }
    Ok(())
}

// ---- a connection for a few requests ----

/// A `muse serve` started for a question or a short run: it is initialized, asked in turn and
/// ended with its input closed.
pub struct Conn {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    next_id: i64,
    /// Frames read while a request waited for its answer.
    pub backlog: VecDeque<Value>,
    pub init: Value,
}

impl Conn {
    pub async fn start(
        binary: &Path,
        extra_args: &[String],
        env: &[(String, String)],
        cwd: &Path,
        serve: &[String],
        read_only: bool,
    ) -> Result<Conn, String> {
        let mut cmd = command(binary, extra_args, env, cwd, serve);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Could not start Muse ({}): {e}", binary.display()))?;
        let missing = || "Muse's stdio is missing.".to_owned();
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(_)) = lines.next_line().await {}
            });
        }
        let mut conn = Conn {
            child,
            stdin: Some(stdin),
            lines: BufReader::new(stdout).lines(),
            next_id: 0,
            backlog: VecDeque::new(),
            init: Value::Null,
        };
        let init = conn
            .request("initialize", initialize_params(read_only))
            .await
            .map_err(|e| e.to_string())?;
        check_initialize(&init)?;
        conn.send(&json!({ "jsonrpc": "2.0", "method": "initialized" }))
            .await
            .map_err(|e| e.to_string())?;
        conn.init = init;
        Ok(conn)
    }

    pub async fn send(&mut self, v: &Value) -> std::io::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(std::io::Error::other("Muse's input is closed."));
        };
        stdin.write_all(format!("{v}\n").as_bytes()).await?;
        stdin.flush().await
    }

    /// The next frame: one a request set aside, else the next line.
    pub async fn next_frame(&mut self) -> Result<Value, String> {
        if let Some(v) = self.backlog.pop_front() {
            return Ok(v);
        }
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| e.to_string())?
                .ok_or("Muse exited.")?;
            if line.len() > FRAME_LIMIT {
                return Err("Muse sent a frame over 10 MiB.".into());
            }
            if let Ok(v) = serde_json::from_str::<Value>(line.trim_end_matches('\r')) {
                return Ok(v);
            }
        }
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, WireError> {
        self.next_id += 1;
        let id = self.next_id;
        let wire = |m: String| WireError {
            code: -32603,
            kind: "internal".into(),
            message: m,
        };
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await
            .map_err(|e| wire(e.to_string()))?;
        let mut aside = Vec::new();
        let answer = loop {
            let frame = {
                let line = self
                    .lines
                    .next_line()
                    .await
                    .map_err(|e| wire(e.to_string()))?
                    .ok_or_else(|| wire("Muse exited.".into()))?;
                if line.len() > FRAME_LIMIT {
                    return Err(wire("Muse sent a frame over 10 MiB.".into()));
                }
                match serde_json::from_str::<Value>(line.trim_end_matches('\r')) {
                    Ok(v) => v,
                    Err(_) => continue,
                }
            };
            if is_response(&frame) && frame["id"] == json!(id) {
                break frame;
            }
            aside.push(frame);
        };
        self.backlog.extend(aside);
        if answer.get("error").is_some_and(|e| !e.is_null()) {
            return Err(WireError::from_frame(&answer));
        }
        Ok(answer["result"].clone())
    }

    /// A command: it carries a client command id, and a refusal that admitted nothing is sent
    /// again, up to three times.
    pub async fn command(
        &mut self,
        method: &str,
        params: Value,
        command_id: Option<&str>,
    ) -> Result<Value, WireError> {
        let id = command_id.map_or_else(mint_id, str::to_owned);
        let params = with_command_id(params, &id);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.request(method, params.clone()).await {
                Err(e) if e.retryable() && attempt < 3 => {
                    tokio::time::sleep(Duration::from_millis(50 * 2u64.pow(attempt))).await;
                }
                other => return other,
            }
        }
    }

    /// Input closed, then up to ten seconds to leave, then the process tree is ended.
    pub async fn close(mut self) {
        self.stdin = None;
        if tokio::time::timeout(SHUTDOWN_GRACE, self.child.wait())
            .await
            .is_err()
        {
            kill_tree(&self.child);
            let _ = self.child.kill().await;
        }
    }
}

// ---- models ----

pub fn effort_label(effort: &str) -> Option<&'static str> {
    Some(match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        _ => return None,
    })
}

/// A model's picker options (T3's `museModelCapabilities`): its reasoning efforts, from its own
/// `variants` when it reports them, else T3's fallback.
pub fn model_options(model: Option<&Value>) -> Vec<ModelOption> {
    let variants = model.map(|m| &m["variants"]);
    let reported = variants.is_some_and(Value::is_array);
    let efforts: Vec<&str> = if reported {
        variants
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|e| effort_label(e).is_some())
            .collect()
    } else {
        FALLBACK_EFFORTS.to_vec()
    };
    let preferred = if reported {
        model.and_then(|m| m["defaultReasoningEffort"].as_str())
    } else {
        Some(FALLBACK_DEFAULT_EFFORT)
    };
    let Some(default) = efforts
        .iter()
        .find(|e| Some(**e) == preferred)
        .or(efforts.first())
        .copied()
    else {
        return Vec::new();
    };
    vec![ModelOption {
        id: "reasoningEffort".into(),
        label: "Reasoning".into(),
        kind: "select".into(),
        choices: efforts
            .into_iter()
            .map(|e| Choice {
                id: e.to_owned(),
                label: effort_label(e).unwrap_or(e).to_owned(),
                is_default: e == default,
            })
            .collect(),
        role: Some("reasoning".into()),
    }]
}

/// The effort a turn asks for: the user's pick when the model offers it, else the model's default
/// (T3's `resolveMuseReasoningEffort`); `None` when the model has no efforts.
pub fn resolve_effort(options: &[ModelOption], selected: Option<&str>) -> Option<String> {
    let option = options.iter().find(|o| o.id == "reasoningEffort")?;
    selected
        .filter(|s| option.choices.iter().any(|c| c.id == *s))
        .map(str::to_owned)
        .or_else(|| {
            option
                .choices
                .iter()
                .find(|c| c.is_default)
                .or(option.choices.first())
                .map(|c| c.id.clone())
        })
}

/// "muse-spark-1.3" shown as "Muse Spark 1.3" when Muse gives no better label.
pub fn display_name(model_id: &str, label: &str) -> String {
    let label = label.trim();
    let label = if label.is_empty() { model_id } else { label };
    if label == model_id && label.starts_with("muse-") {
        let mut out = String::new();
        let mut start = true;
        for c in label.replace('-', " ").chars() {
            if start && c.is_ascii_lowercase() {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
            start = c == ' ';
        }
        return out;
    }
    label.to_owned()
}

/// `model/list` as a catalog the picker reads: Meta's models, once each, the default marked.
pub fn catalog_of(result: &Value) -> Result<AcpCatalog, String> {
    if result["providerId"] != "meta" {
        return Err("Muse returned a catalog for another provider.".into());
    }
    let mut catalog = AcpCatalog::default();
    for model in result["models"].as_array().into_iter().flatten() {
        let (Some(id), "meta") = (
            model["modelId"].as_str(),
            model["providerId"].as_str().unwrap_or_default(),
        ) else {
            continue;
        };
        if id.is_empty() || catalog.models.iter().any(|(m, _)| m == id) {
            continue;
        }
        catalog.models.push((
            id.to_owned(),
            display_name(id, model["displayLabel"].as_str().unwrap_or_default()),
        ));
        catalog
            .per_model
            .insert(id.to_owned(), model_options(Some(model)));
        if model["isDefault"] == true {
            catalog.current_model = Some(id.to_owned());
        }
    }
    if catalog.options.is_empty() {
        catalog.options = model_options(None);
    }
    Ok(catalog)
}

/// What asking a read-only host for its models came to.
pub enum Probe {
    /// It did not start, or did not answer a catalog.
    Failed,
    /// It answered with no models: Muse serves cached ones while signed out, and none when it
    /// has never been signed in.
    Empty,
    Models(AcpCatalog),
}

/// The models Muse offers (`model/list`), as the picker's catalog. No turn runs.
pub async fn probe_models(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> Option<AcpCatalog> {
    match probe(binary, extra_args, env, cwd).await {
        Probe::Models(c) => Some(c),
        _ => None,
    }
}

pub async fn probe(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> Probe {
    let work = async {
        let mut conn = Conn::start(
            binary,
            extra_args,
            env,
            cwd,
            &serve_args(true, false, false),
            true,
        )
        .await
        .ok()?;
        let result = conn.request("model/list", json!({})).await.ok();
        conn.close().await;
        match catalog_of(&result?) {
            Ok(c) if c.models.is_empty() => Some(Probe::Empty),
            Ok(c) => Some(Probe::Models(c)),
            Err(_) => None,
        }
    };
    tokio::time::timeout(Duration::from_secs(12), work)
        .await
        .ok()
        .flatten()
        .unwrap_or(Probe::Failed)
}

/// Muse's home folder, as a read-only host reports it at `initialize` (where its sessions live).
pub async fn discover_home(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> Option<PathBuf> {
    let work = async {
        let conn = Conn::start(
            binary,
            extra_args,
            env,
            cwd,
            &serve_args(true, false, false),
            true,
        )
        .await
        .ok()?;
        let home = conn.init["museHome"].as_str().map(PathBuf::from);
        conn.close().await;
        home
    };
    tokio::time::timeout(Duration::from_secs(8), work)
        .await
        .ok()
        .flatten()
}

// ---- approvals ----

/// What Ochre's decision wants of Muse's choices: T3's `ProviderApprovalDecision` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Accept,
    AcceptForSession,
    Decline,
}

/// T3's `museApprovalDecision`: what a choice does, `None` for persistent grants (T3's "always")
/// and abort, which Ochre reaches through [`pick_choice`].
fn choice_want(choice: &Value) -> Option<Want> {
    let scope = choice["scope"].as_str().unwrap_or_default();
    match choice["decision"].as_str()? {
        "approved" => Some(Want::Accept),
        "approvedForSession" => Some(Want::AcceptForSession),
        "approvedPolicyAmendment" if scope == "session" => Some(Want::AcceptForSession),
        "denied" | "deniedPolicyAmendment" => Some(Want::Decline),
        _ => None,
    }
}

fn choice_rank(choice: &Value) -> u8 {
    let scope = match choice["scope"].as_str() {
        Some("once") => 0,
        Some("session") => 2,
        _ => 4,
    };
    scope
        + u8::from(
            choice["decision"]
                .as_str()
                .is_some_and(|d| d.ends_with("PolicyAmendment")),
        )
}

/// The choice answering `want`: the plainest one that does (T3's `museApprovalChoices`). A
/// shell approval offers abort instead of denied, so a decline falls back to it.
pub fn pick_choice(choices: &[Value], want: Want) -> Option<&Value> {
    let best = |wanted: Want| {
        choices
            .iter()
            .filter(|c| choice_want(c) == Some(wanted))
            .min_by_key(|c| choice_rank(c))
    };
    match want {
        Want::Decline => best(Want::Decline).or_else(|| {
            choices
                .iter()
                .filter(|c| c["decision"] == "abort")
                .min_by_key(|c| choice_rank(c))
        }),
        other => best(other),
    }
}

/// Whether Muse offers to remember an approval for the session.
pub fn offers_session(choices: &[Value]) -> bool {
    pick_choice(choices, Want::AcceptForSession).is_some()
}

/// The approval's tool and input as Ochre's card shows them.
pub fn approval_view(params: &Value) -> (String, Value) {
    let subject = &params["subject"];
    let text = |k: &str| subject[k].as_str().filter(|s| !s.is_empty());
    let args = params["rawArgs"]
        .as_str()
        .and_then(|a| serde_json::from_str::<Value>(a).ok())
        .filter(Value::is_object);
    match subject["kind"].as_str() {
        Some("shell") => (
            "Bash".into(),
            json!({ "command": text("command").unwrap_or_default() }),
        ),
        Some("fileAccess") => {
            let path = text("path").unwrap_or_default();
            if subject["access"] == "read" {
                ("Read".into(), json!({ "file_path": path }))
            } else {
                let mut input = args.unwrap_or_else(|| json!({}));
                input["file_path"] = json!(path);
                (
                    params["toolName"]
                        .as_str()
                        .map_or("Edit", |t| {
                            if t.to_lowercase().contains("write") {
                                "Write"
                            } else {
                                "Edit"
                            }
                        })
                        .into(),
                    input,
                )
            }
        }
        Some("network") => (
            "WebFetch".into(),
            json!({ "url": text("host").or(text("target")).unwrap_or_default() }),
        ),
        _ => (
            params["toolName"]
                .as_str()
                .or(subject["toolName"].as_str())
                .unwrap_or("Muse")
                .to_owned(),
            args.unwrap_or_else(|| {
                json!({ "request": text("command").or(text("path")).or(text("host")).or(text("target")).unwrap_or("Muse requests permission") })
            }),
        ),
    }
}

// ---- tool rows ----

/// A Muse item as a tool call row (T3's `museToolPresentation`): the name and input the timeline
/// knows, the output text, and whether it failed.
pub fn tool_view(item: &Value, failed: bool) -> (String, Value, String, bool) {
    let args: Option<Value> = item["args"]
        .as_str()
        .and_then(|a| serde_json::from_str(a).ok())
        .filter(Value::is_object);
    let arg = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| args.as_ref().and_then(|a| a[*k].as_str()))
            .map(str::to_owned)
    };
    let tool = item["tool"]
        .as_str()
        .or(item["kind"].as_str())
        .unwrap_or("tool");
    let lower = tool.to_lowercase();
    let detail = failed.then(|| {
        item["failureReason"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(
                || {
                    format!(
                        "Muse reported {}.",
                        item["status"].as_str().unwrap_or("failure")
                    )
                },
                str::to_owned,
            )
    });
    let text = item["visibleOutput"]
        .as_str()
        .or(item["result"]["summary"].as_str())
        .or(item["text"].as_str())
        .map(str::to_owned)
        .or_else(|| {
            item["summary"].as_array().map(|s| {
                s.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        })
        .or_else(|| item["finalSummary"].as_str().map(str::to_owned))
        .or_else(|| item["fallbackText"].as_str().map(str::to_owned))
        .or_else(|| item["objective"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let output = match &detail {
        Some(d) if text.is_empty() => d.clone(),
        Some(d) => format!("{d}\n{text}"),
        None => text.clone(),
    };
    let shell = item["kind"] == "userShell"
        || ["shell", "bash", "exec_command"]
            .iter()
            .any(|n| lower.contains(n));
    if shell {
        let command = item["commandText"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| arg(&["command", "cmd"]))
            .or_else(|| item["args"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let bad = failed || item["exitCode"].as_i64().is_some_and(|c| c != 0);
        return ("Bash".into(), json!({ "command": command }), output, bad);
    }
    if item["kind"] == "toolCall"
        && ["write", "edit", "patch"].iter().any(|n| lower.contains(n))
        && let Some(path) = arg(&["file_path", "path", "filePath"])
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
    {
        let mut input = json!({ "file_path": path });
        let new = arg(&["new_string", "new_str", "newStr", "newText", "content"]);
        if lower.contains("write") && !lower.contains("edit") {
            if let Some(n) = new {
                input["content"] = json!(n);
            }
            return ("Write".into(), input, output, failed);
        }
        if let Some(old) = arg(&["old_string", "old_str", "oldStr", "oldText"]) {
            input["old_string"] = json!(old);
        }
        if let Some(n) = new {
            input["new_string"] = json!(n);
        }
        if let Some(diff) = arg(&["diff", "patch", "diffStr"]) {
            input["diff"] = json!(diff);
        }
        return ("Edit".into(), input, output, failed);
    }
    if item["kind"] == "toolCall" && ["web", "browse", "fetch"].iter().any(|n| lower.contains(n)) {
        let url = arg(&["url"])
            .map(|u| u.trim().to_owned())
            .filter(|u| !u.is_empty());
        // A fetch of several pages names them; what follows the path may hold a token.
        let pages: Vec<String> = args
            .as_ref()
            .and_then(|a| a["urls"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|u| url::Url::parse(u.as_str()?.trim()).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| format!("{}{}", u.origin().ascii_serialization(), u.path()))
            .collect();
        let query = arg(&["query", "url", "pattern"])
            .filter(|q| !q.trim().is_empty())
            .unwrap_or_else(|| pages.join(", "));
        return if lower.contains("fetch") || (url.is_some() && !lower.contains("search")) {
            (
                "WebFetch".into(),
                json!({ "url": url.unwrap_or(query) }),
                output,
                failed,
            )
        } else {
            (
                "WebSearch".into(),
                json!({ "query": query.trim() }),
                output,
                failed,
            )
        };
    }
    (
        tool.to_owned(),
        args.unwrap_or_else(|| json!(item["args"].as_str().unwrap_or_default())),
        output,
        failed,
    )
}

/// T3's `museItemStatus` as a label: `running`, `cancelled`, `completed` or `failed`.
pub fn item_status(item: &Value) -> &'static str {
    match item["status"].as_str() {
        Some("inProgress") => "running",
        Some("cancelled") => "cancelled",
        Some("completed")
            if !(item["kind"] == "compaction"
                && item["outcome"]
                    .as_str()
                    .is_some_and(|o| !o.is_empty() && o != "compacted")) =>
        {
            "completed"
        }
        _ => "failed",
    }
}

// ---- usage ----

/// T3's `isMuseUsageLimitFailure`: a credential proxy may drop `error.quota` from a 429.
pub fn is_usage_limit_failure(message: Option<&str>) -> bool {
    let Some(m) = message else { return false };
    let lower = m.to_lowercase();
    let has_429 = m.match_indices("429").any(|(i, _)| {
        let before = m[..i].chars().next_back();
        let after = m[i + 3..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    });
    has_429 && (lower.contains("quota") || lower.contains("usage limit"))
}

/// When the exhausted windows reset: the latest future reset among a full window, the refusal's
/// quota and a "resets at <time>" in its message (T3's `museUsageLimitResetAt`).
pub fn usage_limit_reset_at(
    usage: Option<&Value>,
    now: i64,
    quota_reset: Option<i64>,
    message: Option<&str>,
) -> Option<i64> {
    let named = message.and_then(|m| {
        let lower = m.to_lowercase();
        let at = lower.find("resets at ")? + "resets at ".len();
        let word: String = m[at..].chars().take_while(|c| !c.is_whitespace()).collect();
        chrono::DateTime::parse_from_rfc3339(word.trim_end_matches(['.', ',']))
            .ok()
            .map(|t| t.timestamp_millis())
    });
    let window = |k: &str| {
        usage.and_then(|u| {
            let w = &u[k];
            (w["usedPercent"].as_f64()? >= 100.0).then(|| w["resetsAtMs"].as_i64())?
        })
    };
    [window("window"), window("weekly"), quota_reset, named]
        .into_iter()
        .flatten()
        .filter(|ms| *ms > now && *ms <= 8_640_000_000_000_000)
        .max()
}

/// Muse's account-wide `usage/changed` as the Usage page's windows, its tier as the plan.
pub fn usage_to_limits(usage: &Value) -> Option<crate::usage::limits::Limits> {
    use crate::usage::limits::{LimitWindow, Limits, WindowKind};
    let clamp = |v: &Value| v.as_f64().map(|n| n.clamp(0.0, 100.0));
    let checked_at = usage["observedAtMs"].as_i64()?;
    let tier = usage["tier"].as_str().map(str::trim).unwrap_or_default();
    let session = &usage["window"];
    let weekly = &usage["weekly"];
    Some(Limits {
        checked_at,
        windows: vec![
            LimitWindow {
                id: "session".into(),
                kind: WindowKind::Session,
                label: "Session".into(),
                used_percent: clamp(&session["usedPercent"])?,
                resets_at: session["resetsAtMs"].as_i64(),
                window_duration_mins: session["windowDurationMins"].as_f64().map(|m| m as i64),
            },
            LimitWindow {
                id: "weekly".into(),
                kind: WindowKind::Weekly,
                label: "Weekly".into(),
                used_percent: clamp(&weekly["usedPercent"])?,
                resets_at: weekly["resetsAtMs"].as_i64(),
                window_duration_mins: Some(7 * 24 * 60),
            },
        ],
        plan: (!tier.is_empty()).then(|| tier.to_owned()),
        ..Default::default()
    })
}

// ---- versions and updates ----

const CHANNELS: [&str; 2] = ["muse-stable", "muse-canary"];

/// `1.4.6-R5018.1` anywhere in the output, else the first `x.y.z` (T3's `parseMuseVersion`).
pub fn parse_version(output: &str) -> Option<String> {
    let bytes = output.as_bytes();
    let mut best: Option<String> = None;
    for (i, _) in output.match_indices(|c: char| c.is_ascii_digit()) {
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.') {
            continue;
        }
        let rest = &output[i..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
            .unwrap_or(rest.len());
        let word = rest[..end].trim_end_matches(['.', '-']);
        if let Some(core) = release_core(word) {
            return Some(core);
        }
        if best.is_none() && plain_triple(word) {
            best = Some(word.to_owned());
        }
    }
    best
}

fn plain_triple(word: &str) -> bool {
    let core = word.split(['-', '+']).next().unwrap_or(word);
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// `x.y.z-R<n>[.<m>]`.
fn release_core(word: &str) -> Option<String> {
    let (base, rev) = word.split_once("-R")?;
    if !plain_triple(base) || base.contains('-') {
        return None;
    }
    let mut parts = rev.split('.');
    let (major, minor) = (parts.next()?, parts.next());
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && minor.is_none_or(digits) && parts.next().is_none()).then(|| word.to_owned())
}

fn release(version: &str) -> Option<(u64, u64, u64, u64, u64)> {
    let (base, rev) = match version.split_once("-R") {
        Some((b, r)) => (b, Some(r)),
        None => (version, None),
    };
    let mut nums = base.split('.').map(|p| p.parse::<u64>().ok());
    let (a, b, c) = (nums.next()??, nums.next()??, nums.next()??);
    let (r, s) = match rev {
        Some(rev) => {
            let mut p = rev.split('.');
            (
                p.next()?.parse().ok()?,
                p.next().map_or(Some(0), |s| s.parse().ok())?,
            )
        }
        None => (0, 0),
    };
    Some((a, b, c, r, s))
}

/// T3's `compareMuseVersions`: revisions compare when both have one, else the numbers only.
pub fn is_newer(current: &str, latest: &str) -> bool {
    let has_rev = |v: &str| v.contains("-R");
    let (Some(c), Some(l)) = (release(current), release(latest)) else {
        return false;
    };
    if has_rev(current) == has_rev(latest) {
        l > c
    } else {
        (l.0, l.1, l.2) > (c.0, c.1, c.2)
    }
}

/// The channel Meta publishes releases on (`MUSE_CHANNEL`, default stable), `None` for an
/// unknown channel.
pub fn channel_url(env: &[(String, String)]) -> Option<String> {
    let channel = env
        .iter()
        .find(|(k, _)| k == "MUSE_CHANNEL")
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var("MUSE_CHANNEL").ok())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "muse-stable".into());
    CHANNELS
        .contains(&channel.as_str())
        .then(|| format!("https://api.meta.ai/muse-code/channels/{channel}"))
}

/// The channel manifest's version, when it has the release shape.
pub fn parse_channel(body: &str) -> Option<String> {
    let version = serde_json::from_str::<Value>(body).ok()?["version"]
        .as_str()?
        .to_owned();
    release_core(&version)
        .filter(|v| *v == version)
        .and_then(|v| parse_version(&v))
}

/// Whether a file is Meta's launcher, which updates itself when told to (T3's check): small, and
/// naming its own channel script.
pub fn is_launcher(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() > 128 * 1024 {
        return false;
    }
    std::fs::read_to_string(path)
        .is_ok_and(|s| s.contains("muse-code/launcher-") && s.contains("MUSE_SYNC_UPDATE"))
}

/// The environment the launcher's own update runs with: a synchronous refresh of its install.
pub fn update_env(channel: Option<&str>) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(c) = channel.filter(|c| !c.is_empty()) {
        env.push(("MUSE_CHANNEL".to_owned(), c.to_owned()));
    }
    env.extend([
        ("MUSE_NO_AUTO_UPDATE".to_owned(), "0".to_owned()),
        ("MUSE_SYNC_UPDATE".to_owned(), "1".to_owned()),
        ("MUSE_UPDATE_INTERVAL_SECONDS".to_owned(), "0".to_owned()),
    ]);
    env
}

/// What T3's status says when `--version` fails because the launcher never fetched its runtime.
pub fn version_failure(stderr: &str) -> String {
    if stderr.contains("installed binary is missing") {
        "Muse Code has not finished installing. Run `muse --version` on this machine, then refresh its status.".into()
    } else {
        "Muse Code CLI is installed but failed to run.".into()
    }
}

// ---- text generation ----

/// T3's `museFailureDetail`.
fn failure_detail(error: &Value) -> String {
    if !error["quota"].is_null() || is_usage_limit_failure(error["message"].as_str()) {
        return "Muse Code usage limit reached. Try again after it resets.".into();
    }
    match error["kind"].as_str() {
        Some("authRequired") => {
            "Muse Code is not signed in. Run `muse login` on this machine.".into()
        }
        Some("modelError") => {
            "Muse Code's model request failed. Try again or choose another Muse model.".into()
        }
        _ => "Muse Code text generation failed. Check Muse login and availability on this machine."
            .into(),
    }
}

/// T3's `MuseTextGeneration`: a read-only host (no shell, no writes, approvals denied) in an empty
/// folder runs one turn and the last agent message is the answer. `model` is a Muse model id or
/// `default`.
pub async fn generate_text(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    prompt: &str,
    schema: &Value,
    model: &str,
    timeout: Duration,
) -> Result<String, String> {
    let dir = crate::scratch_dir::ScratchDir::new("muse-text").map_err(|e| e.to_string())?;
    tokio::time::timeout(
        timeout,
        generate_in(binary, extra_args, env, dir.path(), prompt, schema, model),
    )
    .await
    .unwrap_or_else(|_| Err("Muse request timed out.".to_owned()))
}

async fn generate_in(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    dir: &Path,
    prompt: &str,
    schema: &Value,
    model: &str,
) -> Result<String, String> {
    // Muse derives the turn's events from its session log, so this host keeps logging.
    let mut conn = Conn::start(
        binary,
        extra_args,
        env,
        dir,
        &serve_args(true, true, false),
        true,
    )
    .await?;
    let outcome = run_text_turn(&mut conn, dir, prompt, schema, model).await;
    conn.close().await;
    outcome
}

async fn run_text_turn(
    conn: &mut Conn,
    dir: &Path,
    prompt: &str,
    schema: &Value,
    model: &str,
) -> Result<String, String> {
    // The model's own efforts decide what T3's low text-generation effort resolves to.
    let catalog = conn
        .request("model/list", json!({}))
        .await
        .ok()
        .and_then(|r| catalog_of(&r).ok());
    let model = if model.is_empty() || model == DEFAULT_MODEL {
        catalog
            .as_ref()
            .and_then(|c| c.current_model.clone())
            .unwrap_or_default()
    } else {
        model.to_owned()
    };
    let options = catalog
        .as_ref()
        .and_then(|c| c.per_model.get(&model).cloned())
        .unwrap_or_else(|| model_options(None));
    let effort = resolve_effort(&options, Some(TEXT_EFFORT));
    let mut start = json!({
        "workspaceRoot": canonical_plain(dir),
        "providerId": "meta",
        "approvalMode": "denyUnmatched",
    });
    if !model.is_empty() {
        start["modelId"] = json!(model);
    }
    let started = conn
        .command("session/start", start, None)
        .await
        .map_err(|e| e.to_string())?;
    let session = started["session"]["sessionId"]
        .as_str()
        .ok_or("Muse started no session.")?
        .to_owned();
    let turn = mint_id();
    let text = format!(
        "{prompt}\n\nReturn only a JSON object matching this schema, with no markdown fences. Do not use tools or ask questions.\n{schema}"
    );
    let mut params = json!({
        "sessionId": session,
        "input": [{ "type": "text", "text": text }],
    });
    if let Some(e) = effort {
        params["reasoningEffort"] = json!(e);
    }
    // Notifications may settle the turn before the acknowledgement arrives.
    conn.command("turn/start", params, Some(&turn))
        .await
        .map_err(|e| e.to_string())?;
    let mut messages: Vec<(String, i64, Value)> = Vec::new();
    loop {
        let frame = conn.next_frame().await.map_err(|e| e.to_string())?;
        if frame["method"] == "approval/request" || frame["method"] == "userInput/request" {
            // A server request is answered so Muse is not left waiting.
            let _ = conn
                .send(&json!({ "jsonrpc": "2.0", "id": frame["id"], "result": {} }))
                .await;
            continue;
        }
        let params = &frame["params"];
        if params["sessionId"].as_str() != Some(&session) {
            continue;
        }
        match frame["method"].as_str() {
            Some("item/updated" | "item/completed") => {
                let item = &params["item"];
                if item["turnId"].as_str() != Some(&turn) || item["kind"] != "agentMessage" {
                    continue;
                }
                let id = item["itemId"].as_str().unwrap_or_default().to_owned();
                let revision = item["revision"].as_i64().unwrap_or(0);
                match messages.iter_mut().find(|(i, _, _)| *i == id) {
                    Some(held) if revision > held.1 => *held = (id, revision, item.clone()),
                    Some(_) => {}
                    None => messages.push((id, revision, item.clone())),
                }
            }
            Some("turn/completed") => {
                if params["turnId"].as_str() != Some(&turn) {
                    continue;
                }
                if params["terminal"] == "completed" {
                    let answer = messages
                        .iter()
                        .rev()
                        .find(|(_, _, i)| i["retracted"] != true);
                    return match answer {
                        Some((_, _, i)) if i["truncated"] == true => {
                            Err("Muse text generation returned a truncated response.".into())
                        }
                        Some((_, _, i)) => Ok(i["text"].as_str().unwrap_or_default().to_owned()),
                        None => Ok(String::new()),
                    };
                }
                let error = if params["error"].is_object() {
                    params["error"].clone()
                } else {
                    json!({ "message": params["reason"] })
                };
                return Err(failure_detail(&error));
            }
            Some("approval/requested") => {
                if let Some(deny) = params["availableChoices"]
                    .as_array()
                    .and_then(|c| c.iter().find(|c| c["decision"] == "denied"))
                {
                    let _ = conn
                        .command(
                            "approval/decide",
                            json!({
                                "sessionId": session,
                                "approvalId": params["approvalId"],
                                "requirementId": params["currentRequirementId"],
                                "choiceId": deny["choiceId"],
                            }),
                            None,
                        )
                        .await;
                }
                return Err("Muse requested an interactive action during text generation.".into());
            }
            Some("userInput/requested") => {
                let _ = conn
                    .command(
                        "userInput/cancel",
                        json!({
                            "sessionId": session,
                            "userInputId": params["userInputId"],
                            "reason": "Ochre text generation cannot request user input.",
                        }),
                        None,
                    )
                    .await;
                return Err("Muse requested an interactive action during text generation.".into());
            }
            Some("view/gap") => {
                return Err("Muse text generation lost part of its response.".into());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn serve_flags_follow_the_mode_as_t3_sets_them() {
        assert_eq!(
            serve_args(false, false, false),
            ["serve", "--trust-workspace"]
        );
        assert_eq!(
            serve_args(false, false, true),
            ["serve", "--trust-workspace", "--disable-sandbox"]
        );
        assert_eq!(
            serve_args(true, false, false),
            [
                "serve",
                "--disable-shell",
                "--disable-write",
                "--no-session-log"
            ]
        );
        assert_eq!(
            serve_args(true, true, false),
            ["serve", "--disable-shell", "--disable-write"]
        );
        assert_eq!(approval_mode(true), "allowAll");
        assert_eq!(permission_profile(false), ":ask-me");
    }

    #[test]
    fn a_windows_launcher_runs_under_cmd_with_t3s_quoting() {
        let (program, args) = launch_of(
            Path::new(r"C:\tools\muse.cmd"),
            true,
            Some(r"C:\Windows\System32\cmd.exe"),
        );
        assert_eq!(program, PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        assert_eq!(args, ["/d", "/c", r"C:\tools\muse.cmd"]);
        let (_, spaced) = launch_of(Path::new(r"C:\My Tools\muse.bat"), true, None);
        assert_eq!(spaced, ["/d", "/c", "@", r"C:\My Tools\muse.bat"]);
        let (_, special) = launch_of(Path::new(r"C:\a&b\muse.cmd"), true, None);
        assert_eq!(special[2], r"C:\a^&b\muse.cmd");
        let (exe, none) = launch_of(Path::new(r"C:\tools\muse.exe"), true, None);
        assert_eq!((exe, none.len()), (PathBuf::from(r"C:\tools\muse.exe"), 0));
        let (unix, none) = launch_of(Path::new("/usr/bin/muse"), false, None);
        assert_eq!((unix, none.len()), (PathBuf::from("/usr/bin/muse"), 0));
    }

    #[test]
    fn a_catalog_reads_efforts_defaults_and_labels() {
        let catalog = catalog_of(&json!({ "providerId": "meta", "models": [
            { "modelId": "muse-spark-1.3", "displayLabel": "muse-spark-1.3", "providerId": "meta", "isDefault": true,
              "variants": ["low", "high", "bogus"], "defaultReasoningEffort": "low" },
            { "modelId": "other", "displayLabel": "Other", "providerId": "someone", "isDefault": false },
            { "modelId": "muse-spark-1.3", "displayLabel": "dup", "providerId": "meta", "isDefault": false },
            { "modelId": "plain", "displayLabel": "Plain", "providerId": "meta", "isDefault": false, "variants": "unknown" },
        ] }))
        .unwrap();
        assert_eq!(
            catalog.models,
            [
                ("muse-spark-1.3".to_owned(), "Muse Spark 1.3".to_owned()),
                ("plain".to_owned(), "Plain".to_owned())
            ]
        );
        assert_eq!(catalog.current_model.as_deref(), Some("muse-spark-1.3"));
        let spark = &catalog.per_model["muse-spark-1.3"][0];
        assert_eq!(
            spark
                .choices
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["low", "high"]
        );
        assert!(spark.choices[0].is_default);
        // "unknown" variants use T3's fallback, high by default.
        let plain = &catalog.per_model["plain"][0];
        assert_eq!(plain.choices.len(), 5);
        assert!(
            plain
                .choices
                .iter()
                .find(|c| c.id == "high")
                .unwrap()
                .is_default
        );
        assert!(catalog_of(&json!({ "providerId": "x", "models": [] })).is_err());
        assert_eq!(
            resolve_effort(&catalog.per_model["muse-spark-1.3"], Some("high")).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_effort(&catalog.per_model["muse-spark-1.3"], Some("max")).as_deref(),
            Some("low")
        );
        assert_eq!(resolve_effort(&[], Some("high")), None);
    }

    fn choices() -> Vec<Value> {
        vec![
            json!({ "choiceId": "allow_once", "decision": "approved", "scope": "once", "label": "Allow once" }),
            json!({ "choiceId": "allow_session", "decision": "approvedForSession", "scope": "session", "label": "Allow for session" }),
            json!({ "choiceId": "allow_local_prefix", "decision": "approvedPolicyAmendment", "scope": "localPersistent", "label": "Always" }),
            json!({ "choiceId": "abort", "decision": "abort", "scope": "once", "label": "Reject", "acceptsFeedback": true }),
        ]
    }

    #[test]
    fn approval_choices_map_as_t3_maps_them() {
        let c = choices();
        assert_eq!(
            pick_choice(&c, Want::Accept).unwrap()["choiceId"],
            "allow_once"
        );
        assert_eq!(
            pick_choice(&c, Want::AcceptForSession).unwrap()["choiceId"],
            "allow_session"
        );
        // A shell approval has no `denied`: a decline is its abort.
        assert_eq!(pick_choice(&c, Want::Decline).unwrap()["choiceId"], "abort");
        assert!(offers_session(&c));
        // A persistent grant is not a session one.
        assert!(!offers_session(&[c[0].clone(), c[2].clone()]));
        // A session-scoped policy amendment counts, a persistent one does not.
        let amend =
            json!({ "choiceId": "a", "decision": "approvedPolicyAmendment", "scope": "session" });
        assert!(offers_session(&[amend]));
    }

    #[test]
    fn approvals_show_as_the_tools_the_cards_know() {
        let (name, input) = approval_view(
            &json!({ "toolName": "bash", "subject": { "kind": "shell", "command": "touch a.txt" } }),
        );
        assert_eq!(
            (name.as_str(), input["command"].as_str()),
            ("Bash", Some("touch a.txt"))
        );
        let (name, input) = approval_view(
            &json!({ "subject": { "kind": "fileAccess", "access": "read", "path": "/x" } }),
        );
        assert_eq!(
            (name.as_str(), input["file_path"].as_str()),
            ("Read", Some("/x"))
        );
        let (name, _) = approval_view(
            &json!({ "toolName": "write_file", "rawArgs": "{\"content\":\"hi\"}", "subject": { "kind": "fileAccess", "access": "write", "path": "/x" } }),
        );
        assert_eq!(name, "Write");
        let (name, input) =
            approval_view(&json!({ "toolName": "mcp_thing", "subject": { "kind": "tool" } }));
        assert_eq!(name, "mcp_thing");
        assert!(input["request"].is_string());
    }

    #[test]
    fn items_become_the_rows_t3_shows() {
        let (name, input, output, bad) = tool_view(
            &json!({ "kind": "toolCall", "tool": "bash", "status": "completed", "args": "{\"command\":\"ls\"}", "visibleOutput": "a\nb", "exitCode": 0 }),
            false,
        );
        assert_eq!(
            (
                name.as_str(),
                input["command"].as_str(),
                output.as_str(),
                bad
            ),
            ("Bash", Some("ls"), "a\nb", false)
        );
        let (_, _, _, bad) = tool_view(
            &json!({ "kind": "userShell", "commandText": "false", "exitCode": 1, "status": "completed" }),
            false,
        );
        assert!(bad);
        let (name, input, ..) = tool_view(
            &json!({ "kind": "toolCall", "tool": "edit_file", "args": "{\"file_path\":\"a.rs\",\"old_string\":\"x\",\"new_string\":\"y\"}" }),
            false,
        );
        assert_eq!(name, "Edit");
        assert_eq!(input["new_string"], "y");
        let (name, input, ..) = tool_view(
            &json!({ "kind": "toolCall", "tool": "write_file", "args": "{\"path\":\"a.rs\",\"content\":\"z\"}" }),
            false,
        );
        assert_eq!(
            (name.as_str(), input["content"].as_str()),
            ("Write", Some("z"))
        );
        let (name, input, ..) = tool_view(
            &json!({ "kind": "toolCall", "tool": "web_search", "args": "{\"query\":\"rust\"}" }),
            false,
        );
        assert_eq!(
            (name.as_str(), input["query"].as_str()),
            ("WebSearch", Some("rust"))
        );
        let (name, input, ..) = tool_view(
            &json!({ "kind": "toolCall", "tool": "web_fetch", "args": "{\"url\":\"https://a.b\"}" }),
            false,
        );
        assert_eq!(
            (name.as_str(), input["url"].as_str()),
            ("WebFetch", Some("https://a.b"))
        );
        // Anything else keeps its own name and arguments; a failure carries its reason.
        let (name, input, output, bad) = tool_view(
            &json!({ "kind": "toolCall", "tool": "lookup", "args": "{\"q\":1}", "status": "failed", "failureReason": "nope" }),
            true,
        );
        assert_eq!(
            (name.as_str(), input["q"].as_i64(), output.as_str(), bad),
            ("lookup", Some(1), "nope", true)
        );
        assert_eq!(item_status(&json!({ "status": "inProgress" })), "running");
        assert_eq!(
            item_status(&json!({ "status": "completed", "kind": "compaction", "outcome": "noop" })),
            "failed"
        );
        assert_eq!(
            item_status(
                &json!({ "status": "completed", "kind": "compaction", "outcome": "compacted" })
            ),
            "completed"
        );
    }

    #[test]
    fn usage_limits_read_as_t3_reads_them() {
        assert!(is_usage_limit_failure(Some("HTTP 429: quota exceeded")));
        assert!(!is_usage_limit_failure(Some("HTTP 4290 quota")));
        assert!(!is_usage_limit_failure(Some("HTTP 429 slow down")));
        assert!(!is_usage_limit_failure(None));
        let usage = json!({ "observedAtMs": 1_000, "tier": "Pro ", "window": { "usedPercent": 100.0, "windowDurationMins": 300, "resetsAtMs": 9_000 },
            "weekly": { "usedPercent": 40.0, "resetsAtMs": 50_000 } });
        let limits = usage_to_limits(&usage).unwrap();
        assert_eq!(limits.windows.len(), 2);
        assert_eq!(limits.windows[1].window_duration_mins, Some(10080));
        assert_eq!(limits.plan.as_deref(), Some("Pro"));
        // Only the exhausted window counts, plus the refusal's own times; the latest future wins.
        assert_eq!(
            usage_limit_reset_at(Some(&usage), 2_000, None, None),
            Some(9_000)
        );
        assert_eq!(
            usage_limit_reset_at(Some(&usage), 2_000, Some(12_000), None),
            Some(12_000)
        );
        assert_eq!(
            usage_limit_reset_at(
                None,
                0,
                None,
                Some("429 quota. resets at 1970-01-01T00:00:20Z.")
            ),
            Some(20_000)
        );
        assert_eq!(usage_limit_reset_at(Some(&usage), 20_000, None, None), None);
    }

    #[test]
    fn versions_and_channels_read_as_t3_reads_them() {
        assert_eq!(
            parse_version("muse 1.4.3-R5018.1 (build)").as_deref(),
            Some("1.4.3-R5018.1")
        );
        assert_eq!(parse_version("muse 1.4.6").as_deref(), Some("1.4.6"));
        assert_eq!(parse_version("nothing here"), None);
        assert!(is_newer("1.4.3-R5018.1", "1.4.3-R5019"));
        assert!(!is_newer("1.4.3-R5019", "1.4.3-R5018.1"));
        assert!(is_newer("1.4.3-R5018.1", "1.4.3-R5018.2"));
        // A release against a plain version compares numbers only.
        assert!(is_newer("1.4.3", "1.4.4-R1"));
        assert!(!is_newer("1.4.4", "1.4.4-R9"));
        assert_eq!(
            parse_channel(r#"{"version":"1.4.6-R5100"}"#).as_deref(),
            Some("1.4.6-R5100")
        );
        assert_eq!(parse_channel(r#"{"version":"latest"}"#), None);
        let canary = vec![("MUSE_CHANNEL".to_owned(), "muse-canary".to_owned())];
        assert_eq!(
            channel_url(&canary).as_deref(),
            Some("https://api.meta.ai/muse-code/channels/muse-canary")
        );
        assert_eq!(
            channel_url(&[("MUSE_CHANNEL".into(), "other".into())]),
            None
        );
        assert!(
            update_env(Some("muse-canary"))
                .iter()
                .any(|(k, v)| k == "MUSE_SYNC_UPDATE" && v == "1")
        );
    }

    #[test]
    fn frames_and_errors() {
        let e = WireError::from_frame(
            &json!({ "error": { "code": -32001, "message": "busy", "data": { "kind": "overloaded" } } }),
        );
        assert!(e.retryable());
        assert!(
            !WireError {
                code: -32001,
                kind: "other".into(),
                message: String::new()
            }
            .retryable()
        );
        assert!(
            WireError {
                code: 1,
                kind: "sessionNotFound".into(),
                message: String::new()
            }
            .session_missing()
        );
        assert!(is_response(&json!({ "id": 1, "result": {} })));
        assert!(!is_response(
            &json!({ "id": 1, "method": "approval/request" })
        ));
        assert_eq!(with_command_id(json!({ "a": 1 }), "c")["commandId"], "c");
        assert!(
            check_initialize(&json!({ "schema": { "version": 1, "fingerprint": "sha256:x" } }))
                .is_ok()
        );
        assert!(
            check_initialize(&json!({ "schema": { "version": 2, "fingerprint": "x" } })).is_err()
        );
    }

    #[test]
    fn the_process_never_inherits_the_api_key_and_never_self_updates() {
        let env = vec![("OTHER".to_owned(), "1".to_owned())];
        let cmd = command(
            Path::new("muse"),
            &["--profile".to_owned(), "work".to_owned()],
            &env,
            Path::new("."),
            &serve_args(false, false, false),
        );
        let std = cmd.as_std();
        let envs: Vec<_> = std
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        // Removed first; a provider setting of its own name would come after and win.
        assert!(envs.contains(&("META_API_KEY".to_owned(), None)));
        assert!(envs.contains(&("MUSE_NO_AUTO_UPDATE".to_owned(), Some("1".to_owned()))));
        assert!(envs.contains(&("OTHER".to_owned(), Some("1".to_owned()))));
        let args: Vec<String> = std
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["--profile", "work", "serve", "--trust-workspace"]);
    }

    #[test]
    fn a_fetch_of_several_pages_names_them() {
        let item = json!({ "kind": "toolCall", "tool": "web_fetch", "status": "completed",
            "args": json!({ "urls": ["https://a.dev/x?token=s3cret", "http://b.dev/y", "file:///etc/passwd", 4] }).to_string() });
        let (name, input, ..) = tool_view(&item, false);
        assert_eq!(name, "WebFetch");
        assert_eq!(input["url"], "https://a.dev/x, http://b.dev/y");
        let one = json!({ "kind": "toolCall", "tool": "web_fetch", "status": "completed", "args": json!({ "url": "https://a.dev/x?q=1" }).to_string() });
        assert_eq!(tool_view(&one, false).1["url"], "https://a.dev/x?q=1");
    }
}
