//! Where the window's projects, thread lists and open threads come from.
//!
//! By default the client's replica, fed by the host's stream: the open thread (and each open side
//! chat) is a watch, so its timeline arrives as events and text deltas and never again as a whole.
//! `OCHRE_THREAD_SOURCE=engine` reads the engine directly instead, so a regression of the new path
//! can be bisected against the old one (ADR-033, S28). The switch goes when the engine leaves
//! `AppState`.

use crate::app::AppState;
use ochre_client::ThreadWatch;
use ochre_core::{Project, ThreadId};
use ochre_wire::{ThreadSummary, ThreadView};
use std::time::Duration;

/// How long opening a thread waits for its history on the in-process link, where it is a hop
/// away; past that the thread shows as loading until the snapshot lands.
const OPEN_WAIT: Duration = Duration::from_secs(2);

/// What the live-session answer was asked for: the thread, whether it runs, and how many
/// approvals and child threads it has.
pub(crate) type LiveKey = (ThreadId, bool, usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThreadSource {
    Replica,
    Engine,
}

impl ThreadSource {
    pub(crate) fn from_env() -> Self {
        match std::env::var("OCHRE_THREAD_SOURCE").as_deref() {
            Ok("engine") => Self::Engine,
            _ => Self::Replica,
        }
    }
}

impl AppState {
    pub(crate) fn read_projects(&self) -> Vec<Project> {
        match self.thread_source {
            ThreadSource::Replica => self.client.list_projects(),
            ThreadSource::Engine => self.ochre.list_projects(),
        }
    }

    /// Every project's threads, newest first.
    pub(crate) fn read_threads(&self, include_archived: bool) -> Vec<ThreadSummary> {
        match self.thread_source {
            ThreadSource::Replica => self.client.list_threads(include_archived),
            ThreadSource::Engine => self.ochre.list_threads(None, include_archived),
        }
    }

    pub(crate) fn read_summaries(&self, ids: &[ThreadId]) -> Vec<ThreadSummary> {
        match self.thread_source {
            ThreadSource::Replica => ids
                .iter()
                .filter_map(|id| self.client.summary(id))
                .collect(),
            ThreadSource::Engine => self.ochre.thread_summaries(ids),
        }
    }

    /// A thread's history: from the replica when this window watches the thread.
    pub(crate) fn read_view(&self, id: &ThreadId) -> Option<ThreadView> {
        match self.thread_source {
            ThreadSource::Replica => self.client.thread(id),
            ThreadSource::Engine => self.ochre.read_thread(id),
        }
    }

    /// The thread's summary, watched or not.
    pub(crate) fn client_or_engine_summary(&self, id: &ThreadId) -> Option<ThreadSummary> {
        match self.thread_source {
            ThreadSource::Replica => self.client.summary(id),
            ThreadSource::Engine => self.ochre.read_thread(id).map(|view| view.summary),
        }
    }

    /// Whether the thread exists (watched or not).
    pub(crate) fn thread_exists(&self, id: &ThreadId) -> bool {
        match self.thread_source {
            ThreadSource::Replica => self.client.summary(id).is_some(),
            ThreadSource::Engine => self.ochre.read_thread(id).is_some(),
        }
    }

    /// Follows the thread's stream and waits (briefly) for its history; `None` when the thread
    /// is gone or the engine is read directly.
    pub(crate) fn watch_thread(&self, id: &ThreadId) -> Option<ThreadWatch> {
        if self.thread_source == ThreadSource::Engine || !self.thread_exists(id) {
            return None;
        }
        let watch = self.client.watch(id);
        self.client.thread_ready_blocking(id, OPEN_WAIT);
        Some(watch)
    }

    /// Makes the open thread's watch follow `selected`: the old one is dropped (and the host
    /// stops sending that thread) once the new one is held.
    pub(crate) fn sync_thread_watch(&mut self) {
        if self.thread_source == ThreadSource::Engine {
            return;
        }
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
        let live = match self.thread_source {
            ThreadSource::Engine => self.ochre.has_live_session(&id),
            ThreadSource::Replica => self
                .client
                .call_blocking::<ochre_wire::method::ThreadHasLiveSession>(
                    ochre_wire::ThreadParams { thread_id: id },
                )
                .map(|flag| flag.value)
                // A host that cannot say is taken to run it: no "provider is not running" notice.
                .unwrap_or(true),
        };
        self.live_session = Some((key, live));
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
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home =
            std::env::temp_dir().join(format!("ochre-source-test-{}-{n}", std::process::id()));
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: None,
                opencode_binary: None,
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(rt));
        AppState::new(ochre, rt.handle().clone())
    }

    /// A command through the window's own client, so the replica holds its effect on return.
    fn run(state: &AppState, command: Command) {
        state
            .rt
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
        assert_eq!(state.client.watched(), 1);
        assert_eq!(
            state.thread.as_ref().map(|t| &t.summary.thread.id),
            Some(&a)
        );

        // Switching hands the stream over: the first thread's items are dropped.
        state.selected = Some(b.clone());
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
