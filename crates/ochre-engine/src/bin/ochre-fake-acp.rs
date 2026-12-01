//! A stand-in ACP agent for tests and headless checks (any `*_BIN` override of an ACP provider):
//! ACP v1 on stdio with a model select, a reasoning select and session modes, `authenticate`,
//! and a turn that echoes the message with the session's settings, e.g.
//! `echo: hi [model=big effort=high mode=auto args=acp]`.
//!
//! `OCHRE_FAKE_ACP_AUTH` names the auth method it advertises (none by default).

use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
            "initialize" => send(&json!({ "jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": 1,
                "agentCapabilities": { "loadSession": false },
                "authMethods": auth.iter().map(|a| json!({ "id": a, "name": a })).collect::<Vec<_>>(),
            } })),
            "authenticate" => {
                authed = p["methodId"].as_str().unwrap_or_default().to_owned();
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            }
            "session/new" => send(&json!({ "jsonrpc": "2.0", "id": id, "result": {
                "sessionId": "fake-session",
                "configOptions": config(&model, &effort),
                "modes": { "currentModeId": mode, "availableModes": [
                    { "id": "ask", "name": "Ask" }, { "id": "auto", "name": "Auto" }
                ] },
            } })),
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
                send(
                    &json!({ "jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": "fake-session",
                    "update": { "sessionUpdate": "agent_message_chunk", "messageId": "m1",
                        "content": { "type": "text",
                            "text": format!("echo: {said} [model={model} effort={effort} mode={mode} auth={authed} args={}]", args.join(" ")) } },
                } }),
                );
                send(
                    &json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                );
            }
            "session/cancel" => {}
            _ if !id.is_null() => send(
                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } }),
            ),
            _ => {}
        }
    }
}
