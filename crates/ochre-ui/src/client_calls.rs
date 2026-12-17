//! Calls to the host from code that cannot await yet. Each blocks on the in-process link until
//! the call site is turned into a spawn and a message (ADR-033); the ratchet counts them.

use crate::app::AppState;
use ochre_wire::Method;

impl AppState {
    /// A call that changes the themes: the slices are read again before it returns, so the next
    /// read of the library sees the change.
    pub(crate) fn call_then_refresh<M: Method>(
        &self,
        params: M::Params,
    ) -> Result<M::Result, String> {
        let result = self
            .client
            .call_blocking::<M>(params)
            .map_err(|e| e.message());
        self.client.refresh_blocking();
        result
    }
}

impl AppState {
    /// Asks the host off the UI thread and hands the answer to `then` on it, with the host's own
    /// message as the error.
    pub(crate) fn call_then<M: Method + 'static>(
        &self,
        params: M::Params,
        then: impl FnOnce(&mut AppState, Result<M::Result, String>) + Send + 'static,
    ) {
        let client = self.client.clone();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let _call = self.rt.spawn(async move {
            let answer = client.call::<M>(params).await.map_err(|e| e.message());
            let apply: Box<dyn FnOnce(&mut AppState) + Send> =
                Box::new(move |state| then(state, answer));
            if sender.send(crate::app::Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    /// A blocking call whose error is the host's own message.
    pub(crate) fn call_text<M: Method>(&self, params: M::Params) -> Result<M::Result, String> {
        self.client
            .call_blocking::<M>(params)
            .map_err(|e| e.message())
    }

    /// A blocking call whose error reads as the engine's own `Display` did: command errors
    /// carry their kind in front.
    pub(crate) fn call_engine<M: Method>(&self, params: M::Params) -> Result<M::Result, String> {
        self.client
            .call_blocking::<M>(params)
            .map_err(|e| engine_text(&e))
    }

    pub(crate) fn auth_state(
        &self,
        target: &ochre_wire::auth::Target,
    ) -> ochre_wire::auth::AuthState {
        self.call_text::<ochre_wire::method::AuthStateMethod>(ochre_wire::auth::TargetParams {
            target: target.clone(),
        })
        .unwrap_or_default()
    }

    pub(crate) fn discover_auth(&self, id: &str, refresh: bool) {
        let _ =
            self.call_text::<ochre_wire::method::AuthDiscover>(ochre_wire::auth::DiscoverParams {
                id: id.to_owned(),
                refresh,
            });
    }

    pub(crate) fn cancel_sign_in(&self, target: &ochre_wire::auth::Target) {
        let _ = self.call_text::<ochre_wire::method::AuthCancel>(ochre_wire::auth::TargetParams {
            target: target.clone(),
        });
    }

    pub(crate) fn answer_sign_in_link(&self, target: &ochre_wire::auth::Target, accepted: bool) {
        let _ =
            self.call_text::<ochre_wire::method::AuthAnswerLink>(ochre_wire::auth::AnswerLink {
                target: target.clone(),
                accepted,
            });
    }

    pub(crate) fn install_theme(
        &self,
        theme: ochre_wire::themes::Theme,
    ) -> Result<ochre_wire::themes::Theme, String> {
        self.call_then_refresh::<ochre_wire::method::ThemeInstall>(theme)
    }

    pub(crate) fn update_theme(
        &self,
        theme: ochre_wire::themes::Theme,
    ) -> Result<ochre_wire::themes::Theme, String> {
        self.call_then_refresh::<ochre_wire::method::ThemeUpdate>(theme)
    }

    pub(crate) fn remove_themes(&self, ids: &[String]) -> Result<(), String> {
        self.call_then_refresh::<ochre_wire::method::ThemesRemove>(ochre_wire::themes::ThemeIds {
            ids: ids.to_vec(),
        })
        .map(|_| ())
    }

    pub(crate) fn use_theme(&self, id: &str) -> Result<ochre_wire::themes::Theme, String> {
        self.call_then_refresh::<ochre_wire::method::ThemeUse>(ochre_wire::IdParams {
            id: id.to_owned(),
        })
    }

    pub(crate) fn upsert_keybinding(
        &self,
        rule: &ochre_wire::keybindings::Rule,
        replace: Option<&ochre_wire::keybindings::Rule>,
    ) -> Result<(), String> {
        let saved = self
            .client
            .call_blocking::<ochre_wire::method::KeybindingUpsert>(
                ochre_wire::keybindings::Upsert {
                    rule: rule.clone(),
                    replace: replace.cloned(),
                },
            )
            .map_err(|e| e.message())?;
        self.client.set_keybindings(saved);
        Ok(())
    }

    pub(crate) fn remove_keybinding(
        &self,
        rule: &ochre_wire::keybindings::Rule,
    ) -> Result<(), String> {
        let saved = self
            .client
            .call_blocking::<ochre_wire::method::KeybindingRemove>(rule.clone())
            .map_err(|e| e.message())?;
        self.client.set_keybindings(saved);
        Ok(())
    }
}

impl AppState {
    /// The effective settings, read from the host again so a change just made is in it.
    pub(crate) fn read_settings(&self) -> ochre_wire::settings::Settings {
        self.clear_host_reads();
        self.client.refresh_blocking();
        self.client.settings()
    }

    /// Saves `self.settings`; the error is what the page shows.
    pub(crate) fn update_settings_via_client(&mut self) -> Result<(), String> {
        self.client
            .update_settings_blocking(self.settings.clone())
            .map_err(|e| e.message())
    }

    pub(crate) fn secret_present(&self, name: &str) -> bool {
        secret_present(&self.client, name)
    }

    pub(crate) fn secret_set(&self, name: &str, value: &str) -> Result<(), String> {
        secret_set(&self.client, name, value)
    }

    pub(crate) fn secret_remove(&self, name: &str) -> Result<(), String> {
        secret_remove(&self.client, name)
    }
}

pub(crate) fn secret_present(client: &ochre_client::Client, name: &str) -> bool {
    client
        .call_blocking::<ochre_wire::method::SecretHas>(ochre_wire::SecretName {
            name: name.to_owned(),
        })
        .is_ok_and(|p| p.present)
}

pub(crate) fn secret_set(
    client: &ochre_client::Client,
    name: &str,
    value: &str,
) -> Result<(), String> {
    client
        .call_blocking::<ochre_wire::method::SecretSetMethod>(ochre_wire::SecretSet {
            name: name.to_owned(),
            value: value.to_owned(),
        })
        .map(|_| ())
        .map_err(|e| e.message())
}

pub(crate) fn secret_remove(client: &ochre_client::Client, name: &str) -> Result<(), String> {
    client
        .call_blocking::<ochre_wire::method::SecretRemove>(ochre_wire::SecretName {
            name: name.to_owned(),
        })
        .map(|_| ())
        .map_err(|e| e.message())
}

/// Gives `to` the value `from` holds; false when `from` holds none.
pub(crate) fn secret_copy(client: &ochre_client::Client, from: &str, to: &str) -> bool {
    client
        .call_blocking::<ochre_wire::method::SecretCopyMethod>(ochre_wire::SecretCopy {
            from: from.to_owned(),
            to: to.to_owned(),
        })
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
pub(crate) fn save_attachment(
    client: &ochre_client::Client,
    name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    client
        .call_blocking::<ochre_wire::method::AttachmentPutMethod>(
            ochre_wire::workspace::AttachmentPut {
                name: name.to_owned(),
                data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes),
                snap_shot: None,
            },
        )
        .map(|saved| saved.file)
        .map_err(|e| engine_text(&e))
}

/// The tools lists the render path asked for, by thread and project.
type ToolsKey = (Option<ochre_core::ThreadId>, Option<ochre_core::ProjectId>);

#[derive(Default)]
pub(crate) struct ToolsCache(
    std::sync::Mutex<
        std::collections::HashMap<ToolsKey, std::sync::Arc<ochre_wire::tools::ToolsList>>,
    >,
);

type RootKey = (Option<ochre_core::ThreadId>, Option<ochre_core::ProjectId>);

/// The folders the render path asked the host for, by thread and project.
#[derive(Default)]
pub(crate) struct RootsCache(
    std::sync::Mutex<std::collections::HashMap<RootKey, Option<std::path::PathBuf>>>,
);

impl RootsCache {
    pub(crate) fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// How long a thread's repositories read from the host stay good for the render path.
const THREAD_REPOSITORIES_FRESH: std::time::Duration = std::time::Duration::from_secs(2);

type ThreadRepositories = (
    std::time::Instant,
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
}

impl RepositoryCache {
    pub(crate) fn clear(&self) {
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.clear_projects();
    }

    pub(crate) fn clear_projects(&self) {
        self.projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

impl AppState {
    /// Forgets what the host told the render path (tools, folders): a commit, a settings
    /// change or a catalog change may have changed it.
    pub(crate) fn clear_host_reads(&self) {
        self.tools_cache.clear();
        self.roots_cache.clear();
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
        if let Some((at, found)) = self
            .repository_cache
            .threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread)
            && at.elapsed() < THREAD_REPOSITORIES_FRESH
        {
            return found.clone();
        }
        let found = std::sync::Arc::new(
            self.call_text::<ochre_wire::method::ThreadRepositories>(ochre_wire::ThreadParams {
                thread_id: thread.clone(),
            })
            .map(|found| found.folders)
            .unwrap_or_default(),
        );
        self.repository_cache
            .threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread.clone(), (std::time::Instant::now(), found.clone()));
        found
    }

    /// The GitHub repository a project's primary remote points at.
    pub(crate) fn project_repository(
        &self,
        project: &ochre_core::ProjectId,
    ) -> Option<ochre_wire::prompt_link::Repository> {
        if let Some(found) = self
            .repository_cache
            .projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(project)
        {
            return found.clone();
        }
        let found = self
            .call_text::<ochre_wire::method::ProjectRepositoryRead>(
                ochre_wire::projects::ProjectParams {
                    project_id: project.clone(),
                },
            )
            .ok()
            .and_then(|found| found.repository);
        self.repository_cache
            .projects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(project.clone(), found.clone());
        found
    }

    /// The project whose primary remote is this GitHub repository.
    pub(crate) fn project_for_repository(
        &self,
        repository: &ochre_wire::prompt_link::Repository,
    ) -> Option<ochre_core::ProjectId> {
        self.call_text::<ochre_wire::method::ProjectForRepository>(repository.clone())
            .ok()
            .and_then(|found| found.project_id)
    }

    /// The folder a thread works in (else a project's root), as the host names it.
    pub(crate) fn workspace_root_of(
        &self,
        thread: Option<&ochre_core::ThreadId>,
        project: Option<&ochre_core::ProjectId>,
    ) -> Option<std::path::PathBuf> {
        let key = (thread.cloned(), project.cloned());
        if let Some(found) = self
            .roots_cache
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return found.clone();
        }
        let found =
            self.call_text::<ochre_wire::method::WorkspaceRoot>(
                ochre_wire::workspace::Root::thread(key.0.clone(), key.1.clone()),
            )
            .ok()
            .and_then(|r| r.path)
            .map(std::path::PathBuf::from);
        self.roots_cache
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, found.clone());
        found
    }

    /// The workspace the composer's subject works in: its thread, else its draft's project.
    /// The decoded image of a host file, at most `edge` pixels on its longer side.
    pub(crate) fn thumb(&self, asset: ochre_wire::workspace::AssetRef, edge: u32) -> rune::Pixels {
        self.thumbs.get(&self.client, &asset, edge)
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
    pub(crate) fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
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
        if let Some(list) = self
            .tools_cache
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return list.clone();
        }
        let list = self
            .call_text::<ochre_wire::method::ToolsListMethod>(ochre_wire::tools::ToolsListParams {
                thread_id: key.0.clone(),
                project_id: key.1.clone(),
            })
            .map(ochre_wire::tools::ToolsListed::into_list)
            .unwrap_or(ochre_wire::tools::ToolsList {
                mcp_servers: vec![],
                skills: vec![],
            });
        let list = std::sync::Arc::new(list);
        self.tools_cache
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, list.clone());
        list
    }

    /// Saves an MCP server (or with no `server` removes it); the error is what the page shows.
    pub(crate) fn save_mcp_server_via_client(
        &self,
        params: ochre_wire::tools::SaveServer,
    ) -> Result<(), String> {
        self.call_engine::<ochre_wire::method::McpServerSave>(params)
            .map(|_| ())
    }
}
