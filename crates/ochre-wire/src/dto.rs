//! Read models the UI and outside clients share with the engine.

use ochre_core::{Item, Millis, Request, Thread, ThreadActivity, Turn};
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
