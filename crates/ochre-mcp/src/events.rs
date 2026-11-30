//! The MCP Events extension (SEP-3415, `io.modelcontextprotocol/events`) as T3 serves it
//! (`apps/server/src/milestones/MilestoneEvents.ts` over Effect's `McpServer`): each milestone
//! type is an event type outside clients list, poll, or stream instead of polling threads.
//! Ochre takes the requests on any protocol revision.

use std::time::Duration;

use base64::Engine as _;
use ochre_engine::Ochre;
use ochre_engine::milestones::{Filter, FollowItem, THREAD_TYPES};
use serde_json::{Value, json};
use sha2::Digest as _;

pub const EXTENSION_ID: &str = "io.modelcontextprotocol/events";

// Matches the hub's buffer, so a poll can drain everything it keeps at once.
const MAX_EVENTS: u64 = 1_000;
const DEFAULT_EVENTS: u64 = 100;
const NEXT_POLL_MS: u64 = 30_000;
const DEFAULT_HEARTBEAT_MS: u64 = 30_000;
const KEEPALIVE: Duration = Duration::from_secs(15);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// T3's `evt_` id: a hash of the milestone id, the same in every delivery mode.
pub fn event_id(milestone_id: &str) -> String {
    let hash = sha2::Sha256::digest(milestone_id.as_bytes());
    let text = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash);
    format!("evt_{}", &text[..22])
}

pub fn not_found(name: &str) -> Value {
    json!({ "code": -32023, "message": format!("Event '{name}' not found"), "data": { "kind": "event" } })
}

fn ids() -> Value {
    json!({ "type": "array", "items": { "type": "string" } })
}

fn input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "projectIds": ids(),
            "threadIds": ids(),
            "workflowRunIds": { "type": "array", "items": { "type": "string" }, "description": "Workflow runs, for the threads that are their agent steps." },
            "includeSubagentChildren": { "type": "boolean", "description": "Also subagent threads and runs another run invoked." }
        },
        "additionalProperties": false
    })
}

fn payload_schema(name: &str) -> Value {
    let mut props = json!({
        "id": { "type": "string" },
        "type": { "type": "string", "const": name },
        "occurredAt": { "type": "string" },
        "projectId": { "type": ["string", "null"] },
        "threadId": { "type": ["string", "null"] },
        "parentThreadId": { "type": ["string", "null"] },
        "actor": {
            "type": "object",
            "properties": {
                "type": { "type": "string", "enum": ["user", "agent", "system", "guest"] },
                "id": { "type": "string" },
                "label": { "type": "string" }
            },
            "required": ["type"]
        },
        "isSubagentChild": { "type": "boolean" },
        "workflowRunId": { "type": "string" }
    });
    let mut required = vec![
        "id",
        "type",
        "occurredAt",
        "projectId",
        "threadId",
        "parentThreadId",
        "actor",
        "isSubagentChild",
    ];
    let kind = json!({ "type": "string", "enum": ["user_input", "approval"] });
    match name {
        "thread.run_settled" => {
            props["runId"] = json!({ "type": "string" });
            props["outcome"] = json!({ "type": "string", "enum": ["completed", "failed", "interrupted", "cancelled"] });
            required.extend(["runId", "outcome"]);
        }
        "thread.needs_input" => {
            props["requestId"] = json!({ "type": "string" });
            props["kind"] = kind;
            required.extend(["requestId", "kind"]);
        }
        _ => {
            props["requestId"] = json!({ "type": "string" });
            props["kind"] = kind;
            props["resolution"] =
                json!({ "type": "string", "enum": ["resolved", "expired", "cancelled"] });
            required.extend(["requestId", "kind", "resolution"]);
        }
    }
    json!({ "type": "object", "properties": props, "required": required })
}

pub fn list() -> Value {
    let events: Vec<Value> = THREAD_TYPES
        .iter()
        .map(|(name, description)| {
            json!({
                "name": name,
                "description": description,
                "delivery": ["poll", "push", "webhook"],
                "inputSchema": input_schema(),
                "payloadSchema": payload_schema(name),
            })
        })
        .collect();
    json!({ "events": events, "resultType": "complete" })
}

/// The request's event type and its filter, or the error to answer with.
pub fn target(params: &Value) -> Result<(String, Filter), Value> {
    let name = params["name"].as_str().unwrap_or_default();
    if !THREAD_TYPES.iter().any(|(n, _)| *n == name) {
        return Err(not_found(name));
    }
    let args = &params["arguments"];
    if !(args.is_null() || args.is_object()) {
        return Err(json!({ "code": -32602, "message": "`arguments` must be an object" }));
    }
    let list = |field: &str| -> Result<Option<Vec<String>>, Value> {
        match &args[field] {
            Value::Null => Ok(None),
            Value::Array(a) => a
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
                .map(Some)
                .ok_or_else(|| json!({ "code": -32602, "message": format!("`{field}` must be a list of strings") })),
            _ => Err(json!({ "code": -32602, "message": format!("`{field}` must be a list of strings") })),
        }
    };
    Ok((
        name.to_owned(),
        Filter {
            types: Some(vec![name.to_owned()]),
            project_ids: list("projectIds")?,
            thread_ids: list("threadIds")?,
            workflow_run_ids: list("workflowRunIds")?,
            include_subagent_children: args["includeSubagentChildren"] == true,
        },
    ))
}

fn occurrence(name: &str, event: &Value) -> Value {
    json!({
        "eventId": event_id(event["id"].as_str().unwrap_or_default()),
        "name": name,
        "timestamp": event["occurredAt"],
        "data": event,
    })
}

pub fn poll(ochre: &Ochre, params: &Value) -> Result<Value, Value> {
    let (name, filter) = target(params)?;
    let limit = params["maxEvents"]
        .as_u64()
        .unwrap_or(DEFAULT_EVENTS)
        .clamp(1, MAX_EVENTS) as usize;
    let page = ochre.milestones().read(
        params["cursor"].as_str(),
        params["maxAgeMs"].as_u64(),
        &filter,
        limit,
        now_ms(),
    );
    Ok(json!({
        "events": page.events.iter().map(|(e, _)| occurrence(&name, e)).collect::<Vec<_>>(),
        "cursor": page.cursor,
        "truncated": page.truncated,
        "hasMore": page.has_more,
        "nextPollMs": NEXT_POLL_MS,
        "resultType": "complete",
    }))
}

/// One push stream: `active`, then each event, a heartbeat after `heartbeatMs` of silence and a
/// keepalive comment every 15 seconds. Ends when the client goes away (`send` fails).
pub async fn stream(
    ochre: Ochre,
    request_id: Value,
    name: String,
    filter: Filter,
    params: Value,
    send: tokio::sync::mpsc::Sender<String>,
) {
    let heartbeat_ms = params["heartbeatMs"]
        .as_u64()
        .unwrap_or(DEFAULT_HEARTBEAT_MS)
        .clamp(1_000, 300_000);
    let meta = json!({ "io.modelcontextprotocol/subscriptionId": request_id });
    let frame = |method: &str, mut p: Value| {
        p["_meta"] = meta.clone();
        format!(
            "data: {}\n\n",
            json!({ "jsonrpc": "2.0", "method": method, "params": p })
        )
    };
    let mut follow = ochre.milestones().follow(
        params["cursor"].as_str(),
        params["maxAgeMs"].as_u64(),
        filter,
        now_ms(),
    );
    let mut cursor = follow.cursor.clone();
    let active = |cursor: &str, truncated: bool| {
        frame(
            "notifications/events/active",
            json!({ "cursor": cursor, "truncated": truncated, "heartbeatMs": heartbeat_ms }),
        )
    };
    if send.send(active(&cursor, follow.truncated)).await.is_err() {
        return;
    }
    let mut last_sent = tokio::time::Instant::now();
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    keepalive.tick().await;
    loop {
        let heartbeat_at = last_sent + Duration::from_millis(heartbeat_ms);
        let out = tokio::select! {
            item = follow.next() => match item {
                None => return,
                Some(FollowItem::Milestone(e, c)) => {
                    cursor = c.clone();
                    let mut o = occurrence(&name, &e);
                    o["cursor"] = json!(c);
                    Some(frame("notifications/events/event", o))
                }
                Some(FollowItem::Position(c)) => {
                    cursor = c;
                    None
                }
                Some(FollowItem::Gap(c)) => {
                    cursor = c;
                    Some(active(&cursor, true))
                }
            },
            () = tokio::time::sleep_until(heartbeat_at) => Some(frame(
                "notifications/events/heartbeat",
                json!({ "cursor": cursor }),
            )),
            _ = keepalive.tick() => {
                if send.send(": keepalive\n\n".into()).await.is_err() {
                    return;
                }
                continue;
            }
        };
        if let Some(out) = out {
            if send.send(out).await.is_err() {
                return;
            }
            last_sent = tokio::time::Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ids_match_t3() {
        // Node: "evt_" + sha256("thread.run_settled:r1") as base64url, first 22 characters.
        assert_eq!(
            event_id("thread.run_settled:r1"),
            "evt_frMyjFQH35kwg7d09L9kLM"
        );
    }

    #[test]
    fn unknown_events_and_bad_arguments_are_refused() {
        assert_eq!(
            target(&json!({ "name": "nope" }))
                .err()
                .map(|e| e["code"].clone()),
            Some(json!(-32023))
        );
        assert!(
            target(&json!({ "name": "thread.needs_input", "arguments": { "threadIds": "t" } }))
                .is_err()
        );
        let (_, f) =
            target(&json!({ "name": "thread.needs_input", "arguments": { "threadIds": ["t"] } }))
                .ok()
                .unwrap_or_default();
        assert_eq!(f.thread_ids, Some(vec!["t".to_owned()]));
    }
}
