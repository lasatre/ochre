//! T3's `t3_worktree_handoff` (`WorktreeMcpService.ts`): an agent moves its own thread into a
//! new git worktree on a new branch. The worktree is made at once; the move itself waits for the
//! agent's turn to end, because a thread cannot change folders while a turn runs (ADR-019). The
//! optional continuation prompt then starts the next turn there.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use ochre_core::{Command, PermissionMode, ThreadId, WorktreeRef};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::{NewWorktree, Ochre};

const MAX_CONTINUATION: usize = 120_000;
const MOVE_DEADLINE: Duration = Duration::from_secs(60 * 60);

/// What the agent asked for.
#[derive(Clone, Debug, Default)]
pub struct HandoffInput {
    pub branch: String,
    pub base_ref: Option<String>,
    pub start_from_origin: Option<bool>,
    pub run_setup_script: Option<bool>,
    pub continuation_prompt: Option<String>,
}

/// Threads with a handoff under way, so two calls cannot make two worktrees and orphan one.
fn in_flight() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

struct Claim(String);

impl Drop for Claim {
    fn drop(&mut self) {
        in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

impl Ochre {
    /// Creates the worktree and schedules the thread's move into it. The error text starts with
    /// T3's failure code (`already_in_worktree`, `handoff_in_progress`, `invalid_request`,
    /// `operation_failed`).
    pub async fn worktree_handoff(
        &self,
        thread_id: &ThreadId,
        input: HandoffInput,
    ) -> Result<Value, String> {
        let branch = input.branch.trim().to_owned();
        if branch.is_empty() || branch.starts_with('-') {
            return Err("invalid_request: `branch` must name a new branch.".into());
        }
        if input
            .continuation_prompt
            .as_ref()
            .is_some_and(|p| p.chars().count() > MAX_CONTINUATION)
        {
            return Err(format!(
                "invalid_request: `continuation_prompt` is longer than {MAX_CONTINUATION} characters."
            ));
        }
        let (project_id, current, archived, mode) = self
            .read(|s| {
                s.threads.get(thread_id).map(|t| {
                    (
                        t.project_id.clone(),
                        t.worktree.clone(),
                        t.archived,
                        t.permission_mode,
                    )
                })
            })
            .ok_or_else(|| format!("operation_failed: thread {thread_id} was not found."))?;
        if let Some(w) = current {
            return Err(format!(
                "already_in_worktree: Thread '{thread_id}' is already attached to worktree '{}'.",
                w.path
            ));
        }
        if archived {
            return Err(format!(
                "invalid_request: Thread '{thread_id}' is archived and cannot be handed off to a worktree."
            ));
        }
        {
            let mut set = in_flight().lock().unwrap_or_else(|e| e.into_inner());
            if !set.insert(thread_id.to_string()) {
                return Err(format!(
                    "handoff_in_progress: A worktree handoff is already in progress for thread '{thread_id}'."
                ));
            }
        }
        let _claim = Claim(thread_id.to_string());

        let root = self
            .read(|s| s.projects.get(&project_id).map(|p| p.root.clone()))
            .ok_or_else(|| "operation_failed: the project was not found.".to_owned())?;
        let repo = std::path::PathBuf::from(&root);
        if let Ok(existing) = ochre_git::local_branch_names(&repo)
            && existing.contains(&branch)
        {
            return Err(format!(
                "invalid_request: Branch '{branch}' already exists. Choose a different branch name, or delete the existing branch and its worktree first."
            ));
        }
        let settings = self.settings_for(&project_id);
        let start_from_origin = input
            .start_from_origin
            .unwrap_or(settings.new_worktrees_start_from_origin);
        let requested_base = input.base_ref.clone();
        let created = self
            .create_worktree(
                &project_id,
                NewWorktree {
                    base_ref: requested_base.clone(),
                    branch: Some(branch.clone()),
                    start_from_origin,
                    requested_by: Some(thread_id.clone()),
                    ..Default::default()
                },
                None,
            )
            .await
            .map_err(|e| format!("operation_failed: {e}"))?;
        let default_base = ochre_git::default_base(&repo).unwrap_or_default();
        let asked_base = requested_base.unwrap_or(default_base);
        let started_from_origin = start_from_origin && created.base_ref != asked_base;

        let has_script = self.read(|s| {
            s.projects
                .get(&project_id)
                .is_some_and(|p| p.scripts.iter().any(|x| x.run_on_worktree_create))
        });
        // The agent asks, so its own mode decides whether project code may run for it.
        let full_access = mode == PermissionMode::FullAccess;
        let run_setup = input.run_setup_script.unwrap_or(true) && full_access;
        let setup_script = if !has_script {
            json!({ "status": "no-script" })
        } else if run_setup {
            json!({ "status": "started" })
        } else {
            json!({ "status": "skipped" })
        };
        let continuation = input.continuation_prompt.clone();
        let result = json!({
            "worktree_path": created.path,
            "branch": created.branch,
            "base_ref": created.base_ref,
            "started_from_origin": started_from_origin,
            "setup_script": setup_script,
            "continuation": match &continuation {
                Some(_) => json!({ "status": "scheduled", "delivery": "queued" }),
                None => json!({ "status": "skipped" }),
            },
            "note": if continuation.is_some() {
                "Handoff recorded. Moving to the worktree stops this provider session, so the move happens as soon as this turn ends; the continuation prompt then starts the next turn inside the worktree with the conversation preserved. The worktree is not removed automatically when the thread is deleted."
            } else {
                "Handoff recorded. Moving to the worktree stops this provider session, so the move happens as soon as this turn ends; the conversation continues inside the worktree when the thread receives its next message. Pass continuation_prompt to resume automatically. The worktree is not removed automatically when the thread is deleted."
            },
        });
        self.move_when_turn_ends(
            thread_id.clone(),
            created,
            run_setup && has_script,
            continuation,
        );
        Ok(result)
    }

    fn move_when_turn_ends(
        &self,
        thread_id: ThreadId,
        worktree: WorktreeRef,
        setup: bool,
        continuation: Option<String>,
    ) {
        let ochre = self.clone();
        let mut updates = self.subscribe();
        let _task = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + MOVE_DEADLINE;
            loop {
                if ochre.read(|s| s.open_turn(&thread_id).is_none()) {
                    break;
                }
                match tokio::time::timeout_at(deadline, updates.recv()).await {
                    Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                    _ => return,
                }
            }
            let moved = ochre
                .dispatch(Command::SetThreadWorktree {
                    thread_id: thread_id.clone(),
                    worktree: Some(worktree),
                })
                .await;
            if let Err(error) = moved {
                tracing::warn!(%error, "worktree handoff could not move the thread");
                return;
            }
            if setup && let Err(error) = ochre.run_setup(&thread_id, None).await {
                tracing::warn!(%error, "worktree handoff setup action failed");
            }
            if let Some(prompt) = continuation
                && let Err(error) = ochre.send(&thread_id, &prompt).await
            {
                tracing::warn!(%error, "worktree handoff could not send its continuation");
            }
        });
    }
}
