//! T3's worktree setup card (`WorktreeSetupCard`), while a new thread's worktree is made: a
//! header and the stages with their state and detail, such as the repository a multi-repository
//! task folder is on ("api (2 of 3)"). A stage that is running shows a still mark: no spinner,
//! as nothing here repaints continuously.

use ochre_engine::worktree_setup::{SetupStageId, SetupStatus, WorktreeSetup};
use ochre_i18n::t;
use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

impl AppState {
    /// Reads the setup stages of the launch under way, quickly while one is. True when they
    /// changed.
    pub(crate) fn worktree_setup_tick(&mut self, clock: f64, tx: &mut rune::Tx) -> bool {
        let Some(project) = self.draft_project.clone().filter(|_| self.launching) else {
            return self.setup_card.take().is_some();
        };
        crate::app::wake_every(clock, &mut self.setup_next, 0.25, tx);
        let now = self.ochre.worktree_setup(&project).map(Box::new);
        if now == self.setup_card {
            return false;
        }
        self.setup_card = now;
        true
    }
}

fn stage_label(id: SetupStageId) -> String {
    match id {
        SetupStageId::Fetch => t!("Fetch base branch"),
        SetupStageId::Checkout => t!("Check out files"),
    }
}

pub(crate) fn card(setup: &WorktreeSetup, kit: &Kit) -> El {
    let mut stages = col().w_full().gap(2.0);
    for stage in &setup.stages {
        let (icon, tone) = match stage.status {
            SetupStatus::Done => (&icons::CHECK, kit.c.icon_muted),
            SetupStatus::Running => (&icons::CLOCK, kit.c.text_base),
            SetupStatus::Skipped => (&icons::MINUS, kit.c.icon_muted),
            SetupStatus::Pending => (&icons::CIRCLE_DOT, kit.c.icon_faint),
        };
        let trailing = match (stage.status, &stage.detail) {
            (SetupStatus::Pending, _) => None,
            (SetupStatus::Skipped, detail) => Some(
                detail
                    .clone()
                    .unwrap_or_else(|| t!("skipped", context = "worktree setup stage status")),
            ),
            (_, detail) => detail.clone(),
        };
        stages = stages.child(
            row()
                .key(format!("worktree-setup-{:?}", stage.id))
                .w_full()
                .h(24.0)
                .px(4.0)
                .gap(8.0)
                .center_y()
                .child(glyph(icon, 14.0, tone))
                .child(
                    text(stage_label(stage.id))
                        .font(kit.ty.small)
                        .color(if stage.status == SetupStatus::Pending {
                            kit.c.text_faint
                        } else {
                            kit.c.text_muted
                        })
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(el().grow(1.0))
                .children(trailing.map(|detail| {
                    text(detail)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0)
                })),
        );
    }
    col()
        .key("worktree-setup-card")
        .role("status")
        .label(t!("Worktree setup"))
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01)
        .child(
            text(t!("Setting up worktree…"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
        .child(stages)
}
