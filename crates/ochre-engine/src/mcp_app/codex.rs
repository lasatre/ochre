//! What Codex's app-server gives an MCP app (T3's `CodexAdapterV2` `mcpApps` and capture): the
//! tools of the app's server (`mcpServerStatus/list`), its documents (`mcpServer/resource/read`)
//! and calls from the app back to its server (`mcpServer/tool/call`). The requests go through
//! the running session as [`crate::provider::SessionInput::Control`], `{method, params}`, with the
//! thread's id added.

use std::path::Path;

use ochre_core::{Item, ItemKind, ThreadId};
use serde_json::{Value, json};

use super::claude::{CAPTURE_TIMEOUT, Control, ToolInfo, store};
use super::{normalize_call_tool_result, output_with_app, snapshot, tool_callable_by_app};

/// The tool call an app belongs to.
pub struct Call<'a> {
    pub server: &'a str,
    pub tool: &'a str,
    pub uri: &'a str,
}

async fn ask(control: &dyn Control, method: &str, params: Value) -> Result<Value, String> {
    control
        .request(json!({ "method": method, "params": params }))
        .await
}

impl crate::Ochre {
    /// Starts the sign-in of the thread's Codex to one of its MCP servers (T3's
    /// `mcpSignIn.start`): the page to approve on, or `None` when the server is connected after
    /// all. Codex takes the answer itself, on this computer, and reconnects the server.
    pub async fn mcp_sign_in(
        &self,
        thread: &ThreadId,
        server: &str,
    ) -> Result<Option<String>, crate::OchreError> {
        let invalid = |m: String| crate::OchreError::from(ochre_core::CommandError::Invalid(m));
        let codex = self
            .read(|s| s.threads.get(thread).map(|t| t.provider))
            .is_some_and(|p| p == ochre_core::ProviderKind::Codex);
        let session = self.session_sender(thread).filter(|_| codex);
        let Some(control) = session else {
            return Err(invalid(format!(
                "Codex is not running in this thread. Send it a message, then sign in to {server}."
            )));
        };
        // A row can outlive its problem, as when another client signed the server in.
        let status = ask(
            &control,
            "mcpServerStatus/list",
            json!({ "serverName": server, "detail": "toolsAndAuthOnly" }),
        )
        .await
        .unwrap_or_default();
        let connected = status["data"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["name"] == server && s["runtimeStatus"] == "connected");
        if connected {
            return Ok(None);
        }
        let reply = ask(&control, "mcpServer/oauth/login", json!({ "name": server }))
            .await
            .map_err(|e| invalid(format!("Failed to start a Codex MCP sign-in. {e}")))?;
        reply["authorizationUrl"]
            .as_str()
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(|u| Some(u.to_owned()))
            .ok_or_else(|| {
                invalid(format!(
                    "Codex returned a sign-in page for {server} that Ochre can't open."
                ))
            })
    }
}

/// The tool of `server` called `name`, as the server lists it.
async fn find_tool(
    control: &dyn Control,
    server: &str,
    name: &str,
) -> Result<Option<Value>, String> {
    let reply = ask(
        control,
        "mcpServerStatus/list",
        json!({ "serverName": server, "detail": "toolsAndAuthOnly" }),
    )
    .await
    .map_err(|e| format!("Failed to list Codex MCP tools: {e}"))?;
    Ok(reply["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["name"] == server)
        .and_then(|s| s["tools"].as_object())
        .and_then(|tools| tools.values().find(|t| t["name"] == name).cloned()))
}

/// What an app may know about one of its server's tools (T3's `toolInfo`). Codex lists a tool in
/// MCP's own shape, so it goes to the app as it is.
pub async fn tool_info(
    control: &dyn Control,
    server: &str,
    name: &str,
) -> Result<ToolInfo, String> {
    let tool = find_tool(control, server, name).await?;
    Ok(match tool {
        None => ToolInfo {
            callable: false,
            read_only: false,
            title: None,
            tool: None,
        },
        Some(tool) => ToolInfo {
            callable: tool_callable_by_app(&tool["_meta"]),
            read_only: tool["annotations"]["readOnlyHint"] == true,
            title: tool["title"].as_str().map(str::to_owned),
            tool: Some(tool),
        },
    })
}

/// T3's `callTool`: an app calls a tool of its own server.
pub async fn call_tool(
    control: &dyn Control,
    server: &str,
    name: &str,
    arguments: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let tool = find_tool(control, server, name)
        .await?
        .ok_or("tool-not-callable")?;
    if !tool_callable_by_app(&tool["_meta"]) {
        return Err("tool-not-callable".to_owned());
    }
    let reply = ask(
        control,
        "mcpServer/tool/call",
        json!({ "server": server, "tool": name, "arguments": arguments }),
    )
    .await
    .map_err(|e| format!("Codex MCP tool call failed: {e}"))?;
    Ok(normalize_call_tool_result(&reply))
}

/// T3's `readResource`.
pub async fn read_resource(
    control: &dyn Control,
    server: &str,
    uri: &str,
) -> Result<Value, String> {
    let reply = ask(
        control,
        "mcpServer/resource/read",
        json!({ "server": server, "uri": uri }),
    )
    .await
    .map_err(|e| format!("Codex MCP resource read failed: {e}"))?;
    Ok(json!({ "contents": reply["contents"] }))
}

/// What a finished tool call's item becomes when its tool has an app: the stored document and the
/// item with the reference in its output (T3's `captureMcpAppItem`). `None` when anything failed;
/// the item is then a plain tool row.
pub async fn capture(
    control: &dyn Control,
    attachments: &Path,
    thread: &ThreadId,
    item: &Item,
    call: &Call<'_>,
    result: &Value,
) -> Option<Item> {
    let ItemKind::ToolCall {
        call_id,
        name,
        input,
        is_error: false,
        ..
    } = &item.kind
    else {
        return None;
    };
    let work = async {
        let reply = read_resource(control, call.server, call.uri)
            .await
            .map_err(|e| tracing::warn!(error = %e, "could not read an MCP app document"))
            .ok()?;
        let contents = reply["contents"].as_array().cloned().unwrap_or_default();
        let id = super::new_attachment_id(thread)?;
        let (reference, html) = snapshot(id, call.server, call.tool, call.uri, &contents)?;
        store(attachments, &reference, &html).await.ok()?;
        Some(reference)
    };
    let reference = match tokio::time::timeout(CAPTURE_TIMEOUT, work).await {
        Ok(found) => found?,
        Err(_) => {
            tracing::warn!(tool = %name, "reading an MCP app timed out; showing a plain tool row");
            return None;
        }
    };
    Some(Item {
        kind: ItemKind::ToolCall {
            call_id: call_id.clone(),
            name: name.clone(),
            input: input.clone(),
            output: Some(output_with_app(
                &reference,
                &if result.is_null() {
                    json!({ "content": [] })
                } else {
                    normalize_call_tool_result(result)
                },
            )),
            is_error: false,
        },
        ..item.clone()
    })
}
