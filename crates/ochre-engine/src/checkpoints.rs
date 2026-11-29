//! Turn checkpoints on top of `ochre-git` (ADR-014). A folder that is not a git repository
//! simply has no checkpoints.

use ochre_core::{CheckpointPhase, CheckpointRef, ThreadId, TurnId};
use std::path::{Path, PathBuf};

fn ref_name(thread: &ThreadId, turn: &TurnId, phase: CheckpointPhase) -> String {
    let phase = match phase {
        CheckpointPhase::Before => "before",
        CheckpointPhase::After => "after",
    };
    ochre_git::checkpoint_ref(thread.as_str(), &format!("{turn}-{phase}"))
}

/// Snapshots the workspace; `None` when it is not a repository or git fails (logged).
pub async fn capture(
    cwd: &Path,
    thread: &ThreadId,
    turn: &TurnId,
    phase: CheckpointPhase,
) -> Option<CheckpointRef> {
    let cwd = cwd.to_path_buf();
    let name = ref_name(thread, turn, phase);
    let result = tokio::task::spawn_blocking(move || {
        if !ochre_git::is_repo(&cwd) {
            return None;
        }
        match ochre_git::capture(&cwd, &name) {
            Ok(c) => Some(CheckpointRef {
                ref_name: c.ref_name,
                commit: c.commit,
                tree: c.tree,
            }),
            Err(e) => {
                tracing::warn!(error = %e, workspace = %cwd.display(), "checkpoint capture failed");
                None
            }
        }
    })
    .await;
    result.ok().flatten()
}

pub fn to_git(c: &CheckpointRef) -> ochre_git::Checkpoint {
    ochre_git::Checkpoint {
        ref_name: c.ref_name.clone(),
        commit: c.commit.clone(),
        tree: c.tree.clone(),
    }
}

pub async fn delete(root: String, thread: ThreadId) {
    let root = PathBuf::from(root);
    let _ = tokio::task::spawn_blocking(move || {
        if ochre_git::is_repo(&root)
            && let Err(e) =
                ochre_git::delete_refs(&root, &format!("refs/ochre/checkpoints/{thread}/"))
        {
            tracing::warn!(error = %e, "deleting checkpoint refs failed");
        }
    })
    .await;
}
