//! What Claude Code's control channel gives an MCP app (T3's `ClaudeAdapterV2` capture and
//! `mcpApps`): which tool a call was, the document its `_meta.ui.resourceUri` names, calls from
//! the app back to its server, and the permission rules that decide whether a call may run.
//!
//! The control requests are `mcp_status`, `mcp_read_resource` and `mcp_call` (with
//! `result_not_for_model`), plus `list_permission_rules`; they need a Claude Code that says
//! `mcp_tool_ui_meta_v1`, `mcp_read_resource_v1` and `mcp_call_result_not_for_model_v1` in its
//! `system/init`.

use std::path::Path;
use std::time::Duration;

use ochre_core::{Item, ItemKind, ThreadId};
use serde_json::{Value, json};

use super::{
    Reference, claude_tool_name, claude_tool_name_part, claude_tool_prefix,
    normalize_call_tool_result, output_with_app, snapshot, tool_callable_by_app, tool_resource_uri,
};
use crate::automation::BoxFut;

/// Without these, tools carry no `_meta.ui` and a model-shaped result would reach the app.
pub const CAPABILITIES: [&str; 3] = [
    "mcp_tool_ui_meta_v1",
    "mcp_read_resource_v1",
    "mcp_call_result_not_for_model_v1",
];
/// Captured inline in T3: a slow read delays only this session's stream, and only this long.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long one control request may take before it is given up.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

pub fn supports_mcp_apps<'a>(capabilities: impl Iterator<Item = &'a str> + Clone) -> bool {
    CAPABILITIES
        .iter()
        .all(|c| capabilities.clone().any(|have| have == *c))
}

/// A way to send Claude Code a control request on a running session and wait for its answer.
pub trait Control: Send + Sync {
    fn request(&self, request: Value) -> BoxFut<'_, Result<Value, String>>;
}

impl Control for tokio::sync::mpsc::UnboundedSender<crate::provider::SessionInput> {
    fn request(&self, request: Value) -> BoxFut<'_, Result<Value, String>> {
        Box::pin(async move {
            let (reply, answer) = tokio::sync::oneshot::channel();
            self.send(crate::provider::SessionInput::Control { request, reply })
                .map_err(|_| "The session has stopped.".to_owned())?;
            match tokio::time::timeout(REQUEST_TIMEOUT, answer).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err("The session has stopped.".to_owned()),
                Err(_) => Err("Claude Code did not answer in time.".to_owned()),
            }
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolStatus {
    pub name: String,
    pub description: Option<String>,
    pub read_only: Option<bool>,
    pub destructive: Option<bool>,
    pub open_world: Option<bool>,
    pub meta: Value,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerStatus {
    pub name: String,
    pub connected: bool,
    pub tools: Vec<ToolStatus>,
}

/// The servers of an `mcp_status` reply.
pub fn parse_statuses(reply: &Value) -> Vec<ServerStatus> {
    let servers = reply["mcpServers"].as_array().cloned().unwrap_or_default();
    servers
        .iter()
        .filter_map(|server| {
            let name = server["name"].as_str()?.to_owned();
            let tools = server["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|tool| {
                    let annotations = &tool["annotations"];
                    Some(ToolStatus {
                        name: tool["name"].as_str()?.to_owned(),
                        description: tool["description"].as_str().map(str::to_owned),
                        read_only: annotations["readOnly"].as_bool(),
                        destructive: annotations["destructive"].as_bool(),
                        open_world: annotations["openWorld"].as_bool(),
                        meta: tool["_meta"].clone(),
                    })
                })
                .collect();
            Some(ServerStatus {
                connected: server["status"] == "connected",
                name,
                tools,
            })
        })
        .collect()
}

/// Claude Code routes `mcp__a__b__tool` to server `a` even when `a__b` is connected, so either
/// prefix is ambiguous (T3's `claudeMcpServerPrefixOverlaps`).
pub fn prefix_overlaps(statuses: &[ServerStatus], server: &str) -> bool {
    let prefix = claude_tool_prefix(server);
    statuses.iter().any(|status| {
        if status.name == server {
            return false;
        }
        let other = claude_tool_prefix(&status.name);
        other.starts_with(&prefix) || prefix.starts_with(&other)
    })
}

/// The one connected server's tool a Claude tool name stands for; none when it is ambiguous
/// (T3's `findClaudeMcpTool`).
pub fn find_tool<'a>(
    statuses: &'a [ServerStatus],
    tool_name: &str,
) -> Option<(&'a ServerStatus, &'a ToolStatus)> {
    let mut matches = statuses.iter().filter(|s| s.connected).flat_map(|status| {
        let prefix = claude_tool_prefix(&status.name);
        let named = tool_name.starts_with(&prefix);
        status
            .tools
            .iter()
            .filter(move |tool| {
                named && format!("{prefix}{}", claude_tool_name_part(&tool.name)) == tool_name
            })
            .map(move |tool| (status, tool))
    });
    let first = matches.next()?;
    if matches.next().is_some() || prefix_overlaps(statuses, &first.0.name) {
        return None;
    }
    Some(first)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub behavior: String,
    pub rule: String,
    pub not_in_effect: bool,
}

/// The rules of a `list_permission_rules` reply; settings Claude could not parse leave rules
/// missing, so they fail it.
pub fn parse_rules(reply: &Value) -> Result<Vec<Rule>, String> {
    let state = &reply["state"];
    let errors = state["errors"].as_array().map_or(0, Vec::len);
    if errors > 0 {
        return Err(format!("Claude skipped {errors} settings file(s)"));
    }
    state["rules"]
        .as_array()
        .ok_or_else(|| "Claude's permission rules could not be read".to_owned())
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| {
                    Some(Rule {
                        behavior: rule["behavior"].as_str()?.to_owned(),
                        rule: rule["rule"].as_str()?.to_owned(),
                        not_in_effect: rule["notInEffect"].as_bool().unwrap_or(false),
                    })
                })
                .collect()
        })
}

/// Deliberately broader than Claude's matcher: Claude also matches rules against server aliases
/// that cannot be listed, and an alias may contain `__`, so any `mcp__` rule or wildcard may cover
/// any MCP tool (T3's `claudeRulesMayCoverMcpTools`). A false match only refuses a call, or asks.
pub fn rules_may_cover_mcp_tools(rules: &[Rule], behaviors: &[&str]) -> bool {
    rules.iter().any(|entry| {
        let name = entry.rule.split('(').next().unwrap_or(&entry.rule);
        behaviors.contains(&entry.behavior.as_str())
            && !entry.not_in_effect
            && (name.starts_with("mcp__") || name.contains('*'))
    })
}

/// A tool as an app sees it (T3's `claudeMcpToolForApps`): Claude reports `annotations` as
/// `readOnly`/`destructive`/`openWorld`, apps expect MCP's `*Hint` names. Calls from an app skip
/// Claude's permission check, so `readOnlyHint`, which skips Ochre's prompt, needs readable rules
/// (`None` when not) with no ask or deny rule that may cover the tool.
pub fn tool_for_apps(tool: &ToolStatus, rules: Option<&[Rule]>) -> Value {
    let read_only = match (tool.read_only, rules) {
        (Some(true), Some(rules)) if rules_may_cover_mcp_tools(rules, &["ask", "deny"]) => None,
        (Some(true), None) => None,
        (value, _) => value,
    };
    let mut annotations = serde_json::Map::new();
    if let Some(v) = read_only {
        annotations.insert("readOnlyHint".into(), json!(v));
    }
    if let Some(v) = tool.destructive {
        annotations.insert("destructiveHint".into(), json!(v));
    }
    if let Some(v) = tool.open_world {
        annotations.insert("openWorldHint".into(), json!(v));
    }
    let mut out = json!({
        "name": tool.name,
        // The CLI reports no input schemas; apps require one in `hostContext.toolInfo.tool`.
        "inputSchema": { "type": "object" },
        "annotations": annotations,
    });
    if let Some(description) = &tool.description {
        out["description"] = json!(description);
    }
    if !tool.meta.is_null() {
        out["_meta"] = tool.meta.clone();
    }
    out
}

fn ok_or_none<T, E>(result: Result<T, E>) -> Option<T> {
    result.ok()
}

/// The statuses of every server, refusing when another server's tool names overlap `server`'s.
pub async fn statuses(
    control: &dyn Control,
    server: Option<&str>,
) -> Result<Vec<ServerStatus>, String> {
    let reply = control
        .request(json!({ "subtype": "mcp_status" }))
        .await
        .map_err(|e| format!("Failed to list Claude MCP tools: {e}"))?;
    let statuses = parse_statuses(&reply);
    if let Some(server) = server
        && prefix_overlaps(&statuses, server)
    {
        return Err("Another MCP server's tool names overlap this app's server.".to_owned());
    }
    Ok(statuses)
}

/// What an app may know about one of its server's tools: whether it may call it, whether it asks
/// first, and the tool itself (T3's `toolInfo`).
#[derive(Clone, Debug, PartialEq)]
pub struct ToolInfo {
    pub callable: bool,
    pub read_only: bool,
    pub title: Option<String>,
    pub tool: Option<Value>,
}

pub async fn tool_info(
    control: &dyn Control,
    server: &str,
    name: &str,
) -> Result<ToolInfo, String> {
    let statuses = statuses(control, Some(server)).await?;
    let rules = control
        .request(json!({ "subtype": "list_permission_rules" }))
        .await
        .ok()
        .and_then(|reply| ok_or_none(parse_rules(&reply)));
    let tool = statuses
        .iter()
        .find(|s| s.name == server)
        .and_then(|s| s.tools.iter().find(|t| t.name == name));
    Ok(match tool {
        None => ToolInfo {
            callable: false,
            read_only: false,
            title: None,
            tool: None,
        },
        Some(tool) => {
            let for_apps = tool_for_apps(tool, rules.as_deref());
            ToolInfo {
                callable: tool_callable_by_app(&tool.meta),
                read_only: for_apps["annotations"]["readOnlyHint"] == true,
                title: None,
                tool: Some(for_apps),
            }
        }
    })
}

/// T3's `callTool`: an app calls a tool of its own server. Skips Claude's permission check, so
/// the deny rules are applied here.
pub async fn call_tool(
    control: &dyn Control,
    server: &str,
    name: &str,
    arguments: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let statuses = statuses(control, Some(server)).await?;
    let tool_name = claude_tool_name(server, name);
    let same_name: Vec<&ToolStatus> = statuses
        .iter()
        .find(|s| s.name == server)
        .map(|s| {
            s.tools
                .iter()
                .filter(|t| claude_tool_name(server, &t.name) == tool_name)
                .collect()
        })
        .unwrap_or_default();
    // `refresh.weather` and `refresh_weather` reach Claude as one name, so the checked tool may
    // not be the one run.
    if same_name.len() > 1 {
        return Err("Another tool on this MCP server has the same Claude tool name.".to_owned());
    }
    let tool = same_name.first().ok_or("tool-not-callable")?;
    if !tool_callable_by_app(&tool.meta) {
        return Err("tool-not-callable".to_owned());
    }
    let reply = control
        .request(json!({ "subtype": "list_permission_rules" }))
        .await
        .map_err(|e| {
            format!(
                "Claude's permission rules could not be read, so {tool_name} was not called ({e})."
            )
        })?;
    let rules = parse_rules(&reply).map_err(|e| {
        format!("Claude's permission rules could not be read, so {tool_name} was not called ({e}).")
    })?;
    if rules_may_cover_mcp_tools(&rules, &["deny"]) {
        return Err(format!(
            "A Claude deny rule may cover {tool_name}, so it was not called."
        ));
    }
    let reply = control
        .request(json!({
            "subtype": "mcp_call",
            "tool": tool_name,
            "arguments": arguments,
            "result_not_for_model": true,
        }))
        .await
        .map_err(|e| format!("Claude MCP tool call failed: {e}"))?;
    Ok(normalize_call_tool_result(&reply))
}

/// T3's `readResource`.
pub async fn read_resource(
    control: &dyn Control,
    server: &str,
    uri: &str,
) -> Result<Value, String> {
    statuses(control, Some(server)).await?;
    control
        .request(json!({ "subtype": "mcp_read_resource", "serverName": server, "uri": uri }))
        .await
        .map_err(|e| format!("Claude MCP resource read failed: {e}"))
}

/// What a tool call's item becomes when its tool names an app: the stored document and the item
/// with the reference in its output (T3's `captureClaudeMcpApp`). `None` when the tool has no
/// app, or anything failed; the item is then a plain tool row.
pub async fn capture(
    control: &dyn Control,
    attachments: &Path,
    thread: &ThreadId,
    item: &Item,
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
        let reply = control
            .request(json!({ "subtype": "mcp_status" }))
            .await
            .ok()?;
        let statuses = parse_statuses(&reply);
        let (server, tool) = find_tool(&statuses, name)?;
        let uri = tool_resource_uri(&tool.meta)?;
        let contents = control
            .request(
                json!({ "subtype": "mcp_read_resource", "serverName": server.name, "uri": uri }),
            )
            .await
            .map_err(|e| tracing::warn!(error = %e, "could not read an MCP app document"))
            .ok()?;
        let contents = contents["contents"].as_array().cloned().unwrap_or_default();
        let id = super::new_attachment_id(thread)?;
        let (reference, html) = snapshot(id, &server.name, &tool.name, &uri, &contents)?;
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
            output: Some(output_with_app(&reference, result)),
            is_error: false,
        },
        ..item.clone()
    })
}

/// Writes a document next to the thread's other attachments; a failed write leaves nothing
/// behind that thread deletion could not find.
pub(super) async fn store(
    attachments: &Path,
    reference: &Reference,
    html: &str,
) -> std::io::Result<()> {
    let file = crate::html_render::page_path(attachments, &reference.attachment_id)
        .ok_or_else(|| std::io::Error::other("the document has no valid name"))?;
    let (dir, html) = (attachments.to_owned(), html.to_owned());
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&file, html).inspect_err(|_| {
            let _ = std::fs::remove_file(&file);
        })
    })
    .await
    .map_err(std::io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Answers control requests from a script, and remembers them.
    struct Scripted {
        statuses: Value,
        rules: Value,
        resource: Value,
        call: Value,
        seen: Mutex<Vec<Value>>,
    }

    impl Control for Scripted {
        fn request(&self, request: Value) -> BoxFut<'_, Result<Value, String>> {
            self.seen.lock().expect("lock").push(request.clone());
            let answer = match request["subtype"].as_str() {
                Some("mcp_status") => Ok(self.statuses.clone()),
                Some("list_permission_rules") => Ok(self.rules.clone()),
                Some("mcp_read_resource") => Ok(self.resource.clone()),
                Some("mcp_call") => Ok(self.call.clone()),
                _ => Err("unknown".to_owned()),
            };
            Box::pin(async move { answer })
        }
    }

    fn weather() -> Value {
        json!({"mcpServers": [{
            "name": "weather", "status": "connected",
            "tools": [
                {"name": "get_weather", "annotations": {"readOnly": true},
                 "_meta": {"ui": {"resourceUri": "ui://weather/card"}}},
                {"name": "refresh", "annotations": {}, "_meta": {"ui": {"visibility": ["model"]}}},
                {"name": "poll", "_meta": {"ui": {"visibility": ["model", "app"]}}},
            ],
        }]})
    }

    fn scripted(rules: Value) -> Scripted {
        Scripted {
            statuses: weather(),
            rules,
            resource: json!({"contents": [{"uri": "ui://weather/card", "mimeType": "text/html;profile=mcp-app", "text": "<p>card</p>"}]}),
            call: json!({"content": [{"type": "text", "text": "ok"}], "structuredContent": {"t": 1}}),
            seen: Mutex::default(),
        }
    }

    fn no_rules() -> Value {
        json!({"state": {"rules": []}})
    }

    #[test]
    fn a_session_supports_apps_only_with_all_three_capabilities() {
        let all = [
            "mcp_tool_ui_meta_v1",
            "mcp_read_resource_v1",
            "mcp_call_result_not_for_model_v1",
        ];
        assert!(supports_mcp_apps(all.iter().copied()));
        assert!(!supports_mcp_apps(all[..2].iter().copied()));
        assert!(!supports_mcp_apps(std::iter::empty()));
    }

    #[test]
    fn a_tool_is_found_by_claudes_name_and_an_overlapping_server_makes_it_ambiguous() {
        let statuses = parse_statuses(&weather());
        let (server, tool) = find_tool(&statuses, "mcp__weather__get_weather").expect("found");
        assert_eq!(
            (server.name.as_str(), tool.name.as_str()),
            ("weather", "get_weather")
        );
        assert!(find_tool(&statuses, "mcp__weather__missing").is_none());
        assert!(find_tool(&statuses, "mcp__other__get_weather").is_none());

        let mut overlapping = statuses.clone();
        overlapping.push(ServerStatus {
            name: "weather__x".into(),
            connected: true,
            tools: vec![],
        });
        assert!(
            find_tool(&overlapping, "mcp__weather__get_weather").is_none(),
            "mcp__weather__x__tool would route to server weather"
        );
        let mut disconnected = statuses;
        disconnected[0].connected = false;
        assert!(find_tool(&disconnected, "mcp__weather__get_weather").is_none());
    }

    #[test]
    fn two_tools_with_one_claude_name_are_not_guessed_between() {
        let mut statuses = parse_statuses(&weather());
        statuses[0].tools.push(ToolStatus {
            name: "get.weather".into(),
            ..ToolStatus::default()
        });
        statuses[0].tools.push(ToolStatus {
            name: "get weather".into(),
            ..ToolStatus::default()
        });
        assert!(find_tool(&statuses, "mcp__weather__get_weather").is_none());
    }

    #[test]
    fn rules_that_may_cover_an_mcp_tool_are_read_broadly() {
        let rule = |behavior: &str, rule: &str, off: bool| Rule {
            behavior: behavior.into(),
            rule: rule.into(),
            not_in_effect: off,
        };
        assert!(rules_may_cover_mcp_tools(
            &[rule("deny", "mcp__weather", false)],
            &["deny"]
        ));
        assert!(rules_may_cover_mcp_tools(
            &[rule("deny", "*", false)],
            &["deny"]
        ));
        assert!(rules_may_cover_mcp_tools(
            &[rule("ask", "mcp__a__b(x)", false)],
            &["ask", "deny"]
        ));
        assert!(!rules_may_cover_mcp_tools(
            &[rule("deny", "Bash(rm *)", false)],
            &["deny"]
        ));
        assert!(!rules_may_cover_mcp_tools(
            &[rule("allow", "mcp__x", false)],
            &["deny"]
        ));
        assert!(!rules_may_cover_mcp_tools(
            &[rule("deny", "mcp__x", true)],
            &["deny"]
        ));
        let skipped = parse_rules(&json!({"state": {"rules": [], "errors": [{}]}}));
        assert_eq!(skipped, Err("Claude skipped 1 settings file(s)".to_owned()));
    }

    #[test]
    fn read_only_needs_readable_rules_with_no_ask_or_deny_over_mcp() {
        let tool = ToolStatus {
            name: "t".into(),
            read_only: Some(true),
            destructive: Some(false),
            ..ToolStatus::default()
        };
        let hint = |rules: Option<&[Rule]>| tool_for_apps(&tool, rules)["annotations"].clone();
        assert_eq!(
            hint(Some(&[])),
            json!({"readOnlyHint": true, "destructiveHint": false})
        );
        assert_eq!(
            hint(None),
            json!({"destructiveHint": false}),
            "unreadable rules"
        );
        let ask = [Rule {
            behavior: "ask".into(),
            rule: "mcp__s".into(),
            not_in_effect: false,
        }];
        assert_eq!(hint(Some(&ask)), json!({"destructiveHint": false}));
    }

    #[tokio::test]
    async fn a_call_from_an_app_runs_through_mcp_call_without_the_model_seeing_it() {
        let control = scripted(no_rules());
        let result = call_tool(&control, "weather", "poll", &serde_json::Map::new())
            .await
            .expect("called");
        assert_eq!(result["structuredContent"], json!({"t": 1}));
        let seen = control.seen.lock().expect("lock").clone();
        let call = seen
            .iter()
            .find(|r| r["subtype"] == "mcp_call")
            .expect("sent");
        assert_eq!(call["tool"], "mcp__weather__poll");
        assert_eq!(call["result_not_for_model"], true);
    }

    #[tokio::test]
    async fn a_call_to_a_tool_hidden_from_apps_or_covered_by_a_deny_rule_never_runs() {
        let control = scripted(no_rules());
        let hidden = call_tool(&control, "weather", "refresh", &serde_json::Map::new()).await;
        assert_eq!(hidden, Err("tool-not-callable".to_owned()));
        let missing = call_tool(&control, "weather", "nope", &serde_json::Map::new()).await;
        assert_eq!(missing, Err("tool-not-callable".to_owned()));
        let denied =
            scripted(json!({"state": {"rules": [{"behavior": "deny", "rule": "mcp__weather"}]}}));
        let refused = call_tool(&denied, "weather", "poll", &serde_json::Map::new()).await;
        assert!(
            refused
                .expect_err("refused")
                .contains("deny rule may cover")
        );
        let unreadable = scripted(json!({"state": {"rules": [], "errors": [{}]}}));
        assert!(
            call_tool(&unreadable, "weather", "poll", &serde_json::Map::new())
                .await
                .is_err()
        );
        for control in [&control, &denied, &unreadable] {
            assert!(
                control
                    .seen
                    .lock()
                    .expect("lock")
                    .iter()
                    .all(|r| r["subtype"] != "mcp_call"),
                "no mcp_call was sent"
            );
        }
    }

    #[tokio::test]
    async fn tool_info_says_whether_an_app_may_call_a_tool_and_whether_it_asks() {
        let control = scripted(no_rules());
        let read = tool_info(&control, "weather", "get_weather")
            .await
            .expect("info");
        assert!(read.callable && read.read_only);
        let hidden = tool_info(&control, "weather", "refresh")
            .await
            .expect("info");
        assert!(!hidden.callable);
        let poll = tool_info(&control, "weather", "poll").await.expect("info");
        assert!(poll.callable && !poll.read_only);
        let unknown = tool_info(&control, "weather", "x").await.expect("info");
        assert!(!unknown.callable && unknown.tool.is_none());
    }

    fn call_item(name: &str, is_error: bool) -> Item {
        Item {
            id: ochre_core::ItemId::new(),
            thread_id: ThreadId::new(),
            turn_id: ochre_core::TurnId::new(),
            kind: ItemKind::ToolCall {
                call_id: "c1".into(),
                name: name.into(),
                input: json!({"city": "Oslo"}),
                output: Some("Sunny".into()),
                is_error,
            },
            created_at: 1,
        }
    }

    #[tokio::test]
    async fn a_settled_app_tool_stores_its_document_and_carries_the_reference() {
        let dir = tempfile::tempdir().expect("dir");
        let control = scripted(no_rules());
        let item = call_item("mcp__weather__get_weather", false);
        let thread = item.thread_id.clone();
        let result = json!({"content": [{"type": "text", "text": "Sunny"}]});
        let captured = capture(&control, dir.path(), &thread, &item, &result)
            .await
            .expect("an app");
        let ItemKind::ToolCall {
            output: Some(output),
            name,
            ..
        } = &captured.kind
        else {
            panic!("a tool call");
        };
        let (reference, carried) =
            super::super::app_from_tool_call(name, Some(output)).expect("reference");
        assert_eq!(carried, result);
        assert_eq!(reference.server, "weather");
        assert_eq!(reference.resource_uri, "ui://weather/card");
        let file = dir.path().join(format!("{}.html", reference.attachment_id));
        let html = std::fs::read_to_string(file).expect("stored");
        assert!(html.contains("Content-Security-Policy") && html.ends_with("<p>card</p>"));
        assert_eq!(captured.id, item.id, "the same item, now with its app");
    }

    #[tokio::test]
    async fn a_tool_without_an_app_a_failed_call_or_an_unreadable_document_stays_a_plain_row() {
        let dir = tempfile::tempdir().expect("dir");
        let control = scripted(no_rules());
        let result = json!({"content": []});
        let plain = call_item("mcp__weather__poll", false);
        assert!(
            capture(&control, dir.path(), &plain.thread_id, &plain, &result)
                .await
                .is_none()
        );
        let failed = call_item("mcp__weather__get_weather", true);
        assert!(
            capture(&control, dir.path(), &failed.thread_id, &failed, &result)
                .await
                .is_none()
        );
        let mut empty = scripted(no_rules());
        empty.resource = json!({"contents": []});
        let item = call_item("mcp__weather__get_weather", false);
        assert!(
            capture(&empty, dir.path(), &item.thread_id, &item, &result)
                .await
                .is_none()
        );
        assert_eq!(
            std::fs::read_dir(dir.path()).expect("dir").count(),
            0,
            "nothing left behind"
        );
    }
}
