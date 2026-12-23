//! Thread commands: starting, organizing and ending threads, sending and answering. The shapes
//! the window used to hand the facade, plus one params struct per wire method.

use ochre_core::{
    Delegation, IdleCompaction, Millis, PermissionMode, ProjectId, ProviderKind, ProviderSelection,
    Request, RequestId, ThreadGroup, ThreadId, TurnId, merge::SourcePoint,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A worktree to create for a new thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorktree {
    /// Ref to start from; the current branch (or the remote default) when `None`.
    #[serde(default)]
    pub base_ref: Option<String>,
    /// Branch name; a temporary `ochre/<hex>` name when `None`.
    #[serde(default)]
    pub branch: Option<String>,
    /// T3's "Start from remote": fetch the base's remote branch and start from it, falling
    /// back to the local base when there is none.
    #[serde(default)]
    pub start_from_origin: bool,
    /// Work in this existing worktree of the project instead of creating one (T3's
    /// `existing_worktree`: "Current worktree", "Previous worktree", a picked ref's worktree).
    /// Its branch is kept as it is.
    #[serde(default)]
    pub path: Option<String>,
    /// For a project that spans several repositories: the folders to give a worktree (T3's
    /// `repositories`). `None` takes every tracked repository up to eight, and none beyond.
    #[serde(default)]
    pub repositories: Option<Vec<String>>,
    /// The agent thread that asked for this worktree: the project's own layout commands run for
    /// it only from Full access. The host ignores this field on a wire call.
    #[serde(default)]
    pub requested_by: Option<ThreadId>,
}

/// Arguments of a thread launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchThread {
    pub project_id: ProjectId,
    #[serde(default)]
    pub title: String,
    pub provider: ProviderKind,
    /// With [`ProviderKind::Acp`]: the added agent to run.
    #[serde(default)]
    pub provider_instance: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// Per-model options, e.g. `effort` = `high`.
    #[serde(default)]
    pub model_options: BTreeMap<String, String>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// First message; the thread starts idle when `None`.
    #[serde(default)]
    pub prompt: Option<String>,
    /// A delegated task's child: the thread that asked for it. The host ignores this field on a
    /// wire call (only its own agent tools delegate).
    #[serde(default)]
    pub delegated_from: Option<Delegation>,
}

/// What a shelving gesture does to a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShelfAction {
    Pin,
    Unpin,
    Settle,
    Unsettle,
    /// Until this time; `None` is indefinitely.
    Snooze(Option<Millis>),
    Wake,
}

/// What a thread's rewind left as it was.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindReport {
    /// Repositories with no snapshot from before the turn, which keep their current contents.
    pub unrestored: Vec<String>,
}

/// A file attached to one question's answer: its name in the attachments folder and the name
/// the user knows it by.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerFile {
    pub file: String,
    pub name: String,
}

/// The user's answer to a secret request card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretAnswer {
    Save(String),
    SaveFields(BTreeMap<String, String>),
    Decline,
}

/// A predicted next message and the turn it follows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSuggestion {
    pub turn_id: TurnId,
    pub text: String,
}

/// A provider's slash commands and skills (Claude Code's `init`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub commands: Vec<String>,
    pub skills: Vec<String>,
}

// ---- Parameters and answers ---------------------------------------------------------------

/// `thread_rename`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameParams {
    pub thread_id: ThreadId,
    pub title: String,
}

/// `thread_archive`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveParams {
    pub thread_id: ThreadId,
    pub archived: bool,
}

/// `thread_delete_if_unused`'s answer: whether it was deleted (a thread with a turn stays).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleted {
    pub deleted: bool,
}

/// `thread_shelve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelveParams {
    pub thread_id: ThreadId,
    pub action: ShelfAction,
}

/// `thread_set_shelf`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetShelfParams {
    pub thread_id: ThreadId,
    pub shelf: ochre_core::Shelf,
}

/// `thread_group_set`: joins a group, or leaves (`None`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSetParams {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub group: Option<ThreadGroup>,
    /// The group the client saw the thread in (`null`: none); a thread that is in another one by
    /// now is left there and the call fails with `conflict`. Absent: not checked.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected: Option<Option<ThreadGroup>>,
}

fn present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<ThreadGroup>>, D::Error> {
    Option::deserialize(d).map(Some)
}

/// `thread_group_edit`: a new name or icon for every member of a group (its id stays), or no
/// group for any of them (`None`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupEditParams {
    pub group_id: String,
    #[serde(default)]
    pub group: Option<ThreadGroup>,
}

/// Where a thread moves (T3's `ThreadWorkspaceDestination`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum WorkspaceTarget {
    /// The project's own folder.
    Project { project_id: ProjectId },
    /// "Continue without project": an empty folder of its own.
    Scratch,
    /// "Choose folder": this thread works there, in the same project.
    Directory { path: String },
    /// "Change project folder": the project's missing folder is replaced, for every thread in it.
    ProjectDirectory { path: String },
}

/// `thread_move_workspace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveWorkspaceParams {
    pub thread_id: ThreadId,
    pub target: WorkspaceTarget,
}

/// Where the thread works now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedWorkspace {
    pub project_id: ProjectId,
    pub cwd: String,
}

/// `thread_workspace_check`'s answer: "Check again", and what the warning may offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCheck {
    pub path: String,
    /// The folder is gone. A folder that cannot be read is not missing, so it blocks nothing.
    pub missing: bool,
    /// Offer "Change project folder" (`project-directory`) instead of "Choose folder"
    /// (`directory`).
    pub change_project: bool,
    /// The thread may change its workspace at all (not archived, not a subagent).
    pub can_move: bool,
    /// Offer "Continue without project".
    pub can_leave_project: bool,
}

/// `thread_stop_unanswered`: the turn the agent was told to stop and has not confirmed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnansweredStop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
}

/// `thread_force_stop`: lets go of an agent that ignored Stop. Refused when a turn newer than
/// `turn_id` has started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForceStopParams {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
}

/// `thread_fork`: a new thread from the conversation up to `turn_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkParams {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    #[serde(default)]
    pub title: String,
}

/// `thread_side_chat`: a side chat beside `parent`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatParams {
    pub parent: ThreadId,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// The thread a fork or a side chat made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCreated {
    pub thread_id: ThreadId,
}

/// `thread_launch`: a new thread, with a worktree of its own if asked. `thread_id` names the
/// thread when the window chose its id (a fan-out launches several at once).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchParams {
    pub launch: LaunchThread,
    #[serde(default)]
    pub worktree: Option<NewWorktree>,
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    /// The group the thread starts in; ignored while Thread groups is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ThreadGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launched {
    pub thread_id: ThreadId,
    /// The first turn, when a prompt started one.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
}

/// `thread_set_settings`: the model, its options and the permission mode of a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsParams {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub model_options: BTreeMap<String, String>,
    pub permission_mode: PermissionMode,
}

/// `thread_tool_overrides`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOverridesParams {
    pub thread_id: ThreadId,
    pub overrides: ochre_core::ToolOverrides,
}

/// `thread_auto_resume`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoResumeParams {
    pub thread_id: ThreadId,
    pub on: bool,
}

/// `thread_switch_provider`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchParams {
    pub thread_id: ThreadId,
    pub selection: ProviderSelection,
}

/// `thread_regenerate_title`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Titled {
    pub title: String,
}

/// `thread_rollback`: rewind to before `turn_id`, undoing the files too when asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackParams {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub restore_files: bool,
}

/// `thread_merge_back`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeBackParams {
    pub source: ThreadId,
    pub target: ThreadId,
    #[serde(default)]
    pub point: Option<SourcePoint>,
}

/// `task_cancel`: `parent` stops the delegated task `task`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCancelParams {
    pub parent: ThreadId,
    pub task: ThreadId,
}

/// `thread_send_to`: a message that also switches the thread to another provider or model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendToParams {
    pub thread_id: ThreadId,
    pub text: String,
    pub selection: ProviderSelection,
}

/// `queued_turn`: one queued message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedParams {
    pub turn_id: TurnId,
}

/// `thread_idle_compaction`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionParams {
    pub thread_id: ThreadId,
    pub kind: IdleCompaction,
}

/// `plan_implement`: send the thread's latest plan as a message, in `mode`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementParams {
    pub thread_id: ThreadId,
    pub mode: PermissionMode,
}

/// `request_answer`: the answers to a question request, with the files attached to them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerParams {
    pub request_id: RequestId,
    pub answers: BTreeMap<String, String>,
    #[serde(default)]
    pub files: BTreeMap<String, Vec<AnswerFile>>,
}

/// `secret_answer`: the answer to a secret request card (the item that shows it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretAnswerParams {
    pub item_id: ochre_core::ItemId,
    pub answer: SecretAnswer,
}

/// `secret_store_pasted`: a key pasted in the composer, kept out of the chat (T3's
/// `secrets.storePasted`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorePastedParams {
    /// The thread the message is for; a draft has none yet.
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    pub value: String,
}

/// Without the value, so it cannot reach a log line.
impl std::fmt::Debug for StorePastedParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorePastedParams")
            .field("thread_id", &self.thread_id)
            .finish_non_exhaustive()
    }
}

/// Where a pasted key was saved: the file on the host the agent's commands read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSecret {
    pub file: String,
}

/// A yes or no read of a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flag {
    pub value: bool,
}

/// `thread_sole_worktree`'s answer: the thread's worktree when no other thread uses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoleWorktree {
    pub path: Option<String>,
    /// Work that exists only in what would go with it, for the question to name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsaved: Vec<UnsavedWork>,
}

/// A folder with work that is saved nowhere else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsavedWork {
    pub path: String,
    /// Follows the folder's name: "has uncommitted changes (2 files)".
    pub reason: String,
}

/// `new_thread_model`'s arguments: the project the draft is for (none: the global settings).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewThreadModelParams {
    #[serde(default)]
    pub project: Option<ProjectId>,
}

/// The agent, model and effort a new thread starts with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewThreadModel {
    pub provider: ProviderKind,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// A tool approval a thread's task, subagent or side chat is waiting on, with the title of the
/// thread that asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FamilyRequest {
    pub title: String,
    pub request: Request,
}

/// Signs the thread's agent in to an MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSignInParams {
    pub thread_id: ThreadId,
    pub server: String,
}

/// The page to approve the sign-in on; `None` when the server is signed in already.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSignInPage {
    pub url: Option<String>,
}

/// `thread_family_requests`'s answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FamilyRequests {
    pub requests: Vec<FamilyRequest>,
}

/// `prompt_suggestion`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggested {
    pub suggestion: Option<PromptSuggestion>,
}

/// `prompt_links_take`'s answer: the `ochre://` prompt links waiting for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptLinks {
    pub urls: Vec<String>,
}

/// What a resumed thread is told to do.
pub const RESUME_PROMPT: &str = ochre_core::handoff::AUTO_RESUME_PROMPT;
