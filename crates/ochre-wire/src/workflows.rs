//! Workflow runs, questions and definition files as clients see them. `ochre-workflows` builds
//! them and re-exports these shapes.

use ochre_core::Millis;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A run of a workflow.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub workflow: String,
    pub version: u32,
    pub key: Option<String>,
    /// running, waiting, paused, completed, stopped, skipped or cancelled.
    pub status: String,
    pub detail: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    pub subject: Option<Value>,
    pub payload: Value,
    pub parent_run: Option<String>,
    pub parent_step: Option<String>,
    pub trigger: Option<String>,
    pub created_at: Millis,
    pub ended_at: Option<Millis>,
    pub end_reason: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
    /// Paused for a person: `resumeAfter` does not resume it.
    pub held: bool,
    pub resume_attempt: i64,
    pub resume_at: Option<Millis>,
    pub needs_drive: bool,
    /// `pending`, `done` or `failed` once the run ended and has a cleanup hook.
    pub end_state: Option<String>,
    pub end_attempts: i64,
    pub end_at: Option<Millis>,
    pub updated_at: Millis,
    /// Waiting for a place under the workflow's `concurrency`.
    pub queued: bool,
}

impl Run {
    pub fn is_ended(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "stopped" | "skipped" | "cancelled"
        )
    }
}

/// An open question for a person.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub run_id: String,
    pub run_title: String,
    pub workflow: String,
    pub name: String,
    pub title: String,
    pub choices: Vec<Value>,
    pub kind: Option<String>,
    pub kind_label: Option<String>,
    pub data: Option<Value>,
    pub links: Vec<Value>,
    pub details: Vec<Value>,
    pub asked_at: Millis,
    pub timeout_at: Option<Millis>,
}

/// One step of a run as a person reads it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub name: String,
    pub kind: String,
    /// running, waiting, done or failed.
    pub status: String,
    pub detail: Option<String>,
    pub thread: Option<String>,
    pub started_at: Millis,
    pub ended_at: Option<Millis>,
    pub attempts: i64,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub wakes_at: Option<Millis>,
    pub request: Option<Value>,
    pub brief: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    #[serde(flatten)]
    pub run: Run,
    pub steps: Vec<StepView>,
    /// Its version is no longer defined: the run cannot move until it is restored.
    pub retired: bool,
    pub asks: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DefinitionFile {
    pub file: String,
    pub source: String,
    pub error: Option<String>,
    pub workflows: Vec<DefinitionInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionInfo {
    pub name: String,
    pub version: u32,
    pub triggers: Vec<Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunFilter {
    pub workflow: Option<String>,
    pub status: Option<String>,
    pub key_prefix: Option<String>,
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub subject: Option<String>,
    pub include_skipped: bool,
    pub top_level_only: bool,
    /// Only runs listed after the run with this id: the next page.
    pub before: Option<String>,
    pub limit: Option<usize>,
}

/// How far a run is: what its row in a list draws (T3's `WorkflowRunProgress`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u32,
    /// The step it is on, or the last it started, and since when.
    pub step: String,
    pub since: Millis,
}

/// `workflows_view`: what the Workflows page shows.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewParams {
    pub show_skipped: bool,
    /// The run whose feed is open.
    pub selected: Option<String>,
}

/// The runs, the open questions and the run on show; `available` is false when the workflow
/// database did not open.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkflowsView {
    pub available: bool,
    pub enabled: bool,
    pub runs: Vec<Run>,
    pub questions: Vec<Question>,
    /// How far each listed run is, by its id.
    #[serde(default)]
    pub progress: std::collections::BTreeMap<String, Progress>,
    pub view: Option<RunView>,
}

/// `workflow_definition_save`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveDefinition {
    pub file: String,
    pub source: String,
}

/// `workflow_definition_delete`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeleteDefinition {
    pub file: String,
}

/// `workflow_signal`: answers a question with a choice (and the reason it asked for).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Signal {
    pub run: String,
    pub wait: String,
    pub value: Value,
}

/// `workflow_withdraw`: ends a question unanswered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Withdraw {
    pub run: String,
    pub wait: String,
}
