//! Pi over `pi --mode rpc`: JSON lines on stdio (LF-framed, a trailing CR stripped), one process per
//! thread. Pi's own protocol, not ACP. Ochre starts Pi on the thread's session file (a fork or a
//! rollback first writes a branched copy of it, see [`wire::branch_session`]), sets the model,
//! thinking level and service tier a turn asks for, sends the prompt, and maps Pi's events to
//! timeline items. Pi leaves permission policy to extensions: Ochre's extension asks through
//! `extension_ui_request` dialogs, which become approval and question cards. T3's `PiAdapterV2` is
//! the reference; what is left out is listed in HANDOFF.md.

use super::pi_wire as wire;
use super::{Capabilities, SessionConfig, SessionInput, SessionOutput, now_ms};
use ochre_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

pub const CAPABILITIES: Capabilities = ochre_wire::providers::PI_CAPABILITIES;

/// How long Pi has to answer the opening `get_state`.
const HANDSHAKE: std::time::Duration = std::time::Duration::from_secs(90);
/// How long a stopped turn waits for Pi to settle before it ends as interrupted.
const ABORT_GRACE: std::time::Duration = std::time::Duration::from_secs(8);

/// Something the translator wants done: report to the engine or write to Pi's stdin.
#[derive(Debug, PartialEq)]
pub enum Action {
    Out(SessionOutput),
    Write(Value),
}

#[derive(Debug)]
enum Pending {
    State,
    Models,
    Commands,
    /// One of a turn's setup commands or its prompt.
    Step(TurnId, StepKind),
    Steer,
    Abort,
    /// `get_state` after `agent_settled` (or a handled command): is Pi idle?
    Probe(TurnId),
    /// `get_entries` for the turn's cursor.
    Entries(TurnId),
}

#[derive(Debug, Clone, PartialEq)]
enum StepKind {
    Model(Option<String>),
    Thinking(String),
    Tier(Option<String>),
    Prompt,
    Compact,
}

#[derive(Debug)]
struct Step {
    command: Value,
    kind: StepKind,
}

#[derive(Debug)]
struct Slot {
    id: ItemId,
    at: Millis,
}

/// A text or thinking block being streamed.
#[derive(Debug)]
struct Stream {
    slot: Slot,
    text: String,
    reasoning: bool,
    done: bool,
}

/// A dialog an extension waits on.
#[derive(Debug)]
enum Served {
    /// A tool approval.
    Confirm(String),
    /// An extension's yes or no question, shown as a question: "Yes" confirms.
    ConfirmQuestion(String),
    /// The question text the answer is keyed by.
    Question(String),
}

#[derive(Debug, Default)]
struct TurnState {
    id: TurnId,
    steps: VecDeque<Step>,
    saw_activity: bool,
    interrupted: bool,
    aborted: bool,
    failure: Option<String>,
    message: u32,
    streams: HashMap<String, Stream>,
    tools: HashMap<String, Slot>,
    tool_args: HashMap<String, Value>,
    compaction: Option<(Slot, Option<u64>)>,
    finishing: Option<TurnStatus>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Closed,
    Opening,
    Ready,
}

pub struct Translator {
    thread_id: ThreadId,
    model: Option<String>,
    options: std::collections::BTreeMap<String, String>,
    next_id: u64,
    pending: HashMap<String, Pending>,
    phase: Phase,
    /// Pi's session file: where the next process resumes.
    session: Option<String>,
    fatal: Option<String>,
    turn: Option<TurnState>,
    requests: HashMap<String, Served>,
    /// Confirmations the user allowed for the session, keyed as T3 does by title and message.
    session_approvals: std::collections::HashSet<String>,
    /// Dialogs that expire (Pi's `timeout`): when, as epoch milliseconds, and the open card.
    expiries: HashMap<String, (Millis, Request)>,
    models: Vec<Value>,
    window: Option<u64>,
    baseline: Option<(String, String)>,
    applied_model: Option<String>,
    applied_thinking: Option<String>,
    tier_may_be_set: bool,
    /// The last turn to end in this process; what an extension says next belongs to it.
    settled: Option<TurnId>,
}

impl Translator {
    pub fn new(config: &SessionConfig) -> Self {
        Self {
            thread_id: config.thread_id.clone(),
            model: config.model.clone().filter(|m| !m.is_empty()),
            options: config.model_options.clone(),
            next_id: 0,
            pending: HashMap::new(),
            phase: Phase::Closed,
            session: config.resume.clone(),
            fatal: None,
            turn: None,
            requests: HashMap::new(),
            session_approvals: std::collections::HashSet::new(),
            expiries: HashMap::new(),
            models: Vec::new(),
            window: None,
            baseline: None,
            applied_model: None,
            applied_thinking: None,
            tier_may_be_set: false,
            settled: None,
        }
    }

    pub fn current_turn(&self) -> Option<&TurnId> {
        self.turn.as_ref().map(|t| &t.id)
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    pub fn session_file(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// The model slug and thinking level the live Pi runs with.
    pub fn applied(&self) -> (Option<&str>, Option<&str>) {
        (
            self.applied_model.as_deref(),
            self.applied_thinking.as_deref(),
        )
    }

    pub fn take_fatal(&mut self) -> Option<String> {
        self.fatal.take()
    }

    pub fn interrupting(&self) -> bool {
        self.turn.as_ref().is_some_and(|t| t.interrupted)
    }

    /// Forget what a dead process knew; the next one resumes the same session file.
    pub fn reset_process(&mut self) {
        self.pending.clear();
        self.requests.clear();
        self.phase = Phase::Closed;
        self.next_id = 0;
        self.applied_model = None;
        self.applied_thinking = None;
        self.baseline = None;
        self.settled = None;
    }

    /// The session continues from `file` (a branch the session just wrote).
    pub fn use_session(&mut self, file: String) {
        self.session = Some(file);
    }

    fn request(&mut self, mut command: Value, pending: Pending) -> Action {
        self.next_id += 1;
        let id = format!("ochre-{}", self.next_id);
        command["id"] = json!(id);
        self.pending.insert(id, pending);
        Action::Write(command)
    }

    /// The opening request; the rest of the handshake follows its answers.
    pub fn begin(&mut self) -> Action {
        self.phase = Phase::Opening;
        self.request(json!({ "type": "get_state" }), Pending::State)
    }

    fn item(&self, kind: ItemKind, id: ItemId, at: Millis) -> Action {
        Action::Out(SessionOutput::Item(Item {
            id,
            thread_id: self.thread_id.clone(),
            turn_id: self.turn.as_ref().map(|t| t.id.clone()).unwrap_or_default(),
            kind,
            created_at: at,
        }))
    }

    /// A notice in the running turn, else in the last one this process ran: extensions may speak
    /// once it is over.
    fn notice(&mut self, title: &str, message: &str, now: Millis) -> Vec<Action> {
        let Some(turn_id) = self.current_turn().or(self.settled.as_ref()).cloned() else {
            return Vec::new();
        };
        vec![Action::Out(SessionOutput::Item(Item {
            id: ItemId::new(),
            thread_id: self.thread_id.clone(),
            turn_id,
            kind: ItemKind::Notice {
                title: title.into(),
                message: message.into(),
            },
            created_at: now,
        }))]
    }

    // ---- turns ----

    /// A turn's prompt: the setup commands Pi needs first (model, thinking level, service tier),
    /// then the prompt. `images` are `(media type, base64)`.
    pub fn prompt(
        &mut self,
        turn_id: TurnId,
        text: &str,
        images: &[(String, String)],
    ) -> Vec<Action> {
        let mut steps = VecDeque::new();
        let slug = self.model.clone().filter(|m| m != wire::INHERIT_MODEL);
        match slug {
            Some(slug) => {
                if self.applied_model.as_deref() != Some(slug.as_str()) {
                    match wire::resolve_slug(&slug, &self.models) {
                        Some((provider, model_id)) => steps.push_back(Step {
                            command: json!({ "type": "set_model", "provider": provider, "modelId": model_id }),
                            kind: StepKind::Model(Some(slug.clone())),
                        }),
                        None => {
                            return self.refuse(
                                turn_id,
                                format!("Pi model '{slug}' must use provider/model format"),
                            );
                        }
                    }
                    // Pi resets thinking to the target model's own default on `set_model`.
                    self.applied_thinking = None;
                }
            }
            None => {
                if self.applied_model.is_some()
                    && let Some((provider, model_id)) = self.baseline.clone()
                {
                    steps.push_back(Step {
                        command: json!({ "type": "set_model", "provider": provider, "modelId": model_id }),
                        kind: StepKind::Model(None),
                    });
                    self.applied_thinking = None;
                }
            }
        }
        if let Some(level) = self.options.get("thinking")
            && self.applied_thinking.as_deref() != Some(level.as_str())
        {
            steps.push_back(Step {
                command: json!({ "type": "set_thinking_level", "level": level }),
                kind: StepKind::Thinking(level.clone()),
            });
        }
        let tier = self
            .options
            .get("serviceTier")
            .filter(|t| t.as_str() != wire::STANDARD_TIER)
            .cloned();
        if tier.is_some() || self.tier_may_be_set {
            steps.push_back(Step {
                command: json!({
                    "type": "prompt",
                    "message": format!("/{} {}", wire::SERVICE_TIER_COMMAND, tier.as_deref().unwrap_or("")).trim_end(),
                }),
                kind: StepKind::Tier(tier),
            });
        }
        let trimmed = text.trim();
        let compact = (trimmed == "/compact" || trimmed.starts_with("/compact "))
            .then(|| trimmed["/compact".len()..].trim().to_owned());
        steps.push_back(match compact {
            Some(instructions) => Step {
                command: if instructions.is_empty() {
                    json!({ "type": "compact" })
                } else {
                    json!({ "type": "compact", "customInstructions": instructions })
                },
                kind: StepKind::Compact,
            },
            None => {
                let mut command = json!({ "type": "prompt", "message": text, "streamingBehavior": "steer" });
                if !images.is_empty() {
                    command["images"] = images
                        .iter()
                        .map(|(media, data)| json!({ "type": "image", "data": data, "mimeType": media }))
                        .collect();
                }
                Step {
                    command,
                    kind: StepKind::Prompt,
                }
            }
        });
        self.turn = Some(TurnState {
            id: turn_id,
            steps,
            ..Default::default()
        });
        self.next_step()
    }

    /// A turn that cannot start.
    fn refuse(&mut self, turn_id: TurnId, message: String) -> Vec<Action> {
        self.turn = None;
        vec![Action::Out(SessionOutput::TurnFinished {
            turn_id,
            status: TurnStatus::Failed { message },
        })]
    }

    fn next_step(&mut self) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let Some(step) = turn.steps.pop_front() else {
            return Vec::new();
        };
        let id = turn.id.clone();
        vec![self.request(step.command, Pending::Step(id, step.kind))]
    }

    /// A message for the running turn.
    pub fn steer(&mut self, text: &str, images: &[(String, String)]) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let mut command =
            json!({ "type": "prompt", "message": text, "streamingBehavior": "steer" });
        if !images.is_empty() {
            command["images"] = images
                .iter()
                .map(|(media, data)| json!({ "type": "image", "data": data, "mimeType": media }))
                .collect();
        }
        // Behind the turn's own setup, so Pi reads it after the prompt it steers.
        if !turn.steps.is_empty() {
            turn.steps.push_back(Step {
                command,
                kind: StepKind::Tier(None),
            });
            return Vec::new();
        }
        vec![self.request(command, Pending::Steer)]
    }

    /// Stops the turn: dialogs are cancelled so Pi is not stuck on them, then Pi aborts.
    pub fn interrupt(&mut self) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        turn.interrupted = true;
        turn.steps.clear();
        self.expiries.clear();
        let mut out: Vec<Action> = self
            .requests
            .drain()
            .map(|(id, _)| {
                Action::Write(
                    json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                )
            })
            .collect();
        out.push(self.request(json!({ "type": "abort" }), Pending::Abort));
        out
    }

    /// The abort never settled: the turn ends as interrupted.
    pub fn abort_timed_out(&mut self, now: Millis) -> Vec<Action> {
        if self.interrupting() {
            return self.finish(now);
        }
        Vec::new()
    }

    pub fn answer(&mut self, native_id: &str, decision: &RequestDecision) -> Vec<Action> {
        self.expiries.remove(native_id);
        let Some(served) = self.requests.remove(native_id) else {
            return Vec::new();
        };
        let mut frame = json!({ "type": "extension_ui_response", "id": native_id });
        let body = match (&served, decision) {
            (Served::Confirm(_), RequestDecision::Allow) => json!({ "confirmed": true }),
            (Served::Confirm(key), RequestDecision::AllowSession) => {
                self.session_approvals.insert(key.clone());
                json!({ "confirmed": true })
            }
            (Served::Confirm(_), _) => json!({ "confirmed": false }),
            (Served::ConfirmQuestion(question), RequestDecision::Answer { answers }) => {
                json!({ "confirmed": answers.get(question).is_some_and(|a| a == "Yes") })
            }
            (
                Served::ConfirmQuestion(_),
                RequestDecision::Allow | RequestDecision::AllowSession,
            ) => json!({ "confirmed": true }),
            (Served::ConfirmQuestion(_), _) => json!({ "confirmed": false }),
            (Served::Question(question), RequestDecision::Answer { answers }) => {
                match answers.get(question) {
                    Some(answer) => json!({ "value": answer }),
                    None => json!({ "cancelled": true }),
                }
            }
            (Served::Question(_), _) => json!({ "cancelled": true }),
        };
        if let (Some(f), Some(b)) = (frame.as_object_mut(), body.as_object()) {
            f.extend(b.clone());
        }
        vec![Action::Write(frame)]
    }

    /// When the next dialog expires (epoch milliseconds).
    pub fn next_expiry(&self) -> Option<Millis> {
        self.expiries.values().map(|(at, _)| *at).min()
    }

    /// Dialogs past their timeout are cancelled, as T3 cancels them: Pi is told, and the card
    /// closes as declined.
    pub fn expire(&mut self, now: Millis) -> Vec<Action> {
        let due: Vec<String> = self
            .expiries
            .iter()
            .filter(|(_, (at, _))| *at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::new();
        for id in due {
            let Some((_, mut request)) = self.expiries.remove(&id) else {
                continue;
            };
            self.requests.remove(&id);
            out.push(Action::Write(
                json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
            ));
            request.decision = Some(RequestDecision::Deny {
                message: Some("The request expired.".into()),
            });
            out.push(Action::Out(SessionOutput::Request(request)));
        }
        out
    }

    // ---- lines from Pi ----

    pub fn on_line(&mut self, line: &str, now: Millis) -> Vec<Action> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim_end_matches('\r')) else {
            return Vec::new();
        };
        match v["type"].as_str() {
            Some("response") => self.on_response(&v, now),
            Some(kind) => self.on_event(kind, &v, now),
            None => Vec::new(),
        }
    }

    fn on_response(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        let Some(pending) = v["id"].as_str().and_then(|id| self.pending.remove(id)) else {
            return Vec::new();
        };
        let ok = v["success"] == true;
        let error = v["error"].as_str().map(str::to_owned).unwrap_or_else(|| {
            format!(
                "Pi rejected `{}`.",
                v["command"].as_str().unwrap_or("a command")
            )
        });
        match pending {
            Pending::State => {
                if !ok {
                    self.fatal = Some(error);
                    return Vec::new();
                }
                let data = &v["data"];
                if let Some(file) = data["sessionFile"].as_str() {
                    self.session = Some(file.to_owned());
                } else {
                    self.fatal = Some("Pi's get_state returned no session file.".into());
                    return Vec::new();
                }
                self.window = wire::context_window(&data["model"]);
                if let (Some(provider), Some(id)) = (
                    data["model"]["provider"].as_str(),
                    data["model"]["id"].as_str(),
                ) {
                    self.baseline = Some((provider.to_owned(), id.to_owned()));
                }
                self.applied_thinking = data["thinkingLevel"].as_str().map(str::to_owned);
                vec![self.request(json!({ "type": "get_available_models" }), Pending::Models)]
            }
            Pending::Models => {
                // A failed inventory only costs the slugs Pi would have resolved.
                if ok && let Some(list) = v["data"]["models"].as_array() {
                    self.models = list.clone();
                    if let Some((p, i)) = &self.baseline
                        && let Some(model) =
                            list.iter().find(|m| m["provider"] == *p && m["id"] == *i)
                    {
                        self.window = wire::context_window(model).or(self.window);
                    }
                }
                vec![self.request(json!({ "type": "get_commands" }), Pending::Commands)]
            }
            Pending::Commands => {
                self.phase = Phase::Ready;
                let mut out = Vec::new();
                if let Some(file) = &self.session {
                    out.push(Action::Out(SessionOutput::SessionId(file.clone())));
                }
                if ok {
                    let (commands, skills) = wire::parse_commands(&v["data"]);
                    out.push(Action::Out(SessionOutput::Catalog(super::Catalog {
                        commands,
                        skills,
                    })));
                }
                out
            }
            Pending::Step(turn_id, kind) => self.on_step(&turn_id, kind, ok, v, error, now),
            Pending::Steer => {
                if !ok {
                    return self.notice("Pi rejected a message", &error, now);
                }
                Vec::new()
            }
            Pending::Abort => Vec::new(),
            Pending::Probe(turn_id) => {
                if self.current_turn() != Some(&turn_id) {
                    return Vec::new();
                }
                let data = &v["data"];
                // An extension may move Pi to another session file; resume that one.
                if let Some(file) = data["sessionFile"].as_str() {
                    self.session = Some(file.to_owned());
                }
                let idle = data["isStreaming"] != true
                    && data["isCompacting"] != true
                    && data["pendingMessageCount"].as_u64().unwrap_or(0) == 0;
                if !ok || idle || self.interrupting() {
                    return self.finish(now);
                }
                Vec::new()
            }
            Pending::Entries(turn_id) => {
                let status = match self.turn.as_mut() {
                    Some(t) if t.id == turn_id => t.finishing.take(),
                    _ => None,
                };
                let Some(status) = status else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                if ok && let Some(leaf) = v["data"]["leafId"].as_str() {
                    out.push(Action::Out(SessionOutput::TurnCursor {
                        turn_id: turn_id.clone(),
                        cursor: leaf.to_owned(),
                    }));
                }
                self.turn = None;
                self.settled = Some(turn_id.clone());
                out.push(Action::Out(SessionOutput::TurnFinished { turn_id, status }));
                out
            }
        }
    }

    fn on_step(
        &mut self,
        turn_id: &TurnId,
        kind: StepKind,
        ok: bool,
        v: &Value,
        error: String,
        now: Millis,
    ) -> Vec<Action> {
        if self.current_turn() != Some(turn_id) {
            return Vec::new();
        }
        if !ok {
            return match kind {
                // A cancelled compaction answers as a failure too: that is a stop.
                StepKind::Compact if self.interrupting() => self.finish(now),
                StepKind::Prompt
                | StepKind::Compact
                | StepKind::Tier(_)
                | StepKind::Model(_)
                | StepKind::Thinking(_) => {
                    if let Some(t) = self.turn.as_mut() {
                        t.failure = Some(error);
                        t.steps.clear();
                    }
                    self.finish(now)
                }
            };
        }
        match kind {
            StepKind::Model(slug) => {
                self.applied_model = slug;
                self.window = wire::context_window(&v["data"]).or(self.window);
                self.next_step()
            }
            StepKind::Thinking(level) => {
                self.applied_thinking = Some(level);
                self.next_step()
            }
            StepKind::Tier(tier) => {
                let handled = v["data"]["disposition"]
                    .as_str()
                    .is_none_or(|d| d == "handled");
                if !handled {
                    if let Some(t) = self.turn.as_mut() {
                        t.failure =
                            Some("Ochre's Pi extension did not apply the service tier.".into());
                        t.steps.clear();
                    }
                    return self.finish(now);
                }
                self.tier_may_be_set = tier.is_some();
                self.next_step()
            }
            StepKind::Prompt => {
                let mut out = self.next_step();
                // An extension command ran: Pi may emit no agent events for it.
                if v["data"]["disposition"] == "handled" && out.is_empty() {
                    out.push(self.request(
                        json!({ "type": "get_state" }),
                        Pending::Probe(turn_id.clone()),
                    ));
                }
                out
            }
            StepKind::Compact => self.finish(now),
        }
    }

    // ---- events ----

    fn on_event(&mut self, kind: &str, v: &Value, now: Millis) -> Vec<Action> {
        match kind {
            "agent_start" => {
                if let Some(t) = self.turn.as_mut() {
                    t.saw_activity = true;
                    t.aborted = false;
                }
                Vec::new()
            }
            "message_start" => {
                if v["message"]["role"] == "assistant"
                    && let Some(t) = self.turn.as_mut()
                {
                    t.saw_activity = true;
                    t.message += 1;
                }
                Vec::new()
            }
            "message_update" => self.on_message_update(v, now),
            "message_end" => self.on_message_end(v, now),
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
                self.on_tool(kind, v, now)
            }
            "compaction_start" => {
                let Some(turn) = self.turn.as_mut() else {
                    return Vec::new();
                };
                let slot = Slot {
                    id: ItemId::new(),
                    at: now,
                };
                let before = v["tokensBefore"].as_u64();
                turn.compaction = Some((
                    Slot {
                        id: slot.id.clone(),
                        at: slot.at,
                    },
                    before,
                ));
                vec![self.item(
                    ItemKind::Compaction {
                        before,
                        after: None,
                        running: true,
                        failed: None,
                        stopped: false,
                    },
                    slot.id,
                    slot.at,
                )]
            }
            "compaction_end" => self.on_compaction_end(v, now),
            "auto_retry_start" => {
                let attempt = v["attempt"].as_u64().unwrap_or(1);
                let max = v["maxAttempts"].as_u64().unwrap_or(attempt);
                let message = format!(
                    "{} (attempt {attempt} of {max})",
                    v["errorMessage"]
                        .as_str()
                        .unwrap_or("Pi provider request failed.")
                );
                self.notice("Retrying the provider request", &message, now)
            }
            "auto_retry_end" => {
                if v["success"] == true {
                    if let Some(t) = self.turn.as_mut() {
                        t.failure = None;
                    }
                } else if let Some(t) = self.turn.as_mut() {
                    t.failure = Some(
                        v["finalError"]
                            .as_str()
                            .unwrap_or("Pi auto-retry failed.")
                            .to_owned(),
                    );
                }
                Vec::new()
            }
            "extension_ui_request" => self.on_ui_request(v, now),
            "extension_error" => {
                let extension = v["extensionPath"]
                    .as_str()
                    .and_then(|p| p.rsplit(['/', '\\']).next())
                    .map(|n| n.trim_end_matches(".ts").trim_end_matches(".js"))
                    .filter(|n| !n.is_empty())
                    .unwrap_or("A Pi extension");
                let mut message = format!("{extension} failed");
                if let Some(event) = v["event"].as_str() {
                    message.push_str(&format!(" during {event}"));
                }
                message.push('.');
                if let Some(detail) = v["error"].as_str().map(str::trim).filter(|d| !d.is_empty()) {
                    message.push_str("\n\n");
                    message.push_str(&detail.chars().take(2000).collect::<String>());
                }
                if self.turn.is_none() {
                    return Vec::new();
                }
                vec![self.item(ItemKind::Error { message }, ItemId::new(), now)]
            }
            "agent_settled" => {
                let Some(turn) = self.turn.as_mut() else {
                    return Vec::new();
                };
                turn.aborted = v["aborted"] == true;
                if turn.finishing.is_some() {
                    return Vec::new();
                }
                let id = turn.id.clone();
                vec![self.request(json!({ "type": "get_state" }), Pending::Probe(id))]
            }
            _ => Vec::new(),
        }
    }

    fn stream(&mut self, key: String, reasoning: bool, now: Millis) -> &mut Stream {
        let turn = self.turn.get_or_insert_with(TurnState::default);
        turn.streams.entry(key).or_insert_with(|| Stream {
            slot: Slot {
                id: ItemId::new(),
                at: now,
            },
            text: String::new(),
            reasoning,
            done: false,
        })
    }

    fn complete_stream(&mut self, key: &str, final_text: Option<&str>) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let Some(stream) = turn.streams.get_mut(key) else {
            return Vec::new();
        };
        if stream.done {
            return Vec::new();
        }
        stream.done = true;
        if let Some(text) = final_text {
            stream.text = text.to_owned();
        }
        if stream.text.trim().is_empty() {
            return Vec::new();
        }
        let (id, at, text, reasoning) = (
            stream.slot.id.clone(),
            stream.slot.at,
            stream.text.clone(),
            stream.reasoning,
        );
        vec![self.item(
            if reasoning {
                ItemKind::Reasoning { text }
            } else {
                ItemKind::AssistantText { text }
            },
            id,
            at,
        )]
    }

    fn on_message_update(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        turn.saw_activity = true;
        let delta = &v["assistantMessageEvent"];
        let (Some(kind), index) = (
            delta["type"].as_str(),
            delta["contentIndex"].as_u64().unwrap_or(0),
        ) else {
            return Vec::new();
        };
        let key = format!("m{}:{index}", turn.message);
        match kind {
            "text_start" | "thinking_start" => {
                // A provider that reconnects mid-block starts it again: the earlier text is abandoned.
                if let Some(s) = turn.streams.get_mut(&key)
                    && !s.done
                {
                    s.text.clear();
                }
                Vec::new()
            }
            "text_delta" | "thinking_delta" => {
                let reasoning = kind == "thinking_delta";
                let text = delta["delta"].as_str().unwrap_or_default().to_owned();
                let turn_id = turn.id.clone();
                let stream = self.stream(key, reasoning, now);
                stream.text.push_str(&text);
                if reasoning || text.is_empty() {
                    return Vec::new();
                }
                vec![Action::Out(SessionOutput::TextDelta {
                    turn_id,
                    item_id: stream.slot.id.clone(),
                    text,
                })]
            }
            "text_end" | "thinking_end" => {
                let reasoning = kind == "thinking_end";
                let content = delta["content"]
                    .as_str()
                    .or_else(|| delta["thinking"].as_str())
                    .map(str::to_owned);
                self.stream(key.clone(), reasoning, now);
                self.complete_stream(&key, content.as_deref())
            }
            _ => Vec::new(),
        }
    }

    fn complete_open_streams(&mut self) -> Vec<Action> {
        let Some(turn) = self.turn.as_ref() else {
            return Vec::new();
        };
        let mut keys: Vec<String> = turn
            .streams
            .iter()
            .filter(|(_, s)| !s.done)
            .map(|(k, _)| k.clone())
            .collect();
        keys.sort();
        keys.iter()
            .flat_map(|k| self.complete_stream(k, None))
            .collect()
    }

    fn on_message_end(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        // What an extension shows in Pi's own window (`pi.sendMessage` with `display`).
        if v["message"]["role"] == "custom" {
            let text = Self::content_text(&v["message"]["content"]);
            if v["message"]["display"] != true || text.is_empty() {
                return Vec::new();
            }
            return self.notice("Pi", &text, now);
        }
        if self.turn.is_none() || v["message"]["role"] != "assistant" {
            return Vec::new();
        }
        let message = &v["message"];
        let mut out = self.complete_open_streams();
        if message["stopReason"] == "error"
            && let Some(t) = self.turn.as_mut()
            && t.failure.is_none()
        {
            t.failure = Some(
                message["errorMessage"]
                    .as_str()
                    .unwrap_or("Pi reported a model error.")
                    .to_owned(),
            );
        }
        // The window of the model that answered.
        if let (Some(provider), Some(id)) =
            (message["provider"].as_str(), message["model"].as_str())
            && let Some(model) = self
                .models
                .iter()
                .find(|m| m["provider"] == provider && m["id"] == id)
        {
            self.window = wire::context_window(model).or(self.window);
        }
        let usage = &message["usage"];
        let total = usage["totalTokens"].as_u64().unwrap_or_else(|| {
            ["input", "output", "cacheRead", "cacheWrite"]
                .iter()
                .map(|k| usage[*k].as_u64().unwrap_or(0))
                .sum()
        });
        if total > 0 {
            out.push(Action::Out(SessionOutput::ContextUsage {
                used: total,
                window: self.window,
            }));
        }
        out
    }

    /// Pi's tools as Ochre's tool-call names and inputs.
    fn tool_view(name: &str, args: &Value) -> (String, Value) {
        let path = args["path"].as_str().or_else(|| args["file_path"].as_str());
        // Pi drops one leading `@` before it opens the file.
        let path = path.map(|p| {
            p.strip_prefix('@')
                .filter(|p| matches!(name, "edit" | "write" | "read") && !p.trim().is_empty())
                .unwrap_or(p)
        });
        let mut input = args.clone();
        if let (Some(path), Some(obj)) = (path, input.as_object_mut()) {
            if obj.contains_key("path") {
                obj.insert("path".into(), json!(path));
            }
            obj.insert("file_path".into(), json!(path));
        }
        let name = match name {
            "bash" | "powershell" => "Bash",
            "edit" => "Edit",
            "write" => "Write",
            "read" => "Read",
            "grep" => "Grep",
            "find" => "Glob",
            "ls" => "LS",
            other => other,
        };
        (name.to_owned(), input)
    }

    fn content_text(content: &Value) -> String {
        match content {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect(),
            _ => String::new(),
        }
    }

    fn on_tool(&mut self, kind: &str, v: &Value, now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let Some(call) = v["toolCallId"].as_str().map(str::to_owned) else {
            return Vec::new();
        };
        turn.saw_activity = true;
        let name = v["toolName"].as_str().unwrap_or("tool");
        if kind == "tool_execution_start" {
            turn.tool_args.insert(call.clone(), v["args"].clone());
        }
        if kind == "tool_execution_update" {
            return Vec::new();
        }
        let args = if v["args"].is_null() {
            turn.tool_args.get(&call).cloned().unwrap_or(Value::Null)
        } else {
            v["args"].clone()
        };
        let slot = turn.tools.entry(call.clone()).or_insert_with(|| Slot {
            id: ItemId::new(),
            at: now,
        });
        let (id, at) = (slot.id.clone(), slot.at);
        let done = kind == "tool_execution_end";
        let (view_name, input) = Self::tool_view(name, &args);
        let output = done.then(|| {
            let content = &v["result"]["content"];
            Self::content_text(content) + &crate::tool_images::hung_on(content)
        });
        vec![self.item(
            ItemKind::ToolCall {
                call_id: call,
                name: view_name,
                input,
                output,
                is_error: done && v["isError"] == true,
            },
            id,
            at,
        )]
    }

    fn on_compaction_end(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let (slot, before) = turn.compaction.take().unwrap_or((
            Slot {
                id: ItemId::new(),
                at: now,
            },
            None,
        ));
        let result = &v["result"];
        let kind = if result.is_null() {
            if v["aborted"] == true {
                ItemKind::Compaction {
                    before,
                    after: None,
                    running: false,
                    failed: None,
                    stopped: true,
                }
            } else {
                ItemKind::Compaction {
                    before,
                    after: None,
                    running: false,
                    failed: Some(
                        v["errorMessage"]
                            .as_str()
                            .unwrap_or("Pi context compaction failed.")
                            .chars()
                            .take(1000)
                            .collect(),
                    ),
                    stopped: false,
                }
            }
        } else {
            // Compaction that will retry clears the overflow failure it came from.
            if v["willRetry"] == true {
                turn.failure = None;
            }
            ItemKind::Compaction {
                before: result["tokensBefore"].as_u64().or(before),
                after: result["estimatedTokensAfter"].as_u64(),
                running: false,
                failed: None,
                stopped: false,
            }
        };
        vec![self.item(kind, slot.id, slot.at)]
    }

    // ---- dialogs ----

    fn on_ui_request(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        let method = v["method"].as_str().unwrap_or_default();
        match method {
            "notify" => {
                let message = v["message"].as_str().unwrap_or_default();
                if message.is_empty() {
                    return Vec::new();
                }
                let title = match v["notifyType"].as_str() {
                    Some("error") => "Pi error",
                    Some("warning") => "Pi warning",
                    _ => "Pi",
                };
                self.notice(title, message, now)
            }
            "select" | "confirm" | "input" | "editor" => {
                let Some(native) = v["id"].as_str().map(str::to_owned) else {
                    return Vec::new();
                };
                let Some(turn_id) = self.current_turn().cloned() else {
                    // Nothing to show it on: cancel so Pi is not stuck.
                    return vec![Action::Write(
                        json!({ "type": "extension_ui_response", "id": native, "cancelled": true }),
                    )];
                };
                let title = v["title"].as_str().unwrap_or(method).to_owned();
                let key = format!(
                    "{}:{title}{}",
                    title.len(),
                    v["message"].as_str().unwrap_or_default()
                );
                if method == "confirm" && self.session_approvals.contains(&key) {
                    return vec![Action::Write(
                        json!({ "type": "extension_ui_response", "id": native, "confirmed": true }),
                    )];
                }
                let (kind, served) = match method {
                    "confirm" => {
                        match Self::approval(&title, v["message"].as_str().unwrap_or_default()) {
                            Some(kind) => (kind, Served::Confirm(key)),
                            None => {
                                let question = v["message"]
                                    .as_str()
                                    .filter(|m| !m.trim().is_empty())
                                    .map_or_else(|| title.clone(), |m| format!("{title}\n\n{m}"));
                                (
                                    RequestKind::Questions {
                                        questions: vec![Question {
                                            question: question.clone(),
                                            header: title.clone(),
                                            options: ["Yes", "No"]
                                                .iter()
                                                .map(|o| QuestionOption {
                                                    label: (*o).into(),
                                                    description: String::new(),
                                                })
                                                .collect(),
                                            multi_select: false,
                                            initial_answer: None,
                                            min_selections: None,
                                        }],
                                    },
                                    Served::ConfirmQuestion(question),
                                )
                            }
                        }
                    }
                    _ => {
                        let detail = ["message", "placeholder"]
                            .iter()
                            .filter_map(|k| v[*k].as_str())
                            .find(|t| !t.trim().is_empty());
                        let question = detail.map_or_else(|| title.clone(), str::to_owned);
                        let options = if method == "select" {
                            v["options"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .map(|o| QuestionOption {
                                    label: o.to_owned(),
                                    description: String::new(),
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        (
                            RequestKind::Questions {
                                questions: vec![Question {
                                    question: question.clone(),
                                    header: if detail.is_some() {
                                        title
                                    } else {
                                        "Question".into()
                                    },
                                    options,
                                    multi_select: false,
                                    initial_answer: (method == "editor").then(|| {
                                        v["prefill"].as_str().unwrap_or_default().to_owned()
                                    }),
                                    min_selections: None,
                                }],
                            },
                            Served::Question(question),
                        )
                    }
                };
                self.requests.insert(native.clone(), served);
                let request = Request {
                    id: RequestId::new(),
                    thread_id: self.thread_id.clone(),
                    turn_id,
                    native_id: native.clone(),
                    kind,
                    decision: None,
                    created_at: now,
                };
                // Pi treats zero as no timeout and a negative one as already expired.
                if let Some(timeout) = v["timeout"].as_i64().filter(|t| *t != 0) {
                    self.expiries
                        .insert(native, (now + timeout.max(0), request.clone()));
                }
                vec![Action::Out(SessionOutput::Request(request))]
            }
            _ => Vec::new(),
        }
    }

    /// The approval card of a tool Ochre's extension asks about (`Allow <tool>?` with the call's
    /// input as JSON), or `None` for an extension's own dialog.
    fn approval(title: &str, message: &str) -> Option<RequestKind> {
        let tool = title.strip_prefix("Allow ")?.strip_suffix('?')?;
        if tool.is_empty() || tool.contains(char::is_whitespace) {
            return None;
        }
        let args = serde_json::from_str::<Value>(message)
            .unwrap_or_else(|_| json!({ "summary": message }));
        let (name, input) = Self::tool_view(tool, &args);
        Some(RequestKind::ToolApproval {
            tool_name: name,
            input,
            session_grant: true,
        })
    }

    // ---- ending a turn ----

    fn finish(&mut self, now: Millis) -> Vec<Action> {
        let _ = now;
        let Some(turn) = self.turn.as_ref() else {
            return Vec::new();
        };
        if turn.finishing.is_some() {
            return Vec::new();
        }
        let mut out = self.complete_open_streams();
        self.requests.clear();
        self.expiries.clear();
        let Some(turn) = self.turn.as_mut() else {
            return out;
        };
        let status = if turn.interrupted || turn.aborted {
            TurnStatus::Interrupted
        } else if let Some(message) = turn.failure.clone() {
            TurnStatus::Failed { message }
        } else {
            TurnStatus::Completed
        };
        if let Some((slot, before)) = turn.compaction.take() {
            let kind = ItemKind::Compaction {
                before,
                after: None,
                running: false,
                failed: None,
                stopped: true,
            };
            out.push(self.item(kind, slot.id, slot.at));
        }
        let Some(turn) = self.turn.as_mut() else {
            return out;
        };
        turn.finishing = Some(status);
        let id = turn.id.clone();
        out.push(self.request(json!({ "type": "get_entries" }), Pending::Entries(id)));
        out
    }

    /// The process died or never answered: the turn ends with `message`.
    pub fn fail_turn(&mut self, message: String) -> Option<TurnId> {
        let turn = self.turn.take()?;
        self.fatal = Some(message);
        Some(turn.id)
    }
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

impl Drop for Proc {
    fn drop(&mut self) {
        // `pi` is a `.cmd` shim around Node.js on Windows, and extensions start children of
        // their own: take down the whole tree, as T3 does.
        #[cfg(windows)]
        if let Some(pid) = self.child.id() {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn start(
    config: &SessionConfig,
    args: Vec<String>,
    env: Vec<(String, String)>,
) -> std::io::Result<Proc> {
    let mut cmd = Command::new(&config.binary);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(&config.cwd)
        // On stdin EOF Pi quits without its SIGTERM handler: the pipe stays open until Ochre stops it.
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
            tracing::debug!(len = line.len(), "pi stderr");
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

/// A message as Pi's prompt: its text with attachments named, and images inline. The thread's
/// other folders are named, since Pi has no add-dir.
fn user_input(config: &SessionConfig, text: &str) -> (String, Vec<(String, String)>) {
    let expanded = super::attachments::expand(text, &config.attachments, true);
    let folders: Vec<String> = config
        .folders
        .iter()
        .chain(&config.extra_roots)
        .map(|f| f.display().to_string())
        .collect();
    let mut message = expanded.text;
    if !folders.is_empty() {
        message = format!(
            "This thread also works in these folders: {}\n\n{message}",
            folders.join(", ")
        );
    }
    (message, expanded.images)
}

/// A session's Pi arguments and environment.
type Launched = (Vec<String>, Vec<(String, String)>);

struct Session {
    config: SessionConfig,
    tr: Translator,
    proc: Option<Proc>,
    queue: VecDeque<(TurnId, String)>,
    deadline: Option<tokio::time::Instant>,
    abort_by: Option<tokio::time::Instant>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
    /// The turn running and whether a prediction may follow it: not a continuation or a slash
    /// command, which the user does not carry on from.
    predictable: Option<(TurnId, bool)>,
    /// The latest prediction; a newer turn supersedes it.
    sampler: Option<tokio::task::JoinHandle<()>>,
}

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

    /// Ends the open turn and every queued one as failed.
    fn fail_all(&mut self, message: String) {
        let current = self.tr.fail_turn(message.clone());
        let queued: Vec<TurnId> = self.queue.drain(..).map(|(t, _)| t).collect();
        for turn_id in current.into_iter().chain(queued) {
            self.send(SessionOutput::TurnFinished {
                turn_id,
                status: TurnStatus::Failed {
                    message: message.clone(),
                },
            });
        }
        self.tr.reset_process();
        self.abort_by = None;
    }

    async fn apply(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Write(v) => self.write(&v).await,
                Action::Out(SessionOutput::TurnFinished { turn_id, status }) => {
                    self.abort_by = None;
                    if status == TurnStatus::Completed
                        && self.predictable == Some((turn_id.clone(), true))
                    {
                        self.predict(turn_id.clone());
                    }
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
                Action::Out(o) => self.send(o),
            }
        }
    }

    /// T3's `runPromptSampler`: a copy of the session predicts the next message while the user
    /// reads the reply.
    fn predict(&mut self, turn_id: TurnId) {
        let Some(session_file) = self.tr.session_file().map(std::path::PathBuf::from) else {
            return;
        };
        let (model, thinking) = self.tr.applied();
        let (model, thinking) = (model.map(str::to_owned), thinking.map(str::to_owned));
        let config = self.config.clone();
        let out = self.out.clone();
        if let Some(old) = self.sampler.take() {
            old.abort();
        }
        self.sampler = Some(tokio::spawn(async move {
            let dir = config
                .attachments
                .parent()
                .unwrap_or(&config.cwd)
                .join("pi");
            let instructions = config.tools.ochre.as_ref().map_or_else(
                || crate::thread_mcp::instructions(false),
                |o| o.instructions(false),
            );
            let extension = wire::materialize_extension(&dir, &instructions).ok();
            let mcp = config
                .tools
                .ochre
                .as_ref()
                .map(|o| (o.url.as_str(), o.authorization.as_str()));
            // Approvals would wait on a user no one asks; the guard blocks every call instead.
            let env = wire::launch_env(
                &config.env,
                extension.as_deref(),
                PermissionMode::FullAccess,
                mcp,
            );
            let Some(text) = wire::sample_suggestion(wire::SuggestionRequest {
                binary: &config.binary,
                extra: &config.extra_args,
                env: &env,
                cwd: &config.cwd,
                session_file: &session_file,
                extension: extension.as_deref(),
                model: model.as_deref(),
                thinking: thinking.as_deref(),
            })
            .await
            else {
                return;
            };
            let _ = out.send((
                config.thread_id.clone(),
                SessionOutput::PromptSuggestion { turn_id, text },
            ));
        }));
    }

    /// The arguments and environment of this session's Pi, and its extension.
    fn launch(&self) -> Result<Launched, String> {
        let extra = wire::resolve_launch_args(&self.config.extra_args)?;
        let mcp = self
            .config
            .tools
            .ochre
            .as_ref()
            .map(|o| (o.url.as_str(), o.authorization.as_str()));
        let dir = self
            .config
            .attachments
            .parent()
            .unwrap_or(&self.config.cwd)
            .join("pi");
        let instructions = self.config.tools.ochre.as_ref().map_or_else(
            || crate::thread_mcp::instructions(false),
            |o| o.instructions(false),
        );
        let extension = wire::materialize_extension(&dir, &instructions);
        // Without the extension nothing enforces the permission mode.
        let extension = match extension {
            Ok(path) => Some(path),
            Err(e) if self.config.permission_mode == PermissionMode::FullAccess => {
                tracing::warn!(%e, "could not write Pi's extension");
                None
            }
            Err(e) => return Err(format!("Could not write Ochre's Pi extension: {e}")),
        };
        let session = self.tr.session_file().map(std::path::PathBuf::from);
        let args = wire::launch_args(&wire::Launch {
            args: &extra,
            session: session.as_deref(),
            extension: extension.as_deref(),
            ..Default::default()
        });
        let env = wire::launch_env(
            &self.config.env,
            extension.as_deref(),
            self.config.permission_mode,
            mcp,
        );
        Ok((args, env))
    }

    /// Starts the process and its handshake. A fork or rollback writes its branched session first.
    async fn open(&mut self) {
        if let Some(source) = self.tr.session_file().map(str::to_owned) {
            let source = std::path::PathBuf::from(source);
            if !source.is_file() {
                self.send(SessionOutput::ResetSession);
                self.fail_all(format!("Pi's session file {} is gone.", source.display()));
                return;
            }
            if self.config.fork || self.config.resume_at.is_some() {
                match wire::branch_session(
                    &source,
                    self.config.resume_at.as_deref(),
                    &self.config.cwd,
                ) {
                    Ok(file) => {
                        self.tr.use_session(file.display().to_string());
                        // The branch is the conversation now.
                        self.config.resume = Some(file.display().to_string());
                        self.config.resume_at = None;
                        self.config.fork = false;
                    }
                    Err(e) => {
                        let message = format!("Could not branch Pi's session: {e}");
                        self.send(SessionOutput::ResetSession);
                        self.fail_all(message);
                        return;
                    }
                }
            }
        }
        let (args, env) = match self.launch() {
            Ok(l) => l,
            Err(message) => {
                self.fail_all(message);
                return;
            }
        };
        match start(&self.config, args, env) {
            Ok(p) => {
                self.proc = Some(p);
                self.tr.reset_process();
                let begin = self.tr.begin();
                self.deadline = Some(tokio::time::Instant::now() + HANDSHAKE);
                self.apply(vec![begin]).await;
            }
            Err(e) => {
                let message = format!("Could not start Pi ({}): {e}", self.config.binary.display());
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
        if let Some(old) = self.sampler.take() {
            old.abort();
        }
        self.predictable = Some((
            turn_id.clone(),
            self.config.prompt_suggestions
                && !text.trim_start().starts_with('/')
                && !text.starts_with(crate::RESUME_PROMPT),
        ));
        let (message, images) = user_input(&self.config, &text);
        let actions = self.tr.prompt(turn_id.clone(), &message, &images);
        self.send(SessionOutput::TurnStarted(turn_id));
        self.apply(actions).await;
    }
}

async fn run(
    config: SessionConfig,
    mut rx: mpsc::UnboundedReceiver<SessionInput>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) {
    let mut s = Session {
        tr: Translator::new(&config),
        config,
        proc: None,
        queue: VecDeque::new(),
        deadline: None,
        abort_by: None,
        out,
        predictable: None,
        sampler: None,
    };
    loop {
        // Start the process (and the handshake) once a turn needs it.
        if s.tr.current_turn().is_none() && !s.queue.is_empty() && s.proc.is_none() {
            s.open().await;
        }
        // Start the next queued turn once Pi is open.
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
        let handshake = s.deadline.filter(|_| !s.tr.ready());
        let late = async {
            match handshake {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let expires = s.tr.next_expiry().map(|at| {
            tokio::time::Instant::now()
                + std::time::Duration::from_millis((at - now_ms()).max(0) as u64)
        });
        let expiry = async {
            match expires {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let abort_by = s.abort_by;
        let stuck = async {
            match abort_by {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            input = rx.recv() => match input {
                None | Some(SessionInput::Stop) => break,
                Some(
                    SessionInput::Tools(_)
                    | SessionInput::Settings { .. }
                    | SessionInput::InterruptSubagent { .. }
                    | SessionInput::StopBackground,
                ) => {}
                Some(SessionInput::Turn { turn_id, text, .. }) => s.queue.push_back((turn_id, text)),
                Some(SessionInput::Interrupt { turn_id }) => {
                    s.queue.retain(|(t, _)| t != &turn_id);
                    if s.tr.current_turn() == Some(&turn_id) {
                        let actions = s.tr.interrupt();
                        s.abort_by = Some(tokio::time::Instant::now() + ABORT_GRACE);
                        s.apply(actions).await;
                    }
                }
                Some(SessionInput::Steer { turn_id, item_id, text, .. }) => {
                    if s.tr.current_turn() == Some(&turn_id) {
                        let (message, images) = user_input(&s.config, &text);
                        let actions = s.tr.steer(&message, &images);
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
                Some(SessionInput::Control { reply, .. }) => {
                    let _ = reply.send(Err("Pi has no control requests.".to_owned()));
                }
            },
            () = late => {
                s.proc = None;
                s.deadline = None;
                s.fail_all("Pi did not answer in time. Check that `pi --mode rpc` runs.".into());
            }
            () = expiry => {
                let actions = s.tr.expire(now_ms());
                s.apply(actions).await;
            }
            () = stuck => {
                s.abort_by = None;
                let actions = s.tr.abort_timed_out(now_ms());
                s.apply(actions).await;
            }
            line = line => match line {
                Ok(Some(line)) => {
                    let actions = s.tr.on_line(&line, now_ms());
                    s.apply(actions).await;
                    if let Some(message) = s.tr.take_fatal() {
                        s.proc = None;
                        s.fail_all(message);
                    }
                }
                Ok(None) | Err(_) => {
                    let mut p = s.proc.take();
                    let code = match p.as_mut() {
                        Some(p) => p.child.wait().await.ok().and_then(|c| c.code()),
                        None => None,
                    };
                    let tail = p
                        .as_ref()
                        .and_then(|p| p.stderr_tail.lock().ok().map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n")))
                        .unwrap_or_default();
                    let mut message = format!("Pi exited (code {}).", code.map_or("unknown".into(), |c| c.to_string()));
                    if !tail.is_empty() {
                        message.push('\n');
                        message.push_str(&tail);
                    }
                    // An idle exit is not a failure; a turn in flight, or a start that never got
                    // ready, is.
                    if s.tr.ready() && s.tr.current_turn().is_none() {
                        s.tr.reset_process();
                    } else {
                        s.fail_all(message);
                    }
                }
            }
        }
    }
    if let Some(sampler) = s.sampler.take() {
        sampler.abort();
    }
    s.fail_all("The session stopped.".to_owned());
}
