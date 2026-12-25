use crate::model::*;
use serde::{Deserialize, Serialize};

/// A request to change state. Accepting one means its intent is committed, not that its side
/// effects have run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Command {
    /// Forgets the provider session, so the next message starts a fresh one. With `clear`
    /// (T3's `/clear`) the earlier turns also stay out of what any provider is shown; without
    /// it (the provider lost its session) the next prompt carries the thread as "Recovered
    /// context".
    ResetProviderSession {
        thread_id: ThreadId,
        #[serde(default = "clear_default")]
        clear: bool,
    },
    /// T3's native fork failed to start (the source's session is gone): the turn starts a
    /// fresh session handed the source's history ("Fork context"), with a notice.
    NativeForkFailed {
        thread_id: ThreadId,
        turn_id: TurnId,
        failure: String,
    },
    /// T3's `provider.switch`: the thread runs on another provider from its next message on,
    /// which carries the conversation so far. Refused while a turn runs. The same provider with
    /// another model is a settings change.
    SwitchProvider {
        thread_id: ThreadId,
        selection: ProviderSelection,
    },
    /// A turn's prompt did not fit the provider's context window: its session is dropped and
    /// the turn starts a fresh one with the thread as a bounded "Recovered context" handoff.
    RecoverContext {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    /// The provider started a turn whose prompt carried these handoffs: each is delivered to
    /// the session, and not sent again.
    RecordHandoffDelivery {
        turn_id: TurnId,
        delivered: Vec<HandoffDeliveryRecord>,
    },
    RecordContextUsage {
        thread_id: ThreadId,
        used: u64,
        window: Option<u64>,
    },
    /// How long the provider keeps the thread's prompt cached.
    RecordCacheTtl {
        thread_id: ThreadId,
        ttl_ms: u64,
    },
    /// The background tasks the agent's process has now.
    RecordBackgroundWork {
        thread_id: ThreadId,
        work: BackgroundWork,
    },
    /// The provider went on with another model than the one picked. Applies only while the
    /// thread still has `from`, so a newer pick wins.
    RecordModelChange {
        thread_id: ThreadId,
        from: Option<String>,
        to: String,
    },
    RecordUsageLimit {
        thread_id: ThreadId,
        reset_at: Option<Millis>,
        label: String,
    },
    SetAutoResume {
        thread_id: ThreadId,
        on: bool,
    },
    /// The provider's goal changed (`None`: it has none now).
    RecordProviderGoal {
        thread_id: ThreadId,
        goal: Option<crate::goal::ProviderGoal>,
    },
    /// A message that joins the thread's running turn (T3's steer).
    SteerMessage {
        thread_id: ThreadId,
        item_id: ItemId,
        text: String,
        /// A person steers: it closes the secret card the agent waits on. An agent or a
        /// schedule leaves the card open, and is refused while the turn waits on a question.
        by_user: bool,
        /// Ochre's own news, shown as such.
        #[serde(default)]
        notification: Option<Notification>,
    },
    /// Sends a steer the agent never read as a message of its own, ahead of the queue. `held`
    /// leaves it for the user to resume.
    RequeueSteer {
        item_id: ItemId,
        turn_id: TurnId,
        notification: Option<Notification>,
        held: bool,
    },
    /// Records that a steer may never have reached the agent.
    CancelSteer {
        item_id: ItemId,
    },
    /// Sends a scheduled task's run that starts a session of its own, behind the running turn if
    /// there is one. The thread's conversation is set aside for the next message.
    QueueFreshRun {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        marker_id: ItemId,
        text: String,
        scheduled_task_id: String,
    },
    /// Sends `/compact` as an idle compaction. With `measured_at` only while the thread is still
    /// as idle as when its context was measured then (T3's "Before the cache expires").
    CompactIdle {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        kind: IdleCompaction,
        measured_at: Option<Millis>,
    },
    /// Moves a queued message into the running turn.
    SteerQueuedTurn {
        turn_id: TurnId,
    },
    /// Starts a queued message now, ahead of the queue, when the thread is free.
    StartQueuedTurn {
        turn_id: TurnId,
    },
    /// Drops a queued message that has not started.
    CancelQueuedTurn {
        turn_id: TurnId,
    },
    /// Replaces the text of a queued message that has not started (T3's queue edit).
    EditQueuedTurn {
        turn_id: TurnId,
        text: String,
    },
    /// Moves a queued message before another one, or to the end (T3's queue reorder).
    ReorderQueuedTurn {
        turn_id: TurnId,
        #[serde(default)]
        before: Option<TurnId>,
    },
    /// The Stop button with a reason an agent gave: as [`Command::Interrupt`].
    Stop {
        thread_id: ThreadId,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Interrupts the thread's running turn (or `turn_id`, when that is the one running) and
    /// lets the queue go on, unlike [`Command::Interrupt`], which is the Stop button.
    InterruptRun {
        thread_id: ThreadId,
        #[serde(default)]
        turn_id: Option<TurnId>,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Lets a held queue run again (T3's "Resume thread"). A message whose turn found the
    /// thread's folder gone never reached the provider, so it goes out first.
    ResumeQueue {
        thread_id: ThreadId,
    },
    CreateProject {
        project_id: ProjectId,
        name: String,
        root: String,
    },
    DeleteProject {
        project_id: ProjectId,
    },
    /// Renames, pins, archives or changes the icon of a project.
    UpdateProject {
        project_id: ProjectId,
        patch: ProjectPatch,
    },
    /// Replaces a project's actions (T3's project scripts).
    SetProjectScripts {
        project_id: ProjectId,
        scripts: Vec<ProjectScript>,
    },
    CreateThread {
        thread_id: ThreadId,
        project_id: ProjectId,
        title: String,
        provider: ProviderKind,
        #[serde(default)]
        provider_instance: Option<String>,
        model: Option<String>,
        permission_mode: PermissionMode,
        /// Created by the caller before this command; the thread works there.
        #[serde(default)]
        worktree: Option<WorktreeRef>,
        #[serde(default)]
        model_options: std::collections::BTreeMap<String, String>,
        #[serde(default)]
        delegated_from: Option<Delegation>,
        /// The group the new thread starts in.
        #[serde(default)]
        group: Option<crate::ThreadGroup>,
    },
    /// An agent's secret card opens in its running turn (T3's `secret_request.record`).
    OpenSecretRequest {
        item: Item,
    },
    /// The card was answered or closed. Only a pending card changes.
    CloseSecretRequest {
        item_id: ItemId,
        status: SecretStatus,
    },
    /// A provider's subagent started work: its thread (made on first sight) gets a running turn
    /// with the subagent's prompt, and no session of its own.
    StartProviderSubagent {
        parent_thread_id: ThreadId,
        child_thread_id: ThreadId,
        tool_use_id: String,
        native_id: Option<String>,
        title: String,
        turn_id: TurnId,
        item_id: ItemId,
        prompt: String,
    },
    /// A delegated task's wake policy or delivery changed.
    SetDelegation {
        thread_id: ThreadId,
        delegation: Delegation,
    },
    /// A delegated task owes its parent a result again: an agent sent it `turn_id`, or a
    /// message that had waited in a held queue has run.
    OweTaskResult {
        thread_id: ThreadId,
        turn_id: Option<TurnId>,
    },
    /// Hands a delegated task's result to its parent as a message, in one commit with the note
    /// that it was handed over.
    WakeParent {
        thread_id: ThreadId,
        /// Into the parent's running turn, rather than as a turn of its own.
        #[serde(default)]
        steer: bool,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
        notification: Notification,
    },
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    SetThreadSettings {
        thread_id: ThreadId,
        model: Option<String>,
        permission_mode: PermissionMode,
        #[serde(default)]
        model_options: std::collections::BTreeMap<String, String>,
    },
    /// The branch checked out in the thread's worktree changed (a generated name, or a switch).
    SetWorktreeBranch {
        thread_id: ThreadId,
        branch: String,
    },
    /// The thread now works in another worktree, or the project folder (`None`): T3's pick of
    /// a ref checked out elsewhere. Refused while a turn runs; the provider session restarts.
    SetThreadWorktree {
        thread_id: ThreadId,
        worktree: Option<WorktreeRef>,
    },
    /// A repository was added to the thread's task folder, or its checkouts changed (T3's
    /// `addTaskFolderRepository`). Allowed while a turn runs: the next session start reaches it.
    SetTaskFolder {
        thread_id: ThreadId,
        task_folder: TaskFolder,
    },
    /// T3's `thread.workspace.move`: the thread works in another project, or another folder of
    /// its project, from its next message on. Its files stay where they are. Refused while it has
    /// work in progress or when it no longer works where the caller saw it.
    MoveThreadWorkspace {
        thread_id: ThreadId,
        project_id: ProjectId,
        worktree: Option<WorktreeRef>,
        expected_project_id: ProjectId,
        /// The worktree path the caller saw.
        expected_worktree: Option<String>,
    },
    /// Gives a project whose folder is gone another one, for `thread_id` and every other thread
    /// that works in the project folder. The caller has checked both folders.
    RepairProjectRoot {
        project_id: ProjectId,
        thread_id: ThreadId,
        root: String,
        expected_root: String,
    },
    /// T3's `thread.group.set`: the thread joins a group, or leaves its own (`None`).
    SetThreadGroup {
        thread_id: ThreadId,
        group: Option<crate::ThreadGroup>,
        /// Refused when the thread is in another group than this (`Some(None)`: in any).
        #[serde(
            default,
            deserialize_with = "crate::thread_group::present",
            skip_serializing_if = "Option::is_none"
        )]
        expected: Option<Option<crate::ThreadGroup>>,
    },
    /// Changes the name or icon of a group on all its members, or ungroups them (`None`).
    EditThreadGroup {
        group_id: String,
        group: Option<crate::ThreadGroup>,
    },
    /// A thread an agent started joins the group of the thread that started it.
    JoinSpawnedThread {
        parent: ThreadId,
        child: ThreadId,
    },
    /// Moves a thread to the project rooted at the folder it already works in, so its folder
    /// never changes (T3's `thread.project.adopt-folder`): the thread then works in the project
    /// root, with no worktree of its own. Refused while the thread has work in progress.
    AdoptThreadFolder {
        thread_id: ThreadId,
        project_id: ProjectId,
    },
    /// Pin, settle or snooze a thread (T3's sidebar shelves).
    SetThreadShelf {
        thread_id: ThreadId,
        shelf: crate::model::Shelf,
    },
    /// Marks a thread as a workflow agent step's (hidden from lists).
    LinkThreadWorkflow {
        thread_id: ThreadId,
        link: crate::model::WorkflowLink,
    },
    SetThreadArchived {
        thread_id: ThreadId,
        archived: bool,
    },
    /// Replaces the thread's linked pull requests and their watches.
    SetThreadPullRequests {
        thread_id: ThreadId,
        pull_requests: Vec<crate::model::PullRequestLink>,
    },
    /// Replaces the thread's linked issues.
    SetThreadIssues {
        thread_id: ThreadId,
        issues: Vec<crate::model::IssueLink>,
    },
    /// Replaces the thread's MCP server and skill switches; the next turn starts a fresh session.
    SetThreadToolOverrides {
        thread_id: ThreadId,
        overrides: crate::model::ToolOverrides,
    },
    DeleteThread {
        thread_id: ThreadId,
    },
    SendMessage {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
        /// A scheduled task's run sends it.
        #[serde(default)]
        scheduled_task_id: Option<String>,
        /// A pull request watch's wake.
        #[serde(default)]
        notification: Option<crate::model::Notification>,
        /// The provider and model to send it to; another provider than the thread's switches
        /// it first (T3 switches when a message's model selection names another instance).
        #[serde(default)]
        selection: Option<ProviderSelection>,
        /// A JSON Schema the turn must return its result against (T3's `outputSchema`).
        #[serde(default)]
        output_schema: Option<serde_json::Value>,
    },
    /// An agent's `submit_output` for a turn, already checked against the turn's schema.
    RecordTurnOutput {
        turn_id: TurnId,
        value: serde_json::Value,
    },
    Interrupt {
        thread_id: ThreadId,
    },
    /// After a restart: start a turn that asks the agent to continue the cut-short one.
    ContinueAfterRestart {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        /// T3's note on background work the restart cancelled; empty when there was none.
        #[serde(default)]
        note: String,
    },
    /// After a restart: hand a queued turn that never started to the provider again.
    RequeueTurn {
        turn_id: TurnId,
    },
    /// The provider no longer waits for an answer to a request.
    WithdrawRequest {
        request_id: RequestId,
    },
    RespondRequest {
        request_id: RequestId,
        decision: RequestDecision,
    },

    // Fed back by the effect worker from provider output.
    RecordProviderSession {
        thread_id: ThreadId,
        session_id: String,
    },
    MarkTurnStarted {
        turn_id: TurnId,
    },
    /// The provider started a turn on its own (a wake after a subagent or background command
    /// finished): a running turn without a message.
    BeginProviderTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    RecordItem {
        item: Item,
    },
    OpenRequest {
        request: Request,
    },
    FinishTurn {
        turn_id: TurnId,
        status: TurnStatus,
    },
    RecordCheckpoint {
        turn_id: TurnId,
        phase: CheckpointPhase,
        checkpoint: CheckpointRef,
    },
    /// A snapshot of one of the thread's other repositories.
    RecordFolderCheckpoint {
        turn_id: TurnId,
        phase: CheckpointPhase,
        folder: String,
        checkpoint: CheckpointRef,
    },
    RecordTurnCursor {
        turn_id: TurnId,
        cursor: String,
    },
    /// Removes `turn_id` and every later turn of the thread, and rewinds the provider
    /// conversation to the end of the turn before it. Files are restored by the caller first.
    RollbackThread {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    /// Starts `new_thread_id` with a copy of `source`'s history up to and including `up_to`;
    /// its provider conversation branches from that point. Files are shared, not copied.
    /// Adds history from another app (T3 Code), keeping its timestamps. A project whose root
    /// is already known merges into it; a thread already present (same project, title and
    /// creation time) is skipped with its turns, so importing twice adds nothing.
    ImportHistory {
        projects: Vec<Project>,
        threads: Vec<Thread>,
        turns: Vec<Turn>,
        items: Vec<Item>,
    },
    /// Replaces the history of an imported thread nobody has continued with the transcript's
    /// current messages (T3 takes a changed transcript into a thread that holds only imported
    /// history). Refused once the thread has a turn of its own.
    ReplaceImportedHistory {
        thread_id: ThreadId,
        turns: Vec<Turn>,
        items: Vec<Item>,
        updated_at: Millis,
    },
    /// T3's `thread.merge_back`: what the fork or side chat `source` did since it branched from
    /// `target` goes with `target`'s next prompt. `point` is the source's turn to merge up to
    /// (default: its latest completed one).
    MergeBack {
        source: ThreadId,
        target: ThreadId,
        point: Option<crate::merge::SourcePoint>,
    },
    /// The user looked at the thread (T3's `lastVisitedAt`).
    VisitThread {
        thread_id: ThreadId,
    },
    /// T3's `thread.mark-unread`.
    MarkThreadUnread {
        thread_id: ThreadId,
    },
    ForkThread {
        source: ThreadId,
        up_to: TurnId,
        new_thread_id: ThreadId,
        title: String,
        /// Thread groups is on: the fork joins its source's group, or a new one with it.
        #[serde(default)]
        grouped: bool,
    },
    /// T3's `thread.fork` with `sideChat`: starts `new_thread_id` beside `source` with none of
    /// its history. It branches the agent's conversation at the source's latest stable turn
    /// when `can_fork` (the provider can rewind) and that turn has a cursor; otherwise the
    /// parent's activity is its whole context.
    StartSideChat {
        source: ThreadId,
        new_thread_id: ThreadId,
        title: String,
        model: Option<String>,
        can_fork: bool,
    },
    /// T3's `thread.delete` with `onlyIfUnused`: a thread that has no turns and no messages is
    /// deleted, any other is left as it is.
    DeleteThreadIfUnused {
        thread_id: ThreadId,
    },
}

fn clear_default() -> bool {
    true
}

/// What a handoff handed a provider session, as `RecordHandoffDelivery` records it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffDeliveryRecord {
    pub item_id: ItemId,
    pub item_ids: Vec<String>,
    pub omitted_item_ids: Vec<String>,
}

/// A persisted fact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
#[expect(
    clippy::large_enum_variant,
    reason = "events are short-lived and serialized as they are written"
)]
pub enum Event {
    ProjectCreated {
        project: Project,
    },
    ProjectDeleted {
        project_id: ProjectId,
    },
    ProjectUpdated {
        project: Project,
    },
    ProjectScriptsSet {
        project_id: ProjectId,
        scripts: Vec<ProjectScript>,
    },
    ThreadUpserted {
        thread: Thread,
    },
    ThreadDeleted {
        thread_id: ThreadId,
    },
    TurnUpserted {
        turn: Turn,
    },
    ItemUpserted {
        item: Item,
    },
    RequestUpserted {
        request: Request,
    },
    TurnsRemoved {
        thread_id: ThreadId,
        turn_ids: Vec<TurnId>,
    },
}

/// Side-effect intent committed with the events; run by the effect worker after commit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Effect {
    /// Writes a message into the provider's running turn.
    SteerTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
        #[serde(default)]
        item_id: ItemId,
        text: String,
    },
    StartTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
        text: String,
    },
    InterruptTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    AnswerRequest {
        thread_id: ThreadId,
        request_id: RequestId,
        native_id: String,
        decision: RequestDecision,
    },
    StopSession {
        thread_id: ThreadId,
    },
    /// The thread's model, options or permission mode changed: its session takes them over, or
    /// ends once no turn runs in it.
    ApplySettings {
        thread_id: ThreadId,
    },
    /// Removes a thread's worktree if it has no uncommitted changes (work is never discarded),
    /// and its branch if Ochre named it.
    RemoveWorktree {
        repo: String,
        path: String,
        /// The thread's folder when its project spans several repositories: every worktree in it
        /// is removed the same way.
        task_folder: Option<TaskFolder>,
    },
    /// Removes the thread's hidden checkpoint refs from the project's repository.
    DeleteCheckpoints {
        thread_id: ThreadId,
        root: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "code", content = "message", rename_all = "kebab-case")]
pub enum CommandError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid: {0}")]
    Invalid(String),
    #[error("conflict: {0}")]
    Conflict(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decision {
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
}
