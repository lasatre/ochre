//! Read models the UI and outside clients share with the engine.

use crate::thread_notify::Notice;
use ochre_core::{Item, Millis, Request, Thread, ThreadActivity, Turn, TurnId};
use serde::{Deserialize, Serialize};

/// A thread with what it is doing, for lists.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadSummary {
    #[serde(flatten)]
    pub thread: Thread,
    pub activity: ThreadActivity,
    pub pending_requests: usize,
    /// Pending requests that ask the user questions (T3's "Input" status, not "Approval").
    pub pending_questions: usize,
    /// The thread is in plan mode, idle, and its latest turn proposed a plan (T3's "Plan Ready").
    #[serde(default)]
    pub plan_ready: bool,
    /// A snoozed thread raised its hand (T3's `threadRaisedHandWhileSnoozed`): when an
    /// approval, a question asked after the snooze, or a failure after it woke the thread.
    #[serde(default)]
    pub woke_at: Option<Millis>,
    /// A turn completed since the user last looked at the thread (T3's unread).
    #[serde(default)]
    pub unread: bool,
    /// The latest turn failed since the user last looked at the thread (T3's unseen run
    /// failure: the row's "Failed" and the folder's red dot).
    #[serde(default)]
    pub failed: bool,
    /// When the user last sent a message (T3's `latestUserAuthoredMessageAt`): the newest turn
    /// they started, not one Ochre resumed by itself.
    #[serde(default)]
    pub latest_user_message_at: Option<Millis>,
    /// What the notifier needs; left out while it holds nothing (a quiet thread).
    #[serde(default, skip_serializing_if = "Notice::is_default")]
    pub notice: Notice,
    /// The span of the thread's turns: from the first start to the last end, or still open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Timing>,
    /// The latest turn (by creation) failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_failed: bool,
    /// Some turn completed (a fork can hand its work back).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_completed_turn: bool,
    /// The user wrote in it; derived for side chats only (the one place it is asked).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_user_message: bool,
    /// How a delegated task or a provider's subagent is doing; `None` for other threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_status: Option<ChildStatus>,
    /// The last turn that ended, which a fork can start from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_turn: Option<TurnId>,
    /// The newest ended turn that has checkpoints to diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_turn: Option<DiffTurn>,
    /// The words a delegated task or a provider's subagent last said (the start of them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    /// The latest turn could not start because the thread's folder is gone: sending pauses
    /// (see [`WorkspaceMissing`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_missing: Option<WorkspaceMissing>,
}

/// The folder a thread's latest turn found gone (T3's `t3_workspace_missing`). It is a fact of
/// that turn: a client compares `path` with the folder the thread works in now, and asks
/// `thread_workspace_check` whether the folder is back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMissing {
    pub turn_id: TurnId,
    pub path: String,
}

/// A turn whose changes can be diffed, and the signature of its checkpoints (it changes when
/// the checkpoints do, so a loaded diff is known to be stale).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffTurn {
    pub id: TurnId,
    pub signature: String,
}

/// What names a turn's checkpoints: each repository's before and after commits, or `None` when
/// the turn has none.
pub fn turn_signature(turn: &Turn) -> Option<String> {
    let after = |c: &Option<ochre_core::CheckpointRef>| {
        c.as_ref()
            .map(|checkpoint| checkpoint.commit.clone())
            .unwrap_or_else(|| "working-tree".to_owned())
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(before) = &turn.checkpoint_before {
        parts.push(format!(
            "{}:{}",
            before.commit,
            after(&turn.checkpoint_after)
        ));
    }
    for folder in &turn.folder_checkpoints {
        if let Some(before) = &folder.before {
            parts.push(format!("{}:{}", before.commit, after(&folder.after)));
        }
    }
    (!parts.is_empty()).then(|| parts.join("+"))
}

/// How much of a child's last words a summary carries.
pub const LAST_REPLY_CHARS: usize = 600;

/// The time a thread's turns span (`end` is `None` while one is open).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timing {
    pub start: Millis,
    pub end: Option<Millis>,
}

impl Timing {
    pub fn elapsed(&self, now: Millis) -> Millis {
        (self.end.unwrap_or(now) - self.start).max(0)
    }
}

/// T3's subagent row labels; `Queued`, `Waiting` and `Running` are the live ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChildStatus {
    Queued,
    Waiting,
    Running,
    Completed,
    Failed,
    Stopped,
}

impl ChildStatus {
    pub fn is_live(self) -> bool {
        matches!(self, Self::Queued | Self::Waiting | Self::Running)
    }
}

/// A thread with its history, for reading.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadView {
    #[serde(flatten)]
    pub summary: ThreadSummary,
    pub turns: Vec<Turn>,
    pub items: Vec<Item>,
    pub requests: Vec<Request>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntryKind {
    File,
    Directory,
}

/// One path of a thread's workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// `/`-separated, relative to the workspace.
    pub path: String,
    pub kind: EntryKind,
    /// Git ignores it (listed by folder only; the index leaves ignored files out).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored: bool,
}

/// A text file read from a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFile {
    pub relative_path: String,
    pub contents: String,
    pub byte_length: u64,
    /// Only the first megabyte was read.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// One changed file of a diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// Repository-relative path (the new path, for renames).
    pub path: String,
    pub status: FileStatus,
    /// The old path, for renames and copies.
    pub previous_path: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    /// The file's unified diff; empty for binary files and pure mode changes.
    pub patch: String,
}

/// A folder on the host, for display and for the host's own "open" (a phone has no such folder).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPath {
    pub path: String,
}
