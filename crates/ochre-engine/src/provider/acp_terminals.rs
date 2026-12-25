//! Client terminals for ACP agents that run their commands through the client (Devin; T3's
//! `clientTerminals.ts`): `terminal/create`, `output`, `wait_for_exit`, `kill` and `release`.
//! A terminal is a plain process with its output kept in memory (cut from the start at a limit,
//! on a character boundary), not one of the user's terminal panes.

use crate::process::Tie as _;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tokio::sync::{Notify, mpsc};

const MAX_LIVE: usize = 16;
const MAX_UNRELEASED: usize = 64;
const DEFAULT_LIMIT: usize = 4 * 1024 * 1024;
const MAX_LIMIT: usize = 8 * 1024 * 1024;
/// What released terminals keep for the tool rows that show their output.
const MAX_RETAINED: usize = 32;

struct Term {
    session: String,
    command_line: String,
    output: Vec<u8>,
    truncated: bool,
    limit: usize,
    /// `(exit code, signal)` once it ended.
    exit: Option<(Option<i64>, Option<String>)>,
    released: bool,
    changed: Arc<Notify>,
    kill: Arc<Notify>,
}

#[derive(Default)]
struct State {
    next: u32,
    terms: HashMap<String, Term>,
}

/// The terminals of one agent session. Clones share them.
#[derive(Clone)]
pub struct Terminals {
    state: Arc<Mutex<State>>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
    /// Devin sends shell source in `command` instead of an executable and arguments.
    shell_commands: bool,
    /// Responses that wait (`wait_for_exit`), for the session to write.
    late: mpsc::UnboundedSender<Value>,
}

type Refusal = (i64, String);

fn failed(message: impl Into<String>) -> Refusal {
    (-32603, message.into())
}

fn trim_front(term: &mut Term) {
    if term.output.len() > term.limit {
        let mut cut = term.output.len() - term.limit;
        // The spec cuts at a UTF-8 character boundary.
        while cut < term.output.len() && (term.output[cut] & 0b1100_0000) == 0b1000_0000 {
            cut += 1;
        }
        term.output.drain(..cut);
        term.truncated = true;
    }
}

/// How a command a signal ended is told of, as Node names it.
#[cfg(unix)]
fn signal_name(status: std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt as _;
    let number = status.signal()?;
    let known = [
        (1, "SIGHUP"),
        (2, "SIGINT"),
        (3, "SIGQUIT"),
        (6, "SIGABRT"),
        (9, "SIGKILL"),
        (11, "SIGSEGV"),
        (13, "SIGPIPE"),
        (15, "SIGTERM"),
    ];
    let name = known.iter().find(|(n, _)| *n == number);
    Some(name.map_or_else(|| format!("SIG{number}"), |(_, name)| (*name).to_owned()))
}

#[cfg(not(unix))]
fn signal_name(_: std::process::ExitStatus) -> Option<String> {
    None
}

impl Terminals {
    pub fn new(
        cwd: PathBuf,
        env: Vec<(String, String)>,
        shell_commands: bool,
        late: mpsc::UnboundedSender<Value>,
    ) -> Self {
        Self {
            state: Arc::default(),
            cwd,
            env,
            shell_commands,
            late,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The reply to a `terminal/...` request that answers at once; `wait_for_exit` answers
    /// later through the `late` channel and returns `None`.
    pub fn handle(&self, id: &Value, method: &str, params: &Value) -> Option<Value> {
        let reply = |result: Result<Value, Refusal>| {
            Some(match result {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id,
                    "error": { "code": code, "message": message } }),
            })
        };
        match method {
            "terminal/create" => reply(self.create(params)),
            "terminal/output" => reply(self.output(params)),
            "terminal/kill" => reply(self.kill(params)),
            "terminal/release" => reply(self.release(params)),
            "terminal/wait_for_exit" => match self.find(params, "terminal/wait_for_exit") {
                Ok(key) => {
                    self.wait(id.clone(), key);
                    None
                }
                Err(e) => reply(Err(e)),
            },
            _ => reply(Err((-32601, format!("Method not found: {method}")))),
        }
    }

    fn find(&self, params: &Value, operation: &str) -> Result<String, Refusal> {
        let session = params["sessionId"].as_str().unwrap_or_default();
        let terminal = params["terminalId"].as_str().unwrap_or_default();
        let state = self.lock();
        match state.terms.get(terminal) {
            Some(t) if t.session == session && !t.released => Ok(terminal.to_owned()),
            _ => Err(failed(format!(
                "ACP {operation} received an unknown terminal ID '{terminal}'."
            ))),
        }
    }

    fn command(&self, params: &Value) -> Result<tokio::process::Command, Refusal> {
        let command = params["command"].as_str().unwrap_or_default();
        if command.trim().is_empty() {
            return Err(failed("ACP terminal/create needs a command."));
        }
        let args: Vec<String> = params["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect();
        let mut cmd = if self.shell_commands && args.is_empty() {
            // Shell source: bash where there is one (Git for Windows), else the system shell.
            match which::which("bash") {
                Ok(bash) => {
                    let mut c = tokio::process::Command::new(bash);
                    c.arg("-c").arg(command);
                    c
                }
                Err(_) if cfg!(windows) => {
                    let mut c = tokio::process::Command::new("cmd");
                    c.arg("/C").arg(command);
                    c
                }
                Err(_) => {
                    let mut c = tokio::process::Command::new("sh");
                    c.arg("-c").arg(command);
                    c
                }
            }
        } else {
            let mut c = tokio::process::Command::new(command);
            c.args(&args);
            c
        };
        cmd.current_dir(
            params["cwd"]
                .as_str()
                .map_or(self.cwd.clone(), PathBuf::from),
        )
        .envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        cmd.tie();
        for e in params["env"].as_array().into_iter().flatten() {
            if let (Some(n), Some(v)) = (e["name"].as_str(), e["value"].as_str()) {
                cmd.env(n, v);
            }
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        Ok(cmd)
    }

    fn create(&self, params: &Value) -> Result<Value, Refusal> {
        {
            let state = self.lock();
            let unreleased = state.terms.values().filter(|t| !t.released).count();
            let live = state
                .terms
                .values()
                .filter(|t| !t.released && t.exit.is_none())
                .count();
            if unreleased >= MAX_UNRELEASED {
                return Err(failed(format!(
                    "ACP terminal/create exceeded the limit of {MAX_UNRELEASED} unreleased terminals."
                )));
            }
            if live >= MAX_LIVE {
                return Err(failed(format!(
                    "ACP terminal/create exceeded the limit of {MAX_LIVE} concurrent terminals."
                )));
            }
        }
        let mut cmd = self.command(params)?;
        let mut child = cmd.spawn().map_err(|e| {
            failed(format!(
                "Could not start terminal command '{}': {e}",
                params["command"].as_str().unwrap_or_default()
            ))
        })?;
        let tree = crate::process::TreeGuard::new(&child);
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let args = params["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        let command_line = format!("{} {args}", params["command"].as_str().unwrap_or_default())
            .trim()
            .to_owned();
        let limit = params["outputByteLimit"]
            .as_u64()
            .map_or(DEFAULT_LIMIT, |l| (l as usize).min(MAX_LIMIT));
        let (changed, kill) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let key = {
            let mut state = self.lock();
            state.next += 1;
            let key = format!("ochre-term-{}", state.next);
            state.terms.insert(
                key.clone(),
                Term {
                    session: params["sessionId"].as_str().unwrap_or_default().to_owned(),
                    command_line,
                    output: Vec::new(),
                    truncated: false,
                    limit,
                    exit: None,
                    released: false,
                    changed: changed.clone(),
                    kill: kill.clone(),
                },
            );
            key
        };
        let mut pumps = Vec::new();
        for pipe in [
            stdout.map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
            stderr.map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
        ]
        .into_iter()
        .flatten()
        {
            let (state, key) = (self.state.clone(), key.clone());
            pumps.push(tokio::spawn(async move {
                let mut pipe = pipe;
                let mut buf = vec![0u8; 8192];
                while let Ok(n) = pipe.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(term) = state.terms.get_mut(&key) {
                        term.output.extend_from_slice(&buf[..n]);
                        trim_front(term);
                    }
                }
            }));
        }
        let (state, key2) = (self.state.clone(), key.clone());
        tokio::spawn(async move {
            // Ends what the command started when the agent goes before it.
            let _tree = tree;
            let status = tokio::select! {
                s = child.wait() => s.ok(),
                () = kill.notified() => {
                    crate::process::end(&mut child).await;
                    child.wait().await.ok()
                }
            };
            // A background child can hold the pipes open: they get a moment to drain.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
                for p in pumps {
                    let _ = p.await;
                }
            })
            .await;
            let exit = (
                status.and_then(|s| s.code()).map(i64::from),
                status.and_then(signal_name),
            );
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(term) = state.terms.get_mut(&key2) {
                term.exit = Some(exit);
            }
            drop(state);
            changed.notify_waiters();
        });
        Ok(json!({ "terminalId": key }))
    }

    fn output(&self, params: &Value) -> Result<Value, Refusal> {
        let key = self.find(params, "terminal/output")?;
        Ok(self.snapshot_value(&key))
    }

    fn snapshot_value(&self, key: &str) -> Value {
        let state = self.lock();
        let Some(term) = state.terms.get(key) else {
            return json!({ "output": "", "truncated": false });
        };
        let mut v = json!({ "output": String::from_utf8_lossy(&term.output),
                            "truncated": term.truncated });
        if let Some((code, signal)) = &term.exit {
            v["exitStatus"] = json!({ "exitCode": code, "signal": signal });
        }
        v
    }

    fn kill(&self, params: &Value) -> Result<Value, Refusal> {
        let key = self.find(params, "terminal/kill")?;
        if let Some(term) = self.lock().terms.get(&key) {
            term.kill.notify_one();
        }
        Ok(json!({}))
    }

    fn release(&self, params: &Value) -> Result<Value, Refusal> {
        let key = self.find(params, "terminal/release")?;
        let mut state = self.lock();
        if let Some(term) = state.terms.get_mut(&key) {
            term.released = true;
            if term.exit.is_none() {
                term.kill.notify_one();
            }
        }
        // A released terminal's output stays for its tool row, to a limit.
        let mut released: Vec<String> = state
            .terms
            .iter()
            .filter(|(_, t)| t.released)
            .map(|(k, _)| k.clone())
            .collect();
        released.sort_by_key(|k| {
            k.trim_start_matches("ochre-term-")
                .parse::<u32>()
                .unwrap_or(0)
        });
        while released.len() > MAX_RETAINED {
            let old = released.remove(0);
            state.terms.remove(&old);
        }
        Ok(json!({}))
    }

    fn wait(&self, id: Value, key: String) {
        let (state, late) = (self.state.clone(), self.late.clone());
        tokio::spawn(async move {
            let changed = {
                let state = state.lock().unwrap_or_else(|e| e.into_inner());
                match state.terms.get(&key) {
                    Some(t) => t.changed.clone(),
                    None => return,
                }
            };
            loop {
                // Registered before the exit is looked at, so one in between is not lost.
                let notified = changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let exit = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .terms
                    .get(&key)
                    .map(|t| t.exit.clone());
                match exit {
                    None => return,
                    Some(Some((code, signal))) => {
                        let _ = late.send(json!({ "jsonrpc": "2.0", "id": id,
                            "result": { "exitCode": code, "signal": signal } }));
                        return;
                    }
                    Some(None) => notified.await,
                }
            }
        });
    }

    /// The output a terminal holds, for the tool row that embeds it (kept after release).
    pub fn snapshot(&self, terminal: &str) -> Option<(String, String)> {
        let state = self.lock();
        let term = state.terms.get(terminal)?;
        Some((
            term.command_line.clone(),
            String::from_utf8_lossy(&term.output).into_owned(),
        ))
    }

    /// Ends every running terminal (the session is over).
    pub fn kill_all(&self) {
        for term in self.lock().terms.values() {
            if term.exit.is_none() {
                term.kill.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn terminals() -> (Terminals, mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Terminals::new(std::env::temp_dir(), vec![], true, tx), rx)
    }

    fn call(t: &Terminals, method: &str, params: Value) -> Value {
        t.handle(&json!(1), method, &params).expect("an answer")
    }

    #[tokio::test]
    async fn a_shell_command_runs_and_its_output_and_exit_are_read() {
        let (t, mut late) = terminals();
        let made = call(
            &t,
            "terminal/create",
            json!({ "sessionId": "s", "command": "echo hello-terminal" }),
        );
        let id = made["result"]["terminalId"].as_str().unwrap().to_owned();
        let params = json!({ "sessionId": "s", "terminalId": id });
        assert!(
            t.handle(&json!(9), "terminal/wait_for_exit", &params)
                .is_none()
        );
        let waited = tokio::time::timeout(std::time::Duration::from_secs(20), late.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(waited["id"], 9);
        assert_eq!(waited["result"]["exitCode"], 0);
        let out = call(&t, "terminal/output", params.clone());
        assert!(
            out["result"]["output"]
                .as_str()
                .unwrap()
                .contains("hello-terminal")
        );
        assert_eq!(out["result"]["exitStatus"]["exitCode"], 0);
        // The row keeps the output after release; the terminal is gone for the agent.
        call(&t, "terminal/release", params.clone());
        assert!(t.snapshot(&id).unwrap().1.contains("hello-terminal"));
        assert!(call(&t, "terminal/output", params)["error"].is_object());
    }

    #[tokio::test]
    async fn a_running_terminal_can_be_killed_and_a_wrong_session_is_refused() {
        let (t, mut late) = terminals();
        let sleeper = if cfg!(windows) {
            "ping -n 30 127.0.0.1"
        } else {
            "sleep 30"
        };
        let made = call(
            &t,
            "terminal/create",
            json!({ "sessionId": "s", "command": sleeper }),
        );
        let id = made["result"]["terminalId"].as_str().unwrap();
        let other = json!({ "sessionId": "other", "terminalId": id });
        assert!(call(&t, "terminal/kill", other)["error"].is_object());
        let params = json!({ "sessionId": "s", "terminalId": id });
        assert!(
            t.handle(&json!(2), "terminal/wait_for_exit", &params)
                .is_none()
        );
        call(&t, "terminal/kill", params);
        let waited = tokio::time::timeout(std::time::Duration::from_secs(20), late.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(waited["id"], 2);
    }

    #[test]
    fn output_is_cut_from_the_start_on_a_character_boundary() {
        let mut term = Term {
            session: String::new(),
            command_line: String::new(),
            output: "\u{e9}\u{e9}\u{e9}\u{e9}".as_bytes().to_vec(),
            truncated: false,
            limit: 5,
            exit: None,
            released: false,
            changed: Arc::new(Notify::new()),
            kill: Arc::new(Notify::new()),
        };
        trim_front(&mut term);
        assert!(term.truncated);
        assert_eq!(String::from_utf8(term.output).unwrap(), "\u{e9}\u{e9}");
    }
}
