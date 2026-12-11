//! A scripted stand-in for `muse serve` (NDJSON JSON-RPC 2.0 on stdio), for engine tests and UI
//! work without a Muse install or a Meta account. It speaks the frames T3's adapter reads (see
//! `packages/provider-muse`, and the transcripts under `apps/server/src/orchestration-v2/testkit`
//! it was written from), keeps a tiny session file per session so `session/resume` works across
//! processes, and asks for approvals like Muse does in `:ask-me` (nothing asks under
//! `allowAll`). Each turn's text picks a behavior:
//!
//! - `cmd:<command>`: a `bash` call. It asks first (choices Allow once, Always allow for the
//!   session, Reject); a reject ends the turn with `REJECTED`. Nothing is run.
//! - `write:<file>=<text>`: a `write_file` call that writes `<file>` in the workspace on approval.
//! - `read:<file>`: a `read_file` call, no approval.
//! - `ask`: a single-choice question (Red, Blue); `askmulti`: a multiple-choice one (Red, Green,
//!   Blue); the reply echoes the answers.
//! - `reason`: a reasoning item first. `todo`: a todo list. `web`: a `web_search` call.
//! - `agent`: a subagent item (accepted, running with a child session, completed with a result).
//! - `workflow`: a workflow item with two agents. `retry`: a model retry notice, then a reply.
//! - `fail`: the turn fails. `limit`: a usage limit failure (429 with quota) after a
//!   `usage/changed`. `hang`: waits for `turn/interrupt` (ends cancelled) or a steering message
//!   (echoes it, then ends). `wake`: replies, then starts a turn of its own that says `woke`.
//! - `env`: replies with what the process was launched with.
//! - anything else: `echo: <text> [model=.. effort=.. turns=N roots=N]`.
//!
//! `session/compact` runs a compaction (`OCHRE_FAKE_MUSE_COMPACT_NOOP=1` answers `noop`).
//! `OCHRE_FAKE_MUSE_LOG=<file>` appends the arguments, the environment's Muse variables and every
//! frame it reads. `OCHRE_FAKE_MUSE_HOME` is where sessions live and what `initialize` reports as
//! `museHome`. `OCHRE_FAKE_MUSE_NO_MODELS=1` lists no model. `OCHRE_FAKE_MUSE_NO_MCP=1` grants no
//! `sessionMcp`. `OCHRE_FAKE_MUSE_OVERLOAD=1` refuses each `turn/start` once as overloaded.
//! `--version` answers for provider checks (`OCHRE_FAKE_MUSE_VERSION` overrides it).

use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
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
    if let Some(file) = std::env::var_os("OCHRE_FAKE_MUSE_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// `base` with `extra`'s fields laid over it.
fn merged(base: &Value, extra: Value) -> Value {
    let mut out = base.clone();
    if let (Some(o), Some(e)) = (out.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    out
}

fn uuid() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn home() -> PathBuf {
    std::env::var_os("OCHRE_FAKE_MUSE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("ochre-fake-muse-home"))
}

struct Fake {
    rx: Receiver<Value>,
    /// Frames read while waiting for a particular one.
    held: VecDeque<Value>,
    session: String,
    model: String,
    approval_mode: String,
    turns: u32,
    next_server_id: i64,
    overloaded: HashSet<String>,
    mcp: bool,
}

fn model_list() -> Value {
    if std::env::var_os("OCHRE_FAKE_MUSE_NO_MODELS").is_some() {
        return json!({ "providerId": "meta", "models": [], "profileId": null, "source": "fake" });
    }
    json!({ "providerId": "meta", "profileId": null, "source": "fake", "models": [
        { "modelId": "muse-spark-1.3", "displayLabel": "muse-spark-1.3", "providerId": "meta",
          "isDefault": true, "variants": ["low", "medium", "high"], "defaultReasoningEffort": "medium" },
        { "modelId": "muse-spark-1.3-fast", "displayLabel": "Muse Spark Fast", "providerId": "meta",
          "isDefault": false, "variants": "unknown" },
    ] })
}

impl Fake {
    fn notify(&self, method: &str, mut params: Value) {
        params["sessionId"] = json!(self.session);
        emit(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn respond(&self, id: &Value, result: Value) {
        emit(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn fail(&self, id: &Value, code: i64, kind: &str, message: &str) {
        emit(&json!({ "jsonrpc": "2.0", "id": id,
            "error": { "code": code, "message": message, "data": { "kind": kind } } }));
    }

    fn session_file(&self) -> PathBuf {
        home()
            .join("sessions")
            .join(format!("{}.json", self.session))
    }

    fn save(&self) {
        let _ = std::fs::create_dir_all(home().join("sessions"));
        let _ = std::fs::write(
            self.session_file(),
            json!({ "turns": self.turns, "model": self.model }).to_string(),
        );
    }

    fn session_value(&self) -> Value {
        json!({ "sessionId": self.session, "status": "idle", "activeTurnId": null,
                "modelId": self.model, "turnCount": self.turns, "kind": "root" })
    }

    /// The next frame: a held one, else the next line (`None` after `wait`, or when stdin ends).
    fn next(&mut self, wait: Option<Duration>) -> Result<Option<Value>, ()> {
        if let Some(v) = self.held.pop_front() {
            return Ok(Some(v));
        }
        match wait {
            None => self.rx.recv().map(Some).map_err(|_| ()),
            Some(d) => match self.rx.recv_timeout(d) {
                Ok(v) => Ok(Some(v)),
                Err(RecvTimeoutError::Timeout) => Ok(None),
                Err(RecvTimeoutError::Disconnected) => Err(()),
            },
        }
    }

    /// Waits for the response to one of our server requests, or the frame `pred` accepts; other
    /// frames are held for the main loop.
    fn wait_for(&mut self, pred: impl Fn(&Value) -> bool) -> Result<Value, ()> {
        let mut aside = Vec::new();
        let found = loop {
            let Some(v) = self.next(None)? else {
                continue;
            };
            if pred(&v) {
                break v;
            }
            aside.push(v);
        };
        for v in aside.into_iter().rev() {
            self.held.push_front(v);
        }
        Ok(found)
    }

    fn item(&self, turn: &str, mut item: Value) -> Value {
        item["turnId"] = json!(turn);
        item
    }

    fn item_event(&self, method: &str, turn: &str, item: Value) {
        self.notify(method, json!({ "item": self.item(turn, item) }));
    }

    /// An agent message: started, streamed in two deltas, completed.
    fn say(&self, turn: &str, text: &str) {
        let id = uuid();
        self.item_event(
            "item/started",
            turn,
            json!({ "itemId": id, "kind": "agentMessage", "revision": 1, "status": "inProgress", "text": "" }),
        );
        let mid = text
            .char_indices()
            .nth(text.chars().count() / 2)
            .map_or(0, |(i, _)| i);
        for part in [&text[..mid], &text[mid..]] {
            if !part.is_empty() {
                self.notify(
                    "item/delta",
                    json!({ "itemId": id, "field": "text", "delta": part }),
                );
            }
        }
        self.item_event(
            "item/completed",
            turn,
            json!({ "itemId": id, "kind": "agentMessage", "revision": 2, "status": "completed", "text": text }),
        );
    }

    fn tool(&self, turn: &str, tool: &str, args: &Value, output: &str, failed: bool) {
        let id = uuid();
        let args = args.to_string();
        self.item_event(
            "item/started",
            turn,
            json!({ "itemId": id, "kind": "toolCall", "revision": 1, "status": "inProgress",
                    "tool": tool, "callId": format!("call_{id}"), "args": args }),
        );
        if tool == "bash" {
            self.notify(
                "item/delta",
                json!({ "itemId": id, "field": "output", "delta": output }),
            );
        }
        self.item_event(
            "item/completed",
            turn,
            json!({ "itemId": id, "kind": "toolCall", "revision": 2,
                    "status": if failed { "failed" } else { "completed" },
                    "tool": tool, "callId": format!("call_{id}"), "args": args,
                    "visibleOutput": output,
                    "failureReason": if failed { json!("failed") } else { Value::Null } }),
        );
    }

    fn complete(&self, turn: &str, terminal: &str, error: Option<Value>) {
        let mut p = json!({ "turnId": turn, "terminal": terminal, "durationMs": 5 });
        if let Some(e) = error {
            p["error"] = e;
        }
        self.notify("turn/completed", p);
        self.notify("session/statusChanged", json!({ "status": "idle" }));
    }

    fn usage(&self, turn: &str) {
        self.notify(
            "session/tokenUsage",
            json!({ "turnId": turn, "modelId": self.model, "promptTokens": 1200,
                    "usage": { "inputTokens": 1200, "outputTokens": 40, "cachedTokens": 0,
                               "cacheWriteTokens": 0, "cacheReadTokens": 0, "reasoningTokens": 10 } }),
        );
        self.notify(
            "session/contextUsage",
            json!({ "windowTokens": 1_000_000, "usedTokens": 1240, "pressure": "normal" }),
        );
    }

    /// Asks the user and waits for the decision. `Some(choice id)` or `None` when stdin ends.
    fn ask_approval(
        &mut self,
        turn: &str,
        subject: Value,
        tool: &str,
        raw_args: &str,
    ) -> Option<String> {
        let approval = uuid();
        let choices = json!([
            { "choiceId": "allow_once", "label": "Allow once", "decision": "approved", "scope": "once" },
            { "choiceId": "allow_session", "label": "Allow for this session", "decision": "approvedForSession", "scope": "session" },
            { "choiceId": "abort", "label": "Reject", "decision": "abort", "scope": "once", "acceptsFeedback": true },
        ]);
        let requirement = json!({ "approvalId": approval, "sourceIndex": 0 });
        let params = json!({
            "sessionId": self.session, "approvalId": approval, "turnId": turn, "itemId": approval,
            "toolCallId": format!("call_{approval}"), "toolName": tool, "rawArgs": raw_args,
            "subject": subject, "currentRequirementId": requirement,
            "availableChoices": choices, "protectedWrite": false, "judgeEscalated": false,
        });
        self.next_server_id += 1;
        let sid = self.next_server_id;
        emit(
            &json!({ "jsonrpc": "2.0", "id": sid, "method": "approval/request", "params": params }),
        );
        emit(&json!({ "jsonrpc": "2.0", "method": "approval/requested", "params": params }));
        let decide = self
            .wait_for(|v| v["method"] == "approval/decide" || v["method"] == "turn/interrupt")
            .ok()?;
        if decide["method"] == "turn/interrupt" {
            self.held.push_front(decide);
            return None;
        }
        let choice = decide["params"]["choiceId"]
            .as_str()
            .unwrap_or("abort")
            .to_owned();
        self.respond(
            &decide["id"],
            json!({ "commandId": decide["params"]["commandId"], "status": "accepted",
                    "approvalId": approval, "terminal": true }),
        );
        self.notify(
            "approval/resolved",
            json!({ "approvalId": approval, "itemId": approval, "turnId": turn,
                    "decision": if choice == "abort" { "abort" } else { "approved" },
                    "policyResult": if choice == "abort" { "deny" } else { "allow" }, "resolvedBy": "user" }),
        );
        Some(choice)
    }

    fn needs_approval(&self) -> bool {
        self.approval_mode != "allowAll"
    }

    fn ask_question(&mut self, turn: &str, multi: bool) -> Option<Value> {
        let id = uuid();
        let options = if multi {
            json!([{ "label": "Red", "description": "warm" }, { "label": "Green" }, { "label": "Blue" }])
        } else {
            json!([{ "label": "Red", "description": "warm" }, { "label": "Blue" }])
        };
        let params = json!({
            "sessionId": self.session, "userInputId": id, "turnId": turn, "itemId": id,
            "toolCallId": format!("call_{id}"), "toolName": "request_user_input",
            "questions": [{ "id": "q1", "header": "Colour", "question": "Pick a colour?",
                            "options": options,
                            "selection": { "mode": if multi { "multiple" } else { "single" } } }],
        });
        self.next_server_id += 1;
        let sid = self.next_server_id;
        emit(
            &json!({ "jsonrpc": "2.0", "id": sid, "method": "userInput/request", "params": params }),
        );
        emit(&json!({ "jsonrpc": "2.0", "method": "userInput/requested", "params": params }));
        let answer = self
            .wait_for(|v| {
                v["method"] == "userInput/answer"
                    || v["method"] == "userInput/cancel"
                    || v["method"] == "turn/interrupt"
            })
            .ok()?;
        if answer["method"] == "turn/interrupt" {
            self.held.push_front(answer);
            return None;
        }
        self.respond(
            &answer["id"],
            json!({ "commandId": answer["params"]["commandId"], "status": "accepted" }),
        );
        self.notify("userInput/settled", json!({ "userInputId": id }));
        Some(if answer["method"] == "userInput/cancel" {
            json!([])
        } else {
            answer["params"]["answers"].clone()
        })
    }

    /// One turn. `hold` is where interrupts and steers wait.
    fn run_turn(&mut self, turn: &str, text: &str, effort: &str, roots: usize) {
        let text = text.trim();
        if let Some(command) = text.strip_prefix("cmd:") {
            let args = json!({ "command": command });
            if self.needs_approval() {
                let subject =
                    json!({ "kind": "shell", "command": command, "workspaceRoot": "<workspace>" });
                match self.ask_approval(turn, subject, "bash", &args.to_string()) {
                    None => return self.complete(turn, "cancelled", None),
                    Some(c) if c == "abort" => {
                        self.say(turn, "REJECTED");
                        return self.finish(turn);
                    }
                    Some(_) => {}
                }
            }
            self.tool(turn, "bash", &args, &format!("ran: {command}"), false);
            self.say(turn, "DONE");
        } else if let Some(spec) = text.strip_prefix("write:") {
            let (file, content) = spec.split_once('=').unwrap_or((spec, ""));
            let args = json!({ "path": file, "content": content });
            if self.needs_approval() {
                let subject = json!({ "kind": "fileAccess", "access": "write", "path": file });
                match self.ask_approval(turn, subject, "write_file", &args.to_string()) {
                    None => return self.complete(turn, "cancelled", None),
                    Some(c) if c == "abort" => {
                        self.say(turn, "REJECTED");
                        return self.finish(turn);
                    }
                    Some(_) => {}
                }
            }
            let _ = std::fs::write(file, content);
            self.tool(turn, "write_file", &args, "ok", false);
            self.say(turn, "WROTE");
        } else if let Some(file) = text.strip_prefix("read:") {
            let content = std::fs::read_to_string(file).unwrap_or_default();
            self.tool(turn, "read_file", &json!({ "path": file }), &content, false);
            self.say(turn, "READ");
        } else if text == "ask" || text == "askmulti" {
            match self.ask_question(turn, text == "askmulti") {
                None => return self.complete(turn, "cancelled", None),
                Some(answers) => self.say(turn, &format!("answers: {answers}")),
            }
        } else if text == "reason" {
            let id = uuid();
            self.item_event(
                "item/started",
                turn,
                json!({ "itemId": id, "kind": "reasoning", "revision": 1, "status": "inProgress", "summary": [] }),
            );
            self.notify(
                "item/delta",
                json!({ "itemId": id, "field": "summary.0", "delta": "Thinking it through" }),
            );
            self.item_event(
                "item/completed",
                turn,
                json!({ "itemId": id, "kind": "reasoning", "revision": 2, "status": "completed",
                        "summary": ["Thinking it through"] }),
            );
            self.say(turn, "reasoned");
        } else if text == "todo" {
            self.notify(
                "session/todoListChanged",
                json!({ "items": [{ "text": "Plan", "status": "completed" }, { "text": "Build", "status": "inProgress" },
                                   { "text": "Skipped", "status": "cancelled" }] }),
            );
            self.say(turn, "planned");
        } else if text == "web" {
            self.tool(
                turn,
                "web_search",
                &json!({ "query": "rust news" }),
                "results",
                false,
            );
            self.say(turn, "searched");
        } else if text == "agent" {
            let base = json!({ "itemId": uuid(), "kind": "subagent", "subagentId": "subagent-1", "role": "runner",
                               "objective": "Say hi", "fallbackText": "Subagent: Say hi" });
            self.item_event(
                "item/started",
                turn,
                merged(
                    &base,
                    json!({ "revision": 1, "status": "inProgress", "controlStatus": "accepted" }),
                ),
            );
            self.item_event(
                "item/updated",
                turn,
                merged(
                    &base,
                    json!({ "revision": 2, "status": "inProgress", "controlStatus": "running",
                            "childSessionId": uuid() }),
                ),
            );
            self.item_event(
                "item/completed",
                turn,
                merged(
                    &base,
                    json!({ "revision": 3, "status": "completed", "controlStatus": "completed",
                            "result": { "summary": "hi", "text": "hi from the subagent" } }),
                ),
            );
            self.say(turn, "delegated");
        } else if text == "workflow" {
            let base = json!({ "itemId": uuid(), "kind": "workflow", "entryId": "ping-pong",
                               "scriptId": "generated.workflow.ping-pong", "fallbackText": "Workflow" });
            self.item_event(
                "item/started",
                turn,
                merged(
                    &base,
                    json!({ "revision": 1, "status": "inProgress", "children": [] }),
                ),
            );
            self.item_event(
                "item/completed",
                turn,
                merged(
                    &base,
                    json!({ "revision": 2, "status": "completed", "children": [
                        { "childId": "a", "attempt": 1, "status": "terminal", "label": "ping", "terminal": "completed" },
                        { "childId": "b", "attempt": 1, "status": "terminal", "label": "pong", "terminal": "completed" } ] }),
                ),
            );
            self.say(turn, "workflow done");
        } else if text == "retry" {
            self.notify(
                "turn/modelRetryScheduled",
                json!({ "turnId": turn, "attempt": 1, "nextAttempt": 2, "maxAttempts": 3,
                        "httpStatus": 503, "retryDelayMs": 2000, "sourceRange": { "first": { "id": uuid() } } }),
            );
            self.say(turn, "recovered");
        } else if text == "fail" {
            return self.complete(
                turn,
                "failed",
                Some(json!({ "message": "the model broke", "kind": "modelError" })),
            );
        } else if text == "limit" {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            self.usage_changed(100.0, now + 3_600_000);
            return self.complete(
                turn,
                "failed",
                Some(
                    json!({ "message": "HTTP 429: quota exceeded", "kind": "modelError",
                             "quota": { "resetsAtMs": now + 3_600_000 } }),
                ),
            );
        } else if text == "hang" {
            // Wait for a stop or a steering message.
            loop {
                let Ok(Some(v)) = self.next(None) else { return };
                match v["method"].as_str() {
                    Some("turn/interrupt") => {
                        self.respond(
                            &v["id"],
                            json!({ "commandId": v["params"]["commandId"], "status": "accepted" }),
                        );
                        return self.complete(turn, "cancelled", None);
                    }
                    Some("turn/steer") => {
                        self.respond(
                            &v["id"],
                            json!({ "commandId": v["params"]["commandId"], "status": "accepted", "turnId": turn }),
                        );
                        let steer = last_text(&v["params"]["input"]);
                        self.say(turn, &format!("steered: {steer}"));
                        break;
                    }
                    _ => self.held.push_back(v),
                }
            }
        } else if text == "env" {
            let var = |k: &str| std::env::var(k).unwrap_or_else(|_| "unset".into());
            let args: Vec<String> = std::env::args().skip(1).collect();
            self.say(
                turn,
                &format!(
                    "args={} META_API_KEY={} MUSE_NO_AUTO_UPDATE={} mcp={}",
                    args.join(" "),
                    var("META_API_KEY"),
                    var("MUSE_NO_AUTO_UPDATE"),
                    self.mcp
                ),
            );
        } else if let Ok(reply) = std::env::var("OCHRE_FAKE_MUSE_REPLY") {
            self.say(turn, &reply);
        } else {
            self.say(
                turn,
                &format!(
                    "echo: {text} [model={} effort={effort} turns={} roots={roots}]",
                    self.model, self.turns
                ),
            );
        }
        self.finish(turn);
    }

    fn finish(&mut self, turn: &str) {
        self.usage(turn);
        self.complete(turn, "completed", None);
    }

    fn usage_changed(&self, used: f64, resets: i64) {
        emit(
            &json!({ "jsonrpc": "2.0", "method": "usage/changed", "params": {
            "observedAtMs": resets - 1000, "tier": "Fake Plus",
            "window": { "usedPercent": used, "windowDurationMins": 300, "resetsAtMs": resets },
            "weekly": { "usedPercent": 12.0, "resetsAtMs": resets + 86_400_000 } } }),
        );
    }

    fn handle(&mut self, v: Value) -> bool {
        let method = v["method"].as_str().unwrap_or_default().to_owned();
        let id = v["id"].clone();
        let p = v["params"].clone();
        match method.as_str() {
            "initialize" => {
                let granted = if self.mcp_requested(&p) {
                    json!(["sessionMcp"])
                } else {
                    json!([])
                };
                self.mcp = granted != json!([]);
                self.respond(
                    &id,
                    json!({ "serverInfo": { "name": "muse", "version": "1.4.6" }, "userAgent": "fake",
                            "museHome": home(), "platformFamily": "unix", "platformOs": "fake",
                            "schema": { "version": 1, "fingerprint": "sha256:fake" },
                            "grantedCapabilities": granted, "experimentalApi": false,
                            "sessionDurability": "durable" }),
                );
            }
            "initialized" => {}
            "model/list" => self.respond(&id, model_list()),
            "session/start" => {
                self.session = p["sessionId"].as_str().map_or_else(uuid, str::to_owned);
                self.model = p["modelId"].as_str().unwrap_or("muse-spark-1.3").to_owned();
                self.approval_mode = p["approvalMode"]
                    .as_str()
                    .unwrap_or("promptUnmatched")
                    .to_owned();
                self.turns = 0;
                self.save();
                self.respond(
                    &id,
                    json!({ "session": self.session_value(), "viewCursor": "v:1" }),
                );
            }
            "session/resume" => {
                let session = p["sessionId"].as_str().unwrap_or_default().to_owned();
                self.session = session;
                match std::fs::read_to_string(self.session_file())
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                {
                    Some(saved) => {
                        self.turns = saved["turns"].as_u64().unwrap_or(0) as u32;
                        self.model = saved["model"]
                            .as_str()
                            .unwrap_or("muse-spark-1.3")
                            .to_owned();
                        self.respond(
                            &id,
                            json!({ "session": self.session_value(), "history": { "items": [] }, "viewCursor": "v:1" }),
                        );
                    }
                    None => self.fail(&id, -32004, "sessionNotFound", "session not found"),
                }
            }
            "session/setApprovalMode" => {
                self.approval_mode = p["mode"].as_str().unwrap_or("promptUnmatched").to_owned();
                self.respond(
                    &id,
                    json!({ "commandId": p["commandId"], "status": "accepted" }),
                );
            }
            "session/setModel" => {
                self.model = p["model"]["modelId"]
                    .as_str()
                    .unwrap_or(&self.model)
                    .to_owned();
                self.save();
                self.respond(
                    &id,
                    json!({ "commandId": p["commandId"], "status": "accepted" }),
                );
            }
            "session/compact" => {
                if std::env::var_os("OCHRE_FAKE_MUSE_COMPACT_NOOP").is_some() {
                    self.respond(
                        &id,
                        json!({ "commandId": p["commandId"], "status": "noop", "reason": "Nothing to compact yet." }),
                    );
                    return true;
                }
                self.respond(
                    &id,
                    json!({ "commandId": p["commandId"], "status": "accepted" }),
                );
                // The compaction belongs to the latest run, not to this command's id.
                let run = uuid();
                let item = uuid();
                let base = json!({ "itemId": item, "kind": "compaction", "trigger": "manual" });
                let mut started = base.clone();
                started["revision"] = json!(1);
                started["status"] = json!("inProgress");
                self.item_event("item/started", &run, started);
                let mut done = base;
                done["revision"] = json!(2);
                done["status"] = json!("completed");
                done["outcome"] = json!("compacted");
                self.item_event("item/completed", &run, done);
                self.notify(
                    "session/contextUsage",
                    json!({ "windowTokens": 1_000_000, "usedTokens": 300, "pressure": "normal" }),
                );
            }
            "turn/start" => {
                let turn = p["commandId"].as_str().unwrap_or_default().to_owned();
                if std::env::var_os("OCHRE_FAKE_MUSE_OVERLOAD").is_some()
                    && self.overloaded.insert(turn.clone())
                {
                    self.fail(&id, -32001, "overloaded", "busy");
                    return true;
                }
                self.respond(
                    &id,
                    json!({ "commandId": turn, "status": "accepted", "turnId": turn,
                            "startedNewTurn": true, "disposition": "started" }),
                );
                self.turns += 1;
                self.save();
                self.notify("session/statusChanged", json!({ "status": "running" }));
                self.notify("turn/started", json!({ "turnId": turn, "commandId": turn }));
                self.notify(
                    "item/completed",
                    json!({ "item": self.item(&turn, json!({ "itemId": uuid(), "kind": "userMessage",
                              "revision": 1, "status": "completed", "text": "(the prompt)" })) }),
                );
                let text = last_text(&p["input"]);
                let effort = p["reasoningEffort"].as_str().unwrap_or("none").to_owned();
                let roots = p["workspaceRoots"].as_array().map_or(0, Vec::len);
                self.run_turn(&turn, &text, &effort, roots);
                if text.trim() == "wake" {
                    std::thread::sleep(Duration::from_millis(300));
                    let wake = uuid();
                    self.notify("turn/started", json!({ "turnId": wake }));
                    self.say(&wake, "woke");
                    self.complete(&wake, "completed", None);
                }
            }
            "turn/steer" | "turn/interrupt" => {
                self.respond(
                    &id,
                    json!({ "commandId": p["commandId"], "status": "accepted" }),
                );
            }
            "approval/decide" | "userInput/answer" | "userInput/cancel" => {
                self.respond(
                    &id,
                    json!({ "commandId": p["commandId"], "status": "accepted" }),
                );
            }
            _ => {
                if !id.is_null() {
                    self.fail(
                        &id,
                        -32601,
                        "methodNotFound",
                        &format!("method not found: {method}"),
                    );
                }
            }
        }
        true
    }

    fn mcp_requested(&self, p: &Value) -> bool {
        std::env::var_os("OCHRE_FAKE_MUSE_NO_MCP").is_none()
            && p["capabilities"]["requestedCapabilities"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c == "sessionMcp"))
    }
}

/// The last text part of a turn's input: the user's message follows Ochre's own context part.
fn last_text(input: &Value) -> String {
    input
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|part| part["type"] == "text")
        .and_then(|part| part["text"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        let version =
            std::env::var("OCHRE_FAKE_MUSE_VERSION").unwrap_or_else(|_| "muse 1.4.6-R5100".into());
        println!("{version}");
        return;
    }
    let env_line = ["META_API_KEY", "MUSE_NO_AUTO_UPDATE", "MUSE_CHANNEL"]
        .iter()
        .map(|k| {
            format!(
                "{k}={}",
                std::env::var(k).unwrap_or_else(|_| "unset".into())
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    log(&format!("args: {}", args.join(" ")));
    log(&format!("env: {env_line}"));
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            log(&format!("in: {line}"));
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    let mut fake = Fake {
        rx,
        held: VecDeque::new(),
        session: String::new(),
        model: "muse-spark-1.3".into(),
        approval_mode: "promptUnmatched".into(),
        turns: 0,
        next_server_id: 0,
        overloaded: HashSet::new(),
        mcp: false,
    };
    // Responses to our own server requests (`{}`) are not commands.
    while let Ok(Some(v)) = fake.next(None) {
        if v.get("method").is_none() {
            continue;
        }
        if !fake.handle(v) {
            break;
        }
    }
}
