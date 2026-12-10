//! Signing in to ACP agents (T3's `provider-acp-registry` `auth.ts` and the provider auth flow):
//! the agent lists its sign-in methods at `initialize`; an agent-run method is `authenticate`d
//! (opening a browser link the agent hands over through a URL elicitation), a terminal method
//! runs the agent's login command in a terminal, and a credentials method reads environment
//! variables. Every sign-in ends by opening a session, which proves it worked.
//!
//! The built-in CLIs (Kiro, Grok, fx, Claude Code) sign in with their own login command in the
//! same terminal.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ochre_core::{CommandError, ProviderKind};
use ochre_terminal::{SpawnOptions, Terminal};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::{Ochre, OchreError, Update};

const FLOW_TIMEOUT: Duration = Duration::from_secs(300);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// How a method signs in (T3's `ProviderAuthMethod.type`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthKind {
    /// The agent signs in itself, perhaps through a browser link it hands over.
    Agent,
    /// The agent's login command, run in a terminal.
    Terminal {
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    /// Environment variables the user sets on the agent.
    Credentials {
        vars: Vec<String>,
        link: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: AuthKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Starting,
    Waiting,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
}

/// What the sign-in waits on from the user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Interaction {
    #[default]
    None,
    /// The login terminal ([`Ochre::auth_terminal`]).
    Terminal,
    /// A link to open in the browser.
    Browser { url: String, message: String },
    /// A Google sign-in link, and a field for the code its page shows (Antigravity).
    Code { url: String, message: String },
}

/// A provider's sign-in, as the setup screen shows it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct AuthState {
    pub phase: Phase,
    pub message: Option<String>,
    /// `None` until discovered.
    pub methods: Option<Vec<AuthMethod>>,
    pub discovering: bool,
    pub interaction: Interaction,
    /// A sign-in finished here and nothing about the launch changed since.
    pub signed_in: bool,
    pub can_logout: bool,
    /// The agent lists its own sessions (`sessionCapabilities.list`).
    pub can_list_sessions: bool,
}

impl AuthState {
    pub fn active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Starting | Phase::Waiting | Phase::Verifying
        )
    }
}

#[derive(Default)]
pub(crate) struct Entry {
    state: AuthState,
    terminal: Option<Arc<Terminal>>,
    /// Bumped by cancel; a flow ends when the generation it started with is gone.
    generation: u64,
    browser: Option<tokio::sync::oneshot::Sender<bool>>,
    /// The code a code sign-in waits for; `None` cancels it.
    code: Option<tokio::sync::oneshot::Sender<Option<String>>>,
    /// The pending Google link's `state`, which a pasted callback URL must carry.
    code_state: Option<String>,
}

pub(crate) type Flows = std::sync::Mutex<HashMap<String, Entry>>;

/// Who signs in: an added ACP agent, or a built-in CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Agent(String),
    Builtin(ProviderKind),
}

impl Target {
    pub fn key(&self) -> String {
        match self {
            Target::Agent(id) => format!("acp:{id}"),
            Target::Builtin(kind) => format!("{kind:?}"),
        }
    }
}

/// The login command of a built-in CLI.
fn builtin_login(kind: ProviderKind) -> Option<(&'static str, Vec<&'static str>)> {
    match kind {
        ProviderKind::Kiro => Some(("Sign in with kiro-cli login", vec!["login"])),
        ProviderKind::Grok => Some(("Sign in with grok login", vec!["login"])),
        ProviderKind::Fx => Some(("Sign in with fx login", vec!["login"])),
        ProviderKind::ClaudeCode => Some(("Sign in with claude auth login", vec!["auth", "login"])),
        ProviderKind::Codex => Some(("Sign in with codex login", vec!["login"])),
        _ => None,
    }
}

/// `initialize`'s `authMethods`, ACP v1 and v2 shapes (T3's `normalizeAcpRegistryAuthMethods`).
pub fn parse_methods(init: &Value) -> Vec<AuthMethod> {
    init["authMethods"]
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter_map(|m| {
            let id = m["id"].as_str().or(m["methodId"].as_str())?.trim();
            if id.is_empty() || id.len() > 128 {
                return None;
            }
            let kind = match m["type"].as_str() {
                Some("terminal") => AuthKind::Terminal {
                    args: m["args"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|a| a.as_str().map(str::to_owned))
                        .collect(),
                    env: match &m["env"] {
                        Value::Object(o) => o
                            .iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                            .collect(),
                        Value::Array(a) => a
                            .iter()
                            .filter_map(|e| {
                                Some((
                                    e["name"].as_str()?.to_owned(),
                                    e["value"].as_str()?.to_owned(),
                                ))
                            })
                            .collect(),
                        _ => BTreeMap::new(),
                    },
                },
                Some("env_var") => AuthKind::Credentials {
                    vars: m["vars"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(16)
                        .filter_map(|v| v["name"].as_str().map(str::to_owned))
                        .collect(),
                    link: m["link"]
                        .as_str()
                        .filter(|l| {
                            (l.starts_with("https://") || l.starts_with("http://"))
                                && l.len() <= 2048
                        })
                        .map(str::to_owned),
                },
                _ => AuthKind::Agent,
            };
            Some(AuthMethod {
                id: id.to_owned(),
                name: m["name"].as_str().unwrap_or(id).to_owned(),
                description: m["description"].as_str().map(str::to_owned),
                kind,
            })
        })
        .collect()
}

/// A session/new refusal that means "not signed in" (T3's `-32000` or the wording).
pub fn is_auth_error(code: i64, message: &str) -> bool {
    if code == -32000 {
        return true;
    }
    let m = message.to_lowercase();
    [
        "authenticat",
        "credential",
        "log in",
        "login",
        "log-in",
        "sign in",
    ]
    .iter()
    .any(|w| m.contains(w))
}

/// A short-lived ACP connection for discovery, sign-in, sign-out and session management.
pub(crate) struct Conn {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    next: i64,
    /// Notifications that came in while a request was out (a `session/load` replay).
    notes: Vec<Value>,
    stderr: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

/// What the agent asked of the client while a request was out.
pub(crate) enum AgentAsk {
    /// A URL elicitation: (message, url).
    Url(String, String),
    /// A sign-in link the agent printed instead of opening it (Antigravity); nothing answers.
    Link(String),
}

/// Antigravity's printed sign-in link.
const AGY_LINK_PREFIX: &str = "Open the following link to authenticate the ACP server:";

impl Conn {
    pub(crate) fn spawn(
        binary: &Path,
        args: &[String],
        env: &[(String, String)],
        cwd: &Path,
    ) -> Result<Conn, String> {
        Self::spawn_clean(binary, args, env, &[], cwd)
    }

    /// [`Conn::spawn`] with `remove` cleared from the inherited environment first.
    pub(crate) fn spawn_clean(
        binary: &Path,
        args: &[String],
        env: &[(String, String)],
        remove: &[String],
        cwd: &Path,
    ) -> Result<Conn, String> {
        let mut cmd = tokio::process::Command::new(binary);
        for k in remove {
            cmd.env_remove(k);
        }
        cmd.args(args)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Could not start the agent ({}): {e}", binary.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        if let Some(err) = child.stderr.take() {
            let tail = stderr.clone();
            tokio::spawn(async move {
                let mut lines = tokio::io::BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut t) = tail.lock() {
                        if t.len() == 40 {
                            t.pop_front();
                        }
                        t.push_back(line);
                    }
                }
            });
        }
        Ok(Conn {
            child,
            stdin,
            lines: tokio::io::BufReader::new(stdout).lines(),
            next: 1,
            notes: vec![],
            stderr,
        })
    }

    async fn write(&mut self, v: &Value) -> Result<(), String> {
        self.stdin
            .write_all(format!("{v}\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        self.stdin.flush().await.map_err(|e| e.to_string())
    }

    /// Sends a request and waits for its answer: `Ok(result)` or `Err((code, message))`. Agent
    /// requests in between go to `ask` (its answer is sent back); others get -32601.
    pub(crate) async fn request<F, Fut>(
        &mut self,
        method: &str,
        params: Value,
        mut ask: F,
    ) -> Result<Value, (i64, String)>
    where
        F: FnMut(AgentAsk) -> Fut,
        Fut: std::future::Future<Output = Value>,
    {
        let id = self.next;
        self.next += 1;
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await
            .map_err(|e| (-1, e))?;
        loop {
            let line = match self.lines.next_line().await {
                Ok(Some(l)) => l,
                _ => return Err((-1, "The agent exited.".into())),
            };
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                if let Some(url) = line.trim().strip_prefix(AGY_LINK_PREFIX).map(str::trim)
                    && url.starts_with("https://")
                    && url.len() <= 16_384
                {
                    let _ = ask(AgentAsk::Link(url.to_owned())).await;
                }
                continue;
            };
            if v["method"].is_string() && v["id"].is_null() {
                if self.notes.len() < 100_000 {
                    self.notes.push(v);
                }
                continue;
            }
            if v["method"].is_string() && !v["id"].is_null() {
                let m = v["method"].as_str().unwrap_or_default();
                let p = &v["params"];
                let reply = if matches!(
                    m,
                    "elicitation/create" | "session/elicitation" | "_session/elicitation"
                ) && p["mode"] == "url"
                    && let Some(url) = p["url"].as_str().filter(|u| {
                        (u.starts_with("https://") || u.starts_with("http://")) && u.len() <= 2048
                    }) {
                    let message = p["message"].as_str().unwrap_or_default().to_owned();
                    let result = ask(AgentAsk::Url(message, url.to_owned())).await;
                    json!({ "jsonrpc": "2.0", "id": v["id"], "result": result })
                } else if m.contains("elicitation") {
                    json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "action": "decline" } })
                } else {
                    json!({ "jsonrpc": "2.0", "id": v["id"], "error": { "code": -32601, "message": "method not found" } })
                };
                let _ = self.write(&reply).await;
                continue;
            }
            if v["id"].as_i64() == Some(id) || v["id"].as_str() == Some(&id.to_string()) {
                if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                    return Err((
                        e["code"].as_i64().unwrap_or(0),
                        e["message"]
                            .as_str()
                            .unwrap_or("The agent refused.")
                            .to_owned(),
                    ));
                }
                return Ok(v["result"].clone());
            }
        }
    }

    /// `initialize` as a client that can show a login terminal and open browser links.
    pub(crate) async fn initialize(&mut self) -> Result<Value, (i64, String)> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "auth": { "terminal": true },
                    "elicitation": { "url": {} },
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                },
                "clientInfo": { "name": "ochre-provider-auth", "version": env!("CARGO_PKG_VERSION") }
            }),
            |_| async { json!({ "action": "decline" }) },
        )
        .await
    }

    /// The last lines the agent wrote to stderr.
    pub(crate) fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    pub(crate) fn take_notes(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.notes)
    }

    pub(crate) async fn close(mut self) {
        let _ = self.child.kill().await;
    }
}

fn auth_dir(home: &Path) -> PathBuf {
    home.join("acp-registry").join("auth")
}

impl Ochre {
    fn flows(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.inner
            .acp_auth
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn auth_changed(&self, key: &str) {
        let _ = self.inner.updates.send(Update::AcpAuth(key.to_owned()));
    }

    pub(crate) fn set_auth(&self, key: &str, f: impl FnOnce(&mut Entry)) {
        f(self.flows().entry(key.to_owned()).or_default());
        self.auth_changed(key);
    }

    /// What launching the target looks like, for the confirmation's binding.
    fn auth_binding(&self, target: &Target) -> String {
        let spec = match target {
            Target::Agent(id) => self.launch_spec_for(ProviderKind::Acp, Some(id)),
            Target::Builtin(kind) => self.launch_spec_for(*kind, None),
        };
        let mut env = spec.env.clone();
        env.sort();
        let text = format!(
            "{}\0{:?}\0{:?}\0{:?}\0{:?}",
            spec.binary.display(),
            spec.args,
            env,
            spec.auth_method,
            std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        );
        crate::acp_registry::sha256_hex(text.as_bytes())
    }

    fn confirmation_path(&self, target: &Target) -> PathBuf {
        let key = crate::acp_registry::sha256_hex(target.key().as_bytes());
        auth_dir(&self.inner.config.home).join(format!("{}.json", &key[..32]))
    }

    /// A sign-in finished for this launch and was not signed out since (T3's persisted
    /// confirmation; any change to the launch forgets it).
    pub fn auth_confirmed(&self, target: &Target) -> bool {
        std::fs::read(self.confirmation_path(target))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| {
                v["authenticated"] == true && v["binding"] == self.auth_binding(target)
            })
    }

    pub(crate) fn set_confirmed(&self, target: &Target, authenticated: bool) {
        let path = self.confirmation_path(target);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(
            path,
            json!({ "binding": self.auth_binding(target), "authenticated": authenticated })
                .to_string(),
        );
    }

    /// The target's sign-in as the setup screen shows it.
    pub fn auth_state(&self, target: &Target) -> AuthState {
        let mut state = self
            .flows()
            .get(&target.key())
            .map(|e| e.state.clone())
            .unwrap_or_default();
        if *target == Target::Builtin(ProviderKind::Antigravity) {
            let method = self.settings().antigravity.auth_method;
            state.methods = Some(vec![AuthMethod {
                name: crate::antigravity::AUTH_METHODS
                    .iter()
                    .find(|(id, _)| *id == method)
                    .map_or("Google account", |(_, label)| label)
                    .to_owned(),
                id: method,
                description: None,
                kind: AuthKind::Agent,
            }]);
            state.can_logout = true;
        }
        if let Target::Builtin(kind) = target
            && state.methods.is_none()
        {
            state.methods = Some(
                builtin_login(*kind)
                    .map(|(name, args)| AuthMethod {
                        id: "login".into(),
                        name: name.into(),
                        description: None,
                        kind: AuthKind::Terminal {
                            args: args.into_iter().map(str::to_owned).collect(),
                            env: BTreeMap::new(),
                        },
                    })
                    .into_iter()
                    .collect(),
            );
        }
        state.signed_in = state.signed_in || self.auth_confirmed(target);
        state
    }

    /// The login terminal of a running terminal sign-in.
    pub fn auth_terminal(&self, target: &Target) -> Option<Arc<Terminal>> {
        self.flows().get(&target.key())?.terminal.clone()
    }

    /// Asks an added agent for its sign-in methods (once; `refresh` asks again).
    pub fn discover_auth(&self, id: &str, refresh: bool) {
        let target = Target::Agent(id.to_owned());
        let key = target.key();
        {
            let mut flows = self.flows();
            let e = flows.entry(key.clone()).or_default();
            if e.state.discovering || (e.state.methods.is_some() && !refresh) {
                return;
            }
            e.state.discovering = true;
        }
        self.auth_changed(&key);
        let ochre = self.clone();
        let id = id.to_owned();
        self.inner.runtime.spawn(async move {
            let spec = ochre.launch_spec_for(ProviderKind::Acp, Some(&id));
            let found = async {
                if let Some(e) = spec.error {
                    return Err(e);
                }
                let mut conn = Conn::spawn(
                    &spec.binary,
                    &spec.args,
                    &spec.env,
                    &ochre.inner.config.home,
                )?;
                let init = tokio::time::timeout(DISCOVERY_TIMEOUT, conn.initialize())
                    .await
                    .map_err(|_| {
                        "The ACP agent did not advertise sign-in methods in time.".to_owned()
                    })?
                    .map_err(|(_, m)| m)?;
                conn.close().await;
                Ok((
                    parse_methods(&init),
                    !init["agentCapabilities"]["auth"]["logout"].is_null(),
                    !init["agentCapabilities"]["sessionCapabilities"]["list"].is_null(),
                ))
            }
            .await;
            ochre.set_auth(&key, |e| {
                e.state.discovering = false;
                match found {
                    Ok((methods, logout, list)) => {
                        e.state.methods = Some(methods);
                        e.state.can_logout = logout;
                        e.state.can_list_sessions = list;
                    }
                    Err(m) => {
                        e.state.methods = Some(vec![]);
                        e.state.message = Some(m);
                    }
                }
            });
        });
    }

    /// Starts signing in with `method` (or the agent's default: the setting, else the first).
    pub fn start_sign_in(&self, target: Target, method: Option<String>) -> Result<(), OchreError> {
        let state = self.auth_state(&target);
        if state.active() {
            return Ok(());
        }
        let (spec_enabled, spec) = match &target {
            Target::Agent(id) => {
                let s = self.launch_spec_for(ProviderKind::Acp, Some(id));
                (s.enabled, s)
            }
            Target::Builtin(kind) => {
                let s = self.launch_spec_for(*kind, None);
                (s.enabled, s)
            }
        };
        if let Some(e) = &spec.error {
            return Err(CommandError::Invalid(e.clone()).into());
        }
        if !spec_enabled {
            return Err(
                CommandError::Invalid("Enable this provider before signing in.".into()).into(),
            );
        }
        let methods = state.methods.clone().unwrap_or_default();
        let chosen = method
            .or(spec.auth_method.clone())
            .and_then(|m| methods.iter().find(|x| x.id == m).cloned())
            .or_else(|| methods.first().cloned())
            .ok_or_else(|| {
                CommandError::Invalid("The provider did not advertise this sign-in method.".into())
            })?;
        let key = target.key();
        let generation = {
            let mut flows = self.flows();
            let e = flows.entry(key.clone()).or_default();
            e.generation += 1;
            e.state.phase = Phase::Starting;
            e.state.message = Some("Starting sign-in…".into());
            e.state.interaction = Interaction::None;
            e.terminal = None;
            e.generation
        };
        self.auth_changed(&key);
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            let antigravity = target == Target::Builtin(ProviderKind::Antigravity);
            let outcome = tokio::time::timeout(
                FLOW_TIMEOUT,
                ochre.run_sign_in(&target, &chosen, generation),
            )
            .await
            .unwrap_or_else(|_| {
                Err(if antigravity {
                    "Google sign-in expired. Start sign-in again.".into()
                } else {
                    "Sign-in expired. Start again.".into()
                })
            });
            if ochre.flows().get(&key).map(|e| e.generation) != Some(generation) {
                return;
            }
            if outcome.is_ok() {
                ochre.set_confirmed(&target, true);
            }
            ochre.set_auth(&key, |e| {
                if let Some(t) = e.terminal.take() {
                    t.kill();
                }
                e.state.interaction = Interaction::None;
                match outcome {
                    Ok(()) => {
                        e.state.phase = Phase::Succeeded;
                        e.state.message = Some(
                            if !antigravity {
                                "Sign-in complete."
                            } else if crate::antigravity::browser_method(&chosen.id) {
                                "Signed in with Google."
                            } else {
                                "Connected to Antigravity."
                            }
                            .into(),
                        );
                        e.state.signed_in = true;
                    }
                    Err(m) => {
                        e.state.phase = Phase::Failed;
                        e.state.message = Some(m);
                    }
                }
            });
            // The models and status come from a signed-in session now.
            if let Target::Agent(id) = &target {
                ochre.forget_acp_catalog(id);
            }
            if antigravity {
                ochre.forget_antigravity_catalog();
                ochre.provider_status(ProviderKind::Antigravity, true).await;
            }
        });
        Ok(())
    }

    fn still(&self, key: &str, generation: u64) -> bool {
        self.flows().get(key).map(|e| e.generation) == Some(generation)
    }

    async fn run_sign_in(
        &self,
        target: &Target,
        method: &AuthMethod,
        generation: u64,
    ) -> Result<(), String> {
        let key = target.key();
        let spec = match target {
            Target::Agent(id) => self.launch_spec_for(ProviderKind::Acp, Some(id)),
            Target::Builtin(kind) => self.launch_spec_for(*kind, None),
        };
        let home = self.inner.config.home.clone();
        if *target == Target::Builtin(ProviderKind::Antigravity) {
            return self.antigravity_sign_in(&spec, method, generation).await;
        }
        match &method.kind {
            AuthKind::Terminal { args, env } => {
                let mut all_args = match target {
                    // A built-in CLI's login is its own command, not its ACP launch.
                    Target::Builtin(_) => vec![],
                    Target::Agent(_) => spec.args.clone(),
                };
                all_args.extend(args.iter().cloned());
                let mut all_env: HashMap<String, String> = spec.env.iter().cloned().collect();
                all_env.extend(env.clone());
                let (shell, shell_args) = {
                    let b = spec.binary.display().to_string();
                    let lower = b.to_lowercase();
                    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
                        let mut a = vec!["/d".to_owned(), "/c".to_owned(), b];
                        a.extend(all_args);
                        ("cmd.exe".to_owned(), a)
                    } else {
                        (b, all_args)
                    }
                };
                let wake_key = key.clone();
                let updates = self.inner.updates.clone();
                let terminal = Terminal::spawn(SpawnOptions {
                    cwd: home.clone(),
                    shell: Some(shell),
                    args: shell_args,
                    env: all_env,
                    cols: 80,
                    rows: 24,
                    waker: Box::new(move || {
                        let _ = updates.send(Update::AcpAuth(wake_key.clone()));
                    }),
                    ..Default::default()
                })
                .map_err(|_| "Could not open the provider sign-in terminal.".to_owned())?;
                let terminal = Arc::new(terminal);
                self.set_auth(&key, |e| {
                    e.terminal = Some(terminal.clone());
                    e.state.phase = Phase::Waiting;
                    e.state.message = Some("Complete sign-in in the terminal below.".into());
                    e.state.interaction = Interaction::Terminal;
                });
                let code = loop {
                    if !self.still(&key, generation) {
                        terminal.kill();
                        return Err("Sign-in cancelled.".into());
                    }
                    if let Some(code) = terminal.exit_status() {
                        break code;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                };
                if code != 0 {
                    let tail: Vec<String> = terminal
                        .snapshot()
                        .text()
                        .lines()
                        .map(str::trim_end)
                        .filter(|l| !l.is_empty())
                        .map(str::to_owned)
                        .collect();
                    let last = tail[tail.len().saturating_sub(5)..].join("\n");
                    let last: String = last.chars().take(500).collect();
                    return Err(format!(
                        "The provider login command did not finish successfully.{}",
                        if last.is_empty() {
                            String::new()
                        } else {
                            format!("\n{last}")
                        }
                    ));
                }
                self.set_auth(&key, |e| {
                    e.state.phase = Phase::Verifying;
                    e.state.message = Some("Checking your account…".into());
                    e.state.interaction = Interaction::None;
                });
                self.verify(target, &spec, None, generation)
                    .await
                    .map_err(|_| {
                        "The provider could not create a session after terminal sign-in.".into()
                    })
            }
            AuthKind::Agent => self
                .verify(target, &spec, Some(method.id.clone()), generation)
                .await
                .map_err(|e| {
                    e.unwrap_or_else(|| {
                        "The provider could not create a session after sign-in.".into()
                    })
                }),
            AuthKind::Credentials { vars, .. } => {
                self.set_auth(&key, |e| {
                    e.state.phase = Phase::Verifying;
                    e.state.message = Some("Checking your account…".into());
                });
                self.verify(target, &spec, None, generation).await.map_err(|_| {
                    format!(
                        "Set {} under this instance's environment variables in provider settings, then sign in again.",
                        vars.join(", ")
                    )
                })
            }
        }
    }

    /// Opens a session (after `authenticate` with `method`, for agent methods): the proof a
    /// sign-in worked. A built-in CLI is checked with its status command instead.
    async fn verify(
        &self,
        target: &Target,
        spec: &super::LaunchSpec,
        method: Option<String>,
        generation: u64,
    ) -> Result<(), Option<String>> {
        let key = target.key();
        if let Target::Builtin(kind) = target {
            return match crate::provider::sign_in_check(*kind, &spec.binary, &spec.env).await {
                None => {
                    self.provider_status(*kind, true).await;
                    Ok(())
                }
                Some(m) => Err(Some(m)),
            };
        }
        let mut conn = Conn::spawn_clean(
            &spec.binary,
            &spec.args,
            &spec.env,
            &spec.env_remove,
            &self.inner.config.home,
        )
        .map_err(Some)?;
        let init = conn.initialize().await.map_err(|(_, m)| Some(m))?;
        if let Some(method) = method {
            self.set_auth(&key, |e| {
                e.state.phase = Phase::Waiting;
                e.state.message = Some("Finish signing in in your browser.".into());
            });
            let ochre = self.clone();
            let ask_key = key.clone();
            let result = conn
                .request("authenticate", json!({ "methodId": method }), move |ask| {
                    let ochre = ochre.clone();
                    let key = ask_key.clone();
                    async move {
                        let (message, url) = match ask {
                            AgentAsk::Url(message, url) => (message, url),
                            // Shown; the agent goes on by itself (a loopback callback).
                            AgentAsk::Link(url) => {
                                ochre.set_auth(&key, |e| {
                                    e.state.interaction = Interaction::Browser {
                                        url,
                                        message: "Open the Google sign-in link.".into(),
                                    };
                                });
                                return Value::Null;
                            }
                        };
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        ochre.set_auth(&key, |e| {
                            e.browser = Some(tx);
                            e.state.interaction = Interaction::Browser { url, message };
                        });
                        let accepted = rx.await.unwrap_or(false);
                        ochre.set_auth(&key, |e| e.state.interaction = Interaction::None);
                        json!({ "action": if accepted { "accept" } else { "decline" } })
                    }
                })
                .await;
            if let Err((_, m)) = result {
                conn.close().await;
                return Err(Some(m));
            }
        }
        if !self.still(&key, generation) {
            conn.close().await;
            return Err(Some("Sign-in cancelled.".into()));
        }
        self.set_auth(&key, |e| {
            e.state.phase = Phase::Verifying;
            e.state.message = Some("Checking your account…".into());
            e.state.can_logout = !init["agentCapabilities"]["auth"]["logout"].is_null();
        });
        let opened = conn
            .request(
                "session/new",
                json!({ "cwd": self.inner.config.home, "mcpServers": [] }),
                |_| async { json!({ "action": "decline" }) },
            )
            .await;
        conn.close().await;
        opened.map(|_| ()).map_err(|_| None)
    }

    /// The user opened (or refused) the link a browser sign-in waits on.
    pub fn answer_sign_in_link(&self, target: &Target, accepted: bool) {
        if let Some(tx) = self
            .flows()
            .get_mut(&target.key())
            .and_then(|e| e.browser.take())
        {
            let _ = tx.send(accepted);
        }
    }

    pub fn cancel_sign_in(&self, target: &Target) {
        let key = target.key();
        self.set_auth(&key, |e| {
            e.generation += 1;
            if let Some(t) = e.terminal.take() {
                t.kill();
            }
            if let Some(tx) = e.browser.take() {
                let _ = tx.send(false);
            }
            if let Some(tx) = e.code.take() {
                let _ = tx.send(None);
            }
            e.state.phase = Phase::Cancelled;
            e.state.message = Some(if target == &Target::Builtin(ProviderKind::Antigravity) {
                "Google sign-in was cancelled.".into()
            } else {
                "Sign-in cancelled.".into()
            });
            e.state.interaction = Interaction::None;
        });
    }

    /// Signs out (an agent that advertises `logout`), and forgets the confirmation.
    pub async fn sign_out(&self, target: &Target) -> Result<(), OchreError> {
        if *target == Target::Builtin(ProviderKind::Antigravity) {
            return self.antigravity_sign_out().await;
        }
        if let Target::Agent(id) = target {
            let spec = self.launch_spec_for(ProviderKind::Acp, Some(id));
            if let Some(e) = spec.error {
                return Err(CommandError::Invalid(e).into());
            }
            let result = async {
                let mut conn = Conn::spawn_clean(
                    &spec.binary,
                    &spec.args,
                    &spec.env,
                    &spec.env_remove,
                    &self.inner.config.home,
                )?;
                let init = conn.initialize().await.map_err(|(_, m)| m)?;
                if init["agentCapabilities"]["auth"]["logout"].is_null() {
                    return Err(
                        "This ACP agent could not sign out. It may not advertise logout support."
                            .to_owned(),
                    );
                }
                let out = tokio::time::timeout(
                    Duration::from_secs(60),
                    conn.request("logout", json!({}), |_| async {
                        json!({ "action": "decline" })
                    }),
                )
                .await
                .map_err(|_| "The ACP agent did not finish signing out in time.".to_owned())?
                .map_err(|(_, m)| m);
                conn.close().await;
                out.map(|_| ())
            }
            .await;
            result.map_err(CommandError::Invalid)?;
            self.forget_acp_catalog(id);
        }
        self.set_confirmed(target, false);
        let key = target.key();
        self.set_auth(&key, |e| {
            e.state.signed_in = false;
            e.state.phase = Phase::Idle;
            e.state.message = None;
        });
        Ok(())
    }

    /// The target turned out to be signed out (a session was refused for want of a sign-in).
    pub(crate) fn forget_sign_in(&self, target: &Target, message: Option<String>) {
        self.set_confirmed(target, false);
        self.set_auth(&target.key(), |e| {
            e.state.signed_in = false;
            if message.is_some() {
                e.state.message = message;
            }
        });
    }

    /// Records what a probe session said about the sign-in: a refusal for want of one forgets
    /// the confirmation.
    pub(crate) fn note_probe_auth(&self, id: &str, code: i64, message: &str) {
        if is_auth_error(code, message) {
            let target = Target::Agent(id.to_owned());
            self.set_confirmed(&target, false);
            self.set_auth(&target.key(), |e| {
                e.state.signed_in = false;
                e.state.message = Some(message.to_owned());
            });
        }
    }
}

/// A Google link agy printed for its code sign-in: `https://accounts.google.com/o/oauth2/auth`
/// to Antigravity's callback page, with one `state`. Answers the state.
fn google_code_link(url: &str) -> Option<String> {
    if url.len() > 16_384 || url.contains(char::is_whitespace) || url.contains('#') {
        return None;
    }
    let rest = url.strip_prefix("https://accounts.google.com/o/oauth2/auth?")?;
    let params = query(rest);
    let one = |k: &str| {
        let v: Vec<&String> = params
            .iter()
            .filter(|(n, _)| n == k)
            .map(|(_, v)| v)
            .collect();
        (v.len() == 1).then(|| v[0].clone())
    };
    let state = one("state").filter(|s| !s.is_empty() && s.len() <= 512)?;
    (one("redirect_uri")? == "https://antigravity.google/oauth-callback"
        && one("response_type")? == "code")
        .then_some(state)
}

fn query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the user pasted, as agy takes it: the code alone, or the callback page's URL carrying
/// this sign-in's state and one code.
pub fn agy_login_response(pasted: &str, state: &str) -> Result<String, String> {
    let bad = || "Paste the code from the Antigravity page, or that page's full URL.".to_owned();
    let value = pasted.trim();
    let plain = !value.is_empty()
        && value.len() <= 2048
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./~-".contains(c));
    if plain {
        return Ok(value.to_owned());
    }
    if value.len() > 16_384 || value.contains(char::is_whitespace) {
        return Err(bad());
    }
    let rest = value
        .strip_prefix("https://antigravity.google/oauth-callback?")
        .ok_or_else(bad)?;
    let rest = rest.split('#').next().unwrap_or_default();
    let params = query(rest);
    let all = |k: &str| -> Vec<String> {
        params
            .iter()
            .filter(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .collect()
    };
    let (states, codes) = (all("state"), all("code"));
    if states.len() == 1 && states[0] == state && codes.len() == 1 && !codes[0].is_empty() {
        Ok(value.to_owned())
    } else {
        Err(bad())
    }
}

/// T3's account-facing wording for a failed Antigravity sign-in.
fn antigravity_failure(code: i64, message: &str, browser: bool, opening: bool) -> String {
    let lower = message.to_lowercase();
    if message.contains("SUBSCRIPTION_REQUIRED") {
        "Google requires an eligible Antigravity subscription for this account.".into()
    } else if lower.contains("access_denied")
        || lower.contains("denied access")
        || lower.contains("cancelled")
    {
        "Google sign-in was not approved. Start sign-in again.".into()
    } else if opening && code == -32603 {
        "Antigravity authenticated, but could not initialize a session or load models.".into()
    } else if !browser && code == -32602 {
        "Antigravity rejected the configured credentials. Check the provider settings.".into()
    } else if browser {
        "Google sign-in failed. Start sign-in again.".into()
    } else {
        "Antigravity could not authenticate with the configured credentials.".into()
    }
}

impl Ochre {
    /// Antigravity's sign-in (T3's `AntigravityAuth`): a Google account signs in through
    /// `agy … --login`, which prints a link and reads the code the callback page shows; the
    /// other methods are checked by authenticating. Each ends by opening a session.
    async fn antigravity_sign_in(
        &self,
        spec: &super::LaunchSpec,
        method: &AuthMethod,
        generation: u64,
    ) -> Result<(), String> {
        let key = Target::Builtin(ProviderKind::Antigravity).key();
        let browser = crate::antigravity::browser_method(&method.id);
        // Sessions share the profile's sign-in.
        self.stop_antigravity_sessions();
        self.prepare_antigravity();
        if !browser {
            self.set_auth(&key, |e| {
                e.state.message = Some("Checking credentials.".into())
            });
        } else {
            self.set_auth(&key, |e| {
                e.state.message = Some("Starting Google sign-in.".into())
            });
        }
        let temp =
            std::env::temp_dir().join(format!("ochre-antigravity-login-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp)
            .map_err(|_| "Could not start Antigravity sign-in.".to_owned())?;
        let result = async {
            if method.id == crate::antigravity::DEFAULT_AUTH_METHOD {
                self.antigravity_code_login(spec, &temp, generation).await?;
            }
            if !self.still(&key, generation) {
                return Err("Google sign-in was cancelled.".to_owned());
            }
            self.set_auth(&key, |e| {
                e.state.phase = Phase::Verifying;
                e.state.message = Some(if browser {
                    "Checking Antigravity access and models.".into()
                } else {
                    "Checking credentials and loading models…".into()
                });
                e.state.interaction = Interaction::None;
            });
            let mut conn =
                Conn::spawn_clean(&spec.binary, &spec.args, &spec.env, &spec.env_remove, &temp)
                    .map_err(|_| "Could not start Antigravity sign-in.".to_owned())?;
            let init = conn.initialize().await.map_err(|_| {
                "Antigravity did not respond. Its runtime may not run on this machine.".to_owned()
            })?;
            if let Some(m) = init["agentInfo"]["version"].as_str().and_then(|v| {
                crate::antigravity::version_gate(
                    v,
                    spec.binary
                        .components()
                        .any(|c| c.as_os_str() == "antigravity-acp"),
                    &spec.binary,
                )
            }) {
                conn.close().await;
                return Err(m);
            }
            let ochre = self.clone();
            let ask_key = key.clone();
            let authed = conn
                .request(
                    "authenticate",
                    json!({ "methodId": method.id }),
                    move |ask| {
                        let ochre = ochre.clone();
                        let key = ask_key.clone();
                        async move {
                            if let AgentAsk::Link(url) = ask {
                                ochre.set_auth(&key, |e| {
                                    e.state.phase = Phase::Waiting;
                                    e.state.message =
                                        Some("Finish signing in in your browser.".into());
                                    e.state.interaction = Interaction::Browser {
                                        url,
                                        message: "Open the Google sign-in link.".into(),
                                    };
                                });
                            }
                            json!({ "action": "decline" })
                        }
                    },
                )
                .await;
            if let Err((code, message)) = authed {
                conn.close().await;
                return Err(antigravity_failure(code, &message, browser, false));
            }
            self.set_auth(&key, |e| {
                e.state.phase = Phase::Verifying;
                e.state.interaction = Interaction::None;
            });
            let opened = conn
                .request(
                    "session/new",
                    json!({ "cwd": temp, "mcpServers": [] }),
                    |_| async { json!({ "action": "decline" }) },
                )
                .await;
            conn.close().await;
            opened
                .map(|_| ())
                .map_err(|(code, message)| antigravity_failure(code, &message, browser, true))
        }
        .await;
        let _ = std::fs::remove_dir_all(&temp);
        result
    }

    /// `agy acp … --login`: its Google link goes to the setup screen, the pasted code to its
    /// input; it exits 0 once Google finished.
    async fn antigravity_code_login(
        &self,
        spec: &super::LaunchSpec,
        temp: &Path,
        generation: u64,
    ) -> Result<(), String> {
        let key = Target::Builtin(ProviderKind::Antigravity).key();
        let mut cmd = tokio::process::Command::new(&spec.binary);
        // No display: agy prints the link instead of opening a browser.
        for k in spec
            .env_remove
            .iter()
            .map(String::as_str)
            .chain(["DISPLAY", "WAYLAND_DISPLAY"])
        {
            cmd.env_remove(k);
        }
        cmd.args(&spec.args)
            .arg("--login")
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(temp)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd
            .spawn()
            .map_err(|_| "Could not start Antigravity sign-in.".to_owned())?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or("Could not start Antigravity sign-in.")?;
        let mut lines = tokio::io::BufReader::new(
            child
                .stdout
                .take()
                .ok_or("Could not start Antigravity sign-in.")?,
        )
        .lines();
        // The link, with a hint when the runtime is slow to start.
        let started = std::time::Instant::now();
        let url = loop {
            let next = tokio::time::timeout(Duration::from_secs(1), lines.next_line()).await;
            if !self.still(&key, generation) {
                return Err("Google sign-in was cancelled.".into());
            }
            match next {
                Err(_) => {
                    if started.elapsed() >= Duration::from_secs(90) {
                        self.set_auth(&key, |e| {
                            e.state.message = Some("Antigravity has not started after 90 seconds. Its runtime may be stuck starting on this machine.".into());
                        });
                    }
                }
                Ok(Ok(Some(line))) => {
                    let line = line.trim();
                    if line.starts_with("https://accounts.google.com/") {
                        break line.to_owned();
                    }
                }
                Ok(_) => return Err("Antigravity sign-in stopped unexpectedly.".into()),
            }
        };
        let state =
            google_code_link(&url).ok_or("Antigravity returned an invalid Google sign-in link.")?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.set_auth(&key, |e| {
            e.code = Some(tx);
            e.code_state = Some(state);
            e.state.phase = Phase::Waiting;
            e.state.message = Some(
                "Open the Google sign-in link, then paste the code from the Antigravity page here."
                    .into(),
            );
            e.state.interaction = Interaction::Code {
                url,
                message: "Code from the Antigravity page".into(),
            };
        });
        // The code, or agy giving up first.
        let code = tokio::select! {
            code = rx => code.ok().flatten(),
            _ = child.wait() => return Err("Antigravity could not finish Google sign-in. Start sign-in again.".into()),
        };
        let Some(code) = code else {
            return Err("Google sign-in was cancelled.".into());
        };
        stdin
            .write_all(format!("{code}\n").as_bytes())
            .await
            .map_err(|_| "Antigravity sign-in stopped unexpectedly.".to_owned())?;
        let _ = stdin.flush().await;
        let status = child
            .wait()
            .await
            .map_err(|_| "Antigravity sign-in stopped unexpectedly.".to_owned())?;
        if status.success() {
            Ok(())
        } else {
            Err("Antigravity could not finish Google sign-in. Start sign-in again.".into())
        }
    }

    /// The code (or callback page URL) the user pasted for a code sign-in.
    pub fn submit_sign_in_code(&self, target: &Target, pasted: &str) -> Result<(), OchreError> {
        let invalid = |m: &str| -> OchreError { CommandError::Invalid(m.into()).into() };
        let mut flows = self.flows();
        let e = flows
            .get_mut(&target.key())
            .ok_or_else(|| invalid("This sign-in is no longer active in this client."))?;
        if !e.state.active() {
            return Err(invalid("This sign-in is no longer active in this client."));
        }
        let Some(state) = e.code_state.clone() else {
            return Err(invalid(
                "Wait for the Google sign-in link before you send a code.",
            ));
        };
        let Some(tx) = e.code.take() else {
            return Err(invalid(
                "The sign-in response was already sent. Wait for Google to finish.",
            ));
        };
        let response = match agy_login_response(pasted, &state) {
            Ok(r) => r,
            Err(m) => {
                e.code = Some(tx);
                return Err(invalid(&m));
            }
        };
        let _ = tx.send(Some(response));
        e.state.phase = Phase::Verifying;
        e.state.message = Some("Waiting for Google to finish sign-in.".into());
        e.state.interaction = Interaction::None;
        drop(flows);
        self.auth_changed(&target.key());
        Ok(())
    }

    /// Antigravity's `logout`, in a runtime of its own; sessions sharing the sign-in stop.
    async fn antigravity_sign_out(&self) -> Result<(), OchreError> {
        let target = Target::Builtin(ProviderKind::Antigravity);
        if self.auth_state(&target).active() {
            self.cancel_sign_in(&target);
        }
        self.stop_antigravity_sessions();
        self.prepare_antigravity();
        let spec = self.launch_spec_for(ProviderKind::Antigravity, None);
        let temp =
            std::env::temp_dir().join(format!("ochre-antigravity-logout-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&temp);
        let result = tokio::time::timeout(Duration::from_secs(90), async {
            let mut conn =
                Conn::spawn_clean(&spec.binary, &spec.args, &spec.env, &spec.env_remove, &temp)
                    .map_err(|_| "Antigravity sign-out failed. Try again.".to_owned())?;
            let init = conn
                .initialize()
                .await
                .map_err(|_| "Antigravity sign-out failed. Try again.".to_owned())?;
            if init["agentCapabilities"]["auth"]["logout"].is_null() {
                conn.close().await;
                return Err(
                    "This Antigravity version does not support sign-out. Update the provider."
                        .to_owned(),
                );
            }
            let out = conn
                .request("logout", json!({}), |_| async {
                    json!({ "action": "decline" })
                })
                .await;
            conn.close().await;
            out.map(|_| ())
                .map_err(|_| "Antigravity sign-out failed. Try again.".to_owned())
        })
        .await
        .unwrap_or_else(|_| Err("Antigravity sign-out timed out.".into()));
        let _ = std::fs::remove_dir_all(&temp);
        let key = target.key();
        match result {
            Ok(()) => {
                self.set_confirmed(&target, false);
                self.forget_antigravity_catalog();
                self.set_auth(&key, |e| {
                    e.state.signed_in = false;
                    e.state.phase = Phase::Idle;
                    e.state.message = Some("Signed out of Google.".into());
                });
                self.provider_status(ProviderKind::Antigravity, true).await;
                Ok(())
            }
            Err(m) => {
                self.set_auth(&key, |e| {
                    e.state.phase = Phase::Failed;
                    e.state.message = Some(m.clone());
                });
                Err(CommandError::Invalid(m).into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn google_links_and_pasted_codes() {
        let link = "https://accounts.google.com/o/oauth2/auth?client_id=x&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&state=st1";
        assert_eq!(google_code_link(link).as_deref(), Some("st1"));
        assert_eq!(
            google_code_link(&link.replace("antigravity.google", "evil.example")),
            None
        );
        assert_eq!(google_code_link(&format!("{link}&state=two")), None);
        assert_eq!(
            agy_login_response(" 4/0Ab-c_d.e~f ", "st1").unwrap(),
            "4/0Ab-c_d.e~f"
        );
        let page = "https://antigravity.google/oauth-callback?code=abc&state=st1";
        assert_eq!(agy_login_response(page, "st1").unwrap(), page);
        assert!(
            agy_login_response(
                "https://antigravity.google/oauth-callback?code=abc&state=other",
                "st1"
            )
            .is_err()
        );
        assert!(agy_login_response("two words", "st1").is_err());
    }
}
