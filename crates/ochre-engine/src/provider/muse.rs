//! Muse Code over `muse serve`: the Muse Session Protocol, NDJSON JSON-RPC 2.0 on stdio, one
//! process per thread. Ochre initializes, asks `model/list`, then starts (or resumes) a session
//! it names itself with a UUIDv7, sets the model, and sends each turn with `turn/start`; items,
//! approvals and questions arrive as notifications and become timeline rows and cards. T3's
//! `MuseAdapterV2` is the reference; what is left out is listed in HANDOFF.md.

use super::muse_wire as wire;
use super::{Capabilities, SessionConfig, SessionInput, SessionOutput, now_ms};
use ochre_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::mpsc;

pub const CAPABILITIES: Capabilities = ochre_wire::providers::MUSE_CAPABILITIES;

/// How long Muse has to answer the handshake and open the session.
const HANDSHAKE: Duration = Duration::from_secs(90);
/// How long a stopped turn waits for Muse to confirm before it ends as interrupted.
const INTERRUPT_GRACE: Duration = Duration::from_secs(30);
/// Items that start while Muse still retries are housekeeping; model output ends the retry.
const MODEL_OUTPUT: [&str; 3] = ["agentMessage", "reasoning", "toolCall"];
/// Tools whose own rows (the plan, a question card, the workflow row) replace the generic one.
const NATIVE_ROWS: [&str; 3] = ["write_todos", "request_user_input", "workflow"];
const LABEL: &str = "Muse Code";

#[derive(Debug, PartialEq)]
pub enum Action {
    Out(SessionOutput),
    Write(Value),
    /// A command Muse refused without admitting it, sent again after the delay.
    Later(Duration, Value),
}

#[derive(Debug)]
enum Pending {
    Initialize,
    Models,
    Open,
    ApprovalMode,
    SetModel(TurnId),
    TurnStart(TurnId),
    Compact(TurnId),
    Steer,
    Interrupt,
    Decide,
    Answer,
}

/// What a command needs to be sent again as it was.
#[derive(Debug, Clone)]
struct Retry {
    method: &'static str,
    params: Value,
    attempts: u32,
}

#[derive(Debug, Clone)]
struct Slot {
    id: ItemId,
    at: Millis,
}

#[derive(Debug)]
struct OpenRequest {
    turn: TurnId,
    request: Request,
    params: Value,
    /// Ochre answered it; Muse's `resolved` needs no second card update.
    answered: bool,
    /// Question text to Muse's question id.
    ids: Vec<(String, String)>,
}

#[derive(Debug)]
struct RetryRow {
    method: String,
    slot: Slot,
    cause: String,
    running: bool,
}

#[derive(Debug, Default)]
struct TurnState {
    id: TurnId,
    native: String,
    joined: HashSet<String>,
    items: HashMap<String, Value>,
    slots: HashMap<String, Slot>,
    started_children: HashSet<String>,
    done_children: HashSet<String>,
    settled: HashSet<String>,
    retries: Vec<RetryRow>,
    plan: Option<Slot>,
    interrupted: bool,
    compact: bool,
    context_before: Option<u64>,
    finishing: bool,
    /// The prompt, kept while the model is being set.
    held: Option<Held>,
    /// The context parts it carried, known to Muse once it completed.
    told: Context,
}

#[derive(Debug)]
struct Held {
    text: String,
    images: Vec<(String, String)>,
    context: Context,
}

/// What Ochre tells the agent besides the message, by name. Muse keeps a turn's input in its
/// history, so each part goes again only when it changed or the history was summarized.
type Context = Vec<(String, String)>;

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
    full_access: bool,
    cwd: std::path::PathBuf,
    roots: Vec<String>,
    mcp: Option<(String, String)>,
    session_id: String,
    /// The session exists on Muse's side: the next process resumes it.
    resuming: bool,
    next_id: i64,
    pending: HashMap<i64, (Pending, Option<Retry>)>,
    phase: Phase,
    granted_mcp: bool,
    models: Vec<(String, Vec<crate::models::ModelOption>)>,
    default_model: Option<String>,
    applied_model: Option<String>,
    turn: Option<TurnState>,
    last_turn: Option<TurnId>,
    /// The context parts in Muse's history.
    told: HashMap<String, String>,
    requests: HashMap<String, OpenRequest>,
    usage: Option<Value>,
    context_used: Option<u64>,
    fatal: Option<String>,
    gone: bool,
}

impl Translator {
    pub fn new(config: &SessionConfig) -> Self {
        let mut roots = vec![wire::workspace_root(&config.cwd)];
        for extra in config.folders.iter().chain(&config.extra_roots) {
            let root = wire::workspace_root(extra);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        Self {
            thread_id: config.thread_id.clone(),
            model: config.model.clone().filter(|m| !m.is_empty()),
            options: config.model_options.clone(),
            full_access: config.permission_mode == PermissionMode::FullAccess,
            cwd: wire::canonical_plain(&config.cwd),
            roots,
            mcp: config
                .tools
                .ochre
                .as_ref()
                .map(|o| (o.url.clone(), o.authorization.clone())),
            session_id: config.resume.clone().unwrap_or_else(wire::mint_id),
            resuming: config.resume.is_some(),
            next_id: 0,
            pending: HashMap::new(),
            phase: Phase::Closed,
            granted_mcp: false,
            models: Vec::new(),
            default_model: None,
            applied_model: None,
            turn: None,
            last_turn: None,
            told: HashMap::new(),
            requests: HashMap::new(),
            usage: None,
            context_used: None,
            fatal: None,
            gone: false,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn current_turn(&self) -> Option<&TurnId> {
        self.turn.as_ref().map(|t| &t.id)
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    pub fn take_fatal(&mut self) -> Option<String> {
        self.fatal.take()
    }

    /// The saved session is gone from Muse: the thread starts a fresh one.
    pub fn take_gone(&mut self) -> bool {
        std::mem::take(&mut self.gone)
    }

    pub fn interrupting(&self) -> bool {
        self.turn.as_ref().is_some_and(|t| t.interrupted)
    }

    pub fn compacting(&self) -> bool {
        self.turn.as_ref().is_some_and(|t| t.compact)
    }

    /// Forget what a dead process knew; the next one resumes the same session.
    pub fn reset_process(&mut self) {
        self.pending.clear();
        self.requests.clear();
        self.phase = Phase::Closed;
        self.next_id = 0;
        self.applied_model = None;
    }

    fn call(&mut self, method: &'static str, params: Value, pending: Pending) -> Action {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.insert(id, (pending, None));
        Action::Write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
    }

    /// A command: it carries its client command id and, for `turn/start`, may be sent again.
    fn command(
        &mut self,
        method: &'static str,
        params: Value,
        command_id: Option<&str>,
        pending: Pending,
        retry: bool,
    ) -> Action {
        let id = command_id.map_or_else(wire::mint_id, str::to_owned);
        let mut params = wire::with_command_id(params, &id);
        if let Some(o) = params.as_object_mut() {
            o.insert("sessionId".into(), json!(self.session_id));
        }
        self.next_id += 1;
        let rpc = self.next_id;
        self.pending.insert(
            rpc,
            (
                pending,
                retry.then(|| Retry {
                    method,
                    params: params.clone(),
                    attempts: 1,
                }),
            ),
        );
        Action::Write(json!({ "jsonrpc": "2.0", "id": rpc, "method": method, "params": params }))
    }

    pub fn begin(&mut self) -> Action {
        self.phase = Phase::Opening;
        self.call(
            "initialize",
            wire::initialize_params(false),
            Pending::Initialize,
        )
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

    fn notice(&self, title: &str, message: &str, now: Millis) -> Vec<Action> {
        if self.turn.is_none() {
            return Vec::new();
        }
        vec![self.item(
            ItemKind::Notice {
                title: title.into(),
                message: message.into(),
            },
            ItemId::new(),
            now,
        )]
    }

    // ---- turns ----

    /// The model Muse should run: the thread's choice, else the catalog's default.
    fn target_model(&self) -> Option<String> {
        self.model
            .clone()
            .filter(|m| m != wire::DEFAULT_MODEL)
            .or_else(|| self.default_model.clone())
    }

    fn effort(&self, model: Option<&str>) -> Option<String> {
        let options = model
            .and_then(|m| self.models.iter().find(|(id, _)| id == m))
            .map(|(_, o)| o.as_slice())
            .or_else(|| self.models.first().map(|(_, o)| o.as_slice()));
        match options {
            Some(options) => wire::resolve_effort(
                options,
                self.options.get("reasoningEffort").map(String::as_str),
            ),
            // No catalog: the user's pick, if it is an effort Muse knows.
            None => self
                .options
                .get("reasoningEffort")
                .filter(|e| wire::effort_label(e).is_some())
                .cloned(),
        }
    }

    /// The first part of a turn: what the agent is told about where it runs.
    fn runtime_info(&self, extra: &Context, model: Option<&str>, effort: Option<&str>) -> String {
        let mut text = format!(
            "<runtime_info>In case you're asked: you are running in Ochre through the Muse Code harness{}{}. No need to mention this otherwise.</runtime_info>",
            model.map_or_else(String::new, |m| format!(", as {m}")),
            effort.map_or_else(String::new, |e| format!(" with {e} reasoning effort")),
        );
        for (_, part) in extra {
            text.push_str("\n\n");
            text.push_str(part);
        }
        text
    }

    /// A turn's prompt. `context` is Ochre's instructions and notes; `images` are
    /// `(media type, base64)`.
    pub fn prompt(
        &mut self,
        turn_id: TurnId,
        text: &str,
        images: &[(String, String)],
        context: &Context,
    ) -> Vec<Action> {
        let native = wire::mint_id();
        let trimmed = text.trim();
        let compact = trimmed == "/compact" || trimmed.starts_with("/compact ");
        self.turn = Some(TurnState {
            id: turn_id.clone(),
            native: native.clone(),
            compact,
            context_before: self.context_used,
            ..Default::default()
        });
        self.last_turn = Some(turn_id.clone());
        if compact {
            return vec![self.command(
                "session/compact",
                json!({}),
                Some(&native),
                Pending::Compact(turn_id),
                false,
            )];
        }
        let target = self.target_model();
        if let Some(model) = target.filter(|m| self.applied_model.as_deref() != Some(m.as_str())) {
            if let Some(turn) = self.turn.as_mut() {
                turn.held = Some(Held {
                    text: text.to_owned(),
                    images: images.to_vec(),
                    context: context.clone(),
                });
            }
            return vec![self.command(
                "session/setModel",
                json!({ "model": { "modelId": model, "providerId": "meta" } }),
                None,
                Pending::SetModel(turn_id),
                false,
            )];
        }
        self.start_turn(&turn_id, text, images, context)
    }

    fn input_parts(&self, text: &str, images: &[(String, String)]) -> Vec<Value> {
        let mut parts = Vec::new();
        if !text.is_empty() {
            parts.push(json!({ "type": "text", "text": text }));
        }
        for (media, data) in images {
            parts.push(json!({ "type": "image", "base64Data": data, "mediaType": media }));
        }
        parts
    }

    fn start_turn(
        &mut self,
        turn_id: &TurnId,
        text: &str,
        images: &[(String, String)],
        context: &Context,
    ) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut().filter(|t| &t.id == turn_id) else {
            return Vec::new();
        };
        let unsaid: Context = context
            .iter()
            .filter(|(name, part)| self.told.get(name) != Some(part))
            .cloned()
            .collect();
        turn.told.clone_from(&unsaid);
        let native = turn.native.clone();
        let model = self.applied_model.clone().or_else(|| self.target_model());
        let effort = self.effort(model.as_deref());
        let mut input = vec![
            json!({ "type": "text", "text": self.runtime_info(&unsaid, model.as_deref(), effort.as_deref()) }),
        ];
        input.extend(self.input_parts(text, images));
        let mut params = json!({
            "input": input,
            "displayText": if text.is_empty() { "Image attachment" } else { text },
            // A resumed session keeps its old roots; edits are pinned to the current checkouts.
            "workspaceRoots": self.roots,
            "ifBusy": "queue",
        });
        if let Some(e) = effort {
            params["reasoningEffort"] = json!(e);
        }
        vec![self.command(
            "turn/start",
            params,
            Some(&native),
            Pending::TurnStart(turn_id.clone()),
            true,
        )]
    }

    /// A message for the running turn.
    pub fn steer(&mut self, text: &str, images: &[(String, String)]) -> Vec<Action> {
        let Some(turn) = self.turn.as_ref().filter(|t| !t.compact) else {
            return Vec::new();
        };
        let native = turn.native.clone();
        let input = self.input_parts(text, images);
        if input.is_empty() {
            return Vec::new();
        }
        vec![self.command(
            "turn/steer",
            json!({ "expectedTurnId": native, "input": input }),
            None,
            Pending::Steer,
            false,
        )]
    }

    /// Stops the turn. Muse runs a joined turn first, so Stop ends it too. A compaction cannot
    /// be stopped in place: the session ends the process.
    pub fn interrupt(&mut self) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        turn.interrupted = true;
        if turn.compact {
            return Vec::new();
        }
        let native = turn.native.clone();
        let joined: Vec<String> = turn.joined.iter().cloned().collect();
        let mut out = Vec::new();
        for id in joined.into_iter().chain([native]) {
            out.push(self.command(
                "turn/interrupt",
                json!({ "turnId": id }),
                None,
                Pending::Interrupt,
                false,
            ));
        }
        out
    }

    /// Muse never confirmed the stop (or a compaction was stopped): the turn ends as interrupted.
    pub fn abort_timed_out(&mut self, now: Millis) -> Vec<Action> {
        if self.interrupting() {
            return self.finish(TurnStatus::Interrupted, now);
        }
        Vec::new()
    }

    fn refuse(&mut self, turn_id: &TurnId, message: String, now: Millis) -> Vec<Action> {
        if self.turn.as_ref().is_none_or(|t| &t.id != turn_id) {
            return Vec::new();
        }
        self.finish(TurnStatus::Failed { message }, now)
    }

    // ---- answers ----

    pub fn answer(&mut self, native_id: &str, decision: &RequestDecision) -> Vec<Action> {
        let Some(open) = self.requests.get(native_id) else {
            return Vec::new();
        };
        let params = open.params.clone();
        if !open.ids.is_empty() {
            return self.answer_questions(native_id, decision);
        }
        let choices: Vec<Value> = params["availableChoices"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let want = match decision {
            RequestDecision::Allow => wire::Want::Accept,
            RequestDecision::AllowSession => wire::Want::AcceptForSession,
            _ => wire::Want::Decline,
        };
        let choice = wire::pick_choice(&choices, want)
            .or_else(|| {
                (want == wire::Want::AcceptForSession)
                    .then(|| wire::pick_choice(&choices, wire::Want::Accept))
                    .flatten()
            })
            .cloned();
        let Some(choice) = choice else {
            return self.notice(
                LABEL,
                "Muse did not offer this approval decision.",
                now_ms(),
            );
        };
        if let Some(open) = self.requests.get_mut(native_id) {
            open.answered = true;
        }
        let mut body = json!({
            "approvalId": native_id,
            "requirementId": params["currentRequirementId"],
            "choiceId": choice["choiceId"],
        });
        if let RequestDecision::Deny { message: Some(m) } = decision
            && !m.trim().is_empty()
            && choice["acceptsFeedback"] == true
        {
            body["feedback"] = json!(m);
        }
        vec![self.command("approval/decide", body, None, Pending::Decide, false)]
    }

    fn answer_questions(&mut self, native_id: &str, decision: &RequestDecision) -> Vec<Action> {
        let Some(open) = self.requests.get_mut(native_id) else {
            return Vec::new();
        };
        open.answered = true;
        let questions = open.params["questions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let ids = open.ids.clone();
        let RequestDecision::Answer { answers } = decision else {
            return vec![self.command(
                "userInput/cancel",
                json!({ "userInputId": native_id, "reason": "The user declined to answer." }),
                None,
                Pending::Answer,
                false,
            )];
        };
        let mut out = Vec::new();
        for question in &questions {
            let id = question["id"].as_str().unwrap_or_default();
            let text = ids
                .iter()
                .find(|(_, qid)| qid == id)
                .map(|(t, _)| t.as_str())
                .unwrap_or_default();
            let raw = answers.get(text).map(String::as_str).unwrap_or_default();
            out.push(question_answer(question, raw));
        }
        if out.iter().any(Value::is_null) {
            return vec![self.command(
                "userInput/cancel",
                json!({ "userInputId": native_id, "reason": "The answer was empty." }),
                None,
                Pending::Answer,
                false,
            )];
        }
        vec![self.command(
            "userInput/answer",
            json!({ "userInputId": native_id, "answers": out }),
            None,
            Pending::Answer,
            false,
        )]
    }

    // ---- lines from Muse ----

    pub fn on_line(&mut self, line: &str, now: Millis) -> Vec<Action> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim_end_matches('\r')) else {
            return Vec::new();
        };
        if v["jsonrpc"] != "2.0" {
            return Vec::new();
        }
        match (v["method"].as_str(), v["id"].is_null()) {
            (Some(method), true) => self.on_notification(method, &v["params"], now),
            (Some(method), false) => self.on_server_request(method, &v["id"]),
            (None, false) => self.on_response(&v, now),
            (None, true) => Vec::new(),
        }
    }

    /// Server requests (`approval/request`, `userInput/request`) only announce what the
    /// notifications carry; they are answered empty. Anything else is refused.
    fn on_server_request(&mut self, method: &str, id: &Value) -> Vec<Action> {
        if method == "approval/request" || method == "userInput/request" {
            return vec![Action::Write(
                json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            )];
        }
        vec![Action::Write(json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32601, "message": format!("method not found: {method}"),
                       "data": { "kind": "methodNotFound", "retryable": false } },
        }))]
    }

    fn on_response(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        let Some(rpc) = v["id"].as_i64() else {
            return Vec::new();
        };
        let Some((pending, retry)) = self.pending.remove(&rpc) else {
            return Vec::new();
        };
        if v.get("error").is_some_and(|e| !e.is_null()) {
            let error = wire::WireError::from_frame(v);
            if error.retryable()
                && let Some(mut retry) = retry.filter(|r| r.attempts < 3)
            {
                self.next_id += 1;
                let id = self.next_id;
                let delay = Duration::from_millis(50 * 2u64.pow(retry.attempts));
                retry.attempts += 1;
                let frame = json!({ "jsonrpc": "2.0", "id": id, "method": retry.method, "params": retry.params });
                self.pending.insert(id, (pending, Some(retry)));
                return vec![Action::Later(delay, frame)];
            }
            return self.on_failure(pending, &error, now);
        }
        self.on_result(pending, &v["result"], now)
    }

    fn on_failure(
        &mut self,
        pending: Pending,
        error: &wire::WireError,
        now: Millis,
    ) -> Vec<Action> {
        let message = format!("Muse {}", error.message);
        match pending {
            Pending::Open if self.resuming && error.session_missing() => {
                self.gone = true;
                self.told.clear();
                self.fatal = Some("Muse's saved session is gone.".into());
                Vec::new()
            }
            Pending::Initialize | Pending::Open | Pending::ApprovalMode => {
                self.fatal = Some(format!(
                    "Muse could not open the session: {}",
                    error.message
                ));
                Vec::new()
            }
            Pending::Models => self.after_models(),
            Pending::SetModel(turn) | Pending::TurnStart(turn) | Pending::Compact(turn) => self
                .refuse(
                    &turn,
                    format!("Muse could not start the turn: {}", error.message),
                    now,
                ),
            Pending::Steer | Pending::Interrupt | Pending::Decide | Pending::Answer => {
                self.notice(LABEL, &message, now)
            }
        }
    }

    fn on_result(&mut self, pending: Pending, result: &Value, now: Millis) -> Vec<Action> {
        match pending {
            Pending::Initialize => {
                if let Err(e) = wire::check_initialize(result) {
                    self.fatal = Some(e);
                    return Vec::new();
                }
                self.granted_mcp = result["grantedCapabilities"]
                    .as_array()
                    .is_some_and(|g| g.iter().any(|c| c == "sessionMcp"));
                vec![
                    Action::Write(json!({ "jsonrpc": "2.0", "method": "initialized" })),
                    self.call("model/list", json!({}), Pending::Models),
                ]
            }
            Pending::Models => {
                if let Ok(catalog) = wire::catalog_of(result) {
                    self.default_model = catalog.current_model.clone();
                    self.models = catalog
                        .models
                        .iter()
                        .map(|(id, _)| {
                            (
                                id.clone(),
                                catalog.per_model.get(id).cloned().unwrap_or_default(),
                            )
                        })
                        .collect();
                }
                self.after_models()
            }
            Pending::Open => {
                if result["session"]["sessionId"].as_str() != Some(self.session_id.as_str()) {
                    self.fatal = Some("Muse returned a different session identity.".into());
                    return Vec::new();
                }
                if result["history"]["noneReason"] == "projectionUnavailable" {
                    self.fatal = Some(
                        "Muse cannot stream this session because its live view is unavailable."
                            .into(),
                    );
                    return Vec::new();
                }
                self.applied_model = result["session"]["modelId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| self.target_model());
                let resumed = self.resuming;
                self.resuming = true;
                let id = Action::Out(SessionOutput::SessionId(self.session_id.clone()));
                if resumed {
                    return vec![
                        id,
                        self.command(
                            "session/setApprovalMode",
                            json!({ "mode": wire::approval_mode(self.full_access) }),
                            None,
                            Pending::ApprovalMode,
                            false,
                        ),
                    ];
                }
                self.phase = Phase::Ready;
                vec![id]
            }
            Pending::ApprovalMode => {
                self.phase = Phase::Ready;
                Vec::new()
            }
            Pending::SetModel(turn_id) => {
                self.applied_model = self.target_model();
                let held = self.turn.as_mut().and_then(|t| t.held.take());
                match held {
                    Some(h) => self.start_turn(&turn_id, &h.text, &h.images, &h.context),
                    None => Vec::new(),
                }
            }
            Pending::TurnStart(_) => {
                let native = self.turn.as_ref().map(|t| t.native.as_str());
                if native.is_some() && result["turnId"].as_str() != native {
                    self.fatal =
                        Some("Muse admitted the turn under an unexpected identity.".into());
                }
                Vec::new()
            }
            Pending::Compact(turn) => {
                let status = result["status"].as_str().unwrap_or_default();
                match status {
                    "accepted" => Vec::new(),
                    "noop" => {
                        let reason = result["reason"]
                            .as_str()
                            .unwrap_or("Muse has no context to compact.")
                            .to_owned();
                        self.refuse(&turn, reason, now)
                    }
                    other => self.refuse(
                        &turn,
                        format!("Muse returned an unsupported compaction status: {other}"),
                        now,
                    ),
                }
            }
            Pending::Steer | Pending::Interrupt | Pending::Decide | Pending::Answer => Vec::new(),
        }
    }

    /// The catalog is known (or not): the session opens.
    fn after_models(&mut self) -> Vec<Action> {
        if self.mcp.is_some() && !self.granted_mcp {
            self.fatal =
                Some("Update Muse Code to a version that supports session MCP servers.".into());
            return Vec::new();
        }
        let config = self.mcp.as_ref().map(|(url, auth)| {
            json!({ "mcpServers": { "ochre": {
                "transport": "streamableHttp",
                // Muse's required default would fail runs when Ochre's tools are unreachable.
                "mode": "optional",
                "url": url,
                "headers": { "Authorization": auth },
            } } })
        });
        let full = self.full_access;
        if self.resuming {
            let mut params = json!({
                "excludeItems": true,
                "permissionProfile": wire::permission_profile(full),
            });
            if let Some(c) = config {
                params["config"] = c;
            }
            return vec![self.command("session/resume", params, None, Pending::Open, false)];
        }
        let mut params = json!({
            "workspaceRoot": self.cwd,
            "providerId": "meta",
            "approvalMode": wire::approval_mode(full),
            "permissionProfile": wire::permission_profile(full),
        });
        if let Some(model) = self.target_model() {
            params["modelId"] = json!(model);
        }
        if let Some(c) = config {
            params["config"] = c;
        }
        vec![self.command("session/start", params, None, Pending::Open, false)]
    }

    // ---- notifications ----

    fn owns(&self, native: &str) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|t| t.native == native || t.joined.contains(native))
    }

    fn on_notification(&mut self, method: &str, p: &Value, now: Millis) -> Vec<Action> {
        if method == "usage/changed" {
            self.usage = Some(p.clone());
            return wire::usage_to_limits(p)
                .map(|l| vec![Action::Out(SessionOutput::RateLimits(l))])
                .unwrap_or_default();
        }
        if p["sessionId"].as_str() != Some(self.session_id.as_str()) {
            return Vec::new();
        }
        let mut out = Vec::new();
        match method {
            "view/gap" => {
                self.fatal = Some("Muse delivery gap requires session recovery.".into());
            }
            "session/contextUsage" => {
                if let Some(used) = p["usedTokens"].as_u64() {
                    self.context_used = Some(used);
                    out.push(Action::Out(SessionOutput::ContextUsage {
                        used,
                        window: p["windowTokens"].as_u64().filter(|w| *w > 0),
                    }));
                }
            }
            "turn/started" => self.on_turn_started(p, &mut out),
            "turn/completed" => out.extend(self.on_turn_completed(p, now)),
            "item/started" | "item/updated" | "item/completed" => {
                out.extend(self.on_item(method, p, now));
            }
            "item/delta" => out.extend(self.on_delta(p)),
            "approval/requested" | "approval/updated" => {
                out.extend(self.on_approval(method, p, now))
            }
            "approval/resolved" | "userInput/settled" => out.extend(self.on_settled(method, p)),
            "userInput/requested" => out.extend(self.on_questions(p, now)),
            "session/tokenUsage" => out.extend(self.settle_retries(now)),
            "session/todoListChanged" => out.extend(self.on_todos(p, now)),
            "turn/retryScheduled" | "turn/modelRetryScheduled" => {
                out.extend(self.on_retry(method, p, now));
            }
            _ => {}
        }
        out
    }

    fn on_turn_started(&mut self, p: &Value, out: &mut Vec<Action>) {
        let Some(id) = p["turnId"].as_str() else {
            return;
        };
        match self.turn.as_mut() {
            Some(turn) => {
                if turn.native != id && !turn.compact {
                    turn.joined.insert(id.to_owned());
                }
            }
            // Muse starts a turn of its own (a subagent or workflow finished): it becomes a turn
            // of the thread, without a message.
            None if self.phase == Phase::Ready => {
                let turn_id = TurnId::new();
                self.turn = Some(TurnState {
                    id: turn_id.clone(),
                    native: id.to_owned(),
                    context_before: self.context_used,
                    ..Default::default()
                });
                self.last_turn = Some(turn_id.clone());
                out.push(Action::Out(SessionOutput::WakeTurn(turn_id)));
            }
            None => {}
        }
    }

    fn on_turn_completed(&mut self, p: &Value, now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_ref() else {
            return Vec::new();
        };
        if turn.compact || p["turnId"].as_str() != Some(turn.native.as_str()) {
            return Vec::new();
        }
        let interrupted = turn.interrupted;
        let error = &p["error"];
        let detail = error["message"]
            .as_str()
            .or(p["reason"].as_str())
            .map(str::to_owned);
        match p["terminal"].as_str() {
            Some("completed") => self.finish(TurnStatus::Completed, now),
            Some("cancelled") => self.finish(TurnStatus::Interrupted, now),
            _ if interrupted => self.finish(TurnStatus::Interrupted, now),
            _ => {
                let quota = error["quota"]["resetsAtMs"].as_i64();
                let limited =
                    !error["quota"].is_null() || wire::is_usage_limit_failure(detail.as_deref());
                let mut out = Vec::new();
                if limited {
                    out.push(Action::Out(SessionOutput::UsageLimit {
                        reset_at: wire::usage_limit_reset_at(
                            self.usage.as_ref(),
                            now,
                            quota,
                            detail.as_deref(),
                        ),
                        label: LABEL.into(),
                    }));
                }
                out.extend(self.finish(
                    TurnStatus::Failed {
                        message: detail.unwrap_or_else(|| "Muse turn failed.".into()),
                    },
                    now,
                ));
                out
            }
        }
    }

    // ---- items ----

    fn slot(&mut self, native: &str, now: Millis) -> Slot {
        let Some(turn) = self.turn.as_mut() else {
            return Slot {
                id: ItemId::new(),
                at: now,
            };
        };
        turn.slots
            .entry(native.to_owned())
            .or_insert_with(|| Slot {
                id: ItemId::new(),
                at: now,
            })
            .clone()
    }

    fn on_item(&mut self, method: &str, p: &Value, now: Millis) -> Vec<Action> {
        let item = p["item"].clone();
        let (Some(id), Some(kind)) = (item["itemId"].as_str(), item["kind"].as_str()) else {
            return Vec::new();
        };
        let (id, kind) = (id.to_owned(), kind.to_owned());
        let Some(turn) = self.turn.as_ref() else {
            return Vec::new();
        };
        if let Some(t) = item["turnId"].as_str()
            && !self.owns(t)
            && !(turn.compact && kind == "compaction")
        {
            return Vec::new();
        }
        let revision = item["revision"].as_i64().unwrap_or(0);
        if turn
            .items
            .get(&id)
            .is_some_and(|prev| prev["revision"].as_i64().unwrap_or(0) >= revision)
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        if method == "item/started" && MODEL_OUTPUT.contains(&kind.as_str()) {
            out.extend(self.settle_retries(now));
        }
        if let Some(turn) = self.turn.as_mut() {
            turn.items.insert(id.clone(), item.clone());
        }
        out.extend(self.publish(&id, None, now));
        if kind == "compaction" && wire::item_status(&item) == "completed" {
            self.told.clear();
            if let Some(turn) = self.turn.as_mut() {
                turn.told.clear();
            }
        }
        let compact_done = self.turn.as_ref().is_some_and(|t| t.compact)
            && kind == "compaction"
            && item["status"] != "inProgress";
        if compact_done {
            let status = match wire::item_status(&item) {
                "completed" => TurnStatus::Completed,
                "cancelled" => TurnStatus::Interrupted,
                _ => TurnStatus::Failed {
                    message: item["failureReason"]
                        .as_str()
                        .or(item["reason"].as_str())
                        .unwrap_or("Muse could not compact the conversation.")
                        .to_owned(),
                },
            };
            out.extend(self.finish(status, now));
        }
        out
    }

    /// One Muse item as the timeline's row (`terminal`: how an item still running ends with its
    /// turn).
    fn publish(
        &mut self,
        native: &str,
        terminal: Option<&'static str>,
        now: Millis,
    ) -> Vec<Action> {
        let Some(item) = self
            .turn
            .as_ref()
            .and_then(|t| t.items.get(native))
            .cloned()
        else {
            return Vec::new();
        };
        let kind = item["kind"].as_str().unwrap_or_default().to_owned();
        if kind == "userMessage" || kind == "reminderChild" {
            return Vec::new();
        }
        let status = terminal.unwrap_or_else(|| {
            let s = wire::item_status(&item);
            if s == "running" && kind == "subagent" && item["controlStatus"] == "resultReady" {
                "completed"
            } else {
                s
            }
        });
        if kind == "toolCall"
            && item["tool"]
                .as_str()
                .is_some_and(|t| NATIVE_ROWS.contains(&t))
            && status != "failed"
        {
            return Vec::new();
        }
        if kind == "subagent" {
            return self.publish_subagent(native, &item, status);
        }
        let slot = self.slot(native, now);
        let running = status == "running";
        let text = item["text"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                item["summary"].as_array().map(|s| {
                    s.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            })
            .or_else(|| item["fallbackText"].as_str().map(str::to_owned))
            .unwrap_or_default();
        match kind.as_str() {
            "agentMessage" => {
                if running || text.trim().is_empty() {
                    return Vec::new();
                }
                vec![self.item(ItemKind::AssistantText { text }, slot.id, slot.at)]
            }
            "reasoning" => {
                if running || text.trim().is_empty() {
                    return Vec::new();
                }
                vec![self.item(ItemKind::Reasoning { text }, slot.id, slot.at)]
            }
            "compaction" => {
                let before = self.turn.as_ref().and_then(|t| t.context_before);
                let failed = (status == "failed").then(|| {
                    item["failureReason"]
                        .as_str()
                        .or(item["reason"].as_str())
                        .unwrap_or("Muse context compaction failed.")
                        .chars()
                        .take(1000)
                        .collect()
                });
                vec![self.item(
                    ItemKind::Compaction {
                        before,
                        after: None,
                        running,
                        failed,
                        stopped: status == "cancelled",
                    },
                    slot.id,
                    slot.at,
                )]
            }
            "workflow" => {
                let children = workflow_lines(&item);
                vec![self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name: "Workflow".into(),
                        input: json!({
                            "workflow": item["entryId"].as_str().unwrap_or("Workflow"),
                            "script": item["scriptId"],
                        }),
                        output: (!running).then(|| {
                            let mut lines = children;
                            if lines.is_empty() {
                                lines = item["finalSummary"]
                                    .as_str()
                                    .or(item["fallbackText"].as_str())
                                    .map(|s| vec![s.to_owned()])
                                    .unwrap_or_default();
                            }
                            lines.join("\n")
                        }),
                        is_error: status == "failed",
                    },
                    slot.id,
                    slot.at,
                )]
            }
            _ => {
                let (name, input, output, is_error) = wire::tool_view(&item, status == "failed");
                vec![self.item(
                    ItemKind::ToolCall {
                        call_id: native.to_owned(),
                        name,
                        input,
                        output: (!running).then_some(output),
                        is_error,
                    },
                    slot.id,
                    slot.at,
                )]
            }
        }
    }

    fn publish_subagent(&mut self, native: &str, item: &Value, status: &str) -> Vec<Action> {
        let prompt = item["objective"]
            .as_str()
            .or(item["fallbackText"].as_str())
            .unwrap_or_default()
            .to_owned();
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if turn.started_children.insert(native.to_owned()) {
            let title = item["role"].as_str().filter(|r| !r.is_empty()).map_or_else(
                || prompt.lines().next().unwrap_or_default().to_owned(),
                str::to_owned,
            );
            out.push(Action::Out(SessionOutput::Subagent {
                tool_use_id: native.to_owned(),
                event: super::SubagentEvent::Started {
                    title,
                    prompt,
                    prompt_item: ItemId::new(),
                    native_id: None,
                    parent: None,
                },
            }));
        }
        if status != "running" && turn.done_children.insert(native.to_owned()) {
            let result = item["result"]["text"]
                .as_str()
                .or(item["result"]["summary"].as_str())
                .or(item["failureReason"].as_str())
                .map(str::to_owned);
            out.push(Action::Out(SessionOutput::Subagent {
                tool_use_id: native.to_owned(),
                event: super::SubagentEvent::Finished {
                    status: match status {
                        "completed" => TurnStatus::Completed,
                        "cancelled" => TurnStatus::Interrupted,
                        _ => TurnStatus::Failed {
                            message: result
                                .clone()
                                .unwrap_or_else(|| "The subagent failed.".into()),
                        },
                    },
                    result,
                },
            }));
        }
        out
    }

    fn on_delta(&mut self, p: &Value) -> Vec<Action> {
        let (Some(id), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str()) else {
            return Vec::new();
        };
        let field = p["field"].as_str().unwrap_or("text");
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let turn_id = turn.id.clone();
        let Some(item) = turn.items.get_mut(id) else {
            return Vec::new();
        };
        if item["status"] != "inProgress" {
            return Vec::new();
        }
        let append = |item: &mut Value, key: &str| {
            let held = item[key].as_str().unwrap_or_default().to_owned();
            item[key] = json!(held + delta);
        };
        let kind = item["kind"].as_str().unwrap_or_default().to_owned();
        let Some(slot) = turn.slots.get(id).map(|s| s.id.clone()) else {
            // A text item that has said nothing yet has no slot; make it from the id alone.
            return Vec::new();
        };
        match field {
            "text" => {
                append(item, "text");
                if kind == "agentMessage" && !delta.is_empty() {
                    return vec![Action::Out(SessionOutput::TextDelta {
                        turn_id,
                        item_id: slot,
                        text: delta.to_owned(),
                    })];
                }
            }
            "output" | "visibleOutput" => {
                append(item, "visibleOutput");
                if !delta.is_empty() {
                    return vec![Action::Out(SessionOutput::OutputDelta {
                        turn_id,
                        item_id: slot,
                        text: delta.to_owned(),
                    })];
                }
            }
            other => {
                if let Some(index) = other
                    .strip_prefix("summary.")
                    .and_then(|i| i.parse::<usize>().ok())
                    .filter(|i| *i < 100)
                {
                    let mut summary: Vec<Value> =
                        item["summary"].as_array().cloned().unwrap_or_default();
                    while summary.len() <= index {
                        summary.push(json!(""));
                    }
                    let held = summary[index].as_str().unwrap_or_default().to_owned();
                    summary[index] = json!(held + delta);
                    item["summary"] = Value::Array(summary);
                }
            }
        }
        Vec::new()
    }

    fn on_todos(&mut self, p: &Value, now: Millis) -> Vec<Action> {
        if self.turn.is_none() {
            return Vec::new();
        }
        let steps: Vec<Value> = p["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| {
                i["status"] != "cancelled"
                    && !i["text"].as_str().unwrap_or_default().trim().is_empty()
            })
            .map(|i| {
                json!({
                    "step": i["text"].as_str().unwrap_or_default().trim(),
                    "status": i["status"],
                })
            })
            .collect();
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
        let slot = {
            let turn = self.turn.as_mut().expect("checked above");
            turn.plan
                .get_or_insert_with(|| Slot {
                    id: ItemId::new(),
                    at: now,
                })
                .clone()
        };
        vec![self.item(
            ItemKind::ToolCall {
                call_id: format!("plan:{}", slot.id.as_str()),
                name: "update_plan".into(),
                input: json!({ "plan": steps }),
                output: Some(list.join("\n")),
                is_error: false,
            },
            slot.id,
            slot.at,
        )]
    }

    // ---- retries ----

    fn on_retry(&mut self, method: &str, p: &Value, now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let attempt = p["attempt"].as_i64().unwrap_or(1);
        let max = p["maxAttempts"].as_i64().unwrap_or(1);
        let delay = p["retryDelayMs"].as_f64().unwrap_or(0.0) as i64;
        let cause = p["reason"].as_str().map(str::to_owned).unwrap_or_else(|| {
            let why = p["httpStatus"]
                .as_i64()
                .map(|s| format!("HTTP {s}"))
                .or_else(|| p["errorKind"].as_str().map(str::to_owned));
            why.map_or_else(
                || "Model request failed".into(),
                |w| format!("Model request failed ({w})"),
            )
        });
        // A chain's first retry opens a row; its later attempts update that row.
        let existing = (attempt > 1)
            .then(|| turn.retries.iter().rposition(|r| r.method == method))
            .flatten();
        let slot = match existing {
            Some(i) => turn.retries[i].slot.clone(),
            None => Slot {
                id: ItemId::new(),
                at: now,
            },
        };
        let row = RetryRow {
            method: method.to_owned(),
            slot: slot.clone(),
            cause: cause.clone(),
            running: true,
        };
        match existing {
            Some(i) => turn.retries[i] = row,
            None => turn.retries.push(row),
        }
        vec![self.item(
            ItemKind::Notice {
                title: "Retrying".into(),
                message: format!(
                    "{cause}. Retrying in {} (retry {attempt} of {}).",
                    crate::usage::limits::duration(delay),
                    (max - 1).max(1)
                ),
            },
            slot.id,
            slot.at,
        )]
    }

    /// Muse sends no "recovered" event: model output or the turn's end closes open retry rows.
    fn settle_retries(&mut self, _now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let rows: Vec<(Slot, String)> = turn
            .retries
            .iter_mut()
            .filter(|r| r.running)
            .map(|r| {
                r.running = false;
                (r.slot.clone(), r.cause.clone())
            })
            .collect();
        rows.into_iter()
            .map(|(slot, cause)| {
                self.item(
                    ItemKind::Notice {
                        title: "Retried".into(),
                        message: format!("{cause}."),
                    },
                    slot.id,
                    slot.at,
                )
            })
            .collect()
    }

    // ---- requests ----

    fn on_approval(&mut self, method: &str, p: &Value, now: Millis) -> Vec<Action> {
        let Some(native) = p["approvalId"].as_str().map(str::to_owned) else {
            return Vec::new();
        };
        let child = p.get("subagentOrigin").is_some_and(|o| !o.is_null());
        if method == "approval/updated" {
            // A refreshed stage and its choices; the card stays.
            if let Some(open) = self.requests.get_mut(&native) {
                for key in ["availableChoices", "currentRequirementId", "subject"] {
                    open.params[key] = p[key].clone();
                }
            }
            return Vec::new();
        }
        let choices: Vec<Value> = p["availableChoices"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        // Muse does not carry allowAll to a workflow child's approvals; Ochre answers for them.
        if child && self.full_access {
            return match wire::pick_choice(&choices, wire::Want::Accept) {
                Some(choice) => {
                    let body = json!({
                        "approvalId": native,
                        "requirementId": p["currentRequirementId"],
                        "choiceId": choice["choiceId"],
                    });
                    vec![self.command("approval/decide", body, None, Pending::Decide, false)]
                }
                None => Vec::new(),
            };
        }
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        if let Some(t) = p["turnId"].as_str()
            && !child
            && turn.native != t
            && !turn.joined.contains(t)
        {
            return Vec::new();
        }
        if !turn.settled.insert(format!("approval:{native}")) && self.requests.contains_key(&native)
        {
            return Vec::new();
        }
        let turn_id = turn.id.clone();
        let (tool_name, input) = wire::approval_view(p);
        let request = Request {
            id: RequestId::new(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.clone(),
            native_id: native.clone(),
            kind: RequestKind::ToolApproval {
                tool_name,
                input,
                session_grant: wire::offers_session(&choices),
            },
            decision: None,
            created_at: now,
        };
        self.requests.insert(
            native,
            OpenRequest {
                turn: turn_id,
                request: request.clone(),
                params: p.clone(),
                answered: false,
                ids: Vec::new(),
            },
        );
        vec![Action::Out(SessionOutput::Request(request))]
    }

    fn on_questions(&mut self, p: &Value, now: Millis) -> Vec<Action> {
        let Some(native) = p["userInputId"].as_str().map(str::to_owned) else {
            return Vec::new();
        };
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        if let Some(t) = p["turnId"].as_str()
            && turn.native != t
            && !turn.joined.contains(t)
        {
            return Vec::new();
        }
        if !turn.settled.insert(format!("question:{native}")) {
            return Vec::new();
        }
        let turn_id = turn.id.clone();
        let mut questions = Vec::new();
        let mut ids = Vec::new();
        for q in p["questions"].as_array().into_iter().flatten() {
            let text = q["question"].as_str().unwrap_or_default().to_owned();
            ids.push((
                text.clone(),
                q["id"].as_str().unwrap_or_default().to_owned(),
            ));
            questions.push(Question {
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
                    .map(|o| {
                        let label = o["label"].as_str().unwrap_or_default().to_owned();
                        QuestionOption {
                            description: o["description"]
                                .as_str()
                                .filter(|d| !d.is_empty())
                                .map_or_else(|| label.clone(), str::to_owned),
                            label,
                        }
                    })
                    .collect(),
                multi_select: q["selection"]["mode"] == "multiple",
                initial_answer: None,
                min_selections: None,
            });
        }
        let request = Request {
            id: RequestId::new(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.clone(),
            native_id: native.clone(),
            kind: RequestKind::Questions { questions },
            decision: None,
            created_at: now,
        };
        self.requests.insert(
            native,
            OpenRequest {
                turn: turn_id,
                request: request.clone(),
                params: p.clone(),
                answered: false,
                ids,
            },
        );
        vec![Action::Out(SessionOutput::Request(request))]
    }

    /// Muse settled a request: a card Ochre did not answer closes with what Muse decided.
    fn on_settled(&mut self, method: &str, p: &Value) -> Vec<Action> {
        let native = p["approvalId"]
            .as_str()
            .or(p["userInputId"].as_str())
            .unwrap_or_default()
            .to_owned();
        if let Some(turn) = self.turn.as_mut() {
            let kind = if method == "approval/resolved" {
                "approval"
            } else {
                "question"
            };
            turn.settled.insert(format!("{kind}:{native}"));
        }
        let Some(open) = self.requests.remove(&native) else {
            return Vec::new();
        };
        if open.answered {
            return Vec::new();
        }
        let mut request = open.request;
        request.decision = Some(match p["decision"].as_str() {
            Some("approved" | "approvedForSession" | "approvedPolicyAmendment") => {
                RequestDecision::Allow
            }
            _ => RequestDecision::Deny {
                message: Some("Muse closed the request.".into()),
            },
        });
        let _ = open.turn;
        vec![Action::Out(SessionOutput::Request(request))]
    }

    // ---- ending a turn ----

    fn finish(&mut self, status: TurnStatus, now: Millis) -> Vec<Action> {
        let Some(turn) = self.turn.as_ref() else {
            return Vec::new();
        };
        if turn.finishing {
            return Vec::new();
        }
        let ended = match status {
            TurnStatus::Completed => "completed",
            TurnStatus::Interrupted => "cancelled",
            _ => "failed",
        };
        let mut out = Vec::new();
        // Items still running end with the turn.
        let open: Vec<String> = {
            let mut ids: Vec<(Millis, String)> = turn
                .items
                .iter()
                .filter(|(_, i)| i["status"] == "inProgress")
                .map(|(id, _)| (turn.slots.get(id).map_or(0, |s| s.at), id.clone()))
                .collect();
            ids.sort();
            ids.into_iter().map(|(_, id)| id).collect()
        };
        for id in open {
            // A subagent still working outlives a turn that completed (T3 leaves it running).
            let child = self
                .turn
                .as_ref()
                .and_then(|t| t.items.get(&id))
                .is_some_and(|i| i["kind"] == "subagent");
            if child && ended == "completed" {
                continue;
            }
            out.extend(self.publish(&id, Some(ended), now));
        }
        out.extend(self.settle_retries(now));
        self.requests.clear();
        let Some(turn) = self.turn.as_mut() else {
            return out;
        };
        turn.finishing = true;
        if ended == "completed" {
            self.told.extend(turn.told.drain(..));
        }
        let id = turn.id.clone();
        self.turn = None;
        out.push(Action::Out(SessionOutput::TurnFinished {
            turn_id: id,
            status,
        }));
        out
    }

    /// The process died or never answered: the turn ends with `message`.
    pub fn fail_turn(&mut self, message: String) -> Option<TurnId> {
        let turn = self.turn.take()?;
        self.fatal = Some(message);
        Some(turn.id)
    }
}

/// A workflow's agents, one line each.
fn workflow_lines(item: &Value) -> Vec<String> {
    let mut latest: Vec<(&str, &Value)> = Vec::new();
    for child in item["children"].as_array().into_iter().flatten() {
        let id = child["childId"].as_str().unwrap_or_default();
        match latest.iter_mut().find(|(i, _)| *i == id) {
            Some(held) => held.1 = child,
            None => latest.push((id, child)),
        }
    }
    latest
        .into_iter()
        .enumerate()
        .map(|(n, (_, child))| {
            let label = child["label"]
                .as_str()
                .filter(|l| !l.trim().is_empty())
                .map_or_else(|| format!("Agent {}", n + 1), |l| l.trim().to_owned());
            let state = match (child["terminal"].as_str(), child["failureKind"].as_str()) {
                (Some("completed"), None) => "completed".to_owned(),
                (Some("cancelled"), _) => "cancelled".to_owned(),
                (Some(_), _) => child["failureReason"]
                    .as_str()
                    .or(child["failureKind"].as_str())
                    .map_or_else(|| "failed".to_owned(), |r| format!("failed: {r}")),
                (None, _) if child["status"] == "scheduled" => "pending".to_owned(),
                (None, _) => "running".to_owned(),
            };
            format!("{label}: {state}")
        })
        .collect()
}

/// A question's answer as Muse takes it: the options chosen by label, the rest as a note or free
/// text (T3's rules: 500 characters of it at most). `Null` when there is nothing to send.
fn question_answer(question: &Value, raw: &str) -> Value {
    let options: Vec<&str> = question["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o["label"].as_str())
        .collect();
    let multiple = question["selection"]["mode"] == "multiple";
    let mut selected: Vec<String> = Vec::new();
    let mut rest = raw.trim().to_owned();
    if multiple {
        // A multi-select answer joins its choices with ", ": peel off the labels it names.
        let mut by_length = options.clone();
        by_length.sort_by_key(|l| std::cmp::Reverse(l.len()));
        let mut pieces: Vec<String> = Vec::new();
        let mut remaining = rest.clone();
        while !remaining.is_empty() {
            match by_length
                .iter()
                .find(|l| remaining == **l || remaining.starts_with(&format!("{l}, ")))
            {
                Some(label) => {
                    selected.push((*label).to_owned());
                    remaining = remaining[label.len()..].trim_start_matches(", ").to_owned();
                }
                None => {
                    let (head, tail) = remaining
                        .split_once(", ")
                        .map_or((remaining.as_str(), ""), |(h, t)| (h, t));
                    pieces.push(head.to_owned());
                    remaining = tail.to_owned();
                }
            }
        }
        rest = pieces.join(", ");
    } else if options.contains(&rest.as_str()) {
        selected.push(std::mem::take(&mut rest));
    }
    let free: String = rest.chars().take(500).collect();
    if selected.is_empty() && free.is_empty() {
        return Value::Null;
    }
    let mut answer = json!({ "questionId": question["id"] });
    if !selected.is_empty() {
        if multiple {
            answer["selectedLabels"] = json!(selected);
        } else {
            answer["selectedLabel"] = json!(selected[0]);
        }
    }
    if !free.is_empty() {
        answer[if selected.is_empty() {
            "freeText"
        } else {
            "note"
        }] = json!(free);
    }
    answer
}

// ---- the session ----

pub fn spawn(
    config: SessionConfig,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> mpsc::UnboundedSender<SessionInput> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(config, rx, out));
    tx
}

struct Proc {
    /// Dropped before `child`.
    _tree: crate::process::TreeGuard,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stderr_tail: std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
}

impl Proc {
    /// Input closed, then up to ten seconds to leave, then the whole tree ends.
    async fn shut_down(mut self) {
        self.stdin = None;
        if tokio::time::timeout(wire::SHUTDOWN_GRACE, self.child.wait())
            .await
            .is_err()
        {
            wire::kill_tree(&self.child);
            let _ = self.child.kill().await;
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // A dropped process (an error path) is ended with its children, as T3 does.
        if self.stdin.is_some() {
            wire::kill_tree(&self.child);
        }
    }
}

fn start(config: &SessionConfig) -> std::io::Result<Proc> {
    let serve = wire::serve_args(
        false,
        false,
        config.permission_mode == PermissionMode::FullAccess,
    );
    let mut cmd = wire::command(
        &config.binary,
        &config.extra_args,
        &config.env,
        &config.cwd,
        &serve,
    );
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
            tracing::debug!(len = line.len(), "muse stderr");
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
        stdin: Some(stdin),
        lines: BufReader::new(stdout).lines(),
        stderr_tail,
    })
}

/// A message as Muse's prompt: its text with attachments named, and images inline.
fn user_input(config: &SessionConfig, text: &str) -> (String, Vec<(String, String)>) {
    let expanded = super::attachments::expand(text, &config.attachments, true);
    (expanded.text, expanded.images)
}

/// Ochre's instructions when its own MCP server is there, the thread's other folders and the
/// notes MCP apps left.
fn context_of(config: &SessionConfig) -> Context {
    let mut parts = Context::new();
    if let Some(ochre) = &config.tools.ochre {
        parts.push(("instructions".into(), ochre.instructions(false)));
    }
    let folders: Vec<String> = config
        .folders
        .iter()
        .chain(&config.extra_roots)
        .map(|f| f.display().to_string())
        .collect();
    if !folders.is_empty() {
        parts.push((
            "folders".into(),
            format!(
                "This thread also works in these folders: {}",
                folders.join(", ")
            ),
        ));
    }
    for note in config.app_context.notes() {
        let text = format!(
            "<external_note name=\"{}\">{}</external_note>",
            note.key, note.text
        );
        parts.push((format!("note {}", note.key), text));
    }
    parts
}

struct Session {
    config: SessionConfig,
    tr: Translator,
    proc: Option<Proc>,
    queue: VecDeque<(TurnId, String)>,
    deadline: Option<tokio::time::Instant>,
    abort_by: Option<tokio::time::Instant>,
    later: Vec<(tokio::time::Instant, Value)>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
}

impl Session {
    fn send(&self, o: SessionOutput) {
        let _ = self.out.send((self.config.thread_id.clone(), o));
    }

    async fn write(&mut self, v: &Value) {
        let Some(stdin) = self.proc.as_mut().and_then(|p| p.stdin.as_mut()) else {
            return;
        };
        let mut line = v.to_string();
        line.push('\n');
        let ok = stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok();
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
        self.later.clear();
    }

    async fn apply(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Write(v) => self.write(&v).await,
                Action::Later(delay, v) => {
                    self.later.push((tokio::time::Instant::now() + delay, v))
                }
                Action::Out(SessionOutput::TurnFinished { turn_id, status }) => {
                    self.abort_by = None;
                    self.send(SessionOutput::TurnFinished {
                        turn_id: turn_id.clone(),
                        status,
                    });
                    self.checkpoint(&turn_id, CheckpointPhase::After).await;
                }
                Action::Out(SessionOutput::WakeTurn(turn_id)) => {
                    self.send(SessionOutput::WakeTurn(turn_id.clone()));
                    self.checkpoint_before(&turn_id).await;
                }
                Action::Out(o) => self.send(o),
            }
        }
    }

    async fn checkpoint_before(&mut self, turn_id: &TurnId) {
        let thread_id = self.config.thread_id.clone();
        if let Some(checkpoint) = self
            .config
            .checkpoint(&thread_id, turn_id, CheckpointPhase::Before)
            .await
        {
            self.send(SessionOutput::Checkpoint {
                turn_id: turn_id.clone(),
                phase: CheckpointPhase::Before,
                checkpoint,
            });
        }
        let (out, id) = (self.out.clone(), thread_id.clone());
        self.config
            .folder_checkpoints(&thread_id, turn_id, CheckpointPhase::Before, &move |o| {
                let _ = out.send((id.clone(), o));
            })
            .await;
    }

    async fn checkpoint(&mut self, turn_id: &TurnId, phase: CheckpointPhase) {
        let thread_id = self.config.thread_id.clone();
        if let Some(checkpoint) = self.config.checkpoint(&thread_id, turn_id, phase).await {
            self.send(SessionOutput::Checkpoint {
                turn_id: turn_id.clone(),
                phase,
                checkpoint,
            });
        }
        let (out, id) = (self.out.clone(), thread_id.clone());
        self.config
            .folder_checkpoints(&thread_id, turn_id, phase, &move |o| {
                let _ = out.send((id.clone(), o));
            })
            .await;
    }

    /// Starts the process and its handshake.
    async fn open(&mut self) {
        match start(&self.config) {
            Ok(p) => {
                self.proc = Some(p);
                self.tr.reset_process();
                let begin = self.tr.begin();
                self.deadline = Some(tokio::time::Instant::now() + HANDSHAKE);
                self.apply(vec![begin]).await;
            }
            Err(e) => {
                let message = format!(
                    "Could not start Muse ({}): {e}",
                    self.config.binary.display()
                );
                self.fail_all(message);
            }
        }
    }

    async fn start_turn(&mut self, turn_id: TurnId, text: String) {
        self.checkpoint_before(&turn_id).await;
        let (message, images) = user_input(&self.config, &text);
        let context = context_of(&self.config);
        let actions = self.tr.prompt(turn_id.clone(), &message, &images, &context);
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
        later: Vec::new(),
        out,
    };
    loop {
        if s.tr.current_turn().is_none() && !s.queue.is_empty() && s.proc.is_none() {
            s.open().await;
        }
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
        let abort_by = s.abort_by;
        let stuck = async {
            match abort_by {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let next_later = s.later.iter().map(|(at, _)| *at).min();
        let resend = async {
            match next_later {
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
                        let compacting = s.tr.compacting();
                        let actions = s.tr.interrupt();
                        s.abort_by = Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
                        s.apply(actions).await;
                        if compacting {
                            // A compaction cannot be stopped in place: Muse is ended, and the
                            // next message resumes the session.
                            if let Some(p) = s.proc.take() {
                                p.shut_down().await;
                            }
                            let actions = s.tr.abort_timed_out(now_ms());
                            s.tr.reset_process();
                            s.apply(actions).await;
                        }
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
                    let _ = reply.send(Err("Muse Code has no control requests.".to_owned()));
                }
            },
            () = late => {
                s.proc = None;
                s.deadline = None;
                s.fail_all("Muse did not answer in time. Check that `muse serve` runs.".into());
            }
            () = stuck => {
                s.abort_by = None;
                let actions = s.tr.abort_timed_out(now_ms());
                // Muse never confirmed the stop: it is ended and the session resumes next time.
                if let Some(p) = s.proc.take() {
                    p.shut_down().await;
                }
                s.tr.reset_process();
                s.apply(actions).await;
            }
            () = resend => {
                let now = tokio::time::Instant::now();
                let due: Vec<Value> = {
                    let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut s.later)
                        .into_iter()
                        .partition(|(at, _)| *at <= now);
                    s.later = rest;
                    due.into_iter().map(|(_, v)| v).collect()
                };
                for frame in due {
                    s.write(&frame).await;
                }
            }
            line = line => match line {
                Ok(Some(line)) => {
                    let actions = s.tr.on_line(&line, now_ms());
                    s.apply(actions).await;
                    if let Some(message) = s.tr.take_fatal() {
                        let gone = s.tr.take_gone();
                        if let Some(p) = s.proc.take() {
                            p.shut_down().await;
                        }
                        if gone {
                            s.send(SessionOutput::ResetSession);
                        }
                        s.fail_all(message);
                    }
                    if s.tr.ready() {
                        s.deadline = None;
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
                    let mut message = format!("Muse exited (code {}).", code.map_or("unknown".into(), |c| c.to_string()));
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
    if let Some(p) = s.proc.take() {
        p.shut_down().await;
    }
    s.fail_all("The session stopped.".to_owned());
}
