//! What the workflow engine needs from the app around it: the clock, agent threads, and the
//! issue and pull request hosts. The app implements it; tests use [`FakePlatform`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::Value;

/// What an `agent` step asks for.
#[derive(Clone, Debug)]
pub struct AgentStart {
    pub run_id: String,
    pub workflow: String,
    pub step: String,
    pub title: String,
    pub brief: String,
    /// A JSON Schema the agent's result must fit; none for a step that returns its last reply.
    pub returns: Option<Value>,
    /// A project id or folder; none when continuing `thread`.
    pub project: Option<String>,
    /// A thread an earlier agent step made, to carry on in.
    pub thread: Option<String>,
    pub model: Option<Value>,
    pub workspace: Option<Value>,
    pub runtime_mode: Option<String>,
    pub interaction_mode: Option<String>,
    pub environment: Option<String>,
    pub issue: Option<Value>,
}

/// Where an agent's turn stands.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentStatus {
    Running,
    /// The turn ended. `output` is the structured result the agent handed in, when it did.
    Finished {
        reply: String,
        output: Option<Value>,
    },
    /// The turn crashed or was cut off.
    Failed(String),
    /// A person stopped it.
    Stopped(String),
}

/// How a thread could not be started.
#[derive(Clone, Debug, PartialEq)]
pub enum StartError {
    /// Nothing to run in (no project at that folder, an environment out of reach): the run
    /// resumes by itself.
    Unavailable(String),
    Failed(String),
}

pub trait Platform: Send + Sync {
    fn now_ms(&self) -> i64;

    /// Seconds east of UTC at that time, for `daily`.
    fn utc_offset_secs(&self, at_ms: i64) -> i32 {
        use chrono::{Offset, TimeZone};
        chrono::Local
            .timestamp_millis_opt(at_ms)
            .single()
            .map_or(0, |t| t.offset().fix().local_minus_utc())
    }

    fn start_agent(&self, request: &AgentStart) -> Result<String, StartError>;
    /// Sends a message to a thread, as a correction or a continuation.
    fn send_to_agent(&self, thread: &str, text: &str) -> Result<(), String>;
    fn agent_status(&self, thread: &str) -> AgentStatus;
    fn stop_agent(&self, thread: &str);

    /// Issues and pull requests: `issues.list`, `issues.read`, `issues.comment`,
    /// `issues.setState`, `issues.create`, `pullRequests.list`, `pullRequests.read`,
    /// `pullRequests.comment`, `pullRequests.act`, `pullRequests.standing`.
    fn forge(&self, op: &str, args: &Value) -> Result<Value, String>;

    /// A run, a question or a trigger changed: the app refreshes what it shows.
    fn changed(&self) {}
}

/// A platform with a clock the test sets and scripted answers.
#[derive(Default)]
pub struct FakePlatform {
    pub now: AtomicI64,
    pub started: Mutex<Vec<AgentStart>>,
    pub sent: Mutex<Vec<(String, String)>>,
    pub stopped: Mutex<Vec<String>>,
    /// thread id -> status the next poll gives.
    pub statuses: Mutex<HashMap<String, AgentStatus>>,
    pub forge_calls: Mutex<Vec<(String, Value)>>,
    pub forge_answers: Mutex<BTreeMap<String, Value>>,
    pub start_error: Mutex<Option<StartError>>,
    /// Runs once while the next agent is starting.
    pub on_start: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub changes: AtomicI64,
}

impl FakePlatform {
    pub fn at(ms: i64) -> Self {
        let p = Self::default();
        p.now.store(ms, Ordering::SeqCst);
        p
    }

    pub fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn set_status(&self, thread: &str, status: AgentStatus) {
        self.statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread.to_owned(), status);
    }

    pub fn answer_forge(&self, op: &str, value: Value) {
        self.forge_answers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(op.to_owned(), value);
    }
}

impl Platform for FakePlatform {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn utc_offset_secs(&self, _at_ms: i64) -> i32 {
        0
    }

    fn start_agent(&self, request: &AgentStart) -> Result<String, StartError> {
        if let Some(e) = self
            .start_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(e);
        }
        let during = self
            .on_start
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(during) = during {
            during();
        }
        let mut started = self.started.lock().unwrap_or_else(|e| e.into_inner());
        started.push(request.clone());
        let id = request
            .thread
            .clone()
            .unwrap_or_else(|| format!("thread-{}", started.len()));
        self.statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), AgentStatus::Running);
        Ok(id)
    }

    fn send_to_agent(&self, thread: &str, text: &str) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((thread.to_owned(), text.to_owned()));
        self.statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread.to_owned(), AgentStatus::Running);
        Ok(())
    }

    fn agent_status(&self, thread: &str) -> AgentStatus {
        self.statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread)
            .cloned()
            .unwrap_or(AgentStatus::Running)
    }

    fn stop_agent(&self, thread: &str) {
        self.stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(thread.to_owned());
    }

    fn forge(&self, op: &str, args: &Value) -> Result<Value, String> {
        self.forge_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((op.to_owned(), args.clone()));
        self.forge_answers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(op)
            .cloned()
            .ok_or_else(|| format!("no answer for {op}"))
    }

    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
    }
}
