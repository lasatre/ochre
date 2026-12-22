//! A stand-in ACP agent for tests and headless checks (any `*_BIN` override of an ACP provider):
//! ACP v1 on stdio with a model select, a reasoning select and session modes, `authenticate`,
//! and a turn that echoes the message with the session's settings, e.g.
//! `echo: hi [model=big effort=high mode=auto args=acp]`.
//!
//! `OCHRE_FAKE_ACP_AUTH` names the auth method it advertises (none by default). With
//! `OCHRE_FAKE_ACP_SIGNED_IN` (a file path) it requires a sign-in: `session/new` is refused until
//! the file exists. It then advertises an agent method `browser` (which asks the client to open a
//! link, then signs in), a terminal method `terminal` (`<agent> login` signs in and exits 0), and
//! `logout` (which removes the file).
//!
//! `OCHRE_FAKE_ACP_REFUSE_MODEL` refuses every model change. `OCHRE_FAKE_ACP_PLAN_MODE` adds a
//! session mode `plan`. The echo ends ` told=plan` once a prompt carried Ochre's Plan
//! instructions. `hang` waits for `session/cancel`; `crash` exits at once. With
//! `OCHRE_FAKE_ACP_SESSIONS=lost` the agent can load sessions but has none.

use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let marker = std::env::var_os("OCHRE_FAKE_ACP_SIGNED_IN").map(std::path::PathBuf::from);
    if args.iter().any(|a| a == "login") {
        println!("Signing in to the fake agent...");
        if std::env::var_os("OCHRE_FAKE_ACP_LOGIN_WAIT").is_some() {
            println!("Press Enter to finish signing in.");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
        }
        if let Some(m) = &marker {
            let _ = std::fs::write(m, "yes");
        }
        println!("Signed in.");
        return;
    }
    let signed_in = || marker.as_ref().is_none_or(|m| m.exists());
    let mut pending_auth: Option<Value> = None;
    // `OCHRE_FAKE_ACP_SESSIONS`: two stored sessions to list, load (replaying one exchange) and
    // delete.
    let sessions = std::env::var_os("OCHRE_FAKE_ACP_SESSIONS").is_some();
    let lost = std::env::var("OCHRE_FAKE_ACP_SESSIONS").is_ok_and(|v| v == "lost");
    let plan_mode = std::env::var_os("OCHRE_FAKE_ACP_PLAN_MODE").is_some();
    let mut told = "";
    let mut hanging: Option<Value> = None;
    let mut model = "small".to_owned();
    let mut effort = "low".to_owned();
    let mut mode = "ask".to_owned();
    let mut authed = "none".to_owned();
    let auth = std::env::var("OCHRE_FAKE_ACP_AUTH").ok();
    let config = |model: &str, effort: &str| {
        json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select",
              "currentValue": model,
              "options": [{ "value": "small", "name": "Small" }, { "value": "big", "name": "Big" }] },
            { "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
              "currentValue": effort,
              "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }] }
        ])
    };
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = v["id"].clone();
        let p = &v["params"];
        match v["method"].as_str().unwrap_or_default() {
            "initialize" => {
                let mut methods: Vec<Value> =
                    auth.iter().map(|a| json!({ "id": a, "name": a })).collect();
                if marker.is_some() {
                    methods.push(json!({ "id": "browser", "name": "Sign in with the browser" }));
                    methods.push(json!({ "id": "terminal", "name": "Sign in in a terminal", "type": "terminal", "args": ["login"] }));
                }
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": sessions,
                        "auth": { "logout": {} },
                        "sessionCapabilities": if sessions { json!({ "list": {}, "delete": {} }) } else { json!({}) },
                    },
                    "authMethods": methods,
                } }));
            }
            "authenticate" if p["methodId"] == "browser" => {
                // Ask the client to open a link; signed in once it answers.
                pending_auth = Some(id.clone());
                send(
                    &json!({ "jsonrpc": "2.0", "id": "e1", "method": "elicitation/create", "params": {
                    "mode": "url", "url": "https://example.com/fake-sign-in", "elicitationId": "el1",
                    "message": "Open the link to sign in."
                } }),
                );
            }
            "session/list" => send(
                &json!({ "jsonrpc": "2.0", "id": id, "result": { "sessions": [
                { "sessionId": "old-1", "cwd": p["cwd"], "title": "Fix the parser", "updatedAt": "2026-11-30T10:00:00Z" },
                { "sessionId": "old-2", "cwd": p["cwd"], "title": "Write docs" }
            ] } }),
            ),
            "session/load" if lost => send(
                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32002, "message": "Resource not found: session" } }),
            ),
            "session/load" => {
                told = " loaded=1";
                let sid = p["sessionId"].clone();
                for (kind, text) in [
                    // As the prompt was sent: Ochre's instructions lead the first one.
                    (
                        "user_message_chunk",
                        "<ochre_instructions>\n## Ochre\n</ochre_instructions>\n\n<user_req",
                    ),
                    (
                        "user_message_chunk",
                        "uest>\nFix the parser\n</user_request>",
                    ),
                    ("agent_message_chunk", "Fixed "),
                    ("agent_message_chunk", "it."),
                ] {
                    send(
                        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": sid,
                        "update": { "sessionUpdate": kind, "messageId": kind, "content": { "type": "text", "text": text } } } }),
                    );
                }
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            }
            "session/delete" => send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            "logout" => {
                if let Some(m) = &marker {
                    let _ = std::fs::remove_file(m);
                }
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            }
            "session/new" if !signed_in() => send(
                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } }),
            ),
            "authenticate" => {
                authed = p["methodId"].as_str().unwrap_or_default().to_owned();
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            }
            "session/new" => {
                let mut modes = vec![
                    json!({ "id": "ask", "name": "Ask" }),
                    json!({ "id": "auto", "name": "Auto" }),
                ];
                if plan_mode {
                    modes.push(json!({ "id": "plan", "name": "Plan" }));
                }
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {
                    "sessionId": "fake-session",
                    "configOptions": config(&model, &effort),
                    "modes": { "currentModeId": mode, "availableModes": modes },
                } }));
            }
            "session/set_config_option"
                if p["configId"] == "model"
                    && std::env::var_os("OCHRE_FAKE_ACP_REFUSE_MODEL").is_some() =>
            {
                send(
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "That model is not available on this plan" } }),
                );
            }
            "session/set_config_option" => {
                let value = p["value"].as_str().unwrap_or_default().to_owned();
                match p["configId"].as_str() {
                    Some("model") => model = value,
                    Some("effort") => effort = value,
                    _ => {}
                }
                send(
                    &json!({ "jsonrpc": "2.0", "id": id, "result": { "configOptions": config(&model, &effort) } }),
                );
            }
            "session/set_mode" => {
                mode = p["modeId"].as_str().unwrap_or_default().to_owned();
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            }
            "session/prompt" => {
                let text = p["prompt"][0]["text"].as_str().unwrap_or_default();
                // The user's words, without the instructions that lead the first prompt.
                let said = text
                    .split("<user_request>\n")
                    .nth(1)
                    .and_then(|t| t.split("\n</user_request>").next())
                    .unwrap_or(text);
                if text.contains("interaction mode: Plan") {
                    told = " told=plan";
                }
                if said == "hang" {
                    hanging = Some(id);
                    continue;
                }
                if said == "crash" {
                    std::process::exit(3);
                }
                send(
                    &json!({ "jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": "fake-session",
                    "update": { "sessionUpdate": "agent_message_chunk", "messageId": "m1",
                        "content": { "type": "text",
                            "text": format!("echo: {said} [model={model} effort={effort} mode={mode} auth={authed} args={}{told}]", args.join(" ")) } },
                } }),
                );
                send(
                    &json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                );
            }
            "session/cancel" => {
                if let Some(id) = hanging.take() {
                    send(
                        &json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } }),
                    );
                }
            }
            "" if v["id"] == "e1" => {
                if v["result"]["action"] == "accept"
                    && let Some(m) = &marker
                {
                    let _ = std::fs::write(m, "yes");
                }
                if let Some(auth_id) = pending_auth.take() {
                    send(&json!({ "jsonrpc": "2.0", "id": auth_id, "result": {} }));
                }
            }
            _ if !id.is_null() => send(
                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } }),
            ),
            _ => {}
        }
    }
}
