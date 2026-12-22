//! A scripted stand-in for `pi --mode rpc` (LF-delimited JSON on stdio), for engine tests and UI
//! work without a Pi install or a model account. It speaks the frames T3's adapter reads (see
//! `packages/provider-pi`) and keeps real session files (JSON lines, entries with `id` and
//! `parentId`), so resume, rollback and fork run against real files. It also plays Ochre's
//! extension: tool calls ask a `confirm` dialog like the permission hook, by the mode in
//! `OCHRE_PI_RUNTIME_MODE`. Each prompt picks a behavior:
//!
//! - `cmd:<command>`: a `bash` call (asks first unless full access); a decline blocks it.
//! - `write:<file>=<text>`: a `write` call that writes `<file>` in the cwd on approval.
//! - `read:<file>`: a `read` call (never asks).
//! - `select`, `confirm`, `input`, `editor`: an extension dialog (`editor` prefills `draft`; `expire`
//!   is an input with a 300 ms timeout); the reply echoes the answer.
//! - `notify`: an extension notification, then a reply. `reason`: a thinking block first.
//! - `late`: a reply, then a notification and two extension messages (one hidden) after the turn.
//! - `env`: replies with what the extension's environment held (mode, MCP URL and token, path).
//! - `fail`: the assistant message ends with an error. `reject`: Pi refuses the prompt.
//! - `hang`: waits for `abort` (ends aborted) or a steering message (echoes it, then ends).
//! - `/ochre-service-tier <id>`: the extension's command: remembers the tier, no agent run.
//! - `/compact` (the `compact` command): a compaction.
//! - the prompt-suggestion prompt (`Predict the human user's next message`): replies
//!   `OCHRE_FAKE_PI_SUGGESTION` when set (the prediction copy started with `--fork`).
//! - anything else (with `OCHRE_FAKE_PI_REPLY` set: that text): replies `echo: <prompt> [model=.. thinking=.. tier=.. turns=N]`.
//!
//! `OCHRE_FAKE_PI_LOG=<file>` appends the arguments, the environment's Ochre variables and every
//! frame it reads. `OCHRE_FAKE_PI_NO_MODELS=1` lists no model (signed out). `--version` answers
//! for provider checks (`OCHRE_FAKE_PI_VERSION` overrides it). Session files go to
//! `PI_CODING_AGENT_SESSION_DIR`, else `PI_CODING_AGENT_DIR/sessions`.

use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

fn emit(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn log(line: &str) {
    if let Some(file) = std::env::var_os("OCHRE_FAKE_PI_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn now_iso() -> String {
    chrono_free_now()
}

fn chrono_free_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{secs}")
}

fn models() -> Value {
    if std::env::var_os("OCHRE_FAKE_PI_NO_MODELS").is_some() {
        return json!([]);
    }
    json!([
        { "provider": "fake", "id": "echo", "name": "Echo", "reasoning": true,
          "contextWindow": 100000,
          "serviceTiers": [{ "id": "fast", "name": "Fast" }] },
        { "provider": "fake", "id": "plain", "name": "Plain", "contextWindow": 8000 },
    ])
}

struct Fake {
    /// The text of the last assistant message (`get_last_assistant_text`).
    last_text: String,
    rx: Receiver<String>,
    held: VecDeque<Value>,
    session: PathBuf,
    cwd: PathBuf,
    model: (String, String),
    thinking: String,
    tier: Option<String>,
    mode: String,
    next: u64,
    leaf: Option<String>,
    entries: Vec<Value>,
    ui_replies: HashMap<String, Value>,
    steers: VecDeque<String>,
    aborted: bool,
    busy: bool,
    ui: u64,
}

fn session_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PI_CODING_AGENT_SESSION_DIR") {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("PI_CODING_AGENT_DIR") {
        return PathBuf::from(d).join("sessions");
    }
    std::env::temp_dir().join("ochre-fake-pi-sessions")
}

impl Fake {
    fn new(rx: Receiver<String>, session: Option<PathBuf>) -> Self {
        let cwd = std::env::current_dir().unwrap_or_default();
        let session = session.unwrap_or_else(|| {
            let dir = session_dir();
            let _ = std::fs::create_dir_all(&dir);
            let id = format!(
                "{:x}",
                std::process::id() as u128 * 1_000_003
                    + chrono_free_now().parse::<u128>().unwrap_or(0)
            );
            dir.join(format!("{}_{id}.jsonl", now_iso()))
        });
        let mut fake = Fake {
            last_text: String::new(),
            rx,
            held: VecDeque::new(),
            cwd: cwd.clone(),
            model: ("fake".into(), "echo".into()),
            thinking: "medium".into(),
            tier: None,
            mode: std::env::var("OCHRE_PI_RUNTIME_MODE").unwrap_or_else(|_| "full-access".into()),
            next: 0,
            leaf: None,
            entries: Vec::new(),
            ui_replies: HashMap::new(),
            steers: VecDeque::new(),
            aborted: false,
            busy: false,
            ui: 0,
            session: session.clone(),
        };
        if session.is_file() {
            for line in std::fs::read_to_string(&session)
                .unwrap_or_default()
                .lines()
            {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if v["type"] != "session" {
                    fake.next += 1;
                    fake.leaf = v["id"].as_str().map(str::to_owned);
                    fake.entries.push(v);
                }
            }
        } else {
            let header = json!({ "type": "session", "version": 3, "id": "fake", "timestamp": now_iso(),
                "cwd": cwd.display().to_string() });
            let _ = std::fs::write(&session, format!("{header}\n"));
        }
        fake
    }

    fn turns(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e["message"]["role"] == "user")
            .count()
    }

    fn append(&mut self, role: &str, text: &str) -> String {
        self.next += 1;
        let id = format!("e{}", self.next);
        let entry = json!({ "type": "message", "id": id, "parentId": self.leaf, "timestamp": now_iso(),
            "message": { "role": role, "content": [{ "type": "text", "text": text }] } });
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&self.session) {
            let _ = writeln!(f, "{entry}");
        }
        self.entries.push(entry);
        self.leaf = Some(id.clone());
        id
    }

    fn respond(&self, frame: &Value, data: Value) {
        emit(
            &json!({ "type": "response", "id": frame["id"], "command": frame["type"],
            "success": true, "data": data }),
        );
    }

    fn reject(&self, frame: &Value, error: &str) {
        emit(
            &json!({ "type": "response", "id": frame["id"], "command": frame["type"],
            "success": false, "error": error }),
        );
    }

    fn model_json(&self) -> Value {
        models()
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["provider"] == self.model.0 && m["id"] == self.model.1)
            .cloned()
            .unwrap_or_else(|| json!({ "provider": self.model.0, "id": self.model.1 }))
    }

    /// The next frame, within `wait`; frames set aside come first.
    fn read(&mut self, wait: Option<Duration>) -> Option<Value> {
        if let Some(v) = self.held.pop_front() {
            return Some(v);
        }
        loop {
            let line = match wait {
                Some(w) => match self.rx.recv_timeout(w) {
                    Ok(l) => l,
                    Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                        return None;
                    }
                },
                None => self.rx.recv().ok()?,
            };
            log(&line);
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                return Some(v);
            }
        }
    }

    /// Handles one frame that arrives while a turn runs (or between turns).
    fn handle(&mut self, frame: Value) {
        match frame["type"].as_str().unwrap_or_default() {
            "get_state" => self.respond(
                &frame,
                json!({
                    "sessionFile": self.session.display().to_string(),
                    "model": self.model_json(),
                    "thinkingLevel": self.thinking,
                    "isStreaming": self.busy,
                    "isCompacting": false,
                    "pendingMessageCount": self.steers.len(),
                }),
            ),
            "get_available_models" => self.respond(&frame, json!({ "models": models() })),
            "get_commands" => self.respond(
                &frame,
                json!({ "commands": [
                    { "name": "deploy", "description": "Deploy", "source": "extension" },
                    { "name": "skill:review", "description": "Review", "source": "skill" },
                ]}),
            ),
            "get_entries" => self.respond(
                &frame,
                json!({ "leafId": self.leaf, "entries": self.entries }),
            ),
            "get_last_assistant_text" => {
                self.respond(&frame, json!({ "text": self.last_text }));
            }
            "get_session_stats" => self.respond(&frame, json!({})),
            "set_model" => {
                let (p, i) = (
                    frame["provider"].as_str().unwrap_or_default().to_owned(),
                    frame["modelId"].as_str().unwrap_or_default().to_owned(),
                );
                let known = models()
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|m| m["provider"] == p && m["id"] == i);
                if known {
                    self.model = (p, i);
                    self.thinking = "medium".into();
                    self.respond(&frame, self.model_json());
                } else {
                    self.reject(&frame, &format!("Model not found: {p}/{i}"));
                }
            }
            "set_thinking_level" => {
                self.thinking = frame["level"].as_str().unwrap_or("medium").to_owned();
                self.respond(&frame, json!({}));
            }
            "abort" => {
                self.aborted = true;
                self.respond(&frame, json!({}));
            }
            "extension_ui_response" => {
                if let Some(id) = frame["id"].as_str() {
                    self.ui_replies.insert(id.to_owned(), frame);
                }
            }
            "compact" => {
                emit(
                    &json!({ "type": "compaction_start", "reason": "manual", "tokensBefore": 900 }),
                );
                emit(
                    &json!({ "type": "compaction_end", "aborted": false, "willRetry": false,
                    "result": { "summary": "short", "tokensBefore": 900, "estimatedTokensAfter": 120 } }),
                );
                self.respond(&frame, json!({}));
            }
            "prompt" => self.prompt(frame),
            _ => self.respond(&frame, json!({})),
        }
    }

    fn prompt(&mut self, frame: Value) {
        let text = frame["message"].as_str().unwrap_or_default().to_owned();
        if let Some(tier) = text.strip_prefix("/ochre-service-tier") {
            let tier = tier.trim();
            self.tier = (!tier.is_empty()).then(|| tier.to_owned());
            self.respond(&frame, json!({ "disposition": "handled" }));
            return;
        }
        if self.busy {
            // Steering: Pi queues it and reads it at its next step.
            self.respond(&frame, json!({ "disposition": "queued" }));
            self.steers.push_back(text);
            return;
        }
        if text == "reject" {
            self.reject(&frame, "prompt rejected");
            return;
        }
        self.respond(&frame, json!({}));
        self.busy = true;
        self.aborted = false;
        self.turn(&text);
        self.busy = false;
        emit(&json!({ "type": "agent_settled", "aborted": self.aborted }));
        self.aborted = false;
    }

    /// Reads frames until `done`, answering the others, or until the input is gone.
    fn wait(&mut self, done: impl Fn(&Fake) -> bool) -> bool {
        while !done(self) {
            let Some(frame) = self.read(Some(Duration::from_secs(30))) else {
                return false;
            };
            self.handle(frame);
        }
        true
    }

    fn assistant(&mut self, text: &str, thinking: Option<&str>, error: Option<&str>) {
        self.last_text = text.to_owned();
        emit(&json!({ "type": "message_start", "message": { "role": "assistant" } }));
        let mut index = 0;
        if let Some(t) = thinking {
            emit(
                &json!({ "type": "message_update", "assistantMessageEvent": { "type": "thinking_start", "contentIndex": index } }),
            );
            emit(
                &json!({ "type": "message_update", "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": index, "delta": t } }),
            );
            emit(
                &json!({ "type": "message_update", "assistantMessageEvent": { "type": "thinking_end", "contentIndex": index, "content": t } }),
            );
            index += 1;
        }
        if error.is_none() {
            emit(
                &json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_start", "contentIndex": index } }),
            );
            let mid = text.len() / 2;
            let mid = (0..=mid)
                .rev()
                .find(|i| text.is_char_boundary(*i))
                .unwrap_or(0);
            for part in [&text[..mid], &text[mid..]] {
                if !part.is_empty() {
                    emit(
                        &json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": index, "delta": part } }),
                    );
                }
            }
            emit(
                &json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_end", "contentIndex": index, "content": text } }),
            );
        }
        let mut message = json!({ "role": "assistant", "provider": self.model.0, "model": self.model.1,
            "usage": { "input": 40, "output": 10, "cacheRead": 5, "cacheWrite": 0, "totalTokens": 55 } });
        message["stopReason"] = json!("stop");
        if let Some(e) = error {
            message["stopReason"] = json!("error");
            message["errorMessage"] = json!(e);
        }
        emit(&json!({ "type": "message_end", "message": message }));
        if error.is_none() {
            self.append("assistant", text);
        }
    }

    /// The permission hook of Ochre's extension: whether the tool may run.
    fn gate(&mut self, tool: &str, input: &Value) -> bool {
        let read_only = ["read", "grep", "find", "ls"].contains(&tool);
        let edit = ["edit", "write"].contains(&tool);
        if self.mode == "full-access" || read_only || (self.mode == "auto-accept-edits" && edit) {
            return true;
        }
        self.ui += 1;
        let id = format!("ui-{}", self.ui);
        emit(
            &json!({ "type": "extension_ui_request", "id": id, "method": "confirm",
            "title": format!("Allow {tool}?"),
            "message": serde_json::to_string_pretty(input).unwrap_or_default() }),
        );
        self.wait(|f| f.ui_replies.contains_key(&id) || f.aborted);
        self.ui_replies
            .remove(&id)
            .is_some_and(|r| r["confirmed"] == true)
    }

    fn tool(
        &mut self,
        id: &str,
        name: &str,
        args: Value,
        result: impl FnOnce(&mut Fake) -> (String, bool),
    ) {
        emit(
            &json!({ "type": "tool_execution_start", "toolCallId": id, "toolName": name, "args": args }),
        );
        let (text, is_error) = if self.gate(name, &args) {
            result(self)
        } else {
            (format!("{name} was declined in Ochre."), true)
        };
        emit(
            &json!({ "type": "tool_execution_end", "toolCallId": id, "toolName": name,
            "isError": is_error, "result": { "content": [{ "type": "text", "text": text }] } }),
        );
    }

    fn dialog(&mut self, method: &str, extra: Value) -> Value {
        self.ui += 1;
        let id = format!("ui-{}", self.ui);
        let mut frame = json!({ "type": "extension_ui_request", "id": id, "method": method });
        if let (Some(f), Some(e)) = (frame.as_object_mut(), extra.as_object()) {
            f.extend(e.clone());
        }
        emit(&frame);
        self.wait(|f| f.ui_replies.contains_key(&id) || f.aborted);
        self.ui_replies
            .remove(&id)
            .unwrap_or(json!({ "cancelled": true }))
    }

    fn turn(&mut self, text: &str) {
        emit(&json!({ "type": "agent_start" }));
        emit(&json!({ "type": "message_start", "message": { "role": "user" } }));
        self.append("user", text);
        emit(&json!({ "type": "message_end", "message": { "role": "user" } }));
        let (head, rest) = text.split_once(':').unwrap_or((text, ""));
        match head {
            "cmd" => {
                let command = rest.to_owned();
                self.tool("t1", "bash", json!({ "command": command }), |_| {
                    (format!("ran: {command}"), false)
                });
                self.assistant("done", None, None);
            }
            "write" => {
                let (file, body) = rest.split_once('=').unwrap_or((rest, ""));
                let (file, body) = (file.to_owned(), body.to_owned());
                // Pi drops one leading `@` before it opens the file.
                let path = self.cwd.join(file.strip_prefix('@').unwrap_or(&file));
                self.tool(
                    "t1",
                    "write",
                    json!({ "path": file, "content": body }),
                    |_| match std::fs::write(&path, &body) {
                        Ok(()) => (format!("wrote {file}"), false),
                        Err(e) => (e.to_string(), true),
                    },
                );
                self.assistant("written", None, None);
            }
            "read" => {
                let file = rest.to_owned();
                let path = self.cwd.join(&file);
                self.tool(
                    "t1",
                    "read",
                    json!({ "path": file }),
                    |_| match std::fs::read_to_string(&path) {
                        Ok(t) => (t, false),
                        Err(e) => (e.to_string(), true),
                    },
                );
                self.assistant("read it", None, None);
            }
            _ => match text {
                "select" => {
                    let r = self.dialog(
                        "select",
                        json!({ "title": "Pick one", "options": ["red", "green"] }),
                    );
                    let answer = r["value"]
                        .as_str()
                        .map_or("cancelled".to_owned(), str::to_owned);
                    self.assistant(&format!("picked: {answer}"), None, None);
                }
                "confirm" => {
                    let r = self.dialog(
                        "confirm",
                        json!({ "title": "Deploy?", "message": "Really deploy?" }),
                    );
                    self.assistant(
                        &format!("confirmed: {}", r["confirmed"] == true),
                        None,
                        None,
                    );
                }
                "input" => {
                    let r = self.dialog(
                        "input",
                        json!({ "title": "Name", "placeholder": "your name" }),
                    );
                    let answer = r["value"]
                        .as_str()
                        .map_or("cancelled".to_owned(), str::to_owned);
                    self.assistant(&format!("typed: {answer}"), None, None);
                }
                "editor" => {
                    let r = self.dialog(
                        "editor",
                        json!({ "title": "Edit the note", "prefill": "draft" }),
                    );
                    let answer = r["value"]
                        .as_str()
                        .map_or("cancelled".to_owned(), str::to_owned);
                    self.assistant(&format!("edited: {answer}"), None, None);
                }
                "expire" => {
                    // A dialog with a 300 ms timeout, which the client answers by cancelling.
                    let r = self.dialog(
                        "input",
                        json!({ "title": "Quick", "placeholder": "answer fast", "timeout": 300 }),
                    );
                    let answer = r["value"]
                        .as_str()
                        .map_or("cancelled".to_owned(), str::to_owned);
                    self.assistant(&format!("typed: {answer}"), None, None);
                }
                "notify" => {
                    emit(
                        &json!({ "type": "extension_ui_request", "id": "n1", "method": "notify",
                        "message": "heads up", "notifyType": "warning" }),
                    );
                    self.assistant("notified", None, None);
                }
                "late" => {
                    self.assistant("done", None, None);
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(700));
                        emit(
                            &json!({ "type": "extension_ui_request", "id": "n2", "method": "notify",
                            "message": "late notice", "notifyType": "warning" }),
                        );
                        for display in [true, false] {
                            emit(
                                &json!({ "type": "message_end", "message": { "role": "custom", "display": display,
                                "content": [{ "type": "text", "text": format!("summary {display}") }] } }),
                            );
                        }
                    });
                }
                "reason" => self.assistant("thought about it", Some("hmm, let me think"), None),
                "env" => {
                    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| "-".into());
                    let ext = std::env::args().any(|a| a == "--extension");
                    self.assistant(
                        &format!(
                            "env: mode={} url={} token={} ext={ext} path={}",
                            get("OCHRE_PI_RUNTIME_MODE"),
                            get("OCHRE_MCP_URL"),
                            get("OCHRE_MCP_BEARER_TOKEN"),
                            get("OCHRE_PI_EXTENSION_PATH")
                        ),
                        None,
                        None,
                    );
                }
                "fail" => self.assistant("", None, Some("model exploded")),
                "hang" => {
                    emit(&json!({ "type": "message_start", "message": { "role": "assistant" } }));
                    emit(
                        &json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_start", "contentIndex": 0 } }),
                    );
                    emit(
                        &json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "working" } }),
                    );
                    self.wait(|f| f.aborted || !f.steers.is_empty());
                    if let Some(steer) = self.steers.pop_front() {
                        emit(&json!({ "type": "message_start", "message": { "role": "user" } }));
                        emit(
                            &json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_end", "contentIndex": 0, "content": "working" } }),
                        );
                        emit(&json!({ "type": "message_end", "message": { "role": "assistant" } }));
                        self.assistant(&format!("steered: {steer}"), None, None);
                    }
                }
                _ if text.starts_with("Predict the human user's next message")
                    && std::env::var_os("OCHRE_FAKE_PI_SUGGESTION").is_some() =>
                {
                    let reply = std::env::var("OCHRE_FAKE_PI_SUGGESTION").unwrap_or_default();
                    self.assistant(&reply, None, None);
                }
                _ => {
                    let tier = self.tier.clone().unwrap_or_else(|| "-".into());
                    let reply = format!(
                        "echo: {text} [model={}/{} thinking={} tier={tier} turns={}]",
                        self.model.0,
                        self.model.1,
                        self.thinking,
                        self.turns()
                    );
                    // `OCHRE_FAKE_PI_REPLY`: the exact text to answer with (JSON for text generation).
                    let reply = std::env::var("OCHRE_FAKE_PI_REPLY").unwrap_or(reply);
                    self.assistant(&reply, None, None);
                }
            },
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!(
            "{}",
            std::env::var("OCHRE_FAKE_PI_VERSION").unwrap_or_else(|_| "0.99.0".into())
        );
        return;
    }
    log(&format!("ARGS {}", json!(args)));
    let env: serde_json::Map<String, Value> = std::env::vars()
        .filter(|(k, _)| k.starts_with("OCHRE_") && !k.starts_with("OCHRE_FAKE_"))
        .map(|(k, v)| (k, json!(v)))
        .collect();
    log(&format!("ENV {}", Value::Object(env)));
    let session = args
        .iter()
        .position(|a| a == "--session")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut fake = Fake::new(rx, session);
    while let Some(frame) = fake.read(None) {
        fake.handle(frame);
    }
}
