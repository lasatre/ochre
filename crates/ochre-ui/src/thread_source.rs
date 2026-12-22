//! Where the window's projects, thread lists and open threads come from.
//!
//! The client's replica, fed by the host's stream: the open thread (and each open side chat) is a
//! watch, so its timeline arrives as events and text deltas and never again as a whole.

use crate::app::AppState;
use ochre_client::ThreadWatch;
use ochre_core::{Project, ThreadId};
use ochre_wire::{ThreadSummary, ThreadView};

/// What the live-session answer was asked for: the thread, whether it runs, and how many
/// approvals and child threads it has.
pub(crate) type LiveKey = (ThreadId, bool, usize, usize);

impl AppState {
    pub(crate) fn read_projects(&self) -> Vec<Project> {
        self.client.list_projects()
    }

    /// Every project's threads, newest first.
    pub(crate) fn read_threads(&self, include_archived: bool) -> Vec<ThreadSummary> {
        self.client.list_threads(include_archived)
    }

    pub(crate) fn read_summaries(&self, ids: &[ThreadId]) -> Vec<ThreadSummary> {
        ids.iter()
            .filter_map(|id| self.client.summary(id))
            .collect()
    }

    /// A thread's history: from the replica when this window watches the thread.
    pub(crate) fn read_view(&self, id: &ThreadId) -> Option<ThreadView> {
        self.client.thread(id)
    }

    /// The thread's summary, watched or not.
    pub(crate) fn client_or_engine_summary(&self, id: &ThreadId) -> Option<ThreadSummary> {
        self.client.summary(id)
    }

    /// Whether the thread exists (watched or not).
    pub(crate) fn thread_exists(&self, id: &ThreadId) -> bool {
        self.client.summary(id).is_some()
    }

    /// Follows the thread's stream; `None` when the thread is gone. Its history arrives a moment
    /// later (the timeline shows a loading row until it does).
    pub(crate) fn watch_thread(&self, id: &ThreadId) -> Option<ThreadWatch> {
        if !self.thread_exists(id) {
            return None;
        }
        Some(self.client.watch(id))
    }

    /// Makes the open thread's watch follow `selected`: the old one is dropped (and the host
    /// stops sending that thread) once the new one is held.
    pub(crate) fn sync_thread_watch(&mut self) {
        let held = self.thread_watch.as_ref().map(ThreadWatch::thread_id);
        if held == self.selected.as_ref() {
            return;
        }
        self.thread_watch = self.selected.clone().and_then(|id| self.watch_thread(&id));
    }

    /// Whether the thread's provider session runs. The answer comes from the host and is asked
    /// again only when something that decides it changed, so a refresh costs nothing most times.
    pub(crate) fn refresh_live_session(&mut self) {
        let Some(thread) = &self.thread else {
            self.live_session = None;
            return;
        };
        let id = thread.summary.thread.id.clone();
        let pending = thread
            .requests
            .iter()
            .filter(|r| r.decision.is_none())
            .count();
        let children = self
            .threads
            .iter()
            .filter(|s| ochre_core::side_chat::child_parent(&s.thread) == Some(&id))
            .count();
        let key = (id.clone(), self.is_running(), pending, children);
        if self.live_session.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        // Taken to run until the host says otherwise: no "provider is not running" notice meanwhile
        // (or when it cannot say).
        self.live_session = Some((key.clone(), true));
        self.call_then::<ochre_wire::method::ThreadHasLiveSession>(
            ochre_wire::ThreadParams { thread_id: id },
            move |state, answer| {
                if let (Ok(flag), Some((held, live))) = (answer, state.live_session.as_mut())
                    && *held == key
                {
                    *live = flag.value;
                }
            },
        );
    }

    /// The thread's session is being let go: its card and menu change before the host answers.
    pub(crate) fn session_let_go(&mut self, id: &ThreadId) {
        if let Some(((thread, ..), live)) = &mut self.live_session
            && thread == id
        {
            *live = false;
        }
    }

    /// Whether the open thread's provider session runs.
    pub(crate) fn has_live_session(&self, id: &ThreadId) -> bool {
        self.live_session
            .as_ref()
            .filter(|((thread, ..), _)| thread == id)
            .is_none_or(|(_, live)| *live)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use ochre_core::{Command, PermissionMode, ProjectId, ProviderKind, ThreadId};
    use ochre_engine::{Config, Ochre};
    use ochre_wire::{DispatchParams, method};

    fn state() -> AppState {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let home = crate::test_home::new("source");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt = crate::test_home::keep(rt);
        AppState::over_engine(ochre, rt.clone())
    }

    /// A command through the window's own client, so the replica holds its effect on return.
    fn run(state: &AppState, command: Command) {
        state
            .block_on(
                state
                    .client
                    .call::<method::Dispatch>(DispatchParams { command }),
            )
            .expect("command");
    }

    fn thread(state: &AppState, project: &ProjectId, title: &str) -> ThreadId {
        let id = ThreadId::new();
        run(
            state,
            Command::CreateThread {
                thread_id: id.clone(),
                project_id: project.clone(),
                title: title.into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                permission_mode: PermissionMode::Supervised,
                worktree: None,
                model_options: Default::default(),
                delegated_from: None,
                group: None,
            },
        );
        id
    }

    #[test]
    fn the_open_thread_is_a_watch_that_follows_the_selection_and_ends_with_it() {
        let mut state = state();
        let project = ProjectId::new();
        run(
            &state,
            Command::CreateProject {
                project_id: project.clone(),
                name: "p".into(),
                root: std::env::temp_dir().to_string_lossy().into_owned(),
            },
        );
        let (a, b) = (thread(&state, &project, "a"), thread(&state, &project, "b"));
        state.refresh();
        assert_eq!(state.projects.len(), 1);
        assert_eq!(state.threads.len(), 2);
        assert_eq!(state.client.watched(), 0);

        state.selected = Some(a.clone());
        state.refresh();
        // The history arrives a moment after the watch starts.
        state
            .client
            .thread_ready_blocking(&a, std::time::Duration::from_secs(5));
        state.refresh();
        assert_eq!(state.client.watched(), 1);
        assert_eq!(
            state.thread.as_ref().map(|t| &t.summary.thread.id),
            Some(&a)
        );

        // Switching hands the stream over: the first thread's items are dropped.
        state.selected = Some(b.clone());
        state.refresh();
        state
            .client
            .thread_ready_blocking(&b, std::time::Duration::from_secs(5));
        state.refresh();
        assert_eq!(state.client.watched(), 1);
        assert_eq!(
            state.thread.as_ref().map(|t| &t.summary.thread.id),
            Some(&b)
        );
        assert!(state.client.thread(&a).is_none());

        // A thread that is deleted closes itself; leaving the thread ends the watch.
        run(&state, Command::DeleteThread { thread_id: b });
        state.refresh();
        assert!(state.selected.is_none());
        assert_eq!(state.client.watched(), 0);
        assert_eq!(state.threads.len(), 1);
    }
}
