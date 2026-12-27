//! Calls to the host from code that cannot await yet. Each blocks on the in-process link until
//! the call site is turned into a spawn and a message (ADR-033); the ratchet counts them.

use crate::app::AppState;
use ochre_core::marker::MaybeSend;
use ochre_wire::Method;

impl AppState {
    /// Runs `work` off the UI thread and hands its answer to `then` on it.
    pub(crate) fn ask_then<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = T> + MaybeSend + 'static,
        then: impl FnOnce(&mut AppState, T) + Send + 'static,
    ) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let answer = work.await;
            let apply: Box<dyn FnOnce(&mut AppState) + Send> =
                Box::new(move |state| then(state, answer));
            if sender.send(crate::app::Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    /// [`Self::ask_then`] for a follow-up that needs the window's event handle.
    pub(crate) fn ask_with_tx<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = T> + MaybeSend + 'static,
        then: impl FnOnce(&mut AppState, &mut rune::Tx, T) + Send + 'static,
    ) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let answer = work.await;
            let apply: crate::app::WithTx = Box::new(move |state, tx| then(state, tx, answer));
            if sender.send(crate::app::Incoming::WithTx(apply)).is_ok() {
                wake();
            }
        });
    }

    /// [`Self::ask_with_tx`] for what is only wanted now, like the clipboard: the answer is dropped
    /// when the window went to another machine meanwhile, not acted on at the return.
    pub(crate) fn ask_while_here<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = T> + MaybeSend + 'static,
        then: impl FnOnce(&mut AppState, &mut rune::Tx, T) + Send + 'static,
    ) {
        let asked = self.times_left;
        self.ask_with_tx(work, move |state, tx, answer| {
            if state.times_left == asked {
                then(state, tx, answer);
            }
        });
    }

    /// Asks the host off the UI thread and hands the answer to `then` on it, with the host's own
    /// message as the error.
    pub(crate) fn call_then<M: Method + 'static>(
        &self,
        params: M::Params,
        then: impl FnOnce(&mut AppState, Result<M::Result, String>) + Send + 'static,
    ) {
        let client = self.client.clone();
        self.ask_then(
            async move { client.call::<M>(params).await.map_err(|e| e.message()) },
            then,
        );
    }

    /// [`Self::call_then`] with the error as the engine's own `Display` wrote it (command errors
    /// carry their kind in front); `refresh` reads the slices again before `then` runs, so what
    /// the call changed is what `then` sees.
    pub(crate) fn engine_then<M: Method + 'static>(
        &self,
        params: M::Params,
        refresh: bool,
        then: impl FnOnce(&mut AppState, Result<M::Result, String>) + Send + 'static,
    ) {
        let client = self.client.clone();
        self.ask_then(
            async move {
                let answer = client.call::<M>(params).await.map_err(|e| engine_text(&e));
                if refresh {
                    client.refresh().await;
                }
                answer
            },
            then,
        );
    }

    pub(crate) fn cancel_sign_in(&self, target: &ochre_wire::auth::Target) {
        self.call_then::<ochre_wire::method::AuthCancel>(
            ochre_wire::auth::TargetParams {
                target: target.clone(),
            },
            |_, _| {},
        );
    }

    pub(crate) fn answer_sign_in_link(&self, target: &ochre_wire::auth::Target, accepted: bool) {
        self.call_then::<ochre_wire::method::AuthAnswerLink>(
            ochre_wire::auth::AnswerLink {
                target: target.clone(),
                accepted,
            },
            |_, _| {},
        );
    }

    /// Saves a keybinding and tells `then` how it went; the rules stay as they were until the
    /// host answers.
    pub(crate) fn upsert_keybinding(
        &self,
        rule: &ochre_wire::keybindings::Rule,
        replace: Option<&ochre_wire::keybindings::Rule>,
        then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static,
    ) {
        let client = self.client.here().clone();
        let change = ochre_wire::keybindings::Upsert {
            rule: rule.clone(),
            replace: replace.cloned(),
        };
        self.ask_then(
            async move {
                client
                    .call::<ochre_wire::method::KeybindingUpsert>(change)
                    .await
                    .map_err(|e| e.message())
            },
            move |state, saved| {
                let done = saved.map(|saved| state.client.set_keybindings(saved));
                then(state, done);
            },
        );
    }

    pub(crate) fn remove_keybinding(
        &self,
        rule: &ochre_wire::keybindings::Rule,
        then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static,
    ) {
        let (client, rule) = (self.client.here().clone(), rule.clone());
        self.ask_then(
            async move {
                client
                    .call::<ochre_wire::method::KeybindingRemove>(rule)
                    .await
                    .map_err(|e| e.message())
            },
            move |state, saved| {
                let done = saved.map(|saved| state.client.set_keybindings(saved));
                then(state, done);
            },
        );
    }
}

impl AppState {
    /// Reads the slices again, then takes the effective settings they hold (what a change just
    /// made is in them) and runs `then`.
    pub(crate) fn reread_settings(&self, then: impl FnOnce(&mut AppState) + Send + 'static) {
        let client = self.client.clone();
        self.ask_then(async move { client.refresh().await }, move |state, ()| {
            state.clear_host_reads();
            if state.settings_writes == 0 {
                state.adopt_settings();
            }
            then(state);
        });
    }

    /// Writes `self.settings`, in order with the writes before it, and tells `then` how it went.
    /// A refused write has read the host's settings again by then.
    pub(crate) fn write_settings(
        &mut self,
        then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static,
    ) {
        let shown = std::mem::replace(&mut *self.settings_shown, self.settings.clone());
        let write = self
            .client
            .update_settings_from(shown, self.settings.clone());
        self.settings_writes += 1;
        self.ask_then(
            async move { write.await.map_err(|e| e.message()) },
            move |state, saved| {
                state.settings_writes = state.settings_writes.saturating_sub(1);
                state.own_settings_written(saved.is_ok());
                then(state, saved);
            },
        );
    }
}

/// One change to the host's secrets.
pub(crate) enum SecretOp {
    Set(String, String),
    Remove(String),
    /// Gives `to` the value `from` holds, when it holds one.
    Copy(String, String),
}

/// Runs the changes in order, each after the one before it; the first error is the answer, and
/// a failed change does not stop the ones after it.
pub(crate) async fn secrets(
    client: &ochre_client::Client,
    ops: Vec<SecretOp>,
) -> Result<(), String> {
    let mut first = Ok(());
    for op in ops {
        let done = match op {
            SecretOp::Set(name, value) => client
                .call::<ochre_wire::method::SecretSetMethod>(ochre_wire::SecretSet { name, value })
                .await
                .map(|_| ()),
            SecretOp::Remove(name) => client
                .call::<ochre_wire::method::SecretRemove>(ochre_wire::SecretName { name })
                .await
                .map(|_| ()),
            SecretOp::Copy(from, to) => client
                .call::<ochre_wire::method::SecretCopyMethod>(ochre_wire::SecretCopy { from, to })
                .await
                .map(|_| ()),
        };
        if let Err(e) = done
            && first.is_ok()
        {
            first = Err(e.message());
        }
    }
    first
}

/// Whether the host holds a secret called `name`.
pub(crate) async fn secret_present(client: &ochre_client::Client, name: &str) -> bool {
    client
        .call::<ochre_wire::method::SecretHas>(ochre_wire::SecretName {
            name: name.to_owned(),
        })
        .await
        .is_ok_and(|p| p.present)
}

/// An engine error as the engine's own `Display` wrote it: command errors carry their kind.
pub(crate) fn engine_text(e: &ochre_client::ClientError) -> String {
    match e {
        ochre_client::ClientError::Wire(w)
            if matches!(w.code.as_str(), "not-found" | "invalid" | "conflict") =>
        {
            format!("{}: {}", w.code.replace('-', " "), w.message)
        }
        other => other.message(),
    }
}

/// Stores bytes on the host as an attachment and returns the file's name there. Blocks for the
/// transfer: call it off the UI thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_attachment(
    client: &ochre_client::Client,
    name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    client
        .save_attachment(name, bytes, None)
        .map_err(|e| engine_text(&e))
}

/// The tools lists the render path asked for, by thread and project.
type ToolsKey = (Option<ochre_core::ThreadId>, Option<ochre_core::ProjectId>);

#[derive(Default)]
pub(crate) struct ToolsCache(
    std::sync::Mutex<
        std::collections::HashMap<ToolsKey, std::sync::Arc<ochre_wire::tools::ToolsList>>,
    >,
    /// The lists the host is being asked for.
    std::sync::Mutex<std::collections::HashSet<ToolsKey>>,
    /// The lists a change may have made out of date: read again, the old one standing in.
    std::sync::Mutex<std::collections::HashSet<ToolsKey>>,
);

/// How long a thread's repositories read from the host stay good for the render path.
const THREAD_REPOSITORIES_FRESH: std::time::Duration = std::time::Duration::from_secs(2);

type ThreadRepositories = (
    ochre_core::time::Instant,
    std::sync::Arc<Vec<ochre_wire::multi_repo::ThreadFolder>>,
);

/// What the render path asked the host about repositories: a thread's reviewable repositories
/// (a few seconds, they come from disk) and the GitHub repository of a project (kept until the
/// project changes).
#[derive(Default)]
pub(crate) struct RepositoryCache {
    threads: std::sync::Mutex<std::collections::HashMap<ochre_core::ThreadId, ThreadRepositories>>,
    projects: std::sync::Mutex<
        std::collections::HashMap<
            ochre_core::ProjectId,
            Option<ochre_wire::prompt_link::Repository>,
        >,
    >,
    /// What the host is being asked for: threads and projects.
    asking_threads: std::sync::Mutex<std::collections::HashSet<ochre_core::ThreadId>>,
    asking_projects: std::sync::Mutex<std::collections::HashSet<ochre_core::ProjectId>>,
    /// Projects whose answer may be out of date: asked again, the old one standing in.
    stale_projects: std::sync::Mutex<std::collections::HashSet<ochre_core::ProjectId>>,
}

impl RepositoryCache {
    /// Marks what is held out of date: the threads' answers age out on their own, the
    /// projects' are asked again.
    pub(crate) fn clear(&self) {
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
            .for_each(|(at, _)| {
                *at = ochre_core::time::Instant::now()
                    .checked_sub(THREAD_REPOSITORIES_FRESH)
                    .unwrap_or(*at)
            });
        self.clear_projects();
    }

    pub(crate) fn clear_projects(&self) {
        let keys: Vec<ochre_core::ProjectId> = self
            .projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        self.stale_projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(keys);
    }
}

impl AppState {
    /// Forgets what the host told the render path (tools, folders): a commit, a settings
    /// change or a catalog change may have changed it.
    pub(crate) fn clear_host_reads(&self) {
        self.tools_cache.clear();
        self.repository_cache.clear();
    }

    /// The root the host knows `folder` by: a thread's own folder, one of its repositories, or a
    /// project's folder. A folder none of them names falls back to the open subject's root.
    pub(crate) fn root_for_folder(&self, folder: &std::path::Path) -> ochre_wire::workspace::Root {
        use ochre_wire::workspace::Root;
        let same = |p: &str| ochre_core::same_path(p, &folder.to_string_lossy());
        let own = |thread: &ochre_core::ThreadId| {
            self.workspace_root_of(Some(thread), None)
                .is_some_and(|p| same(&p.to_string_lossy()))
        };
        if let Some(thread) = &self.selected {
            if own(thread) {
                return Root::thread(Some(thread.clone()), None);
            }
            if let Some(found) = self
                .thread_repositories(thread)
                .iter()
                .find(|r| same(&r.path))
            {
                return Root {
                    thread: Some(thread.clone()),
                    project: None,
                    repo: Some(found.path.clone()),
                };
            }
        }
        if let Some(summary) = self.threads.iter().find(|t| own(&t.thread.id)) {
            return Root::thread(Some(summary.thread.id.clone()), None);
        }
        if let Some(project) = self.projects.iter().find(|p| same(&p.root)) {
            return Root::project(project.id.clone());
        }
        Root::thread(self.selected.clone(), self.draft_project.clone())
    }

    /// The repositories of a thread whose changes can be reviewed one at a time.
    pub(crate) fn thread_repositories(
        &self,
        thread: &ochre_core::ThreadId,
    ) -> std::sync::Arc<Vec<ochre_wire::multi_repo::ThreadFolder>> {
        let known = self
            .repository_cache
            .threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread)
            .cloned();
        if let Some((at, found)) = &known
            && at.elapsed() < THREAD_REPOSITORIES_FRESH
        {
            return found.clone();
        }
        // The last answer stands in while the host is asked again.
        if self
            .repository_cache
            .asking_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread.clone())
        {
            let id = thread.clone();
            self.call_then::<ochre_wire::method::ThreadRepositories>(
                ochre_wire::ThreadParams {
                    thread_id: thread.clone(),
                },
                move |state, found| {
                    let found = std::sync::Arc::new(found.map(|f| f.folders).unwrap_or_default());
                    state
                        .repository_cache
                        .asking_threads
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    state
                        .repository_cache
                        .threads
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id, (ochre_core::time::Instant::now(), found));
                },
            );
        }
        known.map(|(_, found)| found).unwrap_or_default()
    }

    /// The GitHub repository a project's primary remote points at.
    pub(crate) fn project_repository(
        &self,
        project: &ochre_core::ProjectId,
    ) -> Option<ochre_wire::prompt_link::Repository> {
        let known = self
            .repository_cache
            .projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(project)
            .cloned();
        if let Some(found) = &known
            && !self
                .repository_cache
                .stale_projects
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(project)
        {
            return found.clone();
        }
        if self
            .repository_cache
            .asking_projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(project.clone())
        {
            let id = project.clone();
            self.call_then::<ochre_wire::method::ProjectRepositoryRead>(
                ochre_wire::projects::ProjectParams {
                    project_id: project.clone(),
                },
                move |state, found| {
                    let found = found.ok().and_then(|found| found.repository);
                    state
                        .repository_cache
                        .asking_projects
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    state
                        .repository_cache
                        .stale_projects
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    state
                        .repository_cache
                        .projects
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id, found);
                },
            );
        }
        known.flatten()
    }

    /// The folder a thread works in (else a project's root), as the host names it: the host's
    /// answer is the thread's worktree or its project's folder, which the window's lists hold.
    pub(crate) fn workspace_root_of(
        &self,
        thread: Option<&ochre_core::ThreadId>,
        project: Option<&ochre_core::ProjectId>,
    ) -> Option<std::path::PathBuf> {
        match (thread, project) {
            (Some(thread), _) => self.thread_cwd(thread),
            (None, Some(project)) => self
                .projects
                .iter()
                .find(|p| p.id == *project)
                .map(|p| p.root.clone()),
            (None, None) => None,
        }
        .map(|root| crate::host_fs::host_path(&root))
    }

    /// The workspace the composer's subject works in: its thread, else its draft's project.
    /// The decoded image of a host file, at most `edge` pixels on its longer side.
    pub(crate) fn thumb(&self, asset: ochre_wire::workspace::AssetRef, edge: u32) -> rune::Pixels {
        self.thumbs.get(&self.client, &asset, edge)
    }

    /// An attached picture's own width and height, once the host has told them.
    pub(crate) fn picture_size(&self, file: &str) -> Option<[f32; 2]> {
        let asset = crate::attachments::attachment(file);
        if !matches!(asset, ochre_wire::workspace::AssetRef::Attachment { .. }) {
            return match self.shown_asset(asset) {
                crate::media_cache::Shown::Ready(_, size) => Some(size),
                _ => None,
            };
        }
        let (w, h) = self.host_fs.image_size(file)?;
        Some([w as f32, h as f32])
    }

    pub(crate) fn root_ref(&self) -> ochre_wire::workspace::Root {
        ochre_wire::workspace::Root::thread(self.subject_id(), self.draft_project.clone())
    }
}

/// A workspace read's error as the page shows it.
pub(crate) fn read_failure(e: &ochre_client::ClientError) -> String {
    match e {
        ochre_client::ClientError::Wire(w) if w.code == ochre_wire::workspace::MISSING => {
            ochre_i18n::t!("''{path}'' does not exist.", path = w.message)
        }
        other => other.message(),
    }
}

impl ToolsCache {
    /// Marks every list out of date; each is read again the next time it is asked for.
    pub(crate) fn clear(&self) {
        let keys: Vec<ToolsKey> = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        self.2
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(keys);
    }
}

impl AppState {
    /// What a thread (or, with no thread, a project's new threads) gets: MCP servers and skills.
    pub(crate) fn tools_list(
        &self,
        thread_id: Option<&ochre_core::ThreadId>,
        project_id: Option<&ochre_core::ProjectId>,
    ) -> std::sync::Arc<ochre_wire::tools::ToolsList> {
        let key = (thread_id.cloned(), project_id.cloned());
        let known = self
            .tools_cache
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        if let Some(list) = &known
            && !self
                .tools_cache
                .2
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&key)
        {
            return list.clone();
        }
        if self
            .tools_cache
            .1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            let asked = key.clone();
            self.call_then::<ochre_wire::method::ToolsListMethod>(
                ochre_wire::tools::ToolsListParams {
                    thread_id: key.0.clone(),
                    project_id: key.1.clone(),
                },
                move |state, listed| {
                    let list = listed
                        .map(ochre_wire::tools::ToolsListed::into_list)
                        .unwrap_or(ochre_wire::tools::ToolsList {
                            mcp_servers: vec![],
                            skills: vec![],
                        });
                    state
                        .tools_cache
                        .1
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&asked);
                    state
                        .tools_cache
                        .2
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&asked);
                    state
                        .tools_cache
                        .0
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(asked, std::sync::Arc::new(list));
                },
            );
        }
        known.unwrap_or_else(|| {
            std::sync::Arc::new(ochre_wire::tools::ToolsList {
                mcp_servers: vec![],
                skills: vec![],
            })
        })
    }

    /// Saves an MCP server (or with no `server` removes it); the error is what the page shows.
    pub(crate) fn save_mcp_server_via_client(&self, params: ochre_wire::tools::SaveServer) {
        self.engine_then::<ochre_wire::method::McpServerSave>(params, false, |state, saved| {
            state.after_tools_change(saved.map(|_| ()));
        });
    }
}

/// Theme changes for a future that runs several of them: the slices are read again after each,
/// so the next read of the library sees the change. The library is this computer's, also in a
/// window on a paired machine.
pub(crate) mod theme_calls {
    use ochre_wire::themes::Theme;

    pub(crate) async fn install(
        client: &ochre_client::Client,
        theme: Theme,
    ) -> Result<Theme, String> {
        let client = client.here();
        let done = client
            .call::<ochre_wire::method::ThemeInstall>(theme)
            .await
            .map_err(|e| e.message());
        client.refresh().await;
        done
    }

    pub(crate) async fn update(
        client: &ochre_client::Client,
        theme: Theme,
    ) -> Result<Theme, String> {
        let client = client.here();
        let done = client
            .call::<ochre_wire::method::ThemeUpdate>(theme)
            .await
            .map_err(|e| e.message());
        client.refresh().await;
        done
    }

    pub(crate) async fn remove(
        client: &ochre_client::Client,
        ids: Vec<String>,
    ) -> Result<(), String> {
        let client = client.here();
        let done = client
            .call::<ochre_wire::method::ThemesRemove>(ochre_wire::themes::ThemeIds { ids })
            .await
            .map(|_| ())
            .map_err(|e| e.message());
        client.refresh().await;
        done
    }

    pub(crate) async fn activate(
        client: &ochre_client::Client,
        id: String,
    ) -> Result<Theme, String> {
        let client = client.here();
        let done = client
            .call::<ochre_wire::method::ThemeUse>(ochre_wire::IdParams { id })
            .await
            .map_err(|e| e.message());
        client.refresh().await;
        done
    }
}
