//! The thread menu's actions that belong to no other page: Mark unread, New thread on a
//! thread's branch, Copy > Thread, Project settings and T3's archive confirmation.

use ochre_core::{ProjectId, ThreadId};
use ochre_engine::source_control::Cta;
use ochre_i18n::{jsx, t};
use rune::{Tx, row};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

use crate::app::AppState;
use crate::view::non_empty_title;

impl AppState {
    /// The project a thread belongs to.
    pub(crate) fn project_of(&self, thread: &ThreadId) -> Option<ProjectId> {
        self.threads
            .iter()
            .chain(self.archived.iter())
            .find(|s| &s.thread.id == thread)
            .map(|s| s.thread.project_id.clone())
    }

    /// Whether a thread has a run that finished on its own, so "Mark unread" can offer itself.
    pub(crate) fn can_mark_unread(&self, thread: &ThreadId) -> bool {
        self.ochre
            .read(|s| ochre_core::merge::latest_completed_at(s, thread).is_some())
    }

    /// T3's `thread.mark-unread`.
    pub(crate) fn mark_thread_unread(&mut self, thread: ThreadId) {
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .mark_unread(&thread)
                .await
                .map_err(|error| error.to_string())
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
        tx.copy(format!("t3-thread://{thread}"));
        self.toast(t!("Thread copied"), None, false, Cta::None);
    }

    /// The sidebar's New thread button (T3's `handleNewThreadClick`): the one scoped project,
    /// or with Shift (or a single open project) the current project, else the project picker.
    pub(crate) fn sidebar_new_thread(&mut self, shift: bool, tx: &mut Tx) {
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
        let ochre = self.ochre.clone();
        self.spawn_unit(async move {
            ochre
                .disconnect_session(&thread)
                .await
                .map_err(|error| error.to_string())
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

    /// Archives a thread, asking first when "Archive confirmation" is on.
    pub(crate) fn request_archive(&mut self, thread: ThreadId) {
        if self.settings.confirm_thread_archive {
            self.header_menu_open = false;
            self.archive_confirm = Some(thread);
        } else {
            self.archive_thread(thread);
        }
    }

    pub(crate) fn confirm_archive(&mut self) {
        if let Some(thread) = self.archive_confirm.take() {
            self.archive_thread(thread);
        }
    }
}

pub(crate) fn archive_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let Some(thread_id) = &state.archive_confirm else {
        return;
    };
    let title = state
        .threads
        .iter()
        .find(|s| &s.thread.id == thread_id)
        .map(non_empty_title)
        .unwrap_or_default();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.archive_confirm = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Archive thread"))
                .on_press(|state: &mut AppState| state.confirm_archive())
                .build(kit)
                .key("archive-thread-confirm"),
        );
    Dialog::new(
        "archive-thread",
        t!("Archive thread \"{title}\"?", title = title.as_str()),
    )
    .width(440.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.archive_confirm = None)
    .child(actions)
    .build(kit, overlays);
}
