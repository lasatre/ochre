//! A scripted stand-in for `codex app-server` (JSON-RPC lines on stdio), for engine tests and
//! UI work without a Codex subscription. It speaks the frames T3's adapter reads (see
//! `packages/effect-codex-app-server`); each prompt picks a behavior:
//!
//! - `cmd:<command>`: a command execution; asks for approval first unless the turn's approval
//!   policy is an object (Full access). A decline ends the command as declined.
//! - `write:<file>=<text>`: a file change the same way; on accept it writes `<file>` in the cwd.
//! - `perm`: asks `item/permissions/requestApproval` (read and write a path).
//! - `ask`: asks `item/tool/requestUserInput` with two questions, then replies with the answers.
//! - `elicit`: asks `mcpServer/elicitation/request` and replies with the action it got.
//! - `reason`: a reasoning item before the reply. `plan`: a plan item and a `turn/plan/updated`.
//! - `search`: a web search item. `image`: an `imageView` item.
//! - `fail`: the turn ends failed. `limit`: ends failed with `usageLimitExceeded` and a
//!   rate-limit update. `hang`: waits for `turn/interrupt` (or a `turn/steer`, which it echoes).
//!   `deaf`: takes a `turn/steer` and ends the turn without reading it. `deaf-hang`: the same, but
//!   the turn waits for `turn/interrupt`.
//! - `mcp:<server>/<tool>`: an `mcpToolCall` of the scenario in `OCHRE_FAKE_CODEX_MCP_APPS`
//!   (a JSON file like fake-claude's: `servers: [{name, tools: [{name, _meta, result}],
//!   resources: {uri: contents entry}, calls: {tool: result}}]`). It also answers
//!   `mcpServerStatus/list`, `mcpServer/resource/read` and `mcpServer/tool/call` from it.
//! - `spawn`: a `collabAgentToolCall` that spawns a subagent thread (`thr-child`), which runs one
//!   turn of its own (a command and a message) on the same connection, then the call's states.
//! - `subagent:<prompt>`: a subagent by the second multi-agent protocol (`subAgentActivity`, as in
//!   T3's recorded `subagent_v2*` transcripts), which runs `<prompt>` on a thread of its own:
//!   `cmd:<command>`, `ask`, `subagent:<prompt>` (one of its own), `wait` (until interrupted, or
//!   until a turn's prompt is `release`), or anything else, which it echoes. The reply is what it
//!   said.
//! - `background:<prompt>`: the same, but the turn ends first and the subagent goes on.
//! - `poke:<prompt>`: gives the subagent started last more to do (`interacted`), also in a later
//!   process.
//! - `aside`: asks a question it does not wait on (an `agentMessage` with `delivery: "async"`,
//!   T3's `asynchronous Codex question` test), then goes on. `aside-hang`: and waits for a steer.
//! - `bg:<command>`: a command that keeps running after the turn (`thread/backgroundTerminals/list`
//!   names it, `/terminate` ends it) until a turn's prompt is `release`, which ends it once that
//!   turn is over. `bg-gone:<command>`: one whose shell is gone, which Codex never reports.
//! - `wake`: the turn completes, then Codex starts a turn of its own with a message (as after a
//!   subagent finished). `imagegen`: an `imageGeneration` item that saves `generated.png`.
//! - `tail`: a command that has printed a line and keeps running until interrupted.
//! - `slow`: a command whose output arrives in two deltas before it ends.
//! - `/compact` (through `thread/compact/start`): a context compaction turn.
//! - anything else: replies `echo: <prompt> [model=.. effort=.. tier=.. mode=.. approval=..
//!   sandbox=..]`.
//!
//! `OCHRE_FAKE_CODEX_STATE=<file>` keeps the threads and counters between processes, so a thread
//! resumes with the turns it had. A thread whose goal is active gets one more turn of its own after a turn completes (as Codex
//! does), which completes the goal. With `OCHRE_FAKE_CODEX_FORK_GOAL=1` a fork has its source's goal;
//! `OCHRE_FAKE_CODEX_NO_GOALS=1` refuses to clear one, as a Codex without goals does. `OCHRE_FAKE_CODEX_LOG=<file>` appends every frame it reads.
//! `OCHRE_FAKE_CODEX_MCP_AUTH=<server>`: the MCP server needs a sign-in: it fails to start in the
//! first turn, `mcpServer/oauth/login` gives a page, and a file `<state>.approved` next to
//! `OCHRE_FAKE_CODEX_STATE` (its text `no` refuses) stands for the answer Codex's own listener gets.
//! `OCHRE_FAKE_CODEX_NO_RESUME=1` refuses `thread/resume`. `OCHRE_FAKE_CODEX_AUTH=out` makes `account/read` report no account. `--version` answers for
//! provider checks.

use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};

fn emit(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn notify(method: &str, params: Value) {
    emit(&json!({ "method": method, "params": params }));
}

fn respond(id: &Value, result: Value) {
    emit(&json!({ "id": id, "result": result }));
}

fn fail(id: &Value, code: i64, message: &str) {
    emit(&json!({ "id": id, "error": { "code": code, "message": message } }));
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn log(v: &str) {
    if let Some(file) = std::env::var_os("OCHRE_FAKE_CODEX_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
    {
        let _ = writeln!(f, "{v}");
    }
}

/// Stdin read on a thread of its own, so the fake can wait for a line with a time limit.
struct Input {
    lines: std::sync::mpsc::Receiver<String>,
    held: VecDeque<Value>,
}

impl Input {
    fn spawn() -> Self {
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            lines,
            held: VecDeque::new(),
        }
    }

    fn parse(line: &str) -> Option<Value> {
        log(line);
        serde_json::from_str(line).ok()
    }

    /// The next frame; frames set aside while a request waited come first.
    fn next(&mut self) -> Option<Value> {
        if let Some(v) = self.held.pop_front() {
            return Some(v);
        }
        loop {
            let line = self.lines.recv().ok()?;
            if let Some(v) = Self::parse(&line) {
                return Some(v);
            }
        }
    }

    fn next_within(&mut self, ms: u64) -> Option<Value> {
        let line = self
            .lines
            .recv_timeout(std::time::Duration::from_millis(ms))
            .ok()?;
        Self::parse(&line)
    }
}

struct Thread {
    cwd: String,
    turns: Vec<String>,
    goal: Option<Value>,
}

struct Fake {
    state: Option<std::path::PathBuf>,
    input: Input,
    threads: HashMap<String, Thread>,
    next_thread: u32,
    next_turn: u32,
    next_item: u32,
    next_request: i64,
    /// What the last `turn/start` carried, for the echo.
    approval: Value,
    mode: String,
    interrupted: bool,
    /// A `turn/steer` that arrived while a turn waited.
    steered: Vec<String>,
    /// A turn of Codex's own follows this one (`wake`).
    wake: bool,
    /// The subagent that starts once the turn is over: its prompt.
    later: Option<(String, (String, String))>,
    /// The subagent started last: its thread and path.
    agent: Option<(String, String)>,
    /// A subagent that waits may end.
    released: bool,
    /// Commands that outlive their turn: thread, turn, process and item.
    terminals: Vec<(String, String, String, Value)>,
    /// The user signed in to the MCP server that wanted it.
    signed_in: bool,
}

enum Waited {
    Answer(Value),
    Interrupted,
}

fn mcp_auth() -> Option<String> {
    std::env::var("OCHRE_FAKE_CODEX_MCP_AUTH").ok()
}

fn scenario() -> Option<Value> {
    let file = std::env::var("OCHRE_FAKE_CODEX_MCP_APPS").ok()?;
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

fn thread_json(id: &str, cwd: &str) -> Value {
    json!({
        "id": id, "createdAt": now_secs(), "updatedAt": now_secs(), "cwd": cwd,
        "status": { "type": "idle" }, "turns": [], "preview": "", "ephemeral": false,
        "modelProvider": "openai", "cliVersion": "0.0.0-fake", "source": "appServer",
    })
}

impl Fake {
    /// The threads and counters, kept between processes when asked.
    fn save(&self) {
        let Some(file) = &self.state else {
            return;
        };
        let threads: serde_json::Map<String, Value> = self
            .threads
            .iter()
            .map(|(id, t)| {
                (
                    id.clone(),
                    json!({ "cwd": t.cwd, "turns": t.turns, "goal": t.goal }),
                )
            })
            .collect();
        let state = json!({ "threads": threads, "thread": self.next_thread, "turn": self.next_turn,
                            "item": self.next_item, "agent": self.agent });
        let _ = std::fs::write(file, state.to_string());
    }

    fn load(&mut self) {
        let Some(state) = self
            .state
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return;
        };
        self.next_thread = state["thread"].as_u64().unwrap_or(0) as u32;
        self.next_turn = state["turn"].as_u64().unwrap_or(0) as u32;
        self.next_item = state["item"].as_u64().unwrap_or(0) as u32;
        self.agent = serde_json::from_value(state["agent"].clone()).unwrap_or_default();
        for (id, t) in state["threads"].as_object().into_iter().flatten() {
            self.threads.insert(
                id.clone(),
                Thread {
                    cwd: t["cwd"].as_str().unwrap_or(".").to_owned(),
                    turns: t["turns"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect(),
                    goal: Some(t["goal"].clone()).filter(|g| !g.is_null()),
                },
            );
        }
    }

    fn item_id(&mut self) -> String {
        self.next_item += 1;
        format!("item-{}", self.next_item)
    }

    fn model_list() -> Value {
        let efforts = |names: &[&str]| -> Vec<Value> {
            names
                .iter()
                .map(|n| json!({ "reasoningEffort": n, "description": "" }))
                .collect()
        };
        json!({ "data": [
            { "id": "gpt-fake", "model": "gpt-fake", "displayName": "GPT Fake", "description": "",
              "hidden": false, "isDefault": true, "defaultReasoningEffort": "medium",
              "supportedReasoningEfforts": efforts(&["low", "medium", "high"]),
              "additionalSpeedTiers": ["fast"] },
            { "id": "gpt-fake-mini", "model": "gpt-fake-mini", "displayName": "GPT Fake Mini",
              "description": "", "hidden": false, "isDefault": false,
              "defaultReasoningEffort": "low", "supportedReasoningEfforts": efforts(&["low", "high"]) },
        ], "nextCursor": null })
    }

    fn rate_limits(used: i64) -> Value {
        json!({
            "limitId": "codex", "planType": "plus",
            "primary": { "usedPercent": used, "windowDurationMins": 300, "resetsAt": now_secs() + 3600 },
            "secondary": { "usedPercent": 40, "windowDurationMins": 10080, "resetsAt": now_secs() + 86_400 },
        })
    }

    /// Sends a request to the client and waits for its answer, setting aside other frames; an
    /// interrupt while waiting ends the wait.
    fn ask(&mut self, method: &str, params: Value) -> Waited {
        self.next_request += 1;
        let id = 9000 + self.next_request;
        emit(&json!({ "id": id, "method": method, "params": params }));
        let mut aside = Vec::new();
        let result = loop {
            let Some(v) = self.input.next() else {
                break Waited::Interrupted;
            };
            if v["id"] == json!(id) && v.get("method").is_none() {
                break Waited::Answer(v["result"].clone());
            }
            match v["method"].as_str() {
                Some("turn/interrupt") => {
                    respond(&v["id"], json!({}));
                    self.interrupted = true;
                    break Waited::Interrupted;
                }
                Some("turn/steer") => {
                    respond(&v["id"], json!({ "turnId": v["params"]["expectedTurnId"] }));
                    self.steered.push(steer_text(&v["params"]));
                }
                _ => aside.push(v),
            }
        };
        self.input.held.extend(aside);
        result
    }

    fn handle(&mut self, v: Value) {
        let id = v["id"].clone();
        let p = &v["params"];
        let Some(method) = v["method"].as_str() else {
            return;
        };
        match method {
            "initialize" => respond(
                &id,
                json!({ "userAgent": format!("ochre-fake-codex/{}", std::env::var("OCHRE_FAKE_CODEX_VERSION").unwrap_or_else(|_| "0.0.0-fake".into())), "codexHome": ".codex",
                        "platformFamily": "windows", "platformOs": "windows" }),
            ),
            "initialized" => {}
            "account/read" => {
                if std::env::var("OCHRE_FAKE_CODEX_AUTH").as_deref() == Ok("out") {
                    respond(&id, json!({ "account": null, "requiresOpenaiAuth": true }));
                } else {
                    respond(
                        &id,
                        json!({ "account": { "type": "chatgpt", "email": "fake@example.com",
                                             "planType": "plus" }, "requiresOpenaiAuth": false }),
                    );
                }
            }
            "model/list" => respond(&id, Self::model_list()),
            "config/read" => respond(
                &id,
                match std::env::var("OCHRE_FAKE_CODEX_SUMMARY") {
                    Ok(summary) => json!({ "config": { "model_reasoning_summary": summary } }),
                    Err(_) => json!({ "config": {} }),
                },
            ),
            "thread/inject_items" => respond(&id, json!({})),
            "account/rateLimits/read" => respond(
                &id,
                json!({ "rateLimits": Self::rate_limits(12),
                        "rateLimitsByLimitId": { "codex": Self::rate_limits(12) } }),
            ),
            "thread/start" => {
                self.next_thread += 1;
                let tid = format!("thr-{}", self.next_thread);
                let cwd = p["cwd"].as_str().unwrap_or(".").to_owned();
                self.threads.insert(
                    tid.clone(),
                    Thread {
                        cwd: cwd.clone(),
                        turns: vec![],
                        goal: None,
                    },
                );
                self.save();
                respond(
                    &id,
                    json!({ "thread": thread_json(&tid, &cwd), "model": p["model"].as_str().unwrap_or("gpt-fake"), "cwd": cwd }),
                );
            }
            "thread/resume" => {
                if std::env::var_os("OCHRE_FAKE_CODEX_NO_RESUME").is_some() {
                    return fail(&id, -32600, "no rollout found for thread id");
                }
                let tid = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cwd = p["cwd"].as_str().unwrap_or(".").to_owned();
                // A fresh process knows the saved thread's turns from "disk": three of them.
                self.threads.entry(tid.clone()).or_insert_with(|| Thread {
                    cwd: cwd.clone(),
                    turns: vec!["turn-a".into(), "turn-b".into(), "turn-c".into()],
                    goal: None,
                });
                respond(
                    &id,
                    json!({ "thread": thread_json(&tid, &cwd), "model": p["model"].as_str().unwrap_or("gpt-fake"), "cwd": cwd }),
                );
            }
            "thread/fork" => {
                self.next_thread += 1;
                let tid = format!("thr-{}", self.next_thread);
                let source = p["threadId"].as_str().unwrap_or_default();
                // Codex copies the goal when a client asks for it (`deferGoalContinuation`).
                let goal = self
                    .threads
                    .get(source)
                    .and_then(|t| t.goal.clone())
                    .filter(|_| std::env::var_os("OCHRE_FAKE_CODEX_FORK_GOAL").is_some());
                let mut turns = self
                    .threads
                    .get(source)
                    .map(|t| t.turns.clone())
                    .unwrap_or_else(|| vec!["turn-a".into(), "turn-b".into(), "turn-c".into()]);
                if let Some(last) = p["lastTurnId"].as_str()
                    && let Some(at) = turns.iter().position(|t| t == last)
                {
                    turns.truncate(at + 1);
                }
                let cwd = p["cwd"].as_str().unwrap_or(".").to_owned();
                self.threads.insert(
                    tid.clone(),
                    Thread {
                        cwd: cwd.clone(),
                        turns,
                        goal,
                    },
                );
                self.save();
                respond(
                    &id,
                    json!({ "thread": thread_json(&tid, &cwd), "model": p["model"].as_str().unwrap_or("gpt-fake"), "cwd": cwd }),
                );
            }
            "thread/turns/list" => {
                let tid = p["threadId"].as_str().unwrap_or_default();
                let mut turns = self
                    .threads
                    .get(tid)
                    .map(|t| t.turns.clone())
                    .unwrap_or_default();
                turns.reverse();
                let data: Vec<Value> = turns
                    .iter()
                    .map(|t| json!({ "id": t, "items": [], "status": "completed" }))
                    .collect();
                respond(&id, json!({ "data": data, "nextCursor": null }));
            }
            "thread/revert" => {
                let tid = p["threadId"].as_str().unwrap_or_default();
                let before = p["beforeTurnId"].as_str().unwrap_or_default();
                if let Some(t) = self.threads.get_mut(tid)
                    && let Some(at) = t.turns.iter().position(|x| x == before)
                {
                    t.turns.truncate(at);
                }
                self.save();
                respond(&id, json!({ "thread": thread_json(tid, ".") }));
            }
            "thread/read" => respond(
                &id,
                json!({ "thread": thread_json(p["threadId"].as_str().unwrap_or_default(), ".") }),
            ),
            "thread/name/set"
            | "thread/archive"
            | "thread/unarchive"
            | "thread/settings/update" => {
                respond(&id, json!({}));
            }
            "thread/sample" => respond(&id, json!({ "text": "Run the tests" })),
            "thread/goal/get" => {
                let goal = self
                    .threads
                    .get(p["threadId"].as_str().unwrap_or_default())
                    .and_then(|t| t.goal.clone());
                respond(&id, json!({ "goal": goal }));
            }
            "thread/goal/set" => {
                let tid = p["threadId"].as_str().unwrap_or_default().to_owned();
                let Some(t) = self.threads.get_mut(&tid) else {
                    return fail(&id, -32600, "no such thread");
                };
                let mut goal = t.goal.clone().unwrap_or_else(|| {
                    json!({ "threadId": tid, "objective": "", "status": "active", "tokensUsed": 0,
                            "timeUsedSeconds": 0, "createdAt": now_secs(), "updatedAt": now_secs() })
                });
                if let Some(o) = p["objective"].as_str() {
                    goal["objective"] = json!(o);
                }
                if let Some(s) = p["status"].as_str() {
                    goal["status"] = json!(s);
                    if s == "active" {
                        goal["tokensUsed"] = json!(61_500);
                        goal["tokenBudget"] = json!(200_000);
                        goal["timeUsedSeconds"] = json!(125);
                    }
                }
                t.goal = Some(goal.clone());
                respond(&id, json!({ "goal": goal }));
                notify(
                    "thread/goal/updated",
                    json!({ "threadId": tid, "goal": goal }),
                );
            }
            "thread/goal/clear" => {
                if std::env::var_os("OCHRE_FAKE_CODEX_NO_GOALS").is_some() {
                    return fail(&id, -32600, "goals feature is disabled");
                }
                let tid = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cleared = self
                    .threads
                    .get_mut(&tid)
                    .and_then(|t| t.goal.take())
                    .is_some();
                respond(&id, json!({ "cleared": cleared }));
                if cleared {
                    notify("thread/goal/cleared", json!({ "threadId": tid }));
                }
            }
            "thread/compact/start" => {
                respond(&id, json!({}));
                let tid = p["threadId"].as_str().unwrap_or_default().to_owned();
                let turn = self.begin_turn(&tid);
                let item = self.item_id();
                notify(
                    "item/started",
                    json!({ "threadId": tid, "turnId": turn, "startedAtMs": now_secs() * 1000,
                    "item": { "type": "contextCompaction", "id": item } }),
                );
                notify(
                    "thread/tokenUsage/updated",
                    json!({ "threadId": tid, "turnId": turn,
                    "tokenUsage": usage(1200, 200_000) }),
                );
                notify(
                    "item/completed",
                    json!({ "threadId": tid, "turnId": turn, "completedAtMs": now_secs() * 1000,
                    "item": { "type": "contextCompaction", "id": item } }),
                );
                self.end_turn(&tid, &turn, "completed", None);
            }
            "thread/backgroundTerminals/list" => {
                // A page at a time, as Codex may.
                let at = p["cursor"]
                    .as_str()
                    .and_then(|c| c.parse().ok())
                    .unwrap_or(0_usize);
                let mine: Vec<&String> = self
                    .terminals
                    .iter()
                    .filter(|t| json!(t.0) == p["threadId"])
                    .map(|t| &t.2)
                    .collect();
                let page: Vec<Value> = mine
                    .iter()
                    .skip(at)
                    .take(1)
                    .map(|process| json!({ "processId": process }))
                    .collect();
                let next = (at + 1 < mine.len()).then(|| (at + 1).to_string());
                respond(&id, json!({ "data": page, "nextCursor": next }));
            }
            "thread/backgroundTerminals/terminate" => {
                let found = self
                    .terminals
                    .iter()
                    .position(|t| json!(t.2) == p["processId"]);
                respond(&id, json!({ "terminated": found.is_some() }));
                if let Some(found) = found {
                    self.end_terminal(found, None, "cut off\n");
                }
            }
            "turn/start" => self.turn(&id, p),
            "turn/steer" => respond(&id, json!({ "turnId": p["expectedTurnId"] })),
            "turn/interrupt" => respond(&id, json!({})),
            "mcpServerStatus/list" if p["serverName"] == json!(mcp_auth()) => respond(
                &id,
                json!({ "data": [{ "name": p["serverName"], "tools": {}, "resources": [],
                    "resourceTemplates": [], "authStatus": "oAuth", "runtimeStatus":
                    if self.signed_in { "connected" } else { "authenticationRequired" } }] }),
            ),
            "mcpServer/oauth/login" => {
                let name = p["name"].clone();
                respond(
                    &id,
                    json!({ "authorizationUrl": format!("https://{}.example/authorize?state=s1",
                        name.as_str().unwrap_or_default()) }),
                );
                let answer = self
                    .state
                    .as_ref()
                    .map(|f| f.with_extension("approved"))
                    .and_then(|f| {
                        (0..400).find_map(|_| {
                            std::thread::sleep(std::time::Duration::from_millis(25));
                            std::fs::read_to_string(&f)
                                .ok()
                                .inspect(|_| std::fs::remove_file(&f).unwrap_or_default())
                        })
                    });
                self.signed_in = answer.is_some_and(|a| a != "no");
                notify(
                    "mcpServer/oauthLogin/completed",
                    json!({ "name": name, "threadId": p["threadId"], "success": self.signed_in,
                            "error": null }),
                );
            }
            "mcpServerStatus/list" => {
                let scenario = scenario().unwrap_or(json!({}));
                let data: Vec<Value> = scenario["servers"].as_array().cloned().unwrap_or_default().iter().map(|s| {
                    let tools: serde_json::Map<String, Value> = s["tools"].as_array().cloned().unwrap_or_default().iter().map(|t| {
                        (t["name"].as_str().unwrap_or_default().to_owned(), json!({
                            "name": t["name"], "description": t["description"], "inputSchema": { "type": "object" },
                            "annotations": t["annotations"], "_meta": t["_meta"] }))
                    }).collect();
                    json!({ "name": s["name"], "tools": tools, "resources": [], "resourceTemplates": [], "authStatus": "unsupported" })
                }).collect();
                respond(&id, json!({ "data": data, "nextCursor": null }));
            }
            "mcpServer/resource/read" => {
                let scenario = scenario().unwrap_or(json!({}));
                note_call(&json!({ "method": method, "params": p }));
                let found = scenario["servers"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .find(|s| s["name"] == p["server"])
                    .and_then(|s| {
                        s["resources"]
                            .get(p["uri"].as_str().unwrap_or_default())
                            .cloned()
                    });
                match found {
                    Some(c) => respond(&id, json!({ "contents": [c] })),
                    None => fail(&id, -32602, "resource not found"),
                }
            }
            "mcpServer/tool/call" => {
                let scenario = scenario().unwrap_or(json!({}));
                note_call(&json!({ "method": method, "params": p }));
                let found = scenario["servers"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .find(|s| s["name"] == p["server"])
                    .and_then(|s| {
                        s["calls"]
                            .get(p["tool"].as_str().unwrap_or_default())
                            .cloned()
                    });
                match found {
                    Some(c) => respond(&id, c),
                    None => fail(&id, -32602, "no such tool"),
                }
            }
            _ => {
                if !id.is_null() {
                    fail(&id, -32601, &format!("Unhandled request: {method}"));
                }
            }
        }
    }

    fn end_terminal(&mut self, at: usize, exit: Option<i64>, output: &str) {
        let (tid, turn, _, mut item) = self.terminals.remove(at);
        item["status"] = json!(if exit == Some(0) {
            "completed"
        } else {
            "failed"
        });
        item["exitCode"] = json!(exit);
        item["aggregatedOutput"] = json!(output);
        notify(
            "item/completed",
            json!({ "threadId": tid, "turnId": turn, "completedAtMs": now_secs() * 1000, "item": item }),
        );
    }

    fn begin_turn(&mut self, tid: &str) -> String {
        self.next_turn += 1;
        let turn = format!("turn-{}", self.next_turn);
        if let Some(t) = self.threads.get_mut(tid) {
            t.turns.push(turn.clone());
        }
        self.save();
        notify(
            "turn/started",
            json!({ "threadId": tid, "turn": { "id": turn, "items": [], "status": "inProgress", "startedAt": now_secs() } }),
        );
        turn
    }

    fn end_turn(&mut self, tid: &str, turn: &str, status: &str, error: Option<Value>) {
        notify(
            "turn/completed",
            json!({ "threadId": tid, "turn": { "id": turn, "items": [], "status": status,
                "error": error, "startedAt": now_secs(), "completedAt": now_secs() } }),
        );
    }

    fn message(&mut self, tid: &str, turn: &str, text: &str) {
        let item = self.item_id();
        let at = now_secs() * 1000;
        notify(
            "item/started",
            json!({ "threadId": tid, "turnId": turn, "startedAtMs": at,
            "item": { "type": "agentMessage", "id": item, "text": "", "phase": "final_answer" } }),
        );
        for chunk in text.split_inclusive(' ') {
            notify(
                "item/agentMessage/delta",
                json!({ "threadId": tid, "turnId": turn, "itemId": item, "delta": chunk }),
            );
        }
        notify(
            "item/completed",
            json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
            "item": { "type": "agentMessage", "id": item, "text": text, "phase": "final_answer" } }),
        );
    }

    fn command(&mut self, tid: &str, turn: &str, command: &str, cwd: &str) -> bool {
        let item = self.item_id();
        let at = now_secs() * 1000;
        let base = |status: &str, output: Option<&str>, exit: Option<i64>| {
            json!({ "type": "commandExecution", "id": item, "command": command, "cwd": cwd,
                    "commandActions": [], "status": status, "source": "agent",
                    "aggregatedOutput": output, "exitCode": exit, "durationMs": 5 })
        };
        notify(
            "item/started",
            json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": base("inProgress", None, None) }),
        );
        let mut ran = "ran\n";
        if self.approval.is_string() {
            let answer = self.ask(
                "item/commandExecution/requestApproval",
                json!({
                "threadId": tid, "turnId": turn, "itemId": item, "command": command, "cwd": cwd,
                "reason": "Run the command" }),
            );
            match answer {
                Waited::Answer(a)
                    if a["decision"]
                        .as_str()
                        .is_some_and(|d| d.starts_with("accept")) =>
                {
                    if a["decision"] == "acceptForSession" {
                        ran = "ran for the session\n";
                    }
                }
                Waited::Answer(a) => {
                    notify(
                        "item/completed",
                        json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
                        "item": base("declined", None, None) }),
                    );
                    self.interrupted |= a["decision"] == "cancel";
                    return false;
                }
                Waited::Interrupted => return false,
            }
        }
        notify(
            "item/commandExecution/outputDelta",
            json!({ "threadId": tid, "turnId": turn, "itemId": item, "delta": ran }),
        );
        notify(
            "item/completed",
            json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
            "item": base("completed", Some(ran), Some(0)) }),
        );
        true
    }

    /// What a subagent of `tid`'s running turn says once it ended; `None` when it was stopped.
    fn subagent(&mut self, tid: &str, turn: &str, prompt: &str, cwd: &str) -> Option<String> {
        let agent = self.spawn_agent(tid, turn);
        self.agent_turn(tid, turn, prompt, cwd, &agent)
    }

    fn spawn_agent(&mut self, tid: &str, turn: &str) -> (String, String) {
        self.next_item += 1;
        let parent = match &self.agent {
            Some((thread, path)) if thread == tid => path.clone(),
            _ => "/root".to_owned(),
        };
        let agent = (
            format!("agent-{}", self.next_item),
            format!("{parent}/helper"),
        );
        self.agent = Some(agent.clone());
        self.save();
        self.activity(tid, turn, "started", &agent);
        agent
    }

    fn activity(&mut self, tid: &str, turn: &str, kind: &str, agent: &(String, String)) {
        let id = self.item_id();
        for method in ["item/started", "item/completed"] {
            notify(
                method,
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": now_secs() * 1000,
                "item": { "type": "subAgentActivity", "id": id, "kind": kind,
                          "agentThreadId": agent.0, "agentPath": agent.1 } }),
            );
        }
    }

    fn agent_turn(
        &mut self,
        tid: &str,
        turn: &str,
        prompt: &str,
        cwd: &str,
        agent: &(String, String),
    ) -> Option<String> {
        let mine = self.begin_turn(&agent.0);
        let user = self.item_id();
        notify(
            "item/completed",
            json!({ "threadId": agent.0, "turnId": mine, "completedAtMs": now_secs() * 1000,
            "item": { "type": "userMessage", "id": user, "clientId": null,
                      "content": [{ "type": "text", "text": prompt }] } }),
        );
        let said = if let Some(command) = prompt.strip_prefix("cmd:") {
            match self.command(&agent.0, &mine, command, cwd) {
                true => Some("Written.".to_owned()),
                false if self.interrupted => None,
                false => Some("It was declined.".to_owned()),
            }
        } else if let Some(inner) = prompt.strip_prefix("subagent:") {
            self.subagent(&agent.0, &mine, inner, cwd)
        } else if prompt == "ask" {
            let answer = self.ask(
                "item/tool/requestUserInput",
                json!({ "threadId": agent.0, "turnId": mine, "itemId": "agent-ask", "isBlocking": true,
                "questions": [{ "id": "branch", "header": "Branch", "question": "Which branch?",
                    "options": [{ "label": "main", "description": "" }, { "label": "dev", "description": "" }] }] }),
            );
            match answer {
                Waited::Answer(a) => {
                    let branch = &a["answers"]["branch"]["answers"][0];
                    Some(format!("branch={}", branch.as_str().unwrap_or("none")))
                }
                Waited::Interrupted => None,
            }
        } else if prompt == "wait" {
            self.released = false;
            loop {
                if self.released {
                    break Some("Waited.".to_owned());
                }
                let v = self.input.next()?;
                if v["method"] == "turn/interrupt" && v["params"]["turnId"] == json!(mine) {
                    respond(&v["id"], json!({}));
                    break None;
                }
                self.handle(v);
            }
        } else {
            Some(format!("agent echo: {prompt}"))
        };
        if let Some(said) = &said {
            self.message(&agent.0, &mine, said);
            self.activity(tid, turn, "completed", agent);
        } else {
            self.interrupted = true;
        }
        let status = if said.is_some() {
            "completed"
        } else {
            "interrupted"
        };
        self.end_turn(&agent.0, &mine, status, None);
        said
    }

    fn turn(&mut self, id: &Value, p: &Value) {
        let tid = p["threadId"].as_str().unwrap_or_default().to_owned();
        if !self.threads.contains_key(&tid) {
            return fail(id, -32600, "thread not found");
        }
        self.approval = p["approvalPolicy"].clone();
        self.mode = p["collaborationMode"]["mode"]
            .as_str()
            .unwrap_or("default")
            .to_owned();
        self.interrupted = false;
        self.steered.clear();
        let cwd = p["cwd"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| self.threads[&tid].cwd.clone());
        let text: String = p["input"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|i| i["text"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n");
        let images = p["input"]
            .as_array()
            .map_or(0, |a| a.iter().filter(|i| i["type"] == "image").count());
        let turn = self.begin_turn(&tid);
        respond(
            id,
            json!({ "turn": { "id": turn, "items": [], "status": "inProgress", "startedAt": now_secs() } }),
        );
        // The user's message is an item first, as Codex records it.
        let user = self.item_id();
        let at = now_secs() * 1000;
        let content: Vec<Value> = p["input"].as_array().cloned().unwrap_or_default();
        notify(
            "item/started",
            json!({ "threadId": tid, "turnId": turn, "startedAtMs": at,
            "item": { "type": "userMessage", "id": user, "clientId": p["clientUserMessageId"], "content": content } }),
        );
        notify(
            "item/completed",
            json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
            "item": { "type": "userMessage", "id": user, "clientId": p["clientUserMessageId"], "content": content } }),
        );
        if let Some(server) = mcp_auth().filter(|_| !self.signed_in) {
            notify(
                "mcpServer/startupStatus/updated",
                json!({ "threadId": tid, "name": server, "status": "failed", "failureReason": null,
                    "error": format!("The {server} MCP server is not logged in. Run `codex mcp login {server}`.") }),
            );
        }
        let mut status = "completed";
        let mut error = None;
        let mut limited = false;
        let prompt = text.trim();
        if let Some(command) = prompt.strip_prefix("cmd:") {
            if self.command(&tid, &turn, command.trim(), &cwd) {
                self.message(&tid, &turn, "done");
            } else if self.interrupted {
                status = "interrupted";
            } else {
                self.message(&tid, &turn, "the command was declined");
            }
        } else if let Some(spec) = prompt.strip_prefix("write:") {
            let (file, body) = spec.split_once('=').unwrap_or((spec, "written\n"));
            let item = self.item_id();
            let change = |s: &str| {
                json!({ "type": "fileChange", "id": item, "status": s,
                "changes": [{ "path": file, "kind": { "type": "add" }, "diff": body }] })
            };
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": change("inProgress") }),
            );
            let answer = if self.approval.is_string() {
                self.ask(
                    "item/fileChange/requestApproval",
                    json!({
                    "threadId": tid, "turnId": turn, "itemId": item, "reason": "Write the file" }),
                )
            } else {
                Waited::Answer(json!({ "decision": "accept" }))
            };
            match answer {
                Waited::Answer(a)
                    if a["decision"]
                        .as_str()
                        .is_some_and(|d| d.starts_with("accept")) =>
                {
                    let _ = std::fs::write(
                        std::path::Path::new(&cwd).join(file),
                        body.replace("\\n", "\n"),
                    );
                    notify(
                        "item/completed",
                        json!({ "threadId": tid, "turnId": turn, "completedAtMs": at, "item": change("completed") }),
                    );
                    self.message(&tid, &turn, "written");
                }
                Waited::Answer(_) => {
                    notify(
                        "item/completed",
                        json!({ "threadId": tid, "turnId": turn, "completedAtMs": at, "item": change("declined") }),
                    );
                    self.message(&tid, &turn, "the change was declined");
                }
                Waited::Interrupted => status = "interrupted",
            }
        } else if prompt == "perm" {
            let permissions = json!({ "fileSystem": { "read": ["C:\\data"], "write": ["C:\\data\\out"] }, "network": { "enabled": true } });
            match self.ask(
                "item/permissions/requestApproval",
                json!({
                "threadId": tid, "turnId": turn, "itemId": "perm-1", "reason": "Needs more access",
                "permissions": permissions }),
            ) {
                Waited::Answer(a) => {
                    let granted = a["permissions"].as_object().is_some_and(|o| !o.is_empty());
                    self.message(
                        &tid,
                        &turn,
                        &format!(
                            "permissions {} scope={}",
                            if granted { "granted" } else { "refused" },
                            a["scope"].as_str().unwrap_or("")
                        ),
                    );
                }
                Waited::Interrupted => status = "interrupted",
            }
        } else if prompt == "ask" {
            match self.ask("item/tool/requestUserInput", json!({
                "threadId": tid, "turnId": turn, "itemId": "ask-1", "isBlocking": true,
                "questions": [
                    { "id": "color", "header": "Color", "question": "Which color?",
                      "options": [{ "label": "Red", "description": "warm" }, { "label": "Blue", "description": "cool" }] },
                    { "id": "name", "header": "Name", "question": "What name?" } ] })) {
                Waited::Answer(a) => {
                    let pick = |k: &str| a["answers"][k]["answers"].as_array().map(|v| v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("+")).unwrap_or_default();
                    self.message(&tid, &turn, &format!("color={} name={}", pick("color"), pick("name")));
                }
                Waited::Interrupted => status = "interrupted",
            }
        } else if prompt == "elicit" {
            match self.ask(
                "mcpServer/elicitation/request",
                json!({
                "threadId": tid, "turnId": turn, "serverName": "docs", "mode": "form",
                "message": "Allow the docs server to read your notes?",
                "requestedSchema": { "type": "object", "properties": {} } }),
            ) {
                Waited::Answer(a) => self.message(
                    &tid,
                    &turn,
                    &format!("elicitation {}", a["action"].as_str().unwrap_or("")),
                ),
                Waited::Interrupted => status = "interrupted",
            }
        } else if prompt == "reason" {
            let item = self.item_id();
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": { "type": "reasoning", "id": item } }),
            );
            notify(
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": tid, "turnId": turn, "itemId": item, "summaryIndex": 0, "delta": "Checking " }),
            );
            notify(
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": tid, "turnId": turn, "itemId": item, "summaryIndex": 0, "delta": "the files" }),
            );
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
                "item": { "type": "reasoning", "id": item, "summary": ["Checking the files"], "content": [] } }),
            );
            self.message(&tid, &turn, "thought");
        } else if prompt == "plan" {
            notify(
                "turn/plan/updated",
                json!({ "threadId": tid, "turnId": turn, "explanation": "Two steps",
                "plan": [{ "step": "Read", "status": "completed" }, { "step": "Write", "status": "inProgress" }] }),
            );
            let item = self.item_id();
            notify(
                "item/plan/delta",
                json!({ "threadId": tid, "turnId": turn, "itemId": item, "delta": "1. Read\n" }),
            );
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
                "item": { "type": "plan", "id": item, "text": "1. Read\n2. Write\n" } }),
            );
        } else if prompt == "slow" {
            let item = self.item_id();
            let base = |status: &str, output: Option<&str>| {
                json!({ "type": "commandExecution", "id": item, "command": "build", "cwd": cwd,
                        "commandActions": [], "status": status, "source": "agent",
                        "aggregatedOutput": output, "exitCode": output.map(|_| 0), "durationMs": 5 })
            };
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": base("inProgress", None) }),
            );
            for chunk in ["compiling\n", "linking\n"] {
                notify(
                    "item/commandExecution/outputDelta",
                    json!({ "threadId": tid, "turnId": turn, "itemId": item, "delta": chunk }),
                );
            }
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
                "item": base("completed", Some("compiling\nlinking\n")) }),
            );
            self.message(&tid, &turn, "built");
        } else if prompt == "tail" {
            // A command still running: its first output has arrived, then it waits for an interrupt.
            let item = self.item_id();
            let base = json!({ "type": "commandExecution", "id": item, "command": "cargo build", "cwd": cwd,
                    "commandActions": [], "status": "inProgress", "source": "agent",
                    "aggregatedOutput": null, "exitCode": null, "durationMs": null });
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": base }),
            );
            notify(
                "item/commandExecution/outputDelta",
                json!({ "threadId": tid, "turnId": turn, "itemId": item, "delta": "   Compiling ochre v0.1.0\n" }),
            );
            while let Some(v) = self.input.next() {
                if v["method"] == "turn/interrupt" {
                    respond(&v["id"], json!({}));
                    status = "interrupted";
                    break;
                }
                self.handle(v);
            }
        } else if prompt == "imagegen" {
            let item = self.item_id();
            let path = std::path::Path::new(&cwd).join("generated.png");
            let _ = std::fs::write(&path, b"png");
            let image = |status: &str| {
                json!({ "type": "imageGeneration", "id": item, "status": status,
                        "revisedPrompt": "a red fox", "result": "", "savedPath": path.display().to_string() })
            };
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": image("inProgress") }),
            );
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at, "item": image("completed") }),
            );
            self.message(&tid, &turn, "drew it");
        } else if prompt == "spawn" {
            let item = self.item_id();
            let call = |status: &str, states: Value| {
                json!({ "type": "collabAgentToolCall", "id": item, "tool": "spawnAgent", "status": status,
                        "senderThreadId": tid, "receiverThreadIds": ["thr-child"], "prompt": "Check the docs\nand report",
                        "model": "gpt-fake-mini", "agentsStates": states })
            };
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": call("inProgress", json!({})) }),
            );
            // The child's own turn, on the parent's connection.
            let child_item = self.item_id();
            notify(
                "item/started",
                json!({ "threadId": "thr-child", "turnId": "child-turn", "startedAtMs": at,
                "item": { "type": "commandExecution", "id": child_item, "command": "ls", "cwd": cwd,
                          "commandActions": [], "status": "inProgress", "source": "agent",
                          "aggregatedOutput": null, "exitCode": null, "durationMs": null } }),
            );
            notify(
                "item/completed",
                json!({ "threadId": "thr-child", "turnId": "child-turn", "completedAtMs": at,
                "item": { "type": "commandExecution", "id": child_item, "command": "ls", "cwd": cwd,
                          "commandActions": [], "status": "completed", "source": "agent",
                          "aggregatedOutput": "docs\n", "exitCode": 0, "durationMs": 5 } }),
            );
            self.message("thr-child", "child-turn", "the docs are fine");
            notify(
                "turn/completed",
                json!({ "threadId": "thr-child", "turn": { "id": "child-turn", "items": [], "status": "completed",
                    "error": null, "startedAt": now_secs(), "completedAt": now_secs() } }),
            );
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at, "item": call("completed",
                    json!({ "thr-child": { "status": "completed", "message": "the docs are fine" } })) }),
            );
            self.message(&tid, &turn, "spawned");
        } else if let Some(inner) = prompt
            .strip_prefix("subagent:")
            .or_else(|| prompt.strip_prefix("poke:"))
        {
            let said = match self.agent.clone().filter(|_| prompt.starts_with("poke:")) {
                Some(agent) => {
                    self.activity(&tid, &turn, "interacted", &agent);
                    self.agent_turn(&tid, &turn, inner, &cwd, &agent)
                }
                None => self.subagent(&tid, &turn, inner, &cwd),
            };
            match said {
                Some(said) => self.message(&tid, &turn, &format!("the subagent said: {said}")),
                None => status = "interrupted",
            }
        } else if let Some(inner) = prompt.strip_prefix("background:") {
            let agent = self.spawn_agent(&tid, &turn);
            self.message(&tid, &turn, "started it");
            self.later = Some((inner.to_owned(), agent));
        } else if let Some(command) = prompt
            .strip_prefix("bg:")
            .or_else(|| prompt.strip_prefix("bg-gone:"))
        {
            let id = self.item_id();
            let process = format!("{}", 40_000 + self.next_item);
            let item = json!({ "type": "commandExecution", "id": id, "command": command, "cwd": cwd,
                "commandActions": [], "status": "inProgress", "source": "unifiedExecStartup",
                "processId": process, "aggregatedOutput": null, "exitCode": null, "durationMs": null });
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": item }),
            );
            notify(
                "item/commandExecution/outputDelta",
                json!({ "threadId": tid, "turnId": turn, "itemId": id, "delta": "listening\n" }),
            );
            if prompt.starts_with("bg:") {
                self.terminals
                    .push((tid.clone(), turn.clone(), process, item));
            }
            self.message(&tid, &turn, "it runs on");
        } else if prompt == "release" {
            self.message(&tid, &turn, "released");
            self.released = true;
        } else if matches!(prompt, "aside" | "aside-hang") {
            let item = self.item_id();
            let aside = json!({ "type": "agentMessage", "id": item, "text": "Which branch?",
                "delivery": "async",
                "questions": [{ "title": "Which branch?", "options": ["main", "dev"] }] });
            for method in ["item/started", "item/completed"] {
                notify(
                    method,
                    json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": aside }),
                );
            }
            self.message(&tid, &turn, "going on meanwhile");
            while let Some(v) = (prompt == "aside-hang")
                .then(|| self.input.next())
                .flatten()
            {
                if v["method"] == "turn/steer" {
                    respond(&v["id"], json!({ "turnId": turn }));
                    let said = steer_text(&v["params"]);
                    self.message(&tid, &turn, &format!("steered: {said}"));
                    break;
                }
                self.handle(v);
            }
        } else if prompt == "wake" {
            self.message(&tid, &turn, "waiting for the subagent");
            self.wake = true;
        } else if prompt == "search" {
            let item = self.item_id();
            let search = |q: &str| json!({ "type": "webSearch", "id": item, "query": q, "action": { "type": "search", "query": q } });
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": search("") }),
            );
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at, "item": search("rust news") }),
            );
            self.message(&tid, &turn, "searched");
        } else if prompt == "fail" {
            status = "failed";
            error = Some(json!({ "message": "the model failed", "codexErrorInfo": "other" }));
        } else if prompt == "limit" {
            notify(
                "account/rateLimits/updated",
                json!({ "rateLimits": Self::rate_limits(100) }),
            );
            limited = true;
            status = "failed";
            error = Some(
                json!({ "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded" }),
            );
        } else if matches!(prompt, "hang" | "deaf" | "deaf-hang") {
            // Waits for an interrupt; a steer is echoed and ends the turn.
            while let Some(v) = self.input.next() {
                match v["method"].as_str() {
                    Some("turn/interrupt") => {
                        respond(&v["id"], json!({}));
                        status = "interrupted";
                        break;
                    }
                    Some("turn/steer") => {
                        respond(&v["id"], json!({ "turnId": turn }));
                        if prompt == "deaf" {
                            break;
                        }
                        if prompt == "deaf-hang" {
                            continue;
                        }
                        let user = self.item_id();
                        notify(
                            "item/completed",
                            json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
                            "item": { "type": "userMessage", "id": user,
                                "clientId": v["params"]["clientUserMessageId"], "content": v["params"]["input"] } }),
                        );
                        self.message(
                            &tid,
                            &turn,
                            &format!("steered: {}", steer_text(&v["params"])),
                        );
                        break;
                    }
                    _ => self.handle(v),
                }
            }
        } else if let Some(call) = prompt.strip_prefix("mcp:") {
            let (server, tool) = call.split_once('/').unwrap_or((call, ""));
            let scenario = scenario().unwrap_or(json!({}));
            let tool_meta = scenario["servers"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .find(|s| s["name"] == server)
                .and_then(|s| s["tools"].as_array().cloned())
                .and_then(|t| t.into_iter().find(|t| t["name"] == tool))
                .unwrap_or(json!({}));
            let item = self.item_id();
            let call = |status: &str, result: Value| {
                json!({ "type": "mcpToolCall", "id": item, "server": server, "tool": tool,
                "arguments": { "city": "Oslo" }, "status": status, "result": result,
                "mcpAppUi": tool_meta["_meta"]["ui"] })
            };
            notify(
                "item/started",
                json!({ "threadId": tid, "turnId": turn, "startedAtMs": at, "item": call("inProgress", Value::Null) }),
            );
            notify(
                "item/completed",
                json!({ "threadId": tid, "turnId": turn, "completedAtMs": at,
                "item": call("completed", json!({ "content": [{ "type": "text", "text": tool_meta["output"] }], "structuredContent": null })) }),
            );
            // Stays until the host has read the app (a moment), as T3 holds its turn.
            self.serve_for(600);
            self.message(&tid, &turn, "called");
        } else {
            let model = p["model"].as_str().unwrap_or("none");
            let effort = p["effort"].as_str().unwrap_or("none");
            let tier = p["serviceTier"].as_str().unwrap_or("none");
            let sandbox = p["sandboxPolicy"]["type"].as_str().unwrap_or("none");
            let approval = if self.approval.is_string() {
                self.approval.as_str().unwrap_or("").to_owned()
            } else if self.approval.is_null() {
                "none".into()
            } else {
                "granular".into()
            };
            let mut reply = format!(
                "echo: {prompt} [model={model} effort={effort} tier={tier} mode={} approval={approval} sandbox={sandbox}]",
                self.mode
            );
            if images > 0 {
                reply.push_str(&format!(" images={images}"));
            }
            if let Some(summary) = p["summary"].as_str().filter(|s| *s != "auto") {
                reply.push_str(&format!(" summary={summary}"));
            }
            if let Some(ctx) = p["additionalContext"].as_object() {
                reply.push_str(&format!(
                    " context={}",
                    ctx.keys().cloned().collect::<Vec<_>>().join(",")
                ));
            }
            self.message(&tid, &turn, &reply);
        }
        notify(
            "thread/tokenUsage/updated",
            json!({ "threadId": tid, "turnId": turn, "tokenUsage": usage(1000, 400_000) }),
        );
        if !limited {
            notify(
                "account/rateLimits/updated",
                json!({ "rateLimits": Self::rate_limits(15) }),
            );
        }
        self.end_turn(&tid, &turn, status, error);
        if let Some((inner, agent)) = self.later.take() {
            let _ = self.agent_turn(&tid, &turn, &inner, &cwd, &agent);
            self.interrupted = false;
            return;
        }
        if prompt == "release" {
            while !self.terminals.is_empty() {
                self.end_terminal(0, Some(0), "listening\nserved 3 requests\n");
            }
        }
        // The client's next requests (a goal's activation) are answered before the turn goes on.
        self.serve_for(100);
        if std::mem::take(&mut self.wake) {
            let next = self.begin_turn(&tid);
            self.message(&tid, &next, "the subagent finished");
            self.end_turn(&tid, &next, "completed", None);
        }
        // A goal that is still active starts one more turn of its own, which completes it.
        let active = self
            .threads
            .get(&tid)
            .and_then(|t| t.goal.clone())
            .filter(|g| g["status"] == "active");
        if status == "completed"
            && let Some(mut goal) = active
        {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let next = self.begin_turn(&tid);
            let objective = goal["objective"].as_str().unwrap_or_default().to_owned();
            self.message(&tid, &next, &format!("goal turn: {objective}"));
            goal["status"] = json!("complete");
            if let Some(t) = self.threads.get_mut(&tid) {
                t.goal = Some(goal.clone());
            }
            notify(
                "thread/goal/updated",
                json!({ "threadId": tid, "turnId": next, "goal": goal }),
            );
            self.end_turn(&tid, &next, "completed", None);
        }
    }

    /// Answers requests for a while (the host reading an app's document).
    fn serve_for(&mut self, ms: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
            let Some(v) = self.input.next_within(left.as_millis() as u64) else {
                break;
            };
            self.handle(v);
        }
    }
}

fn steer_text(params: &Value) -> String {
    params["input"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|i| i["text"].as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n")
}

fn usage(last: i64, window: i64) -> Value {
    let block = |n: i64| json!({ "totalTokens": n, "inputTokens": n - 100, "cachedInputTokens": 10, "outputTokens": 100, "reasoningOutputTokens": 0 });
    json!({ "total": block(last), "last": block(last), "modelContextWindow": window })
}

fn note_call(request: &Value) {
    if let Ok(file) = std::env::var("OCHRE_FAKE_CODEX_MCP_APPS")
        && let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{file}.calls.jsonl"))
    {
        let _ = writeln!(log, "{request}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("codex-cli 0.0.0-fake");
        return;
    }
    // The CLI's other commands the engine runs: `mcp list --json` and `exec`.
    if let Some(i) = args.iter().position(|a| a == "mcp") {
        log(&format!("argv {}", args.join(" ")));
        if args.get(i + 1).map(String::as_str) == Some("list") {
            match std::env::var("OCHRE_FAKE_CODEX_MCP_LIST") {
                Ok(list) => println!("{list}"),
                Err(_) => println!("[]"),
            }
        }
        return;
    }
    if args.first().map(String::as_str) == Some("exec") {
        return exec(&args);
    }
    if args.first().map(String::as_str) != Some("app-server") {
        eprintln!("ochre-fake-codex: only `app-server` is supported");
        std::process::exit(2);
    }
    let mut fake = Fake {
        state: std::env::var_os("OCHRE_FAKE_CODEX_STATE").map(Into::into),
        input: Input::spawn(),
        threads: HashMap::new(),
        next_thread: 0,
        next_turn: 0,
        next_item: 0,
        next_request: 0,
        approval: Value::Null,
        mode: "default".into(),
        interrupted: false,
        steered: vec![],
        wake: false,
        later: None,
        agent: None,
        released: false,
        terminals: vec![],
        signed_in: false,
    };
    let _ = &fake.steered;
    fake.load();
    while let Some(v) = fake.input.next() {
        fake.handle(v);
    }
}

/// `codex exec --output-schema S --output-last-message O -`: reads the prompt and writes an object
/// that fits the schema (`OCHRE_FAKE_CODEX_EXEC` names a file holding the reply to give instead).
fn exec(args: &[String]) {
    log(&format!("argv {}", args.join(" ")));
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let mut prompt = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
    log(&format!("prompt {}", prompt.trim()));
    let schema: Value = value("--output-schema")
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let reply = match std::env::var("OCHRE_FAKE_CODEX_EXEC")
        .ok()
        .and_then(|f| std::fs::read_to_string(f).ok())
    {
        Some(text) => text,
        None => {
            let mut out = serde_json::Map::new();
            for (name, property) in schema["properties"].as_object().into_iter().flatten() {
                let kind = property["type"].as_str().unwrap_or("string");
                out.insert(
                    name.clone(),
                    match kind {
                        "boolean" => json!(false),
                        "array" => json!([]),
                        "object" => json!({}),
                        _ => json!(format!("fake {name}")),
                    },
                );
            }
            Value::Object(out).to_string()
        }
    };
    if let Some(file) = value("--output-last-message") {
        let _ = std::fs::write(file, reply);
    }
}
