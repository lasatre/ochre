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
}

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
            let outcome = tokio::time::timeout(
                FLOW_TIMEOUT,
                ochre.run_sign_in(&target, &chosen, generation),
            )
            .await
            .unwrap_or_else(|_| Err("Sign-in expired. Start again.".into()));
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
                        e.state.message = Some("Sign-in complete.".into());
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
                        let AgentAsk::Url(message, url) = ask;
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
            e.state.phase = Phase::Cancelled;
            e.state.message = Some("Sign-in cancelled.".into());
            e.state.interaction = Interaction::None;
        });
    }

    /// Signs out (an agent that advertises `logout`), and forgets the confirmation.
    pub async fn sign_out(&self, target: &Target) -> Result<(), OchreError> {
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
