//! T3's threads without a project ("No project", `ManagedProjectFolders`): one hidden project
//! whose root is `<OCHRE_HOME>/scratch`, and a folder of its own for each thread under it.
//! Scratch folders are not Git repositories, so the home must lie outside every work tree:
//! otherwise checkpoints and status would walk up into the surrounding repository.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ochre_core::{Command, Project, ProjectIcon, ProjectId, ProjectPatch, ThreadId, TurnId};

use super::{LaunchThread, Ochre, OchreError, strip_verbatim};

/// The hidden project's name.
pub const SCRATCH_PROJECT_NAME: &str = "No project";

#[derive(Clone, Debug, thiserror::Error)]
pub enum ScratchError {
    /// T3's `ScratchUnavailableError`. `repository` is the work tree the home sits in; `None`
    /// when git could not tell.
    #[error("{}", unavailable_message(.home, .repository.as_deref()))]
    Unavailable {
        home: String,
        repository: Option<String>,
    },
    #[error("Failed to create the folder for threads without a project.")]
    Folder { folder: PathBuf, cause: String },
    #[error("Failed to create the project for threads without a project.")]
    Project { root: PathBuf, cause: String },
    /// T3's `ScratchThreadPromotionError`: the reason is the message.
    #[error("{0}")]
    Promotion(String),
}

fn unavailable_message(home: &str, repository: Option<&str>) -> String {
    match repository {
        None => "Threads without a project are not available on this environment.".to_owned(),
        Some(repo) => format!(
            "Threads without a project are off because the Ochre home {home} is inside the Git repository {repo}. If that repository was created by mistake, move {repo}/.git out of the way; otherwise point OCHRE_HOME at a folder outside it. Then restart Ochre."
        ),
    }
}

/// Where threads without a project keep their folders, whether or not this home allows them.
pub fn scratch_folder_root(home: &Path) -> PathBuf {
    std::path::absolute(home.join("scratch")).unwrap_or_else(|_| home.join("scratch"))
}

/// The probe's cached success, and the lock that keeps `ensure_scratch_project` one at a time.
#[derive(Default)]
pub(crate) struct State {
    probed: Mutex<Option<PathBuf>>,
    ensure: tokio::sync::Mutex<()>,
}

/// T3's `folderWords`: the first five words of the text, ASCII only, at most 48 characters.
pub(crate) fn folder_words(text: &str) -> String {
    let folded = ochre_git::fold_latin_diacritics(text).to_lowercase();
    let words = folded
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|w| !w.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join("-");
    let capped: String = words.chars().take(48).collect();
    capped.trim_end_matches('-').to_owned()
}

/// `<date>-<words>-<id part>`, leaving out what is empty.
fn folder_name(date: &str, words: &str, id_part: &str) -> String {
    [date, words, id_part]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Non-recursive mkdir atomically claims a name; a racer that finds it taken moves on.
fn claim_free_folder(
    root: &Path,
    date: &str,
    words: &str,
    thread_id: &str,
) -> Result<PathBuf, ScratchError> {
    let id: String = thread_id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let tail = id.len().saturating_sub(8);
    let full = root.join(folder_name(date, words, &id));
    for attempt in 1.. {
        let folder = match attempt {
            1 => root.join(folder_name(date, words, &id[tail..])),
            2 => full.clone(),
            _ => {
                let suffix = uuid::Uuid::new_v4().simple().to_string();
                let mut name = full.clone().into_os_string();
                name.push(format!("-{}", &suffix[..8]));
                PathBuf::from(name)
            }
        };
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(ScratchError::Folder {
                    folder,
                    cause: e.to_string(),
                });
            }
        }
    }
    unreachable!("the attempts are unbounded")
}

impl Ochre {
    /// T3's availability probe: refuses when the home is inside a git work tree. A success is
    /// remembered for the life of the process; a failure is asked again next time, since a
    /// timeout on a busy machine is not an answer. Runs git, so not for a per-frame call.
    fn scratch_probe(&self) -> Result<PathBuf, ScratchError> {
        let state = &self.inner.scratch;
        if let Some(root) = state
            .probed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(root);
        }
        let home = &self.inner.config.home;
        let unavailable = |repository| ScratchError::Unavailable {
            home: home.to_string_lossy().into_owned(),
            repository,
        };
        match ochre_git::work_tree_root(home) {
            Ok(None) => {
                let root = scratch_folder_root(home);
                *state.probed.lock().unwrap_or_else(|e| e.into_inner()) = Some(root.clone());
                Ok(root)
            }
            Ok(Some(repo)) => {
                let error = unavailable(Some(repo.to_string_lossy().into_owned()));
                tracing::warn!("{error}");
                Err(error)
            }
            Err(e) => {
                tracing::warn!(error = %e, "scratch availability check failed");
                Err(unavailable(None))
            }
        }
    }

    /// A symlinked scratch folder lets the project live at either the link or its target:
    /// whichever a project already uses, else the link.
    fn scratch_project_root(&self, root: &Path) -> PathBuf {
        let Ok(target) = std::fs::canonicalize(root) else {
            return root.to_path_buf();
        };
        let target = PathBuf::from(strip_verbatim(&target));
        let (t, r) = (target.to_string_lossy(), root.to_string_lossy());
        if ochre_core::same_path(&t, &r) {
            return root.to_path_buf();
        }
        let taken = self.read(|s| {
            s.projects
                .values()
                .any(|p| ochre_core::same_path(&p.root, &t))
        });
        if taken { target } else { root.to_path_buf() }
    }

    /// The folder the "No project" project lives in; `None` when threads without a project are
    /// unavailable here (the home is inside a git repository). Runs git until the first success.
    pub fn scratch_root(&self) -> Option<PathBuf> {
        let probed = self.scratch_probe().ok()?;
        Some(self.scratch_project_root(&probed))
    }

    /// Why threads without a project are unavailable, or `None` when they are available.
    pub fn scratch_unavailable(&self) -> Option<ScratchError> {
        self.scratch_probe().err()
    }

    /// The "No project" project, made on first use (T3's `ensureScratchProject`). Idempotent on
    /// the root. Its icon is set only when it is created, so a choice of the user's stays.
    pub async fn ensure_scratch_project(&self) -> Result<ProjectId, ScratchError> {
        let _one_at_a_time = self.inner.scratch.ensure.lock().await;
        let ochre = self.clone();
        let (probed, root) = tokio::task::spawn_blocking(move || {
            let probed = ochre.scratch_probe()?;
            std::fs::create_dir_all(&probed).map_err(|e| ScratchError::Folder {
                folder: probed.clone(),
                cause: e.to_string(),
            })?;
            let root = ochre.scratch_project_root(&probed);
            Ok::<_, ScratchError>((probed, root))
        })
        .await
        .map_err(|e| ScratchError::Unavailable {
            home: e.to_string(),
            repository: None,
        })??;
        let root_text = root.to_string_lossy().into_owned();
        if let Some(existing) = self.read(|s| {
            s.projects
                .values()
                .find(|p| ochre_core::same_path(&p.root, &root_text))
                .map(|p| p.id.clone())
        }) {
            return Ok(existing);
        }
        let project_error = |cause: String| {
            tracing::warn!(%cause, "scratch project not created");
            ScratchError::Project {
                root: probed.clone(),
                cause,
            }
        };
        let project_id = ProjectId::new();
        self.dispatch(Command::CreateProject {
            project_id: project_id.clone(),
            name: SCRATCH_PROJECT_NAME.into(),
            root: root_text,
        })
        .await
        .map_err(|e| project_error(e.to_string()))?;
        self.update_project(
            &project_id,
            ProjectPatch {
                icon: Some(Some(ProjectIcon::Lucide {
                    name: "message-square-dashed".into(),
                    color: "gray".into(),
                })),
                ..Default::default()
            },
        )
        .await
        .map_err(|e| project_error(e.to_string()))?;
        Ok(project_id)
    }

    /// Whether `project_id` is the "No project" project.
    pub fn is_scratch_project(&self, project_id: &ProjectId) -> bool {
        let Some(root) = self.scratch_root() else {
            return false;
        };
        let root = root.to_string_lossy();
        self.read(|s| {
            s.projects
                .get(project_id)
                .is_some_and(|p| ochre_core::same_path(&p.root, &root))
        })
    }

    /// [`Self::is_scratch_project`] for an async caller: the first call may run git.
    pub async fn is_scratch_project_off_thread(&self, project_id: &ProjectId) -> bool {
        let (ochre, id) = (self.clone(), project_id.clone());
        tokio::task::spawn_blocking(move || ochre.is_scratch_project(&id))
            .await
            .unwrap_or(false)
    }

    /// A new folder for a scratch thread (T3's `folderForThread`): `<date>-<first words of
    /// text>-<end of the thread id>` under the scratch root. `None` when the project is not
    /// "No project".
    pub fn scratch_folder_for_thread(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
        text: &str,
    ) -> Result<Option<PathBuf>, ScratchError> {
        let Some(root) = self.scratch_root() else {
            return Ok(None);
        };
        if !self.is_scratch_project(project_id) {
            return Ok(None);
        }
        std::fs::create_dir_all(&root).map_err(|e| ScratchError::Folder {
            folder: root.clone(),
            cause: e.to_string(),
        })?;
        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        claim_free_folder(&root, &date, &folder_words(text), thread_id.as_str()).map(Some)
    }

    /// Starts a thread without a project: ensures the "No project" project and launches in a
    /// folder of its own. `args.project_id` is replaced.
    pub async fn launch_scratch_thread(
        &self,
        mut args: LaunchThread,
    ) -> Result<(ThreadId, Option<TurnId>), OchreError> {
        args.project_id = self.ensure_scratch_project().await?;
        self.launch_thread(args).await
    }

    /// The scratch project, when it exists.
    pub fn scratch_project(&self) -> Option<Project> {
        let root = self.scratch_root()?;
        let root = root.to_string_lossy();
        self.read(|s| {
            s.projects
                .values()
                .find(|p| ochre_core::same_path(&p.root, &root))
                .cloned()
        })
    }
}

/// T3's `ScratchThreadPromotion`.
impl Ochre {
    /// Turns a No project thread's folder into a project, in place, and moves every thread
    /// working in that folder into it. Running it again finishes a partial move.
    pub async fn create_project_from_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ProjectId, OchreError> {
        let fail = |reason: String| OchreError::Scratch(ScratchError::Promotion(reason));
        let (thread, project) = self.read(|s| {
            let thread = s.threads.get(thread_id).cloned();
            let project = thread
                .as_ref()
                .and_then(|t| s.projects.get(&t.project_id).cloned());
            (thread, project)
        });
        let Some(thread) = thread else {
            return Err(fail("Thread not found.".into()));
        };
        if thread.side_chat.is_some() {
            return Err(fail(ochre_core::workspace::SIDE_CHAT_STAYS.into()));
        }
        let folder = thread
            .worktree
            .as_ref()
            .map(|w| w.path.clone())
            .or_else(|| project.as_ref().map(|p| p.root.clone()));
        let ochre = self.clone();
        let (scratch_root, is_scratch) = {
            let project_id = thread.project_id.clone();
            tokio::task::spawn_blocking(move || {
                (ochre.scratch_root(), ochre.is_scratch_project(&project_id))
            })
            .await
            .map_err(|e| fail(e.to_string()))?
        };
        // A thread already rooted at its folder is a partial earlier promotion; finish it.
        let already_promoted = !is_scratch
            && project
                .as_ref()
                .zip(folder.as_deref())
                .is_some_and(|(p, f)| ochre_core::same_path(&p.root, f));
        let only_scratch =
            || fail("Only a No project thread with its own folder can become a project.".into());
        let (Some(folder), Some(scratch_root)) = (folder, scratch_root) else {
            return Err(only_scratch());
        };
        let real = |path: &Path| {
            std::fs::canonicalize(path)
                .map(|p| strip_verbatim(&p))
                .unwrap_or_else(|_| path.to_string_lossy().into_owned())
        };
        let in_scratch_root = Path::new(&folder)
            .parent()
            .is_some_and(|dir| ochre_core::same_path(&real(dir), &real(&scratch_root)));
        if !in_scratch_root || !(is_scratch || already_promoted) {
            return Err(only_scratch());
        }

        // Every thread working in the folder that is still in No project, archived ones too.
        let scratch_id = self.scratch_project().map(|p| p.id);
        let moving: Vec<(ThreadId, String)> = self.read(|s| {
            let mut moving: Vec<(ThreadId, String)> = Vec::new();
            if is_scratch {
                moving.push((thread.id.clone(), thread.title.clone()));
            }
            for t in s.threads.values() {
                let there = t
                    .worktree
                    .as_ref()
                    .is_some_and(|w| ochre_core::same_path(&w.path, &folder));
                if there
                    && t.side_chat.is_none()
                    && Some(&t.project_id) == scratch_id.as_ref()
                    && !moving.iter().any(|(id, _)| *id == t.id)
                {
                    moving.push((t.id.clone(), t.title.clone()));
                }
            }
            moving
        });
        for (id, title) in &moving {
            if self.read(|s| s.has_unfinished_work(id)) {
                return Err(fail(format!(
                    "\"{title}\" is still working. Finish or stop it first."
                )));
            }
        }

        // The project that already owns the folder is reused, so a retry adds no second one.
        let project_id = match self.read(|s| {
            s.projects
                .values()
                .find(|p| ochre_core::same_path(&p.root, &folder))
                .map(|p| p.id.clone())
        }) {
            Some(existing) => existing,
            None => {
                let project_id = ProjectId::new();
                let created = self
                    .dispatch(Command::CreateProject {
                        project_id: project_id.clone(),
                        name: thread.title.clone(),
                        root: folder.clone(),
                    })
                    .await;
                match created {
                    Ok(()) => project_id,
                    // A racing create wins; its project is the one.
                    Err(_) => self
                        .read(|s| {
                            s.projects
                                .values()
                                .find(|p| ochre_core::same_path(&p.root, &folder))
                                .map(|p| p.id.clone())
                        })
                        .ok_or_else(|| fail("Could not create the project.".into()))?,
                }
            }
        };
        let ids: Vec<ThreadId> = moving.iter().map(|(id, _)| id.clone()).collect();
        self.move_thread_tasks(&ids, &project_id);
        for (id, title) in &moving {
            self.dispatch(Command::AdoptThreadFolder {
                thread_id: id.clone(),
                project_id: project_id.clone(),
            })
            .await
            .map_err(|_| fail(format!("Could not move \"{title}\". Try again.")))?;
        }
        Ok(project_id)
    }
}

impl From<ScratchError> for OchreError {
    fn from(e: ScratchError) -> Self {
        OchreError::Scratch(e)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn words_fold_diacritics_cap_and_trim() {
        assert_eq!(
            folder_words("Fix the login timeout, please!"),
            "fix-the-login-timeout-please"
        );
        assert_eq!(
            folder_words("one two three four five six seven"),
            "one-two-three-four-five"
        );
        assert_eq!(
            folder_words("Crème brûlée à la façon"),
            "creme-brulee-a-la-facon"
        );
        assert_eq!(folder_words("日本語 only"), "only");
        assert_eq!(folder_words("  ...  "), "");
        let long = format!("{} tail", "a".repeat(60));
        assert_eq!(folder_words(&long), "a".repeat(48));
        let cut_mid_join = format!("{} b", "a".repeat(47));
        assert_eq!(folder_words(&cut_mid_join), "a".repeat(47));
        let cut_at_dash = format!("{} b", "a".repeat(48));
        assert_eq!(folder_words(&cut_at_dash), "a".repeat(48));
    }

    #[test]
    fn folder_names_leave_out_empty_parts() {
        assert_eq!(
            folder_name("2026-12-03", "fix-it", "abcd1234"),
            "2026-12-03-fix-it-abcd1234"
        );
        assert_eq!(
            folder_name("2026-12-03", "", "abcd1234"),
            "2026-12-03-abcd1234"
        );
    }

    #[test]
    fn a_taken_folder_falls_back_to_the_full_id_then_a_random_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let id = "thr_0123456789abcdef";
        let first = claim_free_folder(root, "2026-12-03", "fix", id).unwrap();
        assert_eq!(first.file_name().unwrap(), "2026-12-03-fix-89abcdef");
        let second = claim_free_folder(root, "2026-12-03", "fix", id).unwrap();
        assert_eq!(
            second.file_name().unwrap(),
            "2026-12-03-fix-thr0123456789abcdef"
        );
        let third = claim_free_folder(root, "2026-12-03", "fix", id).unwrap();
        let name = third.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("2026-12-03-fix-thr0123456789abcdef-") && name.len() == 43,
            "{name}"
        );
        assert!(first.is_dir() && second.is_dir() && third.is_dir());
    }

    #[test]
    fn the_unavailable_messages_are_ochres() {
        let in_repo = ScratchError::Unavailable {
            home: "/h".into(),
            repository: Some("/r".into()),
        };
        assert_eq!(
            in_repo.to_string(),
            "Threads without a project are off because the Ochre home /h is inside the Git repository /r. If that repository was created by mistake, move /r/.git out of the way; otherwise point OCHRE_HOME at a folder outside it. Then restart Ochre."
        );
        let unknown = ScratchError::Unavailable {
            home: "/h".into(),
            repository: None,
        };
        assert_eq!(
            unknown.to_string(),
            "Threads without a project are not available on this environment."
        );
    }
}
