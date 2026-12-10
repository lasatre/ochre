//! The wire methods: each is a facade call with typed parameters. The scope each needs is in
//! [`ochre_wire::METHODS`]; `Session` checks it before this runs.

use crate::terminal;
use ochre_core::{CommandError, ThreadId};
use ochre_engine::{Ochre, OchreError};
use ochre_wire::{
    CreateGrantParams, DispatchParams, FilePathParams, IdParams, ListThreadsParams, RespondParams,
    Scopes, SendParams, TerminalOpenParams, TerminalParams, TerminalWriteParams, ThreadDiffParams,
    ThreadParams, WireError,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// Terminals a socket opened or read, whose output it is pushed.
pub type Attached = Arc<Mutex<BTreeSet<(ThreadId, String)>>>;

#[derive(Clone)]
pub struct Ctx {
    pub ochre: Ochre,
    pub attached: Attached,
    pub scopes: Scopes,
    /// The paired session behind the socket; `None` for the owner.
    pub session_id: Option<String>,
}

impl Ctx {
    pub fn new(ochre: Ochre, scopes: Scopes, session_id: Option<String>) -> Self {
        Self {
            ochre,
            attached: Attached::default(),
            scopes,
            session_id,
        }
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn access_error(e: ochre_engine::access::AccessError) -> WireError {
    use ochre_engine::access::AccessError;
    match e {
        AccessError::Forbidden(m) => WireError::new("forbidden", m),
        AccessError::Invalid(m) => WireError::new("invalid", m),
        AccessError::NotFound => WireError::new("not-found", "no such session or link"),
    }
}

/// Every method [`call`] answers, for the test that keeps it level with the scope table.
#[cfg(test)]
pub const DISPATCHED: &[&str] = &[
    "ping",
    "list_threads",
    "read_thread",
    "pending_requests",
    "thread_diff",
    "terminal_read",
    "dispatch",
    "send",
    "respond_request",
    "terminal_open",
    "terminal_write",
    "terminal_resize",
    "file_list",
    "file_read",
    "access_list",
    "access_create_grant",
    "access_revoke_session",
    "access_revoke_grant",
    "access_revoke_others",
];

fn params<T: DeserializeOwned>(value: Value) -> Result<T, WireError> {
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

fn workspace(ochre: &Ochre, thread_id: &ThreadId) -> Result<std::path::PathBuf, WireError> {
    ochre
        .read(|s| s.thread_cwd(thread_id))
        .map(Into::into)
        .ok_or_else(|| WireError::new("not-found", format!("thread {thread_id}")))
}

pub async fn call(ctx: &Ctx, method: &str, raw: Value) -> Result<Value, WireError> {
    let ochre = &ctx.ochre;
    match method {
        "ping" => ok(json!({})),
        "list_threads" => {
            let p: ListThreadsParams = params(raw)?;
            ok(ochre.list_threads(None, p.include_archived))
        }
        "read_thread" => {
            let p: ThreadParams = params(raw)?;
            ochre.read_thread(&p.thread_id).map(ok).unwrap_or_else(|| {
                Err(WireError::new(
                    "not-found",
                    format!("thread {}", p.thread_id),
                ))
            })
        }
        "pending_requests" => {
            let p: Option<ThreadParams> = if raw.is_null() {
                None
            } else {
                Some(params(raw)?)
            };
            ok(ochre.pending_requests(p.as_ref().map(|p| &p.thread_id)))
        }
        "thread_diff" => {
            let p: ThreadDiffParams = params(raw)?;
            ok(ochre
                .diff_all(&p.thread_id, p.turn_id.as_ref(), p.ignore_whitespace)
                .await
                .map_err(error)?)
        }
        "dispatch" => {
            let p: DispatchParams = params(raw)?;
            ochre.dispatch(p.command).await.map_err(error)?;
            ok(json!({}))
        }
        "send" => {
            let p: SendParams = params(raw)?;
            let turn = ochre.send(&p.thread_id, &p.text).await.map_err(error)?;
            ok(json!({ "turn_id": turn }))
        }
        "respond_request" => {
            let p: RespondParams = params(raw)?;
            ochre
                .respond(&p.request_id, p.decision)
                .await
                .map_err(error)?;
            ok(json!({}))
        }
        "terminal_open" => {
            let p: TerminalOpenParams = params(raw)?;
            let term = ochre
                .open_terminal(&p.thread_id, &p.terminal_id, p.cols, p.rows)
                .map_err(error)?;
            attach(ctx, &p.thread_id, &p.terminal_id);
            ok(terminal::frame(&p.thread_id, &p.terminal_id, &term))
        }
        "terminal_read" => {
            let p: TerminalParams = params(raw)?;
            let term = ochre
                .terminal(&p.thread_id, &p.terminal_id)
                .ok_or_else(|| {
                    WireError::new("not-found", format!("terminal {}", p.terminal_id))
                })?;
            attach(ctx, &p.thread_id, &p.terminal_id);
            ok(terminal::frame(&p.thread_id, &p.terminal_id, &term))
        }
        "terminal_write" => {
            let p: TerminalWriteParams = params(raw)?;
            let term = ochre
                .terminal(&p.thread_id, &p.terminal_id)
                .ok_or_else(|| {
                    WireError::new("not-found", format!("terminal {}", p.terminal_id))
                })?;
            term.write(p.data.as_bytes())
                .map_err(|e| WireError::new("invalid", e.to_string()))?;
            ok(json!({}))
        }
        "terminal_resize" => {
            let p: TerminalOpenParams = params(raw)?;
            let term = ochre
                .terminal(&p.thread_id, &p.terminal_id)
                .ok_or_else(|| {
                    WireError::new("not-found", format!("terminal {}", p.terminal_id))
                })?;
            term.resize(p.cols, p.rows)
                .map_err(|e| WireError::new("invalid", e.to_string()))?;
            ok(json!({}))
        }
        "file_list" => {
            let p: FilePathParams = params(raw)?;
            let root = workspace(ochre, &p.thread_id)?;
            let entries =
                blocking(move || ochre_engine::workspace::list_dir(&root, &p.path)).await?;
            ok(entries)
        }
        "file_read" => {
            let p: FilePathParams = params(raw)?;
            let root = workspace(ochre, &p.thread_id)?;
            let file = blocking(move || ochre_engine::workspace::read_file(&root, &p.path)).await?;
            ok(file)
        }
        "access_list" => ok(ochre.access().list(now_ms())),
        "access_create_grant" => {
            let p: CreateGrantParams = params(raw)?;
            let created = ochre
                .access()
                .create_grant(now_ms(), &ctx.scopes, p.label, &p.scopes)
                .map_err(access_error)?;
            ok(created)
        }
        "access_revoke_session" => {
            let p: IdParams = params(raw)?;
            ochre
                .access()
                .revoke_session(now_ms(), &p.id)
                .map_err(access_error)?;
            ok(json!({}))
        }
        "access_revoke_grant" => {
            let p: IdParams = params(raw)?;
            ochre
                .access()
                .revoke_grant(now_ms(), &p.id)
                .map_err(access_error)?;
            ok(json!({}))
        }
        "access_revoke_others" => {
            let ended = ochre
                .access()
                .revoke_other_sessions(now_ms(), ctx.session_id.as_deref());
            ok(json!({ "revoked": ended }))
        }
        other => Err(WireError::new("unknown-method", other)),
    }
}

fn attach(ctx: &Ctx, thread_id: &ThreadId, terminal_id: &str) {
    ctx.attached
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((thread_id.clone(), terminal_id.to_owned()));
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ochre_engine::workspace::ReadError> + Send + 'static,
) -> Result<T, WireError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
        .map_err(|e| WireError::new("invalid", e.to_string()))
}
