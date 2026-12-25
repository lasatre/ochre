//! Codex over `codex app-server`: JSON-RPC lines on stdio, one process per thread (T3 shares one
//! per instance; a process per thread keeps Ochre's sessions independent). Ochre starts or
//! resumes the Codex thread, sends each turn with the permission mode's approval policy and
//! sandbox, and maps item notifications to timeline items and the server's requests (command,
//! file change and permission approvals, MCP elicitations, questions) to Ochre's request cards.
//! T3's `CodexAdapterV2` is the reference; what is left out is listed in HANDOFF.md.

use super::codex_wire as wire;
use super::{Capabilities, SessionConfig, SessionInput, SessionOutput, now_ms};
use crate::process::Tie as _;
use ochre_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

pub const CAPABILITIES: Capabilities = ochre_wire::providers::CODEX_CAPABILITIES;

/// Codex starts a goal's next turn milliseconds after the last one completes (T3's
/// `CODEX_GOAL_CONTINUATION_GRACE`): a finished turn of an active goal waits this long.
pub const GOAL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Something the translator wants done: report to the engine or write to Codex's stdin.
#[derive(Debug, PartialEq)]
pub enum Action {
    Out(SessionOutput),
    Write(Value),
    /// A finished MCP tool call that names an app: the session reads the app's document and then
    /// reports the item again, with the app.
    CaptureApp {
        item: Item,
        server: String,
        tool: String,
        uri: String,
        result: Value,
    },
    /// The answer to a request the session passed through for a caller.
    ControlReply {
        key: i64,
        result: Result<Value, String>,
    },
    /// The turn is held for [`GOAL_GRACE`], in case Codex continues it.
    Hold,
}

#[derive(Debug)]
enum Pending {
    Initialize,
    /// `config/read`, asked once before the thread opens (the user's reasoning summary).
    Config,
    /// `thread/start`, `thread/resume` or `thread/fork`.
    Open {
        resumed: bool,
    },
    /// Paging through the thread's turns to rewind it to `keep`.
    List {
        keep: String,
        newer: Vec<String>,
        cursors: HashSet<String>,
    },
    Revert,
    TurnStart {
        turn_id: TurnId,
        activate_goal: bool,
    },
    Compact(TurnId),
    Steer(ItemId),
    Interrupt,
    /// The goal commands' steps.
    GoalGet(TurnId, GoalCommand),
    GoalClear(TurnId),
    GoalPause(TurnId),
    GoalClearForSet(TurnId, String),
    GoalSetPaused(TurnId, String),
    GoalActivate,
    GoalSync,
    /// A new fork drops the goal it may have copied from its source.
    GoalDrop,
    Limits,
    Sample(TurnId),
    Control(i64),
    /// The commands still alive, asked page by page after `native_turn` completed with some
    /// running.
    Terminals {
        native_turn: String,
        live: HashSet<String>,
    },
    Ignore,
}

/// A request Codex sent that waits on the user.
struct Asked {
    served: Served,
    /// The subagent thread that asks, when it is not the thread itself.
    child: Option<String>,
    kind: RequestKind,
}

/// The answer a request needs, by the way it was asked.
#[derive(Debug)]
enum Served {
    Command(Value),
    FileChange(Value),
    Permissions(Value, Value),
    Elicitation(Value, Value),
    /// The question texts with Codex's ids for them.
    Input(Value, Vec<(String, String)>),
    /// `execCommandApproval` and `applyPatchApproval` of older Codex versions.
    Legacy(Value),
}

/// A subagent of this thread that an earlier session of it started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownSubagent {
    /// Codex's thread id.
    pub native_id: String,
    /// The call that started it.
    pub tool_use_id: String,
    pub title: String,
}

/// How much of a thread nobody has named yet is kept: Codex can report a subagent's first work
/// ahead of the item that names it.
const MAX_STRAYS: usize = 256;

/// A message written into the running turn that Codex has not recorded reading.
struct Steer {
    item_id: ItemId,
    input: Vec<Value>,
    sent: Sent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sent {
    /// Waits for Codex to name the turn.
    Not,
    /// On its way, or taken: whether Codex read it is not known yet.
    Yes,
    Refused,
}

struct Slot {
    id: ItemId,
    at: Millis,
}

/// A command that has not ended yet.
struct Running {
    item: Value,
    id: ItemId,
    at: Millis,
    turn_id: TurnId,
    native_turn: String,
    /// The subagent thread that runs it.
    child: Option<String>,
    process: Option<String>,
    /// Its turn completed and it goes on.
    over: bool,
    stopped: bool,
}

/// A context compaction in progress: its row, the context size before it and, once Codex counts
/// the tokens again, after it.
struct Compacting {
    id: ItemId,
    at: Millis,
    before: Option<u64>,
    after: Option<u64>,
    done: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Closed,
    Opening,
    Ready,
}

pub struct Translator {
    thread_id: ThreadId,
    cwd: String,
    model: Option<String>,
    options: std::collections::BTreeMap<String, String>,
    mode: PermissionMode,
    extra_roots: Vec<String>,
    config: Value,
    resume: Option<String>,
    resume_at: Option<String>,
    fork: bool,
    suggestions: bool,
    next_id: i64,
    pending: HashMap<i64, Pending>,
    phase: Phase,
    native_thread: Option<String>,
    thread_model: Option<String>,
    fatal: Option<String>,
    turn: Option<TurnId>,
    native_turn: Option<String>,
    /// The native turn that ended last in the open turn, kept as the turn's cursor.
    cursor: Option<String>,
    finished: HashSet<String>,
    /// The thread's last turn completed, so a subagent that ends after it has a reader.
    last_completed: bool,
    interrupting: bool,
    interrupt_early: bool,
    steers: Vec<Steer>,
    /// Codex 0.166 and later can name the messages they record.
    names_messages: bool,
    /// This Codex did name one, so a steer it does not name was not read.
    proves_reads: bool,
    /// Queued and running turns nobody typed, which no suggestion should follow.
    no_suggestion: HashSet<TurnId>,
    /// Steers of an ended turn that Codex had not answered, with that turn: a refusal can still
    /// come.
    unanswered: HashMap<ItemId, TurnId>,
    /// The status a completed turn waits to report while its goal may continue it.
    held: Option<TurnStatus>,
    items: HashMap<String, Slot>,
    texts: HashMap<String, String>,
    changes: HashMap<String, Value>,
    compaction: Option<Compacting>,
    reset_after: bool,
    plan_call: Option<Slot>,
    context: u64,
    requests: HashMap<String, Asked>,
    rate_limits: Option<Value>,
    goal: Option<ProviderGoal>,
    goal_busy: bool,
    last_error: Option<(String, bool)>,
    /// MCP servers that failed to start before a turn could say so; `None` needs a sign-in.
    mcp_failures: std::collections::BTreeMap<String, Option<String>>,
    /// The sign-in row of each MCP server that asked for one.
    sign_ins: HashMap<String, (TurnId, Slot)>,
    /// Messages Codex sends without waiting for an answer, whose text is a question's.
    asides: HashSet<String>,
    /// The user's `model_reasoning_summary`, passed through instead of `auto`.
    reasoning_summary: Option<String>,
    /// Codex 0.171 and later keep a turn's additional context through a compaction.
    keeps_context: bool,
    /// The latest additional context sent, resent after a compaction by older Codex.
    last_context: Option<Value>,
    compacted: bool,
    /// Subagent threads Codex spawned, by their native thread id.
    children: HashMap<String, Subagent>,
    /// Notifications and requests of threads no item has named yet.
    strays: HashMap<String, Vec<Value>>,
    /// The commands Codex started and did not end, by the key of their row.
    commands: HashMap<String, Running>,
    compaction_config: CompactionConfig,
}

/// How Codex is told to compact beside the turn.
#[derive(Clone, Copy, Default)]
struct CompactionConfig {
    wanted: bool,
    /// This Codex takes a threshold.
    threshold: bool,
    /// The user set no limit of their own.
    default_limit: bool,
}

/// A subagent thread of a `collabAgentToolCall`.
#[derive(Default)]
struct Subagent {
    /// The parent call's id (a second receiver of one call adds its thread id).
    call: String,
    title: String,
    /// The subagent thread that spawned it; `None` for the thread's own.
    parent: Option<String>,
    /// The native turn it runs, or ran last.
    turn: Option<String>,
    /// How many turns it had; the first one's message is the task its parent gave it.
    turns: usize,
    /// Its `update_plan` row.
    plan: Option<Slot>,
    /// Its last finished message, which the parent's call gets as the result.
    last: Option<String>,
    done: bool,
    /// Stopped by the user: a turn it had not started yet is stopped as it starts.
    stopped: bool,
}

impl Translator {
    pub fn new(config: &SessionConfig) -> Self {
        Self {
            thread_id: config.thread_id.clone(),
            cwd: config.cwd.display().to_string(),
            model: config.model.clone().filter(|m| !m.is_empty()),
            options: config.model_options.clone(),
            mode: config.permission_mode,
            extra_roots: config
                .extra_roots
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
            config: wire::thread_config(config),
            resume: config.resume.clone(),
            resume_at: config.resume_at.clone(),
            fork: config.fork,
            suggestions: config.prompt_suggestions,
            next_id: 0,
            pending: HashMap::new(),
            phase: Phase::Closed,
            native_thread: None,
            thread_model: None,
            fatal: None,
            turn: None,
            native_turn: None,
            cursor: None,
            finished: HashSet::new(),
            last_completed: false,
            interrupting: false,
            interrupt_early: false,
            steers: Vec::new(),
            names_messages: false,
            proves_reads: false,
            no_suggestion: HashSet::new(),
            unanswered: HashMap::new(),
            held: None,
            items: HashMap::new(),
            texts: HashMap::new(),
            changes: HashMap::new(),
            compaction: None,
            reset_after: false,
            plan_call: None,
            context: 0,
            requests: HashMap::new(),
            rate_limits: None,
            goal: config.goal.clone(),
            goal_busy: false,
            last_error: None,
            mcp_failures: Default::default(),
            sign_ins: HashMap::new(),
            asides: HashSet::new(),
            reasoning_summary: None,
            keeps_context: true,
            last_context: None,
            compacted: false,
            children: config
                .subagents
                .iter()
                .map(|known| {
                    let child = Subagent {
                        call: known.tool_use_id.clone(),
                        title: known.title.clone(),
                        turns: 1,
                        done: true,
                        ..Default::default()
                    };
                    (known.native_id.clone(), child)
                })
                .collect(),
            strays: HashMap::new(),
            commands: HashMap::new(),
            compaction_config: CompactionConfig {
                wanted: config.background_compaction,
                ..Default::default()
            },
        }
    }

    pub fn current_turn(&self) -> Option<&TurnId> {
        self.turn.as_ref()
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    /// A finished turn is held in case its goal continues it.
    pub fn holding(&self) -> bool {
        self.held.is_some()
    }

    pub fn take_fatal(&mut self) -> Option<String> {
        self.fatal.take()
    }

    /// The conversation cannot go on in a Codex thread: the next message starts a fresh session.
    pub fn take_reset(&mut self) -> bool {
        std::mem::take(&mut self.reset_after)
    }

    /// Whether the process has work that would end with it: a command or a subagent that goes on
    /// after its turn, a question, a goal's next step.
    fn has_own_work(&self) -> bool {
        !self.commands.is_empty()
            || !self.requests.is_empty()
            || self.goal_busy
            || self.held.is_some()
            || self.children.values().any(|c| !c.done)
    }

    /// Whether a request waits on the user.
    pub fn waiting_on_user(&self) -> bool {
        !self.requests.is_empty()
    }

    /// Forget what a dead process knew; the next one resumes the same Codex thread.
    pub fn reset_session(&mut self) {
        if let Some(thread) = self.native_thread.take() {
            // A fork that may still have its source's goal is made anew.
            if !self.fork {
                self.resume = Some(thread);
                self.resume_at = None;
            }
        }
        self.pending.clear();
        self.requests.clear();
        self.phase = Phase::Closed;
        self.next_id = 0;
        self.native_turn = None;
        self.held = None;
        self.interrupting = false;
        self.interrupt_early = false;
        self.steers.clear();
        self.goal_busy = false;
        // Subagents live in the process; the next one can take up a conversation again.
        for child in self.children.values_mut() {
            child.done = true;
            child.turn = None;
            child.stopped = false;
        }
        self.strays.clear();
        self.compacted = false;
    }

    /// Forgets the rows of the turn before, but not a subagent's that still works.
    fn clear_items(&mut self) {
        let children = &self.children;
        let of_child = |key: &str| {
            key.rsplit_once('/')
                .is_some_and(|(thread, _)| children.get(thread).is_some_and(|c| !c.done))
        };
        self.items.retain(|key, _| of_child(key));
        self.texts.retain(|key, _| of_child(key));
        self.plan_call = None;
        // What starts from here on belongs to the new turn.
        for child in self.children.values_mut() {
            child.stopped = false;
        }
    }

    fn register(&mut self, pending: Pending) -> i64 {
        self.next_id += 1;
        self.pending.insert(self.next_id, pending);
        self.next_id
    }

    fn call(&mut self, method: &str, params: Value, pending: Pending) -> Action {
        let id = self.register(pending);
        Action::Write(json!({ "id": id, "method": method, "params": params }))
    }

    /// The `initialize` request that opens every connection.
    pub fn begin(&mut self) -> Value {
        self.phase = Phase::Opening;
        let id = self.register(Pending::Initialize);
        json!({ "id": id, "method": "initialize", "params": wire::initialize_params() })
    }

    fn open(&mut self) -> Action {
        let mut params = json!({ "cwd": self.cwd, "config": self.config });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        match self.resume.clone() {
            Some(thread) if self.fork => {
                params["threadId"] = json!(thread);
                params["excludeTurns"] = json!(true);
                if let Some(at) = &self.resume_at {
                    params["lastTurnId"] = json!(at);
                }
                self.call("thread/fork", params, Pending::Open { resumed: false })
            }
            Some(thread) => {
                params["threadId"] = json!(thread);
                params["excludeTurns"] = json!(true);
                self.call("thread/resume", params, Pending::Open { resumed: true })
            }
            None => {
                params["threadSource"] = json!("user");
                self.call("thread/start", params, Pending::Open { resumed: false })
            }
        }
    }

    pub fn on_line(&mut self, line: &str, now: Millis) -> Vec<Action> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        match (v.get("method").and_then(Value::as_str), v.get("id")) {
            (Some(method), Some(id)) if !id.is_null() => {
                self.on_server_request(id.clone(), method, &v["params"], now)
            }
            (Some(method), _) => self.on_notification(method, &v["params"], now),
            (None, Some(id)) => match id.as_i64().and_then(|i| self.pending.remove(&i)) {
                Some(pending) => self.on_response(pending, &v, now),
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn error_of(v: &Value) -> Option<String> {
        v.get("error")
            .filter(|e| !e.is_null())
            .map(|e| e["message"].as_str().unwrap_or("request failed").to_owned())
    }

    fn on_response(&mut self, pending: Pending, v: &Value, now: Millis) -> Vec<Action> {
        let error = Self::error_of(v);
        let result = &v["result"];
        let mut out = Vec::new();
        match pending {
            Pending::Initialize => {
                if let Some(e) = error {
                    self.fatal = Some(format!("Codex could not start: {e}"));
                    return out;
                }
                self.keeps_context = result["userAgent"]
                    .as_str()
                    .is_none_or(wire::compaction_keeps_context);
                self.names_messages = result["userAgent"]
                    .as_str()
                    .is_some_and(wire::names_messages);
                self.compaction_config.threshold = result["userAgent"]
                    .as_str()
                    .is_some_and(wire::takes_compaction_threshold);
                out.push(Action::Write(json!({ "method": "initialized" })));
                out.push(self.call(
                    "config/read",
                    json!({ "includeLayers": false }),
                    Pending::Config,
                ));
            }
            Pending::Config => {
                self.reasoning_summary = result["config"]["model_reasoning_summary"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let compaction = &mut self.compaction_config;
                compaction.default_limit = error.is_none()
                    && result["config"].is_object()
                    && result["config"]["model_auto_compact_token_limit"].is_null();
                if compaction.wanted {
                    wire::compact_in_background(
                        &mut self.config,
                        compaction.threshold && compaction.default_limit,
                    );
                }
                let open = self.open();
                out.push(open);
            }
            Pending::Open { resumed } => {
                if let Some(e) = error {
                    if resumed {
                        // The saved thread is gone (or archived elsewhere): this turn fails, and
                        // the next message starts a fresh session with the conversation so far.
                        tracing::info!(error = %e, "the Codex thread could not be resumed");
                        self.resume = None;
                        self.resume_at = None;
                        self.reset_after = true;
                        self.fatal = Some(format!(
                            "Codex could not resume this conversation ({e}). Send your message again to continue in a new session."
                        ));
                    } else {
                        self.fatal = Some(format!("Codex could not open the thread: {e}"));
                    }
                    return out;
                }
                let Some(id) = result["thread"]["id"].as_str() else {
                    self.fatal = Some("Codex did not say which thread it opened.".into());
                    return out;
                };
                self.native_thread = Some(id.to_owned());
                self.thread_model = result["model"].as_str().map(str::to_owned);
                if self.fork {
                    out.push(self.call(
                        "thread/goal/clear",
                        json!({ "threadId": id }),
                        Pending::GoalDrop,
                    ));
                    return out;
                }
                out.push(Action::Out(SessionOutput::SessionId(id.to_owned())));
                match (&self.resume_at, resumed) {
                    (Some(keep), true) => {
                        let keep = keep.clone();
                        let list = self.list_turns(&keep, vec![], HashSet::new(), None);
                        out.push(list);
                    }
                    _ => out.extend(self.finish_open()),
                }
            }
            Pending::List {
                keep,
                mut newer,
                mut cursors,
            } => {
                if let Some(e) = error {
                    self.fatal = Some(format!("Codex could not list the thread's turns: {e}"));
                    return out;
                }
                let mut found = false;
                for turn in result["data"].as_array().into_iter().flatten() {
                    match turn["id"].as_str() {
                        Some(id) if id == keep => {
                            found = true;
                            break;
                        }
                        Some(id) => newer.push(id.to_owned()),
                        None => {}
                    }
                }
                if found {
                    match newer.last() {
                        // Everything newer than the kept turn goes: the oldest of them is the
                        // one to revert before.
                        Some(before) => {
                            let thread = self.native_thread.clone().unwrap_or_default();
                            out.push(self.call(
                                "thread/revert",
                                json!({ "threadId": thread, "beforeTurnId": before }),
                                Pending::Revert,
                            ));
                        }
                        None => out.extend(self.finish_open()),
                    }
                } else if let Some(next) = result["nextCursor"].as_str().map(str::to_owned)
                    && cursors.insert(next.clone())
                {
                    out.push(self.list_turns(&keep, newer, cursors, Some(next)));
                } else {
                    self.fatal = Some(format!(
                        "Turn {keep} is not in Codex thread {}.",
                        self.native_thread.clone().unwrap_or_default()
                    ));
                }
            }
            Pending::Revert => {
                if let Some(e) = error {
                    self.fatal = Some(format!("Codex could not rewind the thread: {e}"));
                    return out;
                }
                out.extend(self.finish_open());
            }
            Pending::TurnStart {
                turn_id,
                activate_goal,
            } => {
                if let Some(e) = error {
                    if self.turn.as_ref() == Some(&turn_id) {
                        out.extend(self.finish(TurnStatus::Failed { message: e }));
                    }
                    return out;
                }
                if self.turn.as_ref() != Some(&turn_id) {
                    return out;
                }
                if let Some(id) = result["turn"]["id"].as_str()
                    && self.native_turn.is_none()
                {
                    self.native_turn = Some(id.to_owned());
                }
                if activate_goal {
                    let thread = self.native_thread.clone().unwrap_or_default();
                    out.push(self.call(
                        "thread/goal/set",
                        json!({ "threadId": thread, "status": "active" }),
                        Pending::GoalActivate,
                    ));
                }
                if self.interrupt_early {
                    self.interrupt_early = false;
                    out.extend(self.interrupt());
                }
                let (held, sent) = std::mem::take(&mut self.steers)
                    .into_iter()
                    .partition(|s| s.sent == Sent::Not);
                self.steers = sent;
                for steer in held {
                    out.extend(self.steer(steer.item_id, steer.input));
                }
            }
            Pending::Compact(turn_id) => {
                if let Some(e) = error
                    && self.turn.as_ref() == Some(&turn_id)
                {
                    out.extend(self.finish(TurnStatus::Failed { message: e }));
                }
            }
            Pending::Steer(item_id) => {
                let late = self.unanswered.remove(&item_id);
                if let Some(e) = error {
                    tracing::debug!(error = %e, "Codex refused a steer");
                    if let Some(turn_id) = late {
                        out.push(Action::Out(SessionOutput::SteersUnread {
                            turn_id,
                            item_ids: vec![item_id],
                            ended: None,
                        }));
                    } else if let Some(steer) =
                        self.steers.iter_mut().find(|s| s.item_id == item_id)
                    {
                        // It goes out again once the turn is over.
                        steer.sent = Sent::Refused;
                    }
                }
            }
            Pending::Interrupt | Pending::Ignore => {
                if let Some(e) = error {
                    tracing::debug!(error = %e, "a Codex request failed");
                }
            }
            Pending::GoalGet(turn_id, command) => {
                if let Some(e) = error {
                    return self.goal_failed(&turn_id, e);
                }
                let current = goal_of(&result["goal"]);
                if !result["goal"].is_null() || self.goal.is_some() {
                    out.extend(self.set_goal(current.clone()));
                }
                out.extend(self.goal_step(turn_id, command, current, now));
            }
            Pending::GoalClear(turn_id) => {
                if let Some(e) = error {
                    return self.goal_failed(&turn_id, e);
                }
                let cleared = result["cleared"] == true;
                out.extend(self.set_goal(None));
                let reply = (!cleared).then_some("No goal is set.");
                out.extend(self.goal_done(&turn_id, reply, now));
            }
            Pending::GoalPause(turn_id) => {
                if let Some(e) = error {
                    return self.goal_failed(&turn_id, e);
                }
                out.extend(self.set_goal(goal_of(&result["goal"])));
                out.extend(self.goal_done(&turn_id, None, now));
            }
            Pending::GoalClearForSet(turn_id, objective) => {
                if let Some(e) = error {
                    return self.goal_failed(&turn_id, e);
                }
                out.push(self.goal_set_paused(turn_id, objective));
            }
            Pending::GoalSetPaused(turn_id, objective) => {
                if let Some(e) = error {
                    return self.goal_failed(&turn_id, e);
                }
                out.extend(self.set_goal(goal_of(&result["goal"])));
                // A bare objective gets echoed back, and "start this goal" gets a create_goal
                // call that Codex rejects because the goal already exists.
                let text = format!(
                    "This thread's goal is already set. Do not call create_goal. Start working on it now: {objective}"
                );
                let input = vec![json!({ "type": "text", "text": text })];
                out.push(self.start_turn(turn_id, input, Value::Null, true));
            }
            Pending::GoalActivate => {
                self.goal_busy = false;
                if error.is_none() {
                    out.extend(self.set_goal(goal_of(&result["goal"])));
                }
                // A turn that ended before the goal was active has nothing to continue it.
                if !self.goal_active()
                    && let Some(status) = self.held.take()
                {
                    out.extend(self.finish(status));
                }
            }
            Pending::GoalSync => {
                if error.is_none() {
                    out.extend(self.set_goal(goal_of(&result["goal"])));
                }
            }
            Pending::GoalDrop => {
                // Refused by a Codex without goals, which has none to drop.
                if let Some(e) = error {
                    tracing::debug!(error = %e, "Codex did not clear the fork's goal");
                }
                self.fork = false;
                self.resume_at = None;
                let id = self.native_thread.clone().unwrap_or_default();
                out.push(Action::Out(SessionOutput::SessionId(id)));
                out.extend(self.finish_open());
            }
            Pending::Limits => {
                if error.is_none() {
                    let read = if result["rateLimitsByLimitId"]["codex"].is_object() {
                        &result["rateLimitsByLimitId"]["codex"]
                    } else {
                        &result["rateLimits"]
                    };
                    self.rate_limits = wire::merge_rate_limits(self.rate_limits.as_ref(), read);
                    if let Some(snapshot) = &self.rate_limits {
                        out.push(Action::Out(SessionOutput::RateLimits(wire::limits_of(
                            snapshot, now,
                        ))));
                    }
                }
            }
            Pending::Sample(turn_id) => {
                if error.is_none()
                    && let Some(text) = result["text"].as_str().map(str::trim)
                    // Delegated completion wakes arrive as user input, so samples can imitate one.
                    && !text.is_empty()
                    && !text.starts_with("Delegated task")
                {
                    out.push(Action::Out(SessionOutput::PromptSuggestion {
                        turn_id,
                        text: text.to_owned(),
                    }));
                }
            }
            Pending::Terminals {
                native_turn,
                mut live,
            } => {
                // Codex builds without the method keep their rows as they are.
                if error.is_some() {
                    return out;
                }
                live.extend(
                    result["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|t| t["processId"].as_str().map(str::to_owned)),
                );
                match result["nextCursor"].as_str() {
                    Some(cursor) => out.push(self.list_terminals(native_turn, live, Some(cursor))),
                    None => out.extend(self.settle_exited(&native_turn, &live)),
                }
            }
            Pending::Control(key) => out.push(Action::ControlReply {
                key,
                result: match error {
                    Some(e) => Err(e),
                    None => Ok(result.clone()),
                },
            }),
        }
        out
    }

    fn list_turns(
        &mut self,
        keep: &str,
        newer: Vec<String>,
        cursors: HashSet<String>,
        cursor: Option<String>,
    ) -> Action {
        let thread = self.native_thread.clone().unwrap_or_default();
        self.call(
            "thread/turns/list",
            json!({ "threadId": thread, "cursor": cursor, "limit": 100,
                    "sortDirection": "desc", "itemsView": "summary" }),
            Pending::List {
                keep: keep.to_owned(),
                newer,
                cursors,
            },
        )
    }

    /// The thread is open: ready for turns, and its goal and the account's limits are read.
    fn finish_open(&mut self) -> Vec<Action> {
        self.phase = Phase::Ready;
        let thread = self.native_thread.clone().unwrap_or_default();
        let mut out = vec![self.call(
            "thread/goal/get",
            json!({ "threadId": thread }),
            Pending::GoalSync,
        )];
        out.push(self.call("account/rateLimits/read", Value::Null, Pending::Limits));
        out
    }

    // ---- goals ----

    fn set_goal(&mut self, goal: Option<ProviderGoal>) -> Vec<Action> {
        if self.goal == goal {
            return vec![];
        }
        self.goal = goal.clone();
        vec![Action::Out(SessionOutput::Goal(goal))]
    }

    fn goal_active(&self) -> bool {
        self.goal
            .as_ref()
            .is_some_and(|g| g.status == GoalStatus::Active)
    }

    fn goal_failed(&mut self, turn_id: &TurnId, message: String) -> Vec<Action> {
        self.goal_busy = false;
        if self.turn.as_ref() == Some(turn_id) {
            self.finish(TurnStatus::Failed { message })
        } else {
            vec![]
        }
    }

    /// Ends a `/goal` turn that never reached Codex's model, with the reply the command gives.
    fn goal_done(&mut self, turn_id: &TurnId, reply: Option<&str>, now: Millis) -> Vec<Action> {
        self.goal_busy = false;
        if self.turn.as_ref() != Some(turn_id) {
            return vec![];
        }
        let mut out = Vec::new();
        if let Some(text) = reply {
            out.push(Action::Out(SessionOutput::Item(Item {
                id: ItemId::new(),
                thread_id: self.thread_id.clone(),
                turn_id: turn_id.clone(),
                kind: ItemKind::AssistantText { text: text.into() },
                created_at: now,
            })));
        }
        out.extend(self.finish(TurnStatus::Completed));
        out
    }

    fn goal_set_paused(&mut self, turn_id: TurnId, objective: String) -> Action {
        let thread = self.native_thread.clone().unwrap_or_default();
        // Kept paused until our turn starts so Codex cannot start one first.
        self.call(
            "thread/goal/set",
            json!({ "threadId": thread, "objective": objective, "status": "paused" }),
            Pending::GoalSetPaused(turn_id, objective),
        )
    }

    fn goal_step(
        &mut self,
        turn_id: TurnId,
        command: GoalCommand,
        current: Option<ProviderGoal>,
        now: Millis,
    ) -> Vec<Action> {
        let thread = self.native_thread.clone().unwrap_or_default();
        match command {
            GoalCommand::Show => {
                let reply = match &current {
                    Some(g) => describe_goal(g),
                    None => "No goal is set.".to_owned(),
                };
                self.goal_done(&turn_id, Some(&reply), now)
            }
            GoalCommand::Clear => vec![self.call(
                "thread/goal/clear",
                json!({ "threadId": thread }),
                Pending::GoalClear(turn_id),
            )],
            GoalCommand::Pause => match current {
                None => self.goal_done(&turn_id, Some("No goal is set."), now),
                Some(_) => vec![self.call(
                    "thread/goal/set",
                    json!({ "threadId": thread, "status": "paused" }),
                    Pending::GoalPause(turn_id),
                )],
            },
            GoalCommand::Resume => match current {
                None => self.goal_done(&turn_id, Some("No goal is set."), now),
                // The turn starts with this run's settings (approvals, sandbox, model, plan
                // mode), since a turn Codex starts on its own reuses the last turn's.
                Some(_) => vec![self.start_turn(turn_id, vec![], Value::Null, true)],
            },
            GoalCommand::Set(objective) => match current {
                Some(_) => vec![self.call(
                    "thread/goal/clear",
                    json!({ "threadId": thread }),
                    Pending::GoalClearForSet(turn_id, objective),
                )],
                None => vec![self.goal_set_paused(turn_id, objective)],
            },
        }
    }

    // ---- turns ----

    fn turn_params(&mut self, input: Vec<Value>, context: Value) -> Value {
        let thread = self.native_thread.clone().unwrap_or_default();
        let (approval, sandbox) = wire::mode_policy(self.mode, &self.extra_roots);
        let mut p = json!({
            "threadId": thread,
            "input": input,
            "cwd": self.cwd,
            // Catalogues can default summaries to "none", and turn/start overrides the user's
            // config, so ask for `auto`.
            "summary": self.reasoning_summary.as_deref().unwrap_or("auto"),
            "approvalsReviewer": "user",
            "approvalPolicy": approval,
            "sandboxPolicy": sandbox,
        });
        let model = self.model.clone().or_else(|| self.thread_model.clone());
        if let Some(model) = &model {
            p["model"] = json!(model);
        }
        let effort = self
            .options
            .get("reasoningEffort")
            .filter(|e| !e.is_empty());
        if let Some(effort) = effort {
            p["effort"] = json!(effort);
        }
        if let Some(tier) = self
            .options
            .get("serviceTier")
            .filter(|t| !t.is_empty() && *t != "default")
        {
            p["serviceTier"] = json!(tier);
        }
        // Codex supplies its own mode instructions; both modes are sent to clear Plan on exit.
        if let Some(model) = model {
            let mut settings = json!({ "model": model });
            if let Some(effort) = effort {
                settings["reasoning_effort"] = json!(effort);
            }
            p["collaborationMode"] = json!({
                "mode": if self.mode == PermissionMode::Plan { "plan" } else { "default" },
                "settings": settings,
            });
        }
        if context.as_object().is_some_and(|c| !c.is_empty()) {
            self.last_context = Some(context.clone());
            p["additionalContext"] = context;
        }
        p
    }

    fn start_turn(
        &mut self,
        turn_id: TurnId,
        input: Vec<Value>,
        context: Value,
        activate_goal: bool,
    ) -> Action {
        let mut params = self.turn_params(input, context);
        if self.names_messages {
            params["clientUserMessageId"] = json!(turn_id);
        }
        self.call(
            "turn/start",
            params,
            Pending::TurnStart {
                turn_id,
                activate_goal,
            },
        )
    }

    /// A turn of the thread: a goal command or a compaction is a request of its own, anything
    /// else starts a Codex turn with `input` and the extra `context` entries.
    pub fn prompt(
        &mut self,
        turn_id: TurnId,
        text: &str,
        input: Vec<Value>,
        context: Value,
    ) -> Vec<Action> {
        self.turn = Some(turn_id.clone());
        self.native_turn = None;
        self.cursor = None;
        self.interrupting = false;
        self.interrupt_early = false;
        self.held = None;
        self.last_error = None;
        self.clear_items();
        let thread = self.native_thread.clone().unwrap_or_default();
        let mut out = Vec::new();
        for (server, message) in std::mem::take(&mut self.mcp_failures) {
            out.extend(self.mcp_failure(&turn_id, server, message));
        }
        if let Some(command) = parse_goal_command(text) {
            if let GoalCommand::Set(objective) = &command {
                let length = objective.chars().count();
                if length > wire::MAX_GOAL_OBJECTIVE_CHARS {
                    out.extend(self.finish(TurnStatus::Failed {
                        message: format!(
                            "The goal objective is {length} characters; Codex supports at most {}. Shorten it and send /goal again. The current goal was not changed.",
                            wire::MAX_GOAL_OBJECTIVE_CHARS
                        ),
                    }));
                    return out;
                }
            }
            // Setting a goal passes through cleared and paused states: only the result shows.
            self.goal_busy = true;
            out.push(self.call(
                "thread/goal/get",
                json!({ "threadId": thread }),
                Pending::GoalGet(turn_id, command),
            ));
            return out;
        }
        if text.trim() == "/compact" {
            out.push(self.call(
                "thread/compact/start",
                json!({ "threadId": thread }),
                Pending::Compact(turn_id),
            ));
            return out;
        }
        out.push(self.start_turn(turn_id, input, context, false));
        out
    }

    /// A message for the running turn.
    pub fn steer(&mut self, item_id: ItemId, input: Vec<Value>) -> Vec<Action> {
        if self.turn.is_none() {
            return vec![];
        }
        let native = self.native_turn.clone();
        // Before the request: Codex can record it ahead of its answer.
        self.steers.push(Steer {
            item_id: item_id.clone(),
            input: input.clone(),
            sent: if native.is_some() {
                Sent::Yes
            } else {
                Sent::Not
            },
        });
        let Some(native) = native else {
            return vec![];
        };
        let thread = self.native_thread.clone().unwrap_or_default();
        let mut params = json!({ "threadId": thread, "expectedTurnId": native, "input": input });
        if self.names_messages {
            params["clientUserMessageId"] = json!(item_id);
        }
        vec![self.call("turn/steer", params, Pending::Steer(item_id))]
    }

    /// Leaves the turn without a suggested next prompt.
    pub fn no_suggestion(&mut self, turn_id: TurnId) {
        self.no_suggestion.insert(turn_id);
    }

    /// Codex recorded a user message under the name it was sent with.
    fn recorded(&mut self, client_id: &str) {
        self.proves_reads = true;
        self.steers.retain(|s| s.item_id.as_str() != client_id);
    }

    /// The steers the turn that ends as `status` left unread (T3 #54670): Codex can take one and
    /// drop it, so only its recorded message proves a read.
    fn unread(&mut self, turn_id: &TurnId, status: &TurnStatus) -> Option<Action> {
        let (unread, unsure): (Vec<Steer>, Vec<Steer>) = std::mem::take(&mut self.steers)
            .into_iter()
            .partition(|s| s.sent != Sent::Yes || self.proves_reads);
        self.unanswered
            .extend(unsure.into_iter().map(|s| (s.item_id, turn_id.clone())));
        let item_ids: Vec<ItemId> = unread.into_iter().map(|s| s.item_id).collect();
        (!item_ids.is_empty()).then(|| {
            Action::Out(SessionOutput::SteersUnread {
                turn_id: turn_id.clone(),
                item_ids,
                ended: Some(status.clone()),
            })
        })
    }

    /// Stops the running turn: Codex ends it as interrupted, and an active goal is paused so it
    /// does not start another.
    pub fn interrupt(&mut self) -> Vec<Action> {
        let Some(_) = self.turn else {
            return vec![];
        };
        let mut out = self.settle_requests(None);
        let children: Vec<String> = self.children.keys().cloned().collect();
        out.extend(self.stop_children(&children));
        let thread = self.native_thread.clone().unwrap_or_default();
        if self.goal_active() {
            out.push(self.call(
                "thread/goal/set",
                json!({ "threadId": thread, "status": "paused" }),
                Pending::Ignore,
            ));
        }
        if self.held.is_some() {
            out.extend(self.finish(TurnStatus::Interrupted));
            return out;
        }
        self.interrupting = true;
        match self.native_turn.clone() {
            Some(native) => out.push(self.call(
                "turn/interrupt",
                json!({ "threadId": thread, "turnId": native }),
                Pending::Interrupt,
            )),
            None => self.interrupt_early = true,
        }
        out.extend(self.stop_commands(None));
        out
    }

    /// Stops what goes on after the thread's turns: its commands, and those of the subagents
    /// `of` alone when given.
    pub fn stop_commands(&mut self, of: Option<&[String]>) -> Vec<Action> {
        let own = self.native_thread.clone().unwrap_or_default();
        let mut writes = Vec::new();
        let mut rows = Vec::new();
        for command in self.commands.values_mut().filter(|c| !c.stopped) {
            let wanted = of.is_none_or(|of| command.child.as_ref().is_some_and(|c| of.contains(c)));
            if !wanted {
                continue;
            }
            command.stopped = true;
            if let Some(process) = &command.process {
                let thread = command.child.as_ref().unwrap_or(&own);
                writes.push(json!({ "threadId": thread, "processId": process }));
            }
            if command.over {
                rows.push(self::command_row_of(command, Some("Stopped.")));
            }
        }
        let mut out: Vec<Action> = writes
            .into_iter()
            .map(|params| {
                self.call(
                    "thread/backgroundTerminals/terminate",
                    params,
                    Pending::Ignore,
                )
            })
            .collect();
        out.extend(rows.into_iter().map(|row| self.row(row)));
        out
    }

    fn row(&self, (id, at, turn_id, kind): Row) -> Action {
        Action::Out(SessionOutput::Item(Item {
            id,
            thread_id: self.thread_id.clone(),
            turn_id,
            kind,
            created_at: at,
        }))
    }

    /// Follows a command from its first report to its last.
    fn track_command(
        &mut self,
        item: &Value,
        native_turn: &Value,
        child: Option<&str>,
        done: bool,
    ) {
        if item["type"] != "commandExecution" {
            return;
        }
        let Some(key) = item["id"].as_str() else {
            return;
        };
        if done || item["status"] != "inProgress" {
            self.commands.remove(key);
            return;
        }
        let Some(slot) = self.items.get(key) else {
            return;
        };
        let command = Running {
            item: item.clone(),
            id: slot.id.clone(),
            at: slot.at,
            turn_id: self.turn.clone().unwrap_or_default(),
            native_turn: native_turn.as_str().unwrap_or_default().to_owned(),
            child: child.map(str::to_owned),
            process: item["processId"].as_str().map(str::to_owned),
            over: false,
            stopped: false,
        };
        self.commands.insert(key.to_owned(), command);
    }

    /// The commands a completed turn leaves running: their rows say so, and Codex is asked which
    /// are really alive, since it can end a turn without ending a command whose shell exited
    /// (openai/codex#53488).
    fn leave_running(&mut self, native_turn: &str) -> Vec<Action> {
        let mut rows = Vec::new();
        for command in self.commands.values_mut() {
            if command.child.is_none() && !command.over && command.native_turn == native_turn {
                command.over = true;
                rows.push(command_row_of(command, Some(ItemKind::RUNS_IN_BACKGROUND)));
            }
        }
        if rows.is_empty() {
            return vec![];
        }
        let mut out: Vec<Action> = rows.into_iter().map(|row| self.row(row)).collect();
        out.push(self.list_terminals(native_turn.to_owned(), HashSet::new(), None));
        out
    }

    fn list_terminals(
        &mut self,
        native_turn: String,
        live: HashSet<String>,
        cursor: Option<&str>,
    ) -> Action {
        let mut params = json!({ "threadId": self.native_thread });
        if let Some(cursor) = cursor {
            params["cursor"] = json!(cursor);
        }
        self.call(
            "thread/backgroundTerminals/list",
            params,
            Pending::Terminals { native_turn, live },
        )
    }

    /// The commands of `native_turn` that are not alive ended without a word on how. A late
    /// report still counts.
    fn settle_exited(&self, native_turn: &str, live: &HashSet<String>) -> Vec<Action> {
        // A command whose process Codex never named may own any terminal nobody claims.
        let claimed: HashSet<&String> = self
            .commands
            .values()
            .filter_map(|c| c.process.as_ref())
            .collect();
        let unclaimed = live.iter().any(|p| !claimed.contains(p));
        self.commands
            .values()
            .filter(|c| c.over && !c.stopped && c.native_turn == native_turn)
            .filter(|c| match &c.process {
                Some(process) => !live.contains(process),
                None => !unclaimed,
            })
            .map(|c| {
                self.row(command_row_of(
                    c,
                    Some("Ended. Codex did not report a result."),
                ))
            })
            .collect()
    }

    /// News of a command whose turn is over. `true` when `p` was about one.
    fn late_command(&mut self, p: &Value, done: bool, out: &mut Vec<Action>) -> bool {
        let Some(key) = p["item"]["id"].as_str() else {
            return false;
        };
        if !self.commands.get(key).is_some_and(|c| c.over) {
            return false;
        }
        if !done && p["item"]["status"] == "inProgress" {
            return true;
        }
        if let Some(mut command) = self.commands.remove(key) {
            command.item = p["item"].clone();
            out.push(self.row(command_row_of(&command, None)));
            if !command.stopped {
                out.push(Action::Out(command_news(&command.item)));
            }
        }
        true
    }

    /// The process is gone, and the commands that went on in it.
    fn end_commands(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.commands)
            .into_values()
            .filter(|c| c.over && !c.stopped)
            .map(|c| self.row(command_row_of(&c, Some("Ended when Codex stopped."))))
            .collect()
    }

    /// Stops one subagent, by the call that runs it, with the subagents it started.
    pub fn interrupt_child(&mut self, call: &str) -> Vec<Action> {
        let Some(first) = self
            .children
            .iter()
            .find(|(_, c)| c.call == call)
            .map(|(thread, _)| thread.clone())
        else {
            return vec![];
        };
        let mut family = vec![first];
        let mut at = 0;
        while at < family.len() {
            let under = self
                .children
                .iter()
                .filter(|(t, c)| c.parent.as_ref() == Some(&family[at]) && !family.contains(t))
                .map(|(t, _)| t.clone())
                .collect::<Vec<_>>();
            family.extend(under);
            at += 1;
        }
        let mut out = self.settle_requests(Some(&family));
        out.extend(self.stop_children(&family));
        out.extend(self.stop_commands(Some(&family)));
        out
    }

    fn stop_children(&mut self, threads: &[String]) -> Vec<Action> {
        let mut out = Vec::new();
        for thread in threads {
            let Some(child) = self.children.get_mut(thread).filter(|c| !c.done) else {
                continue;
            };
            if !std::mem::replace(&mut child.stopped, true)
                && let Some(turn) = child.turn.clone()
            {
                out.push(self.interrupt_native(thread, &turn));
            }
        }
        out
    }

    fn interrupt_native(&mut self, thread: &str, turn: &str) -> Action {
        self.call(
            "turn/interrupt",
            json!({ "threadId": thread, "turnId": turn }),
            Pending::Interrupt,
        )
    }

    /// The process is gone, and its subagents with it.
    pub fn end_children(&mut self, status: &TurnStatus) -> Vec<Action> {
        let threads: Vec<String> = self.children.keys().cloned().collect();
        let mut out = Vec::new();
        for thread in threads {
            if let Some(child) = self.children.get_mut(&thread) {
                child.stopped = true;
            }
            self.finish_child(&thread, status.clone(), None, &mut out);
        }
        out.extend(self.end_commands());
        out
    }

    /// Answers the requests that wait on the user with a refusal, so Codex can end the turn they
    /// belong to: all of them, or those of the subagents `of`.
    fn settle_requests(&mut self, of: Option<&[String]>) -> Vec<Action> {
        let (settled, kept): (HashMap<_, _>, HashMap<_, _>) = std::mem::take(&mut self.requests)
            .into_iter()
            .partition(|(_, asked)| {
                of.is_none_or(|of| asked.child.as_ref().is_some_and(|c| of.contains(c)))
            });
        self.requests = kept;
        let closed: Vec<Action> = settled
            .keys()
            .map(|native_id| {
                Action::Out(SessionOutput::RequestClosed {
                    native_id: native_id.clone(),
                })
            })
            .collect();
        settled
            .into_values()
            .map(|asked| {
                let (rpc, result) = match asked.served {
                    Served::Command(rpc) => (rpc, json!({ "decision": "cancel" })),
                    Served::FileChange(rpc) => (rpc, json!({ "decision": "cancel" })),
                    Served::Permissions(rpc, _) => {
                        (rpc, json!({ "permissions": {}, "scope": "turn" }))
                    }
                    Served::Elicitation(rpc, _) => (rpc, json!({ "action": "cancel" })),
                    Served::Input(rpc, _) => (rpc, json!({ "answers": {} })),
                    Served::Legacy(rpc) => (rpc, json!({ "decision": "abort" })),
                };
                Action::Write(json!({ "id": rpc, "result": result }))
            })
            .chain(closed)
            .collect()
    }

    /// Passes a request of a caller (the MCP app host) through to Codex. `threadId` is added for
    /// the MCP methods that take one.
    pub fn control(&mut self, request: &Value) -> Result<(i64, Action), String> {
        if self.phase != Phase::Ready {
            return Err("The session is not running.".into());
        }
        let method = request["method"]
            .as_str()
            .ok_or("The request has no method.")?;
        let mut params = request["params"].clone();
        if method.starts_with("mcpServer")
            && let Some(p) = params.as_object_mut()
            && !p.contains_key("threadId")
        {
            p.insert("threadId".into(), json!(self.native_thread));
        }
        let key = self.next_id + 1;
        let action = self.call(method, params, Pending::Control(key));
        Ok((key, action))
    }

    /// The hold's time ran out: the turn is over.
    pub fn grace_elapsed(&mut self) -> Vec<Action> {
        match self.held.take() {
            Some(status) => self.finish(status),
            None => vec![],
        }
    }

    fn finish(&mut self, status: TurnStatus) -> Vec<Action> {
        self.goal_busy = false;
        let Some(turn_id) = self.turn.take() else {
            return vec![];
        };
        let mut out = Vec::new();
        if let Some(cursor) = self.cursor.take() {
            out.push(Action::Out(SessionOutput::TurnCursor {
                turn_id: turn_id.clone(),
                cursor,
            }));
        }
        self.native_turn = None;
        self.held = None;
        self.interrupting = false;
        self.interrupt_early = false;
        out.extend(self.unread(&turn_id, &status));
        out.extend(self.drop_strays());
        self.last_completed = status == TurnStatus::Completed;
        out.push(Action::Out(SessionOutput::TurnFinished { turn_id, status }));
        // The end of the turn closed the cards of subagents that go on: they ask on their own
        // threads from here.
        out.extend(
            self.requests
                .iter()
                .filter_map(|(native_id, asked)| self.ask_on_child(native_id, asked, now_ms())),
        );
        out
    }

    // ---- notifications ----

    fn mine(&mut self, params: &Value) -> bool {
        if params["threadId"].as_str() != self.native_thread.as_deref() {
            return false;
        }
        if self.turn.is_none() {
            return false;
        }
        let Some(native) = params["turnId"].as_str() else {
            return true;
        };
        match &self.native_turn {
            Some(current) => current == native,
            // Late news of a turn that is over does not name the one about to start.
            None if self.finished.contains(native) => false,
            None => {
                self.native_turn = Some(native.to_owned());
                true
            }
        }
    }

    fn slot(&mut self, native: &str, now: Millis) -> (ItemId, Millis) {
        let slot = self.items.entry(native.to_owned()).or_insert_with(|| Slot {
            id: ItemId::new(),
            at: now,
        });
        (slot.id.clone(), slot.at)
    }

    fn item(&self, kind: ItemKind, id: ItemId, at: Millis) -> Action {
        Action::Out(SessionOutput::Item(Item {
            id,
            thread_id: self.thread_id.clone(),
            turn_id: self.turn.clone().unwrap_or_default(),
            kind,
            created_at: at,
        }))
    }

    fn notice(&self, turn_id: &TurnId, title: &str, message: &str) -> Action {
        Action::Out(SessionOutput::Item(Item {
            id: ItemId::new(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.clone(),
            kind: ItemKind::Notice {
                title: title.into(),
                message: message.into(),
            },
            created_at: now_ms(),
        }))
    }

    /// The row of an MCP server that did not start: `None` when it needs a sign-in.
    fn mcp_failure(
        &mut self,
        turn_id: &TurnId,
        server: String,
        message: Option<String>,
    ) -> Option<Action> {
        if let Some(message) = message {
            return Some(self.notice(
                turn_id,
                "MCP server failed to start",
                &format!("{server}: {message}"),
            ));
        }
        if self.sign_ins.contains_key(&server) {
            return None;
        }
        let slot = Slot {
            id: ItemId::new(),
            at: now_ms(),
        };
        self.sign_ins
            .insert(server.clone(), (turn_id.clone(), slot));
        self.sign_in_row(&server, McpSignInStatus::Needed)
    }

    fn sign_in_row(&self, server: &str, status: McpSignInStatus) -> Option<Action> {
        let (turn_id, slot) = self.sign_ins.get(server)?;
        Some(Action::Out(SessionOutput::Item(Item {
            id: slot.id.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.clone(),
            kind: ItemKind::McpSignIn {
                server: server.to_owned(),
                status,
            },
            created_at: slot.at,
        })))
    }

    fn signed_in(&mut self, server: &str) -> Option<Action> {
        let row = self.sign_in_row(server, McpSignInStatus::SignedIn);
        self.sign_ins.remove(server);
        row
    }

    fn on_notification(&mut self, method: &str, p: &Value, now: Millis) -> Vec<Action> {
        let mut out = Vec::new();
        if let Some(child) = p["threadId"]
            .as_str()
            .filter(|t| self.children.contains_key(*t))
        {
            let child = child.to_owned();
            self.on_child(&child, method, p, now, &mut out);
            return out;
        }
        if matches!(
            method,
            "turn/started" | "turn/completed" | "item/started" | "item/completed"
        ) && self.keep_stray(json!({ "method": method, "params": p }))
        {
            return out;
        }
        match method {
            "turn/started" => {
                if p["threadId"].as_str() != self.native_thread.as_deref() {
                    return out;
                }
                // Codex starts a turn of its own (a subagent finished, a background command
                // exited): it becomes a turn of the thread, without a message.
                if self.turn.is_none() {
                    if self.phase == Phase::Ready
                        && let Some(id) = p["turn"]["id"].as_str()
                    {
                        let turn_id = TurnId::new();
                        self.turn = Some(turn_id.clone());
                        self.native_turn = Some(id.to_owned());
                        self.finished.remove(id);
                        self.clear_items();
                        self.last_error = None;
                        out.push(Action::Out(SessionOutput::WakeTurn(turn_id)));
                    }
                    return out;
                }
                let Some(id) = p["turn"]["id"].as_str() else {
                    return out;
                };
                let continued = self.held.is_some()
                    || self
                        .native_turn
                        .as_ref()
                        .is_some_and(|n| self.finished.contains(n));
                if self.native_turn.is_none() || continued {
                    self.native_turn = Some(id.to_owned());
                    self.held = None;
                }
            }
            "turn/completed" => {
                if p["threadId"].as_str() == self.native_thread.as_deref()
                    && std::mem::take(&mut self.compacted)
                    && !self.keeps_context
                    && let Some(items) = self.last_context.as_ref().map(wire::context_items)
                    && !items.is_empty()
                {
                    // Older Codex drops client context when it compacts; resent after the turn,
                    // as items injected during it make the turn sample again.
                    let thread = self.native_thread.clone().unwrap_or_default();
                    out.push(self.call(
                        "thread/inject_items",
                        json!({ "threadId": thread, "items": items }),
                        Pending::Ignore,
                    ));
                }
                if p["threadId"].as_str() != self.native_thread.as_deref() || self.turn.is_none() {
                    return out;
                }
                let Some(id) = p["turn"]["id"].as_str() else {
                    return out;
                };
                if self.native_turn.as_deref().is_some_and(|n| n != id) {
                    return out;
                }
                self.native_turn = Some(id.to_owned());
                self.finished.insert(id.to_owned());
                self.cursor = Some(id.to_owned());
                let error = p["turn"]["error"]
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| self.last_error.take().map(|(m, _)| m));
                let usage_limited = p["turn"]["error"]["codexErrorInfo"] == "usageLimitExceeded"
                    || self
                        .last_error
                        .as_ref()
                        .is_some_and(|(_, limited)| *limited);
                let status = match p["turn"]["status"].as_str() {
                    Some("interrupted") => TurnStatus::Interrupted,
                    Some("failed") => TurnStatus::Failed {
                        message: error.clone().unwrap_or_else(|| "Codex failed.".into()),
                    },
                    // A turn stopped by an interrupt can still report completed.
                    _ if self.interrupting => TurnStatus::Interrupted,
                    _ => TurnStatus::Completed,
                };
                if let TurnStatus::Failed { message } = &status
                    && usage_limited
                {
                    let reset_at = self
                        .rate_limits
                        .as_ref()
                        .and_then(wire::usage_limit_reset)
                        .or_else(|| wire::message_reset_at(message, chrono::Local::now()));
                    out.push(Action::Out(SessionOutput::UsageLimit {
                        reset_at,
                        label: "Codex".into(),
                    }));
                    out.extend(self.finish(TurnStatus::Failed {
                        message: wire::USAGE_LIMIT_MESSAGE.into(),
                    }));
                    return out;
                }
                if status == TurnStatus::Completed {
                    out.extend(self.leave_running(id));
                } else {
                    self.commands
                        .retain(|_, c| c.over || c.child.is_some() || c.native_turn != id);
                }
                // A turn that ends while its goal is still being activated may be continued too.
                if status == TurnStatus::Completed && (self.goal_active() || self.goal_busy) {
                    // Codex may start the goal's next turn: wait for it.
                    self.held = Some(status);
                    out.push(Action::Hold);
                } else {
                    let turn_id = self.turn.clone();
                    let completed = status == TurnStatus::Completed;
                    let quiet = turn_id
                        .as_ref()
                        .is_some_and(|id| self.no_suggestion.remove(id));
                    out.extend(self.finish(status));
                    if let Some(turn_id) = turn_id
                        && completed
                        && self.suggestions
                        && !quiet
                        && !self.goal_active()
                    {
                        out.extend(self.sample(turn_id, id));
                    }
                }
            }
            "item/started" | "item/completed" => {
                let done = method == "item/completed";
                if self.late_command(p, done, &mut out) || !self.mine(p) {
                    return out;
                }
                self.on_item(&p["item"], done, None, now, &mut out);
                self.track_command(&p["item"], &p["turnId"], None, done);
            }
            "item/agentMessage/delta" => {
                if !self.mine(p) {
                    return out;
                }
                let (Some(native), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str())
                else {
                    return out;
                };
                if self.asides.contains(native) {
                    return out;
                }
                let (id, _) = self.slot(native, now);
                self.texts
                    .entry(native.to_owned())
                    .or_default()
                    .push_str(delta);
                if let Some(turn_id) = self.turn.clone() {
                    out.push(Action::Out(SessionOutput::TextDelta {
                        turn_id,
                        item_id: id,
                        text: delta.to_owned(),
                    }));
                }
            }
            "item/commandExecution/outputDelta" => {
                if let Some(command) = p["itemId"]
                    .as_str()
                    .and_then(|id| self.commands.get(id))
                    .filter(|c| c.over)
                {
                    out.push(Action::Out(SessionOutput::OutputDelta {
                        turn_id: command.turn_id.clone(),
                        item_id: command.id.clone(),
                        text: p["delta"].as_str().unwrap_or_default().to_owned(),
                    }));
                    return out;
                }
                if !self.mine(p) {
                    return out;
                }
                let (Some(native), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str())
                else {
                    return out;
                };
                let (id, _) = self.slot(native, now);
                if let Some(turn_id) = self.turn.clone() {
                    out.push(Action::Out(SessionOutput::OutputDelta {
                        turn_id,
                        item_id: id,
                        text: delta.to_owned(),
                    }));
                }
            }
            "turn/plan/updated" => {
                if !self.mine(p) {
                    return out;
                }
                let (id, at, kind) = plan_row(&mut self.plan_call, p, now);
                out.push(self.item(kind, id, at));
            }
            "thread/tokenUsage/updated" => {
                if p["threadId"].as_str() != self.native_thread.as_deref() {
                    return out;
                }
                let last = &p["tokenUsage"]["last"];
                let used = last["totalTokens"].as_u64().unwrap_or(0);
                self.context = used;
                out.push(Action::Out(SessionOutput::ContextUsage {
                    used,
                    window: p["tokenUsage"]["modelContextWindow"].as_u64(),
                }));
                if let Some(c) = self.compaction.as_mut() {
                    c.after = Some(used);
                }
                if self.compaction.as_ref().is_some_and(|c| c.done)
                    && let Some(c) = self.compaction.take()
                {
                    out.push(self.item(
                        ItemKind::Compaction {
                            before: c.before,
                            after: c.after,
                            running: false,
                            failed: None,
                            stopped: false,
                        },
                        c.id,
                        c.at,
                    ));
                }
            }
            "account/rateLimits/updated" => {
                self.rate_limits =
                    wire::merge_rate_limits(self.rate_limits.as_ref(), &p["rateLimits"]);
                if let Some(snapshot) = &self.rate_limits {
                    out.push(Action::Out(SessionOutput::RateLimits(wire::limits_of(
                        snapshot, now,
                    ))));
                }
            }
            "thread/goal/updated" => {
                if p["threadId"].as_str() == self.native_thread.as_deref() && !self.goal_busy {
                    let goal = goal_of(&p["goal"]);
                    out.extend(self.set_goal(goal));
                    // A goal that is no longer active will not continue the held turn.
                    if !self.goal_active()
                        && let Some(status) = self.held.take()
                    {
                        out.extend(self.finish(status));
                    }
                }
            }
            "thread/goal/cleared" => {
                if p["threadId"].as_str() == self.native_thread.as_deref() && !self.goal_busy {
                    out.extend(self.set_goal(None));
                    if let Some(status) = self.held.take() {
                        out.extend(self.finish(status));
                    }
                }
            }
            // Codex needs no answer any more (or has the one it got).
            "serverRequest/resolved" => {
                let native_id = p["requestId"].to_string();
                if self.requests.remove(&native_id).is_some() {
                    out.push(Action::Out(SessionOutput::RequestClosed { native_id }));
                }
            }
            "error" => {
                if p["willRetry"] != true && p["threadId"].as_str() == self.native_thread.as_deref()
                {
                    let message = p["error"]["message"].as_str().unwrap_or("Codex failed.");
                    self.last_error = Some((
                        message.to_owned(),
                        p["error"]["codexErrorInfo"] == "usageLimitExceeded",
                    ));
                }
            }
            "mcpServer/startupStatus/updated"
                if p["status"] == "failed"
                    && p["threadId"].as_str() == self.native_thread.as_deref() =>
            {
                let name = p["name"].as_str().unwrap_or("MCP server").to_owned();
                let error = p["error"].as_str().map(str::trim).unwrap_or_default();
                // An expired sign-in has a name; a missing one only the text that says to run
                // `codex mcp login` (T3).
                let sign_in =
                    p["failureReason"] == "reauthenticationRequired" || error.contains("mcp login");
                let message = (!sign_in).then(|| match error {
                    "" => "It failed to start.".to_owned(),
                    e => e.to_owned(),
                });
                match self.turn.clone() {
                    Some(turn_id) => out.extend(self.mcp_failure(&turn_id, name, message)),
                    None => {
                        self.mcp_failures.insert(name, message);
                    }
                }
            }
            "mcpServer/startupStatus/updated"
                if p["status"] == "ready"
                    && p["threadId"].as_str() == self.native_thread.as_deref() =>
            {
                let name = p["name"].as_str().unwrap_or_default();
                self.mcp_failures.remove(name);
                out.extend(self.signed_in(name));
            }
            "mcpServer/oauthLogin/completed" => {
                let name = p["name"].as_str().unwrap_or_default();
                if p["success"] == true {
                    out.extend(self.signed_in(name));
                } else {
                    let message = format!("{name} didn't accept the sign-in. Start again.");
                    out.extend(self.sign_in_row(name, McpSignInStatus::Failed { message }));
                }
            }
            _ => {}
        }
        out
    }

    /// The next prompt the user will probably send (`thread/sample`), asked once a turn is done.
    fn sample(&mut self, turn_id: TurnId, native_turn: &str) -> Vec<Action> {
        let Some(thread) = self.native_thread.clone() else {
            return vec![];
        };
        vec![self.call(
            "thread/sample",
            json!({ "threadId": thread, "expectedTurnId": native_turn,
                    "prompt": wire::SUGGESTION_PROMPT, "effort": "low" }),
            Pending::Sample(turn_id),
        )]
    }
}

/// An item's id, time, turn and content.
type Row = (ItemId, Millis, TurnId, ItemKind);

/// A command as its row; without an output while it runs.
fn command_kind(item: &Value, done: bool) -> ItemKind {
    let status = item["status"].as_str().unwrap_or_default();
    let exit = item["exitCode"].as_i64();
    let finished = done || status != "inProgress";
    ItemKind::ToolCall {
        call_id: item["id"].as_str().unwrap_or_default().to_owned(),
        name: "Bash".into(),
        input: json!({ "command": item["command"], "cwd": item["cwd"] }),
        output: finished.then(|| {
            let text = item["aggregatedOutput"].as_str().unwrap_or_default();
            if text.is_empty() && status == "declined" {
                "Declined.".to_owned()
            } else {
                text.to_owned()
            }
        }),
        is_error: matches!(status, "failed" | "declined") || exit.is_some_and(|c| c != 0),
    }
}

/// The row of a command that outlived its turn, saying `instead` where it has no output.
fn command_row_of(command: &Running, instead: Option<&str>) -> Row {
    let mut kind = command_kind(&command.item, instead.is_none());
    if let ItemKind::ToolCall { input, output, .. } = &mut kind {
        input["run_in_background"] = json!(true);
        if let Some(text) = instead {
            *output = Some(text.to_owned());
        }
    }
    (
        command.id.clone(),
        command.at,
        command.turn_id.clone(),
        kind,
    )
}

/// What a thread is told of a command that ended after its turn (T3's
/// `codexBackgroundCommandDetail`).
fn command_news(item: &Value) -> SessionOutput {
    let command = item["command"].as_str().unwrap_or_default();
    let exit = item["exitCode"].as_i64();
    let code = exit.map_or_else(String::new, |c| format!(" (exit {c})"));
    let mut shown: String = command.chars().take(200).collect();
    if shown.len() < command.len() {
        shown.push_str("...");
    }
    let mut text = format!("Background command completed{code}: {shown}");
    let output = item["aggregatedOutput"]
        .as_str()
        .unwrap_or_default()
        .trim_end();
    if !output.is_empty() {
        let skip = output.chars().count().saturating_sub(1_000);
        let tail: String = output.chars().skip(skip).collect();
        let more = if skip > 0 { "..." } else { "" };
        text.push_str(&format!("\n\nOutput tail:\n{more}{tail}"));
    }
    let (outcome, verb) = match exit {
        Some(0) => ("completed", "finished"),
        Some(_) => ("failed", "failed"),
        None => ("updated", "finished"),
    };
    let label = report_label(command).map_or_else(String::new, |l| format!(" \"{l}\""));
    SessionOutput::BackgroundResult {
        text,
        notification: Notification {
            outcome: outcome.into(),
            summary: format!("Command{label} {verb}{code}"),
            pull_requests: Vec::new(),
            task: None,
        },
    }
}

/// What a thread is told of a subagent that ended after its turn (T3's
/// `codexNativeSubagentDetail`).
fn subagent_news(title: &str, status: &TurnStatus, result: Option<&str>) -> Option<SessionOutput> {
    let (outcome, verb) = match status {
        TurnStatus::Completed => ("completed", "finished"),
        TurnStatus::Failed { .. } => ("failed", "failed"),
        _ => return None,
    };
    let name = title.trim();
    let mut text = format!("Subagent {outcome}: {name}");
    if let Some(result) = result.filter(|r| !r.is_empty()) {
        text.push_str(&format!("\n\nResult:\n{result}"));
    }
    let label = report_label(name).map_or_else(String::new, |l| format!(" \"{l}\""));
    Some(SessionOutput::BackgroundResult {
        text,
        notification: Notification {
            outcome: outcome.into(),
            summary: format!("Subagent{label} {verb}"),
            pull_requests: Vec::new(),
            task: None,
        },
    })
}

/// T3's `reportLabel`: the first line, at most 80 characters.
fn report_label(label: &str) -> Option<String> {
    let line = label.trim().lines().next()?.trim();
    if line.chars().count() <= 80 {
        return Some(line.to_owned());
    }
    Some(line.chars().take(79).chain(['…']).collect())
}

/// A `turn/plan/updated` as the turn's one `update_plan` row.
fn plan_row(row: &mut Option<Slot>, p: &Value, now: Millis) -> (ItemId, Millis, ItemKind) {
    let steps: Vec<Value> = p["plan"].as_array().cloned().unwrap_or_default();
    let list: Vec<String> = steps
        .iter()
        .map(|s| {
            let mark = match s["status"].as_str() {
                Some("completed") => "[x]",
                Some("inProgress") => "[~]",
                _ => "[ ]",
            };
            format!("{mark} {}", s["step"].as_str().unwrap_or_default())
        })
        .collect();
    let slot = row.get_or_insert_with(|| Slot {
        id: ItemId::new(),
        at: now,
    });
    let kind = ItemKind::ToolCall {
        call_id: format!("plan:{}", slot.id.as_str()),
        name: "update_plan".into(),
        input: json!({ "explanation": p["explanation"], "plan": steps }),
        output: Some(list.join("\n")),
        is_error: false,
    };
    (slot.id.clone(), slot.at, kind)
}

fn goal_of(goal: &Value) -> Option<ProviderGoal> {
    let count = |v: &Value| v.as_f64().map(|n| n.max(0.0) as u64);
    let objective = goal["objective"].as_str()?.trim();
    if objective.is_empty() {
        return None;
    }
    let status = match goal["status"].as_str()? {
        "active" => GoalStatus::Active,
        "paused" => GoalStatus::Paused,
        "blocked" => GoalStatus::Blocked,
        "usageLimited" => GoalStatus::UsageLimited,
        "budgetLimited" => GoalStatus::BudgetLimited,
        "complete" => GoalStatus::Complete,
        _ => return None,
    };
    Some(ProviderGoal {
        objective: objective.to_owned(),
        status,
        checks: 0,
        last_check: None,
        tokens_used: count(&goal["tokensUsed"]),
        token_budget: count(&goal["tokenBudget"]),
        time_used_seconds: count(&goal["timeUsedSeconds"]),
    })
}

/// T3's `describeCodexGoal`.
fn describe_goal(goal: &ProviderGoal) -> String {
    let status = match goal.status {
        GoalStatus::Active => "active",
        GoalStatus::Paused => "paused",
        GoalStatus::Blocked => "blocked",
        GoalStatus::UsageLimited => "usage limited",
        GoalStatus::BudgetLimited => "budget limited",
        GoalStatus::Complete => "complete",
    };
    format!("Goal {status}: {}", goal.objective)
}

fn text_of(items: &Value) -> String {
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// An MCP tool call's result as the text the row shows.
fn mcp_output(item: &Value) -> String {
    if let Some(e) = item["error"]["message"].as_str() {
        return e.to_owned();
    }
    let result = &item["result"];
    let text = text_of(&result["content"]);
    if text.is_empty() && !result["structuredContent"].is_null() {
        return result["structuredContent"].to_string();
    }
    text
}

/// The resource an MCP app tool names (T3's `codexMcpAppResourceUri`).
fn app_uri(item: &Value) -> Option<String> {
    [
        &item["mcpAppUi"]["resourceUri"],
        &item["mcpAppResourceUri"],
        &item["appContext"]["resourceUri"],
    ]
    .iter()
    .filter_map(|v| v.as_str())
    .find(|u| u.starts_with("ui://"))
    .map(str::to_owned)
}

impl Translator {
    fn make(&self, kind: ItemKind, id: ItemId, at: Millis) -> Item {
        Item {
            id,
            thread_id: self.thread_id.clone(),
            turn_id: self.turn.clone().unwrap_or_default(),
            kind,
            created_at: at,
        }
    }

    /// An item of the thread, or of its subagent thread `child`.
    fn on_item(
        &mut self,
        item: &Value,
        done: bool,
        child: Option<&str>,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        if item["type"] == "userMessage"
            && let Some(client_id) = item["clientId"].as_str()
        {
            self.recorded(client_id);
        }
        let Some(native) = item["id"].as_str() else {
            return;
        };
        let status = item["status"].as_str().unwrap_or_default();
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage"
                if item["delivery"] == "async"
                    && item["questions"].as_array().is_some_and(|q| !q.is_empty()) =>
            {
                self.asides.insert(native.to_owned());
                if done {
                    // A subagent whose parent has no turn to ask on: at least what it says.
                    let asked = self.async_question(native, item, now).unwrap_or_else(|| {
                        let text = item["text"].as_str().unwrap_or_default().to_owned();
                        let (id, at) = self.slot(native, now);
                        self.item(ItemKind::AssistantText { text }, id, at)
                    });
                    out.push(asked);
                }
            }
            "agentMessage" if done => {
                let text = item["text"].as_str().unwrap_or_default();
                let streamed = self.texts.remove(native).unwrap_or_default();
                let text = if text.is_empty() {
                    streamed
                } else {
                    text.to_owned()
                };
                if text.trim().is_empty() {
                    return;
                }
                let (id, at) = self.slot(native, now);
                out.push(self.item(ItemKind::AssistantText { text }, id, at));
            }
            "reasoning" if done => {
                let joined = |key: &str| {
                    item[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n")
                };
                let summary = joined("summary");
                let text = if summary.is_empty() {
                    joined("content")
                } else {
                    summary
                };
                if text.is_empty() {
                    return;
                }
                let (id, at) = self.slot(native, now);
                out.push(self.item(ItemKind::Reasoning { text }, id, at));
            }
            "plan" if done => {
                let text = item["text"].as_str().unwrap_or_default();
                if text.trim().is_empty() {
                    return;
                }
                let (id, at) = self.slot(native, now);
                out.push(self.item(
                    ItemKind::ProposedPlan {
                        markdown: text.to_owned(),
                    },
                    id,
                    at,
                ));
            }
            "contextCompaction" => {
                let (id, at) = self.slot(native, now);
                let context = self.context;
                let c = self.compaction.get_or_insert_with(|| Compacting {
                    id: id.clone(),
                    at,
                    before: (context > 0).then_some(context),
                    after: None,
                    done: false,
                });
                c.done = done;
                self.compacted |= done;
                let (before, after) = (c.before, c.after);
                // The context size after it arrives with a token count: before the row is done
                // or after it.
                if after.is_some() && done {
                    self.compaction = None;
                }
                out.push(self.item(
                    ItemKind::Compaction {
                        before,
                        after,
                        running: !done,
                        failed: None,
                        stopped: false,
                    },
                    id,
                    at,
                ));
            }
            "commandExecution" => {
                let (id, at) = self.slot(native, now);
                out.push(self.item(command_kind(item, done), id, at));
            }
            "fileChange" => {
                let finished = done || status != "inProgress";
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                self.changes.insert(native.to_owned(), json!(changes));
                let summary: Vec<String> = changes
                    .iter()
                    .map(|c| {
                        format!(
                            "{} {}",
                            c["kind"]["type"].as_str().unwrap_or("update"),
                            c["path"].as_str().unwrap_or_default()
                        )
                    })
                    .collect();
                let (id, at) = self.slot(native, now);
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name: "Edit".into(),
                        input: json!({
                            "file_path": changes.first().map(|c| c["path"].clone()).unwrap_or(Value::Null),
                            "changes": changes.iter().map(|c| json!({
                                "path": c["path"], "kind": c["kind"]["type"] })).collect::<Vec<_>>(),
                        }),
                        output: finished.then(|| summary.join("\n")),
                        is_error: matches!(status, "failed" | "declined"),
                    },
                    id,
                    at,
                ));
                if done {
                    self.changes.remove(native);
                }
            }
            "mcpToolCall" => {
                let (server, tool) = (
                    item["server"].as_str().unwrap_or_default(),
                    item["tool"].as_str().unwrap_or_default(),
                );
                let finished = done || status != "inProgress";
                let failed = status == "failed"
                    || item["result"]["isError"] == true
                    || !item["error"].is_null();
                let (id, at) = self.slot(native, now);
                let kind = ItemKind::ToolCall {
                    call_id: native.to_owned(),
                    // T3's own name for a Codex MCP tool; MCP apps are matched by it.
                    name: format!("{server}.{tool}"),
                    input: item["arguments"].clone(),
                    output: finished.then(|| {
                        mcp_output(item) + &crate::tool_images::hung_on(&item["result"]["content"])
                    }),
                    is_error: failed,
                };
                let made = self.make(kind, id, at);
                out.push(Action::Out(SessionOutput::Item(made.clone())));
                if done
                    && !failed
                    && let Some(uri) = app_uri(item)
                {
                    out.push(Action::CaptureApp {
                        item: made,
                        server: server.to_owned(),
                        tool: tool.to_owned(),
                        uri,
                        result: item["result"].clone(),
                    });
                }
            }
            "dynamicToolCall" => {
                let finished = done || status != "inProgress";
                let failed = status == "failed" || item["success"] == false;
                let (id, at) = self.slot(native, now);
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name: item["tool"].as_str().unwrap_or("tool").to_owned(),
                        input: item["arguments"].clone(),
                        output: finished.then(|| {
                            text_of(&item["contentItems"])
                                + &crate::tool_images::hung_on(&item["contentItems"])
                        }),
                        is_error: failed,
                    },
                    id,
                    at,
                ));
            }
            "webSearch" => {
                let query = item["query"]
                    .as_str()
                    .filter(|q| !q.is_empty())
                    .or_else(|| item["action"]["query"].as_str())
                    .unwrap_or_default();
                let (id, at) = self.slot(native, now);
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name: "WebSearch".into(),
                        input: json!({ "query": query }),
                        output: done.then(|| query.to_owned()),
                        is_error: false,
                    },
                    id,
                    at,
                ));
            }
            "imageView" if done => {
                let (id, at) = self.slot(native, now);
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name: "view_image".into(),
                        input: json!({ "path": item["path"] }),
                        output: Some(String::new()),
                        is_error: false,
                    },
                    id,
                    at,
                ));
            }
            "collabAgentToolCall" => {
                let (id, at) = self.slot(native, now);
                let tool = item["tool"].as_str().unwrap_or("call");
                // The timeline knows `spawn_agent` as a subagent row, which opens the child thread.
                let name = if tool == "spawnAgent" {
                    "spawn_agent".to_owned()
                } else {
                    format!("agent.{tool}")
                };
                let description = item["prompt"]
                    .as_str()
                    .and_then(|p| p.lines().find(|l| !l.trim().is_empty()))
                    .unwrap_or_default();
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name,
                        input: json!({ "prompt": item["prompt"], "model": item["model"],
                                       "description": description }),
                        output: (done || status == "completed").then(String::new),
                        is_error: status == "failed",
                    },
                    id,
                    at,
                ));
                self.on_collab(item, child, now, out);
            }
            "subAgentActivity" => self.on_activity(item, child, now, out),
            "imageGeneration" => {
                let failed = status == "failed" || !item["failure"].is_null();
                let finished = done || status != "inProgress" && !status.is_empty();
                let saved = item["savedPath"].as_str().filter(|p| !p.trim().is_empty());
                let output = finished.then(|| {
                    if failed {
                        item["failure"]
                            .as_str()
                            .unwrap_or("Image generation failed.")
                            .to_owned()
                    } else if status == "cancelled" {
                        "Cancelled.".to_owned()
                    } else {
                        saved.unwrap_or_default().to_owned()
                    }
                });
                let (id, at) = self.slot(native, now);
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name: "image_gen.imagegen".into(),
                        input: json!({
                            "prompt": item["revisedPrompt"],
                            "transparent_background": item["transparentBackground"],
                            "savedPath": saved,
                        }),
                        output,
                        is_error: failed,
                    },
                    id,
                    at,
                ));
            }
            _ => {}
        }
    }

    /// A `collabAgentToolCall`: a spawned thread becomes a provider subagent of this one, and
    /// the call's states close the ones that ended.
    fn on_collab(
        &mut self,
        item: &Value,
        parent: Option<&str>,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        if item["tool"] == "spawnAgent" {
            let call = item["id"].as_str().unwrap_or_default();
            for (n, thread) in item["receiverThreadIds"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(thread) = thread.as_str() else {
                    continue;
                };
                if self.children.contains_key(thread) {
                    continue;
                }
                let call = if n == 0 {
                    call.to_owned()
                } else {
                    format!("{call}:{thread}")
                };
                let prompt = item["prompt"].as_str().unwrap_or_default();
                let title = prompt.lines().next().unwrap_or_default();
                self.register_child(thread, call, title, prompt, parent, now, out);
            }
        }
        for (thread, state) in item["agentsStates"].as_object().into_iter().flatten() {
            let status = match state["status"].as_str() {
                Some("completed") => TurnStatus::Completed,
                Some("interrupted") => TurnStatus::Interrupted,
                Some("errored" | "notFound") => TurnStatus::Failed {
                    message: state["message"]
                        .as_str()
                        .unwrap_or("The subagent failed.")
                        .to_owned(),
                },
                Some("shutdown") => TurnStatus::Interrupted,
                _ => continue,
            };
            let message = state["message"].as_str().map(str::to_owned);
            self.finish_child(thread, status, message, out);
        }
    }

    /// A subagent of Codex's second multi-agent protocol (`subAgentActivity`): the item names
    /// its thread and its path in the tree of agents.
    fn on_activity(
        &mut self,
        item: &Value,
        parent: Option<&str>,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        let (Some(call), Some(thread)) = (item["id"].as_str(), item["agentThreadId"].as_str())
        else {
            return;
        };
        let known = self.children.contains_key(thread);
        match item["kind"].as_str() {
            // A child can message its root, which is never one of its subagents.
            Some("started" | "interacted")
                if !known && Some(thread) != self.native_thread.as_deref() =>
            {
                let path = item["agentPath"].as_str().unwrap_or_default();
                let (id, at) = self.slot(call, now);
                out.push(self.item(
                    ItemKind::ToolCall {
                        call_id: call.to_owned(),
                        name: "spawn_agent".into(),
                        input: json!({ "description": path }),
                        output: Some(String::new()),
                        is_error: false,
                    },
                    id,
                    at,
                ));
                self.register_child(thread, call.to_owned(), path, "", parent, now, out);
            }
            Some("completed") => self.finish_child(thread, TurnStatus::Completed, None, out),
            Some("interrupted") => self.finish_child(thread, TurnStatus::Interrupted, None, out),
            _ => {}
        }
    }

    /// A thread turned out to be a subagent's: it gets a thread of its own here, and what it did
    /// before it was named.
    #[expect(clippy::too_many_arguments, reason = "one caller per protocol")]
    fn register_child(
        &mut self,
        thread: &str,
        call: String,
        title: &str,
        prompt: &str,
        parent: Option<&str>,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        self.children.insert(
            thread.to_owned(),
            Subagent {
                call,
                title: title.to_owned(),
                parent: parent.map(str::to_owned),
                ..Default::default()
            },
        );
        self.start_child(thread, prompt, out);
        for early in self.strays.remove(thread).unwrap_or_default() {
            let method = early["method"].as_str().unwrap_or_default();
            out.extend(match early.get("id") {
                Some(rpc) => self.on_server_request(rpc.clone(), method, &early["params"], now),
                None => self.on_notification(method, &early["params"], now),
            });
        }
    }

    fn start_child(&mut self, thread: &str, prompt: &str, out: &mut Vec<Action>) {
        let Some(child) = self.children.get(thread) else {
            return;
        };
        let parent = child.parent.as_ref().and_then(|p| self.children.get(p));
        out.push(Action::Out(SessionOutput::Subagent {
            tool_use_id: child.call.clone(),
            event: super::SubagentEvent::Started {
                title: child.title.clone(),
                prompt: prompt.to_owned(),
                prompt_item: ItemId::new(),
                native_id: Some(thread.to_owned()),
                parent: parent.map(|p| p.call.clone()),
            },
        }));
    }

    /// Keeps a message of a thread nobody has named yet, while an item can still name it.
    fn keep_stray(&mut self, message: Value) -> bool {
        let params = &message["params"];
        let Some(thread) = params["threadId"]
            .as_str()
            .or_else(|| params["conversationId"].as_str())
            .filter(|t| Some(*t) != self.native_thread.as_deref())
            .map(str::to_owned)
        else {
            return false;
        };
        if self.turn.is_none() || self.children.contains_key(&thread) {
            return false;
        }
        let kept = self.strays.entry(thread).or_default();
        if kept.len() == MAX_STRAYS {
            return false;
        }
        kept.push(message);
        true
    }

    /// The turn is over, so nothing names these threads any more: their requests are refused.
    fn drop_strays(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.strays)
            .into_values()
            .flatten()
            .filter_map(|m| Some(Self::refuse(m.get("id")?, m["method"].as_str()?)))
            .collect()
    }

    fn finish_child(
        &mut self,
        thread: &str,
        status: TurnStatus,
        result: Option<String>,
        out: &mut Vec<Action>,
    ) {
        let Some(child) = self.children.get_mut(thread) else {
            return;
        };
        if std::mem::replace(&mut child.done, true) {
            return;
        }
        let result = result.or_else(|| child.last.clone());
        let call = child.call.clone();
        let news = (self.turn.is_none()
            && self.last_completed
            && child.parent.is_none()
            && !child.stopped)
            .then(|| subagent_news(&child.title, &status, result.as_deref()))
            .flatten();
        // What it asked is moot.
        let moot: Vec<String> = self
            .requests
            .iter()
            .filter(|(_, asked)| asked.child.as_deref() == Some(thread))
            .map(|(key, _)| key.clone())
            .collect();
        for native_id in moot {
            self.requests.remove(&native_id);
            out.push(Action::Out(SessionOutput::RequestClosed { native_id }));
        }
        out.push(Action::Out(SessionOutput::Subagent {
            tool_use_id: call,
            event: super::SubagentEvent::Finished { status, result },
        }));
        // Codex does not wake a thread whose turn is over, which would leave the result unread
        // (T3). A subagent's own subagents report to it.
        out.extend(news.map(Action::Out));
    }

    /// A notification of a subagent's thread: its items go to the subagent, and its turn ends it.
    fn on_child(
        &mut self,
        thread: &str,
        method: &str,
        p: &Value,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        // Its commands can end after it; only Stop still needs to know them.
        if method == "item/completed"
            && let Some(native) = p["item"]["id"].as_str()
        {
            self.commands.remove(&format!("{thread}/{native}"));
        }
        if method == "turn/started" {
            let Some(child) = self.children.get_mut(thread) else {
                return;
            };
            child.turn = p["turn"]["id"].as_str().map(str::to_owned);
            child.turns += 1;
            if self.interrupting || child.stopped {
                child.stopped = true;
                if let Some(turn) = child.turn.clone() {
                    out.push(self.interrupt_native(thread, &turn));
                }
                return;
            }
            // Its agent was given more to do: the thread goes on with another turn.
            if std::mem::take(&mut child.done) {
                child.last = None;
                child.plan = None;
                self.start_child(thread, "", out);
            }
            return;
        }
        if self.children.get(thread).is_none_or(|c| c.done) {
            return;
        }
        match method {
            "turn/plan/updated" => {
                let Some(child) = self.children.get_mut(thread) else {
                    return;
                };
                let (id, created_at, kind) = plan_row(&mut child.plan, p, now);
                out.push(Action::Out(SessionOutput::Subagent {
                    tool_use_id: child.call.clone(),
                    event: super::SubagentEvent::Item {
                        id,
                        kind,
                        created_at,
                    },
                }));
            }
            // Its context is not the one the meter and the compaction row count.
            "item/started" | "item/completed" if p["item"]["type"] == "contextCompaction" => {}
            "item/completed" if p["item"]["type"] == "userMessage" => {
                let text = text_of(&p["item"]["content"]);
                if let Some(child) = self.children.get(thread).filter(|c| c.turns > 1)
                    && !text.trim().is_empty()
                {
                    out.push(Action::Out(SessionOutput::Subagent {
                        tool_use_id: child.call.clone(),
                        event: super::SubagentEvent::Item {
                            id: ItemId::new(),
                            kind: ItemKind::UserMessage { text },
                            created_at: now,
                        },
                    }));
                }
            }
            "item/started" | "item/completed" => {
                let mut item = p["item"].clone();
                let Some(native) = item["id"].as_str().map(|n| format!("{thread}/{n}")) else {
                    return;
                };
                item["id"] = json!(native);
                let mut inner = Vec::new();
                self.on_item(
                    &item,
                    method == "item/completed",
                    Some(thread),
                    now,
                    &mut inner,
                );
                self.track_command(
                    &item,
                    &p["turnId"],
                    Some(thread),
                    method == "item/completed",
                );
                for action in inner {
                    let made = match action {
                        Action::Out(SessionOutput::Item(made)) => made,
                        // A subagent of its own, and what that one asks.
                        Action::Out(
                            SessionOutput::Subagent { .. }
                            | SessionOutput::Request(_)
                            | SessionOutput::RequestClosed { .. },
                        )
                        | Action::Write(_) => {
                            out.push(action);
                            continue;
                        }
                        _ => continue,
                    };
                    if let (ItemKind::AssistantText { text }, Some(child)) =
                        (&made.kind, self.children.get_mut(thread))
                    {
                        child.last = Some(text.clone());
                    }
                    let call = self.children.get(thread).map(|c| c.call.clone());
                    out.push(Action::Out(SessionOutput::Subagent {
                        tool_use_id: call.unwrap_or_default(),
                        event: super::SubagentEvent::Item {
                            id: made.id,
                            kind: made.kind,
                            created_at: made.created_at,
                        },
                    }));
                }
            }
            "item/agentMessage/delta" => {
                if let (Some(native), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str()) {
                    self.texts
                        .entry(format!("{thread}/{native}"))
                        .or_default()
                        .push_str(delta);
                }
            }
            // Not the end of an earlier turn, told late.
            "turn/completed"
                if self.children.get(thread).is_some_and(|c| {
                    c.turn.is_none() || c.turn.as_deref() == p["turn"]["id"].as_str()
                }) =>
            {
                let status = match p["turn"]["status"].as_str() {
                    Some("interrupted") => TurnStatus::Interrupted,
                    Some("failed") => TurnStatus::Failed {
                        message: p["turn"]["error"]["message"]
                            .as_str()
                            .unwrap_or("The subagent failed.")
                            .to_owned(),
                    },
                    _ => TurnStatus::Completed,
                };
                self.finish_child(thread, status, None, out);
            }
            _ => {}
        }
    }

    // ---- requests of the server ----

    /// What a request the session cannot show answers.
    fn refuse(rpc: &Value, method: &str) -> Action {
        let result = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({ "decision": "cancel" })
            }
            "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
            "mcpServer/elicitation/request" => json!({ "action": "cancel" }),
            "item/tool/requestUserInput" => json!({ "answers": {} }),
            "execCommandApproval" | "applyPatchApproval" => json!({ "decision": "abort" }),
            _ => {
                return Action::Write(json!({ "id": rpc,
                    "error": { "code": -32601, "message": format!("Unhandled request: {method}") } }));
            }
        };
        Action::Write(json!({ "id": rpc, "result": result }))
    }

    /// Shows a request, on the running turn also when a subagent asks: its own thread is out of
    /// sight. An approval says which subagent it is for.
    fn ask(
        &mut self,
        child: Option<String>,
        mut kind: RequestKind,
        served: Served,
        rpc: &Value,
        now: Millis,
    ) -> Vec<Action> {
        let native_id = rpc.to_string();
        if let RequestKind::ToolApproval { input, .. } = &mut kind
            && let Some(child) = child.as_ref().and_then(|c| self.children.get(c))
        {
            input["subagent"] = json!(child.title);
        }
        let on_turn = self.turn.clone().map(|turn_id| {
            Action::Out(SessionOutput::Request(Request {
                id: RequestId::new(),
                thread_id: self.thread_id.clone(),
                turn_id,
                native_id: native_id.clone(),
                kind: kind.clone(),
                decision: None,
                created_at: now,
            }))
        });
        let asked = Asked {
            served,
            child,
            kind,
        };
        let shown = on_turn.or_else(|| self.ask_on_child(&native_id, &asked, now));
        self.requests.insert(native_id, asked);
        shown.into_iter().collect()
    }

    /// Questions the agent asks and goes on without: the answer is a message to it. A subagent
    /// takes no messages, so its parent hears the answer.
    fn async_question(&self, native: &str, item: &Value, now: Millis) -> Option<Action> {
        let questions = item["questions"]
            .as_array()?
            .iter()
            .map(|q| Question {
                question: q["title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Choose an answer.")
                    .to_owned(),
                header: "Question".to_owned(),
                options: q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|label| QuestionOption {
                        label: label.to_owned(),
                        description: String::new(),
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        Some(Action::Out(SessionOutput::Request(Request {
            id: RequestId::new(),
            thread_id: self.thread_id.clone(),
            turn_id: self.turn.clone()?,
            native_id: format!("{}{native}", Request::BY_MESSAGE),
            kind: RequestKind::Questions { questions },
            decision: None,
            created_at: now,
        })))
    }

    /// A subagent's request on its own thread, when the parent has no turn to show it on.
    fn ask_on_child(&self, native_id: &str, asked: &Asked, now: Millis) -> Option<Action> {
        let child = self.children.get(asked.child.as_ref()?)?;
        Some(Action::Out(SessionOutput::Subagent {
            tool_use_id: child.call.clone(),
            event: super::SubagentEvent::Request {
                native_id: native_id.to_owned(),
                kind: asked.kind.clone(),
                created_at: now,
            },
        }))
    }

    fn on_server_request(
        &mut self,
        rpc: Value,
        method: &str,
        p: &Value,
        now: Millis,
    ) -> Vec<Action> {
        let thread = p["threadId"]
            .as_str()
            .or_else(|| p["conversationId"].as_str());
        let child = thread
            .filter(|t| self.children.get(*t).is_some_and(|c| !c.done))
            .map(str::to_owned);
        if child.is_none() && (self.turn.is_none() || thread != self.native_thread.as_deref()) {
            if self.keep_stray(json!({ "id": rpc, "method": method, "params": p })) {
                return vec![];
            }
            return vec![Self::refuse(&rpc, method)];
        }
        match method {
            "item/commandExecution/requestApproval" => {
                // Full access answers itself, as in T3: Codex still asks before commands it deems
                // dangerous, and managed-network asks enforce the user's allowlist.
                if self.mode == PermissionMode::FullAccess
                    && p["networkApprovalContext"].is_null()
                    && p["proposedNetworkPolicyAmendments"]
                        .as_array()
                        .is_none_or(Vec::is_empty)
                {
                    return vec![Action::Write(
                        json!({ "id": rpc, "result": { "decision": "accept" } }),
                    )];
                }
                let kind = RequestKind::ToolApproval {
                    tool_name: "Bash".into(),
                    input: json!({
                        "command": p["command"], "cwd": p["cwd"], "reason": p["reason"],
                        "prompt": wire::command_prompt(p),
                    }),
                    session_grant: true,
                };
                self.ask(child, kind, Served::Command(rpc.clone()), &rpc, now)
            }
            "item/fileChange/requestApproval" => {
                let changes = p["itemId"]
                    .as_str()
                    .map(|i| match &child {
                        Some(thread) => format!("{thread}/{i}"),
                        None => i.to_owned(),
                    })
                    .and_then(|i| self.changes.get(&i))
                    .cloned()
                    .unwrap_or(Value::Null);
                let first = changes[0]["path"].clone();
                let kind = RequestKind::ToolApproval {
                    tool_name: "Edit".into(),
                    input: json!({
                        "file_path": first, "reason": p["reason"], "grantRoot": p["grantRoot"],
                        "changes": changes.as_array().map(|c| c.iter().map(|c| json!({
                            "path": c["path"], "kind": c["kind"]["type"] })).collect::<Vec<_>>()),
                    }),
                    session_grant: true,
                };
                self.ask(child, kind, Served::FileChange(rpc.clone()), &rpc, now)
            }
            "item/permissions/requestApproval" => {
                let kind = RequestKind::ToolApproval {
                    tool_name: "Permissions".into(),
                    input: json!({
                        "reason": p["reason"],
                        "permissions": wire::permissions_prompt(&p["permissions"]),
                    }),
                    session_grant: true,
                };
                let served = Served::Permissions(rpc.clone(), p["permissions"].clone());
                self.ask(child, kind, served, &rpc, now)
            }
            "mcpServer/elicitation/request" => {
                let params = p.clone();
                // Full access takes the answer a form can give itself.
                if self.mode == PermissionMode::FullAccess {
                    let result = wire::elicitation_response(&params, &RequestDecision::Allow);
                    return vec![Action::Write(json!({ "id": rpc, "result": result }))];
                }
                // A link cannot be answered by Ochre: cancel it, leaving no saved decision.
                if p["mode"] == "url" {
                    return vec![Self::refuse(&rpc, method)];
                }
                let kind = RequestKind::ToolApproval {
                    tool_name: format!("mcp:{}", wire::elicitation_app(&params)),
                    input: json!({ "message": p["message"], "server": p["serverName"] }),
                    session_grant: wire::elicitation_offers_session(&params),
                };
                self.ask(
                    child,
                    kind,
                    Served::Elicitation(rpc.clone(), params),
                    &rpc,
                    now,
                )
            }
            "item/tool/requestUserInput" => {
                let mut ids = Vec::new();
                let questions: Vec<Question> = p["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(n, q)| {
                        let text = q["question"]
                            .as_str()
                            .filter(|t| !t.is_empty())
                            .unwrap_or("Choose an answer.")
                            .to_owned();
                        ids.push((
                            text.clone(),
                            q["id"]
                                .as_str()
                                .map_or_else(|| format!("question-{}", n + 1), str::to_owned),
                        ));
                        Question {
                            question: text,
                            header: q["header"]
                                .as_str()
                                .filter(|h| !h.is_empty())
                                .unwrap_or("Question")
                                .to_owned(),
                            options: q["options"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|o| QuestionOption {
                                    label: o["label"].as_str().unwrap_or_default().to_owned(),
                                    description: o["description"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                                .collect(),
                            multi_select: false,
                            initial_answer: None,
                            min_selections: None,
                        }
                    })
                    .collect();
                self.ask(
                    child,
                    RequestKind::Questions { questions },
                    Served::Input(rpc.clone(), ids),
                    &rpc,
                    now,
                )
            }
            "execCommandApproval" => {
                let command = p["command"].as_array().map(|c| {
                    c.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                });
                let kind = RequestKind::ToolApproval {
                    tool_name: "Bash".into(),
                    input: json!({ "command": command, "cwd": p["cwd"], "reason": p["reason"] }),
                    session_grant: true,
                };
                self.ask(child, kind, Served::Legacy(rpc.clone()), &rpc, now)
            }
            "applyPatchApproval" => {
                let paths: Vec<&String> = p["fileChanges"]
                    .as_object()
                    .map(|c| c.keys().collect())
                    .unwrap_or_default();
                let kind = RequestKind::ToolApproval {
                    tool_name: "Edit".into(),
                    input: json!({ "file_path": paths.first(), "reason": p["reason"] }),
                    session_grant: true,
                };
                self.ask(child, kind, Served::Legacy(rpc.clone()), &rpc, now)
            }
            _ => vec![Self::refuse(&rpc, method)],
        }
    }

    /// The user's answer to a request.
    pub fn answer(&mut self, native_id: &str, decision: &RequestDecision) -> Vec<Action> {
        let Some(asked) = self.requests.remove(native_id) else {
            return vec![];
        };
        let session = matches!(decision, RequestDecision::AllowSession);
        let allow = session || matches!(decision, RequestDecision::Allow);
        let (rpc, result) = match asked.served {
            Served::Command(rpc) | Served::FileChange(rpc) => (
                rpc,
                json!({ "decision": match (allow, session) {
                    (true, true) => "acceptForSession",
                    (true, false) => "accept",
                    _ => "decline",
                } }),
            ),
            Served::Permissions(rpc, permissions) => (
                rpc,
                if allow {
                    json!({ "permissions": permissions, "scope": if session { "session" } else { "turn" } })
                } else {
                    json!({ "permissions": {}, "scope": "turn" })
                },
            ),
            Served::Elicitation(rpc, params) => {
                (rpc, wire::elicitation_response(&params, decision))
            }
            Served::Input(rpc, ids) => {
                let mut answers = serde_json::Map::new();
                if let RequestDecision::Answer { answers: given } = decision {
                    for (text, id) in ids {
                        if let Some(answer) = given.get(&text) {
                            answers.insert(id, json!({ "answers": [answer] }));
                        }
                    }
                }
                (rpc, json!({ "answers": answers }))
            }
            Served::Legacy(rpc) => (
                rpc,
                json!({ "decision": match (allow, session) {
                    (true, true) => "approved_for_session",
                    (true, false) => "approved",
                    _ => "denied",
                } }),
            ),
        };
        vec![Action::Write(json!({ "id": rpc, "result": result }))]
    }
}

// ---- the process ----

pub fn spawn(
    config: SessionConfig,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> mpsc::UnboundedSender<SessionInput> {
    let (tx, rx) = mpsc::unbounded_channel();
    // A weak sender: the session ends when its owner lets go of the strong one.
    tokio::spawn(run(config, rx, tx.downgrade(), out));
    tx
}

struct Proc {
    /// Dropped before `child`.
    _tree: crate::process::TreeGuard,
    child: Child,
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stderr_tail: std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
}

fn start(config: &SessionConfig) -> std::io::Result<Proc> {
    let mut cmd = Command::new(&config.binary);
    cmd.args(wire::app_server_args(&config.extra_args))
        .envs(config.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(&config.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.tie();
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
            tracing::debug!(%line, "codex stderr");
            if let Ok(mut t) = tail.lock() {
                if t.len() == 20 {
                    t.pop_front();
                }
                t.push_back(line);
            }
        }
    });
    Ok(Proc {
        _tree: crate::process::TreeGuard::new(&child),
        child,
        stdin,
        lines: BufReader::new(stdout).lines(),
        stderr_tail,
    })
}

/// A message as Codex's input: its text with attachments named, and images inline as data URLs.
/// The extra context entries of the turn (what MCP apps told the agent, Ochre's own tools, the
/// thread's other folders) go in `additionalContext`.
fn user_input(config: &SessionConfig, text: &str) -> (Vec<Value>, Value) {
    let text = wire::skill_mentions(text);
    let expanded = super::attachments::expand(&text, &config.attachments, true);
    let mut input = Vec::new();
    if !expanded.text.is_empty() {
        input.push(json!({ "type": "text", "text": expanded.text }));
    }
    for (media, data) in expanded.images {
        input.push(json!({ "type": "image", "url": format!("data:{media};base64,{data}") }));
    }
    let mut context = serde_json::Map::new();
    if let Some(ochre) = &config.tools.ochre {
        context.insert(
            "ochre".into(),
            json!({ "kind": "application", "value": ochre.instructions(true) }),
        );
    }
    let folders: Vec<String> = config
        .folders
        .iter()
        .chain(&config.extra_roots)
        .map(|f| f.display().to_string())
        .collect();
    if !folders.is_empty() {
        context.insert(
            "ochre_workspace".into(),
            json!({ "kind": "application",
                    "value": format!("This thread also works in these folders: {}", folders.join(", ")) }),
        );
    }
    // MCP-written app context must be quoted user input, not developer instructions.
    for note in config.app_context.notes() {
        context.insert(note.key, json!({ "kind": "untrusted", "value": note.text }));
    }
    (input, Value::Object(context))
}

struct Session {
    config: SessionConfig,
    tr: Translator,
    proc: Option<Proc>,
    connection: super::network_watch::Connection,
    queue: VecDeque<(TurnId, String)>,
    controls: HashMap<i64, tokio::sync::oneshot::Sender<Result<Value, String>>>,
    hold: Option<tokio::time::Instant>,
    deadline: Option<tokio::time::Instant>,
    own: mpsc::WeakUnboundedSender<SessionInput>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
}

/// How long Codex has to answer `initialize` and open the thread.
const HANDSHAKE: std::time::Duration = std::time::Duration::from_secs(90);

impl Session {
    fn send(&self, o: SessionOutput) {
        let _ = self.out.send((self.config.thread_id.clone(), o));
    }

    async fn write(&mut self, v: &Value) {
        let Some(p) = self.proc.as_mut() else {
            return;
        };
        let mut line = v.to_string();
        line.push('\n');
        let ok = p.stdin.write_all(line.as_bytes()).await.is_ok() && p.stdin.flush().await.is_ok();
        if !ok {
            self.proc = None;
        }
    }

    fn fail_all(&mut self, message: String) {
        let current = self.tr.current_turn().cloned();
        let queued: Vec<TurnId> = self.queue.drain(..).map(|(t, _)| t).collect();
        let status = TurnStatus::Failed { message };
        if let Some(turn_id) = &current
            && let Some(Action::Out(unread)) = self.tr.unread(turn_id, &status)
        {
            self.send(unread);
        }
        for turn_id in current.into_iter().chain(queued) {
            self.send(SessionOutput::TurnFinished {
                turn_id,
                status: status.clone(),
            });
        }
        self.end_children(&status);
        self.tr.reset_session();
        self.tr.turn = None;
        self.hold = None;
    }

    fn end_children(&mut self, status: &TurnStatus) {
        for action in self.tr.end_children(status) {
            if let Action::Out(out) = action {
                self.send(out);
            }
        }
    }

    async fn apply(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Write(v) => self.write(&v).await,
                Action::Hold => self.hold = Some(tokio::time::Instant::now() + GOAL_GRACE),
                Action::ControlReply { key, result } => {
                    if let Some(reply) = self.controls.remove(&key) {
                        let _ = reply.send(result);
                    }
                }
                Action::CaptureApp {
                    item,
                    server,
                    tool,
                    uri,
                    result,
                } => {
                    let (own, out, attachments) = (
                        self.own.clone(),
                        self.out.clone(),
                        self.config.attachments.clone(),
                    );
                    tokio::spawn(async move {
                        let thread = item.thread_id.clone();
                        let Some(control) = own.upgrade() else {
                            return;
                        };
                        if let Some(captured) = crate::mcp_app::codex::capture(
                            &control,
                            &attachments,
                            &thread,
                            &item,
                            &crate::mcp_app::codex::Call {
                                server: &server,
                                tool: &tool,
                                uri: &uri,
                            },
                            &result,
                        )
                        .await
                        {
                            let _ = out.send((thread, SessionOutput::Item(captured)));
                        }
                    });
                }
                Action::Out(SessionOutput::TurnFinished { turn_id, status }) => {
                    self.send(SessionOutput::TurnFinished {
                        turn_id: turn_id.clone(),
                        status,
                    });
                    let thread_id = self.config.thread_id.clone();
                    if let Some(checkpoint) = self
                        .config
                        .checkpoint(&thread_id, &turn_id, CheckpointPhase::After)
                        .await
                    {
                        self.send(SessionOutput::Checkpoint {
                            turn_id: turn_id.clone(),
                            phase: CheckpointPhase::After,
                            checkpoint,
                        });
                    }
                    let (out, id) = (self.out.clone(), thread_id.clone());
                    self.config
                        .folder_checkpoints(
                            &thread_id,
                            &turn_id,
                            CheckpointPhase::After,
                            &move |o| {
                                let _ = out.send((id.clone(), o));
                            },
                        )
                        .await;
                }
                Action::Out(SessionOutput::WakeTurn(turn_id)) => {
                    self.send(SessionOutput::WakeTurn(turn_id.clone()));
                    let thread_id = self.config.thread_id.clone();
                    if let Some(checkpoint) = self
                        .config
                        .checkpoint(&thread_id, &turn_id, CheckpointPhase::Before)
                        .await
                    {
                        self.send(SessionOutput::Checkpoint {
                            turn_id,
                            phase: CheckpointPhase::Before,
                            checkpoint,
                        });
                    }
                }
                Action::Out(o) => self.send(o),
            }
        }
        if !self.tr.holding() {
            self.hold = None;
        }
    }

    /// Ends an idle process; the next one resumes the thread.
    async fn close(&mut self) {
        for (_, reply) in self.controls.drain() {
            let _ = reply.send(Err("Codex exited.".to_owned()));
        }
        if let Some(mut p) = self.proc.take() {
            let limit = std::time::Duration::from_secs(5);
            let _ = tokio::time::timeout(limit, crate::process::end(&mut p.child)).await;
        }
        self.tr.reset_session();
    }

    /// Starts the process and its handshake.
    async fn open(&mut self) {
        self.connection.opened();
        match start(&self.config) {
            Ok(p) => {
                self.proc = Some(p);
                self.tr.reset_session();
                let begin = self.tr.begin();
                self.deadline = Some(tokio::time::Instant::now() + HANDSHAKE);
                self.write(&begin).await;
            }
            Err(e) => {
                let message = format!(
                    "Could not start Codex ({}): {e}",
                    self.config.binary.display()
                );
                self.fail_all(message);
            }
        }
    }

    async fn start_turn(&mut self, turn_id: TurnId, text: String) {
        let thread_id = self.config.thread_id.clone();
        if let Some(checkpoint) = self
            .config
            .checkpoint(&thread_id, &turn_id, CheckpointPhase::Before)
            .await
        {
            self.send(SessionOutput::Checkpoint {
                turn_id: turn_id.clone(),
                phase: CheckpointPhase::Before,
                checkpoint,
            });
        }
        let out = self.out.clone();
        let id = thread_id.clone();
        self.config
            .folder_checkpoints(&thread_id, &turn_id, CheckpointPhase::Before, &move |o| {
                let _ = out.send((id.clone(), o));
            })
            .await;
        let (input, context) = user_input(&self.config, &text);
        let actions = self.tr.prompt(turn_id.clone(), &text, input, context);
        self.send(SessionOutput::TurnStarted(turn_id));
        self.apply(actions).await;
    }
}

async fn run(
    config: SessionConfig,
    mut rx: mpsc::UnboundedReceiver<SessionInput>,
    own: mpsc::WeakUnboundedSender<SessionInput>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) {
    let connection = super::network_watch::Connection::new(config.network.clone());
    let mut background = super::BackgroundWork::new(&out, &config.thread_id);
    let mut s = Session {
        tr: Translator::new(&config),
        config,
        proc: None,
        connection,
        queue: VecDeque::new(),
        controls: HashMap::new(),
        hold: None,
        deadline: None,
        own,
        out,
    };
    loop {
        background.is(s.tr.has_own_work());
        if s.tr.current_turn().is_none()
            && !s.queue.is_empty()
            && s.tr.ready()
            && s.proc.is_some()
            && s.connection.lost()
            && !s.tr.has_own_work()
        {
            tracing::info!(thread = %s.config.thread_id, "the network changed; starting codex again");
            s.close().await;
        }
        // Start the process (and the handshake) once a turn needs it.
        if s.tr.current_turn().is_none() && !s.queue.is_empty() && s.proc.is_none() {
            s.open().await;
        }
        // Start the next queued turn once the thread is open.
        if s.tr.current_turn().is_none()
            && s.tr.ready()
            && s.proc.is_some()
            && let Some((turn_id, text)) = s.queue.pop_front()
        {
            s.start_turn(turn_id, text).await;
            continue;
        }

        let line = async {
            match s.proc.as_mut() {
                Some(p) => p.lines.next_line().await,
                None => std::future::pending().await,
            }
        };
        let held = s.hold;
        let grace = async {
            match held {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let handshake = s.deadline.filter(|_| !s.tr.ready());
        let late = async {
            match handshake {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            input = rx.recv() => match input {
                None | Some(SessionInput::Stop) => break,
                Some(SessionInput::Tools(_) | SessionInput::Settings { .. }) => {}
                Some(SessionInput::Turn { turn_id, text, suggest }) => {
                    if !suggest {
                        s.tr.no_suggestion(turn_id.clone());
                    }
                    s.queue.push_back((turn_id, text));
                }
                Some(SessionInput::Interrupt { turn_id }) => {
                    s.queue.retain(|(t, _)| t != &turn_id);
                    if s.tr.current_turn() == Some(&turn_id) {
                        let actions = s.tr.interrupt();
                        s.apply(actions).await;
                    }
                }
                Some(SessionInput::StopBackground) => {
                    let actions = s.tr.stop_commands(None);
                    s.apply(actions).await;
                }
                Some(SessionInput::InterruptSubagent { tool_use_id }) => {
                    let actions = s.tr.interrupt_child(&tool_use_id);
                    s.apply(actions).await;
                }
                Some(SessionInput::Steer { turn_id, item_id, text, .. }) => {
                    if s.tr.current_turn() == Some(&turn_id) {
                        let (input, _) = user_input(&s.config, &text);
                        let actions = s.tr.steer(item_id, input);
                        s.apply(actions).await;
                    } else {
                        s.send(SessionOutput::SteersUnread {
                            turn_id,
                            item_ids: vec![item_id],
                            ended: None,
                        });
                    }
                }
                Some(SessionInput::Answer { native_id, decision }) => {
                    let actions = s.tr.answer(&native_id, &decision);
                    s.apply(actions).await;
                }
                Some(SessionInput::Control { request, reply }) => match s.tr.control(&request) {
                    Ok((key, action)) => {
                        s.controls.insert(key, reply);
                        s.apply(vec![action]).await;
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                },
            },
            () = grace => {
                let actions = s.tr.grace_elapsed();
                s.hold = None;
                s.apply(actions).await;
            }
            () = late => {
                s.proc = None;
                s.deadline = None;
                s.fail_all("Codex did not answer in time. Check that `codex app-server` runs.".into());
            }
            line = line => match line {
                Ok(Some(line)) => {
                    let actions = s.tr.on_line(&line, now_ms());
                    s.apply(actions).await;
                    if let Some(message) = s.tr.take_fatal() {
                        s.proc = None;
                        if s.tr.take_reset() {
                            s.send(SessionOutput::ResetSession);
                        }
                        s.fail_all(message);
                    }
                }
                Ok(None) | Err(_) => {
                    for (_, reply) in s.controls.drain() {
                        let _ = reply.send(Err("Codex exited.".to_owned()));
                    }
                    let mut p = s.proc.take();
                    let code = match p.as_mut() {
                        Some(p) => p.child.wait().await.ok().and_then(|c| c.code()),
                        None => None,
                    };
                    let tail = p
                        .and_then(|p| p.stderr_tail.lock().ok().map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n")))
                        .unwrap_or_default();
                    let mut message = format!("Codex exited (code {}).", code.map_or("unknown".into(), |c| c.to_string()));
                    if !tail.is_empty() {
                        message.push('\n');
                        message.push_str(&tail);
                    }
                    // A process that died before it was ready would only die again: fail what waits.
                    if s.tr.ready() {
                        s.end_children(&TurnStatus::Failed { message: message.clone() });
                        let turn = s.tr.current_turn().cloned();
                        s.tr.reset_session();
                        s.tr.turn = None;
                        s.hold = None;
                        if let Some(turn_id) = turn {
                            s.send(SessionOutput::TurnFinished { turn_id, status: TurnStatus::Failed { message } });
                        }
                    } else {
                        s.fail_all(message);
                    }
                }
            }
        }
    }
    for (_, reply) in s.controls.drain() {
        let _ = reply.send(Err("The session stopped.".to_owned()));
    }
    s.end_children(&TurnStatus::Interrupted);
    s.fail_all("The session stopped.".to_owned());
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn config(resume: Option<&str>, resume_at: Option<&str>, fork: bool) -> SessionConfig {
        SessionConfig {
            thread_id: ThreadId::new(),
            cwd: "C:\\repo".into(),
            model: Some("gpt-x".into()),
            model_options: Default::default(),
            manifest: crate::model_manifest::bundled(),
            permission_mode: PermissionMode::Supervised,
            resume: resume.map(str::to_owned),
            resume_at: resume_at.map(str::to_owned),
            fork,
            env: vec![],
            extra_args: vec![],
            binary: "codex".into(),
            attachments: std::env::temp_dir(),
            skills: Vec::new(),
            tools: Default::default(),
            checkpoints: false,
            before: Default::default(),
            app_context: Default::default(),
            goal: None,
            extra_roots: Default::default(),
            folders: Default::default(),
            prompt_suggestions: true,
            subagents: Default::default(),
            background_compaction: false,
            network: Default::default(),
        }
    }

    #[test]
    fn only_servers_codex_defines_are_switched_off_and_its_config_is_not_written() {
        let home = ochre_testdir::tempdir().unwrap();
        let file = home.path().join("config.toml");
        let text = "# mine\n[mcp_servers.figma]\ncommand = \"figma\" # keep\n\n[mcp_servers.other]\nurl = \"https://o\"\n";
        std::fs::write(&file, text).unwrap();
        let mut c = config(None, None, false);
        c.env = vec![(
            "CODEX_HOME".into(),
            home.path().to_string_lossy().into_owned(),
        )];
        c.tools.agent_servers_off = vec!["figma".into(), "gone".into()];
        let sent = wire::thread_config(&c);
        assert_eq!(sent["mcp_servers.figma.enabled"], false);
        assert!(sent.get("mcp_servers.gone.enabled").is_none());
        assert!(sent.get("mcp_servers.other.enabled").is_none());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }

    fn line(v: Value) -> String {
        v.to_string()
    }

    fn writes(actions: &[Action]) -> Vec<Value> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Write(v) => Some(v.clone()),
                _ => None,
            })
            .collect()
    }

    fn outs(actions: &[Action]) -> Vec<&SessionOutput> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Out(o) => Some(o),
                _ => None,
            })
            .collect()
    }

    /// The writes of the handshake: `initialized` and the open request, with the `config/read`
    /// between them answered (as the summary `concise`).
    fn handshake(tr: &mut Translator, init: &Value) -> Vec<Value> {
        let first = writes(&tr.on_line(&line(json!({ "id": init["id"], "result": {} })), 1));
        assert_eq!(first[0]["method"], "initialized");
        assert_eq!(first[1]["method"], "config/read");
        let open = writes(&tr.on_line(
            &line(json!({ "id": first[1]["id"], "result": { "config": { "model_reasoning_summary": "concise" } } })),
            1,
        ));
        vec![first[0].clone(), open[0].clone()]
    }

    /// A translator that has opened a fresh thread `thr`, and the id of its next request.
    fn ready(config: &SessionConfig) -> Translator {
        let mut tr = Translator::new(config);
        let init = tr.begin();
        assert_eq!(init["method"], "initialize");
        let w = handshake(&mut tr, &init);
        assert_eq!(w[0]["method"], "initialized");
        assert_eq!(w[1]["method"], "thread/start");
        let opened = tr.on_line(
            &line(json!({ "id": w[1]["id"], "result": { "thread": { "id": "thr" }, "model": "gpt-x" } })),
            2,
        );
        assert!(matches!(outs(&opened)[0], SessionOutput::SessionId(id) if id == "thr"));
        assert!(tr.ready());
        tr
    }

    fn start(tr: &mut Translator, text: &str) -> TurnId {
        let turn = TurnId::new();
        let actions = tr.prompt(
            turn.clone(),
            text,
            vec![json!({ "type": "text", "text": text })],
            Value::Null,
        );
        let w = writes(&actions);
        let id = w.last().unwrap()["id"].clone();
        assert_eq!(w.last().unwrap()["method"], "turn/start");
        tr.on_line(
            &line(json!({ "id": id, "result": { "turn": { "id": "t1" } } })),
            3,
        );
        turn
    }

    #[test]
    fn an_older_codex_gets_its_context_back_after_a_compaction() {
        let mut tr = ready(&config(None, None, false));
        tr.keeps_context = false;
        let turn = TurnId::new();
        let actions = tr.prompt(
            turn,
            "go",
            vec![json!({ "type": "text", "text": "go" })],
            json!({ "ochre": { "kind": "application", "value": "be brief" } }),
        );
        let id = writes(&actions).last().unwrap()["id"].clone();
        tr.on_line(
            &line(json!({ "id": id, "result": { "turn": { "id": "t1" } } })),
            3,
        );
        let compacted = |tr: &mut Translator| {
            tr.on_line(
                &line(json!({ "method": "item/completed", "params": { "threadId": "thr", "turnId": "t1",
                    "item": { "type": "contextCompaction", "id": "c1" } } })),
                4,
            )
        };
        compacted(&mut tr);
        let done = tr.on_line(
            &line(
                json!({ "method": "turn/completed", "params": { "threadId": "thr",
                "turn": { "id": "t1", "status": "completed" } } }),
            ),
            5,
        );
        let inject = writes(&done)
            .into_iter()
            .find(|w| w["method"] == "thread/inject_items")
            .expect("the context is resent");
        assert_eq!(
            inject["params"]["items"][0]["content"][0]["text"],
            "<ochre>be brief</ochre>"
        );
        // Codex 0.171 keeps it itself.
        let mut tr = ready(&config(None, None, false));
        let turn = TurnId::new();
        let actions = tr.prompt(
            turn,
            "go",
            vec![],
            json!({ "ochre": { "kind": "application", "value": "x" } }),
        );
        let id = writes(&actions).last().unwrap()["id"].clone();
        tr.on_line(
            &line(json!({ "id": id, "result": { "turn": { "id": "t1" } } })),
            3,
        );
        compacted(&mut tr);
        let done = tr.on_line(
            &line(
                json!({ "method": "turn/completed", "params": { "threadId": "thr",
                "turn": { "id": "t1", "status": "completed" } } }),
            ),
            5,
        );
        assert!(
            writes(&done)
                .iter()
                .all(|w| w["method"] != "thread/inject_items")
        );
    }

    #[test]
    fn a_resumed_thread_is_rewound_page_by_page_to_the_kept_turn() {
        let cfg = config(Some("old"), Some("t2"), false);
        let mut tr = Translator::new(&cfg);
        let init = tr.begin();
        let w = handshake(&mut tr, &init);
        assert_eq!(w[1]["method"], "thread/resume");
        assert_eq!(w[1]["params"]["threadId"], "old");
        let a = tr.on_line(
            &line(json!({ "id": w[1]["id"], "result": { "thread": { "id": "old" } } })),
            2,
        );
        let list = &writes(&a)[0];
        assert_eq!(list["method"], "thread/turns/list");
        assert_eq!(list["params"]["sortDirection"], "desc");
        // Newest first: t4 and t3 are newer than the kept t2, and the page ends there.
        let page = tr.on_line(
            &line(json!({ "id": list["id"], "result": { "data": [{ "id": "t4" }, { "id": "t3" }], "nextCursor": "c1" } })),
            3,
        );
        let next = &writes(&page)[0];
        assert_eq!(next["params"]["cursor"], "c1");
        let page = tr.on_line(
            &line(json!({ "id": next["id"], "result": { "data": [{ "id": "t2" }, { "id": "t1" }], "nextCursor": null } })),
            4,
        );
        let revert = &writes(&page)[0];
        assert_eq!(revert["method"], "thread/revert");
        // The oldest turn after the kept one is where the thread goes back to.
        assert_eq!(revert["params"]["beforeTurnId"], "t3");
        assert!(!tr.ready());
        let done = tr.on_line(&line(json!({ "id": revert["id"], "result": {} })), 5);
        assert!(tr.ready());
        assert_eq!(writes(&done)[0]["method"], "thread/goal/get");
        // A kept turn that is not in the thread is an error, not a guess.
        let mut tr = Translator::new(&cfg);
        let init = tr.begin();
        let w = handshake(&mut tr, &init);
        let a = tr.on_line(
            &line(json!({ "id": w[1]["id"], "result": { "thread": { "id": "old" } } })),
            2,
        );
        let list = &writes(&a)[0];
        tr.on_line(&line(json!({ "id": list["id"], "result": { "data": [{ "id": "t9" }], "nextCursor": null } })), 3);
        assert_eq!(
            tr.take_fatal().as_deref(),
            Some("Turn t2 is not in Codex thread old.")
        );
    }

    #[test]
    fn a_fork_names_the_turn_it_ends_at() {
        let mut tr = Translator::new(&config(Some("src"), Some("t2"), true));
        let init = tr.begin();
        let w = handshake(&mut tr, &init);
        assert_eq!(w[1]["method"], "thread/fork");
        assert_eq!(w[1]["params"]["lastTurnId"], "t2");
        assert_eq!(w[1]["params"]["excludeTurns"], true);
    }

    #[test]
    fn a_fork_is_open_once_its_goal_is_cleared_and_is_made_anew_when_that_breaks_off() {
        let opened = |tr: &mut Translator| {
            let init = tr.begin();
            let w = handshake(tr, &init);
            assert_eq!(w[1]["method"], "thread/fork");
            let a = tr.on_line(
                &line(json!({ "id": w[1]["id"], "result": { "thread": { "id": "new" } } })),
                2,
            );
            assert!(outs(&a).is_empty() && !tr.ready());
            let clear = writes(&a)[0].clone();
            assert_eq!(clear["method"], "thread/goal/clear");
            assert_eq!(clear["params"]["threadId"], "new");
            clear
        };
        let mut tr = Translator::new(&config(Some("src"), Some("t2"), true));
        opened(&mut tr);
        tr.reset_session();
        let clear = opened(&mut tr);
        let refused = json!({ "id": clear["id"], "error": { "code": -32601, "message": "no" } });
        let a = tr.on_line(&line(refused), 3);
        assert!(matches!(outs(&a)[0], SessionOutput::SessionId(id) if id == "new"));
        assert!(tr.ready());
        // From here on it is a conversation of its own.
        tr.reset_session();
        let init = tr.begin();
        let w = handshake(&mut tr, &init);
        assert_eq!(w[1]["method"], "thread/resume");
        assert_eq!(w[1]["params"]["threadId"], "new");
    }

    #[test]
    fn requests_the_session_cannot_show_are_refused_and_older_approvals_are_mapped() {
        let mut tr = ready(&config(None, None, false));
        // Nothing runs: an approval has no card and is cancelled, an unknown request errors.
        let refused = tr.on_line(
            &line(
                json!({ "id": 7, "method": "item/commandExecution/requestApproval",
                          "params": { "threadId": "thr", "turnId": "t1", "itemId": "i" } }),
            ),
            4,
        );
        assert_eq!(
            writes(&refused)[0],
            json!({ "id": 7, "result": { "decision": "cancel" } })
        );
        let unknown = tr.on_line(
            &line(json!({ "id": 8, "method": "item/tool/call", "params": {} })),
            5,
        );
        assert_eq!(writes(&unknown)[0]["error"]["code"], -32601);

        start(&mut tr, "go");
        let legacy = tr.on_line(
            &line(json!({ "id": 9, "method": "execCommandApproval",
                          "params": { "conversationId": "thr", "command": ["git", "status"], "cwd": "C:\\repo" } })),
            6,
        );
        let SessionOutput::Request(request) = outs(&legacy)[0].clone() else {
            panic!("a card");
        };
        let RequestKind::ToolApproval {
            tool_name, input, ..
        } = &request.kind
        else {
            panic!("an approval");
        };
        assert_eq!(
            (tool_name.as_str(), input["command"].as_str()),
            ("Bash", Some("git status"))
        );
        assert!(tr.waiting_on_user());
        let answered = tr.answer(&request.native_id, &RequestDecision::Allow);
        assert_eq!(
            writes(&answered)[0],
            json!({ "id": 9, "result": { "decision": "approved" } })
        );
        assert!(!tr.waiting_on_user());
        // An answer for a request that is gone writes nothing.
        assert!(
            tr.answer(&request.native_id, &RequestDecision::Allow)
                .is_empty()
        );
    }

    #[test]
    fn a_session_grant_answers_acceptforsession_and_session_scope() {
        let mut tr = ready(&config(None, None, false));
        start(&mut tr, "go");
        let ask = |tr: &mut Translator, id: u64, method: &str, params: Value| {
            let actions = tr.on_line(
                &line(json!({ "id": id, "method": method, "params": params })),
                6,
            );
            let SessionOutput::Request(request) = outs(&actions)[0].clone() else {
                panic!("a card");
            };
            request
        };
        let command = ask(
            &mut tr,
            11,
            "item/commandExecution/requestApproval",
            json!({ "threadId": "thr", "turnId": "t1", "itemId": "i", "command": "ls" }),
        );
        assert!(matches!(
            command.kind,
            RequestKind::ToolApproval {
                session_grant: true,
                ..
            }
        ));
        assert_eq!(
            writes(&tr.answer(&command.native_id, &RequestDecision::AllowSession))[0],
            json!({ "id": 11, "result": { "decision": "acceptForSession" } })
        );
        let permissions = ask(
            &mut tr,
            12,
            "item/permissions/requestApproval",
            json!({ "threadId": "thr", "turnId": "t1", "itemId": "p",
                      "permissions": { "network": { "enabled": true } } }),
        );
        let w = writes(&tr.answer(&permissions.native_id, &RequestDecision::AllowSession));
        assert_eq!(w[0]["result"]["scope"], "session");
        assert_eq!(w[0]["result"]["permissions"]["network"]["enabled"], true);
        let legacy = ask(
            &mut tr,
            13,
            "execCommandApproval",
            json!({ "conversationId": "thr", "command": ["git", "status"], "cwd": "C:\\repo" }),
        );
        assert_eq!(
            writes(&tr.answer(&legacy.native_id, &RequestDecision::AllowSession))[0],
            json!({ "id": 13, "result": { "decision": "approved_for_session" } })
        );

        // A server elicitation offers the grant only when it names the session.
        let plain = ask(
            &mut tr,
            14,
            "mcpServer/elicitation/request",
            json!({ "threadId": "thr", "serverName": "s", "message": "ok?", "mode": "form" }),
        );
        assert!(matches!(
            plain.kind,
            RequestKind::ToolApproval {
                session_grant: false,
                ..
            }
        ));
        let persist = ask(
            &mut tr,
            15,
            "mcpServer/elicitation/request",
            json!({ "threadId": "thr", "serverName": "s", "message": "ok?", "mode": "form",
                      "_meta": { "persist": ["session", "always"] } }),
        );
        assert!(matches!(
            persist.kind,
            RequestKind::ToolApproval {
                session_grant: true,
                ..
            }
        ));
        let w = writes(&tr.answer(&persist.native_id, &RequestDecision::AllowSession));
        assert_eq!(w[0]["result"]["action"], "accept");
        assert_eq!(w[0]["result"]["_meta"]["persist"], "session");
    }

    #[test]
    fn an_interrupt_refuses_what_waits_and_pauses_an_active_goal() {
        let mut tr = ready(&config(None, None, false));
        tr.goal = Some(ProviderGoal::active("ship", 0));
        start(&mut tr, "go");
        tr.on_line(
            &line(
                json!({ "id": 4, "method": "item/fileChange/requestApproval",
                          "params": { "threadId": "thr", "turnId": "t1", "itemId": "f" } }),
            ),
            5,
        );
        let w = writes(&tr.interrupt());
        assert_eq!(w[0], json!({ "id": 4, "result": { "decision": "cancel" } }));
        assert_eq!(w[1]["method"], "thread/goal/set");
        assert_eq!(w[1]["params"]["status"], "paused");
        assert_eq!(w[2]["method"], "turn/interrupt");
        assert_eq!(w[2]["params"]["turnId"], "t1");
        // Codex reports an interrupted turn as completed sometimes: it still reads as stopped.
        let done = tr.on_line(
            &line(
                json!({ "method": "turn/completed", "params": { "threadId": "thr",
                          "turn": { "id": "t1", "status": "completed" } } }),
            ),
            6,
        );
        assert!(matches!(
            outs(&done).last().unwrap(),
            SessionOutput::TurnFinished {
                status: TurnStatus::Interrupted,
                ..
            }
        ));
    }

    #[test]
    fn an_interrupt_and_a_steer_before_codex_names_the_turn_wait_for_it() {
        let mut tr = ready(&config(None, None, false));
        let turn = TurnId::new();
        let actions = tr.prompt(
            turn.clone(),
            "go",
            vec![json!({ "type": "text", "text": "go" })],
            Value::Null,
        );
        let id = writes(&actions)[0]["id"].clone();
        assert!(
            tr.steer(
                ItemId::new(),
                vec![json!({ "type": "text", "text": "left" })]
            )
            .is_empty()
        );
        assert!(tr.interrupt().is_empty());
        let after = writes(&tr.on_line(
            &line(json!({ "id": id, "result": { "turn": { "id": "t1" } } })),
            4,
        ));
        let methods: Vec<_> = after
            .iter()
            .map(|w| w["method"].as_str().unwrap())
            .collect();
        assert_eq!(methods, ["turn/interrupt", "turn/steer"]);
        assert_eq!(after[1]["params"]["expectedTurnId"], "t1");
    }

    #[test]
    fn an_active_goal_holds_a_finished_turn_for_the_grace_and_a_new_turn_continues_it() {
        let mut tr = ready(&config(None, None, false));
        tr.goal = Some(ProviderGoal::active("ship", 0));
        let turn = start(&mut tr, "go");
        let done = |tr: &mut Translator, id: &str| {
            tr.on_line(
                &line(
                    json!({ "method": "turn/completed", "params": { "threadId": "thr",
                              "turn": { "id": id, "status": "completed" } } }),
                ),
                9,
            )
        };
        let held = done(&mut tr, "t1");
        assert!(held.contains(&Action::Hold));
        assert!(
            outs(&held)
                .iter()
                .all(|o| !matches!(o, SessionOutput::TurnFinished { .. }))
        );
        assert!(tr.holding());
        // Codex starts the goal's next turn inside the grace: the Ochre turn goes on with it.
        tr.on_line(&line(json!({ "method": "turn/started", "params": { "threadId": "thr", "turn": { "id": "t2" } } })), 10);
        assert!(!tr.holding());
        assert_eq!(tr.current_turn(), Some(&turn));
        let text = tr.on_line(
            &line(
                json!({ "method": "item/completed", "params": { "threadId": "thr", "turnId": "t2",
                          "item": { "type": "agentMessage", "id": "m", "text": "more" } } }),
            ),
            11,
        );
        assert!(matches!(outs(&text)[0], SessionOutput::Item(_)));
        // The goal completing releases the next hold at once.
        tr.on_line(
            &line(
                json!({ "method": "thread/goal/updated", "params": { "threadId": "thr",
                          "goal": { "objective": "ship", "status": "complete" } } }),
            ),
            12,
        );
        let finished = done(&mut tr, "t2");
        let finish = outs(&finished);
        assert!(matches!(
            finish.last().unwrap(),
            SessionOutput::TurnFinished {
                status: TurnStatus::Completed,
                ..
            }
        ));
        // And the cursor is the last native turn.
        assert!(
            finish
                .iter()
                .any(|o| matches!(o, SessionOutput::TurnCursor { cursor, .. } if cursor == "t2"))
        );
        // A hold nobody continues ends after the grace.
        let mut tr = ready(&config(None, None, false));
        tr.goal = Some(ProviderGoal::active("ship", 0));
        start(&mut tr, "go");
        done(&mut tr, "t1");
        let over = tr.grace_elapsed();
        assert!(matches!(
            outs(&over).last().unwrap(),
            SessionOutput::TurnFinished { .. }
        ));
        assert!(tr.grace_elapsed().is_empty());
    }

    #[test]
    fn a_goal_objective_over_the_limit_fails_the_turn_before_anything_is_sent() {
        let mut tr = ready(&config(None, None, false));
        let long = format!("/goal {}", "é".repeat(4001));
        let actions = tr.prompt(TurnId::new(), &long, vec![], Value::Null);
        assert!(writes(&actions).is_empty());
        let SessionOutput::TurnFinished {
            status: TurnStatus::Failed { message },
            ..
        } = outs(&actions)[0]
        else {
            panic!("failed");
        };
        assert_eq!(
            message,
            "The goal objective is 4001 characters; Codex supports at most 4000. Shorten it and send /goal again. The current goal was not changed."
        );
        // Exactly the limit is fine.
        let ok = format!("/goal {}", "é".repeat(4000));
        assert_eq!(
            writes(&tr.prompt(TurnId::new(), &ok, vec![], Value::Null))[0]["method"],
            "thread/goal/get"
        );
    }

    #[test]
    fn a_finished_turn_asks_for_a_suggestion_and_hands_it_over() {
        let mut tr = ready(&config(None, None, false));
        let turn = start(&mut tr, "go");
        let done = tr.on_line(
            &line(
                json!({ "method": "turn/completed", "params": { "threadId": "thr",
                          "turn": { "id": "t1", "status": "completed" } } }),
            ),
            9,
        );
        let sample = writes(&done).pop().unwrap();
        assert_eq!(sample["method"], "thread/sample");
        assert_eq!(sample["params"]["expectedTurnId"], "t1");
        assert_eq!(sample["params"]["prompt"], wire::SUGGESTION_PROMPT);
        let answer = tr.on_line(
            &line(json!({ "id": sample["id"], "result": { "text": "  Run the tests " } })),
            10,
        );
        assert!(
            matches!(outs(&answer)[0], SessionOutput::PromptSuggestion { turn_id, text } if *turn_id == turn && text == "Run the tests")
        );
        // A sample that looks like a delegated wake, or says nothing, is dropped.
        let mut tr = ready(&config(None, None, false));
        start(&mut tr, "go");
        let done = tr.on_line(
            &line(
                json!({ "method": "turn/completed", "params": { "threadId": "thr",
                          "turn": { "id": "t1", "status": "completed" } } }),
            ),
            9,
        );
        let sample = writes(&done).pop().unwrap();
        let none = tr.on_line(
            &line(json!({ "id": sample["id"], "result": { "text": "Delegated task done" } })),
            10,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn items_of_every_kind_become_timeline_rows() {
        let mut tr = ready(&config(None, None, false));
        start(&mut tr, "go");
        let item = |tr: &mut Translator, method: &str, item: Value| {
            tr.on_line(
                &line(json!({ "method": method, "params": { "threadId": "thr", "turnId": "t1", "item": item } })),
                7,
            )
        };
        let kinds = |actions: &[Action]| {
            outs(actions)
                .iter()
                .filter_map(|o| match o {
                    SessionOutput::Item(i) => Some(i.kind.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // A running command has no output; a failing one is an error with its output.
        let started = item(
            &mut tr,
            "item/started",
            json!({ "type": "commandExecution", "id": "c", "command": "ls", "cwd": "C:\\r", "status": "inProgress" }),
        );
        assert!(
            matches!(&kinds(&started)[0], ItemKind::ToolCall { name, output: None, is_error: false, .. } if name == "Bash")
        );
        let finished = item(
            &mut tr,
            "item/completed",
            json!({ "type": "commandExecution", "id": "c", "command": "ls", "cwd": "C:\\r", "status": "completed", "exitCode": 2, "aggregatedOutput": "nope" }),
        );
        assert!(
            matches!(&kinds(&finished)[0], ItemKind::ToolCall { output: Some(o), is_error: true, .. } if o == "nope")
        );
        // Both rows are one item.
        let ids = |a: &[Action]| {
            outs(a)
                .iter()
                .filter_map(|o| match o {
                    SessionOutput::Item(i) => Some(i.id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&started), ids(&finished));
        // An MCP call is named server.tool, and an app tool asks for its document once done.
        let mcp = item(
            &mut tr,
            "item/completed",
            json!({ "type": "mcpToolCall", "id": "m", "server": "docs", "tool": "card",
            "arguments": {}, "status": "completed", "mcpAppUi": { "resourceUri": "ui://docs/card" },
            "result": { "content": [{ "type": "text", "text": "A card" }] } }),
        );
        assert!(
            matches!(&kinds(&mcp)[0], ItemKind::ToolCall { name, output: Some(o), .. } if name == "docs.card" && o == "A card")
        );
        assert!(
            mcp.iter()
                .any(|a| matches!(a, Action::CaptureApp { uri, .. } if uri == "ui://docs/card"))
        );
        let failed = item(
            &mut tr,
            "item/completed",
            json!({ "type": "mcpToolCall", "id": "m2", "server": "docs", "tool": "card",
            "arguments": {}, "status": "failed", "error": { "message": "boom" }, "mcpAppUi": { "resourceUri": "ui://docs/card" } }),
        );
        assert!(
            matches!(&kinds(&failed)[0], ItemKind::ToolCall { output: Some(o), is_error: true, .. } if o == "boom")
        );
        assert!(
            !failed
                .iter()
                .any(|a| matches!(a, Action::CaptureApp { .. })),
            "a failed call has no app"
        );
        let dynamic = item(
            &mut tr,
            "item/completed",
            json!({ "type": "dynamicToolCall", "id": "d", "tool": "lookup", "arguments": { "q": 1 },
            "status": "completed", "success": true, "contentItems": [{ "type": "inputText", "text": "found" }] }),
        );
        assert!(
            matches!(&kinds(&dynamic)[0], ItemKind::ToolCall { name, output: Some(o), .. } if name == "lookup" && o == "found")
        );
        let shot = item(
            &mut tr,
            "item/completed",
            json!({ "type": "mcpToolCall", "id": "s", "server": "web", "tool": "shot", "arguments": {},
            "status": "completed", "result": { "content": [
                { "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" }] } }),
        );
        assert!(
            matches!(&kinds(&shot)[0], ItemKind::ToolCall { output: Some(o), .. } if o.contains("iVBORw0KGgo=")),
            "a picture goes on to the engine, which stores it"
        );
        // Streamed text keeps its item id through the final row, and the final text wins.
        let delta = tr.on_line(
            &line(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr", "turnId": "t1", "itemId": "a", "delta": "Hel" } })),
            8,
        );
        let SessionOutput::TextDelta { item_id, text, .. } = outs(&delta)[0].clone() else {
            panic!("delta")
        };
        assert_eq!(text, "Hel");
        let done = item(
            &mut tr,
            "item/completed",
            json!({ "type": "agentMessage", "id": "a", "text": "Hello" }),
        );
        assert_eq!(ids(&done), [item_id]);
        assert!(matches!(&kinds(&done)[0], ItemKind::AssistantText { text } if text == "Hello"));
        // A message that says nothing is not a row.
        assert!(
            kinds(&item(
                &mut tr,
                "item/completed",
                json!({ "type": "agentMessage", "id": "b", "text": " " })
            ))
            .is_empty()
        );
        // Another thread's items are not this thread's.
        let other = tr.on_line(
            &line(
                json!({ "method": "item/completed", "params": { "threadId": "other", "turnId": "t1",
                          "item": { "type": "agentMessage", "id": "z", "text": "x" } } }),
            ),
            9,
        );
        assert!(other.is_empty());
    }

    #[test]
    fn a_failed_turn_with_a_usage_limit_reads_the_reset_from_the_windows_or_the_text() {
        let mut tr = ready(&config(None, None, false));
        start(&mut tr, "go");
        tr.on_line(
            &line(json!({ "method": "account/rateLimits/updated", "params": { "rateLimits": {
                "limitId": "codex", "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1_800_000_000 } } } })),
            4,
        );
        let done = tr.on_line(
            &line(json!({ "method": "turn/completed", "params": { "threadId": "thr", "turn": { "id": "t1", "status": "failed",
                "error": { "message": "limit", "codexErrorInfo": "usageLimitExceeded" } } } })),
            5,
        );
        let o = outs(&done);
        assert!(
            matches!(o[0], SessionOutput::UsageLimit { reset_at: Some(1_800_000_000_000), label } if label == "Codex")
        );
        assert!(
            matches!(o.last().unwrap(), SessionOutput::TurnFinished { status: TurnStatus::Failed { message }, .. } if message == wire::USAGE_LIMIT_MESSAGE)
        );
        // Without a window the text's own time is used; a failure that says nothing keeps Codex's.
        let mut tr = ready(&config(None, None, false));
        start(&mut tr, "go");
        tr.on_line(&line(json!({ "method": "error", "params": { "threadId": "thr", "turnId": "t1", "willRetry": false,
            "error": { "message": "Try again at 11:59 PM." } } })), 4);
        let done = tr.on_line(
            &line(json!({ "method": "turn/completed", "params": { "threadId": "thr", "turn": { "id": "t1", "status": "failed" } } })),
            5,
        );
        assert!(
            matches!(outs(&done).last().unwrap(), SessionOutput::TurnFinished { status: TurnStatus::Failed { message }, .. } if message == "Try again at 11:59 PM.")
        );
    }

    #[test]
    fn a_request_for_a_caller_goes_through_with_the_thread_id() {
        let mut tr = Translator::new(&config(None, None, false));
        assert!(
            tr.control(&json!({ "method": "mcpServer/resource/read", "params": {} }))
                .is_err()
        );
        let mut tr = ready(&config(None, None, false));
        let (key, action) = tr.control(&json!({ "method": "mcpServer/resource/read", "params": { "server": "s", "uri": "u" } })).unwrap();
        let Action::Write(w) = action else {
            panic!("a write")
        };
        assert_eq!(
            w["params"],
            json!({ "server": "s", "uri": "u", "threadId": "thr" })
        );
        let reply = tr.on_line(
            &line(json!({ "id": w["id"], "result": { "contents": [] } })),
            5,
        );
        assert_eq!(
            reply,
            vec![Action::ControlReply {
                key,
                result: Ok(json!({ "contents": [] }))
            }]
        );
        let (key, action) = tr
            .control(&json!({ "method": "mcpServer/tool/call", "params": {} }))
            .unwrap();
        let Action::Write(w) = action else {
            panic!("a write")
        };
        let reply = tr.on_line(
            &line(json!({ "id": w["id"], "error": { "message": "no" } })),
            6,
        );
        assert_eq!(
            reply,
            vec![Action::ControlReply {
                key,
                result: Err("no".into())
            }]
        );
    }

    #[test]
    fn a_turn_carries_the_threads_context_and_effort_in_the_t3_shape() {
        let mut cfg = config(None, None, false);
        cfg.model_options = [
            ("reasoningEffort".to_owned(), "high".to_owned()),
            ("serviceTier".to_owned(), "default".to_owned()),
        ]
        .into();
        cfg.permission_mode = PermissionMode::Plan;
        let mut tr = ready(&cfg);
        let actions = tr.prompt(
            TurnId::new(),
            "hi",
            vec![json!({ "type": "text", "text": "hi" })],
            json!({ "note": { "kind": "untrusted", "value": "n" } }),
        );
        let p = &writes(&actions)[0]["params"];
        assert_eq!(p["effort"], "high");
        assert!(p.get("serviceTier").is_none(), "the default tier is none");
        assert_eq!(
            p["collaborationMode"],
            json!({ "mode": "plan", "settings": { "model": "gpt-x", "reasoning_effort": "high" } })
        );
        assert_eq!(p["additionalContext"]["note"]["kind"], "untrusted");
        assert_eq!(p["approvalPolicy"], "untrusted");
        assert_eq!(p["sandboxPolicy"], json!({ "type": "readOnly" }));
    }

    fn activity(thread: &str, turn: &str, kind: &str, agent: &str) -> String {
        line(
            json!({ "method": "item/completed", "params": { "threadId": thread, "turnId": turn,
            "item": { "type": "subAgentActivity", "id": format!("{kind}-{agent}"), "kind": kind,
                      "agentThreadId": agent, "agentPath": format!("/root/{agent}") } } }),
        )
    }

    fn command_ask(id: i64, thread: &str) -> String {
        line(
            json!({ "id": id, "method": "item/commandExecution/requestApproval",
            "params": { "threadId": thread, "turnId": "ct", "itemId": "c1", "command": "ls" } }),
        )
    }

    #[test]
    fn a_request_ahead_of_the_item_that_names_its_subagent_waits_for_it() {
        let mut tr = ready(&config(None, None, false));
        let turn = start(&mut tr, "go");
        tr.on_line(&line(json!({ "method": "turn/started", "params": { "threadId": "thr", "turn": { "id": "t1" } } })), 3);
        tr.on_line(&line(json!({ "method": "turn/started", "params": { "threadId": "sub", "turn": { "id": "ct" } } })), 3);
        assert_eq!(tr.on_line(&command_ask(7, "sub"), 4), []);
        let named = tr.on_line(&activity("thr", "t1", "started", "sub"), 5);
        assert!(
            outs(&named)
                .iter()
                .any(|o| matches!(o, SessionOutput::Request(r) if r.turn_id == turn && r.native_id == "7")),
            "{named:?}"
        );
        // One nothing names is refused when the turn ends, so Codex is not left waiting.
        assert_eq!(tr.on_line(&command_ask(8, "stranger"), 6), []);
        let ended = tr.on_line(&line(json!({ "method": "turn/completed", "params": { "threadId": "thr", "turn": { "id": "t1", "status": "completed" } } })), 7);
        assert_eq!(
            writes(&ended)[0],
            json!({ "id": 8, "result": { "decision": "cancel" } })
        );
        // The subagent still waits, now on its own thread, and its answer goes to Codex.
        let last = outs(&ended);
        let at = |f: &dyn Fn(&SessionOutput) -> bool| last.iter().position(|o| f(o)).unwrap();
        let over = at(&|o| matches!(o, SessionOutput::TurnFinished { .. }));
        let asks = at(
            &|o| matches!(o, SessionOutput::Subagent { event: super::super::SubagentEvent::Request { native_id, .. }, .. } if native_id == "7"),
        );
        assert!(over < asks);
        assert_eq!(
            writes(&tr.answer("7", &RequestDecision::Allow)),
            [json!({ "id": 7, "result": { "decision": "accept" } })]
        );
    }

    #[test]
    fn a_subagent_that_starts_after_a_stop_is_stopped_too() {
        let mut tr = ready(&config(None, None, false));
        start(&mut tr, "go");
        tr.on_line(&line(json!({ "method": "turn/started", "params": { "threadId": "thr", "turn": { "id": "t1" } } })), 3);
        tr.on_line(&activity("thr", "t1", "started", "sub"), 4);
        tr.interrupt();
        let late = writes(&tr.on_line(&line(json!({ "method": "turn/started", "params": { "threadId": "sub", "turn": { "id": "ct" } } })), 5));
        assert_eq!(late[0]["method"], "turn/interrupt");
        assert_eq!(
            late[0]["params"],
            json!({ "threadId": "sub", "turnId": "ct" })
        );
        // Codex withdraws a question itself: its card closes.
        tr.on_line(&command_ask(9, "thr"), 6);
        let gone = tr.on_line(&line(json!({ "method": "serverRequest/resolved", "params": { "threadId": "thr", "requestId": 9 } })), 7);
        assert_eq!(
            gone,
            [Action::Out(SessionOutput::RequestClosed {
                native_id: "9".into()
            })]
        );
    }
}
