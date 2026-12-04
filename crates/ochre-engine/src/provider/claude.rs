//! Claude Code over its stream-json print mode: one long-lived `claude -p` process per thread,
//! user messages on stdin, the control protocol (`control_request`/`control_response`) for tool
//! approvals and interrupts.

use super::{Capabilities, SessionConfig, SessionInput, SessionOutput, now_ms};
use ochre_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

pub const CAPABILITIES: Capabilities = Capabilities {
    permission_modes: &[
        PermissionMode::Supervised,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAccess,
        PermissionMode::Plan,
    ],
    interrupt: true,
    resume: true,
    rollback: true,
    steer: true,
    inline_context: true,
    injects_history: false,
};

pub fn args(config: &SessionConfig) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // Echoes each consumed user message, so a steer is known to have landed.
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
        "--permission-mode",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.push(
        match config.permission_mode {
            // T3 maps approval-required to the SDK's `default`.
            PermissionMode::Supervised => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::FullAccess => "bypassPermissions",
            PermissionMode::Plan => "plan",
        }
        .into(),
    );
    if config.permission_mode == PermissionMode::FullAccess {
        a.push("--allow-dangerously-skip-permissions".into());
    }
    if let Some(model) = &config.model {
        a.extend(["--model".into(), model.clone()]);
    }
    a.extend(crate::models::claude_option_args(
        config.model.as_deref(),
        &config.model_options,
    ));
    if let Some(id) = &config.resume {
        a.extend(["--resume".into(), id.clone()]);
        if let Some(at) = &config.resume_at {
            a.extend(["--resume-session-at".into(), at.clone()]);
        }
        if config.fork {
            a.push("--fork-session".into());
        }
    }
    a
}

/// The user's extra arguments with T3's agent tools added: `--mcp-config` for the servers, and
/// the disabled skills as `skillOverrides` merged into the user's own `--settings`.
pub fn tool_args(config: &SessionConfig) -> Vec<String> {
    let tools = &config.tools;
    let mut out = Vec::new();
    let mut user_settings = None;
    let mut args = config.extra_args.iter();
    while let Some(a) = args.next() {
        if a == "--settings" && !tools.disabled_skills.is_empty() {
            user_settings = args.next().cloned();
        } else if let Some(v) = a
            .strip_prefix("--settings=")
            .filter(|_| !tools.disabled_skills.is_empty())
        {
            user_settings = Some(v.to_owned());
        } else {
            out.push(a.clone());
        }
    }
    if let Some(settings) =
        crate::tools::claude_skill_settings(user_settings.as_deref(), &tools.disabled_skills)
    {
        out.extend(["--settings".into(), settings]);
    }
    let mut servers = tools.servers.clone();
    if let Some(ochre) = &tools.ochre {
        servers.push((
            crate::thread_mcp::SERVER_NAME.to_owned(),
            crate::tools::McpTransport::Http {
                url: ochre.url.clone(),
                headers: vec![crate::tools::McpVar {
                    name: "Authorization".into(),
                    value: ochre.authorization.clone(),
                    ..Default::default()
                }],
            },
        ));
        // As T3: Ochre's own tools never ask for approval; they check the thread's mode.
        out.extend([
            "--allowedTools".into(),
            format!("mcp__{}", crate::thread_mcp::SERVER_NAME),
            "--append-system-prompt".into(),
            crate::thread_mcp::instructions(true),
        ]);
    }
    if !servers.is_empty() {
        out.extend([
            "--mcp-config".into(),
            crate::tools::claude_mcp_config(&servers).to_string(),
        ]);
    }
    out
}

/// Pure translation of Claude's stdout lines. Separate from the process so fixtures can drive it.
pub struct Translator {
    thread_id: ThreadId,
    turn: Option<TurnId>,
    text_item: Option<ItemId>,
    tools: HashMap<String, (ItemId, String, Value, Millis)>,
    /// Inputs of pending approvals, echoed back as `updatedInput` on allow.
    approvals: HashMap<String, Value>,
    /// The last top-level assistant message of the current turn (`--resume-session-at` target).
    cursor: Option<String>,
    /// Steering messages written into the turn and not yet echoed back by Claude Code.
    steers: std::collections::HashSet<String>,
    /// The current message's usage, merged from `message_start` and `message_delta`.
    usage: Value,
    /// Last context size reported, so a window learned later can be sent with it.
    context: u64,
    /// A usage limit Claude Code reported as reached: reset time and T3's label.
    limit: Option<(Option<Millis>, String)>,
    /// The compaction row of the compaction in progress.
    compaction: Option<ItemId>,
    /// Skills from the session's `init`, for `$skill` rewriting.
    pub skills: Vec<String>,
    /// The turn's `Agent` calls by tool use id, with their input (description, prompt).
    agent_calls: HashMap<String, Value>,
    /// Subagents seen started, by their parent tool use id; `task_id` to that id.
    subagents: std::collections::HashSet<String>,
    task_calls: HashMap<String, String>,
    /// Subagents' own open tool calls: call id to (item, parent tool use id, name, input, time).
    subagent_tools: HashMap<String, (ItemId, String, String, Value, Millis)>,
}

/// Claude Code's subagent tool (`Agent`, `Task` in older versions).
fn is_agent_tool(name: &str) -> bool {
    matches!(name, "Agent" | "Task")
}

/// T3's skill dispatch: `$name` of a known skill becomes `/name`. Claude Code expands only a
/// command that starts the last text block, so the message splits before the last skill; an
/// earlier one is pointed at instead.
pub fn skill_blocks(text: &str, skills: &[String]) -> Vec<String> {
    let mut found: Vec<(usize, &str)> = Vec::new();
    for (at, _) in text.match_indices('$') {
        let starts_word = at == 0 || text[..at].ends_with(char::is_whitespace);
        let name: String = text[at + 1..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
            .collect();
        if starts_word && let Some(skill) = skills.iter().find(|s| **s == name) {
            found.push((at, skill.as_str()));
        }
    }
    let Some(&(last, last_name)) = found.last() else {
        return vec![text.to_owned()];
    };
    let mut lead = text[..last].to_owned();
    for (at, name) in found.iter().rev().skip(1) {
        lead.replace_range(*at..at + 1 + name.len(), &format!("/{name}"));
    }
    let rest = &text[last + 1 + last_name.len()..];
    let tail = format!("/{last_name}{rest}");
    if lead.trim().is_empty() {
        vec![tail]
    } else {
        vec![lead.trim_end().to_owned(), tail]
    }
}

/// T3's context count: everything in the prompt (cached or not) plus the reply.
fn context_tokens(usage: &Value) -> Option<u64> {
    let n = |k: &str| usage[k].as_u64().unwrap_or(0);
    let input = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
    (input > 0).then(|| input + n("output_tokens"))
}

/// T3's labels for Claude's limit types.
fn limit_label(kind: &str) -> String {
    match kind {
        "five_hour" => "5-hour",
        "seven_day" => "7-day",
        "seven_day_opus" => "7-day Opus",
        "seven_day_sonnet" => "7-day Sonnet",
        "seven_day_overage_included" => "7-day model",
        "overage" => "overage",
        _ => "usage",
    }
    .into()
}

/// T3's failure text for a turn a usage limit stopped.
pub const USAGE_LIMIT_MESSAGE: &str =
    "Claude usage limit reached. Send the message again once the limit resets.";

/// Something the translator wants done: report to the engine or write to Claude's stdin.
#[derive(Debug, PartialEq)]
pub enum Action {
    Out(SessionOutput),
    Write(Value),
}

impl Translator {
    pub fn new(thread_id: ThreadId) -> Self {
        Self {
            thread_id,
            turn: None,
            text_item: None,
            tools: HashMap::new(),
            approvals: HashMap::new(),
            cursor: None,
            steers: Default::default(),
            usage: Value::Null,
            context: 0,
            limit: None,
            compaction: None,
            skills: Vec::new(),
            agent_calls: HashMap::new(),
            subagents: Default::default(),
            task_calls: HashMap::new(),
            subagent_tools: HashMap::new(),
        }
    }

    fn subagent(&self, tool_use_id: &str, event: super::SubagentEvent) -> Action {
        Action::Out(SessionOutput::Subagent {
            tool_use_id: tool_use_id.to_owned(),
            event,
        })
    }

    /// The subagent of `tool_use_id` has started: said once, from `task_started` or, without
    /// one, from its first message and the `Agent` call's input.
    fn start_subagent(
        &mut self,
        tool_use_id: &str,
        title: Option<&str>,
        prompt: Option<&str>,
        out: &mut Vec<Action>,
    ) {
        if !self.subagents.insert(tool_use_id.to_owned()) {
            return;
        }
        let input = self.agent_calls.get(tool_use_id);
        let pick = |given: Option<&str>, key: &str| {
            given
                .map(str::to_owned)
                .or_else(|| input.and_then(|i| i[key].as_str()).map(str::to_owned))
                .unwrap_or_default()
        };
        let event = super::SubagentEvent::Started {
            title: pick(title, "description"),
            prompt: pick(prompt, "prompt"),
            prompt_item: ItemId::new(),
        };
        out.push(self.subagent(tool_use_id, event));
    }

    fn finish_subagent(
        &mut self,
        tool_use_id: &str,
        status: TurnStatus,
        result: Option<String>,
        out: &mut Vec<Action>,
    ) {
        if !self.subagents.remove(tool_use_id) {
            return;
        }
        out.push(self.subagent(
            tool_use_id,
            super::SubagentEvent::Finished { status, result },
        ));
    }

    /// Records a usage report and says how full the context is now.
    fn report_usage(&mut self, usage: &Value, out: &mut Vec<Action>) {
        if let Value::Object(fields) = usage {
            if !self.usage.is_object() {
                self.usage = json!({});
            }
            for (k, v) in fields {
                if !v.is_null() {
                    self.usage[k] = v.clone();
                }
            }
        }
        if let Some(used) = context_tokens(&self.usage) {
            self.context = used;
            out.push(Action::Out(SessionOutput::ContextUsage {
                used,
                window: None,
            }));
        }
    }

    pub fn begin_turn(&mut self, turn_id: TurnId) {
        self.turn = Some(turn_id);
        self.text_item = None;
        self.cursor = None;
    }

    pub fn current_turn(&self) -> Option<&TurnId> {
        self.turn.as_ref()
    }

    pub fn take_approval_input(&mut self, native_id: &str) -> Value {
        self.approvals
            .remove(native_id)
            .unwrap_or_else(|| json!({}))
    }

    fn item(&self, turn_id: &TurnId, id: ItemId, kind: ItemKind, now: Millis) -> Action {
        Action::Out(SessionOutput::Item(Item {
            id,
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.clone(),
            kind,
            created_at: now,
        }))
    }

    pub fn on_line(&mut self, line: &str, now: Millis) -> Vec<Action> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            tracing::debug!(line, "claude: non-JSON stdout line");
            return vec![];
        };
        let mut out = vec![];
        match v["type"].as_str().unwrap_or_default() {
            "system" if v["subtype"] == "init" => {
                if let Some(id) = v["session_id"].as_str() {
                    out.push(Action::Out(SessionOutput::SessionId(id.to_owned())));
                }
            }
            "control_request" => self.on_control_request(&v, now, &mut out),
            "system" if v["subtype"] == "init" => {
                let names = |k: &str| -> Vec<String> {
                    v[k].as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|n| n.as_str().map(str::to_owned))
                        .collect()
                };
                let catalog = super::Catalog {
                    commands: names("slash_commands"),
                    skills: names("skills"),
                };
                self.skills = catalog.skills.clone();
                out.push(Action::Out(SessionOutput::Catalog(catalog)));
            }
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                let overage = matches!(
                    info["overageStatus"].as_str(),
                    Some("allowed" | "allowed_warning")
                ) || info["isUsingOverage"].as_bool().unwrap_or(false);
                match info["status"].as_str() {
                    Some("rejected") if !overage => {
                        let reset = info["resetsAt"].as_i64().map(|s| s * 1000);
                        let label = limit_label(info["rateLimitType"].as_str().unwrap_or(""));
                        self.limit = Some((reset, label));
                    }
                    Some("allowed" | "allowed_warning") => self.limit = None,
                    _ => {}
                }
            }
            _ => {}
        }
        let Some(turn_id) = self.turn.clone() else {
            return out;
        };
        match v["type"].as_str().unwrap_or_default() {
            // T3: a subagent's thread starts with `task_started`; its outcome comes with
            // `task_notification` or its `Agent` call's result.
            "system" if v["subtype"] == "task_started" => {
                if let Some(call) = v["tool_use_id"].as_str() {
                    if let Some(task) = v["task_id"].as_str() {
                        self.task_calls.insert(task.to_owned(), call.to_owned());
                    }
                    self.start_subagent(
                        call,
                        v["description"].as_str(),
                        v["prompt"].as_str(),
                        &mut out,
                    );
                }
            }
            "system" if v["subtype"] == "task_notification" => {
                if let Some(call) = v["task_id"]
                    .as_str()
                    .and_then(|t| self.task_calls.get(t))
                    .cloned()
                {
                    let status = match v["status"].as_str() {
                        Some("completed") => TurnStatus::Completed,
                        Some("stopped") => TurnStatus::Interrupted,
                        _ => TurnStatus::Failed {
                            message: v["summary"]
                                .as_str()
                                .unwrap_or("The subagent failed.")
                                .to_owned(),
                        },
                    };
                    let summary = v["summary"].as_str().map(str::to_owned);
                    self.finish_subagent(&call, status, summary, &mut out);
                }
            }
            "assistant" if v["parent_tool_use_id"].is_string() => {
                let parent = v["parent_tool_use_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                self.start_subagent(&parent, None, None, &mut out);
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    let kind = match block["type"].as_str().unwrap_or_default() {
                        "text" => {
                            let text = block["text"].as_str().unwrap_or_default();
                            if text.is_empty() {
                                continue;
                            }
                            ItemKind::AssistantText {
                                text: text.to_owned(),
                            }
                        }
                        "thinking" => {
                            let text = block["thinking"].as_str().unwrap_or_default();
                            if text.is_empty() {
                                continue;
                            }
                            ItemKind::Reasoning {
                                text: text.to_owned(),
                            }
                        }
                        "tool_use" => {
                            let call_id = block["id"].as_str().unwrap_or_default().to_owned();
                            let name = block["name"].as_str().unwrap_or_default().to_owned();
                            let input = block["input"].clone();
                            let id = ItemId::new();
                            self.subagent_tools.insert(
                                call_id.clone(),
                                (id.clone(), parent.clone(), name.clone(), input.clone(), now),
                            );
                            let kind = ItemKind::ToolCall {
                                call_id,
                                name,
                                input,
                                output: None,
                                is_error: false,
                            };
                            out.push(self.subagent(
                                &parent,
                                super::SubagentEvent::Item {
                                    id,
                                    kind,
                                    created_at: now,
                                },
                            ));
                            continue;
                        }
                        _ => continue,
                    };
                    out.push(self.subagent(
                        &parent,
                        super::SubagentEvent::Item {
                            id: ItemId::new(),
                            kind,
                            created_at: now,
                        },
                    ));
                }
            }
            "user" if v["parent_tool_use_id"].is_string() => {
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] != "tool_result" {
                        continue;
                    }
                    let call_id = block["tool_use_id"].as_str().unwrap_or_default();
                    let Some((id, parent, name, input, created)) =
                        self.subagent_tools.remove(call_id)
                    else {
                        continue;
                    };
                    let kind = ItemKind::ToolCall {
                        call_id: call_id.to_owned(),
                        name,
                        input,
                        output: Some(tool_result_text(&block["content"])),
                        is_error: block["is_error"].as_bool().unwrap_or(false),
                    };
                    out.push(self.subagent(
                        &parent,
                        super::SubagentEvent::Item {
                            id,
                            kind,
                            created_at: created,
                        },
                    ));
                }
            }
            // T3's compaction row: "Compacting context", then "Context compacted 968K → 21.9K".
            "system" if v["subtype"] == "status" && v["status"] == "compacting" => {
                let id = self.compaction.get_or_insert_with(ItemId::new).clone();
                out.push(self.item(
                    &turn_id,
                    id,
                    ItemKind::Compaction {
                        before: None,
                        after: None,
                        running: true,
                        failed: None,
                        stopped: false,
                    },
                    now,
                ));
            }
            // T3's "Context compaction failed": the CLI reports why in `compact_error`.
            "system"
                if v["subtype"] == "status"
                    && v["compact_result"].as_str().is_some_and(|r| r != "success") =>
            {
                let id = self.compaction.take().unwrap_or_default();
                let failure = v["compact_result"] == "failed" || v["compact_result"] == "error";
                out.push(
                    self.item(
                        &turn_id,
                        id,
                        ItemKind::Compaction {
                            before: None,
                            after: None,
                            running: false,
                            failed: failure.then(|| {
                                v["compact_error"].as_str().unwrap_or_default().to_owned()
                            }),
                            stopped: !failure,
                        },
                        now,
                    ),
                );
            }
            "system" if v["subtype"] == "compact_boundary" => {
                let meta = &v["compact_metadata"];
                let after = meta["post_tokens"].as_f64().map(|t| t.round() as u64);
                let id = self.compaction.take().unwrap_or_default();
                out.push(self.item(
                    &turn_id,
                    id,
                    ItemKind::Compaction {
                        before: meta["pre_tokens"].as_u64(),
                        after,
                        running: false,
                        failed: None,
                        stopped: false,
                    },
                    now,
                ));
                if let Some(after) = after {
                    self.context = after;
                    out.push(Action::Out(SessionOutput::ContextUsage {
                        used: after,
                        window: None,
                    }));
                }
            }
            "stream_event" if v["parent_tool_use_id"].is_null() => {
                let e = &v["event"];
                match e["type"].as_str().unwrap_or_default() {
                    "message_start" => {
                        self.usage = Value::Null;
                        let usage = e["message"]["usage"].clone();
                        // T3 reads the prompt cache's life from what this request cached.
                        let cached = |k: &str| usage["cache_creation"][k].as_u64().unwrap_or(0);
                        let ttl = if cached("ephemeral_1h_input_tokens") > 0 {
                            Some(3_600_000)
                        } else if cached("ephemeral_5m_input_tokens") > 0 {
                            Some(300_000)
                        } else {
                            None
                        };
                        if let Some(ttl_ms) = ttl {
                            out.push(Action::Out(SessionOutput::CacheTtl(ttl_ms)));
                        }
                        self.report_usage(&usage, &mut out);
                    }
                    "message_delta" => {
                        let usage = e["usage"].clone();
                        self.report_usage(&usage, &mut out);
                    }
                    "content_block_start" if e["content_block"]["type"] == "text" => {
                        self.text_item = Some(ItemId::new());
                    }
                    "content_block_delta" if e["delta"]["type"] == "text_delta" => {
                        let item_id = self.text_item.get_or_insert_with(ItemId::new).clone();
                        if let Some(text) = e["delta"]["text"].as_str() {
                            out.push(Action::Out(SessionOutput::TextDelta {
                                turn_id,
                                item_id,
                                text: text.to_owned(),
                            }));
                        }
                    }
                    _ => {}
                }
            }
            // Subagent traffic (non-null parent_tool_use_id) stays inside its Task tool call.
            "assistant" if v["parent_tool_use_id"].is_null() => {
                if let Some(uuid) = v["uuid"].as_str() {
                    self.cursor = Some(uuid.to_owned());
                }
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str().unwrap_or_default() {
                        "text" => {
                            let text = block["text"].as_str().unwrap_or_default().to_owned();
                            let id = self.text_item.take().unwrap_or_default();
                            if !text.is_empty() {
                                out.push(self.item(
                                    &turn_id,
                                    id,
                                    ItemKind::AssistantText { text },
                                    now,
                                ));
                            }
                        }
                        "thinking" => {
                            let text = block["thinking"].as_str().unwrap_or_default();
                            if !text.is_empty() {
                                out.push(self.item(
                                    &turn_id,
                                    ItemId::new(),
                                    ItemKind::Reasoning {
                                        text: text.to_owned(),
                                    },
                                    now,
                                ));
                            }
                        }
                        // The plan itself arrives through the permission prompt (below).
                        "tool_use" if block["name"] == "ExitPlanMode" => {}
                        "tool_use" => {
                            let call_id = block["id"].as_str().unwrap_or_default().to_owned();
                            let name = block["name"].as_str().unwrap_or_default().to_owned();
                            let input = block["input"].clone();
                            let id = ItemId::new();
                            if is_agent_tool(&name) {
                                self.agent_calls.insert(call_id.clone(), input.clone());
                            }
                            self.tools.insert(
                                call_id.clone(),
                                (id.clone(), name.clone(), input.clone(), now),
                            );
                            out.push(self.item(
                                &turn_id,
                                id,
                                ItemKind::ToolCall {
                                    call_id,
                                    name,
                                    input,
                                    output: None,
                                    is_error: false,
                                },
                                now,
                            ));
                        }
                        _ => {}
                    }
                }
            }
            "user" if v["parent_tool_use_id"].is_null() => {
                if let Some(uuid) = v["uuid"].as_str() {
                    self.steers.remove(uuid);
                }
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] != "tool_result" {
                        continue;
                    }
                    let call_id = block["tool_use_id"].as_str().unwrap_or_default();
                    let Some((id, name, input, created)) = self.tools.remove(call_id) else {
                        continue;
                    };
                    // The `Agent` call's result is its subagent's final answer.
                    if is_agent_tool(&name) {
                        let failed = block["is_error"].as_bool().unwrap_or(false);
                        let text = tool_result_text(&block["content"]);
                        let status = if failed {
                            TurnStatus::Failed {
                                message: text.clone(),
                            }
                        } else {
                            TurnStatus::Completed
                        };
                        self.finish_subagent(call_id, status, Some(text), &mut out);
                    }
                    out.push(Action::Out(SessionOutput::Item(Item {
                        id,
                        thread_id: self.thread_id.clone(),
                        turn_id: turn_id.clone(),
                        kind: ItemKind::ToolCall {
                            call_id: call_id.to_owned(),
                            name,
                            input,
                            output: Some(tool_result_text(&block["content"])),
                            is_error: block["is_error"].as_bool().unwrap_or(false),
                        },
                        created_at: created,
                    })));
                }
            }
            // A result before a steer landed is not the end: Claude Code takes the steer as its
            // next turn, which stays part of this one.
            "result" if !self.steers.is_empty() => {
                self.text_item = None;
            }
            "result" => {
                // The model's window, from Claude Code's per-model ledger.
                let window = v["modelUsage"]
                    .as_object()
                    .and_then(|m| m.values().filter_map(|u| u["contextWindow"].as_u64()).max());
                if window.is_some() && self.context > 0 {
                    out.push(Action::Out(SessionOutput::ContextUsage {
                        used: self.context,
                        window,
                    }));
                }
                let failed = v["is_error"].as_bool().unwrap_or(false) || v["subtype"] != "success";
                if failed && let Some((reset_at, label)) = self.limit.take() {
                    out.push(Action::Out(SessionOutput::UsageLimit { reset_at, label }));
                    self.turn = None;
                    self.text_item = None;
                    self.tools.clear();
                    out.push(Action::Out(SessionOutput::TurnFinished {
                        turn_id,
                        status: TurnStatus::Failed {
                            message: USAGE_LIMIT_MESSAGE.into(),
                        },
                    }));
                    return out;
                }
                let status =
                    if v["is_error"].as_bool().unwrap_or(false) || v["subtype"] != "success" {
                        let message = v["result"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| {
                                v["errors"]
                                    .as_array()
                                    .and_then(|e| e.first())
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or_else(|| {
                                format!(
                                    "Claude Code ended the turn with {}.",
                                    v["subtype"].as_str().unwrap_or("an error")
                                )
                            });
                        TurnStatus::Failed { message }
                    } else {
                        TurnStatus::Completed
                    };
                self.turn = None;
                self.text_item = None;
                self.tools.clear();
                if let Some(cursor) = self.cursor.take() {
                    out.push(Action::Out(SessionOutput::TurnCursor {
                        turn_id: turn_id.clone(),
                        cursor,
                    }));
                }
                out.push(Action::Out(SessionOutput::TurnFinished { turn_id, status }));
            }
            _ => {}
        }
        out
    }

    fn on_control_request(&mut self, v: &Value, now: Millis, out: &mut Vec<Action>) {
        let native_id = v["request_id"].as_str().unwrap_or_default().to_owned();
        let req = &v["request"];
        match (req["subtype"].as_str(), &self.turn) {
            (Some("can_use_tool"), Some(turn_id)) if req["tool_name"] == "ExitPlanMode" => {
                // As T3 does: keep the plan and stop the turn here; the user implements or
                // refines it in a later turn.
                if let Some(markdown) = proposed_plan(&req["input"]) {
                    out.push(self.item(
                        turn_id,
                        ItemId::new(),
                        ItemKind::ProposedPlan { markdown },
                        now,
                    ));
                }
                out.push(Action::Write(answer(
                    &native_id,
                    &RequestDecision::Deny {
                        message: Some(PLAN_CAPTURED.into()),
                    },
                    Value::Null,
                )));
            }
            (Some("can_use_tool"), Some(turn_id)) => {
                let input = req["input"].clone();
                self.approvals.insert(native_id.clone(), input.clone());
                let tool_name = req["tool_name"].as_str().unwrap_or_default().to_owned();
                // AskUserQuestion goes through the permission prompt too, but it wants answers,
                // not a yes/no: approving it without answers leaves the agent with nothing.
                let kind = match questions(&tool_name, &input) {
                    Some(questions) => RequestKind::Questions { questions },
                    None => RequestKind::ToolApproval { tool_name, input },
                };
                out.push(Action::Out(SessionOutput::Request(Request {
                    id: RequestId::new(),
                    thread_id: self.thread_id.clone(),
                    turn_id: turn_id.clone(),
                    native_id,
                    kind,
                    decision: None,
                    created_at: now,
                })));
            }
            (subtype, _) => {
                // Every request must get an answer, or Claude waits forever.
                out.push(Action::Write(json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "error",
                        "request_id": native_id,
                        "error": format!("Ochre does not handle {}", subtype.unwrap_or("this request")),
                    }
                })));
            }
        }
    }
}

fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// T3's answer to `ExitPlanMode`: the plan is kept and the agent waits for the user.
pub const PLAN_CAPTURED: &str = "The client captured your proposed plan. Stop here and wait for the user's feedback or implementation request in a later turn.";

/// `ExitPlanMode`'s plan, trimmed; `None` when it is empty.
fn proposed_plan(input: &Value) -> Option<String> {
    let plan = input.get("plan")?;
    let plan = plan.get("value").unwrap_or(plan).as_str()?.trim();
    (!plan.is_empty()).then(|| plan.to_owned())
}

/// `AskUserQuestion`'s questions, or `None` for any other tool.
fn questions(tool_name: &str, input: &Value) -> Option<Vec<Question>> {
    if tool_name != "AskUserQuestion" {
        return None;
    }
    let list = input["questions"].as_array()?;
    let questions: Vec<Question> = list
        .iter()
        .filter_map(|q| {
            let question = q["question"].as_str()?.to_owned();
            Some(Question {
                question,
                header: q["header"].as_str().unwrap_or_default().to_owned(),
                options: q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|o| {
                        Some(QuestionOption {
                            label: o["label"].as_str()?.to_owned(),
                            description: o["description"].as_str().unwrap_or_default().to_owned(),
                        })
                    })
                    .collect(),
                multi_select: q["multiSelect"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    (!questions.is_empty()).then_some(questions)
}

pub fn answer(native_id: &str, decision: &RequestDecision, input: Value) -> Value {
    let response = match decision {
        RequestDecision::Allow => json!({ "behavior": "allow", "updatedInput": input }),
        // As the Agent SDK does: the original questions plus `answers` (question -> answer).
        RequestDecision::Answer { answers } => json!({
            "behavior": "allow",
            "updatedInput": { "questions": input["questions"].clone(), "answers": answers },
        }),
        RequestDecision::Deny { message } => json!({
            "behavior": "deny",
            "message": message.clone().unwrap_or_else(|| "The user declined this tool call.".into()),
        }),
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": native_id, "response": response }
    })
}

/// T3's steer: `priority: "next"` lands at the next model call; "now" would cancel running
/// tools and report them as refused.
pub fn steer_message(
    text: &str,
    uuid: &str,
    attachments: &std::path::Path,
    skills: &[String],
) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": content(text, attachments, skills) },
        "parent_tool_use_id": null,
        "priority": "next",
        "uuid": uuid,
        "session_id": "",
    })
}

impl Translator {
    /// Records a steer written into the current turn; `false` when no turn is running.
    pub fn begin_steer(&mut self, turn_id: &TurnId, uuid: &str) -> bool {
        if self.turn.as_ref() != Some(turn_id) {
            return false;
        }
        self.steers.insert(uuid.to_owned());
        true
    }
}

/// A message's content blocks: its images as base64, then the text (T3's order), split
/// before the last `$skill` so Claude Code expands it.
fn content(text: &str, attachments: &std::path::Path, skills: &[String]) -> Value {
    let expanded = super::attachments::expand(text, attachments, true);
    let mut blocks: Vec<Value> = expanded
        .images
        .into_iter()
        .map(|(media_type, data)| {
            json!({ "type": "image", "source": { "type": "base64", "media_type": media_type, "data": data } })
        })
        .collect();
    for part in skill_blocks(&expanded.text, skills) {
        blocks.push(json!({ "type": "text", "text": part }));
    }
    Value::Array(blocks)
}

fn user_message(text: &str, attachments: &std::path::Path, skills: &[String]) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": content(text, attachments, skills) },
        "parent_tool_use_id": null,
        "session_id": "",
    })
}

pub fn spawn(
    config: SessionConfig,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> mpsc::UnboundedSender<SessionInput> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(config, rx, out));
    tx
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stderr_tail: std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
}

/// Claude's folder name for a project under `<config>/projects`: every character outside
/// `[A-Za-z0-9]` becomes `-` (`C:\src\app` -> `C--src-app`).
fn project_dir_name(cwd: &std::path::Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Claude keeps a conversation under the folder of the cwd it ran in and `--resume` looks only
/// there, so a thread that moved to another worktree would lose its conversation. Copies
/// `<id>.jsonl` from whichever project folder holds it into the new cwd's folder. Returns
/// whether it copied.
fn carry_transcript(
    config_dir: &std::path::Path,
    cwd: &std::path::Path,
    session_id: &str,
) -> std::io::Result<bool> {
    let file = format!("{session_id}.jsonl");
    let projects = config_dir.join("projects");
    let target = projects.join(project_dir_name(cwd));
    if target.join(&file).exists() {
        return Ok(false);
    }
    let Ok(entries) = std::fs::read_dir(&projects) else {
        return Ok(false);
    };
    for entry in entries.flatten() {
        let source = entry.path().join(&file);
        if source.is_file() {
            std::fs::create_dir_all(&target)?;
            std::fs::copy(&source, target.join(&file))?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where Claude Code keeps its state: `CLAUDE_CONFIG_DIR` (the instance's, then ours), else
/// `~/.claude`.
fn claude_config_dir(config: &SessionConfig) -> Option<std::path::PathBuf> {
    config
        .env
        .iter()
        .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
        .map(|(_, v)| std::path::PathBuf::from(v))
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(Into::into))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| std::path::PathBuf::from(h).join(".claude"))
        })
}

fn start(config: &SessionConfig) -> std::io::Result<Proc> {
    if let (Some(id), Some(dir)) = (&config.resume, claude_config_dir(config)) {
        match carry_transcript(&dir, &config.cwd, id) {
            Ok(true) => tracing::info!(session = %id, "carried the conversation to the new folder"),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "could not carry the conversation"),
        }
    }
    let mut cmd = Command::new(&config.binary);
    cmd.args(args(config))
        .args(tool_args(config))
        .envs(config.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(&config.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: no console flashes from a GUI parent.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn()?;
    if let Some(pid) = child.id() {
        crate::port_scanner::register_agent(&config.thread_id, pid);
    }
    let missing = || std::io::Error::other("child stdio missing");
    let stdin = child.stdin.take().ok_or_else(missing)?;
    let stdout = child.stdout.take().ok_or_else(missing)?;
    let stderr = child.stderr.take().ok_or_else(missing)?;
    let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(VecDeque::new()));
    let tail = stderr_tail.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(%line, "claude stderr");
            if let Ok(mut t) = tail.lock() {
                if t.len() == 20 {
                    t.pop_front();
                }
                t.push_back(line);
            }
        }
    });
    Ok(Proc {
        child,
        stdin,
        lines: BufReader::new(stdout).lines(),
        stderr_tail,
    })
}

/// Skills for `$skill` rewriting: the session's own once known, else the engine's catalog.
fn skills_now(tr: &Translator, config: &SessionConfig) -> Vec<String> {
    if tr.skills.is_empty() {
        config.skills.clone()
    } else {
        tr.skills.clone()
    }
}

async fn write(stdin: &mut ChildStdin, v: &Value) -> std::io::Result<()> {
    let mut line = v.to_string();
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await
}

async fn run(
    config: SessionConfig,
    mut rx: mpsc::UnboundedReceiver<SessionInput>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) {
    let thread_id = config.thread_id.clone();
    let send = |o: SessionOutput| {
        let _ = out.send((thread_id.clone(), o));
    };
    let mut queue: VecDeque<(TurnId, String)> = VecDeque::new();
    let mut tr = Translator::new(thread_id.clone());
    let mut proc: Option<Proc> = None;
    let fail_all =
        |queue: &mut VecDeque<(TurnId, String)>, tr: &mut Translator, message: String| {
            let current = tr.current_turn().cloned();
            for turn_id in current.into_iter().chain(queue.drain(..).map(|(t, _)| t)) {
                send(SessionOutput::TurnFinished {
                    turn_id,
                    status: TurnStatus::Failed {
                        message: message.clone(),
                    },
                });
            }
            tr.turn = None;
        };

    loop {
        // Start the next queued turn once the previous one finished.
        if tr.current_turn().is_none()
            && let Some((turn_id, text)) = queue.pop_front()
        {
            if proc.is_none() {
                match start(&config) {
                    Ok(p) => proc = Some(p),
                    Err(e) => {
                        let message = format!(
                            "Could not start Claude Code ({}): {e}",
                            config.binary.display()
                        );
                        send(SessionOutput::TurnFinished {
                            turn_id,
                            status: TurnStatus::Failed {
                                message: message.clone(),
                            },
                        });
                        fail_all(&mut queue, &mut tr, message);
                        continue;
                    }
                }
            }
            if proc.is_some()
                && let Some(checkpoint) = config
                    .checkpoint(&thread_id, &turn_id, CheckpointPhase::Before)
                    .await
            {
                send(SessionOutput::Checkpoint {
                    turn_id: turn_id.clone(),
                    phase: CheckpointPhase::Before,
                    checkpoint,
                });
            }
            if let Some(p) = proc.as_mut() {
                tr.begin_turn(turn_id.clone());
                if let Err(e) = write(
                    &mut p.stdin,
                    &user_message(&text, &config.attachments, &skills_now(&tr, &config)),
                )
                .await
                {
                    fail_all(
                        &mut queue,
                        &mut tr,
                        format!("Claude Code closed its input: {e}"),
                    );
                    proc = None;
                    continue;
                }
                send(SessionOutput::TurnStarted(turn_id));
            }
        }

        let line = async {
            match proc.as_mut() {
                Some(p) => p.lines.next_line().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            input = rx.recv() => match input {
                None | Some(SessionInput::Stop) => break,
                Some(SessionInput::Turn { turn_id, text }) => queue.push_back((turn_id, text)),
                Some(SessionInput::Interrupt { turn_id }) => {
                    queue.retain(|(t, _)| t != &turn_id);
                    if tr.current_turn() == Some(&turn_id)
                        && let Some(p) = proc.as_mut()
                    {
                        let req = json!({
                            "type": "control_request",
                            "request_id": uuid::Uuid::now_v7().to_string(),
                            "request": { "subtype": "interrupt" },
                        });
                        if write(&mut p.stdin, &req).await.is_err() {
                            proc = None;
                        }
                    }
                }
                Some(SessionInput::Steer { turn_id, text }) => {
                    let uuid = uuid::Uuid::new_v4().to_string();
                    if tr.begin_steer(&turn_id, &uuid)
                        && let Some(p) = proc.as_mut()
                        && write(&mut p.stdin, &steer_message(&text, &uuid, &config.attachments, &skills_now(&tr, &config))).await.is_err()
                    {
                        proc = None;
                    }
                }
                Some(SessionInput::Answer { native_id, decision }) => {
                    let input = tr.take_approval_input(&native_id);
                    if let Some(p) = proc.as_mut()
                        && write(&mut p.stdin, &answer(&native_id, &decision, input)).await.is_err()
                    {
                        proc = None;
                    }
                }
            },
            line = line => match line {
                Ok(Some(line)) => {
                    for action in tr.on_line(&line, now_ms()) {
                        match action {
                            Action::Out(SessionOutput::TurnFinished { turn_id, status }) => {
                                send(SessionOutput::TurnFinished { turn_id: turn_id.clone(), status });
                                if let Some(checkpoint) =
                                    config.checkpoint(&thread_id, &turn_id, CheckpointPhase::After).await
                                {
                                    send(SessionOutput::Checkpoint { turn_id, phase: CheckpointPhase::After, checkpoint });
                                }
                            }
                            Action::Out(o) => send(o),
                            Action::Write(v) => {
                                if let Some(p) = proc.as_mut() {
                                    let _ = write(&mut p.stdin, &v).await;
                                }
                            }
                        }
                    }
                }
                Ok(None) | Err(_) => {
                    let mut p = proc.take();
                    let code = match p.as_mut() {
                        Some(p) => p.child.wait().await.ok().and_then(|s| s.code()),
                        None => None,
                    };
                    let tail = p
                        .and_then(|p| p.stderr_tail.lock().ok().map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n")))
                        .unwrap_or_default();
                    let mut message = format!("Claude Code exited (code {}).", code.map_or("unknown".into(), |c| c.to_string()));
                    if !tail.is_empty() {
                        message.push('\n');
                        message.push_str(&tail);
                    }
                    if tr.current_turn().is_some() {
                        let current = tr.current_turn().cloned();
                        if let Some(turn_id) = current {
                            send(SessionOutput::TurnFinished { turn_id, status: TurnStatus::Failed { message } });
                        }
                        tr.turn = None;
                    }
                }
            }
        }
    }
    let message = "The session stopped.".to_owned();
    fail_all(&mut queue, &mut tr, message);
}

#[cfg(test)]
mod transcript_tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn a_moved_thread_finds_its_conversation_in_the_new_folder() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("projects").join("C--src-app");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("s1.jsonl"), "{}").unwrap();
        let cwd = std::path::Path::new(r"C:\wt\app.fix");
        assert_eq!(project_dir_name(cwd), "C--wt-app-fix");
        assert!(carry_transcript(dir.path(), cwd, "s1").unwrap());
        let moved = dir
            .path()
            .join("projects")
            .join("C--wt-app-fix")
            .join("s1.jsonl");
        assert_eq!(std::fs::read_to_string(moved).unwrap(), "{}");
        assert!(
            !carry_transcript(dir.path(), cwd, "s1").unwrap(),
            "already there"
        );
        assert!(!carry_transcript(dir.path(), cwd, "missing").unwrap());
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    const FIXTURE: &str = include_str!("../../fixtures/claude-approval-turn.jsonl");

    #[test]
    fn translates_recorded_turn() {
        let thread = ThreadId::new();
        let mut tr = Translator::new(thread);
        let turn = TurnId::new();
        tr.begin_turn(turn.clone());
        let actions: Vec<_> = FIXTURE.lines().flat_map(|l| tr.on_line(l, 1)).collect();
        let outs: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Out(o) => Some(o),
                _ => None,
            })
            .collect();
        assert!(matches!(outs[0], SessionOutput::SessionId(_)));
        let requests = outs
            .iter()
            .filter(|o| matches!(o, SessionOutput::Request(_)))
            .count();
        assert_eq!(requests, 1);
        let tool_items = outs
            .iter()
            .filter(|o| {
                matches!(
                    o,
                    SessionOutput::Item(Item {
                        kind: ItemKind::ToolCall {
                            output: Some(_),
                            is_error: true,
                            ..
                        },
                        ..
                    })
                )
            })
            .count();
        assert_eq!(tool_items, 3, "each tool_use gets its result");
        let deltas: String = outs
            .iter()
            .filter_map(|o| match o {
                SessionOutput::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let final_text = outs
            .iter()
            .find_map(|o| match o {
                SessionOutput::Item(Item {
                    kind: ItemKind::AssistantText { text },
                    ..
                }) => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(deltas, final_text, "streamed text equals the recorded item");
        assert!(matches!(
            outs.last().unwrap(),
            SessionOutput::TurnFinished {
                status: TurnStatus::Completed,
                ..
            }
        ));
        assert!(tr.current_turn().is_none());
    }

    #[test]
    fn answers_unknown_control_requests() {
        let mut tr = Translator::new(ThreadId::new());
        let acts = tr.on_line(
            r#"{"type":"control_request","request_id":"x","request":{"subtype":"hook_callback"}}"#,
            1,
        );
        assert!(matches!(&acts[..], [Action::Write(v)] if v["response"]["subtype"] == "error"));
    }

    #[test]
    fn ask_user_question_becomes_questions_and_answers_go_back_in_updated_input() {
        let mut tr = Translator::new(ThreadId::new());
        tr.begin_turn(TurnId::new());
        let line = r#"{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which color?","header":"Color","options":[{"label":"Red","description":"warm"},{"label":"Blue"}],"multiSelect":false}]}}}"#;
        let acts = tr.on_line(line, 1);
        let Some(Action::Out(SessionOutput::Request(r))) = acts.first() else {
            panic!("expected a request, got {acts:?}");
        };
        let RequestKind::Questions { questions } = &r.kind else {
            panic!("expected questions, got {:?}", r.kind);
        };
        assert_eq!(questions[0].options.len(), 2);
        assert_eq!(questions[0].header, "Color");
        let input = tr.take_approval_input("q1");
        let answers = [("Which color?".to_owned(), "Blue".to_owned())]
            .into_iter()
            .collect();
        let v = answer("q1", &RequestDecision::Answer { answers }, input);
        let updated = &v["response"]["response"]["updatedInput"];
        assert_eq!(v["response"]["response"]["behavior"], "allow");
        assert_eq!(updated["answers"]["Which color?"], "Blue");
        assert_eq!(updated["questions"][0]["question"], "Which color?");
    }

    #[test]
    fn exit_plan_mode_becomes_a_plan_and_is_denied() {
        let mut tr = Translator::new(ThreadId::new());
        tr.begin_turn(TurnId::new());
        let line = r##"{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"  # Ship it\n\n1. Do the thing  "}}}"##;
        let outs = tr.on_line(line, 0);
        let plan = outs.iter().find_map(|a| match a {
            Action::Out(SessionOutput::Item(Item {
                kind: ItemKind::ProposedPlan { markdown },
                ..
            })) => Some(markdown.clone()),
            _ => None,
        });
        assert_eq!(plan.as_deref(), Some("# Ship it\n\n1. Do the thing"));
        let denied = outs.iter().find_map(|a| match a {
            Action::Write(v) => Some(v.clone()),
            _ => None,
        });
        let denied = denied.expect("a control response");
        assert_eq!(denied["response"]["response"]["behavior"], "deny");
        assert_eq!(denied["response"]["response"]["message"], PLAN_CAPTURED);
        assert!(
            !outs
                .iter()
                .any(|a| matches!(a, Action::Out(SessionOutput::Request(_))))
        );
    }

    #[test]
    fn a_result_waits_for_a_steer_to_land() {
        let mut tr = Translator::new(ThreadId::new());
        let turn = TurnId::new();
        tr.begin_turn(turn.clone());
        assert!(tr.begin_steer(&turn, "s1"));
        let result = r#"{"type":"result","subtype":"success","is_error":false,"result":"done"}"#;
        let finished = |acts: &[Action]| {
            acts.iter()
                .any(|a| matches!(a, Action::Out(SessionOutput::TurnFinished { .. })))
        };
        assert!(
            !finished(&tr.on_line(result, 1)),
            "the steer has not landed"
        );
        tr.on_line(
            r#"{"type":"user","uuid":"s1","parent_tool_use_id":null,"message":{"role":"user","content":[{"type":"text","text":"also"}]}}"#,
            2,
        );
        assert!(
            finished(&tr.on_line(result, 3)),
            "the steer's turn ends the turn"
        );
        assert!(!tr.begin_steer(&turn, "s2"), "no turn is running");
    }

    #[test]
    fn usage_fills_the_context_and_limits_stop_the_turn() {
        let mut tr = Translator::new(ThreadId::new());
        tr.begin_turn(TurnId::new());
        let start = r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":40000,"cache_creation_input_tokens":5000,"output_tokens":1}}}}"#;
        let used = |acts: Vec<Action>| {
            acts.into_iter().find_map(|a| match a {
                Action::Out(SessionOutput::ContextUsage { used, window }) => Some((used, window)),
                _ => None,
            })
        };
        assert_eq!(used(tr.on_line(start, 1)), Some((45011, None)));
        let delta = r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_delta","usage":{"output_tokens":300}}}"#;
        assert_eq!(used(tr.on_line(delta, 2)), Some((45310, None)));
        tr.on_line(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":1800000000}}"#,
            3,
        );
        let acts = tr.on_line(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"modelUsage":{"claude-opus":{"contextWindow":200000}}}"#,
            4,
        );
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::ContextUsage {
                used: 45310,
                window: Some(200000)
            })
        )));
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::UsageLimit { reset_at: Some(1_800_000_000_000), label }) if label == "5-hour"
        )));
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::TurnFinished { status: TurnStatus::Failed { message }, .. })
                if message == USAGE_LIMIT_MESSAGE
        )));
    }

    #[test]
    fn skills_dispatch_like_t3() {
        let skills = vec!["review".to_owned(), "docs:pdf".to_owned()];
        assert_eq!(skill_blocks("$review this", &skills), ["/review this"]);
        assert_eq!(
            skill_blocks("use $docs:pdf then $review it", &skills),
            ["use /docs:pdf then", "/review it"]
        );
        assert_eq!(
            skill_blocks("costs $5 and $HOME", &skills),
            ["costs $5 and $HOME"]
        );
    }

    #[test]
    fn cache_life_and_failed_compactions_follow_t3() {
        let mut tr = Translator::new(ThreadId::new());
        tr.begin_turn(TurnId::new());
        let start = r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_creation":{"ephemeral_1h_input_tokens":500,"ephemeral_5m_input_tokens":0}}}}}"#;
        assert!(
            tr.on_line(start, 1)
                .iter()
                .any(|a| matches!(a, Action::Out(SessionOutput::CacheTtl(3_600_000))))
        );
        tr.on_line(
            r#"{"type":"system","subtype":"status","status":"compacting"}"#,
            2,
        );
        let acts = tr.on_line(
            r#"{"type":"system","subtype":"status","status":null,"compact_result":"failed","compact_error":"Not enough messages"}"#,
            3,
        );
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::Item(Item {
                kind: ItemKind::Compaction { running: false, failed: Some(why), .. },
                ..
            })) if why == "Not enough messages"
        )));
    }

    #[test]
    fn compaction_reports_before_and_after() {
        let mut tr = Translator::new(ThreadId::new());
        tr.begin_turn(TurnId::new());
        let acts = tr.on_line(
            r#"{"type":"system","subtype":"status","status":"compacting"}"#,
            1,
        );
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::Item(Item {
                kind: ItemKind::Compaction { running: true, .. },
                ..
            }))
        )));
        let acts = tr.on_line(
            r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"manual","pre_tokens":968000,"post_tokens":21900}}"#,
            2,
        );
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::Item(Item {
                kind: ItemKind::Compaction {
                    before: Some(968000),
                    after: Some(21900),
                    running: false,
                    ..
                },
                ..
            }))
        )));
        assert!(acts.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::ContextUsage { used: 21900, .. })
        )));
    }

    #[test]
    fn allow_echoes_input() {
        let v = answer("r1", &RequestDecision::Allow, json!({"a": 1}));
        assert_eq!(v["response"]["response"]["updatedInput"]["a"], 1);
        let v = answer("r1", &RequestDecision::Deny { message: None }, json!({}));
        assert_eq!(v["response"]["response"]["behavior"], "deny");
    }

    #[test]
    fn tools_reach_claude_as_mcp_config_and_skill_settings() {
        use crate::tools::{AgentTools, McpTransport};
        let c = SessionConfig {
            thread_id: ThreadId::new(),
            cwd: ".".into(),
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            resume: None,
            resume_at: None,
            fork: false,
            env: vec![],
            extra_args: vec![
                "--settings".into(),
                r#"{"theme":"dark"}"#.into(),
                "--verbose".into(),
            ],
            binary: "claude".into(),
            attachments: std::env::temp_dir(),
            skills: Vec::new(),
            tools: AgentTools {
                servers: vec![(
                    "docs".into(),
                    McpTransport::Http {
                        url: "https://example.com/mcp".into(),
                        headers: vec![],
                    },
                )],
                disabled_skills: vec!["deploy".into()],
                ochre: None,
            },
            checkpoints: true,
        };
        let a = tool_args(&c);
        assert_eq!(a[0], "--verbose");
        let settings: Value = serde_json::from_str(&a[2]).unwrap();
        assert_eq!(settings["theme"], "dark");
        assert_eq!(settings["skillOverrides"]["deploy"], "off");
        assert_eq!(a[3], "--mcp-config");
        let mcp: Value = serde_json::from_str(&a[4]).unwrap();
        assert_eq!(mcp["mcpServers"]["docs"]["type"], "http");
    }

    #[test]
    fn args_map_modes() {
        let mut c = SessionConfig {
            thread_id: ThreadId::new(),
            cwd: ".".into(),
            model: Some("haiku".into()),
            model_options: Default::default(),
            permission_mode: PermissionMode::FullAccess,
            resume: Some("s1".into()),
            resume_at: None,
            fork: false,
            env: vec![],
            extra_args: vec![],
            binary: "claude".into(),
            attachments: std::env::temp_dir(),
            skills: Vec::new(),
            tools: Default::default(),
            checkpoints: true,
        };
        let a = args(&c).join(" ");
        assert!(
            a.contains("--permission-mode bypassPermissions --allow-dangerously-skip-permissions")
        );
        assert!(a.ends_with("--model haiku --resume s1"));
        c.permission_mode = PermissionMode::Supervised;
        assert!(args(&c).join(" ").contains("--permission-mode default"));
    }
}
