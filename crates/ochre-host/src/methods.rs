//! The wire methods: each is a facade call with typed parameters. The scope each needs is in
//! [`ochre_wire::METHODS`]; `Session` checks it before this runs.

use crate::terminal;
use ochre_core::Request;
use ochre_core::{CommandError, ThreadId};
use ochre_engine::{Ochre, OchreError};
use ochre_wire::cleanup::CleanupReport;
use ochre_wire::keybindings::{Keybindings, Rule, Upsert};
use ochre_wire::port_scanner::StopParams;
use ochre_wire::process_monitor::{History, HistoryParams, SignalParams, SignalResult};
use ochre_wire::reclaim::DatabaseStorage;
use ochre_wire::themes::openvsx::Extension;
use ochre_wire::themes::{Icon, Installed, Theme, ThemeIds, ThemeSearch};
use ochre_wire::threads;
use ochre_wire::trace_diagnostics::TraceDiagnostics;
use ochre_wire::{
    AUTH_THREAD_ID, ChatCommandParams, SETUP_THREAD_ID, TerminalIdList, TerminalScrollParams,
    TerminalSelectionParams, TerminalText,
};
use ochre_wire::{
    AccessList, CreateGrantParams, CreatedGrant, DispatchParams, Empty, EndpointInfo, Entry,
    FileDiff, FilePathParams, HostInfo, HostPath, IdParams, ListThreadsParams, PolicyState,
    Present, Push, ReadFile, RespondParams, Revoked, Scopes, SecretCopy, SecretName, SecretSet,
    SendParams, SendResult, ServerMessage, SettingsSaved, SettingsUpdate, Slices, TerminalFrame,
    TerminalOpenParams, TerminalParams, TerminalWriteParams, ThreadDiffParams, ThreadParams,
    ThreadSummary, ThreadView, TopicParams, WireError,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Terminals a socket opened or read, whose output it is pushed.
pub type Attached = Arc<Mutex<BTreeSet<(ThreadId, String)>>>;

/// Terminals whose whole screen a request wants sent now, and the wake-up for the pump.
#[derive(Default)]
pub struct Requests {
    pub keys: Mutex<BTreeSet<(ThreadId, String)>>,
    pub wake: tokio::sync::Notify,
}

/// One watched topic: the engine's guard keeps the sampler running and the task sends what it
/// reads; dropping this stops both.
pub struct Watch {
    _guard: ochre_engine::feeds::Guard,
    pump: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(pump) = &self.pump {
            pump.abort();
        }
    }
}

/// The topics a socket watches.
pub type Topics = Arc<Mutex<BTreeMap<String, Watch>>>;

/// How often a watched topic is asked whether it changed; asking is a counter compare.
const TOPIC_TICK: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Clone)]
pub struct Ctx {
    pub ochre: Ochre,
    pub attached: Attached,
    pub requested: Arc<Requests>,
    /// Threads whose terminals this socket follows: each one that starts is pushed.
    pub following: Arc<Mutex<BTreeSet<ThreadId>>>,
    pub topics: Topics,
    /// How far the shell stream has been sent, once the client subscribed to it.
    pub synced: Arc<tokio::sync::watch::Sender<Option<u64>>>,
    /// The socket's outgoing messages, for what the host pushes on its own.
    pub out: mpsc::Sender<ServerMessage>,
    pub scopes: Scopes,
    /// The paired session behind the socket; `None` for the owner.
    pub session_id: Option<String>,
    /// The request being answered, which a method that reports steps names in each.
    pub request: u64,
    /// The roles this socket's window claimed on the reverse channel.
    pub claims: Arc<crate::relay::Claims>,
}

impl Ctx {
    pub fn new(
        ochre: Ochre,
        scopes: Scopes,
        session_id: Option<String>,
        out: mpsc::Sender<ServerMessage>,
    ) -> Self {
        Self {
            claims: Arc::new(crate::relay::Claims::new(ochre.clone(), out.clone())),
            ochre,
            attached: Attached::default(),
            requested: Arc::default(),
            following: Arc::default(),
            topics: Topics::default(),
            synced: Arc::new(tokio::sync::watch::channel(None).0),
            out,
            scopes,
            session_id,
            request: 0,
        }
    }
}

impl Ctx {
    pub fn is_admin(&self) -> bool {
        self.scopes.allows(ochre_wire::Scope::Admin)
    }

    /// Waits until this socket's stream has sent everything up to log seq `head`, so the answer
    /// that follows arrives after the events it caused. A socket that has not subscribed to the
    /// shell, or one that does not get there in time, is not waited for; false then.
    pub async fn stream_reached(&self, head: u64) -> bool {
        let mut cursor = self.synced.subscribe();
        let reached = cursor.wait_for(|at| at.is_none_or(|at| at >= head));
        matches!(
            tokio::time::timeout(std::time::Duration::from_secs(2), reached).await,
            Ok(Ok(at)) if at.is_some()
        )
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn secret_error(e: std::io::Error) -> WireError {
    WireError::new("invalid", e.to_string())
}

pub fn access_error(e: ochre_engine::access::AccessError) -> WireError {
    use ochre_engine::access::AccessError;
    match e {
        AccessError::Forbidden(m) => WireError::new("forbidden", m),
        AccessError::Invalid(m) => WireError::new("invalid", m),
        AccessError::NotFound => WireError::new("not-found", "no such session or link"),
        AccessError::NotSaved(m) => WireError::new("not-saved", m),
    }
}

/// No parameters may be sent as `null` or `{}`.
fn params<T: DeserializeOwned>(value: Value) -> Result<T, WireError> {
    let value = if value.is_null() {
        serde_json::from_value::<T>(Value::Null)
            .map(|_| Value::Null)
            .unwrap_or_else(|_| json!({}))
    } else {
        value
    };
    serde_json::from_value(value).map_err(|e| WireError::new("invalid", e.to_string()))
}

fn ok<T: serde::Serialize>(value: T) -> Result<Value, WireError> {
    serde_json::to_value(value).map_err(|e| WireError::new("internal", e.to_string()))
}

pub fn error(e: OchreError) -> WireError {
    match e {
        OchreError::Command(CommandError::NotFound(m)) => WireError::new("not-found", m),
        OchreError::Command(CommandError::Invalid(m)) => WireError::new("invalid", m),
        OchreError::Command(CommandError::Conflict(m)) => WireError::new("conflict", m),
        OchreError::Policy(m) => WireError::new("forbidden", m),
        other => WireError::new("internal", other.to_string()),
    }
}

fn voice_error(failure: ochre_wire::voice::VoiceFailure) -> WireError {
    WireError {
        code: ochre_wire::voice::VOICE_ERROR.to_owned(),
        message: failure.message.clone(),
        data: serde_json::to_value(&failure).ok(),
    }
}

/// The method handlers, one function per row of [`ochre_wire::method_table!`], named as the
/// method is on the wire.
mod handlers {
    use super::*;

    pub async fn ping(_: &Ctx, _: Empty) -> Result<Empty, WireError> {
        Ok(Empty {})
    }

    pub async fn bootstrap(ctx: &Ctx, _: Empty) -> Result<Slices, WireError> {
        let policy = ctx.ochre.managed_policy();
        // A project on a drive that does not answer must not hold the window up.
        let repositories = on_facade(ctx, |o| o.repository_identities());
        let repositories = tokio::time::timeout(std::time::Duration::from_secs(1), repositories);
        let (scratch, repositories) = tokio::join!(on_facade(ctx, scratch_of), repositories);
        let scratch = scratch?;
        let repositories = repositories.unwrap_or_else(|_| Ok(Default::default()))?;
        Ok(Slices {
            scratch,
            repositories,
            cleanup_report: ctx.ochre.cleanup_report(),
            keybindings: (*ctx.ochre.keybindings()).clone(),
            custom_themes: (*ctx.ochre.custom_themes()).clone(),
            // Settings hold webhook tokens: only a session that may change them reads them.
            settings: ctx.is_admin().then(|| ctx.ochre.settings()),
            looks: (!ctx.is_admin())
                .then(|| ochre_wire::looks::Looks::shared(&ctx.ochre.settings())),
            thread_groups: ctx.ochre.thread_groups_enabled(),
            settings_revision: ctx.ochre.settings_revision(),
            usage_limits: ctx.ochre.usage_limits(),
            models: ctx.ochre.model_lists(),
            catalog: ctx.ochre.catalog_known(),
            // A webhook task's token is its credential: only a session that may change tasks sees it.
            scheduled_tasks: {
                let mut tasks = ctx.ochre.scheduled_tasks();
                if !ctx.is_admin() {
                    for task in &mut tasks {
                        task.webhook_token = None;
                    }
                }
                tasks
            },
            policy: PolicyState {
                path: policy.path().to_owned(),
                document: match ctx.is_admin() {
                    true => policy.document().cloned(),
                    false => policy.document().cloned().map(crate::redact::policy),
                },
            },
            host: HostInfo {
                home: ctx.ochre.config().home.display().to_string(),
                mcp_port: ctx.ochre.config().mcp_port,
                settings_recovered: ctx
                    .ochre
                    .settings_recovered()
                    .map(|path| path.display().to_string()),
            },
        })
    }

    pub async fn topic_subscribe(ctx: &Ctx, p: TopicParams) -> Result<Empty, WireError> {
        let mut topics = ctx.topics.lock().unwrap_or_else(|e| e.into_inner());
        if let std::collections::btree_map::Entry::Vacant(slot) = topics.entry(p.topic) {
            let feeds = ctx.ochre.feeds();
            let guard = feeds
                .acquire(slot.key())
                .map_err(|e| WireError::new("not-found", format!("topic {}", e.0)))?;
            let pump = feeds.source(slot.key()).map(|source| {
                let topic = slot.key().clone();
                tokio::spawn(pump(topic, source, ctx.out.clone(), ctx.is_admin()))
            });
            slot.insert(Watch {
                _guard: guard,
                pump,
            });
        }
        Ok(Empty {})
    }

    pub async fn topic_unsubscribe(ctx: &Ctx, p: TopicParams) -> Result<Empty, WireError> {
        ctx.topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&p.topic);
        Ok(Empty {})
    }

    pub async fn list_threads(
        ctx: &Ctx,
        p: ListThreadsParams,
    ) -> Result<Vec<ThreadSummary>, WireError> {
        Ok(ctx.ochre.list_threads(None, p.include_archived))
    }

    pub async fn read_thread(ctx: &Ctx, p: ThreadParams) -> Result<ThreadView, WireError> {
        ctx.ochre
            .read_thread(&p.thread_id)
            .ok_or_else(|| WireError::new("not-found", format!("thread {}", p.thread_id)))
    }

    pub async fn pending_requests(
        ctx: &Ctx,
        p: Option<ThreadParams>,
    ) -> Result<Vec<Request>, WireError> {
        Ok(ctx.ochre.pending_requests(p.as_ref().map(|p| &p.thread_id)))
    }

    pub async fn thread_diff(ctx: &Ctx, p: ThreadDiffParams) -> Result<Vec<FileDiff>, WireError> {
        ctx.ochre
            .diff_all(&p.thread_id, p.turn_id.as_ref(), p.ignore_whitespace)
            .await
            .map_err(error)
    }

    pub async fn dispatch(ctx: &Ctx, p: DispatchParams) -> Result<Empty, WireError> {
        ctx.ochre.dispatch(p.command).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn send(ctx: &Ctx, p: SendParams) -> Result<SendResult, WireError> {
        let turn_id = ctx.ochre.send(&p.thread_id, &p.text).await.map_err(error)?;
        Ok(SendResult { turn_id })
    }

    pub async fn respond_request(ctx: &Ctx, p: RespondParams) -> Result<Empty, WireError> {
        ctx.ochre
            .respond(&p.request_id, p.decision)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_delete(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre.delete_thread(&p.thread_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_delete_if_unused(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::Deleted, WireError> {
        let deleted = ctx
            .ochre
            .delete_thread_if_unused(&p.thread_id)
            .await
            .map_err(error)?;
        Ok(threads::Deleted { deleted })
    }

    pub async fn thread_rename(ctx: &Ctx, p: threads::RenameParams) -> Result<Empty, WireError> {
        ctx.ochre
            .rename_thread(&p.thread_id, &p.title)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_archive(ctx: &Ctx, p: threads::ArchiveParams) -> Result<Empty, WireError> {
        ctx.ochre
            .set_archived(&p.thread_id, p.archived)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_mark_unread(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre.mark_unread(&p.thread_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_visit(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre.visit_thread(&p.thread_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_shelve(
        ctx: &Ctx,
        p: threads::ShelveParams,
    ) -> Result<ochre_core::Shelf, WireError> {
        ctx.ochre
            .shelve(&p.thread_id, p.action)
            .await
            .map_err(error)
    }

    pub async fn thread_set_shelf(
        ctx: &Ctx,
        p: threads::SetShelfParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_shelf(&p.thread_id, p.shelf)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_group_set(
        ctx: &Ctx,
        p: threads::GroupSetParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_thread_group(&p.thread_id, p.group, p.expected)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_group_edit(
        ctx: &Ctx,
        p: threads::GroupEditParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .edit_thread_group(&p.group_id, p.group)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_move_workspace(
        ctx: &Ctx,
        p: threads::MoveWorkspaceParams,
    ) -> Result<threads::MovedWorkspace, WireError> {
        ctx.ochre
            .move_thread_workspace(&p.thread_id, p.target)
            .await
            .map_err(error)
    }

    pub async fn thread_workspace_check(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::WorkspaceCheck, WireError> {
        ctx.ochre
            .check_thread_workspace(&p.thread_id)
            .await
            .map_err(error)
    }

    pub async fn thread_fork(
        ctx: &Ctx,
        p: threads::ForkParams,
    ) -> Result<threads::ThreadCreated, WireError> {
        let thread_id = ctx
            .ochre
            .fork_thread(&p.thread_id, &p.turn_id, &p.title)
            .await
            .map_err(error)?;
        Ok(threads::ThreadCreated { thread_id })
    }

    pub async fn thread_side_chat(
        ctx: &Ctx,
        p: threads::SideChatParams,
    ) -> Result<threads::ThreadCreated, WireError> {
        let thread_id = ctx
            .ochre
            .start_side_chat(&p.parent, p.message.as_deref(), p.model.as_deref())
            .await
            .map_err(error)?;
        Ok(threads::ThreadCreated { thread_id })
    }

    /// A window starts threads as the user. Who asked for a worktree and which thread delegated
    /// the work are what the host's own agent tools set, so a client cannot name them.
    pub async fn thread_launch(
        ctx: &Ctx,
        mut p: threads::LaunchParams,
    ) -> Result<threads::Launched, WireError> {
        p.launch.delegated_from = None;
        if let Some(worktree) = &mut p.worktree {
            worktree.requested_by = None;
        }
        let id = p.thread_id.unwrap_or_default();
        let (thread_id, turn_id) = ctx
            .ochre
            .launch_thread_grouped(id, p.launch, p.worktree, p.group)
            .await
            .map_err(error)?;
        Ok(threads::Launched { thread_id, turn_id })
    }

    pub async fn thread_set_settings(
        ctx: &Ctx,
        p: threads::SettingsParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_thread_settings(&p.thread_id, p.model, p.model_options, p.permission_mode)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_tool_overrides(
        ctx: &Ctx,
        p: threads::ToolOverridesParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_thread_tool_overrides(&p.thread_id, p.overrides)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_auto_resume(
        ctx: &Ctx,
        p: threads::AutoResumeParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_auto_resume(&p.thread_id, p.on)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_switch_provider(
        ctx: &Ctx,
        p: threads::SwitchParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .switch_provider(&p.thread_id, p.selection)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_disconnect(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre
            .disconnect_session(&p.thread_id)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn agent_mcp_servers(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<Vec<ochre_wire::tools::AgentMcpServer>, WireError> {
        ctx.ochre.agent_mcp_servers().await.map_err(error)
    }

    pub async fn thread_stop_unanswered(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::UnansweredStop, WireError> {
        Ok(threads::UnansweredStop {
            turn_id: ctx.ochre.unanswered_stop(&p.thread_id),
        })
    }

    pub async fn thread_force_stop(
        ctx: &Ctx,
        p: threads::ForceStopParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .force_stop(&p.thread_id, &p.turn_id)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_regenerate_title(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::Titled, WireError> {
        let title = ctx
            .ochre
            .regenerate_title(&p.thread_id)
            .await
            .map_err(error)?;
        Ok(threads::Titled { title })
    }

    pub async fn thread_rollback(
        ctx: &Ctx,
        p: threads::RollbackParams,
    ) -> Result<threads::RewindReport, WireError> {
        ctx.ochre
            .rollback_report(&p.thread_id, &p.turn_id, p.restore_files)
            .await
            .map_err(error)
    }

    pub async fn thread_merge_back(
        ctx: &Ctx,
        p: threads::MergeBackParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .merge_back(&p.source, &p.target, p.point)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn task_cancel(ctx: &Ctx, p: threads::TaskCancelParams) -> Result<Empty, WireError> {
        ctx.ochre
            .task_cancel(&p.parent, &p.task)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_send_to(
        ctx: &Ctx,
        p: threads::SendToParams,
    ) -> Result<SendResult, WireError> {
        let turn_id = ctx
            .ochre
            .send_to(&p.thread_id, &p.text, p.selection)
            .await
            .map_err(error)?;
        Ok(SendResult { turn_id })
    }

    pub async fn thread_send_fresh(ctx: &Ctx, p: SendParams) -> Result<SendResult, WireError> {
        let turn_id = ctx
            .ochre
            .send_fresh(&p.thread_id, &p.text)
            .await
            .map_err(error)?;
        Ok(SendResult { turn_id })
    }

    pub async fn thread_steer(ctx: &Ctx, p: SendParams) -> Result<Empty, WireError> {
        ctx.ochre
            .steer(&p.thread_id, &p.text)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_interrupt(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre.interrupt(&p.thread_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn request_answer(ctx: &Ctx, p: threads::AnswerParams) -> Result<Empty, WireError> {
        ctx.ochre
            .respond_answer(&p.request_id, p.answers, p.files)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn queued_cancel(ctx: &Ctx, p: threads::QueuedParams) -> Result<Empty, WireError> {
        ctx.ochre.cancel_queued(&p.turn_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn queued_send_now(ctx: &Ctx, p: threads::QueuedParams) -> Result<Empty, WireError> {
        ctx.ochre.send_queued_now(&p.turn_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn queue_resume(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre.resume_queue(&p.thread_id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_idle_compaction(
        ctx: &Ctx,
        p: threads::CompactionParams,
    ) -> Result<SendResult, WireError> {
        let turn_id = ctx
            .ochre
            .send_idle_compaction(&p.thread_id, p.kind)
            .await
            .map_err(error)?;
        Ok(SendResult { turn_id })
    }

    pub async fn plan_implement(
        ctx: &Ctx,
        p: threads::ImplementParams,
    ) -> Result<SendResult, WireError> {
        let turn_id = ctx
            .ochre
            .implement_plan(&p.thread_id, p.mode)
            .await
            .map_err(error)?;
        Ok(SendResult { turn_id })
    }

    pub async fn secret_answer(
        ctx: &Ctx,
        p: threads::SecretAnswerParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .answer_secret_request(&p.item_id, p.answer)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn secret_store_pasted(
        ctx: &Ctx,
        p: threads::StorePastedParams,
    ) -> Result<threads::StoredSecret, WireError> {
        let file = ctx
            .ochre
            .store_pasted_secret(p.thread_id.as_ref(), &p.value)
            .map_err(error)?;
        Ok(threads::StoredSecret {
            file: file.display().to_string(),
        })
    }

    pub async fn new_thread_model(
        ctx: &Ctx,
        p: threads::NewThreadModelParams,
    ) -> Result<threads::NewThreadModel, WireError> {
        let (provider, model, effort) = ctx.ochre.new_thread_model(p.project.as_ref());
        Ok(threads::NewThreadModel {
            provider,
            model,
            effort,
        })
    }

    pub async fn thread_mcp_sign_in(
        ctx: &Ctx,
        p: threads::McpSignInParams,
    ) -> Result<threads::McpSignInPage, WireError> {
        let url = ctx
            .ochre
            .mcp_sign_in(&p.thread_id, &p.server)
            .await
            .map_err(error)?;
        Ok(threads::McpSignInPage { url })
    }

    pub async fn thread_has_live_session(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::Flag, WireError> {
        Ok(threads::Flag {
            value: ctx.ochre.has_live_session(&p.thread_id),
        })
    }

    pub async fn thread_family_requests(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::FamilyRequests, WireError> {
        let requests = ctx
            .ochre
            .family_approvals(&p.thread_id)
            .into_iter()
            .map(|(title, request)| threads::FamilyRequest { title, request })
            .collect();
        Ok(threads::FamilyRequests { requests })
    }

    pub async fn thread_search(
        ctx: &Ctx,
        p: ochre_wire::thread_search::SearchParams,
    ) -> Result<ochre_wire::thread_search::Matches, WireError> {
        let ochre = ctx.ochre.clone();
        let matches =
            tokio::task::spawn_blocking(move || ochre.search_threads(&p.query, &p.projects))
                .await
                .map_err(|e| WireError::new("internal", e.to_string()))?;
        Ok(ochre_wire::thread_search::Matches { matches })
    }

    pub async fn thread_restore_isolated(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::Flag, WireError> {
        Ok(threads::Flag {
            value: ctx.ochre.restore_isolated(&p.thread_id),
        })
    }

    pub async fn thread_sole_worktree(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::SoleWorktree, WireError> {
        Ok(threads::SoleWorktree {
            unsaved: ctx.ochre.unsaved_in_worktree(&p.thread_id).await,
            path: ctx.ochre.sole_worktree(&p.thread_id),
        })
    }

    /// Starts the probe for Claude Code's commands and skills when nothing knows them yet; the
    /// answer arrives as a read of the slices (`Reread::Catalog`).
    pub async fn catalog_load(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        let _ = ctx.ochre.catalog();
        Ok(Empty {})
    }

    pub async fn prompt_suggestion(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<threads::Suggested, WireError> {
        Ok(threads::Suggested {
            suggestion: ctx.ochre.prompt_suggestion(&p.thread_id),
        })
    }

    /// The links that arrived while no window was open (the owner's window takes them).
    pub async fn prompt_links_take(ctx: &Ctx, _: Empty) -> Result<threads::PromptLinks, WireError> {
        Ok(threads::PromptLinks {
            urls: ctx.ochre.take_prompt_links(),
        })
    }

    /// Starts the terminal (or finds the live one) and sends this socket its screen as a push.
    /// Welcome's setup shells (`SETUP_THREAD_ID`) are opened the same way; a login terminal
    /// (`AUTH_THREAD_ID`) belongs to its sign-in and is never opened here.
    pub async fn terminal_open(ctx: &Ctx, p: TerminalOpenParams) -> Result<Empty, WireError> {
        let (ochre, thread_id, terminal_id) = (&ctx.ochre, &p.thread_id, &p.terminal_id);
        let opened = match thread_id.as_str() {
            AUTH_THREAD_ID => {
                return Err(WireError::new(
                    "invalid",
                    "a login terminal is not opened here",
                ));
            }
            SETUP_THREAD_ID => ochre.open_setup_terminal(terminal_id, p.cols, p.rows),
            _ => ochre.open_terminal(thread_id, terminal_id, p.cols, p.rows),
        };
        opened.map_err(error)?;
        request_screen(ctx, thread_id, terminal_id);
        Ok(Empty {})
    }

    /// One screen, read now. It changes nothing for the push stream.
    pub async fn terminal_read(ctx: &Ctx, p: TerminalParams) -> Result<TerminalFrame, WireError> {
        let term = open(ctx, &p.thread_id, &p.terminal_id)?;
        Ok(terminal::frame(&p.thread_id, &p.terminal_id, &term))
    }

    /// Pushes this socket the terminal's screen now and again whenever it changes.
    pub async fn terminal_attach(ctx: &Ctx, p: TerminalParams) -> Result<Empty, WireError> {
        open(ctx, &p.thread_id, &p.terminal_id)?;
        request_screen(ctx, &p.thread_id, &p.terminal_id);
        Ok(Empty {})
    }

    /// Ends the shell and forgets its history.
    pub async fn terminal_close(ctx: &Ctx, p: TerminalParams) -> Result<Empty, WireError> {
        match p.thread_id.as_str() {
            AUTH_THREAD_ID => {}
            SETUP_THREAD_ID => ctx.ochre.close_setup_terminal(&p.terminal_id),
            _ => ctx.ochre.close_terminal(&p.thread_id, &p.terminal_id),
        }
        ctx.attached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(p.thread_id, p.terminal_id));
        Ok(Empty {})
    }

    /// The thread's running terminals. Their screens are pushed to this socket, and so is every
    /// terminal of the thread that starts later (an action, an agent's run).
    pub async fn terminal_ids(ctx: &Ctx, p: ThreadParams) -> Result<TerminalIdList, WireError> {
        ctx.following
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(p.thread_id.clone());
        let ids = ctx.ochre.terminal_ids(&p.thread_id);
        for id in &ids {
            request_screen(ctx, &p.thread_id, id);
        }
        Ok(TerminalIdList { ids })
    }

    pub async fn terminal_scroll(ctx: &Ctx, p: TerminalScrollParams) -> Result<Empty, WireError> {
        open(ctx, &p.thread_id, &p.terminal_id)?.scroll(p.lines);
        mark_dirty(ctx, &p.thread_id, &p.terminal_id);
        Ok(Empty {})
    }

    pub async fn terminal_scroll_bottom(ctx: &Ctx, p: TerminalParams) -> Result<Empty, WireError> {
        open(ctx, &p.thread_id, &p.terminal_id)?.scroll_to_bottom();
        mark_dirty(ctx, &p.thread_id, &p.terminal_id);
        Ok(Empty {})
    }

    /// Text between two points of the buffer, scrollback included; only the host holds it.
    pub async fn terminal_selection_text(
        ctx: &Ctx,
        p: TerminalSelectionParams,
    ) -> Result<TerminalText, WireError> {
        let term = open(ctx, &p.thread_id, &p.terminal_id)?;
        let point = |p: ochre_wire::CellPoint| ochre_engine::terminal::CellPoint {
            row: p.row,
            col: p.col,
        };
        Ok(TerminalText {
            text: term.selection_text(point(p.start), point(p.end)),
        })
    }

    /// A chat code block's "Run in terminal".
    pub async fn run_chat_command(ctx: &Ctx, p: ChatCommandParams) -> Result<Empty, WireError> {
        ctx.ochre
            .run_chat_command(&p.thread_id, &p.terminal_id, &p.command)
            .map_err(error)?;
        request_screen(ctx, &p.thread_id, &p.terminal_id);
        Ok(Empty {})
    }

    pub async fn terminal_write(ctx: &Ctx, p: TerminalWriteParams) -> Result<Empty, WireError> {
        open(ctx, &p.thread_id, &p.terminal_id)?
            .write(p.data.as_bytes())
            .map_err(|e| WireError::new("invalid", e.to_string()))?;
        Ok(Empty {})
    }

    pub async fn terminal_resize(ctx: &Ctx, p: TerminalOpenParams) -> Result<Empty, WireError> {
        open(ctx, &p.thread_id, &p.terminal_id)?
            .resize(p.cols, p.rows)
            .map_err(|e| WireError::new("invalid", e.to_string()))?;
        mark_dirty(ctx, &p.thread_id, &p.terminal_id);
        Ok(Empty {})
    }

    pub async fn file_list(ctx: &Ctx, p: FilePathParams) -> Result<Vec<Entry>, WireError> {
        if ochre_wire::media::is_host_path(&p.path) {
            let (parent, name) = crate::media_files::outside(ctx, p.path).await?;
            let folder = parent.join(name);
            return blocking(move || ochre_engine::workspace::list_dir(&folder, "")).await;
        }
        let root = root_of(&ctx.ochre, &p.root)?;
        blocking(move || ochre_engine::workspace::list_dir(&root, &p.path)).await
    }

    pub async fn file_read(ctx: &Ctx, p: FilePathParams) -> Result<ReadFile, WireError> {
        let root = root_of(&ctx.ochre, &p.root)?;
        blocking(move || ochre_engine::workspace::read_file(&root, &p.path)).await
    }

    pub async fn workspace_root(
        ctx: &Ctx,
        root: ochre_wire::workspace::Root,
    ) -> Result<ochre_wire::workspace::RootPath, WireError> {
        let path = resolve_root(&ctx.ochre, &root).map(|p| p.to_string_lossy().into_owned());
        Ok(ochre_wire::workspace::RootPath { path })
    }

    pub async fn workspace_search(
        ctx: &Ctx,
        p: ochre_wire::workspace::SearchParams,
    ) -> Result<ochre_wire::workspace::Search, WireError> {
        let root = root_of(&ctx.ochre, &p.root)?;
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.search_files(&root, &p.query, p.kind, p.limit))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn workspace_tree(
        ctx: &Ctx,
        root: ochre_wire::workspace::Root,
    ) -> Result<ochre_wire::workspace::Tree, WireError> {
        let root = root_of(&ctx.ochre, &root)?;
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || {
            ochre.refresh_files(&root);
            let (entries, _) = ochre.workspace_entries(&root);
            let files = entries
                .iter()
                .filter(|e| e.kind == ochre_wire::EntryKind::File)
                .cloned()
                .collect();
            ochre_wire::workspace::Tree {
                files,
                ignored: ochre_engine::workspace::ignored_entries(&root),
            }
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn workspace_read(
        ctx: &Ctx,
        p: ochre_wire::workspace::PathParams,
    ) -> Result<ReadFile, WireError> {
        if ochre_wire::media::is_host_path(&p.path) {
            let (folder, name) = crate::media_files::outside(ctx, p.path.clone()).await?;
            let read = blocking(move || ochre_engine::workspace::read_file(&folder, &name)).await?;
            return Ok(ReadFile {
                relative_path: p.path,
                ..read
            });
        }
        let root = root_of(&ctx.ochre, &p.root)?;
        blocking(move || ochre_engine::workspace::read_file(&root, &p.path)).await
    }

    pub async fn workspace_content_search(
        ctx: &Ctx,
        p: ochre_wire::workspace::ContentParams,
    ) -> Result<ochre_wire::workspace::ContentSearch, WireError> {
        let root = root_of(&ctx.ochre, &p.root)?;
        tokio::task::spawn_blocking(move || {
            ochre_engine::workspace::search_contents(&root, &p.query, p.options)
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn workspace_write(
        ctx: &Ctx,
        p: ochre_wire::workspace::WriteParams,
    ) -> Result<Empty, WireError> {
        let root = root_of(&ctx.ochre, &p.root)?;
        blocking(move || {
            ochre_engine::workspace::write_file(&root, &p.path, &p.contents, p.replaces.as_deref())
        })
        .await?;
        Ok(Empty {})
    }

    pub async fn workspace_create(
        ctx: &Ctx,
        p: ochre_wire::workspace::WriteParams,
    ) -> Result<ochre_wire::workspace::Created, WireError> {
        let root = root_of(&ctx.ochre, &p.root)?;
        let path =
            blocking(move || ochre_engine::workspace::create_file(&root, &p.path, &p.contents))
                .await?;
        Ok(ochre_wire::workspace::Created { path })
    }

    pub async fn project_create(
        ctx: &Ctx,
        p: ochre_wire::projects::CreateParams,
    ) -> Result<ochre_wire::projects::Created, WireError> {
        if p.create_folder && !std::path::Path::new(&p.root).exists() {
            std::fs::create_dir_all(&p.root)
                .map_err(|e| WireError::new("create-folder", e.to_string()))?;
        }
        let project_id = ctx
            .ochre
            .create_project(&p.name, &p.root)
            .await
            .map_err(error)?;
        Ok(ochre_wire::projects::Created { project_id })
    }

    pub async fn project_new(
        ctx: &Ctx,
        p: ochre_wire::projects::NewParams,
    ) -> Result<ochre_wire::projects::Created, WireError> {
        let project_id = ctx.ochre.new_project(&p.name).await.map_err(error)?;
        Ok(ochre_wire::projects::Created { project_id })
    }

    pub async fn project_clone(
        ctx: &Ctx,
        p: ochre_wire::projects::CloneParams,
    ) -> Result<ochre_wire::projects::Created, WireError> {
        // Another machine may not know what `~` is here.
        let parent = ochre_engine::paths::expand_home(p.parent.trim());
        // A clone lands in a folder that may not exist yet (the prompt link's `projects`).
        if !parent.as_os_str().is_empty() {
            let _ = tokio::fs::create_dir_all(&parent).await;
        }
        let project_id = ctx
            .ochre
            .clone_project(&p.url, &parent.to_string_lossy(), p.subdirectory.as_deref())
            .await
            .map_err(error)?;
        Ok(ochre_wire::projects::Created { project_id })
    }

    pub async fn project_update(
        ctx: &Ctx,
        p: ochre_wire::projects::UpdateParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .update_project(&p.project_id, p.patch)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn project_delete(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .delete_project(&p.project_id)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn t3_database_found(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::projects::Found, WireError> {
        Ok(ochre_wire::projects::Found {
            found: ctx.ochre.t3_database_found(),
        })
    }

    pub async fn t3_import(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::projects::ImportSummary, WireError> {
        ctx.ochre.import_t3(None).await.map_err(error)
    }

    /// Runs a blocking facade read (disk, git) off the async workers.
    fn scratch_of(o: Ochre) -> ochre_wire::scratch::ScratchState {
        let available = o.scratch_root().is_some();
        ochre_wire::scratch::ScratchState {
            available,
            project_id: available
                .then(|| o.scratch_project().map(|p| p.id))
                .flatten(),
        }
    }

    async fn on_facade<T: Send + 'static>(
        ctx: &Ctx,
        read: impl FnOnce(Ochre) -> T + Send + 'static,
    ) -> Result<T, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || read(ochre))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn project_file(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::project_file::ProjectFile, WireError> {
        on_facade(ctx, move |o| o.project_file(&p.project_id))
            .await?
            .map_err(error)
    }

    pub async fn project_scripts_set(
        ctx: &Ctx,
        p: ochre_wire::project_file::SetScripts,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_project_scripts(&p.project_id, p.scripts)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn project_script_run(
        ctx: &Ctx,
        p: ochre_wire::project_file::RunScript,
    ) -> Result<Empty, WireError> {
        let (thread_id, terminal_id) = (p.thread_id.clone(), p.terminal_id.clone());
        on_facade(ctx, move |o| {
            o.run_project_script(&p.thread_id, &p.script_id, &p.terminal_id)
        })
        .await?
        .map_err(error)?;
        request_screen(ctx, &thread_id, &terminal_id);
        Ok(Empty {})
    }

    pub async fn project_folders(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::multi_repo::Folders, WireError> {
        let folders = on_facade(ctx, move |o| o.project_folders(&p.project_id))
            .await?
            .map_err(error)?;
        Ok(ochre_wire::multi_repo::Folders { folders })
    }

    pub async fn project_folders_suggested(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::multi_repo::Tracked, WireError> {
        let folders = on_facade(ctx, move |o| o.suggested_folders(&p.project_id))
            .await?
            .map_err(error)?;
        Ok(ochre_wire::multi_repo::Tracked { folders })
    }

    pub async fn project_folders_track(
        ctx: &Ctx,
        p: ochre_wire::multi_repo::TrackParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .track_folders(&p.project_id, p.folders)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn project_folders_untrack(
        ctx: &Ctx,
        p: ochre_wire::multi_repo::UntrackParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .untrack_folders(&p.project_id, p.paths)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn worktree_repository_choices(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::multi_repo::Tracked, WireError> {
        let folders = on_facade(ctx, move |o| o.worktree_repository_choices(&p.project_id)).await?;
        Ok(ochre_wire::multi_repo::Tracked { folders })
    }

    pub async fn thread_folders(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<ochre_wire::multi_repo::ThreadFolders, WireError> {
        on_facade(ctx, move |o| o.thread_folders(&p.thread_id)).await
    }

    pub async fn thread_repositories(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<ochre_wire::multi_repo::Repositories, WireError> {
        let folders = on_facade(ctx, move |o| o.thread_repositories(&p.thread_id)).await?;
        Ok(ochre_wire::multi_repo::Repositories { folders })
    }

    pub async fn layout_commands(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::multi_repo::LayoutCommands, WireError> {
        let commands = on_facade(ctx, move |o| o.layout_commands(&p.project_id))
            .await?
            .map_err(error)?;
        Ok(ochre_wire::multi_repo::LayoutCommands { commands })
    }

    pub async fn layout_approve(
        ctx: &Ctx,
        p: ochre_wire::multi_repo::ApproveParams,
    ) -> Result<Empty, WireError> {
        on_facade(ctx, move |o| {
            o.approve_layout_commands(&p.project_id, p.approvals)
        })
        .await?
        .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn task_folder_add_repository(
        ctx: &Ctx,
        p: ochre_wire::multi_repo::AddRepository,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .add_task_folder_repository(&p.thread_id, &p.path)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn project_repository(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::prompt_link::ProjectRepository, WireError> {
        let repository = on_facade(ctx, move |o| o.project_repository(&p.project_id)).await?;
        Ok(ochre_wire::prompt_link::ProjectRepository { repository })
    }

    pub async fn project_for_repository(
        ctx: &Ctx,
        p: ochre_wire::prompt_link::Repository,
    ) -> Result<ochre_wire::prompt_link::ProjectOf, WireError> {
        let project_id = on_facade(ctx, move |o| o.project_for_repository(&p)).await?;
        Ok(ochre_wire::prompt_link::ProjectOf { project_id })
    }

    pub async fn worktree_setup(
        ctx: &Ctx,
        p: ochre_wire::worktree_setup::SetupParams,
    ) -> Result<ochre_wire::worktree_setup::SetupRead, WireError> {
        let setup = match (&p.project_id, &p.thread_id) {
            (Some(project), _) => ctx.ochre.worktree_setup(project),
            (None, Some(thread)) => ctx.ochre.worktree_setup_of(thread),
            (None, None) => None,
        };
        Ok(ochre_wire::worktree_setup::SetupRead { setup })
    }

    pub async fn worktree_setup_cancel(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<ochre_wire::worktree_setup::Cancelled, WireError> {
        Ok(ochre_wire::worktree_setup::Cancelled {
            cancelled: ctx.ochre.cancel_worktree_setup(&p.project_id),
        })
    }

    pub async fn worktree_remove(
        ctx: &Ctx,
        p: ochre_wire::projects::RemoveWorktree,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .remove_worktree(&p.project_id, p.path, p.unsaved)
            .await
            .map_err(|message| WireError::new("worktree", message))?;
        Ok(Empty {})
    }

    pub async fn editor_open(
        ctx: &Ctx,
        p: ochre_wire::editors::OpenParams,
    ) -> Result<ochre_wire::editors::Opened, WireError> {
        let editor = on_facade(ctx, move |o| {
            o.open_in_editor(p.editor.as_deref(), &p.request)
        })
        .await?
        .map_err(error)?;
        Ok(ochre_wire::editors::Opened { editor })
    }

    pub async fn editors_available(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::editors::Available, WireError> {
        let may_change = ctx.scopes.allows(ochre_wire::Scope::Admin);
        on_facade(ctx, move |o| ochre_wire::editors::Available {
            may_change,
            ..o.editors()
        })
        .await
    }

    pub async fn scratch_state(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::scratch::ScratchState, WireError> {
        on_facade(ctx, scratch_of).await
    }

    pub async fn scratch_ensure(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::projects::Created, WireError> {
        let project_id = ctx
            .ochre
            .ensure_scratch_project()
            .await
            .map_err(|e| WireError::new("scratch", e.to_string()))?;
        Ok(ochre_wire::projects::Created { project_id })
    }

    pub async fn project_from_thread(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<ochre_wire::projects::Created, WireError> {
        let project_id = ctx
            .ochre
            .create_project_from_thread(&p.thread_id)
            .await
            .map_err(error)?;
        Ok(ochre_wire::projects::Created { project_id })
    }

    pub async fn agent_sessions_scan(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::agent_sessions::AgentSessionScan, WireError> {
        ctx.ochre.agent_sessions_scan().await.map_err(error)
    }

    pub async fn agent_sessions_import(
        ctx: &Ctx,
        p: ochre_wire::agent_sessions::ImportParams,
    ) -> Result<ochre_wire::agent_sessions::AgentSessionImport, WireError> {
        ctx.ochre
            .agent_sessions_import(&p.project_id, p.expected_root.as_deref())
            .await
            .map_err(error)
    }

    pub async fn vcs_status(
        ctx: &Ctx,
        p: ochre_wire::source_control::StatusParams,
    ) -> Result<ochre_wire::source_control::VcsStatus, WireError> {
        let cwd = git_root_of(ctx, p.root).await?;
        if p.unless_changed
            && let Some(known) = ctx.ochre.known_vcs_status(&cwd, p.remote).await
        {
            return Ok(known);
        }
        Ok(ctx.ochre.vcs_status(cwd, p.remote).await)
    }

    pub async fn vcs_init(
        ctx: &Ctx,
        root: ochre_wire::workspace::Root,
    ) -> Result<Empty, WireError> {
        let cwd = root_of(&ctx.ochre, &root)?;
        ctx.ochre.vcs_init(cwd).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn vcs_pull(
        ctx: &Ctx,
        root: ochre_wire::workspace::Root,
    ) -> Result<ochre_wire::git::PullOutcome, WireError> {
        let cwd = git_root_of(ctx, root).await?;
        ctx.ochre.vcs_pull(cwd).await.map_err(error)
    }

    pub async fn vcs_publish(
        ctx: &Ctx,
        p: ochre_wire::source_control::PublishParams,
    ) -> Result<ochre_wire::source_control::Published, WireError> {
        let cwd = git_root_of(ctx, p.root).await?;
        let (repository, pushed) = ctx
            .ochre
            .vcs_publish(cwd, p.provider, p.owner, p.name, p.private, p.remote, p.ssh)
            .await
            .map_err(error)?;
        Ok(ochre_wire::source_control::Published { repository, pushed })
    }

    pub async fn publish_login(
        ctx: &Ctx,
        p: ochre_wire::source_control::PublishHostParams,
    ) -> Result<ochre_wire::source_control::Login, WireError> {
        let cwd = git_root_of(ctx, p.root).await?;
        let login = ctx.ochre.publish_login(cwd, p.provider).await;
        Ok(ochre_wire::source_control::Login { login })
    }

    pub async fn publish_namespaces(
        ctx: &Ctx,
        p: ochre_wire::source_control::PublishHostParams,
    ) -> Result<ochre_wire::source_control::Namespaces, WireError> {
        let cwd = git_root_of(ctx, p.root).await?;
        let namespaces = ctx.ochre.publish_namespaces(cwd, p.provider).await;
        Ok(ochre_wire::source_control::Namespaces { namespaces })
    }

    pub async fn pr_detail(
        ctx: &Ctx,
        p: ochre_wire::source_control::DetailParams,
    ) -> Result<ochre_wire::github::PrDetail, WireError> {
        let cwd = git_root_of(ctx, p.root).await?;
        ctx.ochre
            .pr_detail(cwd, p.number)
            .await
            .map_err(|message| WireError::new("forge", message))
    }

    pub async fn scm_hosts(ctx: &Ctx, _: Empty) -> Result<ochre_wire::scm_hosts::Hosts, WireError> {
        let hosts = on_facade(ctx, |o| o.scm_hosts()).await?;
        Ok(ochre_wire::scm_hosts::Hosts { hosts })
    }

    pub async fn scm_use_account(
        ctx: &Ctx,
        p: ochre_wire::scm_hosts::UseAccount,
    ) -> Result<Empty, WireError> {
        on_facade(ctx, move |o| o.scm_use_account(&p.host, &p.login))
            .await?
            .map_err(|message| WireError::new("forge", message))?;
        Ok(Empty {})
    }

    pub async fn scm_save_token(
        ctx: &Ctx,
        p: ochre_wire::scm_hosts::SaveToken,
    ) -> Result<Empty, WireError> {
        on_facade(ctx, move |o| o.scm_save_token(&p.host, &p.token))
            .await?
            .map_err(|message| WireError::new("forge", message))?;
        Ok(Empty {})
    }

    pub async fn pull_request_resolve(
        ctx: &Ctx,
        p: ochre_wire::pr_watch::ResolveParams,
    ) -> Result<ochre_wire::pr_watch::Target, WireError> {
        on_facade(ctx, move |o| o.resolve_pull_request(&p.thread_id, &p.input))
            .await?
            .map_err(error)
    }

    pub async fn pull_request_link(
        ctx: &Ctx,
        p: ochre_wire::pr_watch::LinkParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .link_pull_requests(&p.thread_id, &p.targets)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn pull_request_unlink(
        ctx: &Ctx,
        p: ochre_wire::pr_watch::LinkParams,
    ) -> Result<ochre_wire::pr_watch::Unlinked, WireError> {
        let removed = ctx
            .ochre
            .unlink_pull_requests(&p.thread_id, &p.targets)
            .await
            .map_err(error)?;
        Ok(ochre_wire::pr_watch::Unlinked { removed })
    }

    pub async fn pull_request_watch(
        ctx: &Ctx,
        p: ochre_wire::pr_watch::WatchParams,
    ) -> Result<ochre_wire::pr_watch::WatchOutcome, WireError> {
        ctx.ochre
            .watch_pull_request(&p.thread_id, &p.target, p.watching, p.until_merged)
            .await
            .map_err(error)
    }

    pub async fn pull_request_watches_end(ctx: &Ctx, p: ThreadParams) -> Result<Empty, WireError> {
        ctx.ochre
            .end_pull_request_watches(&p.thread_id)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn thread_linked_to_pull_request(
        ctx: &Ctx,
        p: ochre_wire::pr_watch::LinkedParams,
    ) -> Result<ochre_wire::pr_watch::LinkedThread, WireError> {
        let thread_id = ctx
            .ochre
            .thread_linked_to_pull_request(&p.repository, p.number);
        Ok(ochre_wire::pr_watch::LinkedThread { thread_id })
    }

    fn forge_error(message: String) -> WireError {
        WireError::new("forge", message)
    }

    pub async fn pr_page_projects(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::pr_page_ops::PageProjects, WireError> {
        let projects = on_facade(ctx, |o| o.pr_page_projects()).await?;
        Ok(ochre_wire::pr_page_ops::PageProjects { projects })
    }

    pub async fn pr_page_list(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageListInput,
    ) -> Result<ochre_wire::pr_page_ops::PageList, WireError> {
        ctx.ochre.pr_page_list(p).await.map_err(forge_error)
    }

    pub async fn pr_page_detail(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::github_page::Detail, WireError> {
        ctx.ochre.pr_page_detail(&p).await.map_err(forge_error)
    }

    pub async fn pr_page_activity(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::github_page::Activity, WireError> {
        ctx.ochre.pr_page_activity(&p).await.map_err(forge_error)
    }

    pub async fn pr_page_diff(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::DiffFromParams,
    ) -> Result<ochre_wire::pr_page_ops::PageDiff, WireError> {
        ctx.ochre
            .pr_page_diff_from(&p.target, p.from)
            .await
            .map_err(forge_error)
    }

    pub async fn pr_page_files_viewed(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::pr_page_ops::ViewedMarks, WireError> {
        let marks = ctx
            .ochre
            .pr_page_files_viewed(&p)
            .await
            .map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::ViewedMarks { marks })
    }

    pub async fn pr_page_artifacts(
        ctx: &Ctx,
        p: ochre_wire::github_page::ArtifactsParams,
    ) -> Result<ochre_wire::github_page::ArtifactPage, WireError> {
        ctx.ochre.pr_page_artifacts(p).await.map_err(forge_error)
    }

    pub async fn pr_page_set_viewed(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::SetViewedParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_set_viewed(&p.target, &p.path, p.viewed)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_act(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::ActParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_act(&p.target, p.action)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_quick(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::QuickParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_quick(&p.target, p.action)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_merge(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::MergeParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_merge(&p.target, &p.expected_head, &p.method, p.auto, p.stack)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_rebase_stack(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::RebaseStackParams,
    ) -> Result<ochre_wire::pr_page_ops::Rebased, WireError> {
        let layers = ctx
            .ochre
            .pr_page_rebase_stack(&p.target, p.stack_number, p.pinned)
            .await
            .map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::Rebased { layers })
    }

    pub async fn pr_page_comment(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::CommentParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_comment(&p.target, &p.body, p.thread.as_deref())
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_resolve_thread(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::ResolveThreadParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_resolve_thread(&p.target, &p.thread, p.resolved)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_review(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageReviewParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_review(&p.target, &p.verdict, &p.body, p.comments, p.expected_head)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_edit(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::EditParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_edit(&p.target, p.title, p.body)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_set_labels(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::LabelsParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_set_labels(&p.target, p.add, p.remove)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_author_search(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::AuthorSearchParams,
    ) -> Result<ochre_wire::pr_page_ops::People, WireError> {
        let logins = ctx
            .ochre
            .pr_page_author_search(&p.host, p.project_id.as_deref(), &p.text)
            .await
            .map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::People { logins })
    }

    pub async fn pr_page_reactions(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::ReactionsParams,
    ) -> Result<ochre_wire::pr_page_ops::Reactions, WireError> {
        let reactions = ctx
            .ochre
            .pr_page_reactions(&p.target, p.subjects)
            .await
            .map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::Reactions { reactions })
    }

    pub async fn pr_page_react(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::ReactParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_react(&p.target, p.subject, &p.content, p.on)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_repo_labels(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::pr_page_ops::RepoLabels, WireError> {
        let labels = ctx
            .ochre
            .pr_page_repo_labels(&p)
            .await
            .map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::RepoLabels { labels })
    }

    pub async fn pr_page_reviewer_candidates(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::pr_page_ops::People, WireError> {
        let logins = ctx
            .ochre
            .pr_page_reviewer_candidates(&p)
            .await
            .map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::People { logins })
    }

    pub async fn pr_page_set_reviewers(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::ReviewersParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_set_reviewers(&p.target, p.add, p.remove)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_set_maintainer_edits(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::MaintainerEditsParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .pr_page_set_maintainer_edits(&p.target, p.allow)
            .await
            .map_err(forge_error)?;
        Ok(Empty {})
    }

    pub async fn pr_page_checkout(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::CheckoutParams,
    ) -> Result<ochre_wire::pr_page_ops::Checkout, WireError> {
        ctx.ochre
            .pr_page_checkout(&p.target, p.mode)
            .await
            .map_err(forge_error)
    }

    pub async fn guide_get(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::review_guide::GuideResult, WireError> {
        ctx.ochre.guide_get(&p).await.map_err(forge_error)
    }

    pub async fn guide_generate(
        ctx: &Ctx,
        p: ochre_wire::pr_page_ops::PageRef,
    ) -> Result<ochre_wire::pr_page_ops::Generated, WireError> {
        let (result, started) = ctx.ochre.guide_generate(&p).await.map_err(forge_error)?;
        Ok(ochre_wire::pr_page_ops::Generated { result, started })
    }

    pub async fn triage_prepare(
        ctx: &Ctx,
        p: ochre_wire::triage::TriageClient,
    ) -> Result<ochre_wire::triage::Triaged, WireError> {
        let prepared = ctx
            .ochre
            .prepare_triage(p)
            .await
            .map_err(|e| WireError::new("triage", e.to_string()))?;
        Ok(ochre_wire::triage::Triaged {
            prompt: prepared.prompt,
        })
    }

    fn issue_wire_error(e: ochre_wire::issues::service::IssueError) -> WireError {
        WireError {
            code: "issue".to_owned(),
            message: e.to_string(),
            data: serde_json::to_value(&e).ok(),
        }
    }

    pub async fn issues_list(
        ctx: &Ctx,
        p: ochre_wire::issues::service::ListInput,
    ) -> Result<ochre_wire::issues::service::ListResult, WireError> {
        Ok(ctx.ochre.issues_list(p).await)
    }

    pub async fn issue_detail(
        ctx: &Ctx,
        p: ochre_wire::issues::service::Ref,
    ) -> Result<ochre_wire::issues::Detail, WireError> {
        ctx.ochre.issue_detail(p).await.map_err(issue_wire_error)
    }

    pub async fn issue_comments(
        ctx: &Ctx,
        p: ochre_wire::issues::service::CommentsParams,
    ) -> Result<ochre_wire::issues::CommentsPage, WireError> {
        ctx.ochre
            .issue_comments(p.target, p.cursor)
            .await
            .map_err(issue_wire_error)
    }

    pub async fn issue_comment(
        ctx: &Ctx,
        p: ochre_wire::issues::service::CommentParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .issue_comment(p.target, p.body, p.audience)
            .await
            .map_err(issue_wire_error)?;
        Ok(Empty {})
    }

    pub async fn issue_update(
        ctx: &Ctx,
        p: ochre_wire::issues::service::UpdateParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .issue_update(p.target, p.update)
            .await
            .map_err(issue_wire_error)?;
        Ok(Empty {})
    }

    pub async fn issue_react(
        ctx: &Ctx,
        p: ochre_wire::issues::service::ReactParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .issue_react(p.target, p.subject, p.content, p.reacted)
            .await
            .map_err(issue_wire_error)?;
        Ok(Empty {})
    }

    pub async fn issue_set_state(
        ctx: &Ctx,
        p: ochre_wire::issues::service::StateParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .issue_set_state(p.target, p.state)
            .await
            .map_err(issue_wire_error)?;
        Ok(Empty {})
    }

    pub async fn issue_candidates(
        ctx: &Ctx,
        p: ochre_wire::issues::service::CandidatesParams,
    ) -> Result<ochre_wire::issues::Candidates, WireError> {
        ctx.ochre
            .issue_candidates(p.scope, p.query)
            .await
            .map_err(issue_wire_error)
    }

    pub async fn issue_link_target(
        ctx: &Ctx,
        p: ochre_wire::issues::service::LinkTargetParams,
    ) -> Result<ochre_wire::issues::service::LinkTarget, WireError> {
        let resolved = on_facade(ctx, move |o| {
            o.issue_link_target(&p.url, p.preferred.as_ref())
        })
        .await?;
        Ok(ochre_wire::issues::service::LinkTarget { resolved })
    }

    pub async fn issue_trackers(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::issues::connections::ConnectionList, WireError> {
        Ok(ctx.ochre.issue_trackers().await)
    }

    pub async fn issue_tracker_connect(
        ctx: &Ctx,
        p: ochre_wire::issues::connections::ConnectInput,
    ) -> Result<ochre_wire::issues::connections::Connection, WireError> {
        ctx.ochre
            .issue_tracker_connect(p)
            .await
            .map_err(|e| WireError::new("tracker", e.to_string()))
    }

    pub async fn issue_tracker_bind(
        ctx: &Ctx,
        p: ochre_wire::issues::service::BindParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .issue_tracker_bind(p.project, p.binding, p.account_id)
            .await
            .map_err(|e| WireError::new("tracker", e.to_string()))?;
        Ok(Empty {})
    }

    pub async fn link_thread_issue(
        ctx: &Ctx,
        p: ochre_wire::issues::service::LinkIssueParams,
    ) -> Result<ochre_wire::issues::service::Linked, WireError> {
        let already = ctx
            .ochre
            .link_thread_issue(&p.thread_id, p.link)
            .await
            .map_err(error)?;
        Ok(ochre_wire::issues::service::Linked { already })
    }

    pub async fn unlink_thread_issue(
        ctx: &Ctx,
        p: ochre_wire::issues::service::UnlinkIssueParams,
    ) -> Result<ochre_wire::issues::service::Unlinked, WireError> {
        let removed = ctx
            .ochre
            .unlink_thread_issue(&p.thread_id, &p.identity)
            .await
            .map_err(error)?;
        Ok(ochre_wire::issues::service::Unlinked { removed })
    }

    pub async fn thread_issues(
        ctx: &Ctx,
        p: ThreadParams,
    ) -> Result<ochre_wire::issues::service::ThreadIssues, WireError> {
        let links = ctx.ochre.thread_issues(&p.thread_id).map_err(error)?;
        Ok(ochre_wire::issues::service::ThreadIssues { links })
    }

    pub async fn linked_issue_threads(
        ctx: &Ctx,
        p: ochre_wire::issues::service::IdentityParams,
    ) -> Result<ochre_wire::issues::service::LinkedThreads, WireError> {
        let identity = p.identity;
        let threads = on_facade(ctx, move |o| o.linked_issue_threads(&identity)).await?;
        Ok(ochre_wire::issues::service::LinkedThreads { threads })
    }

    pub async fn git_refs(
        ctx: &Ctx,
        p: ochre_wire::git::RefsParams,
    ) -> Result<ochre_wire::git::Refs, WireError> {
        ctx.ochre
            .refs_in(
                &p.project_id,
                p.thread_id.as_ref(),
                p.draft_worktree.as_deref(),
                p.repository.as_deref(),
            )
            .await
            .map_err(error)
    }

    pub async fn git_ref_switch(
        ctx: &Ctx,
        p: ochre_wire::git::SwitchParams,
    ) -> Result<ochre_wire::git::RefSelection, WireError> {
        ctx.ochre
            .switch_ref_in(
                &p.scope.project_id,
                p.scope.thread_id.as_ref(),
                p.scope.draft_worktree.as_deref(),
                p.scope.repository.as_deref(),
                &p.name,
                p.create,
            )
            .await
            .map_err(error)
    }

    pub async fn thread_diff_in(
        ctx: &Ctx,
        p: ochre_wire::git::DiffParams,
    ) -> Result<ochre_wire::git::Diffs, WireError> {
        let files = ctx
            .ochre
            .diff_in(
                &p.thread_id,
                p.turn_id.as_ref(),
                p.ignore_whitespace,
                p.repository.as_deref(),
            )
            .await
            .map_err(error)?;
        Ok(ochre_wire::git::Diffs { files })
    }

    pub async fn thread_diff_all(
        ctx: &Ctx,
        p: ochre_wire::git::DiffParams,
    ) -> Result<ochre_wire::git::Diffs, WireError> {
        let files = ctx
            .ochre
            .diff_all(&p.thread_id, p.turn_id.as_ref(), p.ignore_whitespace)
            .await
            .map_err(error)?;
        Ok(ochre_wire::git::Diffs { files })
    }

    pub async fn review_diff_in(
        ctx: &Ctx,
        p: ochre_wire::git::ReviewParams,
    ) -> Result<ochre_wire::git::ReviewDiff, WireError> {
        ctx.ochre
            .review_diff_in(
                &p.thread_id,
                p.source,
                p.ignore_whitespace,
                p.repository.as_deref(),
            )
            .await
            .map_err(error)
    }

    pub async fn review_commits_in(
        ctx: &Ctx,
        p: ochre_wire::git::CommitsParams,
    ) -> Result<ochre_wire::git::ReviewCommits, WireError> {
        ctx.ochre
            .review_commits_in(&p.thread_id, p.base, p.repository.as_deref())
            .await
            .map_err(error)
    }

    pub async fn git_action_run(
        ctx: &Ctx,
        p: ochre_wire::source_control::ActionRunParams,
    ) -> Result<ochre_wire::source_control::ActionResult, WireError> {
        let cwd = git_root_of(ctx, p.root).await?;
        let (out, request) = (ctx.out.clone(), ctx.request);
        // Steps go out before the answer, on the same channel, so they arrive in order.
        let progress = move |step: ochre_wire::source_control::ActionProgress| {
            if let Ok(data) = serde_json::to_value(step) {
                let _ = out.try_send(ServerMessage::Push {
                    push: Push::Progress { request, data },
                });
            }
        };
        ctx.ochre
            .run_git_action(cwd, p.thread_id, p.action, p.request, progress)
            .await
            .map_err(|failed| WireError {
                code: "git-action".to_owned(),
                message: failed.message.clone(),
                data: serde_json::to_value(&failed).ok(),
            })
    }

    pub async fn asset_get(
        ctx: &Ctx,
        asset: ochre_wire::workspace::AssetRef,
    ) -> Result<ochre_wire::workspace::Asset, WireError> {
        use base64::Engine as _;
        use ochre_wire::workspace::{ASSET_MAX_BYTES, AssetRef};
        let ochre = ctx.ochre.clone();
        let (name, bytes) = match asset {
            AssetRef::Workspace { root, path } => {
                let folder = root_of(&ochre, &root)?;
                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                let bytes = blocking(move || {
                    ochre_engine::workspace::read_bytes(&folder, &path, ASSET_MAX_BYTES)
                })
                .await?;
                (name, bytes)
            }
            AssetRef::Attachment { file } => {
                if file.is_empty() || file.contains(['/', '\\']) || file.starts_with('.') {
                    return Err(WireError::new("invalid", "Not an attachment name."));
                }
                let dir = ochre.attachments_dir();
                let bytes = blocking(move || {
                    ochre_engine::workspace::read_bytes(&dir, &file, ASSET_MAX_BYTES)
                        .map(|bytes| (file, bytes))
                })
                .await?;
                (bytes.0, bytes.1)
            }
            AssetRef::Media { path } => {
                let (folder, name) = crate::media_files::media(ctx, path).await?;
                let file = name.clone();
                let bytes = blocking(move || {
                    ochre_engine::workspace::read_bytes(&folder, &file, ASSET_MAX_BYTES)
                })
                .await?;
                (name, bytes)
            }
            AssetRef::Remote { thread, url } => {
                crate::media_files::remote(ctx, thread, url).await?
            }
            AssetRef::BrowserIcon { href } => {
                // The host fetches it, from wherever it points, so not on a remote client's word
                // alone: a preview tab must be showing the page that named it. (The addresses are
                // often loopback ones, a page under development, so they cannot be told apart.)
                if ctx.session_id.is_some() && !ochre.preview_view().names_icon(&href) {
                    return Err(WireError::new(ochre_wire::workspace::MISSING, "icon"));
                }
                let path = tokio::task::spawn_blocking(move || ochre.browser_favicon(&href))
                    .await
                    .map_err(|e| WireError::new("internal", e.to_string()))?
                    .ok_or_else(|| WireError::new(ochre_wire::workspace::MISSING, "icon"))?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (dir, file) = (
                    path.parent()
                        .map(std::path::Path::to_path_buf)
                        .unwrap_or_default(),
                    name.clone(),
                );
                let bytes = blocking(move || {
                    ochre_engine::workspace::read_bytes(&dir, &file, ASSET_MAX_BYTES)
                })
                .await?;
                // An older Ochre kept whatever came back.
                if ochre_wire::preview::sniff_image_extension(&bytes).is_none() {
                    return Err(WireError::new(ochre_wire::workspace::MISSING, "icon"));
                }
                (name, bytes)
            }
            // Only a program the settings list: the client names no file.
            AssetRef::ProgramIcon { id, .. } => {
                let png = tokio::task::spawn_blocking(move || ochre.program_icon(&id))
                    .await
                    .map_err(|e| WireError::new("internal", e.to_string()))?
                    .ok_or_else(|| WireError::new(ochre_wire::workspace::MISSING, "icon"))?;
                ("program.png".to_owned(), png)
            }
            AssetRef::Favicon { project, .. } => {
                let path = ochre
                    .project_favicon(&project)
                    .ok_or_else(|| WireError::new(ochre_wire::workspace::MISSING, "favicon"))?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (dir, file) = (
                    path.parent()
                        .map(std::path::Path::to_path_buf)
                        .unwrap_or_default(),
                    name.clone(),
                );
                let bytes = blocking(move || {
                    ochre_engine::workspace::read_bytes(&dir, &file, ASSET_MAX_BYTES)
                })
                .await?;
                (name, bytes)
            }
        };
        Ok(ochre_wire::workspace::Asset {
            name,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    }

    /// The file an asset names on this machine, with its size, without reading it.
    async fn asset_file(
        ctx: &Ctx,
        asset: ochre_wire::workspace::AssetRef,
    ) -> Result<(std::path::PathBuf, u64), WireError> {
        use ochre_wire::workspace::AssetRef;
        let (root, relative) = match asset {
            AssetRef::Workspace { root, path } => (root_of(&ctx.ochre, &root)?, path),
            AssetRef::Attachment { file } => {
                if file.is_empty() || file.contains(['/', '\\']) || file.starts_with('.') {
                    return Err(WireError::new("invalid", "Not an attachment name."));
                }
                (ctx.ochre.attachments_dir(), file)
            }
            AssetRef::Media { path } => crate::media_files::media(ctx, path).await?,
            _ => return Err(WireError::new("invalid", "Not a file asset.")),
        };
        blocking(move || ochre_engine::workspace::file_info(&root, &relative)).await
    }

    pub async fn asset_stat(
        ctx: &Ctx,
        asset: ochre_wire::workspace::AssetRef,
    ) -> Result<ochre_wire::host_files::AssetStat, WireError> {
        let (path, size) = asset_file(ctx, asset).await?;
        let image = blocking(move || Ok(ochre_engine::workspace::image_size(&path))).await?;
        Ok(ochre_wire::host_files::AssetStat { size, image })
    }

    pub async fn open_asset_on_host(
        ctx: &Ctx,
        asset: ochre_wire::workspace::AssetRef,
    ) -> Result<Empty, WireError> {
        let (path, _) = asset_file(ctx, asset).await?;
        let request = ochre_wire::editors::OpenRequest {
            target: path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        on_facade(ctx, move |o| o.open_in_editor(None, &request))
            .await?
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn folder_list(
        ctx: &Ctx,
        p: ochre_wire::host_files::FolderListParams,
    ) -> Result<ochre_wire::host_files::FolderList, WireError> {
        let home = host_home()
            .ok_or_else(|| WireError::new("not-found", "The host has no home folder."))?;
        let remote = ctx.session_id.is_some();
        tokio::task::spawn_blocking(move || {
            let dir = match p.path.strip_prefix('~') {
                Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
                    home.join(rest.trim_start_matches(['/', '\\']))
                }
                _ => std::path::PathBuf::from(&p.path),
            };
            if !dir.is_absolute() {
                return Err(WireError::new("invalid", "Not an absolute folder."));
            }
            if remote {
                crate::named::on_this_disk(&dir)?;
            }
            #[cfg(test)]
            crate::named::never_a_share(&dir.to_string_lossy());
            let read = std::fs::read_dir(&dir).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    WireError::new(ochre_wire::workspace::MISSING, p.path.clone())
                }
                _ => WireError::new("invalid", e.to_string()),
            })?;
            let mut folders: Vec<String> = read
                .flatten()
                .filter(|entry| std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()))
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            folders.sort_by_key(|name| name.to_lowercase());
            Ok(ochre_wire::host_files::FolderList {
                path: dir.to_string_lossy().into_owned(),
                parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
                home: home.to_string_lossy().into_owned(),
                folders,
            })
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
    }

    pub async fn link_probe(
        ctx: &Ctx,
        p: ochre_wire::host_files::LinkProbeParams,
    ) -> Result<ochre_wire::host_files::LinkProbed, WireError> {
        use ochre_wire::host_files::PathKind;
        let known = crate::named::Known::to(ctx);
        tokio::task::spawn_blocking(move || {
            let paths = p
                .paths
                .iter()
                .map(|path| {
                    // Asked first: only looking at a share already signs in to its server.
                    if !known.holds(path) {
                        return PathKind::Missing;
                    }
                    #[cfg(test)]
                    crate::named::never_a_share(path);
                    match std::fs::metadata(path) {
                        Ok(m) if m.is_dir() => PathKind::Dir,
                        Ok(_) => PathKind::File,
                        Err(_) => PathKind::Missing,
                    }
                })
                .collect();
            let commits = p
                .commits
                .iter()
                .map(|probe| {
                    let known = known.is_folder(&probe.root);
                    #[cfg(test)]
                    if known {
                        crate::named::never_a_share(&probe.root);
                    }
                    known
                        && ochre_engine::git::has_local_commit(
                            std::path::Path::new(&probe.root),
                            &probe.sha,
                        )
                })
                .collect();
            ochre_wire::host_files::LinkProbed { paths, commits }
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn skill_descriptions(
        ctx: &Ctx,
        p: ochre_wire::host_files::SkillsParams,
    ) -> Result<ochre_wire::host_files::Skills, WireError> {
        crate::named::Known::to(ctx).check(p.project_root.as_deref())?;
        #[cfg(test)]
        crate::named::never_a_share(p.project_root.as_deref().unwrap_or_default());
        tokio::task::spawn_blocking(move || {
            let config = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| host_home().map(|h| h.join(".claude")));
            let roots = [
                config.map(|c| c.join("skills")),
                p.project_root
                    .map(|r| std::path::PathBuf::from(r).join(".claude").join("skills")),
            ];
            read_skills(roots.into_iter().flatten())
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn skill_text(
        ctx: &Ctx,
        p: ochre_wire::host_files::SkillTextParams,
    ) -> Result<ochre_wire::host_files::SkillText, WireError> {
        crate::named::Known::to(ctx).check(p.project_root.as_deref())?;
        #[cfg(test)]
        crate::named::never_a_share(p.project_root.as_deref().unwrap_or_default());
        tokio::task::spawn_blocking(move || {
            let config = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| host_home().map(|h| h.join(".claude")));
            let roots = [
                config.map(|c| c.join("skills")),
                p.project_root
                    .map(|r| std::path::PathBuf::from(r).join(".claude").join("skills")),
            ];
            ochre_wire::host_files::SkillText {
                text: read_skill_text(roots.into_iter().flatten(), &p.name),
            }
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn attachment_put(
        ctx: &Ctx,
        p: ochre_wire::workspace::AttachmentPut,
    ) -> Result<ochre_wire::workspace::AttachmentSaved, WireError> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(p.data.as_bytes())
            .map_err(|_| WireError::new("invalid", "The file is not valid base64."))?;
        if bytes.len() as u64 > ochre_wire::workspace::ASSET_MAX_BYTES {
            return Err(WireError::new("invalid", "The file is too large."));
        }
        let ochre = ctx.ochre.clone();
        let file = tokio::task::spawn_blocking(move || match &p.snap_shot {
            Some(source) => ochre.save_snap_shot(&p.name, &bytes, source),
            None => ochre.save_attachment(&p.name, &bytes),
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .map_err(error)?;
        Ok(ochre_wire::workspace::AttachmentSaved { file })
    }

    pub async fn voice_cloud_ready(
        ctx: &Ctx,
        p: ochre_wire::voice::CloudReady,
    ) -> Result<Empty, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.voice_cloud_ready(p.provider, p.model))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))?
            .map_err(voice_error)?;
        Ok(Empty {})
    }

    pub async fn voice_transcribe(
        ctx: &Ctx,
        p: ochre_wire::voice::Transcribe,
    ) -> Result<ochre_wire::voice::Transcribed, WireError> {
        use base64::Engine as _;
        let audio = base64::engine::general_purpose::STANDARD
            .decode(p.audio.as_bytes())
            .map_err(|_| WireError::new("invalid", "The recording is not valid base64."))?;
        let ochre = ctx.ochre.clone();
        let text = tokio::task::spawn_blocking(move || {
            ochre.voice_transcribe(p.provider, p.model, &audio, p.options)
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .map_err(voice_error)?;
        Ok(ochre_wire::voice::Transcribed { text })
    }

    pub async fn speech_catalog(
        ctx: &Ctx,
        p: ochre_wire::read_aloud::SpeechCatalogRequest,
    ) -> Result<ochre_wire::read_aloud::SpeechCatalog, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.speech_catalog(p.provider))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn speech_synthesize(
        ctx: &Ctx,
        p: ochre_wire::read_aloud::SpeechSynthesize,
    ) -> Result<ochre_wire::read_aloud::Synthesized, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.speech_synthesize(p))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))?
            .map_err(voice_error)
    }

    pub async fn clean_transcript(
        ctx: &Ctx,
        p: ochre_wire::voice::CleanTranscript,
    ) -> Result<ochre_wire::voice::Cleaned, WireError> {
        ctx.ochre
            .clean_transcript(&p.prompt)
            .await
            .map(|text| ochre_wire::voice::Cleaned { text })
            .map_err(|message| WireError::new("voice-cleanup", message))
    }

    pub async fn trace_diagnostics(ctx: &Ctx, _: Empty) -> Result<TraceDiagnostics, WireError> {
        Ok(ctx.ochre.trace_diagnostics().await)
    }

    pub async fn process_sample_now(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        let monitor = ctx.ochre.process_monitor().clone();
        let _ = tokio::task::spawn_blocking(move || monitor.sample_now()).await;
        Ok(Empty {})
    }

    pub async fn process_retry(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        let monitor = ctx.ochre.process_monitor().clone();
        let _ = tokio::task::spawn_blocking(move || monitor.retry()).await;
        Ok(Empty {})
    }

    pub async fn process_history(ctx: &Ctx, p: HistoryParams) -> Result<History, WireError> {
        let history = ctx
            .ochre
            .process_monitor()
            .history(p.window_ms, p.bucket_ms);
        Ok(match ctx.is_admin() {
            true => history,
            false => crate::redact::history(history),
        })
    }

    pub async fn process_signal(ctx: &Ctx, p: SignalParams) -> Result<SignalResult, WireError> {
        Ok(ctx
            .ochre
            .signal_process(p.pid, p.start_time_ms, p.signal)
            .await)
    }

    pub async fn server_stop(ctx: &Ctx, p: StopParams) -> Result<Empty, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.stop_local_server(p.pid, p.port))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))?
            .map_err(|e| WireError::new(e.code(), e.message()))?;
        Ok(Empty {})
    }

    pub async fn database_storage(ctx: &Ctx, _: Empty) -> Result<DatabaseStorage, WireError> {
        ctx.ochre
            .database_storage()
            .map_err(|e| WireError::new("internal", e))
    }

    pub async fn database_reclaim_request(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        ctx.ochre
            .request_database_reclaim()
            .map_err(|e| WireError::new("internal", e))?;
        Ok(Empty {})
    }

    pub async fn database_reclaim_cancel(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        ctx.ochre.cancel_database_reclaim();
        Ok(Empty {})
    }

    pub async fn database_notice_dismiss(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        ctx.ochre.dismiss_database_notice();
        Ok(Empty {})
    }

    pub async fn cleanup_run(ctx: &Ctx, _: Empty) -> Result<CleanupReport, WireError> {
        Ok(ctx.ochre.run_cleanup().await)
    }

    pub async fn cleanup_report(ctx: &Ctx, _: Empty) -> Result<Option<CleanupReport>, WireError> {
        Ok(ctx.ochre.cleanup_report())
    }

    pub async fn logs_dir(ctx: &Ctx, _: Empty) -> Result<HostPath, WireError> {
        Ok(HostPath {
            path: ctx.ochre.logs_dir().to_string_lossy().into_owned(),
        })
    }

    pub async fn theme_install(ctx: &Ctx, theme: Theme) -> Result<Theme, WireError> {
        ctx.ochre.install_theme(theme).map_err(invalid)
    }

    pub async fn theme_update(ctx: &Ctx, theme: Theme) -> Result<Theme, WireError> {
        ctx.ochre.update_theme(theme).map_err(invalid)
    }

    pub async fn themes_remove(ctx: &Ctx, p: ThemeIds) -> Result<Empty, WireError> {
        ctx.ochre.remove_themes(&p.ids).map_err(invalid)?;
        Ok(Empty {})
    }

    pub async fn theme_use(ctx: &Ctx, p: IdParams) -> Result<Theme, WireError> {
        ctx.ochre.use_theme(&p.id).map_err(invalid)
    }

    pub async fn theme_search(ctx: &Ctx, p: ThemeSearch) -> Result<Vec<Extension>, WireError> {
        let ochre = ctx.ochre.clone();
        spawn_blocking(move || ochre.search_open_vsx_themes(&p.query, p.sort)).await
    }

    pub async fn theme_open_vsx_install(ctx: &Ctx, p: Extension) -> Result<Installed, WireError> {
        let ochre = ctx.ochre.clone();
        spawn_blocking(move || {
            ochre
                .install_open_vsx_theme(&p)
                .map(|(themes, updated)| Installed { themes, updated })
        })
        .await
    }

    pub async fn theme_icon(ctx: &Ctx, p: IdParams) -> Result<Icon, WireError> {
        let ochre = ctx.ochre.clone();
        let bytes = tokio::task::spawn_blocking(move || ochre.open_vsx_icon(&p.id))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))?;
        Ok(Icon { bytes })
    }

    pub async fn keybinding_upsert(ctx: &Ctx, p: Upsert) -> Result<Keybindings, WireError> {
        ctx.ochre
            .upsert_keybinding(&p.rule, p.replace.as_ref())
            .map_err(invalid)?;
        Ok((*ctx.ochre.keybindings()).clone())
    }

    pub async fn keybinding_remove(ctx: &Ctx, rule: Rule) -> Result<Keybindings, WireError> {
        ctx.ochre.remove_keybinding(&rule).map_err(invalid)?;
        Ok((*ctx.ochre.keybindings()).clone())
    }

    pub async fn settings_update(ctx: &Ctx, p: SettingsUpdate) -> Result<SettingsSaved, WireError> {
        if p.revision
            .is_some_and(|r| r != ctx.ochre.settings_revision())
        {
            return Err(WireError::new(
                "conflict",
                "The settings changed elsewhere. Review them and try again.",
            ));
        }
        ctx.ochre.update_settings(p.settings).map_err(error)?;
        Ok(SettingsSaved {
            settings: ctx.ochre.settings(),
            revision: ctx.ochre.settings_revision(),
        })
    }

    pub async fn secret_has(ctx: &Ctx, p: SecretName) -> Result<Present, WireError> {
        let found = ctx.ochre.secrets().get(&p.name).map_err(secret_error)?;
        Ok(Present {
            present: found.is_some_and(|v| !v.is_empty()),
        })
    }

    pub async fn secret_set(ctx: &Ctx, p: SecretSet) -> Result<Empty, WireError> {
        ctx.ochre
            .secrets()
            .set(&p.name, &p.value)
            .map_err(secret_error)?;
        Ok(Empty {})
    }

    pub async fn secret_remove(ctx: &Ctx, p: SecretName) -> Result<Empty, WireError> {
        ctx.ochre.secrets().remove(&p.name).map_err(secret_error)?;
        Ok(Empty {})
    }

    pub async fn secret_copy(ctx: &Ctx, p: SecretCopy) -> Result<Present, WireError> {
        let store = ctx.ochre.secrets();
        let Some(value) = store.get(&p.from).map_err(secret_error)? else {
            return Ok(Present { present: false });
        };
        store.set(&p.to, &value).map_err(secret_error)?;
        Ok(Present { present: true })
    }

    /// Where another app reaches the MCP server, read from the owner's `endpoint.json`.
    pub async fn endpoint_info(ctx: &Ctx, _: Empty) -> Result<Option<EndpointInfo>, WireError> {
        let Ok(bytes) = std::fs::read(ctx.ochre.config().home.join("endpoint.json")) else {
            return Ok(None);
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(None);
        };
        let port = value.get("port").and_then(Value::as_u64).unwrap_or(0);
        let Some(token) = value.get("token").and_then(Value::as_str) else {
            return Ok(None);
        };
        Ok((1..=u64::from(u16::MAX))
            .contains(&port)
            .then(|| EndpointInfo {
                url: format!("http://127.0.0.1:{port}/mcp"),
                token: token.to_owned(),
            }))
    }

    pub async fn usage_summary(
        ctx: &Ctx,
        window: ochre_wire::usage::Window,
    ) -> Result<ochre_wire::usage::Summary, WireError> {
        ctx.ochre.usage_summary(window).await.map_err(error)
    }

    pub async fn usage_limits_refresh(
        ctx: &Ctx,
        p: ochre_wire::RefreshLimits,
    ) -> Result<Empty, WireError> {
        ctx.ochre.refresh_usage_limits(p.manual).await;
        Ok(Empty {})
    }

    pub async fn usage_access_requests(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::UsageRequests, WireError> {
        Ok(ochre_wire::UsageRequests {
            requests: ctx.ochre.usage_access_requests(),
        })
    }

    pub async fn usage_access_answer(
        ctx: &Ctx,
        p: ochre_wire::UsageAnswers,
    ) -> Result<Empty, WireError> {
        ctx.ochre.answer_usage_access(&p.answers).map_err(error)?;
        Ok(Empty {})
    }

    pub async fn scheduled_task_upsert(
        ctx: &Ctx,
        input: ochre_wire::scheduled::TaskInput,
    ) -> Result<ochre_wire::scheduled::ScheduledTask, WireError> {
        ctx.ochre.upsert_scheduled_task(input).map_err(error)
    }

    pub async fn scheduled_task_enable(
        ctx: &Ctx,
        p: ochre_wire::scheduled::EnableParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_scheduled_task_enabled(&p.id, p.enabled)
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn scheduled_task_delete(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        ctx.ochre.delete_scheduled_task(&p.id).map_err(error)?;
        Ok(Empty {})
    }

    pub async fn scheduled_task_run(
        ctx: &Ctx,
        p: IdParams,
    ) -> Result<ochre_wire::scheduled::RunStarted, WireError> {
        let thread_id = ctx
            .ochre
            .run_scheduled_task_now(&p.id)
            .await
            .map_err(error)?;
        Ok(ochre_wire::scheduled::RunStarted { thread_id })
    }

    pub async fn scheduled_webhook_rotate(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        ctx.ochre.rotate_webhook_token(&p.id).map_err(error)?;
        Ok(Empty {})
    }

    pub async fn scheduled_webhook_deliveries(
        ctx: &Ctx,
        p: IdParams,
    ) -> Result<Vec<ochre_wire::scheduled::Delivery>, WireError> {
        Ok(ctx.ochre.webhook_deliveries(&p.id))
    }

    pub async fn scheduled_webhook_has_secret(
        ctx: &Ctx,
        p: IdParams,
    ) -> Result<Present, WireError> {
        Ok(Present {
            present: ctx.ochre.webhook_has_secret(&p.id),
        })
    }

    pub async fn workflows_view(
        ctx: &Ctx,
        p: ochre_wire::workflows::ViewParams,
    ) -> Result<ochre_wire::workflows::WorkflowsView, WireError> {
        use ochre_wire::workflows::{RunFilter, WorkflowsView};
        let Some(engine) = ctx.ochre.workflows() else {
            return Ok(WorkflowsView::default());
        };
        // The newest runs, and any older one that still asks something.
        let mut runs = engine
            .list(&RunFilter {
                include_skipped: p.show_skipped,
                limit: Some(500),
                ..Default::default()
            })
            .unwrap_or_default();
        let questions = engine.questions(None).unwrap_or_default();
        for q in &questions {
            if !runs.iter().any(|r| r.id == q.run_id)
                && let Ok(view) = engine.run(&q.run_id)
            {
                runs.push(view.run);
            }
        }
        let mut progress = engine.progress().unwrap_or_default();
        progress.retain(|id, _| runs.iter().any(|r| &r.id == id));
        Ok(WorkflowsView {
            available: true,
            enabled: engine.enabled(),
            runs,
            questions,
            progress,
            view: p.selected.as_deref().and_then(|id| engine.run(id).ok()),
        })
    }

    fn workflow_engine(ctx: &Ctx) -> Result<ochre_engine::workflows::Engine, WireError> {
        ctx.ochre
            .workflows()
            .ok_or_else(|| WireError::new("not-found", "Workflows did not start."))
    }

    pub async fn workflow_definitions(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<Vec<ochre_wire::workflows::DefinitionFile>, WireError> {
        Ok(workflow_engine(ctx)?.definition_files())
    }

    pub async fn workflow_definition_save(
        ctx: &Ctx,
        p: ochre_wire::workflows::SaveDefinition,
    ) -> Result<Empty, WireError> {
        workflow_engine(ctx)?
            .save_definition(&p.file, &p.source)
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn workflow_definition_delete(
        ctx: &Ctx,
        p: ochre_wire::workflows::DeleteDefinition,
    ) -> Result<Empty, WireError> {
        workflow_engine(ctx)?
            .delete_definition(&p.file)
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn workflow_resume(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        workflow_engine(ctx)?
            .resume(&p.id)
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn workflow_cancel(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        workflow_engine(ctx)?
            .cancel(&p.id, "cancelled from Ochre", "Ochre")
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn workflow_signal(
        ctx: &Ctx,
        p: ochre_wire::workflows::Signal,
    ) -> Result<Empty, WireError> {
        workflow_engine(ctx)?
            .signal_run(&p.run, &p.wait, p.value, "Ochre")
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn workflow_withdraw(
        ctx: &Ctx,
        p: ochre_wire::workflows::Withdraw,
    ) -> Result<Empty, WireError> {
        workflow_engine(ctx)?
            .withdraw(&p.run, &p.wait, "Ochre", None)
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn models_load(
        ctx: &Ctx,
        p: ochre_wire::models::LoadModels,
    ) -> Result<Empty, WireError> {
        ctx.ochre.load_models(p.kind, p.instance.as_deref());
        Ok(Empty {})
    }

    pub async fn models_refresh(
        ctx: &Ctx,
        p: ochre_wire::models::RefreshModels,
    ) -> Result<Empty, WireError> {
        use ochre_engine::model_manifest::Refresh;
        // The answer to a change is the catalog push every client gets.
        ctx.ochre.refresh_models_soon(if p.now {
            Refresh::Now
        } else {
            Refresh::OnDemand
        });
        Ok(Empty {})
    }

    pub async fn provider_status(
        ctx: &Ctx,
        p: ochre_wire::providers::StatusParams,
    ) -> Result<ochre_wire::providers::ProviderStatus, WireError> {
        Ok(ctx.ochre.provider_status(p.kind, p.refresh).await)
    }

    pub async fn provider_update_check(
        ctx: &Ctx,
        p: ochre_wire::providers::UpdateCheck,
    ) -> Result<ochre_wire::providers::UpdateFound, WireError> {
        let update = ctx
            .ochre
            .provider_update(p.kind, p.force)
            .await
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(ochre_wire::providers::UpdateFound { update })
    }

    pub async fn provider_update_run(
        ctx: &Ctx,
        p: ochre_wire::providers::UpdateRun,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .update_provider(p.kind)
            .await
            .map_err(|e| WireError::new("invalid", e))?;
        Ok(Empty {})
    }

    pub async fn auth_state(
        ctx: &Ctx,
        p: ochre_wire::auth::TargetParams,
    ) -> Result<ochre_wire::auth::AuthState, WireError> {
        let state = ctx.ochre.auth_state(&p.target);
        Ok(match ctx.is_admin() {
            true => state,
            false => crate::redact::sign_in(state),
        })
    }

    pub async fn auth_discover(
        ctx: &Ctx,
        p: ochre_wire::auth::DiscoverParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.discover_auth(&p.id, p.refresh);
        Ok(Empty {})
    }

    pub async fn auth_start(
        ctx: &Ctx,
        p: ochre_wire::auth::StartParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.start_sign_in(p.target, p.method).map_err(error)?;
        Ok(Empty {})
    }

    pub async fn auth_cancel(
        ctx: &Ctx,
        p: ochre_wire::auth::TargetParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.cancel_sign_in(&p.target);
        Ok(Empty {})
    }

    pub async fn auth_answer_link(
        ctx: &Ctx,
        p: ochre_wire::auth::AnswerLink,
    ) -> Result<Empty, WireError> {
        ctx.ochre.answer_sign_in_link(&p.target, p.accepted);
        Ok(Empty {})
    }

    pub async fn auth_sign_out(
        ctx: &Ctx,
        p: ochre_wire::auth::TargetParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.sign_out(&p.target).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn auth_submit_code(
        ctx: &Ctx,
        p: ochre_wire::auth::SubmitCode,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .submit_sign_in_code(&p.target, &p.code)
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn acp_agents_status(
        ctx: &Ctx,
        p: ochre_wire::acp_registry::StatusParams,
    ) -> Result<Vec<ochre_wire::acp_registry::AgentStatus>, WireError> {
        Ok(p.ids
            .into_iter()
            .map(|id| {
                let (ready, version, error) = ctx.ochre.acp_agent_status(&id);
                ochre_wire::acp_registry::AgentStatus {
                    id,
                    ready,
                    version,
                    error,
                }
            })
            .collect())
    }

    pub async fn acp_registry_search(
        ctx: &Ctx,
        p: ochre_wire::acp_registry::SearchParams,
    ) -> Result<Vec<ochre_wire::acp_registry::SearchResult>, WireError> {
        ctx.ochre.acp_registry_search(&p.query).await.map_err(error)
    }

    pub async fn acp_registry_add(
        ctx: &Ctx,
        p: ochre_wire::acp_registry::AddRegistry,
    ) -> Result<ochre_wire::settings::AcpAgent, WireError> {
        ctx.ochre
            .add_acp_registry_agent(&p.agent_id, p.label.as_deref(), p.distribution)
            .await
            .map_err(error)
    }

    pub async fn acp_local_add(
        ctx: &Ctx,
        p: ochre_wire::acp_registry::AddLocal,
    ) -> Result<ochre_wire::settings::AcpAgent, WireError> {
        ctx.ochre
            .add_local_acp_agent(&p.label, &p.command, p.args)
            .map_err(error)
    }

    pub async fn acp_agent_remove(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        ctx.ochre.remove_acp_agent(&p.id).await.map_err(error)?;
        Ok(Empty {})
    }

    pub async fn acp_sessions(
        ctx: &Ctx,
        p: ochre_wire::acp_sessions::ListParams,
    ) -> Result<ochre_wire::acp_sessions::SessionPage, WireError> {
        ctx.ochre
            .acp_sessions(&p.id, &p.project, p.cursor)
            .await
            .map_err(error)
    }

    pub async fn acp_session_import(
        ctx: &Ctx,
        p: ochre_wire::acp_sessions::ImportParams,
    ) -> Result<ochre_wire::acp_sessions::Imported, WireError> {
        let (thread_id, imported) = ctx
            .ochre
            .import_acp_session(&p.id, &p.project, &p.session)
            .await
            .map_err(error)?;
        Ok(ochre_wire::acp_sessions::Imported {
            thread_id,
            imported,
        })
    }

    pub async fn acp_session_delete(
        ctx: &Ctx,
        p: ochre_wire::acp_sessions::DeleteParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .delete_acp_session(&p.id, &p.project, &p.session_id)
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn antigravity_install(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::antigravity::InstallState, WireError> {
        Ok(ctx.ochre.antigravity_install())
    }

    pub async fn antigravity_release_check(
        ctx: &Ctx,
        p: ochre_wire::antigravity::ReleaseCheck,
    ) -> Result<Empty, WireError> {
        ctx.ochre.check_antigravity_release(p.force).await;
        Ok(Empty {})
    }

    pub async fn antigravity_install_run(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        ctx.ochre.install_antigravity().map_err(error)?;
        Ok(Empty {})
    }

    pub async fn antigravity_install_cancel(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        ctx.ochre.cancel_antigravity_install();
        Ok(Empty {})
    }

    pub async fn antigravity_remove(ctx: &Ctx, _: Empty) -> Result<Empty, WireError> {
        ctx.ochre
            .remove_antigravity_runtime()
            .await
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn antigravity_api_key(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::antigravity::ApiKey, WireError> {
        Ok(ochre_wire::antigravity::ApiKey {
            key: ctx.ochre.antigravity_api_key(),
        })
    }

    pub async fn antigravity_api_key_set(
        ctx: &Ctx,
        p: ochre_wire::antigravity::ApiKey,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .set_antigravity_api_key(p.key.as_deref())
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn tools_list(
        ctx: &Ctx,
        p: ochre_wire::tools::ToolsListParams,
    ) -> Result<ochre_wire::tools::ToolsListed, WireError> {
        let listed = ochre_wire::tools::ToolsListed::new(
            ctx.ochre
                .tools_list(p.thread_id.as_ref(), p.project_id.as_ref()),
        );
        Ok(match ctx.is_admin() {
            true => listed,
            false => crate::redact::tools(listed),
        })
    }

    pub async fn mcp_server_save(
        ctx: &Ctx,
        p: ochre_wire::tools::SaveServer,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .mcp_server_save(
                p.project_id.as_ref(),
                p.previous.as_deref(),
                &p.name,
                p.server.as_ref(),
                p.typed_secrets,
            )
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn text_generator_models(
        ctx: &Ctx,
        p: ochre_wire::text_generators::ListModels,
    ) -> Result<ochre_wire::text_generators::ModelIds, WireError> {
        // The saved key goes only where it was saved for, whoever asks.
        let saved_for = |id: &&str| {
            let at = |url: &str| url.trim().trim_end_matches('/').to_owned();
            ctx.ochre
                .settings()
                .text_generators
                .iter()
                .any(|g| g.id == *id && g.kind == p.kind && at(&g.base_url) == at(&p.base_url))
        };
        let key = p.key.clone().filter(|k| !k.trim().is_empty()).or_else(|| {
            p.id.as_deref()
                .filter(saved_for)
                .and_then(|id| ctx.ochre.text_generator_key(id))
        });
        let (kind, base_url) = (p.kind, p.base_url);
        let models = tokio::task::spawn_blocking(move || {
            ochre_engine::text_generators::list_models(kind, &base_url, key.as_deref())
        })
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .map_err(|e| WireError::new("invalid", e))?;
        Ok(ochre_wire::text_generators::ModelIds { models })
    }

    pub async fn text_generator_save(
        ctx: &Ctx,
        p: ochre_wire::text_generators::SaveGenerator,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .save_text_generator(p.generator, p.key)
            .map_err(error)?;
        Ok(Empty {})
    }

    pub async fn text_generator_remove(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        ctx.ochre.remove_text_generator(&p.id).map_err(error)?;
        Ok(Empty {})
    }

    pub async fn browser_history(
        ctx: &Ctx,
        p: ochre_wire::projects::ProjectParams,
    ) -> Result<Vec<ochre_wire::preview::HistoryEntry>, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.browser_history(&p.project_id))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn browser_visit_record(
        ctx: &Ctx,
        p: ochre_wire::preview::VisitParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.browser_record_visit(&p.project, &p.url);
        Ok(Empty {})
    }

    pub async fn browser_title_record(
        ctx: &Ctx,
        p: ochre_wire::preview::TitleParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .browser_record_title(&p.project, &p.url, &p.title, p.only_if_untitled);
        Ok(Empty {})
    }

    pub async fn browser_history_remove(
        ctx: &Ctx,
        p: ochre_wire::preview::VisitParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.browser_remove_history_url(&p.project, &p.url);
        Ok(Empty {})
    }

    pub async fn preview_server_urls_set(
        ctx: &Ctx,
        p: ochre_wire::preview::ServerUrls,
    ) -> Result<Empty, WireError> {
        ctx.ochre.set_preview_server_urls(&p.urls);
        Ok(Empty {})
    }

    pub async fn recording_theme_set(
        ctx: &Ctx,
        p: ochre_wire::preview::RecordingColors,
    ) -> Result<Empty, WireError> {
        ctx.ochre.set_recording_theme(p.primary, p.background);
        Ok(Empty {})
    }

    pub async fn preview_tabs(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<ochre_wire::preview::TabsView, WireError> {
        Ok(ctx.ochre.preview_view())
    }

    pub async fn preview_open(
        ctx: &Ctx,
        p: ochre_wire::preview::OpenParams,
    ) -> Result<ochre_wire::preview::PreviewTab, WireError> {
        ctx.ochre
            .preview_open_in(&p.thread, p.input.as_deref(), p.profile.as_deref())
            .map_err(|e| WireError::new("preview-url", e.to_string()))
    }

    pub async fn preview_close(
        ctx: &Ctx,
        p: ochre_wire::preview::CloseParams,
    ) -> Result<ochre_wire::preview::Closed, WireError> {
        Ok(ochre_wire::preview::Closed {
            tabs: ctx.ochre.preview_close(&p.thread, p.tab.as_deref()),
        })
    }

    pub async fn preview_report(
        ctx: &Ctx,
        p: ochre_wire::preview::ReportParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.preview_report(&p.thread, &p.tab, p.report);
        Ok(Empty {})
    }

    pub async fn preview_adjust(
        ctx: &Ctx,
        p: ochre_wire::preview::AdjustParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .preview_adjust(&p.thread, &p.tab, |tab| p.patch.apply(tab));
        Ok(Empty {})
    }

    pub async fn preview_favicon_set(
        ctx: &Ctx,
        p: ochre_wire::preview::FaviconParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.preview_set_favicon(&p.thread, &p.tab, &p.favicon);
        Ok(Empty {})
    }

    pub async fn preview_human_input(
        ctx: &Ctx,
        p: ochre_wire::preview::TabParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre.preview_human_input(&p.thread, &p.tab);
        Ok(Empty {})
    }

    pub async fn preview_screenshot(
        ctx: &Ctx,
        p: ochre_wire::preview::TabParams,
    ) -> Result<ochre_wire::recording::Artifact, WireError> {
        ctx.ochre
            .preview_screenshot(&p.thread, &p.tab)
            .await
            .map_err(|e| WireError::new("browser", e))
    }

    pub async fn preview_recording_start(
        ctx: &Ctx,
        p: ochre_wire::preview::TabParams,
    ) -> Result<ochre_wire::recording::Started, WireError> {
        ctx.ochre
            .preview_recording_start(&p.thread, &p.tab)
            .await
            .map(|since| ochre_wire::recording::Started { since })
            .map_err(|e| WireError::new("browser", e))
    }

    pub async fn preview_recording_stop(
        ctx: &Ctx,
        p: ochre_wire::recording::StopParams,
    ) -> Result<ochre_wire::recording::Artifact, WireError> {
        ctx.ochre
            .preview_recording_stop(&p.tab)
            .await
            .map_err(|e| WireError::new("browser", e))
    }

    fn picture(
        snapshot: ochre_engine::html_render::snapshot::Snapshot,
    ) -> ochre_wire::html_render::snapshot::Picture {
        ochre_wire::html_render::snapshot::Picture {
            file: snapshot
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            content_height: snapshot.content_height,
        }
    }

    pub async fn html_snapshot(
        ctx: &Ctx,
        p: ochre_wire::html_render::snapshot::SnapshotParams,
    ) -> Result<ochre_wire::html_render::snapshot::Picture, WireError> {
        ctx.ochre
            .html_snapshot(&p.attachment_id, p.width, p.scale, &p.theme)
            .await
            .map(picture)
            .map_err(|e| WireError::new("html", e))
    }

    pub async fn html_document(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::DocumentParams,
    ) -> Result<ochre_wire::mcp_app::DocumentText, WireError> {
        let file = ctx
            .ochre
            .html_render_file(&p.attachment_id)
            .ok_or_else(|| WireError::new("invalid", "The page has no valid name."))?;
        tokio::task::spawn_blocking(move || std::fs::read_to_string(file))
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))?
            .map(|html| ochre_wire::mcp_app::DocumentText { html })
            .map_err(|_| WireError::new(ochre_wire::workspace::MISSING, "The page is missing."))
    }

    pub async fn mcp_app_snapshot(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::SnapshotParams,
    ) -> Result<ochre_wire::html_render::snapshot::Picture, WireError> {
        ctx.ochre
            .mcp_app_snapshot(&p.thread, &p.item_id, p.width, p.scale, &p.theme)
            .await
            .map(picture)
            .map_err(|e| WireError::new("html", e))
    }

    pub async fn mcp_app_call(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::ItemParams,
    ) -> Result<Option<ochre_wire::mcp_app::AppCall>, WireError> {
        Ok(ctx.ochre.mcp_app_call(&p.item_id))
    }

    pub async fn mcp_app_tool_info(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::ToolInfoParams,
    ) -> Result<ochre_wire::mcp_app::ToolInfo, WireError> {
        ctx.ochre
            .mcp_app_tool_info(&p.thread, &p.item_id, &p.name)
            .await
            .map_err(|e| WireError::new("mcp-app", e.to_string()))
    }

    pub async fn mcp_app_call_tool(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::CallToolParams,
    ) -> Result<ochre_wire::mcp_app::AppAnswer, WireError> {
        ctx.ochre
            .mcp_app_call_tool(&p.thread, &p.item_id, &p.name, &p.arguments)
            .await
            .map(|result| ochre_wire::mcp_app::AppAnswer { result })
            .map_err(|e| WireError::new("mcp-app", e.to_string()))
    }

    pub async fn mcp_app_read_resource(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::ReadResourceParams,
    ) -> Result<ochre_wire::mcp_app::AppAnswer, WireError> {
        ctx.ochre
            .mcp_app_read_resource(&p.thread, &p.item_id, &p.uri)
            .await
            .map(|result| ochre_wire::mcp_app::AppAnswer { result })
            .map_err(|e| WireError::new("mcp-app", e.to_string()))
    }

    pub async fn mcp_app_model_context(
        ctx: &Ctx,
        p: ochre_wire::mcp_app::ModelContextParams,
    ) -> Result<Empty, WireError> {
        ctx.ochre
            .mcp_app_update_model_context(
                &p.thread,
                &p.item_id,
                p.content.as_deref(),
                p.structured.as_ref(),
            )
            .map(|()| Empty {})
            .map_err(|e| WireError::new("mcp-app", e.to_string()))
    }

    pub async fn host_claim(
        ctx: &Ctx,
        p: ochre_wire::host_jobs::RoleParams,
    ) -> Result<Empty, WireError> {
        ctx.claims.claim(p);
        Ok(Empty {})
    }

    pub async fn host_release(
        ctx: &Ctx,
        p: ochre_wire::host_jobs::RoleParams,
    ) -> Result<Empty, WireError> {
        ctx.claims.release(p.role);
        Ok(Empty {})
    }

    fn claimant(ctx: &Ctx) -> Result<std::sync::Arc<crate::relay::Relay>, WireError> {
        ctx.claims
            .relay()
            .ok_or_else(|| WireError::new("forbidden", "This session claimed no role."))
    }

    pub async fn host_result(
        ctx: &Ctx,
        p: ochre_wire::host_jobs::JobResult,
    ) -> Result<Empty, WireError> {
        claimant(ctx)?.answer(p);
        Ok(Empty {})
    }

    pub async fn host_event(
        ctx: &Ctx,
        p: ochre_wire::host_jobs::LinkEvent,
    ) -> Result<Empty, WireError> {
        claimant(ctx)?.event(p);
        Ok(Empty {})
    }

    pub async fn host_shown(
        ctx: &Ctx,
        p: ochre_wire::host_jobs::Shown,
    ) -> Result<Empty, WireError> {
        claimant(ctx)?.set_shown(p);
        Ok(Empty {})
    }

    pub async fn host_proxy_note(
        ctx: &Ctx,
        p: ochre_wire::host_jobs::ProxyNote,
    ) -> Result<Empty, WireError> {
        claimant(ctx)?.note(p);
        Ok(Empty {})
    }

    pub async fn network_view(ctx: &Ctx, _: Empty) -> Result<ochre_wire::reach::View, WireError> {
        Ok(ctx.ochre.reach().view())
    }

    pub async fn network_addresses(
        ctx: &Ctx,
        _: Empty,
    ) -> Result<Vec<ochre_wire::reach::Candidate>, WireError> {
        let ochre = ctx.ochre.clone();
        tokio::task::spawn_blocking(move || ochre.reach().available_addresses())
            .await
            .map_err(|e| WireError::new("internal", e.to_string()))
    }

    pub async fn network_apply(ctx: &Ctx, p: ochre_wire::reach::Patch) -> Result<Empty, WireError> {
        ctx.ochre
            .reach()
            .apply(p)
            .map_err(|message| WireError::new("invalid", message))?;
        Ok(Empty {})
    }

    pub async fn access_list(ctx: &Ctx, _: Empty) -> Result<AccessList, WireError> {
        Ok(ctx.ochre.access().list(now_ms()))
    }

    pub async fn access_create_grant(
        ctx: &Ctx,
        p: CreateGrantParams,
    ) -> Result<CreatedGrant, WireError> {
        ctx.ochre
            .access()
            .create_grant(now_ms(), &ctx.scopes, p.label, &p.scopes)
            .map_err(access_error)
    }

    pub async fn access_revoke_session(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        ctx.ochre
            .access()
            .revoke_session(now_ms(), &p.id)
            .map_err(access_error)?;
        Ok(Empty {})
    }

    pub async fn access_revoke_grant(ctx: &Ctx, p: IdParams) -> Result<Empty, WireError> {
        ctx.ochre
            .access()
            .revoke_grant(now_ms(), &p.id)
            .map_err(access_error)?;
        Ok(Empty {})
    }

    pub async fn access_revoke_others(ctx: &Ctx, _: Empty) -> Result<Revoked, WireError> {
        let revoked = ctx
            .ochre
            .access()
            .revoke_other_sessions(now_ms(), ctx.session_id.as_deref())
            .map_err(access_error)?;
        Ok(Revoked { revoked })
    }

    fn open(
        ctx: &Ctx,
        thread_id: &ThreadId,
        terminal_id: &str,
    ) -> Result<Arc<ochre_engine::terminal::Terminal>, WireError> {
        super::terminal_of(ctx, thread_id, terminal_id)
            .ok_or_else(|| WireError::new("not-found", format!("terminal {terminal_id}")))
    }
}

type Answer<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, WireError>> + Send + 'a>>;

macro_rules! define_call {
    ($($name:ident: $ty:ident($params:ty) -> $result:ty, $scope:ident;)*) => {
        /// Runs one method. The caller has checked the scope.
        pub async fn call(ctx: &Ctx, method: &str, raw: Value) -> Result<Value, WireError> {
            let answer = match method {
                $(
                    <ochre_wire::method::$ty as ochre_wire::Method>::NAME => {
                        // In a function of its own: a debug build gives this one's frame room for
                        // the futures of all methods, which took most of a 2 MB stack.
                        fn start(ctx: &Ctx, raw: Value) -> Answer<'_> {
                            Box::pin(async move { ok(handlers::$name(ctx, params(raw)?).await?) })
                        }
                        start(ctx, raw)
                    }
                )*
                other => return Err(WireError::new("unknown-method", other)),
            };
            answer.await
        }
    };
}

ochre_wire::method_table!(define_call);

fn invalid(message: String) -> WireError {
    WireError::new("invalid", message)
}

async fn spawn_blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, WireError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .map_err(invalid)
}

/// Sends a topic's data now and again each time it changes, until aborted.
async fn pump(
    topic: String,
    source: ochre_engine::feeds::Source,
    out: mpsc::Sender<ServerMessage>,
    admin: bool,
) {
    let (mut sent, mut last) = (None, tokio::time::Instant::now());
    loop {
        // Listening before the version is read, so that no change falls between the two.
        let changed = source.changed.as_ref().map(|c| c.notified());
        let mut changed = std::pin::pin!(changed);
        if let Some(changed) = changed.as_mut().as_pin_mut() {
            changed.enable();
        }
        let version = (source.version)();
        if sent != Some(version) {
            sent = Some(version);
            last = tokio::time::Instant::now();
            let mut data = (source.read)();
            if !admin {
                crate::redact::topic(&topic, &mut data);
            }
            let push = Push::Topic {
                topic: topic.clone(),
                data,
            };
            if out.send(ServerMessage::Push { push }).await.is_err() {
                return;
            }
        }
        match changed.as_pin_mut() {
            Some(changed) => {
                changed.await;
                // The first change goes out at once, and many in a row together.
                tokio::time::sleep_until(last + TOPIC_TICK).await;
            }
            None => ochre_engine::beat::next(TOPIC_TICK).await,
        }
    }
}

/// A terminal by address: a thread's, Welcome's setup shell, or a provider's login terminal
/// (for an admin, who alone starts a sign-in: the screen shows its link and code).
pub fn terminal_of(
    ctx: &Ctx,
    thread_id: &ThreadId,
    terminal_id: &str,
) -> Option<Arc<ochre_engine::terminal::Terminal>> {
    if thread_id.as_str() == AUTH_THREAD_ID {
        if !ctx.is_admin() {
            return None;
        }
        let target = ochre_wire::auth::Target::from_key(terminal_id.strip_prefix("auth:")?)?;
        return ctx.ochre.auth_terminal(&target);
    }
    ctx.ochre.terminal(thread_id, terminal_id)
}

/// Pushes this socket the terminal's whole screen now and its changes from then on.
fn request_screen(ctx: &Ctx, thread_id: &ThreadId, terminal_id: &str) {
    ctx.attached
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((thread_id.clone(), terminal_id.to_owned()));
    mark_dirty(ctx, thread_id, terminal_id);
}

/// A request changed what the terminal shows: the pump pushes it at once.
fn mark_dirty(ctx: &Ctx, thread_id: &ThreadId, terminal_id: &str) {
    let key = (thread_id.clone(), terminal_id.to_owned());
    let attached = ctx
        .attached
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key);
    if attached {
        ctx.requested
            .keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key);
        ctx.requested.wake.notify_one();
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ochre_engine::workspace::ReadError> + Send + 'static,
) -> Result<T, WireError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .map_err(|e| match e {
            ochre_engine::workspace::ReadError::Missing(path) => {
                WireError::new(ochre_wire::workspace::MISSING, path)
            }
            ochre_engine::workspace::ReadError::Changed(path) => {
                WireError::new(ochre_wire::workspace::CHANGED, path)
            }
            other => WireError::new("invalid", other.to_string()),
        })
}

/// The skills under each folder (one folder per skill with a `SKILL.md`), the first root's
/// description winning over a later one's.
pub(crate) fn read_skills(
    roots: impl IntoIterator<Item = std::path::PathBuf>,
) -> ochre_wire::host_files::Skills {
    let mut descriptions = std::collections::BTreeMap::new();
    for root in roots {
        let Ok(dirs) = std::fs::read_dir(&root) else {
            continue;
        };
        for dir in dirs.flatten() {
            let Ok(text) = std::fs::read_to_string(dir.path().join("SKILL.md")) else {
                continue;
            };
            if let Some(description) = ochre_wire::host_files::front_matter(&text, "description") {
                descriptions
                    .entry(dir.file_name().to_string_lossy().into_owned())
                    .or_insert(description);
            }
        }
    }
    ochre_wire::host_files::Skills { descriptions }
}

/// The instructions of the skill folder `name` in the first of `roots` that has it; a name that
/// is not a plain folder name finds nothing.
pub(crate) fn read_skill_text(
    roots: impl IntoIterator<Item = std::path::PathBuf>,
    name: &str,
) -> Option<String> {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.');
    if !plain {
        return None;
    }
    roots.into_iter().find_map(|root| {
        let file = root.join(name).join("SKILL.md");
        let len = usize::try_from(std::fs::metadata(&file).ok()?.len()).ok()?;
        if len > ochre_wire::host_files::SKILL_TEXT_MAX_BYTES {
            return None;
        }
        ochre_wire::host_files::skill_instructions(&std::fs::read_to_string(file).ok()?)
    })
}

/// The host's home folder.
fn host_home() -> Option<std::path::PathBuf> {
    ochre_engine::paths::user_home().map(std::path::PathBuf::from)
}

/// The folder a request names; a thread or project that does not exist (or has no folder) is
/// not found.
fn root_of(
    ochre: &Ochre,
    root: &ochre_wire::workspace::Root,
) -> Result<std::path::PathBuf, WireError> {
    resolve_root(ochre, root).ok_or_else(|| WireError::new("not-found", "No such workspace."))
}

/// The folder Git works in for a request: the one it names, or the only repository inside it.
async fn git_root_of(
    ctx: &Ctx,
    root: ochre_wire::workspace::Root,
) -> Result<std::path::PathBuf, WireError> {
    let ochre = ctx.ochre.clone();
    let found = tokio::task::spawn_blocking(move || match &root.repo {
        Some(_) => resolve_root(&ochre, &root),
        None => ochre.git_folder(root.thread.as_ref(), root.project.as_ref()),
    });
    found
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .ok_or_else(|| WireError::new("not-found", "No such workspace."))
}

/// The folder a [`Root`](ochre_wire::workspace::Root) names: a repository of a thread only when
/// the thread reaches it.
fn resolve_root(ochre: &Ochre, root: &ochre_wire::workspace::Root) -> Option<std::path::PathBuf> {
    let Some(repo) = &root.repo else {
        return ochre.workspace_root(root.thread.as_ref(), root.project.as_ref());
    };
    ochre
        .thread_repositories(root.thread.as_ref()?)
        .into_iter()
        .find(|folder| ochre_core::same_path(&folder.path, repo))
        .map(|folder| std::path::PathBuf::from(folder.path))
}
