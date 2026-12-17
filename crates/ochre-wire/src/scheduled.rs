//! Scheduled tasks and their webhooks as clients see them: the task, its schedule and webhook
//! rules, what a client may set, and the delivery log. The engine runs them (`scheduled_tasks`,
//! `scheduled_webhooks`) and re-exports these shapes.

use std::collections::BTreeMap;

use ochre_core::{Millis, PermissionMode, ProjectId, ProviderKind, ThreadId};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

const MAX_FILTERS: usize = 16;
pub const DEFAULT_PROMPT: &str = "Handle this webhook:\n{{body}}";

/// `Some(None)` is an explicit null: the field is set to nothing, not left alone.
fn double_option<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    Interval {
        every_ms: u64,
    },
    /// `HH:MM` in this machine's time zone; weekdays 0 (Sunday) to 6, none for every day.
    FixedTime {
        time_of_day: String,
        #[serde(default)]
        weekdays: Vec<u8>,
    },
    /// An RFC 3339 time.
    Once {
        run_at: String,
    },
    Webhook(WebhookConfig),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMode {
    /// Each run starts a new thread.
    #[default]
    NewThread,
    /// Runs post in one thread, continuing its conversation.
    Continue,
    /// Runs post in one thread, each in a fresh session.
    FreshSession,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Workspace {
    /// The project checkout.
    #[default]
    Root,
    /// A new worktree per thread.
    Worktree {
        #[serde(default)]
        base_ref: Option<String>,
        #[serde(default)]
        start_from_origin: bool,
    },
    /// A checkout that already exists.
    ExistingWorktree { path: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    #[default]
    Never,
    Running,
    Succeeded,
    Failed,
}

/// How a run reaches the bound thread when its agent is busy (T3's `sendMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendMode {
    /// Wait for the current turn to finish.
    #[default]
    Queue,
    /// "Steer or start": join the running turn when it can take the prompt as it is, else queue.
    Auto,
}

impl SendMode {
    fn is_queue(&self) -> bool {
        *self == SendMode::Queue
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule: Schedule,
    pub project_id: ProjectId,
    /// The thread runs post in (`continue` and `fresh_session`, once the first run made it).
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    #[serde(default)]
    pub thread_mode: ThreadMode,
    /// Only a task that continues one thread has a turn to join; the rest always queue.
    #[serde(default, skip_serializing_if = "SendMode::is_queue")]
    pub send_mode: SendMode,
    #[serde(default)]
    pub workspace: Workspace,
    pub provider: ProviderKind,
    /// With an added ACP agent: which one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instance: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub model_options: BTreeMap<String, String>,
    pub permission_mode: PermissionMode,
    /// `user` or `agent`.
    pub created_by: String,
    pub created_at: Millis,
    pub updated_at: Millis,
    #[serde(default)]
    pub next_run_at: Option<Millis>,
    #[serde(default)]
    pub last_run_at: Option<Millis>,
    #[serde(default)]
    pub last_run_status: RunStatus,
    #[serde(default)]
    pub last_run_error: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    /// The last run's message still waits in the thread queue, so the agent has not read it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub last_run_queued: bool,
    /// The last run was sent and its turn has not ended, so its status is not final yet.
    #[serde(default, skip_serializing_if = "is_false")]
    pub last_run_in_progress: bool,
    /// The turn the last run's message went to, while `last_run_in_progress`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_turn: Option<String>,
    /// A shell command run before each scheduled run, in the thread's folder: the run starts only
    /// if it exits 0 (T3's gate script). Set by a person; agents cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_script: Option<String>,
    /// A webhook task's URL secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_token: Option<String>,
}

impl ScheduledTask {
    /// T3's `scheduledTaskEffectiveSendMode`: the mode a run sends with.
    pub fn effective_send_mode(&self) -> SendMode {
        if self.thread_mode == ThreadMode::Continue {
            self.send_mode
        } else {
            SendMode::Queue
        }
    }

    /// T3's `reportedScheduledRunStatus`: a task whose last run was sent but whose turn has not
    /// ended still reads Running; pair it with [`ScheduledTask::is_queued`] for "Queued".
    pub fn reported_status(&self) -> RunStatus {
        if self.last_run_status == RunStatus::Succeeded
            && (self.last_run_queued || self.last_run_in_progress)
        {
            RunStatus::Running
        } else {
            self.last_run_status
        }
    }

    /// The last run's message waits behind a turn.
    pub fn is_queued(&self) -> bool {
        self.last_run_status == RunStatus::Succeeded && self.last_run_queued
    }
}

/// What a client may set; the rest is Ochre's.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskInput {
    pub id: Option<String>,
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub enabled: Option<bool>,
    pub schedule: Option<Schedule>,
    pub project_id: Option<ProjectId>,
    /// `Some(None)` unbinds.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub thread_id: Option<Option<ThreadId>>,
    pub thread_mode: Option<ThreadMode>,
    /// Omitted keeps the stored mode, which may be one only Settings offers.
    pub send_mode: Option<SendMode>,
    /// Omitted keeps the stored command; `Some(None)` clears it. Only a person's clients send it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub gate_script: Option<Option<String>>,
    pub workspace: Option<Workspace>,
    pub provider: Option<ProviderKind>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub provider_instance: Option<Option<String>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub model: Option<Option<String>>,
    pub model_options: Option<BTreeMap<String, String>>,
    pub permission_mode: Option<PermissionMode>,
    pub created_by: Option<String>,
    /// A webhook signing secret to store (never returned).
    pub webhook_secret: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookConfig {
    #[serde(default)]
    pub signature: Option<Signature>,
    /// Requests older than this many minutes (1 to 1440) are refused.
    #[serde(default)]
    pub max_delivery_age_minutes: Option<u32>,
    #[serde(default)]
    pub dedupe: Option<Dedupe>,
    #[serde(default)]
    pub filters: Vec<Filter>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    /// The request header with the HMAC-SHA256 of the body.
    pub header: String,
    pub encoding: SignatureEncoding,
    /// e.g. `sha256=`.
    #[serde(default)]
    pub prefix: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureEncoding {
    Hex,
    Base64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dedupe {
    /// A request whose key ran in the last 7 days does not run again.
    #[serde(default)]
    pub replay_key: Option<String>,
    /// Requests with one key within the window run once, with the latest payload.
    #[serde(default)]
    pub coalesce_key: Option<String>,
    #[serde(default)]
    pub coalesce_window_seconds: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter {
    /// `body.x`, `headers.x` or `query.x`; `[]` fans out over a list.
    pub path: String,
    pub op: FilterOp,
    #[serde(default)]
    pub value: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Equals,
    NotEquals,
    StartsWith,
    In,
    Exists,
}

/// A template of nothing but `{{body.x}}`, `{{headers.x}}`, `{{query.x}}` or `{{request}}`.
pub fn dedupe_template(text: &str) -> bool {
    let mut rest = text;
    let mut any = false;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open..].find("}}") else {
            return false;
        };
        let expr = rest[open + 2..open + close].trim();
        let root = expr.split(['.', '[']).next().unwrap_or_default();
        if !matches!(root, "body" | "headers" | "query" | "request") {
            return false;
        }
        any = true;
        rest = &rest[open + close + 2..];
    }
    any && !rest.contains("}}")
}

impl WebhookConfig {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(m) = self.max_delivery_age_minutes
            && !(1..=1440).contains(&m)
        {
            return Err("`max_delivery_age_minutes` is 1 to 1440.".into());
        }
        if let Some(d) = &self.dedupe {
            for key in [&d.replay_key, &d.coalesce_key].into_iter().flatten() {
                if !dedupe_template(key) {
                    return Err("A dedupe key is a template of {{body.x}}, {{headers.x}}, {{query.x}} or {{request}}.".into());
                }
            }
            if let Some(w) = d.coalesce_window_seconds
                && !(10..=3600).contains(&w)
            {
                return Err("The coalesce window is 10 to 3600 seconds.".into());
            }
        }
        if self.filters.len() > MAX_FILTERS {
            return Err("At most 16 filters.".into());
        }
        for f in &self.filters {
            let root = f.path.split(['.', '[']).next().unwrap_or_default();
            if !matches!(root, "body" | "headers" | "query") {
                return Err("A filter's path starts with body, headers or query.".into());
            }
            let ok = match f.op {
                FilterOp::Exists => true,
                FilterOp::In => f.value.as_ref().and_then(Value::as_array).is_some_and(|a| {
                    !a.is_empty()
                        && a.iter().all(|v| {
                            v.as_str()
                                .is_some_and(|s| !s.contains(',') && s.trim() == s)
                        })
                }),
                _ => f.value.as_ref().is_some_and(Value::is_string),
            };
            if !ok {
                return Err("Invalid filter".into());
            }
        }
        if let Some(s) = &self.signature
            && s.header.trim().is_empty()
        {
            return Err("Enter the signature header and secret.".into());
        }
        Ok(())
    }
}

/// One logged request (T3's delivery log).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub task_id: String,
    pub received_at: Millis,
    pub method: String,
    pub query: Value,
    pub headers: Value,
    pub body: String,
    pub body_size: usize,
    pub truncated: bool,
    /// accepted, dispatch_failed, duplicate, coalesced, rejected_signature, disabled,
    /// rate_limited, expired, filtered.
    pub outcome: String,
    pub signature_verified: bool,
    pub missing_fields: Vec<String>,
    pub prompt: Option<String>,
    pub error: Option<String>,
}

/// `HH:MM`, hours 0-23.
pub fn parse_time_of_day(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.trim().split_once(':')?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// `scheduled_task_enable`: pause or resume a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnableParams {
    pub id: String,
    pub enabled: bool,
}

/// `scheduled_task_run`: the thread the run started, when it made one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStarted {
    pub thread_id: Option<ThreadId>,
}
