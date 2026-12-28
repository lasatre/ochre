//! The envelopes a host and a client exchange, one JSON text frame each.

use crate::dto::{ThreadSummary, ThreadView};
use crate::terminal::TerminalFrame;
use ochre_core::{Command, Event, ItemId, Project, RequestDecision, RequestId, ThreadId, TurnId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a client sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ClientMessage {
    /// Starts the shell stream: projects and thread summaries, no items. `since` is the last seq
    /// the client applied; the host resumes from it when it still has the events, else sends a
    /// [`ServerMessage::Snapshot`].
    Subscribe {
        #[serde(default)]
        since: Option<u64>,
    },
    /// Starts one thread's stream: its turns, items and requests, and its text deltas. `since` is
    /// the last seq the client applied for it.
    SubscribeThread {
        thread_id: ThreadId,
        #[serde(default)]
        since: Option<u64>,
    },
    UnsubscribeThread {
        thread_id: ThreadId,
    },
    Request {
        id: u64,
        method: String,
        #[serde(default)]
        params: Value,
        /// The same for every time this one request is asked ([`crate::request_key`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
}

/// The [`ServerMessage::Hello`] feature `version:<x.y.z>`: the host's Ochre version. A browser
/// page of another version reloads, since its files came from an older host.
pub const VERSION_FEATURE: &str = "version:";

/// What a host sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ServerMessage {
    /// First message on every socket.
    Hello {
        protocol: u32,
        /// The owner process, another after every restart: what it keeps in memory (the answers
        /// to keyed requests) is there only while this stays the same.
        host_id: String,
        /// This data folder; seqs are only comparable within one.
        home_id: String,
        /// Optional abilities, so a newer host and an older client can agree.
        features: Vec<String>,
        /// The host's computer; older hosts do not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<crate::machine::About>,
    },
    /// The shell as of `seq`, replacing whatever the client held.
    Snapshot {
        seq: u64,
        shell: ShellState,
    },
    /// Committed events in order, filtered to what the client subscribed to. `seq` is the last
    /// seq the batch covers; a batch every event of which was filtered out is not sent.
    Events {
        seq: u64,
        events: Vec<Event>,
    },
    /// A subscribed thread's events a resume missed, up to `seq`. The shell stream's own cursor is
    /// not touched.
    ThreadEvents {
        thread_id: ThreadId,
        seq: u64,
        events: Vec<Event>,
    },
    /// One thread's history as of `seq`.
    ThreadSnapshot {
        seq: u64,
        thread: Box<ThreadView>,
    },
    /// Everything asked for so far has been sent; the client is live.
    Synchronized {
        seq: u64,
    },
    /// Threads whose summary changed, for those the client has no items of.
    ThreadSummaries {
        summaries: Vec<ThreadSummary>,
    },
    Response {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
        /// For a method that changes state: the log's head right after it. A client holds the
        /// answer back until its replica has reached it, so a read that follows sees the change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    Push {
        push: Push,
    },
}

impl ServerMessage {
    pub fn ok(id: u64, result: Value) -> Self {
        Self::Response {
            id,
            result: Some(result),
            error: None,
            seq: None,
        }
    }

    pub fn err(id: u64, error: WireError) -> Self {
        Self::Response {
            id,
            result: None,
            error: Some(error),
            seq: None,
        }
    }

    /// A response that names the log head the call left behind.
    pub fn at(mut self, head: u64) -> Self {
        if let Self::Response { seq, .. } = &mut self {
            *seq = Some(head);
        }
        self
    }
}

/// Projects and thread summaries, the part of the state every client keeps. Items, turns and
/// requests come per thread with [`ClientMessage::SubscribeThread`], so a phone does not pull a
/// whole history to show a list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShellState {
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadSummary>,
}

/// Something that happened and is not in the event log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Push {
    /// Streaming assistant text; the item is recorded in full later under the same `item_id`.
    TextDelta {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// Live output of a running command; the item is recorded in full under the same `item_id`.
    OutputDelta {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// A terminal the client opened or read changed.
    Terminal { frame: Box<TerminalFrame> },
    /// A thread got a predicted next message; read it with its own request.
    PromptSuggestion { thread_id: ThreadId },
    /// A prompt link arrived for the window to take (the owner's window only).
    PromptLink,
    /// Network access, Tailscale or the tunnel changed (the owner's window only).
    Reach,
    /// Data of a topic the client subscribed to with `topic_subscribe`.
    Topic { topic: String, data: Value },
    /// Something outside the event log changed; read it again with its own request.
    Reread { topic: Reread },
    /// The host asks the window that claimed the role of `call` for something; it answers with
    /// `host_result` under the same `id`.
    HostJob {
        id: u64,
        call: crate::host_jobs::Call,
    },
    /// A step of the request `request` that is still running (the answer comes after the last).
    Progress { request: u64, data: Value },
}

/// The engine's "read it again" pings (`Update` variants that carry no data).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "topic", content = "key", rename_all = "kebab-case")]
pub enum Reread {
    Catalog,
    Cleanup,
    ScheduledTasks,
    Workflows,
    AcpAuth(String),
    Antigravity,
    UsageLimits,
    Themes,
    Keybindings,
    Settings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    /// `forbidden`, `unknown-method`, `invalid`, `not-found`, `conflict` or `internal`.
    pub code: String,
    pub message: String,
    /// What a method adds to its failure (a failed git action names the step it failed in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// The code a transport gives the calls made while there is no connection.
pub const DISCONNECTED: &str = "disconnected";

/// The code a transport gives a call that had left when the connection dropped: the host may or
/// may not have carried it out ([`DISCONNECTED`] calls never left).
pub const INTERRUPTED: &str = "interrupted";

impl WireError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            data: None,
        }
    }
}

/// The thread a stored event belongs to; `None` for project events, which every client gets.
pub fn event_thread(event: &Event) -> Option<&ThreadId> {
    match event {
        Event::ProjectCreated { .. }
        | Event::ProjectDeleted { .. }
        | Event::ProjectUpdated { .. }
        | Event::ProjectScriptsSet { .. } => None,
        Event::ThreadUpserted { thread } => Some(&thread.id),
        Event::ThreadDeleted { thread_id } | Event::TurnsRemoved { thread_id, .. } => {
            Some(thread_id)
        }
        Event::TurnUpserted { turn } => Some(&turn.thread_id),
        Event::ItemUpserted { item } => Some(&item.thread_id),
        Event::RequestUpserted { request } => Some(&request.thread_id),
    }
}

/// Whether the shell stream carries the event itself (the rest only reach a client that
/// subscribed to the thread, and change its summary otherwise).
pub fn is_shell_event(event: &Event) -> bool {
    matches!(
        event,
        Event::ProjectCreated { .. }
            | Event::ProjectDeleted { .. }
            | Event::ProjectUpdated { .. }
            | Event::ProjectScriptsSet { .. }
            | Event::ThreadUpserted { .. }
            | Event::ThreadDeleted { .. }
    )
}

// Request parameters, one struct per method that takes any.

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadParams {
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListThreadsParams {
    #[serde(default)]
    pub include_archived: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DispatchParams {
    pub command: Command,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendParams {
    pub thread_id: ThreadId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RespondParams {
    pub request_id: RequestId,
    pub decision: RequestDecision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDiffParams {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    #[serde(default)]
    pub ignore_whitespace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalParams {
    pub thread_id: ThreadId,
    pub terminal_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpenParams {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalWriteParams {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    /// Typed text and escape sequences, UTF-8.
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePathParams {
    /// `thread_id` still names a thread's workspace.
    #[serde(flatten)]
    pub root: crate::workspace::Root,
    /// `/`-separated, relative to the workspace; empty is its root. [`crate::method::FileList`]
    /// also lists a folder outside it, named by its whole path.
    #[serde(default)]
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateGrantParams {
    #[serde(default)]
    pub label: Option<String>,
    pub scopes: Vec<crate::scope::Scope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdParams {
    pub id: String,
}

/// `POST /api/auth/pair`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairParams {
    pub secret: String,
    #[serde(default)]
    pub label: Option<String>,
    /// Narrows the grant's scopes; absent keeps them all.
    #[serde(default)]
    pub scopes: Option<Vec<crate::scope::Scope>>,
}

/// What `send` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendResult {
    pub turn_id: TurnId,
}

/// What `access_revoke_others` returns: how many sessions ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revoked {
    pub revoked: usize,
}

/// `topic_subscribe` and `topic_unsubscribe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicParams {
    pub topic: String,
}

/// The managed policy as the host loaded it; a client rebuilds the same [`ManagedPolicy`] from it
/// (`ManagedPolicy::from_document`), so its answers cannot differ from the host's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PolicyState {
    pub path: String,
    #[serde(default)]
    pub document: Option<crate::policy::PolicyDocument>,
}

/// What a client shows of the host it talks to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// The host's data folder, for display and for folders the host makes (`<home>/projects`).
    pub home: String,
    /// The port of the host's MCP server; 0 when it listens on none.
    pub mcp_port: u16,
    /// Where the unreadable `settings.json` of this run was moved (the host started on defaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_recovered: Option<String>,
}

/// Where another app reaches the host's MCP server, with the token that opens it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointInfo {
    pub url: String,
    pub token: String,
}

/// `settings_update`: the settings a client edited, and the revision it read them at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsUpdate {
    pub settings: crate::settings::Settings,
    /// A write against a revision that has moved on is refused with `conflict`.
    #[serde(default)]
    pub revision: Option<u64>,
}

/// What `settings_update` stored: the effective settings and their new revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsSaved {
    pub settings: crate::settings::Settings,
    pub revision: u64,
}

/// A secret by name (`secret_has`, `secret_remove`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretName {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretSet {
    pub name: String,
    pub value: String,
}

/// `secret_copy`: gives `to` the value `from` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretCopy {
    pub from: String,
    pub to: String,
}

/// `usage_limits_refresh`: read the limits now (`manual`) or when five minutes have passed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshLimits {
    #[serde(default)]
    pub manual: bool,
}

/// `usage_access_answer`: which agents' files may be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageAnswers {
    pub answers: Vec<(crate::usage::Provider, bool)>,
}

/// Agents with files on the host whose reading the person has not answered, with the folders.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRequests {
    pub requests: Vec<(crate::usage::Provider, Vec<String>)>,
}

/// An answer that is a yes or a no.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Present {
    pub present: bool,
}

/// What `bootstrap` returns: the slices a client keeps beside the replica, read once at connect
/// and refreshed on a [`Reread`]. Empty until a step moves a slice onto the wire.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Slices {
    /// The last worktree cleanup sweep (Settings, Cleanup).
    #[serde(default)]
    pub cleanup_report: Option<crate::cleanup::CleanupReport>,
    /// The key rules in force (the client merges the defaults in itself).
    #[serde(default)]
    pub keybindings: crate::keybindings::Keybindings,
    /// The user's own themes, in the order they were added.
    #[serde(default)]
    pub custom_themes: Vec<crate::themes::Theme>,
    /// The effective settings; `None` for a session that may not read them (they hold tokens).
    #[serde(default)]
    pub settings: Option<crate::settings::Settings>,
    /// How the host's own window looks and behaves, for a session that gets no `settings`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looks: Option<crate::looks::Looks>,
    /// Thread groups is on here. Beside `settings`, which a session without `admin` does not get.
    #[serde(default)]
    pub thread_groups: bool,
    #[serde(default)]
    pub settings_revision: u64,
    #[serde(default)]
    pub policy: PolicyState,
    #[serde(default)]
    pub host: HostInfo,
    /// Each allowed agent's limit windows, as last read.
    #[serde(default)]
    pub usage_limits:
        std::collections::BTreeMap<crate::usage::Provider, crate::usage::limits::Limits>,
    /// The scheduled tasks; a session without the `admin` scope gets them without their webhook
    /// tokens.
    #[serde(default)]
    pub scheduled_tasks: Vec<crate::scheduled::ScheduledTask>,
    /// The model lists, read without starting any agent's probe.
    #[serde(default)]
    pub models: Vec<crate::models::ModelList>,
    /// Claude Code's slash commands and skills, once known (`catalog_load` starts the probe).
    #[serde(default)]
    pub catalog: Option<crate::threads::Catalog>,
    /// Whether threads without a project are allowed on this home (it runs git, so it is asked
    /// once, here), and the project that holds them once it exists.
    #[serde(default)]
    pub scratch: crate::scratch::ScratchState,
    /// The projects whose repository has a remote; an older host tells nothing of them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub repositories: std::collections::BTreeMap<
        ochre_core::ProjectId,
        crate::repository_identity::RepositoryIdentity,
    >,
}

impl Slices {
    /// What a page paints its first frame with, before its link is up: the look, and the themes
    /// it names. The settings of a session with `admin` are cut to their look here too, and carry
    /// no revision, so a write based on them is refused.
    pub fn opening(
        settings: &crate::settings::Settings,
        admin: bool,
        themes: &[crate::themes::Theme],
    ) -> Self {
        let looks = crate::looks::Looks::shared(settings);
        let picked = [
            &settings.appearance.light_theme,
            &settings.appearance.dark_theme,
        ]
        .map(|id| crate::themes::canonical_id(id));
        Self {
            settings: admin.then(|| crate::settings::Settings {
                thread_groups_enabled: settings.thread_groups_enabled,
                ..looks.settings()
            }),
            looks: (!admin).then_some(looks),
            thread_groups: settings.thread_groups_enabled,
            custom_themes: themes
                .iter()
                .filter(|theme| picked.iter().any(|id| *id == theme.id))
                .cloned()
                .collect(),
            ..Self::default()
        }
    }
}
