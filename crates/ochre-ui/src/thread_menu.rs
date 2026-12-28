//! The thread menu's actions that belong to no other page: Mark unread, New thread on a
//! thread's branch, Copy > Thread, and Project settings.

use ochre_core::{ProjectId, ThreadId};
use ochre_i18n::t;
use ochre_wire::source_control::Cta;
use rune::Tx;

use crate::app::AppState;

impl AppState {
    /// The project a thread belongs to.
    pub(crate) fn project_of(&self, thread: &ThreadId) -> Option<ProjectId> {
        self.threads
            .iter()
            .chain(self.archived.iter())
            .find(|s| &s.thread.id == thread)
            .map(|s| s.thread.project_id.clone())
    }

    /// Whether "Mark unread" can offer itself: a run finished on its own, and the latest one was
    /// neither stopped nor a scheduled check that said nothing (those never read as unread).
    pub(crate) fn can_mark_unread(&self, thread: &ThreadId) -> bool {
        self.summary_of(thread)
            .is_some_and(|s| s.has_completed_turn && !s.notice.quiet)
    }

    /// T3's `thread.toggleRead`: the open thread's unread dot goes out or comes back. `false`
    /// when it has nothing to toggle (the key then goes on).
    pub(crate) fn toggle_selected_read(&mut self) -> bool {
        let Some(id) = self.selected.clone() else {
            return false;
        };
        if self.summary_of(&id).is_some_and(|s| s.unread) {
            self.bg.held_unread = None;
            self.visit_thread_now(id);
            return true;
        }
        if self.can_mark_unread(&id)
            && self
                .summary_of(&id)
                .is_some_and(|s| s.activity == ochre_core::ThreadActivity::Idle)
        {
            self.mark_thread_unread(id);
            return true;
        }
        false
    }

    /// T3's `thread.mark-unread`.
    pub(crate) fn mark_thread_unread(&mut self, thread: ThreadId) {
        if self.selected.as_ref() == Some(&thread) {
            self.bg.held_unread = Some(thread.clone());
        }
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .mark_unread(&thread)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
    }

    /// T3's "New thread on {branch}": a draft that works in the thread's worktree.
    pub(crate) fn new_thread_on_branch(&mut self, thread: ThreadId) {
        let Some((project, path)) = self
            .threads
            .iter()
            .chain(self.archived.iter())
            .find(|s| s.thread.id == thread)
            .and_then(|s| {
                Some((
                    s.thread.project_id.clone(),
                    s.thread.worktree.as_ref()?.path.clone(),
                ))
            })
        else {
            return;
        };
        self.new_thread(project);
        self.draft_worktree = false;
        self.draft_worktree_path = Some(path);
        self.draft_start_from_origin = false;
        self.sync_refs(false);
    }

    /// T3's Copy > Thread: a link to the thread, which a message or a chip opens.
    pub(crate) fn copy_thread_link(&mut self, thread: ThreadId, tx: &mut Tx) {
        tx.copy(ochre_wire::thread_link::thread_link(&thread));
        self.toast(t!("Thread copied"), None, false, Cta::None);
    }

    /// The sidebar's New thread button (T3's `handleNewThreadClick`): the one scoped project,
    /// or with Shift (or a single open project) the current project, else the project picker.
    pub(crate) fn sidebar_new_thread(&mut self, shift: bool, tx: &mut Tx) {
        let scoped = self.all_scope();
        if let [(place, project)] = scoped.as_slice()
            && *place != self.place
            && !shift
            && !self.settings.boring_sidebar
        {
            if self.bring_forward(place, tx) {
                self.new_thread(project.clone());
            }
            return;
        }
        let scope = self.scope();
        if !shift && !self.settings.boring_sidebar && scope.len() == 1 {
            let project = self
                .default_project()
                .filter(|p| scope.contains(p))
                .unwrap_or_else(|| scope[0].clone());
            self.new_thread(project);
            return;
        }
        let open = crate::projects::pickable(self).len();
        if (shift || open == 1 || self.projects.is_empty())
            && let Some(project) = self.default_project()
        {
            self.new_thread(project);
        } else if self.projects.is_empty() {
            self.open_add_project(tx);
        } else {
            self.open_new_thread_picker(tx);
        }
    }

    /// T3's tooltip lines for the New thread button.
    pub(crate) fn new_thread_tooltip(&self) -> String {
        let label = format!("{} (Ctrl+N)", t!("New thread"));
        let open = crate::projects::pickable(self).len();
        if open == 1 || self.projects.is_empty() {
            return label;
        }
        let hint = match self.shortcut_label("chat.newLocal") {
            Some(shortcut) => t!(
                "New thread in current project: Shift+click ({shortcut})",
                shortcut = shortcut
            ),
            None => t!("New thread in current project: Shift+click"),
        };
        format!("{label}\n{hint}")
    }

    /// T3's "Restart agent session": the provider session is let go (a running turn stops) and
    /// the next message starts a fresh one; the conversation stays.
    pub(crate) fn restart_agent_session(&mut self) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        self.session_let_go(&thread);
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .disconnect_session(&thread)
                .await
                .map_err(|error| crate::client_calls::engine_text(&error))
        });
        self.toast(
            t!("Agent session will restart"),
            Some(t!(
                "Your next message restarts the agent. This conversation is kept."
            )),
            false,
            Cta::None,
        );
    }
}
