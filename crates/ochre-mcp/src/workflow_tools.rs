//! T3's `t3_workflow` tool (`apps/server/src/mcp/toolkits/workflow`) as `workflow`: durable
//! workflow runs, driven by outside clients and the CLI. An agent in a thread reaches them through
//! the CLI, so the tool costs a thread no context.

use ochre_engine::Ochre;
use ochre_engine::workflows::{RunFilter, StartSpec};
use serde_json::{Value, json};

use crate::tools::ToolError;

pub const NAMES: [&str; 1] = ["workflow"];

pub fn definitions() -> Vec<Value> {
    let text = |d: &str| json!({ "type": "string", "description": d });
    vec![json!({
        "name": "workflow",
        "description": "Durable workflow runs on this machine. start: `workflow`, `input`, `idempotencyKey` (same key, same run). list: runs, newest first, by `status`, `tag` and `subject` (the web address or thread id a run is about); page with `limit` and `before` (the last run's id), and `more` says whether older runs follow. read: one run and its steps. questions: what runs ask a person, by `kind`. hooks: the URL paths that start runs. store: what workflows keep, under keys starting with `key`; store_set a `key` to `value`; store_delete. signal: wake a wait with `value`, addressed by `runId` and `wait`, or by `workflow` and `channel`; answers a question as `{choice, reason?}`. withdraw: end the question `wait` of `runId` unanswered, with an optional `reason`; its run goes on as if the question timed out. resume: run a paused run's failed step again. cancel.",
        "inputSchema": { "type": "object", "properties": {
            "action": { "type": "string", "enum": ["list", "read", "questions", "store", "hooks", "start", "signal", "resume", "cancel", "withdraw", "store_set", "store_delete"] },
            "workflow": text("A workflow name."),
            "input": { "description": "The run's payload, as JSON." },
            "idempotencyKey": text("Names a run: the same key is the same run."),
            "runId": text("A run id."),
            "status": { "type": "string", "enum": ["running", "waiting", "paused", "completed", "stopped", "skipped", "cancelled"] },
            "tag": text("A tag the workflow gave its runs."),
            "subject": text("The web address or thread id a run is about."),
            "kind": text("A kind of question."),
            "wait": text("The name of a wait or question."),
            "key": text("A store key, or a prefix for `store`."),
            "channel": text("A channel a wait listens on."),
            "value": { "description": "A signal's or a store entry's value, as JSON." },
            "signalId": text("Reuse it to retry the same signal. A new signal gets a new id."),
            "reason": text("Why."),
            "before": text("list: only runs after the run with this id."),
            "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
        }, "required": ["action"] },
        "annotations": { "title": "Workflow runs", "readOnlyHint": false, "destructiveHint": true },
    })]
}

fn run_json(ochre: &Ochre, id: &str) -> Result<Value, ToolError> {
    let engine = ochre.workflows_on().map_err(ToolError)?;
    let view = engine.run(id).map_err(ToolError)?;
    let mut v = serde_json::to_value(&view)?;
    let steps = v["steps"].take();
    Ok(json!({ "run": v, "steps": steps }))
}

pub async fn call(ochre: &Ochre, args: &Value) -> Result<Value, ToolError> {
    let engine = ochre.workflows_on().map_err(ToolError)?;
    let s = |k: &str| args[k].as_str().map(str::to_owned);
    let need =
        |k: &str| s(k).ok_or_else(|| ToolError(format!("`{k}` is required for this action.")));
    let action = args["action"].as_str().unwrap_or("");
    let ochre = ochre.clone();
    let args = args.clone();
    let work = move || -> Result<Value, ToolError> {
        Ok(match action_of(&args)? {
            "start" => {
                let started = engine
                    .start(StartSpec {
                        workflow: args["workflow"]
                            .as_str()
                            .ok_or_else(|| ToolError("`workflow` is required.".into()))?
                            .to_owned(),
                        payload: args
                            .get("input")
                            .cloned()
                            .filter(|v| !v.is_null())
                            .unwrap_or_else(|| json!({})),
                        key: args["idempotencyKey"].as_str().map(str::to_owned),
                        ..Default::default()
                    })
                    .map_err(ToolError)?;
                run_json(&ochre, &started.run_id)?
            }
            "list" => {
                let status = args["status"].as_str().map(str::to_owned);
                let limit = match &args["limit"] {
                    Value::Null => None,
                    n => Some(
                        n.as_u64()
                            .filter(|n| (1..=500).contains(n))
                            .and_then(|n| usize::try_from(n).ok())
                            .ok_or_else(|| {
                                ToolError("`limit` is a whole number from 1 to 500.".into())
                            })?,
                    ),
                };
                let before = args["before"].as_str().map(str::to_owned);
                let paged = limit.is_some() || before.is_some();
                let runs = engine
                    .list(&RunFilter {
                        workflow: args["workflow"].as_str().map(str::to_owned),
                        status: status.clone(),
                        tag: args["tag"].as_str().map(str::to_owned),
                        subject: args["subject"].as_str().map(str::to_owned),
                        kind: args["kind"].as_str().map(str::to_owned),
                        include_skipped: status.as_deref() == Some("skipped"),
                        before,
                        ..Default::default()
                    })
                    .map_err(ToolError)?;
                // A skipped run is listed unless another run invoked nothing: only with `skipped`,
                // or when a parent run invoked it.
                let mut runs: Vec<_> = runs
                    .into_iter()
                    .filter(|r| {
                        r.status != "skipped"
                            || r.parent_run.is_some()
                            || status.as_deref() == Some("skipped")
                    })
                    .collect();
                if !paged {
                    return Ok(json!({ "runs": runs }));
                }
                let limit = limit.unwrap_or(500);
                let more = runs.len() > limit;
                runs.truncate(limit);
                json!({ "runs": runs, "more": more })
            }
            "read" => {
                let id = args["runId"]
                    .as_str()
                    .ok_or_else(|| ToolError("`runId` is required.".into()))?;
                run_json(&ochre, id)?
            }
            "questions" => {
                json!({ "questions": engine.questions(args["kind"].as_str()).map_err(ToolError)? })
            }
            "hooks" => json!({ "hooks": engine.hooks() }),
            "store" => {
                let prefix = args["key"].as_str().unwrap_or("");
                let entries: Vec<Value> = engine
                    .store_list(prefix)
                    .map_err(ToolError)?
                    .into_iter()
                    .map(|(k, v)| json!({ "key": k, "value": v }))
                    .collect();
                json!({ "entries": entries })
            }
            "store_set" => {
                let key = args["key"]
                    .as_str()
                    .ok_or_else(|| ToolError("`key` is required.".into()))?;
                engine
                    .store_set(key, args["value"].clone())
                    .map_err(ToolError)?;
                json!({ "entries": [{ "key": key, "value": args["value"] }] })
            }
            "store_delete" => {
                let key = args["key"]
                    .as_str()
                    .ok_or_else(|| ToolError("`key` is required.".into()))?;
                engine.store_delete(key).map_err(ToolError)?;
                json!({ "entries": [] })
            }
            "signal" => {
                let value = args["value"].clone();
                if let (Some(run), Some(wait)) = (args["runId"].as_str(), args["wait"].as_str()) {
                    engine
                        .signal_run(run, wait, value, "an outside client")
                        .map_err(ToolError)?;
                    json!({ "delivery": "delivered" })
                } else if let Some(channel) = args["channel"].as_str() {
                    let d = engine
                        .signal_channel(args["workflow"].as_str(), channel, value)
                        .map_err(ToolError)?;
                    json!({ "delivery": d })
                } else {
                    return Err(ToolError(
                        "signal needs `runId` and `wait`, or `workflow` and `channel`.".into(),
                    ));
                }
            }
            "withdraw" => {
                let id = args["runId"]
                    .as_str()
                    .ok_or_else(|| ToolError("`runId` is required.".into()))?;
                let wait = args["wait"]
                    .as_str()
                    .ok_or_else(|| ToolError("`wait` is required.".into()))?;
                let done = engine.withdraw(id, wait, "an outside client", args["reason"].as_str());
                let mut v = run_json(&ochre, id)?;
                v["withdrawal"] = json!(if done.is_ok() {
                    "withdrawn"
                } else {
                    "not_open"
                });
                v
            }
            "resume" => {
                let id = args["runId"]
                    .as_str()
                    .ok_or_else(|| ToolError("`runId` is required.".into()))?;
                engine.resume(id).map_err(ToolError)?;
                run_json(&ochre, id)?
            }
            "cancel" => {
                let id = args["runId"]
                    .as_str()
                    .ok_or_else(|| ToolError("`runId` is required.".into()))?;
                engine
                    .cancel(
                        id,
                        args["reason"].as_str().unwrap_or(""),
                        "an outside client",
                    )
                    .map_err(ToolError)?;
                run_json(&ochre, id)?
            }
            other => return Err(ToolError(format!("unknown action `{other}`"))),
        })
    };
    let _ = (&need, action);
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ToolError(e.to_string()))?
}

fn action_of(args: &Value) -> Result<&str, ToolError> {
    args["action"]
        .as_str()
        .ok_or_else(|| ToolError("`action` is required.".into()))
}
