//! Agent Client Protocol adapter (https://agentclientprotocol.com), first used for OpenCode
//! (`opencode acp`). Strict ACP v1 only: no agent-specific branches (docs/internals/03_providers.md).
//! If an agent deviates from the spec, capabilities degrade; nothing here detects agent names.
//!
//! The model, the agent's other session options and its session mode are set once the session is
//! open, through `session/set_config_option` (or `session/set_model` / `session/set_mode` for
//! agents that only advertise `models` / `modes`), as T3's `AcpSessionRuntime` does; prompts wait
//! until the agent answered. What differs per agent (launch arguments, `_meta`, the mode a
//! permission mode maps to, the auth method) comes in a [`Profile`] from outside the adapter.
//! `resume` is honest because OpenCode advertises `loadSession`
//! (see fixtures/acp-opencode-turn.jsonl); at runtime the stored id is only reused through
//! `session/load` when the agent advertises that capability, otherwise a fresh session starts.
//! `rollback` stays false: v1's `session/load` cannot rewind to a message, so
//! `SessionConfig::resume_at` is ignored too.

use super::{Capabilities, SessionConfig, SessionInput, SessionOutput, now_ms};
use crate::process::Tie as _;
use ochre_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

pub const CAPABILITIES: Capabilities = ochre_wire::providers::ACP_CAPABILITIES;

/// Something the translator wants done: report to the engine or write to the agent's stdin.
#[derive(Debug, PartialEq)]
pub enum Action {
    Out(SessionOutput),
    Write(Value),
}

/// An agent whose ways T3 knows (its registry flavors): how it asks questions, signals the end
/// of a turn, or reports what failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flavor {
    #[default]
    Generic,
    /// GitHub Copilot CLI: its session events say when it is idle (it holds a prompt open while
    /// a background shell runs), and some prompt errors need a fresh process.
    Copilot,
    /// Devin: groups streamed messages by its own ids and names tools in `_meta`.
    Devin,
    /// Factory Droid's question forms.
    Droid,
    /// oh-my-pi's question forms.
    Omp,
    /// Kimi Code: a failed turn still ends with `end_turn`; its log says what happened.
    Kimi,
    /// Google Antigravity (`agy acp`, T3's `AntigravityAdapterV2`).
    Antigravity,
    /// Mistral Vibe: reports its SDK's backoff in `_session/retrying`, and its own rate-limit
    /// code on a prompt.
    Vibe,
    /// glm-acp-agent: the prompt's response carries the turn's token usage.
    Glm,
}

/// Mistral Vibe's application rate-limit code, outside ACP.
const VIBE_RATE_LIMITED: i64 = -31001;
/// ACP's `auth_required`.
const ACP_AUTH_REQUIRED: i64 = -32000;

/// The flavor of a registry agent id or a local command's file name (T3's `adapter.ts`).
pub fn flavor_of(name: &str) -> Flavor {
    let n = name.to_lowercase();
    let n = n.trim_end_matches(".exe").trim_end_matches(".cmd");
    match n {
        "github-copilot-cli" | "copilot" => Flavor::Copilot,
        "devin" => Flavor::Devin,
        "factory-droid" | "droid" => Flavor::Droid,
        "omp" => Flavor::Omp,
        "kimi-code" | "kimi" => Flavor::Kimi,
        "mistral-vibe" | "vibe" | "vibe-acp" | "mistral-vibe-acp" => Flavor::Vibe,
        "glm-acp-agent" | "glm" => Flavor::Glm,
        _ => Flavor::Generic,
    }
}

/// Copilot's session events T3 subscribes to.
const COPILOT_EVENTS: [&str; 9] = [
    "subagent.started",
    "subagent.completed",
    "subagent.failed",
    "assistant.message_delta",
    "assistant.reasoning_delta",
    "session.compaction_complete",
    "assistant.turn_start",
    "assistant.idle",
    "tool.execution_start",
];

/// What one ACP agent needs beyond the protocol: how it is launched and set up (T3's per-driver
/// `acpSupport.ts`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub flavor: Flavor,
    /// Model ids set though the agent does not list them (T3's custom models).
    pub custom_models: Vec<String>,
    pub args: Vec<String>,
    /// `_meta` on `initialize`.
    pub initialize_meta: Option<Value>,
    /// `_meta` on `session/new` and `session/load`.
    pub session_meta: Option<Value>,
    /// The session mode the thread's permission mode maps to, when the agent offers it.
    pub mode: Option<String>,
    /// Config options set when a session opens (id, value), e.g. Kiro's `autopilot`.
    pub config: Vec<(String, Value)>,
    /// The auth method to `authenticate` with before the session, when the agent offers it.
    pub auth_method: Option<String>,
    /// Cleared from the inherited environment before the launch's own applies.
    pub env_remove: Vec<String>,
}

/// A client request whose response is still outstanding.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    Initialize,
    Authenticate,
    NewSession,
    Configure(&'static str),
    Prompt(TurnId),
}

/// An open form elicitation, answered from a question card.
struct Form {
    id: Value,
    questions: Vec<super::acp_forms::FormQuestion>,
}

/// An open native question: (request id, [(option id, label)], question).
type Choice = (Value, Vec<(String, String)>, String);

/// One streaming message: ACP chunks sharing a `messageId` form one message, which becomes one
/// item when it ends.
struct Stream {
    message_id: String,
    item: ItemId,
    text: String,
}

struct ToolState {
    item: ItemId,
    name: String,
    input: Value,
    created_at: Millis,
    output: Option<String>,
    /// The pictures its content carried last ([`crate::tool_images`]).
    images: String,
    is_error: bool,
}

/// The agent's own permission options for one open `session/request_permission`, echoed back
/// verbatim on answer; option ids are never invented here.
struct PermissionOptions {
    /// The raw JSON-RPC id of the request, echoed unchanged in the response.
    id: Value,
    /// (optionId, kind) pairs in the agent's order.
    options: Vec<(String, String)>,
}

/// Pure translation of the agent's stdout lines and our replies. Separate from the process so
/// fixtures can drive it.
pub struct Translator {
    thread_id: ThreadId,
    cwd: String,
    /// The user's MCP servers, given to every session (T3's agent tools).
    servers: Vec<(String, crate::tools::McpTransport)>,
    /// Ochre's own server for this thread.
    ochre: Option<crate::thread_mcp::OchreServer>,
    /// The instructions went with this session's first prompt.
    instructed: bool,
    /// Whether the interaction-mode text last sent said plan mode, so a change is told again.
    instructed_plan: Option<bool>,
    /// The open prompt that carries instructions, and what the agent had been told before it.
    undelivered: Option<(i64, (bool, Option<bool>))>,
    /// The session was opened from a stored one, not new.
    loading: bool,
    /// The stored session was gone: the engine hands the next one the thread's history.
    lost: bool,
    /// The model the agent had when a change of it was asked for.
    kept_model: Option<String>,
    /// The open prompt is a command that empties or summarizes the conversation.
    compacting: bool,
    /// The provider conversation id to `session/load`, when the agent advertises it.
    resume: Option<String>,
    /// Set by the agent's `initialize` response.
    load_session: bool,
    session_id: Option<String>,
    next_id: i64,
    pending: HashMap<i64, Pending>,
    turn: Option<TurnId>,
    text: Option<Stream>,
    thought: Option<Stream>,
    tools: HashMap<String, ToolState>,
    permissions: HashMap<String, PermissionOptions>,
    /// Set when the connection cannot carry sessions; the run loop fails every open turn with it.
    fatal: Option<String>,
    pub profile: Profile,
    model: Option<String>,
    model_options: std::collections::BTreeMap<String, String>,
    /// The `session/new` answer's MCP list, kept for after `authenticate`.
    mcp: Vec<Value>,
    /// An open session whose options are still being set; prompts wait for it.
    opening: Option<String>,
    configuring: usize,
    forms: HashMap<String, Form>,
    /// The process should start fresh before the next turn (Copilot's lost sessions).
    restart: bool,
    permission_mode: PermissionMode,
    binary: std::path::PathBuf,
    /// Antigravity resumes through `session/resume` (never `session/load`, which replays).
    resume_method: bool,
    /// Antigravity takes Ochre's instructions as an appended system prompt.
    append_prompt: bool,
    /// The open prompt's request id; a steer supersedes it.
    prompt_id: Option<i64>,
    superseded: std::collections::HashSet<i64>,
    /// Antigravity's native questions: (request id, [(option id, label)], question).
    choices: HashMap<String, Choice>,
    /// The session's answer, kept while its model is set first (Antigravity's options follow
    /// the model).
    deferred: Option<Value>,
    /// What the agent's prompts take, from its `initialize`.
    prompt_caps: super::acp_extras::PromptCaps,
    /// Folders the agent may read through `fs/read_text_file` (Antigravity).
    read_roots: Vec<std::path::PathBuf>,
    /// The row of the plan the agent keeps (one per turn), and the update_steps calls it is fed by.
    plan_row: Option<(ItemId, Millis)>,
    step_calls: std::collections::HashSet<String>,
    /// Devin runs its commands in terminals the client keeps.
    terminals: Option<super::acp_terminals::Terminals>,
    /// Advertise `session.promptSuggestions` (T3's Labs setting), so the agent may predict.
    suggestions: bool,
    /// The last prompt sent: its turn, the session it went to, and whether it was a continuation.
    /// A suggestion is offered only against it.
    last_prompted: Option<(TurnId, String, bool)>,
}

impl Translator {
    pub fn new(config: &SessionConfig) -> Self {
        Self {
            thread_id: config.thread_id.clone(),
            cwd: config.cwd.display().to_string(),
            servers: config.tools.servers.clone(),
            ochre: config.tools.ochre.clone(),
            instructed: false,
            instructed_plan: None,
            undelivered: None,
            loading: false,
            lost: false,
            kept_model: None,
            compacting: false,
            resume: config.resume.clone(),
            load_session: false,
            session_id: None,
            next_id: 1,
            pending: HashMap::new(),
            turn: None,
            text: None,
            thought: None,
            tools: HashMap::new(),
            permissions: HashMap::new(),
            fatal: None,
            profile: Profile::default(),
            model: config.model.clone(),
            model_options: config.model_options.clone(),
            mcp: vec![],
            opening: None,
            configuring: 0,
            forms: HashMap::new(),
            restart: false,
            permission_mode: config.permission_mode,
            binary: config.binary.clone(),
            resume_method: false,
            append_prompt: false,
            prompt_id: None,
            superseded: Default::default(),
            choices: HashMap::new(),
            deferred: None,
            prompt_caps: Default::default(),
            read_roots: [config.cwd.clone(), config.attachments.clone()]
                .into_iter()
                .collect(),
            plan_row: None,
            step_calls: Default::default(),
            terminals: None,
            suggestions: config.prompt_suggestions,
            last_prompted: None,
        }
    }

    /// The stored session is unusable; the next process opens a new one.
    pub fn forget_resume(&mut self) {
        self.resume = None;
    }

    /// A request waits on the user (an inactivity watch pauses for it).
    pub fn waiting_on_user(&self) -> bool {
        !self.permissions.is_empty() || !self.forms.is_empty() || !self.choices.is_empty()
    }

    pub fn take_lost(&mut self) -> bool {
        std::mem::take(&mut self.lost)
    }

    pub fn take_restart(&mut self) -> bool {
        std::mem::take(&mut self.restart)
    }

    /// The `initialize` request that opens every connection. No fs, terminal or elicitation
    /// client capabilities are advertised, so those client methods answer -32601.
    pub fn begin(&mut self) -> Value {
        let id = self.register(Pending::Initialize);
        let mut v = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                // Questions come as forms (T3 advertises `elicitation.form`).
                "clientCapabilities": { "elicitation": { "form": {} } },
                "clientInfo": { "name": "ochre", "version": env!("CARGO_PKG_VERSION") },
            },
        });
        match self.profile.flavor {
            Flavor::Copilot => {
                v["params"]["clientCapabilities"]["_meta"] =
                    json!({ "github.com/copilot": { "events": COPILOT_EVENTS } });
            }
            Flavor::Devin => {
                v["params"]["clientCapabilities"]["_meta"] =
                    json!({ "cognition.ai/messageGrouping": true });
                // Devin runs commands through client terminals and has no ask mode to fall back on.
                if self.terminals.is_some() {
                    v["params"]["clientCapabilities"]["terminal"] = json!(true);
                }
            }
            // agy reads and edits files itself: a client that writes files would get whole-file
            // edits instead of its diffs, so only reads are offered.
            Flavor::Antigravity => {
                v["params"]["clientCapabilities"] = json!({
                    "fs": { "readTextFile": true, "writeTextFile": false },
                    "terminal": false,
                    "elicitation": { "form": {} },
                });
            }
            _ => {}
        }
        if self.suggestions {
            // Agents read client capabilities once at initialize, so the setting reaches new sessions.
            v["params"]["clientCapabilities"]["session"] = json!({ "promptSuggestions": {} });
        }
        if let Some(meta) = &self.profile.initialize_meta {
            v["params"]["_meta"] = meta.clone();
        }
        v
    }

    /// Forget everything a dead process knew; the next process starts at `initialize` again.
    pub fn reset_session(&mut self) {
        self.load_session = false;
        self.session_id = None;
        self.next_id = 1;
        self.pending.clear();
        self.permissions.clear();
        self.fatal = None;
        self.instructed = false;
        self.instructed_plan = None;
        self.undelivered = None;
        self.compacting = false;
        self.mcp.clear();
        self.opening = None;
        self.configuring = 0;
        self.forms.clear();
        self.resume_method = false;
        self.append_prompt = false;
        self.prompt_id = None;
        self.superseded.clear();
        self.choices.clear();
        self.deferred = None;
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn current_turn(&self) -> Option<&TurnId> {
        self.turn.as_ref()
    }

    pub fn take_fatal(&mut self) -> Option<String> {
        self.fatal.take()
    }

    /// The `session/prompt` request for one queued turn. `None` before a session exists.
    pub fn prompt(&mut self, turn_id: TurnId, text: &str) -> Option<Value> {
        self.prompt_with(turn_id, text, Vec::new())
    }

    /// What the agent's prompts take (Antigravity's attachments are blocks of their own).
    pub fn prompt_caps(&self) -> super::acp_extras::PromptCaps {
        self.prompt_caps
    }

    /// [`Translator::prompt`], with blocks after the text (attachments the agent takes inline).
    pub fn prompt_with(&mut self, turn_id: TurnId, text: &str, extra: Vec<Value>) -> Option<Value> {
        let session_id = self.session_id.clone()?;
        self.last_prompted = Some((
            turn_id.clone(),
            session_id.clone(),
            text.starts_with(crate::RESUME_PROMPT),
        ));
        self.turn = Some(turn_id.clone());
        self.text = None;
        self.thought = None;
        self.plan_row = None;
        self.step_calls.clear();
        let id = self.register(Pending::Prompt(turn_id));
        self.prompt_id = Some(id);
        self.compacting = matches!(
            text.split_whitespace().next(),
            Some("/compact" | "/compress" | "/clear" | "/new")
        );
        let text = self.with_instructions(id, text);
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        blocks.extend(extra);
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": blocks,
            },
        }))
    }

    /// `text` as prompt `id` sends it. ACP has no system prompt, so the instructions go with the
    /// session's first prompt, as T3's `t3AcpPromptWithInstructions` does; the interaction mode
    /// goes first and again whenever it changes, since not every agent has a plan mode of its
    /// own. A slash command goes as typed; a prompt that starts with a path is not one.
    fn with_instructions(&mut self, id: i64, text: &str) -> String {
        if ochre_core::handoff::is_slash_command(text) {
            return text.to_owned();
        }
        let plan = self.permission_mode == PermissionMode::Plan;
        let before = (self.instructed, self.instructed_plan);
        let mut sections = Vec::new();
        // A first prompt in default mode goes as typed unless Ochre's instructions go with it:
        // nothing then needs the agent told, and a session that never meets Ochre keeps its
        // prompts unchanged. A resumed session may still hold plan mode's.
        let quiet = !plan && self.ochre.is_none() && !self.loading;
        if !self.instructed_plan.map_or(quiet, |p| p == plan) {
            sections.push(crate::thread_mcp::acp_mode_instructions(plan).to_owned());
        }
        self.instructed_plan = Some(plan);
        if let Some(ochre) = self.ochre.as_ref().filter(|_| !self.instructed) {
            sections.push(ochre.instructions(false));
            self.instructed = true;
        }
        if sections.is_empty() {
            return text.to_owned();
        }
        self.undelivered = Some((id, before));
        format!(
            "<ochre_instructions>\n{}\n</ochre_instructions>\n\n<user_request>\n{text}\n</user_request>",
            sections.join("\n\n")
        )
    }

    /// Whether the agent kept what prompt `id` told it. A cancelled, refused or failed prompt
    /// may be dropped from the conversation, and a compacted one forgotten: both are told again.
    fn settle_instructions(&mut self, id: i64, v: &Value) {
        let dropped = v["error"].is_object()
            || matches!(
                v["result"]["stopReason"].as_str(),
                Some("cancelled" | "refusal" | "error")
            );
        if let Some((_, before)) = self.undelivered.take_if(|(told, _)| *told == id)
            && dropped
        {
            (self.instructed, self.instructed_plan) = before;
        }
        if std::mem::take(&mut self.compacting) && !dropped {
            self.forget_instructions();
        }
    }

    /// The conversation was summarized: the instructions may be gone from it.
    fn forget_instructions(&mut self) {
        // The appended system prompt is not part of the conversation.
        self.instructed = self.append_prompt && self.ochre.is_some();
        self.instructed_plan = None;
    }

    /// A message for the running turn (Antigravity 1.5): a second prompt takes the turn over,
    /// and the first one's `end_turn` does not end it.
    pub fn steer(&mut self, text: &str) -> Option<Value> {
        let session_id = self.session_id.clone()?;
        let turn_id = self.turn.clone()?;
        if let Some(old) = self.prompt_id.take() {
            self.superseded.insert(old);
        }
        let id = self.register(Pending::Prompt(turn_id));
        self.prompt_id = Some(id);
        let text = self.with_instructions(id, text);
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": { "sessionId": session_id, "prompt": [{ "type": "text", "text": text }] },
        }))
    }

    /// A user decision on an open permission request; picks one of the agent's own options.
    pub fn answer(&mut self, native_id: &str, decision: &RequestDecision) -> Vec<Action> {
        if let Some((id, options, question)) = self.choices.remove(native_id) {
            // The option id, else the one option with that label.
            let picked = match decision {
                RequestDecision::Answer { answers } => answers.get(&question).and_then(|a| {
                    let a = a.trim();
                    options
                        .iter()
                        .find(|(o, _)| o == a)
                        .or_else(|| {
                            let same: Vec<_> = options.iter().filter(|(_, l)| l == a).collect();
                            (same.len() == 1).then(|| same[0])
                        })
                        .map(|(o, _)| o.clone())
                }),
                _ => None,
            };
            return vec![Action::Write(match picked {
                Some(o) => selected(&id, &o),
                None => cancelled(&id),
            })];
        }
        if let Some(form) = self.forms.remove(native_id) {
            let flavor = self.form_flavor();
            let result = match decision {
                RequestDecision::Answer { answers } => {
                    match super::acp_forms::content(&form.questions, answers, flavor) {
                        Some(content) => json!({ "action": "accept", "content": content }),
                        None => json!({ "action": "cancel" }),
                    }
                }
                RequestDecision::Allow | RequestDecision::AllowSession => {
                    json!({ "action": "accept", "content": {} })
                }
                RequestDecision::Deny { .. } => json!({ "action": "cancel" }),
            };
            return vec![Action::Write(
                json!({ "jsonrpc": "2.0", "id": form.id, "result": result }),
            )];
        }
        let Some(p) = self.permissions.remove(native_id) else {
            // The turn ended or it was already answered; nothing to write.
            return vec![];
        };
        let (once, always) = match decision {
            RequestDecision::Allow => ("allow_once", "allow_always"),
            // As T3: an agent that offers only allow-once still gets the approval answered.
            RequestDecision::AllowSession => ("allow_always", "allow_once"),
            // ACP permission requests are yes/no; the decider never sends answers here.
            RequestDecision::Deny { .. } | RequestDecision::Answer { .. } => {
                ("reject_once", "reject_always")
            }
        };
        let option = p
            .options
            .iter()
            .find(|(_, kind)| kind == once)
            .or_else(|| p.options.iter().find(|(_, kind)| kind == always))
            .map(|(option_id, _)| option_id.clone());
        match option {
            Some(option_id) => vec![Action::Write(selected(&p.id, &option_id))],
            // No option matches the decision; a compliant agent always offers both kinds, so
            // this only guards against a broken one, and an error beats hanging forever.
            None => vec![Action::Write(json!({
                "jsonrpc": "2.0",
                "id": p.id,
                "error": { "code": -32602, "message": "No offered option matches this decision." },
            }))],
        }
    }

    /// Interrupt the current turn: `session/cancel`, plus `cancelled` outcomes for every pending
    /// permission request, as the spec requires.
    pub fn cancel(&mut self) -> Vec<Action> {
        let mut out = vec![];
        if let Some(session_id) = self.session_id.clone() {
            out.push(Action::Write(json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session_id },
            })));
        }
        for p in self.permissions.drain().map(|(_, v)| v) {
            out.push(Action::Write(cancelled(&p.id)));
        }
        out
    }

    pub fn on_line(&mut self, line: &str, now: Millis) -> Vec<Action> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            // A thread cannot sign in: Antigravity's sign-in link means Settings must.
            if self.profile.flavor == Flavor::Antigravity
                && line.starts_with("Open the following link to authenticate the ACP server:")
            {
                self.fatal = Some(crate::ochre::antigravity::SIGN_IN_REQUIRED.into());
            }
            tracing::debug!(line, "acp: non-JSON stdout line");
            return vec![];
        };
        match v["method"].as_str() {
            Some(method) if v["id"].is_null() => self.on_notification(method, &v["params"], now),
            Some(method) => self.on_request(method, v["id"].clone(), &v["params"], now),
            None if !v["id"].is_null() && (!v["result"].is_null() || !v["error"].is_null()) => {
                self.on_response(&v, now)
            }
            None => {
                tracing::debug!(line, "acp: unrecognized stdout line");
                vec![]
            }
        }
    }

    fn register(&mut self, pending: Pending) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, pending);
        id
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

    /// T3's `offerPromptSuggestion`: offered only against the last prompt of the session, and not
    /// for a continuation. Accepting inserts plain text, so only a text-only suggestion counts;
    /// each update replaces the list, so one with nothing offerable withdraws the last (empty text).
    fn on_suggestions(&mut self, params: &Value) -> Vec<Action> {
        let Some((turn_id, session, false)) = self.last_prompted.clone() else {
            return vec![];
        };
        if !self.suggestions || params["sessionId"].as_str() != Some(session.as_str()) {
            return vec![];
        }
        let text = params["update"]["suggestions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["prompt"].as_array())
            .find(|blocks| blocks.iter().all(|b| b["type"] == "text"))
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| b["text"].as_str())
                    .collect::<String>()
            })
            .unwrap_or_default();
        vec![Action::Out(SessionOutput::PromptSuggestion {
            turn_id,
            text,
        })]
    }

    fn on_notification(&mut self, method: &str, params: &Value, now: Millis) -> Vec<Action> {
        // Copilot holds a prompt open while a background shell runs; its idle event ends the
        // turn (T3's `assistant.idle`).
        if method == "github.com/copilot/sessionEvent" {
            let mut out = vec![];
            if params["type"] == "session.compaction_complete" && params["agentId"].is_null() {
                self.forget_instructions();
            }
            if params["type"] == "assistant.idle"
                && params["agentId"].is_null()
                && params["data"]["aborted"] != true
                && let Some(turn_id) = self.turn.clone()
            {
                self.end_turn(
                    &turn_id,
                    &json!({ "result": { "stopReason": "end_turn" } }),
                    now,
                    &mut out,
                );
            }
            return out;
        }
        if method == "_session/retrying" && self.profile.flavor == Flavor::Vibe {
            // The SDK's backoff: said in the turn, as T3 shows a provider retry.
            let Some(turn_id) = self.turn.clone() else {
                return vec![];
            };
            let detail = params["detail"].as_str().unwrap_or("Retrying.");
            let title = match params["category"].as_str() {
                Some("rate_limited") => "Mistral Vibe is rate limited and retrying",
                Some("server_error") => "Mistral Vibe hit a server error and is retrying",
                Some("timed_out") => "Mistral Vibe timed out and is retrying",
                Some("connection") => "Mistral Vibe lost its connection and is retrying",
                _ => "Mistral Vibe is retrying",
            };
            return vec![Action::Out(SessionOutput::Item(Item {
                id: ItemId::new(),
                thread_id: self.thread_id.clone(),
                turn_id,
                kind: ItemKind::Notice {
                    title: title.into(),
                    message: detail.into(),
                },
                created_at: now,
            }))];
        }
        if method != "session/update" {
            tracing::debug!(method, "acp: ignored notification");
            return vec![];
        }
        // The prediction follows the prompt's response, so it comes with no turn open.
        if params["update"]["sessionUpdate"] == "prompt_suggestions_update" {
            return self.on_suggestions(params);
        }
        if params["update"]["sessionUpdate"] == "compaction_update"
            && params["update"]["status"] == "completed"
        {
            self.forget_instructions();
        }
        // Updates without an open turn are replayed history or idle chatter; the engine already
        // has those items.
        let Some(turn_id) = self.turn.clone() else {
            return vec![];
        };
        let update = &params["update"];
        let mut out = vec![];
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => self.on_chunk(&turn_id, update, now, &mut out, false),
            "agent_thought_chunk" => self.on_chunk(&turn_id, update, now, &mut out, true),
            "tool_call" | "tool_call_update" => self.on_tool_call(&turn_id, update, now, &mut out),
            "plan" => {
                let steps = super::acp_extras::plan_steps(update);
                self.show_plan(&turn_id, steps, now, &mut out);
            }
            // The context's size: tokens in it and the window (ACP's usage update).
            "usage_update" => {
                if let Some(used) = update["used"].as_u64() {
                    out.push(Action::Out(SessionOutput::ContextUsage {
                        used,
                        window: update["size"].as_u64().filter(|s| *s > 0),
                    }));
                }
            }
            other => tracing::debug!(update = other, "acp: ignored session update"),
        }
        out
    }

    /// One message or thought chunk.
    fn on_chunk(
        &mut self,
        turn_id: &TurnId,
        update: &Value,
        now: Millis,
        out: &mut Vec<Action>,
        thought: bool,
    ) {
        let Some(chunk) = update["content"]["text"].as_str() else {
            return; // only text blocks stream
        };
        // Devin names a streamed message in `_meta`.
        let message_id = update["messageId"]
            .as_str()
            .or_else(|| update["_meta"]["cognition.ai/streamingMessageId"].as_str())
            .unwrap_or_default()
            .to_owned();
        let same = if thought {
            self.thought
                .as_ref()
                .is_some_and(|s| s.message_id == message_id)
        } else {
            self.text
                .as_ref()
                .is_some_and(|s| s.message_id == message_id)
        };
        if !same {
            self.flush_message(turn_id, now, out, thought);
            let stream = Stream {
                message_id,
                item: ItemId::new(),
                text: String::new(),
            };
            if thought {
                self.thought = Some(stream);
            } else {
                self.text = Some(stream);
            }
        }
        let stream = if thought {
            self.thought.as_mut()
        } else {
            self.text.as_mut()
        };
        let Some(stream) = stream else {
            return;
        };
        stream.text.push_str(chunk);
        if !thought {
            out.push(Action::Out(SessionOutput::TextDelta {
                turn_id: turn_id.clone(),
                item_id: stream.item.clone(),
                text: chunk.to_owned(),
            }));
        }
    }

    fn flush_message(
        &mut self,
        turn_id: &TurnId,
        now: Millis,
        out: &mut Vec<Action>,
        thought: bool,
    ) {
        let stream = if thought {
            self.thought.take()
        } else {
            self.text.take()
        };
        let Some(stream) = stream.filter(|s| !s.text.is_empty()) else {
            return;
        };
        let (id, kind) = if thought {
            (ItemId::new(), ItemKind::Reasoning { text: stream.text })
        } else {
            (stream.item, ItemKind::AssistantText { text: stream.text })
        };
        out.push(self.item(turn_id, id, kind, now));
    }

    /// A tool call, and every later update to it: the same ItemId, patched in place.
    fn on_tool_call(
        &mut self,
        turn_id: &TurnId,
        update: &Value,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        let Some(call_id) = update["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        // agy's checklist arrives as `update_steps` calls: each is the plan, not a tool row.
        if self.profile.flavor == Flavor::Antigravity {
            if super::acp_extras::is_update_steps(update) {
                self.step_calls.insert(call_id.to_owned());
            }
            if self.step_calls.contains(call_id) {
                if matches!(update["status"].as_str(), Some("completed" | "failed")) {
                    self.step_calls.remove(call_id);
                }
                if let Some(steps) = super::acp_extras::update_steps(&update["rawInput"]) {
                    self.show_plan(turn_id, steps, now, out);
                }
                return;
            }
        }
        let tool = self
            .tools
            .entry(call_id.to_owned())
            .or_insert_with(|| ToolState {
                item: ItemId::new(),
                name: String::new(),
                input: json!({}),
                created_at: now,
                output: None,
                images: String::new(),
                is_error: false,
            });
        if let Some(name) = update["name"].as_str().filter(|s| !s.is_empty()) {
            tool.name = name.to_owned();
        } else if tool.name.is_empty()
            && let Some(title) = update["title"]
                .as_str()
                .filter(|t| !t.is_empty() && *t != "Tool")
                .or_else(|| update["_meta"]["cognition.ai/inferenceToolName"].as_str())
        {
            tool.name = title.to_owned();
        }
        if !update["rawInput"].is_null() {
            tool.input = update["rawInput"].clone();
        }
        match update["status"].as_str() {
            Some("failed") => tool.is_error = true,
            Some("completed") => tool.is_error = false,
            _ => {}
        }
        if update["content"].is_array() {
            tool.output = Some(content_text(&update["content"], self.terminals.as_ref()));
            tool.images = crate::tool_images::hung_on(&update["content"]);
        }
        if self.profile.flavor == Flavor::Antigravity {
            antigravity_tool(tool, update);
        }
        out.push(Action::Out(SessionOutput::Item(Item {
            id: tool.item.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.clone(),
            kind: ItemKind::ToolCall {
                call_id: call_id.to_owned(),
                name: tool.name.clone(),
                input: tool.input.clone(),
                output: tool
                    .output
                    .as_ref()
                    .map(|text| format!("{text}{}", tool.images)),
                is_error: tool.is_error,
            },
            created_at: tool.created_at,
        })));
    }

    /// The agent's plan, as the row Codex's plan is: one per turn, kept up to date.
    fn show_plan(
        &mut self,
        turn_id: &TurnId,
        steps: super::acp_extras::Steps,
        now: Millis,
        out: &mut Vec<Action>,
    ) {
        let (id, at) = self
            .plan_row
            .get_or_insert_with(|| (ItemId::new(), now))
            .clone();
        let list: Vec<String> = steps
            .iter()
            .map(|(text, status)| {
                let mark = match *status {
                    "completed" => "[x]",
                    "inProgress" => "[~]",
                    _ => "[ ]",
                };
                format!("{mark} {text}")
            })
            .collect();
        out.push(self.item(
            turn_id,
            id.clone(),
            ItemKind::ToolCall {
                call_id: format!("plan:{}", id.as_str()),
                name: "update_plan".into(),
                input: json!({ "plan": steps.iter().map(|(step, status)| json!({
                    "step": step, "status": status })).collect::<Vec<_>>() }),
                output: Some(list.join("\n")),
                is_error: false,
            },
            at,
        ));
    }

    fn form_flavor(&self) -> super::acp_forms::FormFlavor {
        match self.profile.flavor {
            Flavor::Droid => super::acp_forms::FormFlavor::Droid,
            Flavor::Omp => super::acp_forms::FormFlavor::Omp,
            Flavor::Antigravity => super::acp_forms::FormFlavor::Antigravity,
            _ => super::acp_forms::FormFlavor::Generic,
        }
    }

    /// A form the agent asks the user to fill (T3's elicitation forms) becomes a question card.
    fn on_form(&mut self, id: Value, params: &Value, now: Millis) -> Vec<Action> {
        let decline = |id: &Value| {
            vec![Action::Write(
                json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "decline" } }),
            )]
        };
        let (Some(turn_id), true) = (self.turn.clone(), params["mode"] != "url") else {
            return decline(&id);
        };
        let Some(questions) = super::acp_forms::parse(params, self.form_flavor()) else {
            return decline(&id);
        };
        let native_id = id_key(&id);
        let request = Request {
            id: RequestId::new(),
            thread_id: self.thread_id.clone(),
            turn_id,
            native_id: native_id.clone(),
            kind: RequestKind::Questions {
                questions: questions.iter().map(|q| q.question.clone()).collect(),
            },
            decision: None,
            created_at: now,
        };
        self.forms.insert(native_id, Form { id, questions });
        vec![Action::Out(SessionOutput::Request(request))]
    }

    fn on_request(&mut self, method: &str, id: Value, params: &Value, now: Millis) -> Vec<Action> {
        if matches!(
            method,
            "elicitation/create" | "session/elicitation" | "_session/elicitation"
        ) {
            return self.on_form(id, params, now);
        }
        if method == "fs/read_text_file" && self.profile.flavor == Flavor::Antigravity {
            let cwd = std::path::PathBuf::from(&self.cwd);
            let reply = match super::acp_extras::read_text_file(&self.read_roots, &cwd, params) {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id,
                    "error": { "code": code, "message": message } }),
            };
            return vec![Action::Write(reply)];
        }
        if method.starts_with("terminal/")
            && let Some(terminals) = &self.terminals
        {
            return terminals
                .handle(&id, method, params)
                .map(Action::Write)
                .into_iter()
                .collect();
        }
        if method != "session/request_permission" {
            // We advertise no fs (but Antigravity's reads), terminal, elicitation or other client capabilities, so every
            // other client method answers "method not found".
            return vec![Action::Write(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") },
            }))];
        }
        let native_id = id_key(&id);
        let Some(turn_id) = self.turn.clone() else {
            // No turn is open, so the request cannot reach a user; cancel it rather than hang.
            tracing::debug!("acp: permission request outside a turn");
            return vec![Action::Write(cancelled(&id))];
        };
        if self.profile.flavor == Flavor::Antigravity {
            let tool = &params["toolCall"];
            if tool["toolCallId"]
                .as_str()
                .is_some_and(|t| t.starts_with("interaction_"))
            {
                return self.on_choice(id, params, turn_id, now);
            }
            if self.antigravity_allows(tool) {
                let pick = ["allow_once", "allow_always"].iter().find_map(|kind| {
                    params["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|o| o["kind"] == *kind)
                        .and_then(|o| o["optionId"].as_str())
                        .filter(|o| !o.trim().is_empty())
                });
                if let Some(option_id) = pick {
                    return vec![Action::Write(selected(&id, option_id))];
                }
            }
        }
        let options: Vec<(String, String)> = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let option_id = o["optionId"].as_str()?;
                Some((
                    option_id.to_owned(),
                    o["kind"].as_str().unwrap_or_default().to_owned(),
                ))
            })
            // Devin's plan bypass is never an answer T3 gives.
            .filter(|(option_id, kind)| option_id != "plan_bypass" && kind != "plan_bypass")
            .collect();
        let tool = &params["toolCall"];
        let session_grant = options.iter().any(|(_, kind)| kind == "allow_always");
        self.permissions.insert(
            native_id.clone(),
            PermissionOptions {
                id: id.clone(),
                options,
            },
        );
        vec![Action::Out(SessionOutput::Request(Request {
            id: RequestId::new(),
            thread_id: self.thread_id.clone(),
            turn_id,
            native_id,
            kind: RequestKind::ToolApproval {
                tool_name: tool["name"]
                    .as_str()
                    .or_else(|| tool["title"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                input: if tool["rawInput"].is_null() {
                    json!({})
                } else {
                    tool["rawInput"].clone()
                },
                session_grant,
            },
            decision: None,
            created_at: now,
        }))]
    }

    /// Antigravity's single-choice question, asked through the permission method.
    fn on_choice(
        &mut self,
        id: Value,
        params: &Value,
        turn_id: TurnId,
        now: Millis,
    ) -> Vec<Action> {
        let cap = |s: &str, n: usize| {
            if s.chars().count() > n {
                format!("{}...", s.chars().take(n - 3).collect::<String>())
            } else {
                s.to_owned()
            }
        };
        let options: Vec<(String, String)> = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| {
                let option_id = o["optionId"].as_str().unwrap_or_default().trim().to_owned();
                let name = o["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
                let label = cap(name.unwrap_or(&option_id), 512);
                (option_id, label)
            })
            .collect();
        let unique = options
            .iter()
            .map(|(o, _)| o)
            .collect::<std::collections::HashSet<_>>()
            .len()
            == options.len();
        if options.is_empty() || !unique || options.iter().any(|(o, _)| o.is_empty()) {
            return vec![Action::Write(cancelled(&id))];
        }
        let question = params["toolCall"]["title"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map_or_else(|| "Choose an option.".to_owned(), |t| cap(t, 8000));
        let native_id = id_key(&id);
        let request = Request {
            id: RequestId::new(),
            thread_id: self.thread_id.clone(),
            turn_id,
            native_id: native_id.clone(),
            kind: RequestKind::Questions {
                questions: vec![Question {
                    question: question.clone(),
                    header: "Question".into(),
                    options: options
                        .iter()
                        .map(|(_, label)| QuestionOption {
                            label: label.clone(),
                            description: String::new(),
                        })
                        .collect(),
                    multi_select: false,
                    initial_answer: None,
                    min_selections: None,
                }],
            },
            decision: None,
            created_at: now,
        };
        self.choices.insert(native_id, (id, options, question));
        vec![Action::Out(SessionOutput::Request(request))]
    }

    /// T3's ACP policy for agy, which always asks: reads never ask, full access allows all,
    /// auto-accept-edits allows edits inside the thread's folder and Ochre's own tools.
    fn antigravity_allows(&self, tool: &Value) -> bool {
        let kind = tool["kind"].as_str().unwrap_or("other");
        if matches!(kind, "read" | "search" | "think") {
            return true;
        }
        match self.permission_mode {
            PermissionMode::FullAccess => true,
            PermissionMode::AcceptEdits => {
                own_mcp_tool(tool)
                    || (matches!(kind, "edit" | "delete" | "move")
                        && changed_paths(tool).is_some_and(|paths| {
                            !paths.is_empty() && paths.iter().all(|p| inside(&self.cwd, p))
                        }))
            }
            _ => false,
        }
    }

    fn on_response(&mut self, v: &Value, now: Millis) -> Vec<Action> {
        // Our request ids are integers, but an agent may echo them as strings.
        let id = v["id"]
            .as_i64()
            .or_else(|| v["id"].as_str().and_then(|s| s.parse().ok()));
        let Some(id) = id else {
            return vec![];
        };
        let Some(pending) = self.pending.remove(&id) else {
            tracing::debug!(id, "acp: response without a pending request");
            return vec![];
        };
        let mut out = vec![];
        if matches!(pending, Pending::Prompt(_)) {
            self.settle_instructions(id, v);
        }
        match pending {
            Pending::Initialize => {
                if let Some(message) = v["error"]["message"].as_str() {
                    self.fatal = Some(format!("The agent rejected initialize: {message}"));
                    return out;
                }
                let version = v["result"]["protocolVersion"].clone();
                if version != json!(1) {
                    self.fatal = Some(format!(
                        "The agent speaks ACP protocol version {version}, Ochre speaks 1."
                    ));
                    return out;
                }
                self.load_session = v["result"]["agentCapabilities"]["loadSession"]
                    .as_bool()
                    .unwrap_or(false);
                self.prompt_caps =
                    super::acp_extras::PromptCaps::of(&v["result"]["agentCapabilities"]);
                if self.profile.flavor == Flavor::Antigravity {
                    let caps = &v["result"]["agentCapabilities"];
                    let managed = self
                        .binary
                        .components()
                        .any(|c| c.as_os_str() == "antigravity-acp");
                    if let Some(message) =
                        v["result"]["agentInfo"]["version"]
                            .as_str()
                            .and_then(|ver| {
                                crate::ochre::antigravity::version_gate(ver, managed, &self.binary)
                            })
                    {
                        self.fatal = Some(message);
                        return out;
                    }
                    self.resume_method = !caps["sessionCapabilities"]["resume"].is_null()
                        && caps["sessionCapabilities"]["resume"] != false;
                    self.append_prompt =
                        caps["_meta"]["antigravity"]["systemPrompt"]["append"] == true;
                }
                // http servers only for an agent that says it takes them.
                let http = v["result"]["agentCapabilities"]["mcpCapabilities"]["http"]
                    .as_bool()
                    .unwrap_or(false);
                let mut mcp = crate::tools::acp_mcp_servers(&self.servers, http);
                // Ochre's own server over http, else through `ochre mcp` (T3's ACP bridge).
                if let Some(o) = &self.ochre {
                    let name = crate::thread_mcp::SERVER_NAME;
                    if http {
                        mcp.push(json!({ "type": "http", "name": name, "url": o.url, "headers": [{ "name": "Authorization", "value": o.authorization }] }));
                    } else if let Some((exe, env)) = &o.bridge {
                        let env: Vec<Value> = env
                            .iter()
                            .map(|(k, v)| json!({ "name": k, "value": v }))
                            .collect();
                        mcp.push(json!({ "name": name, "command": exe.display().to_string(), "args": ["mcp"], "env": env }));
                    }
                }
                self.mcp = mcp;
                // An agent that offers the profile's auth method signs in with it first.
                // Antigravity signs in first with the configured method, listed or not (its key
                // methods are not).
                let eager = self.profile.flavor == Flavor::Antigravity;
                let offered = self.profile.auth_method.as_ref().filter(|m| {
                    eager
                        || v["result"]["authMethods"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|a| a["id"].as_str() == Some(m.as_str()))
                });
                if let Some(method) = offered.cloned() {
                    let request_id = self.register(Pending::Authenticate);
                    out.push(Action::Write(json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "method": "authenticate",
                        "params": { "methodId": method },
                    })));
                } else {
                    out.push(Action::Write(self.open_session()));
                }
            }
            Pending::Authenticate => {
                if let Some(message) = v["error"]["message"].as_str() {
                    let code = v["error"]["code"].as_i64().unwrap_or(0);
                    self.fatal = Some(if self.profile.flavor != Flavor::Antigravity {
                        format!("The agent could not sign in: {message}")
                    } else if antigravity_sign_in_required(code, message) {
                        crate::ochre::antigravity::SIGN_IN_REQUIRED.into()
                    } else if message.contains("SUBSCRIPTION_REQUIRED") {
                        "Google requires an eligible Antigravity subscription for this account."
                            .into()
                    } else if code == -32602
                        && !crate::ochre::antigravity::browser_method(
                            self.profile.auth_method.as_deref().unwrap_or_default(),
                        )
                    {
                        "Antigravity rejected the configured credentials. Check the provider settings."
                            .into()
                    } else {
                        format!("Antigravity could not sign in: {message}")
                    });
                    return out;
                }
                out.push(Action::Write(self.open_session()));
            }
            Pending::Configure(what) => {
                let refused = v["error"].is_object();
                if refused {
                    let message = v["error"]["message"].as_str().unwrap_or_default();
                    tracing::warn!(what, message, "acp: the agent refused a session setting");
                }
                if what == "model" {
                    // The thread shows the model that runs, not the one the agent turned down.
                    let kept = self.kept_model.take();
                    let now = if refused {
                        kept
                    } else {
                        crate::models::acp_model_option(&v["result"]["configOptions"])
                            .filter(|o| {
                                crate::models::acp_choices(o)
                                    .iter()
                                    .any(|(m, _)| self.model.as_ref() == Some(m))
                            })
                            .and_then(|o| o["currentValue"].as_str())
                            .map(str::to_owned)
                    };
                    if let Some(to) = now.filter(|m| !m.is_empty())
                        && self.model.as_ref() != Some(&to)
                    {
                        let from = self.model.replace(to.clone());
                        out.push(Action::Out(SessionOutput::ModelChanged { from, to }));
                    }
                }
                self.configuring = self.configuring.saturating_sub(1);
                // The model is set: its own options (thinking levels) can be set now.
                if what == "model"
                    && let Some(mut result) = self.deferred.take()
                    && let Some(session_id) = self.opening.clone()
                {
                    if v["result"]["configOptions"].is_array() {
                        result["configOptions"] = v["result"]["configOptions"].clone();
                    } else if let (Some(model), Some(options)) =
                        (self.model.clone(), result["configOptions"].as_array_mut())
                    {
                        // No new options came back: the model is what was asked for.
                        for o in options
                            .iter_mut()
                            .filter(|o| o["category"] == "model" || o["id"] == "model")
                        {
                            o["currentValue"] = json!(model);
                        }
                    }
                    let writes = self.configure(&session_id, &result);
                    self.configuring += writes.len();
                    out.extend(writes.into_iter().map(Action::Write));
                }
                if self.configuring == 0 {
                    self.session_id = self.opening.take();
                }
            }
            Pending::NewSession => {
                if let Some(message) = v["error"]["message"].as_str() {
                    let code = v["error"]["code"].as_i64().unwrap_or(0);
                    // The stored session cannot be opened. T3 starts a new one the same way.
                    let signed_out = code == ACP_AUTH_REQUIRED
                        || (self.profile.flavor == Flavor::Antigravity
                            && antigravity_sign_in_required(code, message));
                    if self.loading && !signed_out {
                        self.resume = None;
                        self.lost = true;
                        self.fatal = Some(format!(
                            "The agent no longer has this conversation ({message}). Send your message again to continue in a new session with this thread's history."
                        ));
                        return out;
                    }
                    self.fatal = Some(
                        if self.profile.flavor == Flavor::Antigravity
                            && antigravity_sign_in_required(code, message)
                        {
                            crate::ochre::antigravity::SIGN_IN_REQUIRED.into()
                        } else {
                            format!("The agent refused to open a session: {message}")
                        },
                    );
                    return out;
                }
                // `session/load` may answer with an empty result; the id we sent still stands.
                let session_id = v["result"]["sessionId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| self.resume.clone());
                match session_id {
                    Some(session_id) => {
                        // A process started later goes on with this conversation.
                        self.resume = Some(session_id.clone());
                        out.push(Action::Out(SessionOutput::SessionId(session_id.clone())));
                        let writes = self.configure(&session_id, &v["result"]);
                        if writes.is_empty() {
                            self.session_id = Some(session_id);
                        } else {
                            self.opening = Some(session_id);
                            self.configuring = writes.len();
                            out.extend(writes.into_iter().map(Action::Write));
                        }
                    }
                    None => self.fatal = Some("The agent did not return a session id.".into()),
                }
            }
            // A prompt a steer took over: its `end_turn` is not the turn's end.
            Pending::Prompt(_) if self.superseded.remove(&id) => {}
            // A turn an idle event already ended keeps its outcome.
            Pending::Prompt(turn_id) if self.turn.as_ref() == Some(&turn_id) => {
                self.end_turn(&turn_id, v, now, &mut out)
            }
            Pending::Prompt(_) => {}
        }
        out
    }

    /// `session/new`, or `session/load` for a stored session the agent can load.
    fn open_session(&mut self) -> Value {
        self.loading = self.resume.is_some() && (self.load_session || self.resume_method);
        let request_id = self.register(Pending::NewSession);
        let mcp = std::mem::take(&mut self.mcp);
        let (method, mut params) = if self.profile.flavor == Flavor::Antigravity {
            match self.resume.clone().filter(|_| self.resume_method) {
                Some(session) => (
                    "session/resume",
                    json!({ "sessionId": session, "cwd": self.cwd, "mcpServers": mcp }),
                ),
                None => ("session/new", json!({ "cwd": self.cwd, "mcpServers": mcp })),
            }
        } else if self.load_session
            && let Some(session) = self.resume.clone()
        {
            (
                "session/load",
                json!({ "sessionId": session, "cwd": self.cwd, "mcpServers": mcp }),
            )
        } else {
            ("session/new", json!({ "cwd": self.cwd, "mcpServers": mcp }))
        };
        if let Some(meta) = &self.profile.session_meta {
            params["_meta"] = meta.clone();
        }
        // Antigravity takes Ochre's instructions as part of its system prompt.
        if self.append_prompt
            && let Some(ochre) = &self.ochre
        {
            params["_meta"]["antigravity"]["systemPrompt"]["append"] =
                json!(ochre.instructions(false));
            self.instructed = true;
        }
        json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params,
        })
    }

    /// The writes that give a just-opened session the thread's model, its options and the mode:
    /// only values the agent offers and does not already have.
    fn configure(&mut self, session_id: &str, result: &Value) -> Vec<Value> {
        use crate::models::{
            ACP_EMPTY_OPTION_VALUE, ACP_SESSION_MODE_OPTION_ID, acp_choices, acp_model_option,
        };
        let config = &result["configOptions"];
        let mut sets: Vec<(&'static str, &'static str, Value)> = vec![];
        let set_option = |id: &str, value: Value| {
            let mut params = json!({ "sessionId": session_id, "configId": id, "value": value });
            if value.is_boolean() {
                params["type"] = json!("boolean");
            }
            params
        };
        let find = |id: &str| {
            config
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["id"].as_str() == Some(id))
        };
        // The fixed settings first, so the user's own choices win.
        for (id, value) in &self.profile.config {
            if let Some(o) = find(id)
                && o["currentValue"] != *value
            {
                sets.push((
                    "session/set_config_option",
                    "option",
                    set_option(id, value.clone()),
                ));
            }
        }
        if let Some(model) = self.model.clone() {
            if self.profile.flavor == Flavor::Antigravity
                && let Some(o) = acp_model_option(config)
            {
                let choices = acp_choices(o);
                // An older id carries its thinking level (`gemini-3-flash-high`): agy takes it.
                let known = choices.iter().any(|(v, _)| *v == model)
                    || choices
                        .iter()
                        .any(|(v, _)| model.starts_with(&format!("{v}-")));
                if !known {
                    self.fatal = Some(format!(
                        "Antigravity model '{model}' is unavailable for this Google account. Select an available model."
                    ));
                    return vec![];
                }
                if o["currentValue"].as_str() != Some(model.as_str()) {
                    let config_id = o["id"].as_str().unwrap_or("model").trim().to_owned();
                    self.kept_model = o["currentValue"].as_str().map(str::to_owned);
                    self.deferred = Some(result.clone());
                    let request = self.register(Pending::Configure("model"));
                    return vec![
                        json!({ "jsonrpc": "2.0", "id": request, "method": "session/set_config_option",
                        "params": { "sessionId": session_id, "configId": config_id, "value": model } }),
                    ];
                }
            } else if let Some(o) = acp_model_option(config) {
                let offered = acp_choices(o).iter().any(|(v, _)| *v == model)
                    || self.profile.custom_models.contains(&model);
                if offered && o["currentValue"].as_str() != Some(model.as_str()) {
                    let id = o["id"].as_str().unwrap_or("model").trim().to_owned();
                    self.kept_model = o["currentValue"].as_str().map(str::to_owned);
                    sets.push((
                        "session/set_config_option",
                        "model",
                        set_option(&id, json!(model)),
                    ));
                } else if !offered {
                    tracing::warn!(%model, "acp: the agent does not offer the thread's model");
                }
            } else if let Some(models) = result["models"]["availableModels"].as_array()
                && (models
                    .iter()
                    .any(|m| m["modelId"].as_str() == Some(model.as_str()))
                    || self.profile.custom_models.contains(&model))
                && result["models"]["currentModelId"].as_str() != Some(model.as_str())
            {
                self.kept_model = result["models"]["currentModelId"]
                    .as_str()
                    .map(str::to_owned);
                sets.push((
                    "session/set_model",
                    "model",
                    json!({ "sessionId": session_id, "modelId": model }),
                ));
            }
        }
        let mut mode = self.profile.mode.clone();
        for (id, value) in &self.model_options {
            if id == ACP_SESSION_MODE_OPTION_ID {
                mode = Some(value.clone());
                continue;
            }
            let Some(o) = find(id).filter(|o| o["category"] != "model") else {
                continue;
            };
            if o["type"] == "boolean" {
                let want = value == "true";
                if o["currentValue"].as_bool() != Some(want) {
                    sets.push((
                        "session/set_config_option",
                        "option",
                        set_option(id, json!(want)),
                    ));
                }
                continue;
            }
            let value = if value == ACP_EMPTY_OPTION_VALUE {
                ""
            } else {
                value.as_str()
            };
            if o["category"] == "mode" {
                mode = Some(value.to_owned());
                continue;
            }
            if acp_choices(o).iter().any(|(v, _)| v == value)
                && o["currentValue"].as_str() != Some(value)
            {
                sets.push((
                    "session/set_config_option",
                    "option",
                    set_option(id, json!(value)),
                ));
            }
        }
        // agy refuses its own auto-approving modes; Ochre answers its requests instead.
        if self.profile.flavor == Flavor::Antigravity {
            mode = mode.map(|m| match m.as_str() {
                "yolo" | "auto_edit" => "default".to_owned(),
                _ => m,
            });
        }
        // Plan mode is the agent's own where it has one (T3's `isAcpPlanModeId`): it holds for
        // slash commands too, and wins over the mode picked for the thread. A resumed session
        // is taken out of it again.
        let plan = self.permission_mode == PermissionMode::Plan;
        let has_mode_option = config
            .as_array()
            .into_iter()
            .flatten()
            .any(|o| o["category"] == "mode" && o["type"] == "select");
        let switch = |current: Option<&str>, offered: Vec<String>| -> Option<String> {
            if plan {
                return offered.into_iter().find(|m| is_plan_mode(m));
            }
            if !self.loading || !current.is_some_and(is_plan_mode) {
                return None;
            }
            ["default", "build", "code", "agent"]
                .into_iter()
                .find(|w| offered.iter().any(|m| m == w))
                .map(str::to_owned)
                .or_else(|| offered.into_iter().find(|m| !is_plan_mode(m)))
        };
        for o in config
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| o["category"] == "collaboration_mode" && o["type"] == "select")
        {
            let current = o["currentValue"].as_str();
            let offered = acp_choices(o).into_iter().map(|(v, _)| v).collect();
            if let Some(value) = switch(current, offered)
                && current != Some(value.as_str())
                && let Some(id) = o["id"].as_str()
            {
                sets.push((
                    "session/set_config_option",
                    "mode",
                    set_option(id, json!(value)),
                ));
            }
        }
        let own = if has_mode_option {
            config
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["category"] == "mode" && o["type"] == "select")
                .and_then(|o| {
                    let offered = acp_choices(o).into_iter().map(|(v, _)| v).collect();
                    switch(o["currentValue"].as_str(), offered)
                })
        } else {
            let offered = result["modes"]["availableModes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["id"].as_str().map(str::to_owned))
                .collect();
            switch(result["modes"]["currentModeId"].as_str(), offered)
        };
        let mode = if plan {
            own.or_else(|| self.profile.mode.clone()).or(mode)
        } else {
            mode.or(own)
        };
        // The mode: the mode config option, else ACP v1's `session/set_mode`.
        if let Some(mode) = mode {
            let mode_option = config
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["category"] == "mode" && o["type"] == "select");
            if let Some(o) = mode_option {
                if acp_choices(o).iter().any(|(v, _)| *v == mode)
                    && o["currentValue"].as_str() != Some(mode.as_str())
                {
                    let id = o["id"].as_str().unwrap_or("mode").to_owned();
                    sets.push((
                        "session/set_config_option",
                        "mode",
                        set_option(&id, json!(mode)),
                    ));
                }
            } else if let Some(modes) = result["modes"]["availableModes"].as_array()
                && modes
                    .iter()
                    .any(|m| m["id"].as_str() == Some(mode.as_str()))
                && result["modes"]["currentModeId"].as_str() != Some(mode.as_str())
            {
                sets.push((
                    "session/set_mode",
                    "mode",
                    json!({ "sessionId": session_id, "modeId": mode }),
                ));
            }
        }
        sets.into_iter()
            .map(|(method, what, params)| {
                let id = self.register(Pending::Configure(what));
                json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
            })
            .collect()
    }

    /// The `session/prompt` response ends the turn; the stop reason chooses the outcome.
    fn end_turn(&mut self, turn_id: &TurnId, v: &Value, now: Millis, out: &mut Vec<Action>) {
        self.flush_message(turn_id, now, out, false);
        self.flush_message(turn_id, now, out, true);
        self.turn = None;
        self.tools.clear();
        self.permissions.clear();
        self.forms.clear();
        // Copilot loses its session in these failures; the next turn needs a fresh process.
        if self.profile.flavor == Flavor::Copilot && v["error"]["code"] == -32603 {
            let text = format!(
                "{} {}",
                v["error"]["message"], v["error"]["data"]["details"]
            );
            if text.contains("session event delivery failed: session not found: ")
                || text.contains("session lock unavailable during is_session_generation_current: acquisition timed out")
            {
                self.restart = true;
            }
        }
        if self.profile.flavor == Flavor::Vibe && v["error"]["code"] == VIBE_RATE_LIMITED {
            out.push(Action::Out(SessionOutput::UsageLimit {
                reset_at: None,
                label: "Mistral Vibe".into(),
            }));
        }
        // These agents report the prompt's own token counts: the context's size now.
        if matches!(self.profile.flavor, Flavor::Glm | Flavor::Antigravity)
            && let Some(input) = v["result"]["usage"]["inputTokens"].as_u64()
        {
            let cached = v["result"]["usage"]["cachedReadTokens"]
                .as_u64()
                .unwrap_or(0);
            // Gemini's input count leaves the cached part out.
            let used = if self.profile.flavor == Flavor::Antigravity {
                input + cached
            } else {
                input
            };
            out.push(Action::Out(SessionOutput::ContextUsage {
                used,
                window: None,
            }));
        }
        let status = if let Some(message) = v["error"]["message"].as_str() {
            TurnStatus::Failed {
                message: message.to_owned(),
            }
        } else {
            match v["result"]["stopReason"].as_str().unwrap_or_default() {
                "end_turn" => TurnStatus::Completed,
                "cancelled" => TurnStatus::Interrupted,
                // agy's quota stop.
                "refusal" if self.profile.flavor == Flavor::Antigravity => TurnStatus::Failed {
                    message: super::antigravity_outcome::QUOTA_MESSAGE.into(),
                },
                "refusal" => TurnStatus::Failed {
                    message: "The agent refused to continue the turn.".into(),
                },
                "max_tokens" => TurnStatus::Failed {
                    message: "The agent hit the maximum token limit.".into(),
                },
                "max_turn_requests" => TurnStatus::Failed {
                    message: "The agent hit the maximum number of model requests.".into(),
                },
                other => TurnStatus::Failed {
                    message: format!("The agent ended the turn with stop reason {other}."),
                },
            }
        };
        out.push(Action::Out(SessionOutput::TurnFinished {
            turn_id: turn_id.clone(),
            status,
        }));
    }
}

/// T3's `isAcpPlanModeId`. Copilot's mode ids are URLs ending in `#plan`.
fn is_plan_mode(id: &str) -> bool {
    matches!(id.rsplit('#').next().unwrap_or(id), "plan" | "architect")
}

/// Kimi Code's log of a session's main agent (T3's `kimiAcp.ts`).
fn kimi_log(config: &SessionConfig, session: Option<&str>) -> Option<std::path::PathBuf> {
    let session = session.filter(|s| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })?;
    let home = config
        .env
        .iter()
        .find(|(k, _)| k == "KIMI_CODE_HOME")
        .map(|(_, v)| std::path::PathBuf::from(v))
        .or_else(|| std::env::var_os("KIMI_CODE_HOME").map(Into::into))
        .or_else(|| {
            crate::paths::user_home().map(|h| std::path::PathBuf::from(h).join(".kimi-code"))
        })?;
    std::fs::read_dir(home.join("sessions"))
        .ok()?
        .flatten()
        .map(|w| {
            w.path()
                .join(session)
                .join("agents")
                .join("main")
                .join("wire.jsonl")
        })
        .find(|p| p.is_file())
}

/// Kimi answers a failed prompt with `end_turn`; the turn's `turn.ended` line in its log says
/// whether it failed. Read after the prompt's offset, polling briefly as Kimi writes it late.
async fn kimi_outcome(
    config: &SessionConfig,
    session: Option<&str>,
    before: Option<(std::path::PathBuf, u64)>,
) -> Option<TurnStatus> {
    let (path, offset) = match before {
        Some(b) => b,
        None => (kimi_log(config, session)?, 0),
    };
    for _ in 0..40 {
        if let Ok(bytes) = tokio::fs::read(&path).await {
            let tail = String::from_utf8_lossy(bytes.get(offset as usize..).unwrap_or_default())
                .into_owned();
            for line in tail.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if v["type"] == "turn.ended" && v["agentId"] == "main" {
                    return (v["reason"] == "failed").then(|| TurnStatus::Failed {
                        message: v["error"]["message"]
                            .as_str()
                            .unwrap_or("Kimi stopped this turn because of an error.")
                            .to_owned(),
                    });
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}

/// The canonical key for a JSON-RPC id: numbers plain, strings raw.
fn id_key(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn selected(id: &Value, option_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "outcome": { "outcome": "selected", "optionId": option_id } },
    })
}

fn cancelled(id: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "outcome": { "outcome": "cancelled" } },
    })
}

/// Antigravity's "sign in first": -32000, or the 1.5 CLI's browserless -32603.
fn antigravity_sign_in_required(code: i64, message: &str) -> bool {
    code == -32000 || (code == -32603 && message.starts_with("No browser is available here"))
}

/// Ochre's own MCP tools as agy names them: `Run mcp_ochre_<tool>?`, or through its MCP proxy
/// `MCP Tool <tool>` with the server named.
fn own_mcp_tool(tool: &Value) -> bool {
    let server = crate::thread_mcp::SERVER_NAME;
    let title = tool["title"].as_str().unwrap_or_default();
    let title = title.strip_suffix('?').unwrap_or(title);
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if let Some(name) = title.strip_prefix(&format!("Run mcp_{server}_")) {
        return word(name) && !tool["rawInput"]["CommandLine"].is_string();
    }
    if let Some(name) = title.strip_prefix("MCP Tool ") {
        return word(name)
            && tool["rawInput"]["ServerName"] == server
            && tool["rawInput"]["ToolName"] == name;
    }
    false
}

/// The paths a tool call changes; `None` when one cannot be told.
fn changed_paths(tool: &Value) -> Option<Vec<String>> {
    let mut paths = vec![];
    match &tool["locations"] {
        Value::Array(locations) => {
            for l in locations {
                paths.push(l["path"].as_str().filter(|p| !p.is_empty())?.to_owned());
            }
        }
        Value::Null => {}
        _ => return None,
    }
    if let Value::Array(content) = &tool["content"] {
        for c in content {
            match c["type"].as_str() {
                Some("content" | "terminal") => {}
                Some("diff") => {
                    paths.push(c["path"].as_str().filter(|p| !p.is_empty())?.to_owned())
                }
                _ => return None,
            }
        }
    }
    Some(paths)
}

/// `path` (absolute, or relative to `root`) lies inside `root`, judged on its components.
fn inside(root: &str, path: &str) -> bool {
    fn normal(p: &std::path::Path) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for c in p.components() {
            match c {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                other => out.push(if cfg!(windows) {
                    other.as_os_str().to_string_lossy().to_lowercase()
                } else {
                    other.as_os_str().to_string_lossy().into_owned()
                }),
            }
        }
        out
    }
    let root_path = std::path::Path::new(root);
    let p = std::path::Path::new(path);
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        root_path.join(p)
    };
    let (r, f) = (normal(root_path), normal(&full));
    f.len() >= r.len() && f[..r.len()] == r[..]
}

fn tail_text(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_owned();
    }
    format!(
        "[Earlier output truncated]\n\n{}",
        s.chars().skip(n - max).collect::<String>()
    )
}

/// agy's tool calls in Ochre's terms (T3's `normalizeAntigravityToolCall`): a command with its
/// working folder and output, a read or edit with its file, names without "Run …?" around
/// them, and outputs kept to a size the timeline can hold.
fn antigravity_tool(tool: &mut ToolState, update: &Value) {
    let raw_in = &update["rawInput"];
    let raw_out = &update["rawOutput"];
    let first = |v: &Value, keys: &[&str]| {
        keys.iter()
            .find_map(|k| v[*k].as_str().filter(|s| !s.is_empty()))
            .map(str::to_owned)
    };
    let name = tool.name.trim();
    let name = name.strip_suffix('?').unwrap_or(name);
    let name = name
        .strip_prefix("Running ")
        .or_else(|| name.strip_prefix("Run "))
        .unwrap_or(name);
    tool.name = name.chars().take(8000).collect();
    let kind = update["kind"].as_str();
    let command = first(
        raw_in,
        &["CommandLine", "command_line", "commandLine", "command"],
    )
    .or_else(|| first(raw_out, &["commandLine", "command_line"]));
    if let Some(command) =
        command.filter(|_| matches!(kind, None | Some("execute")) || tool.name == "command")
    {
        let cwd = first(
            raw_in,
            &[
                "Cwd",
                "WorkingDirectory",
                "working_dir",
                "workingDir",
                "cwd",
            ],
        )
        .or_else(|| first(raw_out, &["workingDir", "working_dir"]))
        .or_else(|| tool.input["cwd"].as_str().map(str::to_owned));
        tool.name = "command".into();
        tool.input = match cwd {
            Some(cwd) => json!({ "command": command, "cwd": cwd }),
            None => json!({ "command": command }),
        };
    } else if matches!(kind, Some("read" | "edit"))
        && let Some(path) = update["locations"][0]["path"].as_str()
    {
        tool.name = if kind == Some("read") { "Read" } else { "Edit" }.into();
        if !tool.input.is_object() {
            tool.input = json!({});
        }
        tool.input["file_path"] = json!(path);
    }
    if let Some(output) = first(raw_out, &["combinedOutput", "combined_output"]) {
        tool.output = Some(output);
    }
    if let Some(code) = raw_out["exitCode"]
        .as_i64()
        .or(raw_out["exit_code"].as_i64())
        && code != 0
    {
        tool.is_error = true;
    }
    // A finished call shows as finished even with nothing to show.
    if matches!(update["status"].as_str(), Some("completed" | "failed")) {
        tool.output.get_or_insert_with(String::new);
    }
    if let Some(o) = tool.output.as_mut() {
        *o = tail_text(o, 64_000);
    }
}

/// Output text of a tool call: the text blocks of its content, in order.
/// A tool call's text content, and the output of the terminals it embeds.
fn content_text(content: &Value, terminals: Option<&super::acp_terminals::Terminals>) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| match c["type"].as_str() {
            Some("terminal") => {
                let (_, output) = terminals?.snapshot(c["terminalId"].as_str()?)?;
                Some(output)
            }
            _ => c["content"]["text"].as_str().map(str::to_owned),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn spawn(
    config: SessionConfig,
    profile: Profile,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) -> mpsc::UnboundedSender<SessionInput> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(config, profile, rx, out));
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

fn start(config: &SessionConfig, args: &[String], remove: &[String]) -> std::io::Result<Proc> {
    let mut cmd = Command::new(&config.binary);
    for k in remove {
        cmd.env_remove(k);
    }
    cmd.args(args)
        .args(&config.extra_args)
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
            tracing::debug!(%line, "acp stderr");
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

async fn write(stdin: &mut ChildStdin, v: &Value) -> std::io::Result<()> {
    let mut line = v.to_string();
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await
}

async fn run(
    config: SessionConfig,
    profile: Profile,
    mut rx: mpsc::UnboundedReceiver<SessionInput>,
    out: mpsc::UnboundedSender<(ThreadId, SessionOutput)>,
) {
    let thread_id = config.thread_id.clone();
    let send = |o: SessionOutput| {
        let _ = out.send((thread_id.clone(), o));
    };
    let mut queue: VecDeque<(TurnId, String)> = VecDeque::new();
    let mut tr = Translator::new(&config);
    let mut kimi_offset: Option<(std::path::PathBuf, u64)> = None;
    // Antigravity: the session log and its last step before the prompt; turns retried once.
    let mut ag_log: Option<(std::path::PathBuf, i64)> = None;
    let mut ag_retried: std::collections::HashSet<TurnId> = Default::default();
    let mut last_progress = tokio::time::Instant::now();
    let args = profile.args.clone();
    let env_remove = profile.env_remove.clone();
    // Responses the terminals send when a wait ends.
    let (late_tx, mut late_rx) = mpsc::unbounded_channel::<Value>();
    if profile.flavor == Flavor::Devin {
        tr.terminals = Some(super::acp_terminals::Terminals::new(
            config.cwd.clone(),
            config.env.clone(),
            true,
            late_tx,
        ));
    }
    tr.profile = profile;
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
        // Start the process (and the handshake) once a turn needs it.
        if tr.current_turn().is_none() && !queue.is_empty() && proc.is_none() {
            match start(&config, &args, &env_remove) {
                Ok(p) => {
                    proc = Some(p);
                    tr.reset_session();
                    if let Some(p) = proc.as_mut() {
                        let _ = write(&mut p.stdin, &tr.begin()).await;
                    }
                }
                Err(e) => {
                    let message = format!(
                        "Could not start the agent ({}): {e}",
                        config.binary.display()
                    );
                    fail_all(&mut queue, &mut tr, message);
                }
            }
        }

        // Start the next queued turn once the session is ready.
        if tr.current_turn().is_none()
            && tr.session_id().is_some()
            && let Some((turn_id, text)) = queue.pop_front()
        {
            let Some(p) = proc.as_mut() else {
                // The process died but the translator still holds a session; start over.
                queue.push_front((turn_id, text));
                continue;
            };
            if let Some(checkpoint) = config
                .checkpoint(&thread_id, &turn_id, CheckpointPhase::Before)
                .await
            {
                send(SessionOutput::Checkpoint {
                    turn_id: turn_id.clone(),
                    phase: CheckpointPhase::Before,
                    checkpoint,
                });
            }
            config
                .folder_checkpoints(&thread_id, &turn_id, CheckpointPhase::Before, &send)
                .await;
            // ACP gets text: attachments arrive as their saved paths (Antigravity also gets the
            // files it takes as blocks).
            let original = text.clone();
            let text = super::attachments::expand(&text, &config.attachments, false).text;
            if tr.profile.flavor == Flavor::Kimi {
                kimi_offset = kimi_log(&config, tr.session_id())
                    .and_then(|p| std::fs::metadata(&p).ok().map(|m| (p, m.len())));
            }
            if tr.profile.flavor == Flavor::Antigravity {
                ag_log =
                    super::antigravity_outcome::log_path(&config.env, tr.session_id()).map(|p| {
                        let start = super::antigravity_outcome::start_index(&p);
                        (p, start)
                    });
                last_progress = tokio::time::Instant::now();
            }
            let blocks = if tr.profile.flavor == Flavor::Antigravity {
                super::acp_extras::prompt_blocks(&original, &config.attachments, tr.prompt_caps())
            } else {
                Vec::new()
            };
            match tr.prompt_with(turn_id.clone(), &text, blocks) {
                Some(msg) => {
                    if let Err(e) = write(&mut p.stdin, &msg).await {
                        proc = None;
                        fail_all(
                            &mut queue,
                            &mut tr,
                            format!("The agent closed its input: {e}"),
                        );
                        continue;
                    }
                    send(SessionOutput::TurnStarted(turn_id));
                }
                // Without a session id there was nothing to send; put it back and retry.
                None => queue.push_front((turn_id, text)),
            }
        }

        let line = async {
            match proc.as_mut() {
                Some(p) => p.lines.next_line().await,
                None => std::future::pending().await,
            }
        };
        // Antigravity: a prompt with no word for 15 minutes (not waiting on the user) is stuck.
        let watching = tr.profile.flavor == Flavor::Antigravity
            && tr.current_turn().is_some()
            && !tr.waiting_on_user();
        let deadline = last_progress + std::time::Duration::from_secs(15 * 60);
        let inactive = async {
            if watching {
                tokio::time::sleep_until(deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = inactive => {
                if let Some(turn_id) = tr.current_turn().cloned() {
                    send(SessionOutput::TurnFinished {
                        turn_id,
                        status: TurnStatus::Failed {
                            message: "Antigravity sent nothing for 15 minutes, so Ochre stopped the turn and restarted the agent. Send a message to continue.".into(),
                        },
                    });
                }
                tr.turn = None;
                proc = None;
                tr.reset_session();
            }
            Some(reply) = late_rx.recv() => {
                if let Some(p) = proc.as_mut()
                    && write(&mut p.stdin, &reply).await.is_err()
                {
                    proc = None;
                }
            }
            input = rx.recv() => match input {
                None | Some(SessionInput::Stop) => break,
                Some(
                    SessionInput::Tools(_)
                    | SessionInput::Settings { .. }
                    | SessionInput::InterruptSubagent { .. }
                    | SessionInput::StopBackground,
                ) => {}
                Some(SessionInput::Control { reply, .. }) => {
                    let _ = reply.send(Err("This agent has no control channel.".to_owned()));
                }
                Some(SessionInput::Turn { turn_id, text, .. }) => queue.push_back((turn_id, text)),
                Some(SessionInput::Interrupt { turn_id }) => {
                    queue.retain(|(t, _)| t != &turn_id);
                    if tr.current_turn() == Some(&turn_id) {
                        // The prompt response ends the turn with stop reason "cancelled".
                        for action in tr.cancel() {
                            if let Action::Write(v) = action
                                && let Some(p) = proc.as_mut()
                                && write(&mut p.stdin, &v).await.is_err()
                            {
                                proc = None;
                            }
                        }
                    }
                }
                // Only Antigravity steers (its CAPABILITIES); others never get one.
                Some(SessionInput::Steer { turn_id, item_id, text, .. }) => {
                    if tr.current_turn() == Some(&turn_id) {
                        let text = super::attachments::expand(&text, &config.attachments, false).text;
                        if let Some(msg) = tr.steer(&text)
                            && let Some(p) = proc.as_mut()
                            && write(&mut p.stdin, &msg).await.is_err()
                        {
                            proc = None;
                        }
                        last_progress = tokio::time::Instant::now();
                    } else {
                        send(SessionOutput::SteersUnread {
                            turn_id,
                            item_ids: vec![item_id],
                            ended: None,
                        });
                    }
                }
                Some(SessionInput::Answer { native_id, decision }) => {
                    last_progress = tokio::time::Instant::now();
                    for action in tr.answer(&native_id, &decision) {
                        if let Action::Write(v) = action
                            && let Some(p) = proc.as_mut()
                            && write(&mut p.stdin, &v).await.is_err()
                        {
                            proc = None;
                        }
                    }
                }
            },
            line = line => match line {
                Ok(Some(line)) => {
                    last_progress = tokio::time::Instant::now();
                    for action in tr.on_line(&line, now_ms()) {
                        match action {
                            Action::Out(SessionOutput::TurnFinished { turn_id, status }) => {
                                let mut status = if tr.profile.flavor == Flavor::Kimi
                                    && status == TurnStatus::Completed
                                {
                                    kimi_outcome(&config, tr.session_id(), kimi_offset.take()).await.unwrap_or(status)
                                } else {
                                    status
                                };
                                // agy reports upstream failures only in its session log.
                                let quota = TurnStatus::Failed {
                                    message: super::antigravity_outcome::QUOTA_MESSAGE.into(),
                                };
                                if tr.profile.flavor == Flavor::Antigravity
                                    && (status == TurnStatus::Completed || status == quota)
                                {
                                    let refusal = status == quota;
                                    let outcome = match ag_log.take() {
                                        Some((path, start)) => super::antigravity_outcome::outcome(&path, start, refusal, now_ms()),
                                        None => super::antigravity_outcome::classify(refusal, None, false, now_ms()),
                                    };
                                    if let Some(o) = outcome {
                                        // A transient "not found" after the model answered goes on once.
                                        if o.retry
                                            && ag_retried.insert(turn_id.clone())
                                            && let Some(msg) = tr.prompt(turn_id.clone(), "continue")
                                            && let Some(p) = proc.as_mut()
                                            && write(&mut p.stdin, &msg).await.is_ok()
                                        {
                                            ag_log = super::antigravity_outcome::log_path(&config.env, tr.session_id())
                                                .map(|p| {
                                                    let start = super::antigravity_outcome::start_index(&p);
                                                    (p, start)
                                                });
                                            continue;
                                        }
                                        if let Some(reset_at) = o.usage_limit {
                                            send(SessionOutput::UsageLimit { reset_at, label: "Antigravity".into() });
                                        }
                                        if o.fresh {
                                            tr.forget_resume();
                                            tr.lost = true;
                                            tr.restart = true;
                                        }
                                        status = o.status;
                                    }
                                }
                                if tr.take_lost() {
                                    send(SessionOutput::ResetSession);
                                }
                                send(SessionOutput::TurnFinished { turn_id: turn_id.clone(), status });
                                if let Some(checkpoint) =
                                    config.checkpoint(&thread_id, &turn_id, CheckpointPhase::After).await
                                {
                                    send(SessionOutput::Checkpoint {
                                        turn_id: turn_id.clone(),
                                        phase: CheckpointPhase::After,
                                        checkpoint,
                                    });
                                }
                                config
                                    .folder_checkpoints(&thread_id, &turn_id, CheckpointPhase::After, &send)
                                    .await;
                            }
                            Action::Out(o) => send(o),
                            Action::Write(v) => {
                                if let Some(p) = proc.as_mut() {
                                    let _ = write(&mut p.stdin, &v).await;
                                }
                            }
                        }
                    }
                    if tr.take_lost() {
                        send(SessionOutput::ResetSession);
                    }
                    if let Some(message) = tr.take_fatal() {
                        proc = None;
                        fail_all(&mut queue, &mut tr, message);
                    }
                    if tr.take_restart() {
                        proc = None;
                        tr.reset_session();
                    }
                }
                Ok(None) | Err(_) => {
                    // Process exit: every open turn fails, with the stderr tail for a reason.
                    let mut p = proc.take();
                    let code = match p.as_mut() {
                        Some(p) => p.child.wait().await.ok().and_then(|s| s.code()),
                        None => None,
                    };
                    let tail = p
                        .and_then(|p| {
                            p.stderr_tail
                                .lock()
                                .ok()
                                .map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n"))
                        })
                        .unwrap_or_default();
                    let mut message = format!(
                        "The agent exited (code {}).",
                        code.map_or("unknown".into(), |c| c.to_string())
                    );
                    if !tail.is_empty() {
                        message.push('\n');
                        message.push_str(&tail);
                    }
                    fail_all(&mut queue, &mut tr, message);
                }
            }
        }
    }
    if let Some(terminals) = &tr.terminals {
        terminals.kill_all();
    }
    let message = "The session stopped.".to_owned();
    fail_all(&mut queue, &mut tr, message);
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    const FIXTURE: &str = include_str!("../../fixtures/acp-opencode-turn.jsonl");

    /// (direction, line) pairs of the recorded transcript: 'i' from the agent, 'o' from the client.
    fn transcript() -> Vec<(char, String)> {
        FIXTURE
            .lines()
            .filter_map(|l| {
                let v: Value = serde_json::from_str(l).ok()?;
                Some((
                    v["dir"].as_str()?.chars().next()?,
                    v["line"].as_str()?.to_owned(),
                ))
            })
            .collect()
    }

    fn config(resume: Option<String>) -> SessionConfig {
        SessionConfig {
            thread_id: ThreadId::new(),
            cwd: "C:/work/acp-demo".into(),
            model: Some("ignored-by-acp".into()),
            model_options: Default::default(),
            manifest: crate::model_manifest::bundled(),
            permission_mode: PermissionMode::Supervised,
            resume,
            resume_at: None,
            // ACP v1 has no session fork; the flag changes nothing on the wire.
            fork: false,
            env: vec![],
            extra_args: vec![],
            binary: "opencode".into(),
            attachments: std::env::temp_dir(),
            skills: Vec::new(),
            tools: Default::default(),
            checkpoints: true,
            before: Default::default(),
            app_context: Default::default(),
            prompt_suggestions: false,
            subagents: Default::default(),
            background_compaction: false,
            network: Default::default(),
            goal: None,
            extra_roots: Default::default(),
            folders: Default::default(),
        }
    }

    /// The recorded client writes, in order. `clientInfo` names the recording harness, not the
    /// adapter's identity, so it is left out of every comparison.
    fn recorded_writes() -> VecDeque<Value> {
        transcript()
            .iter()
            .filter(|(dir, _)| *dir == 'o')
            .map(|(_, line)| {
                let v: Value = serde_json::from_str(line).unwrap();
                strip_client_info(v)
            })
            .collect()
    }

    fn strip_client_info(mut v: Value) -> Value {
        if let Some(params) = v.get_mut("params").and_then(Value::as_object_mut) {
            params.remove("clientInfo");
            // The recording advertised none; Ochre now takes question forms.
            params.remove("clientCapabilities");
        }
        v
    }

    /// Checks one translator write against the next recorded client line.
    fn expect(write: Value, writes: &mut VecDeque<Value>, what: &str) {
        let expected = writes
            .pop_front()
            .unwrap_or_else(|| panic!("no recorded write left for {what}"));
        assert_eq!(
            strip_client_info(write),
            expected,
            "{what} differs from the recording"
        );
    }

    fn prompt_text(transcript: &[(char, String)], n: usize) -> String {
        let line = transcript
            .iter()
            .filter(|(dir, line)| *dir == 'o' && line.contains("\"session/prompt\""))
            .nth(n)
            .map(|(_, l)| l.clone())
            .unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        v["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Replays the recorded agent lines through the translator and checks that every client line
    /// in the recording is reproduced, byte-for-value, in order.
    #[test]
    fn translates_recorded_turn() {
        let transcript = transcript();
        let mut writes = recorded_writes();
        let mut tr = Translator::new(&config(None));
        expect(tr.begin(), &mut writes, "initialize");

        let mut session_id = String::new();
        let mut request: Option<Request> = None;
        let mut outs: Vec<SessionOutput> = vec![];
        let mut turn = 1;

        for (dir, line) in &transcript {
            if *dir != 'i' {
                continue;
            }
            for action in tr.on_line(line, 1) {
                match action {
                    Action::Write(v) => expect(v, &mut writes, "agent reply"),
                    Action::Out(o) => outs.push(o),
                }
            }
            // The session id is followed by the first prompt, as in the recording.
            if session_id.is_empty()
                && let Some(SessionOutput::SessionId(id)) = outs.last()
            {
                session_id = id.clone();
                let write = tr
                    .prompt(TurnId::new(), &prompt_text(&transcript, 0))
                    .expect("session is ready");
                expect(write, &mut writes, "first session/prompt");
            }
            // The recorded transcript answers each permission request as soon as it arrives.
            if request.is_none()
                && let Some(r) = outs.iter().rev().find_map(|o| match o {
                    SessionOutput::Request(r) if r.decision.is_none() => Some(r.clone()),
                    _ => None,
                })
            {
                request = Some(r.clone());
                for action in tr.answer(&r.native_id, &RequestDecision::Allow) {
                    match action {
                        Action::Write(v) => expect(v, &mut writes, "permission answer"),
                        Action::Out(_) => unreachable!("answer writes nothing else"),
                    }
                }
            }
            // The first turn's end is followed by the second prompt, as in the recording.
            if turn == 1 && matches!(outs.last(), Some(SessionOutput::TurnFinished { .. })) {
                turn = 2;
                let write = tr
                    .prompt(TurnId::new(), &prompt_text(&transcript, 1))
                    .expect("session is ready");
                expect(write, &mut writes, "second session/prompt");
            }
        }

        // The session id the prompts used is the one session/new returned.
        assert!(!session_id.is_empty(), "a session id was reported");

        // Streamed chunks equal the final item, one item per message.
        let items: Vec<Item> = outs
            .iter()
            .filter_map(|o| match o {
                SessionOutput::Item(i) => Some(i.clone()),
                _ => None,
            })
            .collect();
        for item in items
            .iter()
            .filter(|i| matches!(i.kind, ItemKind::AssistantText { .. }))
        {
            let ItemKind::AssistantText { text } = &item.kind else {
                unreachable!()
            };
            let streamed: String = outs
                .iter()
                .filter_map(|o| match o {
                    SessionOutput::TextDelta { item_id, text, .. } if *item_id == item.id => {
                        Some(text.clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(streamed, *text, "streamed text equals the final item");
        }
        assert!(
            items
                .iter()
                .any(|i| matches!(&i.kind, ItemKind::Reasoning { .. })),
            "thought chunks became reasoning"
        );

        // The tool call stayed one item, patched in place by its updates.
        let tools: Vec<&Item> = items
            .iter()
            .filter(|i| matches!(i.kind, ItemKind::ToolCall { .. }))
            .collect();
        assert!(!tools.is_empty(), "the write became a tool call");
        assert!(
            tools.windows(2).all(|w| w[0].id == w[1].id),
            "updates keep the item id"
        );
        let ItemKind::ToolCall {
            output, is_error, ..
        } = &tools.last().unwrap().kind
        else {
            unreachable!()
        };
        assert!(!is_error, "the recorded write succeeded");
        assert!(
            output.as_deref().is_some_and(|o| !o.is_empty()),
            "output text comes from the tool content"
        );
        let ItemKind::ToolCall { output, .. } = &tools.first().unwrap().kind else {
            unreachable!()
        };
        assert!(output.is_none(), "the first report has no output yet");

        // One permission request, answered with the agent's own option id.
        let request = request.expect("the recording contains a permission request");
        assert!(!request.native_id.is_empty());
        assert_eq!(
            outs.iter()
                .filter(|o| matches!(o, SessionOutput::Request(_)))
                .count(),
            1
        );

        // Both recorded turns completed.
        let finished: Vec<&TurnStatus> = outs
            .iter()
            .filter_map(|o| match o {
                SessionOutput::TurnFinished { status, .. } => Some(status),
                _ => None,
            })
            .collect();
        assert_eq!(finished.len(), 2);
        assert!(matches!(finished[0], TurnStatus::Completed));
        assert!(matches!(finished[1], TurnStatus::Completed));
        assert!(tr.current_turn().is_none());
        assert!(
            writes.is_empty(),
            "every recorded client line was reproduced"
        );
    }

    #[test]
    fn sessions_get_the_model_options_and_mode_before_the_first_prompt() {
        let mut c = config(None);
        c.model = Some("big".into());
        c.model_options = [("effort".to_owned(), "high".to_owned())].into();
        let mut tr = Translator::new(&c);
        tr.profile = Profile {
            args: vec!["acp".into()],
            mode: Some("auto".into()),
            auth_method: Some("cached_token".into()),
            session_meta: Some(json!({ "fx": { "profileMcpServers": true } })),
            config: vec![("autopilot".into(), json!("on"))],
            ..Default::default()
        };
        tr.begin();
        let init = json!({ "jsonrpc": "2.0", "id": 1, "result": {
            "protocolVersion": 1, "agentCapabilities": {},
            "authMethods": [{ "id": "cached_token", "name": "Cached" }] } });
        let actions = tr.on_line(&init.to_string(), 1);
        let [Action::Write(auth)] = &actions[..] else {
            panic!("no authenticate")
        };
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "cached_token");
        let actions = tr.on_line(
            &json!({ "jsonrpc": "2.0", "id": 2, "result": {} }).to_string(),
            1,
        );
        let [Action::Write(new)] = &actions[..] else {
            panic!("no session/new")
        };
        assert_eq!(new["method"], "session/new");
        assert_eq!(new["params"]["_meta"]["fx"]["profileMcpServers"], true);
        let opened = json!({ "jsonrpc": "2.0", "id": 3, "result": {
            "sessionId": "s1",
            "configOptions": [
                { "id": "model", "name": "Model", "category": "model", "type": "select",
                  "currentValue": "small",
                  "options": [{ "value": "small", "name": "Small" }, { "value": "big", "name": "Big" }] },
                { "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                  "currentValue": "low",
                  "options": [{ "group": "g", "name": "G", "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }] }] },
                { "id": "autopilot", "name": "Autopilot", "type": "select", "currentValue": "off",
                  "options": [{ "value": "off", "name": "Off" }, { "value": "on", "name": "On" }] }
            ],
            "modes": { "currentModeId": "ask", "availableModes": [{ "id": "ask", "name": "Ask" }, { "id": "auto", "name": "Auto" }] }
        } });
        let actions = tr.on_line(&opened.to_string(), 1);
        let writes: Vec<&Value> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Write(v) => Some(v),
                _ => None,
            })
            .collect();
        let calls: Vec<(String, String)> = writes
            .iter()
            .map(|w| {
                (
                    w["method"].as_str().unwrap().to_owned(),
                    w["params"]["configId"]
                        .as_str()
                        .or(w["params"]["modeId"].as_str())
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                (
                    "session/set_config_option".to_owned(),
                    "autopilot".to_owned()
                ),
                ("session/set_config_option".to_owned(), "model".to_owned()),
                ("session/set_config_option".to_owned(), "effort".to_owned()),
                ("session/set_mode".to_owned(), "auto".to_owned()),
            ]
        );
        assert_eq!(writes[1]["params"]["value"], "big");
        // Prompts wait until every setting is answered, even a refused one.
        assert!(tr.prompt(TurnId::new(), "hi").is_none());
        for (i, w) in writes.iter().enumerate() {
            let reply = if i == 0 {
                json!({ "jsonrpc": "2.0", "id": w["id"], "error": { "code": -32602, "message": "no" } })
            } else {
                json!({ "jsonrpc": "2.0", "id": w["id"], "result": {} })
            };
            tr.on_line(&reply.to_string(), 1);
        }
        assert_eq!(
            tr.prompt(TurnId::new(), "hi").unwrap()["params"]["sessionId"],
            "s1"
        );

        let catalog = crate::models::acp_catalog(&opened["result"]);
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.current_model.as_deref(), Some("small"));
        let ids: Vec<(&str, Option<&str>)> = catalog
            .options
            .iter()
            .map(|o| (o.id.as_str(), o.role.as_deref()))
            .collect();
        assert_eq!(
            ids,
            [
                ("effort", Some("reasoning")),
                ("autopilot", None),
                ("_t3/session-mode", Some("mode"))
            ]
        );
    }

    #[test]
    fn answers_unknown_client_methods() {
        let mut tr = Translator::new(&config(None));
        for (method, id) in [
            ("fs/read_text_file", json!(4)),
            ("fs/write_text_file", json!(5)),
            ("terminal/create", json!("term-1")),
        ] {
            let line = format!(
                r#"{{"jsonrpc":"2.0","id":{},"method":"{method}","params":{{}}}}"#,
                id
            );
            let actions = tr.on_line(&line, 1);
            let [Action::Write(v)] = &actions[..] else {
                panic!("{method} produced {actions:?}")
            };
            assert_eq!(v["error"]["code"], -32601, "{method} is method-not-found");
            assert_eq!(v["id"], id, "{method} echoes the id unchanged");
        }
    }

    #[test]
    fn forms_become_question_cards_and_their_answers_go_back() {
        let mut tr = Translator::new(&config(None));
        // Outside a turn a form cannot reach anyone, so it is declined.
        let form = json!({ "jsonrpc": "2.0", "id": 6, "method": "elicitation/create", "params": {
            "mode": "form", "message": "Pick", "requestedSchema": { "properties": {
                "q1": { "type": "string", "title": "DB", "description": "Which database?",
                        "oneOf": [{ "const": "pg", "title": "Postgres" }] } }, "required": ["q1"] } } });
        let actions = tr.on_line(&form.to_string(), 1);
        let [Action::Write(v)] = &actions[..] else {
            panic!("{actions:?}")
        };
        assert_eq!(v["result"]["action"], "decline");
        tr.turn = Some(TurnId::new());
        let actions = tr.on_line(&form.to_string(), 1);
        let [Action::Out(SessionOutput::Request(r))] = &actions[..] else {
            panic!("{actions:?}")
        };
        let RequestKind::Questions { questions } = &r.kind else {
            panic!()
        };
        assert_eq!(questions[0].question, "Which database?");
        let answers = [("Which database?".to_owned(), "Postgres".to_owned())].into();
        let actions = tr.answer(&r.native_id, &RequestDecision::Answer { answers });
        let [Action::Write(v)] = &actions[..] else {
            panic!("{actions:?}")
        };
        assert_eq!(
            v["result"],
            json!({ "action": "accept", "content": { "q1": "pg" } })
        );
    }

    fn open_turn(flavor: Flavor) -> (Translator, TurnId, Value) {
        let mut tr = Translator::new(&config(None));
        tr.profile.flavor = flavor;
        tr.session_id = Some("s".into());
        let turn = TurnId::new();
        let prompt = tr.prompt(turn.clone(), "hi").unwrap();
        (tr, turn, prompt)
    }

    fn suggestion_update(session: &str, prompts: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session,
            "update": { "sessionUpdate": "prompt_suggestions_update", "suggestions": prompts } } })
    }

    fn suggested(actions: &[Action]) -> Vec<(&TurnId, &str)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Out(SessionOutput::PromptSuggestion { turn_id, text }) => {
                    Some((turn_id, text.as_str()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn prompt_suggestions_are_advertised_only_when_the_setting_is_on() {
        let mut tr = Translator::new(&config(None));
        assert!(tr.begin()["params"]["clientCapabilities"]["session"].is_null());
        let mut on = config(None);
        on.prompt_suggestions = true;
        let mut tr = Translator::new(&on);
        assert_eq!(
            tr.begin()["params"]["clientCapabilities"]["session"],
            json!({ "promptSuggestions": {} })
        );
    }

    #[test]
    fn a_prompt_suggestion_is_offered_against_the_last_prompt_and_replaced_by_the_next_list() {
        let mut on = config(None);
        on.prompt_suggestions = true;
        let mut tr = Translator::new(&on);
        tr.session_id = Some("s".into());
        let turn = TurnId::new();
        let prompt = tr.prompt(turn.clone(), "hi").unwrap();
        tr.on_line(
            &json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn" } })
                .to_string(),
            1,
        );
        // It arrives after the prompt's response, with no turn open; a resource link is skipped.
        let list = json!([
            { "prompt": [{ "type": "resource_link", "uri": "file:///a", "name": "a" }] },
            { "prompt": [{ "type": "text", "text": "Run the " }, { "type": "text", "text": "tests" }] },
        ]);
        let out = tr.on_line(&suggestion_update("s", list).to_string(), 2);
        assert_eq!(suggested(&out), vec![(&turn, "Run the tests")]);
        // Another session's update is not ours; a list with nothing offerable withdraws the last.
        assert!(
            suggested(&tr.on_line(&suggestion_update("other", json!([])).to_string(), 3))
                .is_empty()
        );
        let out = tr.on_line(&suggestion_update("s", json!([])).to_string(), 4);
        assert_eq!(suggested(&out), vec![(&turn, "")]);
    }

    #[test]
    fn no_prompt_suggestion_follows_a_continuation_or_when_the_setting_is_off() {
        let update = suggestion_update(
            "s",
            json!([{ "prompt": [{ "type": "text", "text": "More" }] }]),
        );
        let mut on = config(None);
        on.prompt_suggestions = true;
        let mut tr = Translator::new(&on);
        tr.session_id = Some("s".into());
        tr.prompt(
            TurnId::new(),
            &format!("{}\nkeep going", crate::RESUME_PROMPT),
        )
        .unwrap();
        assert!(suggested(&tr.on_line(&update.to_string(), 1)).is_empty());
        let mut tr = Translator::new(&config(None));
        tr.session_id = Some("s".into());
        tr.prompt(TurnId::new(), "hi").unwrap();
        assert!(suggested(&tr.on_line(&update.to_string(), 1)).is_empty());
    }

    fn items(actions: &[Action]) -> Vec<&Item> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Out(SessionOutput::Item(i)) => Some(i),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn agents_plans_are_one_row_that_updates() {
        let (mut tr, _, _) = open_turn(Flavor::Generic);
        let plan = |status: &str| {
            json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s",
                "update": { "sessionUpdate": "plan", "entries": [
                    { "content": "Read", "priority": "medium", "status": status },
                    { "content": "Write", "priority": "medium", "status": "pending" } ] } } })
            .to_string()
        };
        let first = tr.on_line(&plan("in_progress"), 1);
        let second = tr.on_line(&plan("completed"), 2);
        let (a, b) = (items(&first)[0].clone(), items(&second)[0].clone());
        assert_eq!(a.id, b.id, "one row");
        let ItemKind::ToolCall { name, output, .. } = &b.kind else {
            panic!()
        };
        assert_eq!(name, "update_plan");
        assert_eq!(output.as_deref(), Some("[x] Read\n[ ] Write"));
    }

    #[test]
    fn antigravitys_update_steps_calls_are_the_plan_not_tool_rows() {
        let (mut tr, _, _) = open_turn(Flavor::Antigravity);
        let call = |update: Value| {
            json!({ "jsonrpc": "2.0", "method": "session/update",
                "params": { "sessionId": "s", "update": update } })
            .to_string()
        };
        let started = tr.on_line(
            &call(json!({ "sessionUpdate": "tool_call", "toolCallId": "u1",
                "title": "Run update_steps", "kind": "other", "status": "in_progress",
                "rawInput": { "steps": [{ "title": "A", "status": "in_progress" },
                                         { "title": "B", "status": "pending" }] } })),
            1,
        );
        let ItemKind::ToolCall { name, output, .. } = &items(&started)[0].kind else {
            panic!()
        };
        assert_eq!(
            (name.as_str(), output.as_deref()),
            ("update_plan", Some("[~] A\n[ ] B"))
        );
        // Its later updates name it by id only: nothing to show.
        let done = tr.on_line(
            &call(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "u1", "status": "completed" })),
            2,
        );
        assert!(items(&done).is_empty(), "{done:?}");
        // Another tool is a row as before.
        let other = tr.on_line(
            &call(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run ls", "kind": "execute" })),
            3,
        );
        assert_eq!(items(&other).len(), 1);
    }

    #[test]
    fn antigravity_reads_files_for_the_agent_inside_its_folders_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let mut cfg = config(None);
        cfg.cwd = dir.path().to_path_buf();
        let attachments = tempfile::tempdir().unwrap();
        cfg.attachments = attachments.path().to_path_buf();
        let mut tr = Translator::new(&cfg);
        tr.profile.flavor = Flavor::Antigravity;
        assert_eq!(
            tr.begin()["params"]["clientCapabilities"]["fs"]["readTextFile"],
            true
        );
        assert_eq!(
            tr.begin()["params"]["clientCapabilities"]["fs"]["writeTextFile"],
            false
        );
        let ask = |path: &str| {
            json!({ "jsonrpc": "2.0", "id": 7, "method": "fs/read_text_file",
                "params": { "sessionId": "s", "path": path } })
            .to_string()
        };
        let [Action::Write(ok)] = &tr.on_line(&ask("a.txt"), 1)[..] else {
            panic!()
        };
        assert_eq!(ok["result"]["content"], "hello");
        let [Action::Write(refused)] = &tr.on_line(&ask("../outside.txt"), 1)[..] else {
            panic!()
        };
        assert_eq!(refused["error"]["code"], -32602);
        // Other agents still answer method-not-found.
        let mut other = Translator::new(&cfg);
        let [Action::Write(no)] = &other.on_line(&ask("a.txt"), 1)[..] else {
            panic!()
        };
        assert_eq!(no["error"]["code"], -32601);
    }

    #[test]
    fn vibes_retries_are_notices_and_its_rate_limit_is_a_usage_limit() {
        let (mut tr, _, prompt) = open_turn(Flavor::Vibe);
        let retry = json!({ "jsonrpc": "2.0", "method": "_session/retrying",
            "params": { "sessionId": "s", "category": "rate_limited", "detail": "Too many requests" } });
        let actions = tr.on_line(&retry.to_string(), 1);
        let ItemKind::Notice { title, message } = &items(&actions)[0].kind else {
            panic!("{actions:?}")
        };
        assert!(title.contains("rate limited"), "{title}");
        assert_eq!(message, "Too many requests");
        let limited = json!({ "jsonrpc": "2.0", "id": prompt["id"],
            "error": { "code": -31001, "message": "Rate limit reached" } });
        let actions = tr.on_line(&limited.to_string(), 2);
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::UsageLimit { label, .. }) if label == "Mistral Vibe"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::TurnFinished {
                status: TurnStatus::Failed { .. },
                ..
            })
        )));
    }

    #[test]
    fn glms_prompt_usage_fills_the_context_meter() {
        let (mut tr, _, prompt) = open_turn(Flavor::Glm);
        let done = json!({ "jsonrpc": "2.0", "id": prompt["id"],
            "result": { "stopReason": "end_turn", "usage": { "inputTokens": 1200, "outputTokens": 30, "totalTokens": 1230 } } });
        let actions = tr.on_line(&done.to_string(), 1);
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::ContextUsage {
                used: 1200,
                window: None
            })
        )));
        // A generic agent's usage update carries the window too.
        let (mut tr, _, _) = open_turn(Flavor::Generic);
        let update = json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s",
            "update": { "sessionUpdate": "usage_update", "used": 5000, "size": 200000 } } });
        assert!(tr.on_line(&update.to_string(), 1).iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::ContextUsage {
                used: 5000,
                window: Some(200000)
            })
        )));
    }

    #[tokio::test]
    async fn devins_commands_run_in_client_terminals_its_tool_rows_show() {
        let (late, mut late_rx) = mpsc::unbounded_channel();
        let mut tr = Translator::new(&config(None));
        tr.profile.flavor = Flavor::Devin;
        assert!(tr.begin()["params"]["clientCapabilities"]["terminal"].is_null());
        tr.terminals = Some(super::super::acp_terminals::Terminals::new(
            std::env::temp_dir(),
            vec![],
            true,
            late,
        ));
        assert_eq!(tr.begin()["params"]["clientCapabilities"]["terminal"], true);
        tr.session_id = Some("s".into());
        tr.prompt(TurnId::new(), "go").unwrap();
        let request = |id: i64, method: &str, params: Value| {
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
        };
        let [Action::Write(made)] = &tr.on_line(
            &request(
                5,
                "terminal/create",
                json!({ "sessionId": "s", "command": "echo from-devin" }),
            ),
            1,
        )[..] else {
            panic!()
        };
        let terminal = made["result"]["terminalId"].as_str().unwrap().to_owned();
        let wait = json!({ "sessionId": "s", "terminalId": terminal });
        assert!(
            tr.on_line(&request(6, "terminal/wait_for_exit", wait), 2)
                .is_empty()
        );
        let ended = tokio::time::timeout(std::time::Duration::from_secs(20), late_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ended["id"], 6);
        // The tool call embeds the terminal: its row shows what ran.
        let update = json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s",
            "update": { "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run command",
                "status": "completed", "content": [{ "type": "terminal", "terminalId": terminal }] } } });
        let actions = tr.on_line(&update.to_string(), 3);
        let ItemKind::ToolCall { output, .. } = &items(&actions)[0].kind else {
            panic!()
        };
        assert!(
            output.as_deref().unwrap().contains("from-devin"),
            "{output:?}"
        );
    }

    #[test]
    fn copilot_idle_ends_the_turn_and_the_late_answer_is_ignored() {
        let mut tr = Translator::new(&config(None));
        tr.profile.flavor = Flavor::Copilot;
        assert_eq!(
            tr.begin()["params"]["clientCapabilities"]["_meta"]["github.com/copilot"]["events"][7],
            "assistant.idle"
        );
        tr.session_id = Some("s".into());
        let turn = TurnId::new();
        let prompt = tr.prompt(turn.clone(), "hi").unwrap();
        let idle = json!({ "jsonrpc": "2.0", "method": "github.com/copilot/sessionEvent",
            "params": { "sessionId": "s", "type": "assistant.idle", "data": {} } });
        let actions = tr.on_line(&idle.to_string(), 1);
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::Out(SessionOutput::TurnFinished {
                status: TurnStatus::Completed,
                ..
            })
        )));
        let late =
            json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn" } });
        assert!(tr.on_line(&late.to_string(), 1).is_empty());
    }

    #[tokio::test]
    async fn kimi_failures_are_read_from_its_log() {
        let home = std::env::temp_dir().join(format!("ochre-kimi-{}", uuid::Uuid::new_v4()));
        let log = home
            .join("sessions")
            .join("ws1")
            .join("sess-1")
            .join("agents")
            .join("main");
        std::fs::create_dir_all(&log).unwrap();
        std::fs::write(
            log.join("wire.jsonl"),
            "{\"type\":\"turn.started\"}
{\"type\":\"turn.ended\",\"agentId\":\"main\",\"reason\":\"failed\",\"error\":{\"code\":\"provider.rate_limit\",\"message\":\"Rate limited\"}}
",
        )
        .unwrap();
        let mut c = config(None);
        c.env
            .push(("KIMI_CODE_HOME".into(), home.display().to_string()));
        let status = kimi_outcome(&c, Some("sess-1"), None).await;
        assert_eq!(
            status,
            Some(TurnStatus::Failed {
                message: "Rate limited".into()
            })
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn loads_advertised_sessions_and_falls_back_to_new() {
        let mut tr = Translator::new(&config(Some("ses_old".into())));
        assert_eq!(tr.begin()["method"], "initialize");

        let load = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }
        });
        let actions = tr.on_line(&load.to_string(), 1);
        let [Action::Write(session_load)] = &actions[..] else {
            panic!("no session/load");
        };
        assert_eq!(session_load["method"], "session/load");
        assert_eq!(session_load["params"]["sessionId"], "ses_old");

        let loaded = json!({ "jsonrpc": "2.0", "id": 2, "result": {} });
        let actions = tr.on_line(&loaded.to_string(), 1);
        let [Action::Out(SessionOutput::SessionId(id))] = &actions[..] else {
            panic!("no session id");
        };
        assert_eq!(id, "ses_old");

        // Without the advertisement the same stored id starts a fresh session instead.
        let mut tr = Translator::new(&config(Some("ses_old".into())));
        tr.begin();
        let no_load = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        let actions = tr.on_line(&no_load.to_string(), 1);
        let [Action::Write(session_new)] = &actions[..] else {
            panic!("no session/new");
        };
        assert_eq!(session_new["method"], "session/new");
    }

    #[test]
    fn ochres_server_goes_over_http_or_the_bridge_and_instructions_lead_the_first_prompt() {
        let mut c = config(None);
        c.tools.ochre = Some(crate::thread_mcp::OchreServer {
            url: "http://127.0.0.1:9/mcp".into(),
            authorization: "Bearer t".into(),
            bridge: Some((
                "ochre.exe".into(),
                vec![("OCHRE_MCP_TOKEN".into(), "t".into())],
            )),
            browser: false,
        });
        for (http, want) in [(false, "command"), (true, "url")] {
            let mut tr = Translator::new(&c);
            tr.begin();
            let init = json!({
                "jsonrpc": "2.0", "id": 1,
                "result": { "protocolVersion": 1, "agentCapabilities": { "mcpCapabilities": { "http": http } } }
            });
            let [Action::Write(new)] = &tr.on_line(&init.to_string(), 1)[..] else {
                panic!("no session/new");
            };
            let ochre = &new["params"]["mcpServers"][0];
            assert_eq!(ochre["name"], "ochre");
            assert!(ochre.get(want).is_some(), "{ochre}");
        }
        let mut tr = Translator::new(&c);
        tr.session_id = Some("s".into());
        let first = tr.prompt(TurnId::new(), "hi").unwrap_or_default();
        let text = first["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.starts_with("<ochre_instructions>") && text.ends_with("hi\n</user_request>"));
        assert!(text.contains("## Ochre interaction mode: Default"));
        let second = tr.prompt(TurnId::new(), "again").unwrap_or_default();
        assert_eq!(second["params"]["prompt"][0]["text"], "again");
    }

    #[test]
    fn plan_mode_is_told_to_an_acp_agent_and_again_when_it_changes() {
        let mut plain = config(None);
        plain.permission_mode = PermissionMode::Plan;
        let mut tr = Translator::new(&plain);
        tr.session_id = Some("s".into());
        let text = |tr: &mut Translator, said: &str| {
            let sent = tr.prompt(TurnId::new(), said).unwrap_or_default();
            sent["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        let first = text(&mut tr, "design it");
        assert!(
            first.starts_with("<ochre_instructions>\n## Ochre interaction mode: Plan"),
            "{first}"
        );
        assert!(first.ends_with("<user_request>\ndesign it\n</user_request>"));
        assert!(!first.contains("## Ochre\n"), "no Ochre tools here");
        assert_eq!(text(&mut tr, "more"), "more");
        // Out of plan mode, the agent is told once; a slash command goes as typed.
        tr.permission_mode = PermissionMode::Supervised;
        assert_eq!(text(&mut tr, "/compact"), "/compact");
        let back = text(&mut tr, "now build it");
        assert!(
            back.contains("## Ochre interaction mode: Default"),
            "{back}"
        );
        assert_eq!(text(&mut tr, "ok"), "ok");
        // A session in default mode that meets no Ochre tools sees its prompts unchanged.
        let mut quiet = Translator::new(&config(None));
        quiet.session_id = Some("s".into());
        assert_eq!(text(&mut quiet, "hello"), "hello");
    }

    fn prompt_text_of(sent: Option<Value>) -> String {
        sent.unwrap_or_default()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn planning() -> Translator {
        let mut c = config(None);
        c.permission_mode = PermissionMode::Plan;
        let mut tr = Translator::new(&c);
        tr.session_id = Some("s".into());
        tr
    }

    #[test]
    fn plan_mode_is_told_when_a_prompt_starts_with_a_path() {
        for said in [
            "/src/app.ts crashes on startup.",
            "  /tmp/build.log shows a failure",
            "/",
            "// a comment",
        ] {
            let sent = prompt_text_of(planning().prompt(TurnId::new(), said));
            assert!(
                sent.contains("## Ochre interaction mode: Plan"),
                "{said}: {sent}"
            );
        }
        // A command goes as typed, also after spaces, and the next prompt is told.
        let mut tr = planning();
        assert_eq!(
            prompt_text_of(tr.prompt(TurnId::new(), "  /review it")),
            "  /review it"
        );
        let next = prompt_text_of(tr.prompt(TurnId::new(), "go on"));
        assert!(next.contains("interaction mode: Plan"), "{next}");
    }

    #[test]
    fn a_steer_carries_plan_mode_when_the_turn_began_with_a_command() {
        let mut tr = planning();
        tr.prompt(TurnId::new(), "/review it");
        let steer = prompt_text_of(tr.steer("/src/app.ts too"));
        assert!(steer.contains("interaction mode: Plan"), "{steer}");
        assert_eq!(prompt_text_of(tr.steer("and this")), "and this");
    }

    #[test]
    fn plan_mode_is_told_again_when_the_agent_dropped_the_prompt_or_compacted() {
        for reply in [
            json!({ "error": { "code": -32000, "message": "overloaded" } }),
            json!({ "result": { "stopReason": "cancelled" } }),
            json!({ "result": { "stopReason": "refusal" } }),
        ] {
            let mut tr = planning();
            let sent = tr.prompt(TurnId::new(), "design it").unwrap();
            let mut reply = reply;
            reply["id"] = sent["id"].clone();
            tr.on_line(&reply.to_string(), 1);
            let next = prompt_text_of(tr.prompt(TurnId::new(), "again"));
            assert!(next.contains("interaction mode: Plan"), "{reply}: {next}");
        }
        let mut tr = planning();
        for said in ["design it", "/compact"] {
            let sent = tr.prompt(TurnId::new(), said).unwrap();
            let reply = json!({ "id": sent["id"], "result": { "stopReason": "end_turn" } });
            tr.on_line(&reply.to_string(), 1);
        }
        let next = prompt_text_of(tr.prompt(TurnId::new(), "go on"));
        assert!(next.contains("interaction mode: Plan"), "{next}");
        // A later prompt that fails took nothing with it: the session was told before.
        let sent = tr.prompt(TurnId::new(), "ok").unwrap();
        tr.on_line(
            &json!({ "id": sent["id"], "result": { "stopReason": "cancelled" } }).to_string(),
            1,
        );
        assert_eq!(prompt_text_of(tr.prompt(TurnId::new(), "ok")), "ok");
    }

    #[test]
    fn plan_mode_uses_the_agents_own_plan_mode_and_leaves_it_again() {
        let modes = |current: &str| {
            json!({ "modes": { "currentModeId": current, "availableModes": [
                { "id": "https://agentclientprotocol.com/protocol/session-modes#plan" },
                { "id": "auto" }, { "id": "build" }
            ] } })
        };
        const PLAN: &str = "https://agentclientprotocol.com/protocol/session-modes#plan";
        let set = |writes: Vec<Value>| -> Vec<String> {
            writes
                .iter()
                .filter_map(|w| {
                    w["params"]["modeId"]
                        .as_str()
                        .or(w["params"]["value"].as_str())
                })
                .map(str::to_owned)
                .collect()
        };
        // It wins over the mode picked for the thread, which may edit without asking.
        let mut tr = planning();
        tr.model_options.insert(
            crate::models::ACP_SESSION_MODE_OPTION_ID.into(),
            "auto".into(),
        );
        assert_eq!(set(tr.configure("s", &modes("build"))), [PLAN]);
        assert!(set(tr.configure("s", &modes(PLAN))).is_empty());
        // The mode as config options.
        let options = |mode: &str, collaboration: &str| {
            json!({ "configOptions": [
                { "id": "mode", "category": "mode", "type": "select", "currentValue": mode,
                  "options": [{ "value": "code" }, { "value": "architect" }] },
                { "id": "collab", "category": "collaboration_mode", "type": "select", "currentValue": collaboration,
                  "options": [{ "group": "g", "name": "G", "options": [{ "value": "default" }, { "value": "plan" }] }] }
            ] })
        };
        let mut tr = planning();
        assert_eq!(
            set(tr.configure("s", &options("code", "default"))),
            ["plan", "architect"]
        );
        // Out of plan mode the resumed session is still in the agent's.
        let mut tr = Translator::new(&config(None));
        tr.loading = true;
        assert_eq!(set(tr.configure("s", &modes(PLAN))), ["build"]);
        assert_eq!(
            set(tr.configure("s", &options("architect", "plan"))),
            ["default", "code"]
        );
        // A new session keeps the mode the agent opens in.
        let mut tr = Translator::new(&config(None));
        assert!(set(tr.configure("s", &modes(PLAN))).is_empty());
    }

    #[test]
    fn sessions_get_the_users_mcp_servers() {
        use crate::tools::McpTransport;
        let mut c = config(None);
        c.tools.servers = vec![
            (
                "docs".into(),
                McpTransport::Stdio {
                    command: "definitely-not-on-path".into(),
                    args: vec!["--x".into()],
                    env: vec![crate::tools::McpVar {
                        name: "K".into(),
                        value: "v".into(),
                        sensitive: true,
                        ..Default::default()
                    }],
                },
            ),
            (
                "web".into(),
                McpTransport::Http {
                    oauth: None,
                    url: "https://example.com/mcp".into(),
                    headers: vec![],
                },
            ),
        ];
        // An agent without http MCP gets only the stdio server.
        let mut tr = Translator::new(&c);
        tr.begin();
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        let [Action::Write(new)] = &tr.on_line(&init.to_string(), 1)[..] else {
            panic!("no session/new");
        };
        assert_eq!(
            new["params"]["mcpServers"],
            json!([{ "name": "docs", "command": "definitely-not-on-path", "args": ["--x"], "env": [{ "name": "K", "value": "v" }] }])
        );
        let mut tr = Translator::new(&c);
        tr.begin();
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": { "mcpCapabilities": { "http": true } } }
        });
        let [Action::Write(new)] = &tr.on_line(&init.to_string(), 1)[..] else {
            panic!("no session/new");
        };
        assert_eq!(new["params"]["mcpServers"][1]["type"], "http");
    }

    #[test]
    fn answers_use_the_agents_own_option_ids() {
        let mut tr = Translator::new(&config(None));
        tr.begin();
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        tr.on_line(&init.to_string(), 1);
        let new = json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "ses_1" } });
        tr.on_line(&new.to_string(), 1);
        tr.prompt(TurnId::new(), "hi").unwrap();

        let request = json!({
            "jsonrpc": "2.0", "id": 41, "method": "session/request_permission",
            "params": {
                "sessionId": "ses_1",
                "toolCall": { "toolCallId": "call_1", "title": "write", "rawInput": { "path": "x" } },
                "options": [
                    { "optionId": "opt-allow", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "opt-reject", "name": "Reject once", "kind": "reject_once" },
                ],
            }
        });
        let actions = tr.on_line(&request.to_string(), 1);
        let [Action::Out(SessionOutput::Request(r))] = &actions[..] else {
            panic!("no request");
        };
        assert_eq!(r.native_id, "41");
        let RequestKind::ToolApproval {
            tool_name, input, ..
        } = &r.kind
        else {
            panic!("ACP permission requests are tool approvals");
        };
        assert_eq!(tool_name, "write");
        assert_eq!(input["path"], "x");

        let actions = tr.answer("41", &RequestDecision::Allow);
        let [Action::Write(allow)] = &actions[..] else {
            panic!("no allow");
        };
        assert_eq!(allow["id"], 41);
        assert_eq!(allow["result"]["outcome"]["optionId"], "opt-allow");
        // Answered once; a second answer writes nothing.
        assert!(
            tr.answer("41", &RequestDecision::Deny { message: None })
                .is_empty()
        );

        // Deny picks the agent's reject id; an offer without one answers with an error.
        tr.on_line(&request.to_string(), 1);
        let actions = tr.answer("41", &RequestDecision::Deny { message: None });
        let [Action::Write(deny)] = &actions[..] else {
            panic!("no deny");
        };
        assert_eq!(deny["result"]["outcome"]["optionId"], "opt-reject");

        let one_sided = json!({
            "jsonrpc": "2.0", "id": 42, "method": "session/request_permission",
            "params": {
                "sessionId": "ses_1",
                "toolCall": { "toolCallId": "call_2" },
                "options": [{ "optionId": "only-allow", "kind": "allow_once" }],
            }
        });
        tr.on_line(&one_sided.to_string(), 1);
        let actions = tr.answer("42", &RequestDecision::Deny { message: None });
        let [Action::Write(error)] = &actions[..] else {
            panic!("no error response");
        };
        assert_eq!(error["error"]["code"], -32602);
    }

    #[test]
    fn session_grant_picks_allow_always_when_offered() {
        let mut tr = Translator::new(&config(None));
        tr.begin();
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        tr.on_line(&init.to_string(), 1);
        let new = json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "ses_1" } });
        tr.on_line(&new.to_string(), 1);
        tr.prompt(TurnId::new(), "hi").unwrap();
        let ask = |id: u64, options: Value| {
            json!({
                "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": { "sessionId": "ses_1", "toolCall": { "toolCallId": "c" }, "options": options },
            })
            .to_string()
        };
        let with_always = json!([
            { "optionId": "once", "kind": "allow_once" },
            { "optionId": "always", "kind": "allow_always" },
            { "optionId": "no", "kind": "reject_once" },
        ]);
        let actions = tr.on_line(&ask(51, with_always), 1);
        let [Action::Out(SessionOutput::Request(r))] = &actions[..] else {
            panic!("no request");
        };
        assert!(matches!(
            r.kind,
            RequestKind::ToolApproval {
                session_grant: true,
                ..
            }
        ));
        let actions = tr.answer("51", &RequestDecision::AllowSession);
        let [Action::Write(chosen)] = &actions[..] else {
            panic!("no answer");
        };
        assert_eq!(chosen["result"]["outcome"]["optionId"], "always");

        // An agent that offers only allow-once is not offered the grant, and still gets the
        // approval if a stale client sends it (as T3 does).
        let once_only = json!([
            { "optionId": "once", "kind": "allow_once" },
            { "optionId": "no", "kind": "reject_once" },
        ]);
        let actions = tr.on_line(&ask(52, once_only), 1);
        let [Action::Out(SessionOutput::Request(r))] = &actions[..] else {
            panic!("no request");
        };
        assert!(matches!(
            r.kind,
            RequestKind::ToolApproval {
                session_grant: false,
                ..
            }
        ));
        let actions = tr.answer("52", &RequestDecision::AllowSession);
        let [Action::Write(chosen)] = &actions[..] else {
            panic!("no answer");
        };
        assert_eq!(chosen["result"]["outcome"]["optionId"], "once");
    }

    #[test]
    fn cancel_settles_permissions_and_ends_interrupted() {
        let mut tr = Translator::new(&config(None));
        tr.begin();
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        tr.on_line(&init.to_string(), 1);
        let new = json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "ses_1" } });
        tr.on_line(&new.to_string(), 1);
        let turn = TurnId::new();
        tr.prompt(turn.clone(), "hi").unwrap();

        let request = json!({
            "jsonrpc": "2.0", "id": 9, "method": "session/request_permission",
            "params": { "sessionId": "ses_1", "toolCall": { "toolCallId": "c1" }, "options": [] }
        });
        tr.on_line(&request.to_string(), 1);

        let actions = tr.cancel();
        let [Action::Write(cancel), Action::Write(outcome)] = &actions[..] else {
            panic!("cancel produced {actions:?}")
        };
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "ses_1");
        assert_eq!(outcome["id"], 9);
        assert_eq!(outcome["result"]["outcome"]["outcome"], "cancelled");

        let response =
            json!({ "jsonrpc": "2.0", "id": 3, "result": { "stopReason": "cancelled" } });
        let actions = tr.on_line(&response.to_string(), 1);
        let [Action::Out(SessionOutput::TurnFinished { status, .. })] = &actions[..] else {
            panic!("turn did not finish");
        };
        assert_eq!(*status, TurnStatus::Interrupted);
        // A late answer finds nothing to write.
        assert!(tr.answer("9", &RequestDecision::Allow).is_empty());
    }

    #[test]
    fn failed_stop_reasons_map_to_failures() {
        let mut tr = Translator::new(&config(None));
        tr.begin();
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        tr.on_line(&init.to_string(), 1);
        let new = json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "ses_1" } });
        tr.on_line(&new.to_string(), 1);
        tr.prompt(TurnId::new(), "hi").unwrap();
        let refusal = json!({
            "jsonrpc": "2.0", "id": 3, "result": { "stopReason": "refusal" }
        });
        let actions = tr.on_line(&refusal.to_string(), 1);
        let [Action::Out(SessionOutput::TurnFinished { status, .. })] = &actions[..] else {
            panic!("turn did not finish");
        };
        assert!(matches!(status, TurnStatus::Failed { .. }));
    }

    #[test]
    fn version_mismatch_and_error_responses_are_fatal() {
        let mut tr = Translator::new(&config(None));
        tr.begin();
        let v2 = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": 2, "agentCapabilities": {} }
        });
        tr.on_line(&v2.to_string(), 1);
        let fatal = tr.take_fatal().unwrap();
        assert!(fatal.contains("protocol version"));

        let mut tr = Translator::new(&config(None));
        tr.begin();
        let auth = json!({
            "jsonrpc": "2.0", "id": 1,
            "error": { "code": -32000, "message": "auth_required" }
        });
        tr.on_line(&auth.to_string(), 1);
        assert_eq!(
            tr.take_fatal().unwrap(),
            "The agent rejected initialize: auth_required"
        );
    }
}
