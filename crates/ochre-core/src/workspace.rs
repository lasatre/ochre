//! Moving a thread to another workspace and recovering one whose folder is gone (T3's
//! `thread.workspace.move`, `ThreadWorkspaceService`, `t3_workspace_missing`). The engine checks
//! the folders; the rules about the thread are here.

use crate::decide::{decide, project, same_path, thread};
use crate::event::{Command, CommandError, Decision, Effect, Event};
use crate::model::*;
use crate::state::State;

/// T3's error code for a turn that could not start because its folder is gone.
pub const WORKSPACE_MISSING_CODE: &str = "t3_workspace_missing";

const MISSING_PREFIX: &str =
    "This thread's workspace folder no longer exists or is not a directory: ";
/// The end of the message in older T3 histories, which can be imported.
const MISSING_LEGACY_SUFFIX: &str = ". Restore the folder at this path before retrying.";

pub const FINISH_FIRST: &str = "Finish or stop the thread's current work before moving it.";
pub const SIDE_CHAT_STAYS: &str = "Side chats cannot change projects.";
pub const PROJECT_FOLDER_AVAILABLE: &str =
    "The project directory is available. Reopen the thread and try again.";

/// The message a turn fails with when its folder is gone.
pub fn missing_workspace_message(cwd: &str) -> String {
    format!("{MISSING_PREFIX}{cwd}")
}

/// The folder a failure message says is gone.
pub fn missing_workspace_path(message: &str) -> Option<&str> {
    let cwd = message.strip_prefix(MISSING_PREFIX)?;
    Some(cwd.strip_suffix(MISSING_LEGACY_SUFFIX).unwrap_or(cwd))
}

/// The turn that found the thread's folder gone, and the folder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissingWorkspace<'s> {
    pub turn: &'s Turn,
    pub path: &'s str,
}

impl State {
    /// The newest turn that was handed to the provider (queued messages are not runs yet).
    pub fn last_run(&self, thread_id: &ThreadId) -> Option<&Turn> {
        self.turns_of(thread_id)
            .filter(|t| !t.waiting)
            .max_by_key(|t| (t.created_at, &t.id))
    }

    /// The thread's last turn failed because its folder was gone, wherever it works now. The
    /// provider never saw that turn's message, so resuming the thread sends it.
    pub fn unsent_turn(&self, thread_id: &ThreadId) -> Option<MissingWorkspace<'_>> {
        let turn = self.last_run(thread_id)?;
        match &turn.status {
            TurnStatus::Failed { message } if turn.started_at.is_none() => {
                missing_workspace_path(message).map(|path| MissingWorkspace { turn, path })
            }
            _ => None,
        }
    }

    /// [`Self::unsent_turn`] while the thread still works in the folder that was gone: sending
    /// is paused until the folder is back or the thread has another one.
    pub fn missing_workspace(&self, thread_id: &ThreadId) -> Option<MissingWorkspace<'_>> {
        let cwd = self.thread_cwd(thread_id)?;
        self.unsent_turn(thread_id)
            .filter(|m| same_path(m.path, &cwd))
    }
}

/// Why the thread may not change its workspace now; `project_changes` for a move that leaves its
/// project. The engine asks before it makes any folder.
pub fn check_move(
    state: &State,
    thread_id: &ThreadId,
    project_changes: bool,
) -> Result<(), CommandError> {
    let t = thread(state, thread_id)?;
    let refuse = |why: &str| Err(CommandError::Conflict(why.to_owned()));
    if t.side_chat.is_some() && project_changes {
        return refuse(SIDE_CHAT_STAYS);
    }
    if t.archived || t.delegated_from.is_some() || t.provider_subagent.is_some() {
        return refuse("Only active threads outside a subagent session can change workspace.");
    }
    if state.has_unfinished_work(thread_id) {
        return refuse(FINISH_FIRST);
    }
    Ok(())
}

pub(crate) struct Move<'a> {
    pub thread_id: &'a ThreadId,
    pub project_id: &'a ProjectId,
    pub worktree: Option<&'a WorktreeRef>,
    pub expected_project_id: &'a ProjectId,
    pub expected_worktree: Option<&'a str>,
}

pub(crate) fn move_thread(
    state: &State,
    to: Move<'_>,
    now: Millis,
    d: &mut Decision,
) -> Result<(), CommandError> {
    let mut t = thread(state, to.thread_id)?.clone();
    if &t.project_id != to.expected_project_id
        || t.worktree.as_ref().map(|w| w.path.as_str()) != to.expected_worktree
    {
        return Err(CommandError::Conflict(
            "The thread's workspace changed. Try again.".into(),
        ));
    }
    check_move(state, to.thread_id, &t.project_id != to.project_id)?;
    let Some(target) = state
        .projects
        .get(to.project_id)
        .filter(|p| p.archived_at.is_none())
    else {
        return Err(CommandError::Conflict(
            "The destination project is unavailable.".into(),
        ));
    };
    let cwd = to.worktree.map_or(&target.root, |w| &w.path);
    if let Some(old) = state.thread_cwd(to.thread_id)
        && !same_path(&old, cwd)
    {
        // The snapshots so far are of the folder it leaves. One still being taken as the thread
        // moves lands on a turn marked here, so no move has to wait for it.
        let last = state.last_run(to.thread_id).map(|t| &t.id);
        for turn in state.turns_of(to.thread_id) {
            let snapped = turn.checkpoint_before.is_some() || Some(&turn.id) == last;
            if snapped && turn.checkpoint_root.is_none() {
                let mut turn = turn.clone();
                turn.checkpoint_root = Some(old.clone());
                d.events.push(Event::TurnUpserted { turn });
            }
        }
    }
    if &t.project_id != to.project_id || t.worktree.as_ref() != to.worktree {
        t.project_id = to.project_id.clone();
        t.worktree = to.worktree.cloned();
        t.updated_at = now;
        d.events.push(Event::ThreadUpserted { thread: t });
    }
    // Even for the same folder: a live session may still run in the one that was replaced.
    d.effects.push(Effect::StopSession {
        thread_id: to.thread_id.clone(),
    });
    Ok(())
}

/// T3's "Change project folder": the project of a thread whose project folder is gone gets
/// another one, and every thread that works in it follows.
pub(crate) fn repair_project(
    state: &State,
    project_id: &ProjectId,
    thread_id: &ThreadId,
    root: &str,
    expected_root: &str,
    now: Millis,
) -> Result<Decision, CommandError> {
    let refuse = |why: String| Err(CommandError::Conflict(why));
    check_move(state, thread_id, false)?;
    let t = thread(state, thread_id)?;
    if &t.project_id != project_id || t.worktree.is_some() {
        return refuse("This thread does not use the project directory.".into());
    }
    if project(state, project_id)?.root != expected_root {
        return refuse(PROJECT_FOLDER_AVAILABLE.into());
    }
    let rooted: Vec<&Thread> = state
        .threads_of(project_id)
        .filter(|t| {
            t.worktree.is_none() && t.delegated_from.is_none() && t.provider_subagent.is_none()
        })
        .collect();
    if let Some(busy) = rooted.iter().find(|t| state.has_unfinished_work(&t.id)) {
        return refuse(format!(
            "\"{}\" is still working in this project. Finish or stop it first.",
            busy.title
        ));
    }
    let mut d = decide(
        state,
        &Command::UpdateProject {
            project_id: project_id.clone(),
            patch: ProjectPatch {
                root: Some(root.to_owned()),
                ..Default::default()
            },
        },
        now,
    )?;
    d.effects.extend(
        rooted
            .iter()
            .filter(|t| !t.archived)
            .map(|t| Effect::StopSession {
                thread_id: t.id.clone(),
            }),
    );
    Ok(d)
}
