//! Projects that span several repositories, on the [`Ochre`] facade: the folders a project
//! holds, the project's layout commands and who approved them, the task folder of a worktree
//! thread and the folders a thread reaches (T3's `WorkspaceFolders`, `TaskFolders`,
//! `LayoutCommandApprovals`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ochre_core::{
    Command, CommandError, PROJECT_TRACKED_FOLDERS_MAX, PermissionMode, ProjectId, ProjectPatch,
    TaskFolder, ThreadId, TrackedFolder, WorktreeRef,
};

use super::{NewWorktree, Ochre, OchreError};
use crate::policy::Capability;
use crate::task_folders::{self, LayoutGate, LayoutKind, Who};
use crate::workspace_folders::{
    self, FolderState, ProjectFolder, Scan, clean, is_repository, is_within, real_path,
};

pub use ochre_wire::multi_repo::{LayoutCommandView, ThreadFolder, ThreadFolders};

pub use ochre_wire::threads::RewindReport;

impl Ochre {
    // ---- The folders a project holds ----------------------------------------------------------

    fn project_roots(
        &self,
        project_id: &ProjectId,
    ) -> Result<(String, String, Vec<TrackedFolder>), OchreError> {
        self.read(|s| {
            s.projects
                .get(project_id)
                .map(|p| (p.name.clone(), p.root.clone(), p.tracked_folders.clone()))
        })
        .ok_or_else(|| CommandError::NotFound(format!("project {project_id}")).into())
    }

    /// The repositories found inside the project folder, then the folders someone added, with
    /// their state on disk (T3's `workspace.listFolders`). Read from disk each time.
    pub fn project_folders(
        &self,
        project_id: &ProjectId,
    ) -> Result<Vec<ProjectFolder>, OchreError> {
        let (_, root, added) = self.project_roots(project_id)?;
        Ok(workspace_folders::list(&root, &added))
    }

    /// The repositories found inside a project folder and the added ones, as a recent look found
    /// them.
    fn project_repositories(&self, project_id: &ProjectId) -> Vec<ThreadFolder> {
        let Ok((_, root, added)) = self.project_roots(project_id) else {
            return Vec::new();
        };
        let mut folders = folders_reached(None, &root, &added);
        folders.retain(|f| f.is_git_repository);
        folders
    }

    /// The repositories a thread, or a project outside one, reaches besides the folder itself.
    pub(crate) fn repositories_at(
        &self,
        thread_id: Option<&ThreadId>,
        project_id: Option<&ProjectId>,
    ) -> Vec<ThreadFolder> {
        let mut folders = match (thread_id, project_id) {
            (Some(thread), _) => self.thread_folders(thread).folders,
            (None, Some(project)) => self.project_repositories(project),
            (None, None) => Vec::new(),
        };
        folders.retain(|f| f.is_git_repository);
        folders
    }

    /// The folder Git works in for a thread, or for a project outside one: the folder itself
    /// when it is in a repository, else the only repository it holds. With several, or none,
    /// it is the folder itself, which Git then says is no repository.
    pub fn git_folder(
        &self,
        thread_id: Option<&ThreadId>,
        project_id: Option<&ProjectId>,
    ) -> Option<PathBuf> {
        let root = self.workspace_root(thread_id, project_id)?;
        if workspace_folders::in_repository(&root) {
            return Some(root);
        }
        match self.repositories_at(thread_id, project_id).as_slice() {
            [only] => Some(only.path.clone().into()),
            _ => Some(root),
        }
    }

    /// [`Self::git_folder`], or the repository the caller names by its folder or, where only one
    /// has it, its name. Refuses one the thread or project does not reach, and, when nothing is
    /// named, a folder that leaves the choice open.
    pub fn git_folder_in(
        &self,
        thread_id: Option<&ThreadId>,
        project_id: Option<&ProjectId>,
        repository: Option<&str>,
    ) -> Result<PathBuf, OchreError> {
        let invalid = |m: String| -> OchreError { CommandError::Invalid(m).into() };
        let folder = self
            .git_folder(thread_id, project_id)
            .ok_or_else(|| invalid("give a `thread_id` or `project_id` that exists".to_owned()))?;
        let listed = || self.repositories_at(thread_id, project_id);
        let Some(named) = repository else {
            let inside = if workspace_folders::in_repository(&folder) {
                Vec::new()
            } else {
                listed()
            };
            if inside.is_empty() {
                return Ok(folder);
            }
            return Err(invalid(format!(
                "This folder holds several repositories. Name one with `repository`: {}.",
                paths_of(&inside)
            )));
        };
        let same = |p: &str| ochre_core::same_path(p, named);
        if same(&folder.to_string_lossy()) {
            return Ok(folder);
        }
        let find = |all: &[ThreadFolder]| -> Option<PathBuf> {
            named_in(all, named).map(|f| f.path.clone().into())
        };
        let mut all = listed();
        if let Some(found) = find(&all) {
            return Ok(found);
        }
        // One made a moment ago.
        self.look_again(thread_id, project_id);
        all = listed();
        find(&all).ok_or_else(|| {
            invalid(if all.is_empty() {
                format!("\"{named}\" is not a repository of this folder.")
            } else {
                format!(
                    "\"{named}\" is not one of the repositories here: {}.",
                    paths_of(&all)
                )
            })
        })
    }

    /// Looks for the project's repositories now, so the next recent answer is a new one.
    pub(crate) fn look_again(&self, thread_id: Option<&ThreadId>, project_id: Option<&ProjectId>) {
        let project = match thread_id {
            Some(t) => self.read(|s| s.threads.get(t).map(|t| t.project_id.clone())),
            None => project_id.cloned(),
        };
        if let Some(Ok((_, root, added))) = project.map(|p| self.project_roots(&p)) {
            workspace_folders::project_folders(&root, &added);
        }
    }

    /// The record of the thread whose worktree is `path`, or whose task folder holds the
    /// checkout `path`: another thread can work there only with that record.
    pub(crate) fn task_folder_at(&self, path: &str) -> Option<WorktreeRef> {
        self.read(|s| {
            s.threads
                .values()
                .filter_map(|t| t.worktree.as_ref())
                .find(|w| {
                    w.task_folder.as_ref().is_some_and(|f| {
                        ochre_core::same_path(&w.path, path)
                            || f.repositories
                                .iter()
                                .any(|r| ochre_core::same_path(&r.worktree_path, path))
                    })
                })
                .cloned()
        })
    }

    /// Where branch actions run: the thread's folder, else the draft's existing worktree (a
    /// linked worktree of the project, checked), else the project folder; and in it the
    /// repository named, else its own, else the only one. `first` settles for the first of
    /// several, for a list that says which it read.
    pub(crate) fn ref_scope(
        &self,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        draft_worktree: Option<&str>,
        repository: Option<&str>,
        first: bool,
    ) -> Result<RefScope, OchreError> {
        let (_, project_root, added) = self.project_roots(project_id)?;
        let mut home = match thread_id {
            Some(t) => self
                .read(|s| s.threads.get(t).map(|t| t.worktree.clone()))
                .ok_or_else(|| CommandError::NotFound("project or thread".into()))?,
            None => None,
        };
        let main = self
            .git_folder(None, Some(project_id))
            .unwrap_or_else(|| project_root.clone().into());
        if let (None, Some(path)) = (thread_id, draft_worktree) {
            home = Some(match self.task_folder_at(path) {
                Some(owned) => owned,
                None if ochre_git::is_linked_worktree_of(&main, Path::new(path))
                    .unwrap_or(false) =>
                {
                    WorktreeRef {
                        path: path.to_owned(),
                        branch: String::new(),
                        base_ref: String::new(),
                        task_folder: None,
                    }
                }
                None => {
                    return Err(CommandError::Invalid(format!(
                        "{path} is not a worktree of this project"
                    ))
                    .into());
                }
            });
        }
        let folder = home.as_ref().map_or(&project_root, |w| &w.path).clone();
        let mut inside = folders_reached(home.as_ref(), &project_root, &added);
        inside.retain(|f| f.is_git_repository && !ochre_core::same_path(&f.path, &folder));
        let own = workspace_folders::in_repository(Path::new(&folder));
        let mut repositories = inside.clone();
        if own {
            repositories.insert(
                0,
                ThreadFolder {
                    name: Path::new(&folder)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| folder.clone()),
                    path: folder.clone(),
                    is_git_repository: true,
                    repository_path: None,
                },
            );
        }
        let more = home
            .as_ref()
            .and_then(|w| w.task_folder.as_ref())
            .is_some_and(|f| self.project_repositories(project_id).len() > f.repositories.len());
        let whole = |repositories| RefScope {
            more,
            root: main.clone(),
            worktree: home.as_ref().map(|w| w.path.clone().into()),
            home: home.as_ref().map(|w| w.path.clone()),
            one_of_several: false,
            repositories,
        };
        let chosen = match repository {
            Some(named) if own && ochre_core::same_path(named, &folder) => {
                return Ok(whole(repositories));
            }
            Some(named) => named_in(&inside, named).ok_or_else(|| {
                CommandError::Invalid(format!("\"{named}\" is not one of the repositories here."))
            })?,
            None if own => return Ok(whole(repositories)),
            None => match inside.as_slice() {
                [] => return Ok(whole(repositories)),
                [one] => one,
                [one, ..] if first => one,
                several => {
                    return Err(CommandError::Invalid(format!(
                        "This folder holds several repositories. Name one with `repository`: {}.",
                        paths_of(several)
                    ))
                    .into());
                }
            },
        };
        let (root, worktree) = match &chosen.repository_path {
            Some(main) => (main.into(), Some(chosen.path.clone().into())),
            None => (chosen.path.clone().into(), None),
        };
        Ok(RefScope {
            root,
            worktree,
            home: home.map(|w| w.path),
            one_of_several: own || inside.len() > 1,
            more,
            repositories,
        })
    }

    /// Whether the project spans repositories of its own besides its folder (a repository found
    /// inside it or an added one), or lays its worktree folders out itself: its worktree threads
    /// are then task folders even when the project folder is no repository.
    pub fn spans_repositories(&self, project_id: &ProjectId) -> bool {
        let Ok((_, root, added)) = self.project_roots(project_id) else {
            return false;
        };
        crate::project_file::read(Path::new(&root))
            .layout()
            .is_some()
            || workspace_folders::project_folders(&root, &added)
                .iter()
                .any(|(f, _)| is_repository(Path::new(&f.path)))
    }

    /// The repositories a new worktree thread of the project can take, as the server will plan
    /// them: tracked Git folders, not submodules, that share a root with the project folder
    /// (T3's `worktreeRepositoryChoices`). Empty for a project that tracks none.
    pub fn worktree_repository_choices(&self, project_id: &ProjectId) -> Vec<TrackedFolder> {
        let Ok((name, root, added)) = self.project_roots(project_id) else {
            return Vec::new();
        };
        match task_folders::plan(project_id, &name, &root, &added, None) {
            Ok(Some(plan)) => workspace_folders::project_folders(&root, &added)
                .into_iter()
                .map(|(f, _)| f)
                .filter(|f| {
                    plan.tracked_repositories
                        .iter()
                        .any(|t| workspace_folders_same(t, Path::new(&f.path)))
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Finds the repositories under `root` and the folders its `.code-workspace` file lists
    /// (T3's `workspace.scanFolders`).
    pub fn scan_folders(&self, root: &str) -> Result<Scan, OchreError> {
        workspace_folders::scan(root, PROJECT_TRACKED_FOLDERS_MAX)
            .map_err(|e| CommandError::Invalid(e).into())
    }

    /// The folders the project's `.code-workspace` file lists that it does not hold yet.
    pub fn suggested_folders(
        &self,
        project_id: &ProjectId,
    ) -> Result<Vec<TrackedFolder>, OchreError> {
        let (_, root, added) = self.project_roots(project_id)?;
        let Ok(scan) = workspace_folders::scan(&root, PROJECT_TRACKED_FOLDERS_MAX) else {
            return Ok(Vec::new());
        };
        let held = workspace_folders::list(&root, &added);
        Ok(workspace_folders::suggested(&held, &scan)
            .into_iter()
            .map(|f| TrackedFolder {
                path: f.path,
                name: f.name,
            })
            .collect())
    }

    /// T3's `normalizeTrackedFolders`: absolute folders that exist, outside the project folder
    /// and not around it, each once.
    fn normalize_added(
        &self,
        root: &str,
        folders: Vec<TrackedFolder>,
        known: &[TrackedFolder],
    ) -> Result<Vec<TrackedFolder>, OchreError> {
        let invalid = |m: String| -> OchreError { CommandError::Invalid(m).into() };
        let root_path = Path::new(root);
        let real_root = real_path(root_path);
        let mut out: Vec<TrackedFolder> = Vec::new();
        let mut seen = Vec::<PathBuf>::new();
        for folder in folders {
            let given = Path::new(folder.path.trim());
            if !given.is_absolute() {
                return Err(invalid(format!(
                    "Tracked folder '{}' must be an absolute path.",
                    folder.path
                )));
            }
            let path = workspace_folders::resolve(Path::new(""), &folder.path);
            let real = real_path(&path);
            if is_within(&path, root_path)
                || is_within(root_path, &path)
                || is_within(&real, &real_root)
                || is_within(&real_root, &real)
            {
                return Err(invalid(if workspace_folders_same(&path, root_path) {
                    "The project's own folder is always part of it; track other folders.".to_owned()
                } else if is_within(root_path, &path) {
                    format!(
                        "Tracked folder '{}' contains the project's own folder.",
                        path.display()
                    )
                } else {
                    format!(
                        "Tracked folder '{}' is inside the project folder; repositories there are found on their own.",
                        path.display()
                    )
                }));
            }
            if seen.iter().any(|s| workspace_folders_same(s, &real)) {
                return Err(invalid(format!(
                    "Tracked folder '{}' is listed twice.",
                    path.display()
                )));
            }
            seen.push(real);
            // Only a folder being added has to be there: one already tracked may have gone
            // missing since.
            let is_known = known
                .iter()
                .any(|k| workspace_folders_same(Path::new(&k.path), &path));
            if !is_known && !path.is_dir() {
                return Err(invalid(format!(
                    "'{}' is not a folder on this machine.",
                    path.display()
                )));
            }
            let name = folder.name.trim();
            let name = if name.is_empty() {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| clean(&path))
            } else {
                name.to_owned()
            };
            out.push(TrackedFolder {
                path: clean(&path),
                name,
            });
        }
        Ok(out)
    }

    /// Adds folders to a project on this machine (T3's `trackFolders`); one already tracked
    /// keeps its place. Removing one later never deletes files.
    pub async fn track_folders(
        &self,
        project_id: &ProjectId,
        folders: Vec<TrackedFolder>,
    ) -> Result<(), OchreError> {
        let (_, root, known) = self.project_roots(project_id)?;
        let folders = self.normalize_added(&root, folders, &known)?;
        let fresh: Vec<TrackedFolder> = folders
            .into_iter()
            .filter(|f| {
                !known
                    .iter()
                    .any(|k| workspace_folders_same(Path::new(&k.path), Path::new(&f.path)))
            })
            .collect();
        if known.len() + fresh.len() > PROJECT_TRACKED_FOLDERS_MAX {
            return Err(CommandError::Invalid(format!(
                "A project tracks at most {PROJECT_TRACKED_FOLDERS_MAX} added folders; {} were given.",
                known.len() + fresh.len()
            ))
            .into());
        }
        self.update_project(
            project_id,
            ProjectPatch {
                track_folders: fresh,
                ..Default::default()
            },
        )
        .await
    }

    /// Stops tracking added folders; the files stay.
    pub async fn untrack_folders(
        &self,
        project_id: &ProjectId,
        paths: Vec<String>,
    ) -> Result<(), OchreError> {
        self.project_roots(project_id)?;
        self.update_project(
            project_id,
            ProjectPatch {
                untrack_folders: paths,
                ..Default::default()
            },
        )
        .await
    }

    // ---- The project's own commands ------------------------------------------------------------

    /// Whether an agent's thread may have the project's own commands run: only from Full access,
    /// within the policy's ceiling.
    fn agent_in_full_access(&self, thread_id: &ThreadId) -> bool {
        self.read(|s| s.threads.get(thread_id).map(|t| t.permission_mode))
            .is_some_and(|m| {
                m == PermissionMode::FullAccess
                    && self.managed_policy().permission_denial(m).is_none()
            })
    }

    /// The gate for the project's layout commands. `requested_by` is the agent thread that asked
    /// for the worktree: its modes are read again each time a command's turn comes.
    pub(crate) fn layout_gate(
        &self,
        project_id: &ProjectId,
        requested_by: Option<ThreadId>,
    ) -> LayoutGate {
        let (who_ochre, policy_ochre) = (self.clone(), self.clone());
        LayoutGate {
            home: self.inner.config.home.clone(),
            project_id: project_id.clone(),
            who: Arc::new(move || match &requested_by {
                None => Who::Permitted,
                Some(thread) if who_ochre.agent_in_full_access(thread) => Who::Permitted,
                Some(_) => Who::AgentBelowFullAccess,
            }),
            policy_denial: Arc::new(move || {
                policy_ochre
                    .managed_policy()
                    .capability_denial(Capability::WorktreeLayoutCommands)
            }),
            full_access_off: self
                .managed_policy()
                .permission_denial(PermissionMode::FullAccess),
        }
    }

    /// The project's layout commands as its `t3.json` holds them now, and whether each is
    /// approved (T3's `workspace.layoutCommands`).
    pub fn layout_commands(
        &self,
        project_id: &ProjectId,
    ) -> Result<Vec<LayoutCommandView>, OchreError> {
        let (_, root, _) = self.project_roots(project_id)?;
        let file = crate::project_file::read(Path::new(&root));
        let home = &self.inner.config.home;
        Ok(file
            .layout()
            .into_iter()
            .flat_map(|l| {
                [
                    Some((LayoutKind::Create, l.create.clone())),
                    l.remove.clone().map(|r| (LayoutKind::Remove, r)),
                ]
            })
            .flatten()
            .map(|(kind, command)| LayoutCommandView {
                approved: task_folders::approvals::is_approved(
                    home,
                    project_id.as_str(),
                    kind,
                    &command,
                ),
                kind,
                command,
            })
            .collect())
    }

    /// Approves the text a person was shown, or withdraws an approval with `None` (T3's
    /// `workspace.approveLayoutCommands`). A file that changed since is not approved unseen.
    /// For a person's own clients only: agents never approve.
    pub fn approve_layout_commands(
        &self,
        project_id: &ProjectId,
        approvals: Vec<(LayoutKind, Option<String>)>,
    ) -> Result<(), OchreError> {
        let shown = self.layout_commands(project_id)?;
        for (kind, text) in approvals {
            if let Some(text) = &text {
                if text.len() > 4096 {
                    return Err(CommandError::Invalid(
                        "The command is too long to approve.".into(),
                    )
                    .into());
                }
                let current = shown
                    .iter()
                    .find(|c| c.kind == kind)
                    .map(|c| c.command.as_str());
                if current != Some(text.as_str()) {
                    return Err(CommandError::Conflict(format!(
                        "The {} command in t3.json is not the text that was shown. Review it again.",
                        kind.name()
                    ))
                    .into());
                }
            }
            task_folders::approvals::set(
                &self.inner.config.home,
                project_id.as_str(),
                kind,
                text.as_deref(),
            )
            .map_err(|e| OchreError::Io(std::io::Error::other(e)))?;
        }
        Ok(())
    }

    // ---- Creating a task folder ------------------------------------------------------------------

    /// A new worktree of the project as a task folder, when the project tracks Git folders or
    /// declares its own layout; `None` leaves the worktree a single checkout, made as before.
    pub(crate) async fn create_task_folder(
        &self,
        project_id: &ProjectId,
        w: &NewWorktree,
        setup: &crate::ochre::worktree_setup::SetupHandle,
    ) -> Result<Option<WorktreeRef>, OchreError> {
        use crate::ochre::worktree_setup::{SetupStageId as Stage, SetupStatus as Status};
        let setup = setup.clone();
        let (name, root, added) = self.project_roots(project_id)?;
        let selected = w.repositories.clone();
        let (id, plan_root, plan_added) = (project_id.clone(), root.clone(), added.clone());
        let plan = tokio::task::spawn_blocking(move || {
            task_folders::plan(&id, &name, &plan_root, &plan_added, selected.as_deref())
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
        .map_err(|e| OchreError::Command(CommandError::Invalid(e)))?;
        let Some(plan) = plan else {
            return Ok(None);
        };
        let dir = self
            .settings()
            .worktrees_dir
            .unwrap_or_else(|| self.inner.config.home.join("worktrees"));
        let naming = self.settings_for(project_id);
        let static_prefix = (naming.branch_naming_mode == ochre_git::BranchNamingMode::Static)
            .then_some(naming.branch_name_prefix);
        let gate = self.layout_gate(project_id, w.requested_by.clone());
        let (base_ref, from_origin, branch) =
            (w.base_ref.clone(), w.start_from_origin, w.branch.clone());
        let created = tokio::task::spawn_blocking(move || -> Result<_, String> {
            let branch = match branch {
                Some(b) => b,
                None => {
                    let temporary = ochre_git::build_temporary_branch_name(|n| {
                        uuid::Uuid::new_v4()
                            .simple()
                            .to_string()
                            .chars()
                            .take(n * 2)
                            .collect()
                    });
                    match &static_prefix {
                        Some(prefix) => {
                            let token = temporary.rsplit('/').next().unwrap_or_default().to_owned();
                            ochre_git::format_generated_branch_name(
                                &token,
                                ochre_git::BranchNamingMode::Static,
                                prefix,
                            )
                        }
                        None => temporary,
                    }
                }
            };
            // The project folder's own branch starts at the chosen base; a layout command is
            // handed the branch name, not the fetched commit.
            let (project_start, base_name) = if plan.project_is_repository {
                let repo = plan.project_root.as_path();
                let base = match &base_ref {
                    Some(b) => b.clone(),
                    None => ochre_git::default_base(repo).map_err(|e| e.to_string())?,
                };
                let start = if from_origin {
                    setup.stage(Stage::Fetch, Status::Running, None);
                    let fetched = ochre_git::fetch_worktree_base(repo, &base)
                        .map_err(|e| e.to_string())?
                        .unwrap_or_else(|| base.clone());
                    setup.stage(Stage::Fetch, Status::Done, None);
                    fetched
                } else {
                    base.clone()
                };
                ochre_git::check_base(repo, &base).map_err(|e| e.to_string())?;
                ((start, base.clone()), base)
            } else {
                (
                    ("HEAD".to_owned(), "HEAD".to_owned()),
                    base_ref.clone().unwrap_or_else(|| "HEAD".to_owned()),
                )
            };
            setup.stage(Stage::Checkout, Status::Running, None);
            let made = task_folders::create(&task_folders::CreateInput {
                plan: &plan,
                branch: &branch,
                project_start,
                base_branch: base_ref.as_deref(),
                start_from_origin: from_origin,
                worktrees_dir: &dir,
                gate: &gate,
                layout_timeout: task_folders::LAYOUT_COMMAND_TIMEOUT,
                progress: &|name, done, total| {
                    // T3's "name (2 of 3)".
                    setup.stage(
                        Stage::Checkout,
                        if done == total {
                            Status::Done
                        } else {
                            Status::Running
                        },
                        Some(format!("{name} ({done} of {total})")),
                    );
                },
            })?;
            Ok((made, base_name))
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
        .map_err(|e| OchreError::Command(CommandError::Invalid(e)))?;
        let (made, base_name) = created;
        Ok(Some(WorktreeRef {
            path: clean(&task_folders::project_path(&made.task_folder)),
            branch: made.branch,
            base_ref: base_name,
            task_folder: Some(made.task_folder),
        }))
    }

    /// Gives a tracked Git folder its worktree in a thread's task folder, on the thread's
    /// branch (T3's `workspace.addTaskFolderRepository`).
    pub async fn add_task_folder_repository(
        &self,
        thread_id: &ThreadId,
        repository_path: &str,
    ) -> Result<(), OchreError> {
        let (project_id, worktree) = self
            .read(|s| {
                s.threads
                    .get(thread_id)
                    .map(|t| (t.project_id.clone(), t.worktree.clone()))
            })
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        let (Some(worktree), (_, root, added)) = (worktree, self.project_roots(&project_id)?)
        else {
            return Err(
                CommandError::Invalid("This thread does not work in a worktree.".into()).into(),
            );
        };
        let Some(folder) = worktree.task_folder.clone() else {
            return Err(
                CommandError::Invalid("This thread does not work in a worktree.".into()).into(),
            );
        };
        let wanted = workspace_folders::resolve(Path::new(""), repository_path);
        let tracked = workspace_folders::project_folders(&root, &added)
            .into_iter()
            .map(|(f, _)| f)
            .find(|f| workspace_folders_same(Path::new(&f.path), &wanted))
            .ok_or_else(|| {
                CommandError::Invalid(format!(
                    "\"{repository_path}\" is not a tracked folder of the project."
                ))
            })?;
        let from_origin = self
            .settings_for(&project_id)
            .new_worktrees_start_from_origin;
        let branch = worktree.branch.clone();
        let base = worktree.base_ref.clone();
        let updated = tokio::task::spawn_blocking(move || {
            // It starts where the thread's other repositories did (T3 #60870).
            let base = Some(base.as_str()).filter(|b| !b.trim().is_empty());
            task_folders::add_repository(&folder, &branch, &tracked, from_origin, base)
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
        .map_err(|e| OchreError::Command(CommandError::Invalid(e)))?;
        self.dispatch(Command::SetTaskFolder {
            thread_id: thread_id.clone(),
            task_folder: updated,
        })
        .await
    }

    /// Whether a thread's task folder lacks its project folder or one of its worktrees.
    pub(crate) fn task_folder_incomplete(&self, thread_id: &ThreadId) -> bool {
        self.read(|s| {
            s.threads
                .get(thread_id)
                .and_then(|t| t.worktree.as_ref())
                .and_then(|w| w.task_folder.clone())
        })
        .is_some_and(|folder| {
            !task_folders::project_path(&folder).exists()
                || folder
                    .repositories
                    .iter()
                    .any(|r| !Path::new(&r.worktree_path).exists())
        })
    }

    /// Puts back what is missing of a task folder before a turn or a terminal: the project's
    /// own `create` command when it may run, then a plain checkout of whatever is still gone,
    /// then the setup script (T3's `restoreMissingWorktree` for a task folder).
    pub(crate) fn restore_task_folder(
        &self,
        thread_id: &ThreadId,
        project: &ochre_core::Project,
        w: &WorktreeRef,
        folder: &TaskFolder,
    ) -> Result<(), String> {
        let project_path = task_folders::project_path(folder);
        let missing = !project_path.exists()
            || folder
                .repositories
                .iter()
                .any(|r| !Path::new(&r.worktree_path).exists());
        if !missing || !self.is_managed_worktree(Path::new(&folder.root)) {
            return Ok(());
        }
        tracing::warn!(%thread_id, root = %folder.root, branch = %w.branch, "recreating a missing task folder");
        let gate = self.layout_gate(&project.id, None);
        let branch = w.branch.clone();
        task_folders::restore(folder, &w.branch, &gate, &project.tracked_folders, &|c| {
            ochre_git::cleanup::recreate_worktree(&c.repository_path, &c.worktree_path, &branch)
                .map_err(|e| e.to_string())
        })?;
        let setup = project
            .scripts
            .iter()
            .find(|x| x.run_on_worktree_create)
            .map(|x| x.id.clone());
        if let Some(setup) = setup
            && let Err(error) =
                self.run_project_script(thread_id, &setup, &format!("setup-{setup}"))
        {
            tracing::warn!(%error, "Couldn't set up restored workspace");
        }
        Ok(())
    }

    // ---- What a thread reaches ----------------------------------------------------------------

    /// The tracked folders a thread reaches (T3's `WorkspaceFolders.forThread`). A thread in a
    /// task folder reaches that folder's worktrees; one in a single worktree reaches none, since
    /// the project's checkouts are shared; one in the project folder reaches the project's
    /// folders.
    pub fn thread_folders(&self, thread_id: &ThreadId) -> ThreadFolders {
        let Some((cwd, worktree, root, added)) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            let p = s.projects.get(&t.project_id)?;
            Some((
                s.thread_cwd(thread_id)?,
                t.worktree.clone(),
                p.root.clone(),
                p.tracked_folders.clone(),
            ))
        }) else {
            return ThreadFolders::default();
        };
        let cwd_real = real_path(Path::new(&cwd));
        let folders = folders_reached(worktree.as_ref(), &root, &added);
        // Both spellings are granted: agents are told the stored path, sandboxes check the real
        // one.
        let anchor = match &worktree {
            Some(_) => cwd_real.clone(),
            None => real_path(Path::new(&root)),
        };
        let mut extra_roots: Vec<String> = Vec::new();
        for folder in &folders {
            let real = real_path(Path::new(&folder.path));
            if !is_within(&real, &anchor) {
                for p in [folder.path.clone(), clean(&real)] {
                    if !extra_roots.contains(&p) {
                        extra_roots.push(p);
                    }
                }
            }
        }
        ThreadFolders {
            folders,
            extra_roots,
        }
    }
}

/// Where a branch action runs, and what the branch controls can act on.
pub(crate) struct RefScope {
    /// The repository's main checkout.
    pub(crate) root: PathBuf,
    /// The worktree of it the thread or draft works in.
    pub(crate) worktree: Option<PathBuf>,
    /// The thread's or draft's worktree as recorded: a folder around `worktree` for a
    /// repository inside it.
    pub(crate) home: Option<String>,
    /// Other repositories are worked on beside this one, so a pick in it never moves the thread.
    pub(crate) one_of_several: bool,
    pub(crate) repositories: Vec<ThreadFolder>,
    /// The project holds repositories the worktree has none of.
    pub(crate) more: bool,
}

impl RefScope {
    pub(crate) fn cwd(&self) -> &Path {
        self.worktree.as_deref().unwrap_or(&self.root)
    }
}

/// The folder at the path `named`, else the only one with that name.
pub(crate) fn named_in<'a>(folders: &'a [ThreadFolder], named: &str) -> Option<&'a ThreadFolder> {
    let by_path = folders
        .iter()
        .find(|f| ochre_core::same_path(&f.path, named));
    by_path.or_else(|| {
        let mut by_name = folders.iter().filter(|f| f.name == named);
        by_name.next().filter(|_| by_name.next().is_none())
    })
}

fn paths_of(folders: &[ThreadFolder]) -> String {
    let paths: Vec<&str> = folders.iter().map(|f| f.path.as_str()).collect();
    paths.join(", ")
}

/// The tracked folders reached from a worktree, or, without one, from the project folder.
fn folders_reached(
    worktree: Option<&WorktreeRef>,
    root: &str,
    added: &[TrackedFolder],
) -> Vec<ThreadFolder> {
    match worktree {
        Some(w) => match &w.task_folder {
            None => Vec::new(),
            Some(folder) => task_folder_folders(folder, &real_path(Path::new(&w.path))),
        },
        None => workspace_folders::recent_project_folders(root, added)
            .into_iter()
            .filter_map(|(f, _)| {
                let state = workspace_folders::classify(Path::new(&f.path));
                (state != FolderState::Missing).then(|| ThreadFolder {
                    name: f.name,
                    path: f.path,
                    is_git_repository: state == FolderState::Git,
                    repository_path: None,
                })
            })
            .collect(),
    }
}

/// A task folder's worktrees stand in for the tracked folders: the thread is told about, granted
/// and checkpoints only those, never the checkouts they were made from. A tracked repository an
/// agent checked out where the task folder would have put it, after the folder was laid out, is
/// one of them too when it lies inside the thread's own folder.
fn task_folder_folders(folder: &TaskFolder, cwd_real: &Path) -> Vec<ThreadFolder> {
    let mut out: Vec<ThreadFolder> = folder
        .repositories
        .iter()
        .map(|r| ThreadFolder {
            name: r.name.clone(),
            path: r.worktree_path.clone(),
            is_git_repository: true,
            repository_path: Some(r.repository_path.clone()),
        })
        .collect();
    let (root, anchor) = (Path::new(&folder.root), Path::new(&folder.anchor));
    let added: Vec<TrackedFolder> = Vec::new();
    for (tracked, _) in workspace_folders::recent_project_folders(&folder.project_root, &added) {
        let repo = Path::new(&tracked.path);
        if !is_within(repo, anchor)
            || out.iter().any(|o| {
                workspace_folders_same(Path::new(&o.path), repo)
                    || o.repository_path
                        .as_deref()
                        .is_some_and(|r| workspace_folders_same(Path::new(r), repo))
            })
        {
            continue;
        }
        let checkout = root.join(task_folders::relative(anchor, repo));
        if !is_repository(&checkout) {
            continue;
        }
        let real = real_path(&checkout);
        if workspace_folders_same(&real, cwd_real) || !is_within(&real, cwd_real) {
            continue;
        }
        out.push(ThreadFolder {
            name: tracked.name,
            path: clean(&checkout),
            is_git_repository: true,
            repository_path: Some(tracked.path),
        });
    }
    out
}

fn workspace_folders_same(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

/// A new worktree's folder as a thread record needs it: the project folder's path and branch.
#[allow(dead_code)]
pub(crate) fn project_path_of(folder: &TaskFolder) -> PathBuf {
    task_folders::project_path(folder)
}
