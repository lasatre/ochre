//! T3's branch mismatch banner (`branchMismatchBannerItem`): the local checkout moved off the
//! branch a thread last ran on. "Restore branch" checks the thread's branch out again; sending
//! anyway continues on the current one.

use ochre_i18n::{jsx, t};
use rune::{Tx, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// The branch a thread last ran on and the one checked out now, when they differ.
pub(crate) struct Mismatch {
    pub(crate) thread_branch: String,
    pub(crate) current_branch: String,
}

impl AppState {
    /// A local thread (no worktree) whose checkout moved off the branch it last ran on.
    pub(crate) fn branch_mismatch(&self) -> Option<Mismatch> {
        let thread = &self.thread.as_ref()?.summary.thread;
        if thread.worktree.is_some() || !self.lists_own_branch() {
            return None;
        }
        let current = self.current_branch()?;
        let recorded = self.memory.thread_branches.get(thread.id.as_str())?;
        (recorded != &current).then(|| Mismatch {
            thread_branch: recorded.clone(),
            current_branch: current,
        })
    }

    /// Notes the branch the open local thread runs on: when it is first seen, and on a send
    /// (which continues on whatever is checked out).
    pub(crate) fn record_thread_branch(&mut self, force: bool) {
        let Some(thread) = self.thread.as_ref().map(|t| &t.summary.thread) else {
            return;
        };
        if thread.worktree.is_some() || !self.lists_own_branch() {
            return;
        }
        let id = thread.id.to_string();
        let Some(current) = self.current_branch() else {
            return;
        };
        if force || !self.memory.thread_branches.contains_key(&id) {
            self.memory.set_thread_branch(&id, &current);
        }
    }

    /// "Restore branch": checks the thread's branch out again.
    pub(crate) fn restore_thread_branch(&mut self) {
        let Some(mismatch) = self.branch_mismatch() else {
            return;
        };
        if self.branch_busy || self.switch_blocked() {
            return;
        }
        let Some(scope) = self.switch_scope() else {
            return;
        };
        self.branch_busy = true;
        self.chat.restoring_branch = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::GitRefSwitch>(ochre_wire::git::SwitchParams {
                    scope,
                    name: mismatch.thread_branch,
                    create: false,
                })
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            crate::app::Incoming::BranchSwitched {
                result,
                create: false,
            }
        });
    }
}

pub(crate) fn banner(state: &AppState, kit: &Kit) -> Option<rune::El> {
    let mismatch = state.branch_mismatch()?;
    let thread_id = state.thread.as_ref()?.summary.thread.id.to_string();
    let key = format!(
        "branch\u{0}{thread_id}\u{0}{}\u{0}{}",
        mismatch.thread_branch, mismatch.current_branch
    );
    if state.chat.dismissed_banners.contains(&key) {
        return None;
    }
    let restoring = state.chat.restoring_branch;
    let tooltip = t!(
        "This thread last ran on {threadBranch}. Sending will continue on {currentBranch}.",
        threadBranch = mismatch.thread_branch.as_str(),
        currentBranch = mismatch.current_branch.as_str()
    );
    let dismiss = t!("Dismiss branch change notice");
    Some(
        row()
            .key("branch-mismatch")
            .role("status")
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .child(glyph(&icons::GIT_BRANCH, 14.0, kit.c.info.icon))
            .child(
                row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(jsx!("Branch changed from"))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    )
                    .child(
                        text(mismatch.thread_branch.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .help(tooltip)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    ),
            )
            .child(
                Button::new(if restoring {
                    jsx!("Restoring...")
                } else {
                    jsx!("Restore branch")
                })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .disabled(restoring || state.switch_blocked())
                .on_press(|state: &mut AppState| state.restore_thread_branch())
                .build(kit)
                .key("branch-restore"),
            )
            .child(
                el().key("branch-mismatch-dismiss")
                    .role("button")
                    .label(dismiss.clone())
                    .help(dismiss)
                    .size(tap(24.0), tap(24.0))
                    .center()
                    .radius(kit.radius.sm)
                    .focusable(true)
                    .hover(kit.c.hover)
                    .on_press_tx(move |state: &mut AppState, _: &mut Tx| {
                        state.chat.dismissed_banners.insert(key.clone());
                    })
                    .child(glyph(&icons::CLOSE, 13.0, kit.c.icon_muted)),
            ),
    )
}
