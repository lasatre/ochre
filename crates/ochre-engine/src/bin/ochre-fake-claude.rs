//! A scripted stand-in for `claude -p --input-format stream-json --output-format stream-json`,
//! for engine tests and UI work without spending model usage (T3's "Replay (dev)" provider).
//! It speaks the same stdio protocol the Claude adapter reads; each prompt picks a behavior:
//!
//! - `write:<file>`: asks to use Write (can_use_tool); on allow writes `<file>` in the cwd.
//!   `write:<file>=<text>` writes `<text>` instead (a backslash and n is a new line).
//! - `ask`: asks an AskUserQuestion with options Red / Blue, then replies with the answer;
//!   `ask2` adds a second, multi-select question.
//! - `fail`: ends the turn with an error result.
//! - `OCHRE_FAKE_CLAUDE_FAIL_FORK=1`: `--fork-session` exits at once, the way a missing session does.
//! - `hang`: waits until it receives an interrupt.
//! - `mcp-script:<file>`: runs the tool calls of a JSON list (`{name, arguments}` or
//!   `{sleep_ms}`; an argument `"@tab"` is the last tabId an answer carried, `"@auth"` the last `authChallengeId`) on the `ochre` MCP server and writes every answer to `<file>.out.json`. An
//!   argument written `aria-ref=@text` becomes the ref of the line of the last
//!   `preview_snapshot` tree that contains `text`. An `html_render` call is also shown on the thread as a tool call.
//! - `--version` and `auth status --json` answer for provider checks (`OCHRE_FAKE_CLAUDE_AUTH=out`
//!   reports signed out).
//! - anything else: replies `echo: <prompt> [resume-at=<id or none>]`.

use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn emit(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn uuid() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

struct Fake {
    session: String,
    lines: std::io::Lines<std::io::StdinLock<'static>>,
}

impl Fake {
    fn assistant(&self, content: Value) {
        emit(&json!({
            "type": "assistant",
            "uuid": uuid(),
            "parent_tool_use_id": null,
            "session_id": self.session,
            "message": { "role": "assistant", "content": [content] },
        }));
    }

    fn text(&self, text: &str) {
        // Usage as Claude Code streams it: 45k tokens of context in.
        emit(&json!({
            "type": "stream_event",
            "parent_tool_use_id": null,
            "event": { "type": "message_start", "message": { "usage": {
                "input_tokens": 12, "cache_read_input_tokens": 40000,
                "cache_creation_input_tokens": 5000, "output_tokens": 1
            } } },
        }));
        for part in [&text[..text.len() / 2], &text[text.len() / 2..]] {
            emit(&json!({
                "type": "stream_event",
                "parent_tool_use_id": null,
                "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": part } },
            }));
        }
        self.assistant(json!({ "type": "text", "text": text }));
    }

    fn result(&self, error: Option<&str>) {
        emit(&json!({
            "type": "result",
            "subtype": if error.is_some() { "error_during_execution" } else { "success" },
            "is_error": error.is_some(),
            "result": error.unwrap_or("done"),
            "session_id": self.session,
            "modelUsage": { "claude-fake": { "contextWindow": 200000 } },
        }));
    }

    /// Sends a control request and returns the host's response body, answering anything else
    /// that arrives meanwhile.
    fn ask_host(&mut self, request: Value) -> Option<Value> {
        let id = uuid();
        emit(&json!({ "type": "control_request", "request_id": id, "request": request }));
        loop {
            let line = self.lines.next()?.ok()?;
            let v: Value = serde_json::from_str(&line).ok()?;
            if v["type"] == "control_response" && v["response"]["request_id"] == id.as_str() {
                return Some(v["response"]["response"].clone());
            }
        }
    }

    fn tool_round(&self, name: &str, input: Value, output: &str, is_error: bool) {
        let call = uuid();
        self.assistant(json!({ "type": "tool_use", "id": call, "name": name, "input": input }));
        emit(&json!({
            "type": "user",
            "parent_tool_use_id": null,
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": call, "content": output, "is_error": is_error }
            ] },
        }));
    }

    fn turn(&mut self, prompt: &str) {
        if let Some(file) = prompt.strip_prefix("write:") {
            let (file, content) = match file.split_once('=') {
                Some((file, text)) => (file.trim(), text.replace("\\n", "\n")),
                None => (file.trim(), "written by the fake\n".to_owned()),
            };
            let input = json!({ "file_path": file, "content": content });
            let answer = self.ask_host(
                json!({ "subtype": "can_use_tool", "tool_name": "Write", "input": input }),
            );
            if answer.as_ref().is_some_and(|a| a["behavior"] == "allow") {
                let _ = std::fs::write(file, &content);
                self.tool_round("Write", input, "File created", false);
                self.text("wrote it");
            } else {
                self.tool_round("Write", input, "denied", true);
                self.text("not allowed");
            }
            self.result(None);
        } else if prompt.trim() == "ask" || prompt.trim() == "ask2" {
            let mut questions = vec![json!({
                "question": "Which color?", "header": "Color", "multiSelect": false,
                "options": [{ "label": "Red", "description": "" }, { "label": "Blue", "description": "" }],
            })];
            if prompt.trim() == "ask2" {
                questions.push(json!({
                    "question": "Which sizes?", "header": "Sizes", "multiSelect": true,
                    "options": [
                        { "label": "Small", "description": "For phones" },
                        { "label": "Large", "description": "For desktops" },
                    ],
                }));
            }
            let input = json!({ "questions": questions });
            let answer = self.ask_host(json!({ "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input }));
            let picked = answer
                .as_ref()
                .and_then(|a| a["updatedInput"]["answers"]["Which color?"].as_str())
                .unwrap_or("no answer")
                .to_owned();
            self.text(&format!("you picked {picked}"));
            self.result(None);
        } else if prompt.trim() == "plan" {
            // Plan mode: propose a plan the way Claude does, through ExitPlanMode.
            let plan = "# Paint the fence

1. Sand it
2. Paint it";
            let answer = self.ask_host(json!({ "subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": { "plan": plan } }));
            let denied = answer.as_ref().is_some_and(|a| a["behavior"] == "deny");
            self.text(if denied {
                "waiting for feedback"
            } else {
                "plan approved"
            });
            self.result(None);
        } else if prompt.trim() == "slow" {
            // Waits mid-turn for a steered message, echoes it as --replay-user-messages does,
            // then answers it inside the same turn.
            while let Some(Ok(line)) = self.lines.next() {
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                if v["type"] == "user" {
                    emit(&v);
                    let text = v["message"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned();
                    self.text(&format!("steered: {text}"));
                    break;
                }
            }
            self.result(None);
        } else if prompt.trim() == "/compact" {
            emit(&json!({ "type": "system", "subtype": "status", "status": "compacting" }));
            emit(&json!({ "type": "system", "subtype": "compact_boundary",
                "compact_metadata": { "trigger": "manual", "pre_tokens": 968000, "post_tokens": 21900 } }));
            self.result(None);
        } else if prompt.trim() == "limit" {
            let resets = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                + 2;
            emit(&json!({ "type": "rate_limit_event", "rate_limit_info": {
                "status": "rejected", "rateLimitType": "five_hour", "resetsAt": resets
            } }));
            self.result(Some("You've hit your limit"));
        } else if let Some(file) = prompt.trim().strip_prefix("mcp-script:") {
            let ran = run_script(file.trim(), &|name, input, output, is_error| {
                self.tool_round(name, input, output, is_error)
            });
            self.text(&format!("ran {ran} calls"));
            self.result(None);
        } else if prompt.trim() == "show-args" {
            // What the session was started with, for tests of agent tools.
            let shown = json!({
                "mcp_config": arg("--mcp-config"),
                "allowed_tools": arg("--allowedTools"),
                "instructed": arg("--append-system-prompt").is_some(),
            });
            self.text(&shown.to_string());
            self.result(None);
        } else if let Some(task) = prompt.trim().strip_prefix("delegate:") {
            // Starts a delegated task through Ochre's tool and reports the call as Claude would.
            let input = json!({ "task": task });
            let out = call_ochre("delegate_task", input.clone())
                .map(|v| v.to_string())
                .unwrap_or_else(|e| format!("no answer: {e}"));
            self.tool_round("mcp__ochre__delegate_task", input, &out, false);
            self.text("delegated it");
            self.result(None);
        } else if prompt.trim() == "subagent" {
            // Claude Code's own subagent: the Agent call, task_started, the subagent's messages
            // (tagged with the call), task_notification, then the call's result.
            let call = uuid();
            let input = json!({ "description": "Look around", "prompt": "Find the config file" });
            self.assistant(
                json!({ "type": "tool_use", "id": call, "name": "Agent", "input": input }),
            );
            emit(
                &json!({ "type": "system", "subtype": "task_started", "task_id": "t1", "tool_use_id": call,
                "description": "Look around", "prompt": "Find the config file" }),
            );
            let read = uuid();
            emit(
                &json!({ "type": "assistant", "parent_tool_use_id": call, "message": { "role": "assistant", "content": [
                { "type": "text", "text": "Looking for it" },
                { "type": "tool_use", "id": read, "name": "Read", "input": { "file_path": "config.toml" } }
            ] } }),
            );
            emit(
                &json!({ "type": "user", "parent_tool_use_id": call, "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": read, "content": "key = 1" }
            ] } }),
            );
            emit(
                &json!({ "type": "system", "subtype": "task_notification", "task_id": "t1", "status": "completed", "summary": "Found config.toml" }),
            );
            emit(
                &json!({ "type": "user", "parent_tool_use_id": null, "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": call, "content": "Found config.toml" }
            ] } }),
            );
            self.text("the subagent found it");
            self.result(None);
        } else if prompt.trim() == "ask-secret" {
            // Calls Ochre's own `request_secret` as a real agent would, then says the answer.
            let answer = ask_secret().unwrap_or_else(|e| format!("no answer: {e}"));
            self.text(&answer);
            self.result(None);
        } else if prompt.trim() == "fail" {
            self.result(Some("boom"));
        } else if prompt.trim() == "hang" {
            while let Some(Ok(line)) = self.lines.next() {
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                if v["type"] == "control_request" && v["request"]["subtype"] == "interrupt" {
                    break;
                }
            }
            self.result(Some("interrupted"));
        } else {
            let at = arg("--resume-session-at").unwrap_or_else(|| "none".into());
            self.text(&format!("echo: {prompt} [resume-at={at}]"));
            self.result(None);
        }
    }
}

/// `acp`: a one-shot ACP agent for text generation tests. It asks once for a permission (which
/// must be refused) and answers the prompt with the same JSON the structured mode gives, split
/// across message chunks.
fn acp() {
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match v["method"].as_str() {
            Some("initialize") => emit(
                &json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "protocolVersion": 1 } }),
            ),
            Some("session/new") => {
                emit(&json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "sessionId": "s1" } }))
            }
            Some("session/prompt") => {
                let prompt = v["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default();
                emit(
                    &json!({ "jsonrpc": "2.0", "id": 900, "method": "session/request_permission",
                    "params": { "options": [{ "optionId": "allow", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }] } }),
                );
                let reply = if prompt.contains("You write concise git commit messages.") {
                    json!({ "subject": "OpenCode commit subject", "body": "" })
                } else {
                    json!({ "title": "OpenCode PR title", "body": "## Summary" })
                };
                let text = format!(
                    "Here it is:
```json
{reply}
```"
                );
                let (a, b) = text.split_at(text.len() / 2);
                for part in [a, b] {
                    emit(
                        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1",
                        "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": part } } } }),
                    );
                }
                emit(
                    &json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "stopReason": "end_turn" } }),
                );
            }
            None if v["id"] == 900 && v["result"]["outcome"]["optionId"] != "no" => {
                std::process::exit(3);
            }
            _ => {}
        }
    }
}

/// One `request_secret` call on the `ochre` server from `--mcp-config`, over plain HTTP/1.0.
fn ask_secret() -> Result<String, String> {
    call_ochre(
        "request_secret",
        json!({ "label": "GitHub token", "reason": "To publish the repository.", "url": "https://github.com/settings/tokens" }),
    )
    .map(|v| v.to_string())
}

/// Runs a list of tool calls and writes what each answered next to the file.
/// An `html_render` call is also reported to the thread as the tool call Claude would make, so its
/// page shows in the timeline; `report` says one call's name, input, output text and failure.
fn run_script(file: &str, report: &dyn Fn(&str, Value, &str, bool)) -> usize {
    let steps: Vec<Value> = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut tree = String::new();
    let mut last_tab = String::new();
    let mut last_auth = String::new();
    let mut out = Vec::new();
    for step in &steps {
        if let Some(ms) = step["sleep_ms"].as_u64() {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            continue;
        }
        let name = step["name"].as_str().unwrap_or_default();
        let mut arguments = step["arguments"].clone();
        if let Some(map) = arguments.as_object_mut() {
            for value in map.values_mut() {
                if value.as_str() == Some("@tab") {
                    *value = json!(last_tab);
                }
                if value.as_str() == Some("@auth") {
                    *value = json!(last_auth);
                }
                if let Some(text) = value.as_str().and_then(|v| v.strip_prefix("aria-ref=@")) {
                    let found = tree
                        .lines()
                        .find(|l| l.contains(text))
                        .and_then(|l| l.split("[ref=").nth(1))
                        .and_then(|r| r.split(']').next())
                        .unwrap_or("missing");
                    *value = json!(format!("aria-ref={found}"));
                }
            }
        }
        let started = std::time::Instant::now();
        let answer = call_ochre_raw(name, arguments.clone());
        if name == "preview_snapshot"
            && let Ok(result) = &answer
            && let Some(t) = result["structuredContent"]["accessibilityTree"].as_str()
        {
            tree = t.to_owned();
        }
        if let Ok(result) = &answer
            && let Some(id) = result["structuredContent"]["dialog"]["authChallengeId"].as_str()
        {
            id.clone_into(&mut last_auth);
        }
        if let Ok(result) = &answer
            && let Some(tab) = result["structuredContent"]["tabId"].as_str()
        {
            tab.clone_into(&mut last_tab);
        }
        if name == "html_render"
            && let Ok(result) = &answer
        {
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            let failed = result["isError"] == true;
            report("mcp__ochre__html_render", arguments.clone(), text, failed);
        }
        out.push(json!({
            "name": name,
            "arguments": arguments,
            "ms": started.elapsed().as_millis() as u64,
            "answer": answer.unwrap_or_else(|e| json!({ "transport_error": e })),
        }));
    }
    let _ = std::fs::write(
        format!("{file}.out.json"),
        serde_json::to_string_pretty(&out).unwrap_or_default(),
    );
    steps.len()
}

/// One tool call on the `ochre` server from `--mcp-config`, over plain HTTP/1.0.
fn call_ochre(name: &str, arguments: Value) -> Result<Value, String> {
    call_ochre_raw(name, arguments).map(|r| r["structuredContent"].clone())
}

/// [`call_ochre`] with the whole result (its content blocks and `isError`).
fn call_ochre_raw(name: &str, arguments: Value) -> Result<Value, String> {
    use std::io::{Read, Write};
    let config: Value = serde_json::from_str(&arg("--mcp-config").ok_or("no --mcp-config")?)
        .map_err(|e| e.to_string())?;
    let server = &config["mcpServers"]["ochre"];
    let url = server["url"].as_str().ok_or("no ochre server")?;
    let auth = server["headers"]["Authorization"]
        .as_str()
        .unwrap_or_default();
    let addr = url
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": name,
        "arguments": arguments
    }})
    .to_string();
    let mut stream = std::net::TcpStream::connect(&addr).map_err(|e| e.to_string())?;
    write!(
        stream,
        "POST /mcp HTTP/1.0\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| e.to_string())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).map_err(|e| e.to_string())?;
    let reply: Value = serde_json::from_str(raw.split_once("\r\n\r\n").map_or("", |(_, b)| b))
        .map_err(|e| e.to_string())?;
    Ok(reply["result"].clone())
}

fn main() {
    // `claude --version`, and `claude auth status --json`: signed in unless
    // `OCHRE_FAKE_CLAUDE_AUTH=out` (set it in the provider's environment settings).
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("2.1.0 (Claude Code, fake)");
        return;
    }
    if std::env::args().skip(1).take(2).eq(["auth", "status"]) {
        let out = std::env::var("OCHRE_FAKE_CLAUDE_AUTH").is_ok_and(|v| v == "out");
        if out {
            println!("{}", json!({ "loggedIn": false, "authMethod": "none" }));
            std::process::exit(1);
        }
        println!(
            "{}",
            json!({ "loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty" })
        );
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("acp") {
        acp();
        return;
    }
    // One-shot structured calls (titles, branch names): prompt on stdin, one JSON result out.
    if std::env::args().any(|a| a == "--json-schema") {
        let mut prompt = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
        // Branch names: the first message's first three words, so seeded names are readable.
        let structured = if prompt.contains("You write concise git commit messages.") {
            json!({ "subject": "Fake commit subject", "body": "", "branch": "fake-change" })
        } else if prompt.contains("You write source control change request content.") {
            json!({ "title": "Fake PR title", "body": "## Summary
- Fake change

## Testing
- Not run" })
        } else if prompt.contains("git branch names") {
            let message = prompt.split_once("User message:").map_or("", |(_, m)| m);
            let words: Vec<&str> = message.split_whitespace().take(3).collect();
            json!({ "branch": format!("fake-{}", words.join("-")) })
        } else {
            let title = if prompt.contains("Regenerate") {
                "Regenerated Fake Title"
            } else {
                "Fake Generated Title"
            };
            json!({ "title": title, "needsRefinement": false })
        };
        emit(&json!({
            "type": "result",
            "is_error": false,
            "result": "",
            "structured_output": structured,
        }));
        return;
    }
    // `OCHRE_FAKE_CLAUDE_FAIL_FORK=1`: the conversation to branch is gone, as with a real
    // Claude whose transcript was deleted.
    if std::env::args().any(|a| a == "--fork-session")
        && std::env::var_os("OCHRE_FAKE_CLAUDE_FAIL_FORK").is_some()
    {
        eprintln!("No conversation found with session ID");
        std::process::exit(1);
    }
    let session = if std::env::args().any(|a| a == "--fork-session") {
        uuid()
    } else {
        arg("--resume").unwrap_or_else(uuid)
    };
    let stdin: &'static std::io::Stdin = Box::leak(Box::new(std::io::stdin()));
    let mut fake = Fake {
        session,
        lines: stdin.lock().lines(),
    };
    emit(&json!({
        "type": "system",
        "subtype": "init",
        "session_id": fake.session,
        "slash_commands": ["compact", "init", "review", "context", "doc-writer"],
        "skills": ["doc-writer"],
    }));
    while let Some(Ok(line)) = fake.lines.next() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("user") => {
                // The text block follows any image blocks; images are counted in the echo.
                let blocks = v["message"]["content"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let images = blocks.iter().filter(|b| b["type"] == "image").count();
                let text = blocks
                    .iter()
                    .find_map(|b| b["text"].as_str())
                    .unwrap_or_default();
                let prompt = if images > 0 {
                    format!("{text} [images={images}]")
                } else {
                    text.to_owned()
                };
                fake.turn(&prompt);
            }
            Some("control_request") => emit(&json!({
                "type": "control_response",
                "response": { "subtype": "success", "request_id": v["request_id"], "response": {} },
            })),
            _ => {}
        }
    }
}
