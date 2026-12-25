//! A scripted stand-in for `claude -p --input-format stream-json --output-format stream-json`,
//! for engine tests and UI work without spending model usage (T3's "Replay (dev)" provider).
//! It speaks the same stdio protocol the Claude adapter reads; each prompt picks a behavior:
//!
//! - `write:<file>`: asks to use Write (can_use_tool); on allow writes `<file>` in the cwd.
//!   `write:<file>=<text>` writes `<text>` instead (a backslash and n is a new line).
//! - `ask`: asks an AskUserQuestion with options Red / Blue, then replies with the answer;
//!   `ask2` adds a second, multi-select question.
//! - `OCHRE_FAKE_CLAUDE_GUIDE=<file>`: the JSON a review guide run returns (one bare stop by default);
//!   `OCHRE_FAKE_CLAUDE_ONESHOT_LOG=<file>` records the flags, folder and prompt of the last guide run.
//! - `stream:<chunks>[:<ms>]`: streams a reply of that many text deltas (a word each, `ms` apart,
//!   2 by default) and ends the turn, for watching a long reply arrive.
//! - `bulk:<n>`: shows `n` tool calls with 200 bytes of output each in one turn, a long thread in one send.
//! - `quiet`: ends the turn with no reply at all; `quiet-task` leaves a background task running.
//! - `fail`: ends the turn with an error result.
//! - `OCHRE_FAKE_CLAUDE_FAIL_FORK=1`: `--fork-session` exits at once, the way a missing session does.
//! - `OCHRE_FAKE_CLAUDE_GOALS=<dir>`: keeps each conversation's goal there, so `--resume` and
//!   `--fork-session` go on with it, as Claude Code does. A kept goal is never met: its Stop hook sends every
//!   later echo turn on ("going on with: <goal>"). `OCHRE_FAKE_CLAUDE_NO_GOALS=1`: `/goal` is an unknown command;
//!   `OCHRE_FAKE_CLAUDE_GOAL_DELAY=<ms>`: `/goal clear` takes that long.
//! - `die`: the process exits in the middle of the turn, as a crash does.
//! - `die-steered`: the process exits when a steer arrives, without having read it out.
//! - `hang`: waits until it receives an interrupt.
//! - `deaf`: ignores every message, interrupts included, until its process is ended.
//! - `later:<ms>[:<ms>|:hang]`: ends the turn, and `ms` later goes on by itself, as after a background
//!   command that finished, for the second `ms` or until an interrupt. `later-ask`: a background agent asks for a
//!   permission after the turn, and the main agent then tells the answer.
//! - `peer-hold`: a message of another Claude session is held during the turn, and after the turn one
//!   waits for room in the queue and one expires (`peer_message_hold`, as T3's tests have it).
//! - `slow-command[:<n>]`: runs a foreground command until it is moved to the background (the control
//!   request `background_tasks`, refused `n` times first, as while Claude Code has not registered
//!   the command), and only then reads the steer that waits. `slow-agent`: the same with a subagent.
//!   `slow-batch`: the command is followed by a call that needs its result. Each request goes to
//!   `OCHRE_FAKE_CLAUDE_CONTROL_LOG`.
//! - `task:start` and `task:finish`: a background task starts, or finishes, during the turn.
//! - `fallback[:local|:other]` and `restricted`: Claude Code switches models, for a safeguard or by the
//!   organization's rules.
//! - `OCHRE_FAKE_CLAUDE_ARGS_LOG=<file>`: appends each conversation's arguments as a JSON line.
//! - `OCHRE_FAKE_CLAUDE_ENV_LOG=<file>`: appends the variables of `LOGGED_ENV` each conversation got, as
//!   a JSON line.
//! - `OCHRE_FAKE_CLAUDE_CONTROL_LOG=<file>`: appends each `set_model`, `set_permission_mode` and
//!   `apply_flag_settings` request, with the process id and whether a turn ran. A session started without
//!   `--allow-dangerously-skip-permissions` refuses `bypassPermissions`, as Claude Code does.
//! - `OCHRE_FAKE_CLAUDE_REFUSE=<subtype>`: refuses that request; `OCHRE_FAKE_CLAUDE_CONTROL_DELAY=<ms>`
//!   answers those three late.
//! - `OCHRE_FAKE_CLAUDE_ONESHOTS=<file>`: appends the arguments and folder of every one-shot.
//! - `OCHRE_FAKE_CLAUDE_LINGER=<ms>`: goes on that long after its input ended, as one that saves its
//!   conversation does. `OCHRE_FAKE_CLAUDE_WRITERS=<file>`: appends the id of a conversation each time
//!   a process starts on it while another still runs on it (Windows only).
//! - `OCHRE_FAKE_CLAUDE_LOST=result|stderr`: `--resume` finds no conversation, and says so there.
//! - `OCHRE_FAKE_CLAUDE_LIMIT_UNTIL=<epoch s>`: every turn is refused by a usage limit with that reset.
//! - `mcp-script:<file>`: runs the tool calls of a JSON list (`{name, arguments}` or
//!   `{sleep_ms}`; an argument `"@tab"` is the last tabId an answer carried, `"@auth"` the last `authChallengeId`) on the `ochre` MCP server and writes every answer to `<file>.out.json`. An
//!   argument written `aria-ref=@text` becomes the ref of the line of the last
//!   `preview_snapshot` tree that contains `text`. An `html_render` call is also shown on the thread as a tool call.
//! - `replay-tools:<file>`: shows the calls of a JSON list (`{name, input, output, is_error}`) on the
//!   thread as tool calls, without running anything, for checking how the timeline words them.
//!   `output` may be a list of content blocks (a picture), and is left out for a call that goes
//!   on. `{say}` in the list is a reply of that text and `{sleep_ms}` waits.
//!   `repeat` gives the output that many times; an entry `{thinking}` or `{text}` is a thought or
//!   a reply between them.
//!   `{sleep_ms}` waits, `{task, name, input}` starts a background task with that id, `{end_task}` ends one, and
//!   `{mcp, arguments}` really calls that tool of the `ochre` MCP server.
//! - `mcp-app:<server>/<tool>`: calls that tool of the scenario in `OCHRE_FAKE_CLAUDE_MCP_APPS`
//!   (a JSON file, below), then answers the host's control requests for a moment so it can read the
//!   tool's app, and ends the turn.
//! - `OCHRE_FAKE_CLAUDE_MCP_APPS=<file>`: the session says it can run MCP apps (`capabilities`
//!   of its `init`, or the scenario's own list) and answers `mcp_status`, `mcp_read_resource`,
//!   `mcp_call` and `list_permission_rules` from the file:
//!   `{"servers": [{"name", "tools": [{"name", "input", "output", "result", "annotations", "_meta"}],
//!   "resources": {"ui://...": {contents entry}}, "calls": {"tool": result}}], "rules": [..]}`.
//!   Every `mcp_call` and `mcp_read_resource` it gets is appended to `<file>.calls.jsonl`.
//! - `--prompt-suggestions=true`: after every result, sends a `prompt_suggestion` message
//!   ("Now add tests for it").
//! - `update`: sets the version `--version` reports, in the file `OCHRE_FAKE_CLAUDE_VERSION_FILE`
//!   (to `OCHRE_FAKE_CLAUDE_UPDATE_TO`, 99.0.0 by default).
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

/// Stdin read on a thread of its own, so the fake can wait for a line with a time limit.
struct Input {
    lines: std::sync::mpsc::Receiver<String>,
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
        Self { lines }
    }

    fn next(&mut self) -> Option<std::io::Result<String>> {
        self.lines.recv().ok().map(Ok)
    }

    fn next_within(&mut self, ms: u64) -> Option<String> {
        self.lines
            .recv_timeout(std::time::Duration::from_millis(ms))
            .ok()
    }
}

/// The MCP apps scenario file, when the environment names one.
fn scenario() -> Option<(String, Value)> {
    let file = std::env::var("OCHRE_FAKE_CLAUDE_MCP_APPS").ok()?;
    let value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())?;
    Some((file, value))
}

fn note_call(file: &str, request: &Value) {
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{file}.calls.jsonl"))
    {
        let _ = writeln!(log, "{request}");
    }
}

/// What the environment log holds. Named one by one: others can be secrets.
const LOGGED_ENV: [&str; 4] = [
    "CLAUDE_CODE_ARTIFACT",
    "MCP_CONNECTION_NONBLOCKING",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "CLAUDE_CODE_PROMPT_CACHE_TTL",
];

/// Whether a turn runs, for the control log.
static IN_TURN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Appends a JSON line to the file `variable` names, in one write: fakes can share the file.
fn log_line(variable: &str, line: &Value) {
    if let Some(file) = std::env::var_os(variable)
        && let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
    {
        let _ = log.write_all(format!("{line}\n").as_bytes());
    }
}

/// Holds a file of the conversation for as long as this process lives, and logs when another
/// process has it.
fn write_alone(session: &str) -> Option<std::fs::File> {
    let log = std::path::PathBuf::from(std::env::var_os("OCHRE_FAKE_CLAUDE_WRITERS")?);
    let mut open = std::fs::OpenOptions::new();
    open.create(true).append(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut open, 0);
    let held = open.open(log.with_file_name(format!("{session}.held")));
    if held.is_err() {
        log_line("OCHRE_FAKE_CLAUDE_WRITERS", &json!(session));
    }
    held.ok()
}

/// The requests that change a running session. The shapes are the Claude Agent SDK's.
fn settings_answer(subtype: &str, request: &Value) -> Result<Value, String> {
    let in_turn = IN_TURN.load(std::sync::atomic::Ordering::Relaxed);
    log_line(
        "OCHRE_FAKE_CLAUDE_CONTROL_LOG",
        &json!({ "pid": std::process::id(), "in_turn": in_turn, "request": request }),
    );
    if let Ok(ms) = std::env::var("OCHRE_FAKE_CLAUDE_CONTROL_DELAY") {
        std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap_or(0)));
    }
    if std::env::var("OCHRE_FAKE_CLAUDE_REFUSE").is_ok_and(|s| s == subtype) {
        return Err(format!("{subtype} was refused"));
    }
    if request["mode"] == "bypassPermissions"
        && !std::env::args().any(|a| a == "--allow-dangerously-skip-permissions")
    {
        return Err("Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions".into());
    }
    if subtype == "set_model" {
        emit(&json!({
            "type": "user", "isReplay": true, "parent_tool_use_id": null, "uuid": uuid(),
            "message": { "role": "user",
                "content": format!("<local-command-stdout>Set model to {}</local-command-stdout>", request["model"]) },
        }));
    }
    Ok(json!({}))
}

/// The body or error of an answer to one of the host's control requests.
fn control_answer(request: &Value) -> Result<Value, String> {
    if let Some(subtype @ ("set_model" | "set_permission_mode" | "apply_flag_settings")) =
        request["subtype"].as_str()
    {
        return settings_answer(subtype, request);
    }
    let Some((file, scenario)) = scenario() else {
        return Ok(json!({}));
    };
    let servers = scenario["servers"].as_array().cloned().unwrap_or_default();
    match request["subtype"].as_str() {
        Some("mcp_status") => Ok(json!({
            "mcpServers": servers.iter().map(|s| json!({
                "name": s["name"],
                "status": s["status"].as_str().unwrap_or("connected"),
                "tools": s["tools"].as_array().cloned().unwrap_or_default().iter().map(|t| json!({
                    "name": t["name"],
                    "description": t["description"],
                    "annotations": t["annotations"],
                    "_meta": t["_meta"],
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })),
        Some("list_permission_rules") => {
            Ok(json!({ "state": { "rules": scenario["rules"].clone() } }))
        }
        Some("mcp_read_resource") => {
            note_call(&file, request);
            let server = servers.iter().find(|s| s["name"] == request["serverName"]);
            server
                .and_then(|s| s["resources"].get(request["uri"].as_str().unwrap_or_default()))
                .map(|content| json!({ "contents": [content] }))
                .ok_or_else(|| "resource not found".to_owned())
        }
        Some("mcp_call") => {
            note_call(&file, request);
            let tool = request["tool"].as_str().unwrap_or_default();
            servers
                .iter()
                .find_map(|s| {
                    let name = s["name"].as_str().unwrap_or_default();
                    let short = tool.strip_prefix(&format!("mcp__{name}__"))?;
                    s["calls"].get(short).cloned()
                })
                .ok_or_else(|| format!("no such tool {tool}"))
        }
        _ => Ok(json!({})),
    }
}

fn control_response(id: &Value, request: &Value) -> Value {
    match control_answer(request) {
        Ok(body) => json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": id, "response": body },
        }),
        Err(error) => json!({
            "type": "control_response",
            "response": { "subtype": "error", "request_id": id, "error": error },
        }),
    }
}

/// Where the conversation's goal is kept between processes, when asked to.
fn goal_file(session: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("OCHRE_FAKE_CLAUDE_GOALS").map(|dir| std::path::Path::new(&dir).join(session))
}

struct Fake {
    session: String,
    lines: Input,
    /// The goal `/goal` set and how many times its Stop hook has found it unmet.
    goal: Option<(String, u32)>,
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
        emit(&json!({
            "type": "stream_event", "parent_tool_use_id": null, "event": { "type": "message_stop" },
        }));
    }

    /// A reply the CLI makes up itself, as `/goal` does (`model` is `<synthetic>`).
    fn synthetic(&self, text: &str) {
        emit(&json!({
            "type": "assistant",
            "uuid": uuid(),
            "parent_tool_use_id": null,
            "session_id": self.session,
            "message": { "role": "assistant", "model": "<synthetic>",
                "content": [{ "type": "text", "text": text }] },
        }));
    }

    /// `/goal`: `/goal <objective>` sets it (an objective naming `unmet` fails its Stop hook
    /// once, as a real check can), `/goal` shows it, `/goal clear` clears it.
    fn goal_turn(&mut self, argument: &str) {
        if std::env::var_os("OCHRE_FAKE_CLAUDE_NO_GOALS").is_some() {
            return self.local_command("Unknown command: /goal");
        }
        match argument {
            "" | "edit" => {
                let shown = match &self.goal {
                    Some((objective, 0)) => {
                        format!("Goal active: {objective} (not yet evaluated)")
                    }
                    Some((objective, n)) => format!("Goal active: {objective} ({n} turns)"),
                    None => "No goal set".to_owned(),
                };
                return self.local_command(&shown);
            }
            "clear" => {
                if let Some(ms) = std::env::var("OCHRE_FAKE_CLAUDE_GOAL_DELAY")
                    .ok()
                    .and_then(|ms| ms.parse().ok())
                {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
                let said = match self.goal.take() {
                    Some((objective, _)) => format!("Goal cleared: {objective}"),
                    None => "No goal set".to_owned(),
                };
                self.keep_goal();
                return self.local_command(&said);
            }
            objective => {
                self.synthetic(&format!("Goal set: {objective}"));
                self.goal = Some((objective.to_owned(), 0));
                self.keep_goal();
                self.text("working on the goal");
                if objective.contains("unmet") {
                    emit(&json!({
                        "type": "user",
                        "isSynthetic": true,
                        "parent_tool_use_id": null,
                        "message": { "role": "user", "content": [{ "type": "text",
                            "text": format!("Stop hook feedback:\n[{objective}]: tests still fail") }] },
                    }));
                    if let Some((_, checks)) = self.goal.as_mut() {
                        *checks += 1;
                    }
                    self.text("trying again");
                }
            }
        }
        self.result(None);
    }

    /// A command the CLI answers itself: no call of the model, `num_turns` 0.
    fn local_command(&self, said: &str) {
        self.synthetic(said);
        emit(&json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "num_turns": 0,
            "duration_api_ms": 0,
            "result": said,
            "local_command": "goal",
            "session_id": self.session,
            "modelUsage": { "claude-fake": { "contextWindow": 200000 } },
        }));
    }

    fn keep_goal(&self) {
        if let Some(file) = goal_file(&self.session) {
            let goal = self.goal.as_ref().map_or("", |(objective, _)| objective);
            let _ = std::fs::write(file, goal);
        }
    }

    /// The Stop hook of a kept goal, which finds it unmet.
    fn stop_hook(&self) {
        if let Some((objective, _)) = &self.goal
            && goal_file(&self.session).is_some()
        {
            emit(&json!({
                "type": "user",
                "isSynthetic": true,
                "goal_not_met": true,
                "parent_tool_use_id": null,
                "message": { "role": "user", "content": [{ "type": "text",
                    "text": format!("Stop hook feedback:\n[{objective}]: not yet") }] },
            }));
            self.text(&format!("going on with: {objective}"));
        }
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
        if std::env::args().any(|a| a == "--prompt-suggestions=true") && error.is_none() {
            emit(&json!({
                "type": "prompt_suggestion",
                "suggestion": "Now add tests for it",
                "uuid": uuid(),
                "session_id": self.session,
            }));
        }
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
        self.tool_round_with(name, input, output, is_error, Value::Null);
    }

    /// A finished thought.
    fn thinking(&self, thought: &str) {
        self.assistant(json!({ "type": "thinking", "thinking": thought, "signature": "fake" }));
    }

    /// A tool call and its result; `raw` is the tool's own result beside the text, as Claude
    /// Code reports an MCP tool's.
    fn tool_round_with(&self, name: &str, input: Value, output: &str, is_error: bool, raw: Value) {
        let call = uuid();
        self.assistant(json!({ "type": "tool_use", "id": call, "name": name, "input": input }));
        emit(&json!({
            "type": "user",
            "parent_tool_use_id": null,
            "tool_use_result": raw,
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": call, "content": output, "is_error": is_error }
            ] },
        }));
    }

    /// One call of a `replay-tools` list.
    fn replay(&self, call: &Value) {
        let id = uuid();
        self.assistant(json!({
            "type": "tool_use", "id": id, "name": call["name"].as_str().unwrap_or("tool"),
            "input": call["input"],
        }));
        if call["output"].is_null() {
            return;
        }
        emit(&json!({
            "type": "user",
            "parent_tool_use_id": null,
            "message": { "role": "user", "content": [{
                "type": "tool_result", "tool_use_id": id, "content": call["output"],
                "is_error": call["is_error"] == true,
            }] },
        }));
    }

    /// A command, Monitor or subagent that goes on in the background as the task `id`.
    fn background_call(&self, id: &str, call: &Value) {
        let (use_id, name) = (uuid(), call["name"].as_str().unwrap_or("Bash"));
        self.assistant(
            json!({ "type": "tool_use", "id": use_id, "name": name, "input": call["input"] }),
        );
        let agent = name == "Agent";
        emit(&json!({
            "type": "system", "subtype": "task_started", "task_id": id, "tool_use_id": use_id,
            "task_type": if agent { "local_agent" } else { "local_bash" }, "is_backgrounded": true,
            "description": call["input"]["description"].as_str()
                .or(call["input"]["command"].as_str()),
        }));
        let (text, raw) = if agent {
            (
                "Async agent launched successfully.".to_owned(),
                json!({ "status": "async_launched", "isAsync": true }),
            )
        } else {
            (
                format!("Command running in background with ID: {id}."),
                Value::Null,
            )
        };
        emit(
            &json!({ "type": "user", "parent_tool_use_id": null, "tool_use_result": raw,
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": use_id, "content": text }
            ] } }),
        );
    }

    /// Answers the host's control requests until none comes for `quiet_ms`.
    fn serve_controls(&mut self, quiet_ms: u64) {
        while let Some(line) = self.lines.next_within(quiet_ms) {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["type"] == "control_request" {
                emit(&control_response(&v["request_id"], &v["request"]));
            }
        }
    }

    /// A call that blocks until the host moves it to the background. The answers' shape is the
    /// Agent SDK's; the order of the messages after a move is inferred from its documentation.
    fn blocking_call(&mut self, name: &str, input: Value, then: Option<Value>, mut refusals: u32) {
        let (message, call) = (uuid(), uuid());
        let stream = |event: Value| {
            emit(&json!({ "type": "stream_event", "parent_tool_use_id": null, "event": event }));
        };
        let assistant = |content: Value| {
            emit(&json!({
                "type": "assistant", "uuid": uuid(), "parent_tool_use_id": null,
                "message": { "id": message, "role": "assistant", "content": [content] },
            }));
        };
        stream(json!({ "type": "message_start", "message": { "id": message } }));
        assistant(json!({ "type": "tool_use", "id": call, "name": name, "input": input }));
        if let Some(next) = then {
            assistant(next);
        }
        stream(json!({ "type": "message_stop" }));
        let agent = name == "Agent";
        emit(&json!({
            "type": "system", "subtype": "task_started", "task_id": "moved1", "tool_use_id": call,
            "task_type": if agent { "local_agent" } else { "local_bash" }, "is_backgrounded": false,
            "description": "the slow one",
        }));
        let mut steers = Vec::new();
        while let Some(Ok(line)) = self.lines.next() {
            let v: Value = serde_json::from_str(&line).unwrap_or_default();
            let request = &v["request"];
            if v["type"] == "user" {
                steers.push(v);
                continue;
            }
            if v["type"] != "control_request" {
                continue;
            }
            if request["subtype"] == "interrupt" {
                self.result(Some("interrupted"));
                return;
            }
            if request["subtype"] != "background_tasks" {
                emit(&control_response(&v["request_id"], request));
                continue;
            }
            log_line(
                "OCHRE_FAKE_CLAUDE_CONTROL_LOG",
                &json!({ "pid": std::process::id(), "in_turn": true, "request": request }),
            );
            let moved = refusals == 0 && request["tool_use_id"] == call.as_str();
            refusals = refusals.saturating_sub(1);
            emit(
                &json!({ "type": "control_response", "response": { "subtype": "success",
                "request_id": v["request_id"], "response": { "backgrounded": moved } } }),
            );
            if moved {
                break;
            }
        }
        emit(
            &json!({ "type": "system", "subtype": "task_updated", "task_id": "moved1",
            "patch": { "is_backgrounded": true } }),
        );
        let (text, raw) = if agent {
            (
                "Async agent launched successfully.",
                json!({ "status": "async_launched", "isAsync": true }),
            )
        } else {
            (
                "Command was manually backgrounded by user with ID: moved1.",
                Value::Null,
            )
        };
        emit(
            &json!({ "type": "user", "parent_tool_use_id": null, "tool_use_result": raw,
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": call, "content": text }
            ] } }),
        );
        for steer in steers {
            emit(&steer);
            let said = steer["message"]["content"][0]["text"].clone();
            self.text(&format!("steered: {}", said.as_str().unwrap_or_default()));
        }
        if agent {
            emit(
                &json!({ "type": "system", "subtype": "task_notification", "task_id": "moved1",
                "status": "completed", "summary": "Found config.toml" }),
            );
        }
        self.result(None);
    }

    fn wait_for_interrupt(&mut self) {
        while let Some(Ok(line)) = self.lines.next() {
            let v: Value = serde_json::from_str(&line).unwrap_or_default();
            if v["type"] == "control_request" && v["request"]["subtype"] == "interrupt" {
                break;
            }
            if v["type"] == "control_request" {
                emit(&control_response(&v["request_id"], &v["request"]));
            }
        }
    }

    fn turn(&mut self, prompt: &str) {
        if let Ok(until) = std::env::var("OCHRE_FAKE_CLAUDE_LIMIT_UNTIL") {
            emit(&json!({ "type": "rate_limit_event", "rate_limit_info": {
                "status": "rejected", "rateLimitType": "five_hour",
                "resetsAt": until.parse::<u64>().unwrap_or(0),
            } }));
            self.result(Some("You've hit your limit"));
        } else if let Some(spec) = prompt.trim().strip_prefix("later:") {
            let (ms, then) = spec.split_once(':').unwrap_or((spec, ""));
            self.text("started it");
            self.result(None);
            std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap_or(100)));
            self.text("the build finished");
            if then == "hang" {
                self.wait_for_interrupt();
                self.result(Some("interrupted"));
            } else {
                std::thread::sleep(std::time::Duration::from_millis(then.parse().unwrap_or(0)));
                self.result(None);
            }
        } else if prompt.trim() == "later-ask" {
            self.text("started an agent");
            self.result(None);
            let answer = self.ask_host(json!({
                "subtype": "can_use_tool", "tool_name": "Write", "agent_id": "agent-1",
                "input": { "file_path": "a.txt", "content": "" },
            }));
            let allowed = answer.is_some_and(|a| a["behavior"] == "allow");
            self.text(if allowed {
                "the agent was allowed"
            } else {
                "the agent was denied"
            });
            self.result(None);
        } else if prompt.trim() == "peer-hold" {
            let hold = |id: &str, state: &str, more: Value| {
                let mut v = json!({
                    "type": "system", "subtype": "peer_message_hold", "lane": "socket",
                    "from": "uds:/tmp/sender.sock", "from_name": "Sender thread",
                    "hold_id": id, "state": state,
                });
                if let (Some(v), Some(more)) = (v.as_object_mut(), more.as_object()) {
                    v.extend(more.clone());
                }
                emit(&v);
            };
            hold("h1", "held", json!({ "cause": "mode-mismatch" }));
            self.text("ok");
            self.result(None);
            hold("h2", "held", json!({}));
            hold("h1", "dropped", json!({ "outcome": "expired" }));
        } else if let Some(refusals) = prompt.trim().strip_prefix("slow-command") {
            let refusals = refusals.trim_start_matches(':').parse().unwrap_or(0);
            self.blocking_call("Bash", json!({ "command": "sleep 60" }), None, refusals);
        } else if prompt.trim() == "slow-agent" {
            let input = json!({ "description": "Look around", "prompt": "Find the config file" });
            self.blocking_call("Agent", input, None, 0);
        } else if prompt.trim() == "slow-batch" {
            let read = json!({ "type": "tool_use", "id": uuid(), "name": "Read",
                "input": { "file_path": "result.txt" } });
            let write = json!({ "command": "slow-writer > result.txt" });
            self.blocking_call("Bash", write, Some(read), 0);
        } else if let Some(what) = prompt.trim().strip_prefix("task:") {
            emit(&if what == "start" {
                json!({ "type": "system", "subtype": "task_started", "task_id": "bg1",
                    "description": "cargo test" })
            } else {
                json!({ "type": "system", "subtype": "task_notification", "task_id": "bg1",
                    "status": "completed", "summary": "ok" })
            });
            self.text(what);
            self.result(None);
        } else if let Some(which) = prompt.trim().strip_prefix("fallback") {
            emit(&json!({
                "type": "system", "subtype": "model_refusal_fallback",
                "scope": if which == ":local" { "local" } else { "session" },
                "original_model": if which == ":other" { "claude-haiku-5-5" } else { "claude-opus-5-5-20260901" },
                "fallback_model": "claude-sonnet-5-5[1m]",
                "content": "Switched to Sonnet 5.5.",
            }));
            self.text("ok");
            self.result(None);
        } else if prompt.trim() == "restricted" {
            emit(&json!({
                "type": "system", "subtype": "informational", "level": "warning",
                "model_restriction": { "requested_model": "claude-opus-5-5", "effective_model": "haiku" },
                "content": "Your organization restricts Opus 5.5.",
            }));
            self.text("ok");
            self.result(None);
        } else if prompt.trim() == "die-steered" {
            while let Some(Ok(line)) = self.lines.next() {
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                if v["type"] == "user" {
                    std::process::exit(3);
                }
            }
        } else if let Some(file) = prompt.strip_prefix("write:") {
            let (file, content) = match file.split_once('=') {
                Some((file, text)) => (file.trim(), text.replace("\\n", "\n")),
                None => (file.trim(), "written by the fake\n".to_owned()),
            };
            let input = json!({ "file_path": file, "content": content });
            let answer = self.ask_host(json!({
                "subtype": "can_use_tool", "tool_name": "Write", "input": input,
                "permission_suggestions": [{
                    "type": "addRules",
                    "rules": [{ "toolName": "Write" }],
                    "behavior": "allow",
                    "destination": "localSettings",
                }],
            }));
            if answer.as_ref().is_some_and(|a| a["behavior"] == "allow") {
                let _ = std::fs::write(file, &content);
                self.tool_round("Write", input, "File created", false);
                // A session grant comes back as the suggestions scoped to the session.
                let granted = answer.as_ref().is_some_and(|a| {
                    a["updatedPermissions"][0]["destination"] == "session"
                        && a["updatedPermissions"][0]["rules"][0]["toolName"] == "Write"
                });
                self.text(if granted {
                    "wrote it, allowed for the session"
                } else {
                    "wrote it"
                });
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
        } else if let Some(file) = prompt.trim().strip_prefix("replay-tools:") {
            let calls: Vec<Value> = std::fs::read_to_string(file.trim())
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            for call in &calls {
                if let Some(thought) = call["thinking"].as_str() {
                    self.thinking(thought);
                    continue;
                }
                if let Some(text) = call["text"].as_str().or(call["say"].as_str()) {
                    self.text(text);
                    continue;
                }
                if let Some(ms) = call["sleep_ms"].as_u64() {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    continue;
                }
                if let Some(task) = call["task"].as_str() {
                    self.background_call(task, call);
                    continue;
                }
                if let Some(task) = call["end_task"].as_str() {
                    emit(&json!({ "type": "system", "subtype": "task_notification",
                        "task_id": task, "status": "completed", "summary": "ok" }));
                    continue;
                }
                if let Some(tool) = call["mcp"].as_str() {
                    let answer = call_ochre(tool, call["arguments"].clone());
                    let failed = answer.is_err();
                    let said = answer.map_or_else(|e| e, |v| v.to_string());
                    let name = format!("mcp__ochre__{tool}");
                    self.tool_round(&name, call["arguments"].clone(), &said, failed);
                    continue;
                }
                let mut call = call.clone();
                if let (Some(times), Some(text)) =
                    (call["repeat"].as_u64(), call["output"].as_str())
                {
                    call["output"] = text.repeat(times as usize).into();
                }
                self.replay(&call);
            }
            self.text(&format!("replayed {} calls", calls.len()));
            self.result(None);
        } else if let Some(which) = prompt.trim().strip_prefix("mcp-app:") {
            let (server, tool) = which.split_once('/').unwrap_or((which, ""));
            let found = scenario().and_then(|(_, s)| {
                let server = s["servers"]
                    .as_array()?
                    .iter()
                    .find(|v| v["name"] == server)?
                    .clone();
                let tool = server["tools"]
                    .as_array()?
                    .iter()
                    .find(|v| v["name"] == tool)?
                    .clone();
                Some(tool)
            });
            let Some(entry) = found else {
                self.text("no such app tool in the scenario");
                self.result(None);
                return;
            };
            let name = format!(
                "mcp__{}__{}",
                server.replace(
                    |c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-',
                    "_"
                ),
                tool.replace(
                    |c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-',
                    "_"
                )
            );
            self.tool_round_with(
                &name,
                entry["input"].clone(),
                entry["output"].as_str().unwrap_or("ok"),
                false,
                entry["result"].clone(),
            );
            self.serve_controls(400);
            self.text("the app is shown");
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
        } else if let Some(argument) = prompt.trim().strip_prefix("/goal")
            && (argument.is_empty() || argument.starts_with(char::is_whitespace))
        {
            self.goal_turn(argument.trim());
        } else if let Some(spec) = prompt.trim().strip_prefix("stream:") {
            let (chunks, every) = spec.split_once(':').unwrap_or((spec, "2"));
            let (chunks, every): (usize, u64) =
                (chunks.parse().unwrap_or(10), every.parse().unwrap_or(2));
            let text: String = (0..chunks).map(|i| format!("word{i} ")).collect();
            for i in 0..chunks {
                emit(&json!({
                    "type": "stream_event",
                    "parent_tool_use_id": null,
                    "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": format!("word{i} ") } },
                }));
                std::thread::sleep(std::time::Duration::from_millis(every));
            }
            self.assistant(json!({ "type": "text", "text": text }));
            self.result(None);
        } else if let Some(count) = prompt.trim().strip_prefix("bulk:") {
            let count: usize = count.parse().unwrap_or(10);
            for i in 0..count {
                self.tool_round(
                    "Bash",
                    json!({ "command": format!("echo {i}") }),
                    &format!("{i}: {}", "x".repeat(200)),
                    false,
                );
            }
            self.text(&format!("did {count} calls"));
            self.result(None);
        } else if matches!(prompt.trim(), "quiet" | "quiet-task") {
            if prompt.trim() == "quiet-task" {
                emit(
                    &json!({ "type": "system", "subtype": "task_started", "task_id": "bg1",
                    "description": "cargo test" }),
                );
            }
            // A check that found nothing to say: the turn ends with no reply.
            self.result(None);
        } else if let Some(spec) = prompt.trim().strip_prefix("retry:") {
            // `retry:<attempts>[:fail|:hang]`: Claude Code's `api_retry` events, then a reply,
            // a failed turn or a turn that waits to be interrupted.
            let (count, then) = spec.split_once(':').unwrap_or((spec, ""));
            for attempt in 1..=count.parse::<u32>().unwrap_or(1) {
                emit(&json!({
                    "type": "system", "subtype": "api_retry", "attempt": attempt,
                    "max_retries": 5, "retry_delay_ms": 600 * attempt, "error_status": 503,
                    "error": "server_error",
                }));
            }
            match then {
                "fail" => self.result(Some("boom")),
                "hang" => {
                    self.wait_for_interrupt();
                    self.result(Some("interrupted"));
                }
                _ => {
                    self.text("recovered");
                    self.result(None);
                }
            }
        } else if prompt.trim() == "fail" {
            self.result(Some("boom"));
        } else if prompt.trim() == "die" {
            eprintln!("the fake crashed");
            std::process::exit(3);
        } else if prompt.trim() == "deaf" {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        } else if prompt.trim() == "hang" {
            self.wait_for_interrupt();
            self.result(Some("interrupted"));
        } else if prompt.contains("take your time") {
            // Long enough for a test to act while the turn runs, whatever is added to the prompt.
            std::thread::sleep(std::time::Duration::from_secs(3));
            self.text("done");
            self.result(None);
        } else {
            let at = arg("--resume-session-at").unwrap_or_else(|| "none".into());
            self.text(&format!("echo: {prompt} [resume-at={at}]"));
            self.stop_hook();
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
        "POST /mcp HTTP/1.0\r\nHost: {addr}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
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
    // `OCHRE_FAKE_CLAUDE_VERSION_FILE` holds the version `update` installed.
    let version_file = std::env::var("OCHRE_FAKE_CLAUDE_VERSION_FILE").ok();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        let version = version_file
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map_or_else(|| "2.9.0".to_owned(), |v| v.trim().to_owned());
        println!("{version} (Claude Code, fake)");
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("update") {
        match version_file {
            Some(file) => {
                let to = std::env::var("OCHRE_FAKE_CLAUDE_UPDATE_TO").unwrap_or("99.0.0".into());
                let _ = std::fs::write(file, to);
                println!("Updated");
            }
            None => {
                eprintln!("no version file to update");
                std::process::exit(1);
            }
        }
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
    // The sign-in terminal: a fixed screen that ends when a line is typed.
    if std::env::args().skip(1).take(2).eq(["auth", "login"]) {
        println!("fake claude login");
        println!("press Enter to finish");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        println!("signed in");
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
        log_line(
            "OCHRE_FAKE_CLAUDE_ONESHOTS",
            &json!({
                "args": std::env::args().skip(1).collect::<Vec<_>>(),
                "cwd": std::env::current_dir().unwrap_or_default(),
            }),
        );
        // Branch names: the first message's first three words, so seeded names are readable.
        if let Some(file) = std::env::var_os("OCHRE_FAKE_CLAUDE_ONESHOT_LOG")
            && prompt.contains("You prepare a guided tour of change request")
        {
            // What a test asserts on: the flags, the folder and the prompt of the last one-shot.
            let log = json!({
                "args": std::env::args().collect::<Vec<_>>(),
                "cwd": std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default(),
                "prompt": prompt,
            });
            let _ = std::fs::write(file, log.to_string());
        }
        let structured = if prompt.contains("You prepare a guided tour of change request") {
            // A review guide: the file `OCHRE_FAKE_CLAUDE_GUIDE` names, else one bare stop.
            std::env::var_os("OCHRE_FAKE_CLAUDE_GUIDE")
                .and_then(|f| std::fs::read_to_string(f).ok())
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| {
                    json!({ "stops": [{
                        "title": "The change", "summary": "A fake tour.", "attention": null,
                        "excerpts": [], "files": [], "notes": [], "questions": [],
                    }] })
                })
        } else if prompt.contains("You write concise git commit messages.") {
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
    log_line(
        "OCHRE_FAKE_CLAUDE_ARGS_LOG",
        &json!(std::env::args().skip(1).collect::<Vec<_>>()),
    );
    let env: std::collections::BTreeMap<String, String> = LOGGED_ENV
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
        .collect();
    // Not the slash command probe's.
    if std::env::args().any(|a| a == "--replay-user-messages") {
        log_line("OCHRE_FAKE_CLAUDE_ENV_LOG", &json!(env));
    }
    if let (Ok(how), Some(id)) = (std::env::var("OCHRE_FAKE_CLAUDE_LOST"), arg("--resume")) {
        let message = format!("No conversation found with session ID: {id}");
        if how == "result" {
            emit(
                &json!({ "type": "result", "subtype": "error_during_execution", "is_error": true,
                "num_turns": 0, "session_id": uuid(), "errors": [message] }),
            );
        }
        eprintln!("{message}");
        std::process::exit(1);
    }
    let session = if std::env::args().any(|a| a == "--fork-session") {
        uuid()
    } else {
        arg("--resume").unwrap_or_else(uuid)
    };
    let _writing = write_alone(&session);
    let mut fake = Fake {
        session,
        lines: Input::spawn(),
        goal: arg("--resume")
            .and_then(|id| std::fs::read_to_string(goal_file(&id)?).ok())
            .filter(|goal| !goal.is_empty())
            .map(|goal| (goal, 0)),
    };
    fake.keep_goal();
    let mut init = json!({
        "type": "system",
        "subtype": "init",
        "session_id": fake.session,
        "model": arg("--model")
            .or_else(|| std::env::var("ANTHROPIC_MODEL").ok())
            .unwrap_or_else(|| "claude-sonnet-5-5".into()),
        "slash_commands": ["compact", "init", "review", "context", "doc-writer"],
        "skills": ["doc-writer"],
    });
    if let Some((_, scenario)) = scenario() {
        init["capabilities"] = scenario.get("capabilities").cloned().unwrap_or_else(|| {
            json!([
                "mcp_tool_ui_meta_v1",
                "mcp_read_resource_v1",
                "mcp_call_result_not_for_model_v1"
            ])
        });
    }
    emit(&init);
    let mut turns = 0;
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
                // Notes MCP apps left for the agent ride in front as quoted text blocks.
                let notes: Vec<&str> = blocks
                    .iter()
                    .filter_map(|b| b["text"].as_str())
                    .filter(|t| t.starts_with("<external_"))
                    .collect();
                let text = blocks
                    .iter()
                    .filter_map(|b| b["text"].as_str())
                    .find(|t| !t.starts_with("<external_"))
                    .unwrap_or_default();
                let mut prompt = if images > 0 {
                    format!("{text} [images={images}]")
                } else {
                    text.to_owned()
                };
                if !notes.is_empty() {
                    prompt.push_str(&format!(" [notes={}]", notes.join("|")));
                }
                IN_TURN.store(true, std::sync::atomic::Ordering::Relaxed);
                // As Claude Code: every turn starts with an `init`.
                turns += 1;
                if turns > 1 {
                    emit(&init);
                }
                fake.turn(&prompt);
                IN_TURN.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            Some("control_request") => emit(&control_response(&v["request_id"], &v["request"])),
            _ => {}
        }
    }
    if let Ok(ms) = std::env::var("OCHRE_FAKE_CLAUDE_LINGER") {
        std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap_or(0)));
    }
}
