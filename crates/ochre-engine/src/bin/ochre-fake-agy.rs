//! A stand-in for Google's `agy` CLI (Antigravity) in tests: `agy acp --gemini-dir <profile>
//! --app-data-dir antigravity-acp [--login]`.
//!
//! - `--login` prints a Google sign-in link and reads the code from stdin; `good-code` (or the
//!   callback page's URL carrying it) signs in: `<profile>/antigravity-acp/acp_token.json`.
//! - ACP: the handshake Ochre checks (`Antigravity ACP Server`, `OCHRE_FAKE_AGY_VERSION` or
//!   1.5.21), `authenticate` (Google needs the token; `oauth-business` prints its link on stdout
//!   and signs in; `gemini-api-key` needs `GEMINI_API_KEY`), `logout`, `session/new` and
//!   `session/resume` (refused until signed in), a model and a thinking option, and modes
//!   `default` and `auto` (it refuses `yolo` and `auto_edit`, as agy does).
//! - A prompt echoes `echo: <text> [model= thinking= mode= auth=]`, unless it says `run` (a
//!   command that asks permission), `question` (a native question), `ask` (an `ask_question`
//!   form), `quota` (an upstream quota error, only in the session log, as agy reports it) or
//!   `slow` (waits for a second prompt, which takes the turn over).

use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const SESSION: &str = "11111111-1111-4111-8111-111111111111";

fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn update(session: &str, update: Value) {
    send(
        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }),
    );
}

fn chunk(session: &str, text: &str) {
    update(
        session,
        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }),
    );
}

fn reply(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn fail(id: &Value, code: i64, message: &str) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
}

struct Agent {
    data: PathBuf,
    model: String,
    thinking: String,
    mode: String,
    authed: String,
    lines: std::io::Lines<std::io::StdinLock<'static>>,
}

impl Agent {
    fn token(&self) -> PathBuf {
        self.data.join("acp_token.json")
    }

    fn config(&self) -> Value {
        json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select",
              "currentValue": self.model,
              "options": [{ "value": "gemini-3-flash", "name": "Gemini 3 Flash" }, { "value": "gemini-3-pro", "name": "Gemini 3 Pro" }] },
            { "id": "thinking", "name": "Thinking", "category": "thought_level", "type": "select",
              "currentValue": self.thinking,
              "options": if self.model == "gemini-3-pro" {
                  json!([{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }])
              } else {
                  json!([{ "value": "low", "name": "Low" }, { "value": "minimal", "name": "Minimal" }])
              } }
        ])
    }

    fn session(&self, id: &str) -> Value {
        json!({
            "sessionId": id,
            "configOptions": self.config(),
            "modes": { "currentModeId": self.mode, "availableModes": [
                { "id": "default", "name": "Default" }, { "id": "auto", "name": "Auto" }
            ] },
        })
    }

    /// The next message from the client, or `None` at end of input.
    fn next(&mut self) -> Option<Value> {
        loop {
            let line = self.lines.next()?.ok()?;
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                return Some(v);
            }
        }
    }

    /// Waits for the client's answer to our request `id`.
    fn answer(&mut self, id: &str) -> Option<Value> {
        loop {
            let v = self.next()?;
            if v["id"] == id && v["method"].is_null() {
                return Some(v);
            }
        }
    }

    fn log_error(&self, session: &str, text: &str) {
        let dir = self.data.join("conversations");
        let _ = std::fs::create_dir_all(&dir);
        let Ok(db) = rusqlite::Connection::open(dir.join(format!("{session}.db"))) else {
            return;
        };
        let _ = db.execute_batch(
            "CREATE TABLE IF NOT EXISTS steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB, status INTEGER)",
        );
        let next: i64 = db
            .query_row("SELECT COALESCE(MAX(idx), -1) + 1 FROM steps", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        let _ = db.execute(
            "INSERT INTO steps (idx, step_type, step_payload, status) VALUES (?1, 15, x'', 3)",
            [next],
        );
        let _ = db.execute(
            "INSERT INTO steps (idx, step_type, step_payload, status) VALUES (?1, 17, ?2, 3)",
            rusqlite::params![next + 1, text.as_bytes()],
        );
    }

    fn prompt(&mut self, id: &Value, session: &str, text: &str) {
        if text.contains("slow") {
            chunk(session, "working");
            // A second prompt takes the turn over: the first answers `end_turn`.
            loop {
                let Some(v) = self.next() else { return };
                if v["method"] == "session/prompt" {
                    reply(id, json!({ "stopReason": "end_turn" }));
                    let second = v["params"]["prompt"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    chunk(session, &format!(" then steered: {second}"));
                    reply(&v["id"], json!({ "stopReason": "end_turn" }));
                    return;
                }
                if v["method"] == "session/cancel" {
                    reply(id, json!({ "stopReason": "cancelled" }));
                    return;
                }
            }
        }
        if text.contains("run") {
            update(
                session,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "fc28", "title": "Run run_command?", "kind": "execute", "status": "pending",
                        "rawInput": { "CommandLine": "cat probe.txt", "Cwd": "/workspace" } }),
            );
            send(
                &json!({ "jsonrpc": "2.0", "id": "perm1", "method": "session/request_permission", "params": {
                "sessionId": session,
                "toolCall": { "toolCallId": "fc28", "kind": "execute", "title": "Run run_command?", "rawInput": { "CommandLine": "cat probe.txt" } },
                "options": [
                    { "optionId": "remember-this-command", "name": "Allow always", "kind": "allow_always" },
                    { "optionId": "run-this-time", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "stop-this-command", "name": "Deny", "kind": "reject_once" }
                ] } }),
            );
            let answer = self.answer("perm1");
            let chosen = answer
                .as_ref()
                .and_then(|a| a["result"]["outcome"]["optionId"].as_str())
                .unwrap_or("cancelled")
                .to_owned();
            if chosen == "run-this-time" || chosen == "remember-this-command" {
                update(
                    session,
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": "fc28", "status": "completed",
                            "rawOutput": { "commandLine": "cat probe.txt", "workingDir": "/workspace", "exitCode": 0, "exit_code": 0, "combinedOutput": "after\n", "formatted_output": "after\n" } }),
                );
            } else {
                update(
                    session,
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": "fc28", "status": "failed" }),
                );
            }
            chunk(session, &format!("permission: {chosen}"));
            reply(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if text.contains("question") {
            send(
                &json!({ "jsonrpc": "2.0", "id": "q1", "method": "session/request_permission", "params": {
                "sessionId": session,
                "toolCall": { "toolCallId": "interaction_9960062f", "status": "pending", "title": "Which color?", "rawInput": {} },
                "options": [{ "optionId": "1", "name": "Red", "kind": "allow_once" }, { "optionId": "2", "name": "Blue", "kind": "allow_once" }]
            } }),
            );
            let answer = self.answer("q1");
            let chosen = answer
                .as_ref()
                .and_then(|a| a["result"]["outcome"]["optionId"].as_str())
                .unwrap_or("none")
                .to_owned();
            chunk(session, &format!("picked {chosen}"));
            reply(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if text.contains("ask") {
            send(
                &json!({ "jsonrpc": "2.0", "id": "form1", "method": "elicitation/create", "params": {
                "sessionId": session, "mode": "form", "message": "The agent has 2 questions.",
                "requestedSchema": { "type": "object", "properties": {
                    "q1": { "type": "string", "title": "Which target?", "oneOf": [{ "const": "1", "title": "staging" }, { "const": "2", "title": "production" }] },
                    "q1_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" },
                    "q10": { "type": "string", "title": "Ship it?", "oneOf": [{ "const": "1", "title": "Yes" }] },
                    "q10_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" },
                    "q2": { "type": "array", "title": "Which stages?", "items": { "anyOf": [{ "const": "1", "title": "Types" }, { "const": "2", "title": "Tests" }] } },
                    "q2_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" }
                } } } }),
            );
            let answer = self.answer("form1");
            let result = answer.map(|a| a["result"].clone()).unwrap_or(Value::Null);
            chunk(session, &format!("form: {result}"));
            reply(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if text.contains("quota") {
            self.log_error(session, "Error 429, Message: Quota exhausted for test model., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:googleapis.com metadata:map[quotaResetDelay:3600s quotaResetTimeStamp:2026-11-09T01:05:00Z] reason:QUOTA_EXHAUSTED]]");
            chunk(session, "Something went wrong.");
            reply(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        chunk(
            session,
            &format!(
                "echo: {text} [model={} thinking={} mode={} auth={}]",
                self.model, self.thinking, self.mode, self.authed
            ),
        );
        update(
            session,
            json!({ "sessionUpdate": "usage_update", "used": 10, "size": 1000 }),
        );
        reply(id, json!({ "stopReason": "end_turn" }));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let profile = PathBuf::from(arg("--gemini-dir").unwrap_or_else(|| ".".into()));
    let data = profile.join(arg("--app-data-dir").unwrap_or_else(|| "antigravity-acp".into()));
    let _ = std::fs::create_dir_all(&data);
    let version = std::env::var("OCHRE_FAKE_AGY_VERSION").unwrap_or_else(|_| "1.5.21".into());
    if args.iter().any(|a| a == "--login") {
        println!("Opening Google sign-in.");
        println!(
            "https://accounts.google.com/o/oauth2/auth?client_id=fake&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&scope=openid&state=fakestate"
        );
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let line = line.trim();
        if line == "good-code" || line.contains("code=good-code") {
            let _ = std::fs::write(data.join("acp_token.json"), "{}");
            println!("Signed in.");
            return;
        }
        eprintln!("bad code");
        std::process::exit(1);
    }
    let stdin: &'static std::io::Stdin = Box::leak(Box::new(std::io::stdin()));
    let mut agent = Agent {
        data,
        model: "gemini-3-flash".into(),
        thinking: "low".into(),
        mode: "default".into(),
        authed: "none".into(),
        lines: stdin.lock().lines(),
    };
    while let Some(v) = agent.next() {
        let id = v["id"].clone();
        let p = v["params"].clone();
        match v["method"].as_str().unwrap_or_default() {
            "initialize" => reply(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        "promptCapabilities": { "image": true, "audio": true, "embeddedContext": true },
                        "sessionCapabilities": { "list": {}, "resume": {} },
                        "auth": { "logout": {} },
                        "_meta": { "antigravity": { "systemPrompt": { "append": true } } }
                    },
                    "authMethods": [{ "id": "oauth-personal", "name": "Log in with Google" }],
                    "agentInfo": { "name": "Antigravity ACP Server", "title": "Google Antigravity", "version": version }
                }),
            ),
            "authenticate" => match p["methodId"].as_str().unwrap_or_default() {
                "oauth-personal" if agent.token().exists() => {
                    agent.authed = "oauth-personal".into();
                    reply(&id, json!({}));
                }
                "oauth-business" => {
                    println!(
                        "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?client_id=fake&redirect_uri=http%3A%2F%2F127.0.0.1%3A4567%2F&response_type=code&state=s1"
                    );
                    let _ = std::fs::write(agent.token(), "{}");
                    agent.authed = "oauth-business".into();
                    reply(&id, json!({}));
                }
                "gemini-api-key"
                    if std::env::var("GEMINI_API_KEY").is_ok_and(|k| !k.is_empty()) =>
                {
                    agent.authed = "gemini-api-key".into();
                    reply(&id, json!({}));
                }
                "gemini-api-key" => fail(&id, -32602, "Missing GEMINI_API_KEY"),
                _ => fail(
                    &id,
                    -32603,
                    "No browser is available here. Run agy with --login.",
                ),
            },
            "logout" => {
                let _ = std::fs::remove_file(agent.token());
                reply(&id, json!({}));
            }
            "session/new" | "session/resume" if agent.authed == "none" => {
                fail(&id, -32000, "Authentication required")
            }
            "session/new" => {
                let s = agent.session(SESSION);
                reply(&id, s);
            }
            "session/resume" => {
                let sid = p["sessionId"].as_str().unwrap_or(SESSION).to_owned();
                let s = agent.session(&sid);
                reply(&id, s);
            }
            "session/set_config_option" => {
                let value = p["value"].as_str().unwrap_or_default().to_owned();
                match p["configId"].as_str() {
                    Some("model") if value.starts_with("gemini-3-") => agent.model = value,
                    Some("model") => {
                        fail(&id, -32602, "Unknown model");
                        continue;
                    }
                    Some("thinking") => agent.thinking = value,
                    _ => {}
                }
                let config = agent.config();
                reply(&id, json!({ "configOptions": config }));
            }
            "session/set_mode" => {
                let mode = p["modeId"].as_str().unwrap_or_default().to_owned();
                if mode == "yolo" || mode == "auto_edit" {
                    fail(&id, -32602, "Unsupported mode");
                } else {
                    agent.mode = mode;
                    reply(&id, json!({}));
                }
            }
            "session/prompt" => {
                let session = p["sessionId"].as_str().unwrap_or(SESSION).to_owned();
                let text = p["prompt"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                agent.prompt(&id, &session, &text);
            }
            "session/cancel" => {}
            _ if !id.is_null() => fail(&id, -32601, "Method not found"),
            _ => {}
        }
    }
}
