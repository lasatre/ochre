//! T3's `ThreadWorkspaceService.moveWorkspace` and its recovery of a thread whose folder is
//! gone. Core decides whether the thread may move; the folders are looked at here.

use super::{Ochre, OchreError, strip_verbatim};
use ochre_core::workspace::{PROJECT_FOLDER_AVAILABLE, check_move};
use ochre_core::{Command, CommandError, ProjectId, Thread, ThreadId, WorktreeRef};
use ochre_wire::threads::{MovedWorkspace, WorkspaceCheck, WorkspaceTarget};
use std::path::{Path, PathBuf};

/// Whether `path` is a folder. Only "there is no such thing" counts as missing: a drive that is
/// not ready or a folder that may not be read says nothing.
fn folder_state(path: &str) -> std::io::Result<bool> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The folder is gone, or is not a folder.
pub(crate) fn is_missing(path: &str) -> bool {
    matches!(folder_state(path), Ok(false))
}

fn refuse(why: impl Into<String>) -> OchreError {
    CommandError::Conflict(why.into()).into()
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, OchreError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| std::io::Error::other(e.to_string()).into())
}

/// A typed folder: `~` expanded, absolute.
fn absolute(path: &str) -> Result<PathBuf, OchreError> {
    let path = crate::paths::expand_home(path.trim());
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(refuse("Enter an absolute path on the thread's machine."))
    }
}

fn real_folder(path: &Path) -> Option<String> {
    let real = std::fs::canonicalize(path).ok()?;
    real.is_dir().then(|| strip_verbatim(&real))
}

/// A thread's folder that Ochre made no worktree in.
fn plain_folder(path: String) -> WorktreeRef {
    WorktreeRef {
        path,
        ..Default::default()
    }
}

impl Ochre {
    /// Whether the folder the thread works in is there ("Check again"), and what the warning
    /// about a missing one may offer.
    pub async fn check_thread_workspace(
        &self,
        thread_id: &ThreadId,
    ) -> Result<WorkspaceCheck, OchreError> {
        let (thread, path) = self.thread_and_folder(thread_id)?;
        let scratch = self.is_scratch_project_off_thread(&thread.project_id).await;
        let looked = path.clone();
        Ok(WorkspaceCheck {
            missing: off_thread(move || is_missing(&looked)).await?,
            path,
            change_project: thread.worktree.is_none() && !scratch,
            can_move: !thread.archived
                && thread.delegated_from.is_none()
                && thread.provider_subagent.is_none(),
            can_leave_project: thread.side_chat.is_none(),
        })
    }

    fn thread_and_folder(&self, thread_id: &ThreadId) -> Result<(Thread, String), OchreError> {
        self.read(|s| Some((s.threads.get(thread_id)?.clone(), s.thread_cwd(thread_id)?)))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")).into())
    }

    /// Moves a thread to another project, to a folder of its own, or gives its project another
    /// folder. The conversation and the thread's link stay; files stay where they are; the next
    /// message runs in the new folder.
    pub async fn move_thread_workspace(
        &self,
        thread_id: &ThreadId,
        target: WorkspaceTarget,
    ) -> Result<MovedWorkspace, OchreError> {
        let (thread, _) = self.thread_and_folder(thread_id)?;
        let leaves = matches!(
            target,
            WorkspaceTarget::Project { .. } | WorkspaceTarget::Scratch
        );
        if thread.side_chat.is_some() && leaves {
            return Err(refuse(ochre_core::workspace::SIDE_CHAT_STAYS));
        }
        // Before a folder is made for it.
        self.read(|s| check_move(s, thread_id, false))?;
        let project_id = match &target {
            WorkspaceTarget::Scratch => self.ensure_scratch_project().await?,
            WorkspaceTarget::Project { project_id } => project_id.clone(),
            _ => thread.project_id.clone(),
        };
        let Some(project) = self.read(|s| {
            s.projects
                .get(&project_id)
                .filter(|p| p.archived_at.is_none())
                .cloned()
        }) else {
            return Err(refuse("The destination project is unavailable."));
        };
        let scratch = self.is_scratch_project_off_thread(&project_id).await;
        let worktree = match target {
            WorkspaceTarget::ProjectDirectory { path } => {
                if scratch || thread.worktree.is_some() {
                    return Err(refuse("This thread does not use the project directory."));
                }
                return self
                    .repair_project_folder(thread_id, project_id, project.root, path)
                    .await;
            }
            WorkspaceTarget::Directory { path } => {
                let folder = absolute(&path)?;
                let shown = folder.display().to_string();
                let real = off_thread(move || real_folder(&folder)).await?;
                Some(plain_folder(real.ok_or_else(|| {
                    refuse(format!("The destination directory is unavailable: {shown}"))
                })?))
            }
            _ if scratch => Some(self.scratch_workspace(&thread, &project_id).await?),
            _ => None,
        };
        let cwd = worktree
            .as_ref()
            .map_or_else(|| project.root.clone(), |w| w.path.clone());
        let looked = cwd.clone();
        if off_thread(move || is_missing(&looked)).await? {
            return Err(refuse(format!(
                "The destination directory is unavailable: {cwd}"
            )));
        }
        self.dispatch(Command::MoveThreadWorkspace {
            thread_id: thread_id.clone(),
            project_id: project_id.clone(),
            worktree,
            expected_project_id: thread.project_id,
            expected_worktree: thread.worktree.map(|w| w.path),
        })
        .await?;
        self.move_thread_tasks(std::slice::from_ref(thread_id), &project_id);
        Ok(MovedWorkspace { project_id, cwd })
    }

    /// The No project folder the thread already has, or a new empty one.
    async fn scratch_workspace(
        &self,
        thread: &Thread,
        scratch: &ProjectId,
    ) -> Result<WorktreeRef, OchreError> {
        if &thread.project_id == scratch
            && let Some(own) = &thread.worktree
        {
            let path = own.path.clone();
            match off_thread(move || folder_state(&path)).await? {
                Ok(true) => return Ok(own.clone()),
                Ok(false) => {}
                Err(_) => {
                    return Err(refuse(format!(
                        "Could not check the thread's folder: {}",
                        own.path
                    )));
                }
            }
        }
        let (ochre, project, id, text) = (
            self.clone(),
            scratch.clone(),
            thread.id.clone(),
            thread.title.clone(),
        );
        let folder =
            off_thread(move || ochre.scratch_folder_for_thread(&project, &id, &text)).await??;
        folder
            .map(|f| plain_folder(f.to_string_lossy().into_owned()))
            .ok_or_else(|| refuse("Could not create a No project folder."))
    }

    async fn repair_project_folder(
        &self,
        thread_id: &ThreadId,
        project_id: ProjectId,
        old: String,
        path: String,
    ) -> Result<MovedWorkspace, OchreError> {
        let folder = absolute(&path)?;
        let (looked, shown) = (old.clone(), folder.display().to_string());
        let (state, exists, real) =
            off_thread(move || (folder_state(&looked), folder.exists(), real_folder(&folder)))
                .await?;
        match state {
            Ok(false) => {}
            Ok(true) => return Err(refuse(PROJECT_FOLDER_AVAILABLE)),
            Err(_) => {
                return Err(refuse(format!(
                    "Could not check the project directory: {old}"
                )));
            }
        }
        let root = real.ok_or_else(|| {
            refuse(if exists {
                format!("Workspace root is not a directory: {shown}")
            } else {
                format!("Workspace root does not exist: {shown}")
            })
        })?;
        self.dispatch(Command::RepairProjectRoot {
            project_id: project_id.clone(),
            thread_id: thread_id.clone(),
            root: root.clone(),
            expected_root: old,
        })
        .await?;
        Ok(MovedWorkspace {
            project_id,
            cwd: root,
        })
    }
}
