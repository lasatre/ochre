//! T3's worktree setup card (`WorktreeSetupCard`), while a new thread's worktree is made and
//! after a launch that failed or was cancelled: a header with the elapsed time, the stages
//! (fetch, checkout with the repository a multi-repository task folder is on, submodules, the
//! setup script, the agent) with their state, detail and elapsed time, a Details toggle, and
//! Work locally and Cancel while the launch can still be taken back. A running stage shows a
//! still mark: no spinner or shimmer, as nothing here repaints continuously.

use ochre_i18n::{jsx, t};
use ochre_wire::worktree_setup::{
    SetupParams, SetupPhase, SetupStageId, SetupStatus, WorktreeSetup,
};
use rune::{El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::view::{format_duration, glyph, now_millis};

impl AppState {
    /// Reads the setup of the launch under way (the draft's) or of the open thread's worktree,
    /// quickly while one runs. True when what shows changed.
    pub(crate) fn worktree_setup_tick(&mut self, clock: f64, tx: &mut rune::Tx) -> bool {
        let subject = match (&self.draft_project, &self.selected) {
            (Some(project), _) if self.launching => Some(SetupParams {
                project_id: Some(project.clone()),
                thread_id: None,
            }),
            (None, Some(thread)) => Some(SetupParams {
                project_id: None,
                thread_id: Some(thread.clone()),
            }),
            _ => None,
        };
        let mut changed = false;
        let running = self
            .setup_card
            .as_deref()
            .is_some_and(|s| s.phase == SetupPhase::Running);
        let mut ask = false;
        if self.setup_asked != subject {
            // What shows belonged to another subject.
            changed = self.setup_card.take().is_some() || changed;
            self.setup_asked.clone_from(&subject);
            ask = subject.is_some();
        } else if subject.is_some() && (running || self.launching) {
            ask = clock >= self.setup_next;
            crate::app::wake_every(clock, &mut self.setup_next, 0.25, tx);
        }
        if ask && let Some(params) = subject {
            let (client, sender, wake) =
                (self.client.clone(), self.sender.clone(), self.wake.clone());
            let _operation = self.rt.spawn(async move {
                let found = client
                    .call::<ochre_wire::method::WorktreeSetupRead>(params.clone())
                    .await
                    .ok()
                    .and_then(|read| read.setup);
                if sender
                    .send(crate::app::Incoming::SetupRead(params, found.map(Box::new)))
                    .is_ok()
                {
                    wake();
                }
            });
        }
        // The elapsed times tick by the second while the setup runs.
        let second = if running { now_millis() / 1000 } else { 0 };
        if second != self.setup_second {
            self.setup_second = second;
            changed = true;
        }
        changed
    }

    /// The host's answer to the setup read: a finished launch is quiet; one that did not make it
    /// stays to say why.
    pub(crate) fn setup_read(
        &mut self,
        subject: SetupParams,
        found: Option<Box<WorktreeSetup>>,
    ) -> bool {
        if self.setup_asked.as_ref() != Some(&subject) {
            return false;
        }
        let found = found.filter(|s| {
            subject.thread_id.is_none()
                || matches!(s.phase, SetupPhase::Running | SetupPhase::Failed)
        });
        if found == self.setup_card {
            return false;
        }
        self.setup_card = found;
        true
    }

    /// Cancel on the card: the launch stops at its next stage boundary and its worktree goes.
    pub(crate) fn cancel_worktree_setup(&mut self) {
        if let Some(project) = self.draft_project.clone() {
            self.call_then::<ochre_wire::method::WorktreeSetupCancel>(
                ochre_wire::projects::ProjectParams {
                    project_id: project,
                },
                |_, _| {},
            );
        }
    }

    /// Work locally: the same, then the message is sent again in the project's own folder.
    pub(crate) fn work_locally(&mut self) {
        let Some(project) = self.draft_project.clone() else {
            return;
        };
        self.call_then::<ochre_wire::method::WorktreeSetupCancel>(
            ochre_wire::projects::ProjectParams {
                project_id: project,
            },
            |state, answer| {
                if answer.is_ok_and(|answer| answer.cancelled) {
                    state.launch_locally_after_cancel = true;
                }
            },
        );
    }
}

fn stage_label(setup: &WorktreeSetup, id: SetupStageId) -> String {
    match id {
        SetupStageId::Fetch => t!("Fetch base branch"),
        SetupStageId::Checkout => t!("Check out files"),
        SetupStageId::Submodules => t!("Init submodules"),
        SetupStageId::Script => setup
            .script
            .as_ref()
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| t!("Run setup script")),
        SetupStageId::Agent => t!("Start agent"),
    }
}

fn header_label(setup: &WorktreeSetup) -> String {
    match setup.phase {
        SetupPhase::Running => t!("Setting up worktree…"),
        SetupPhase::Done => {
            if setup.stages.iter().any(|s| s.status == SetupStatus::Failed) {
                t!("Worktree ready, setup script failed")
            } else {
                t!("Worktree ready")
            }
        }
        SetupPhase::Failed => t!("Worktree setup failed"),
        SetupPhase::Cancelled => t!("Worktree setup cancelled"),
    }
}

fn elapsed(started: Option<i64>, ended: Option<i64>, running: bool) -> Option<String> {
    let started = started?;
    let end = ended.or_else(|| running.then(now_millis))?;
    Some(format_duration((end - started).max(0)))
}

/// What the card's buttons do; the thread's card has none beyond Details.
pub(crate) struct Controls {
    pub(crate) details_open: bool,
    /// Cancel and Work locally, while the draft's launch can still be taken back.
    pub(crate) can_cancel: bool,
}

pub(crate) fn card(setup: &WorktreeSetup, controls: &Controls, kit: &Kit) -> El {
    let running = setup.phase == SetupPhase::Running;
    let mut stages = col().w_full().gap(2.0);
    for stage in &setup.stages {
        let (icon, tone) = match stage.status {
            SetupStatus::Done => (&icons::CHECK, kit.c.icon_muted),
            SetupStatus::Running => (&icons::CLOCK, kit.c.text_base),
            SetupStatus::Skipped => (&icons::MINUS, kit.c.icon_muted),
            SetupStatus::Failed => (&icons::CLOSE, kit.c.danger.fg),
            SetupStatus::Warning => (&icons::ALERT, kit.c.warning.fg),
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
        let time = match stage.status {
            SetupStatus::Pending | SetupStatus::Skipped => None,
            _ => elapsed(stage.started_at, stage.ended_at.or(setup.ended_at), running),
        };
        let label_color = match stage.status {
            SetupStatus::Pending => kit.c.text_faint,
            SetupStatus::Failed => kit.c.danger.fg,
            SetupStatus::Warning => kit.c.warning.fg,
            _ => kit.c.text_muted,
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
                    text(stage_label(setup, stage.id))
                        .font(kit.ty.small)
                        .color(label_color)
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
                }))
                .children(time.map(|t| text(t).font(kit.ty.small).color(kit.c.text_muted))),
        );
    }
    let header_color = match setup.phase {
        SetupPhase::Failed => kit.c.danger.fg,
        SetupPhase::Done => kit.c.warning.fg,
        _ => kit.c.text_muted,
    };
    let total = elapsed(Some(setup.started_at), setup.ended_at, running);
    let mut buttons = row().w_full().gap(2.0).center_y().child(
        Button::new(jsx!("Details"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .icon(if controls.details_open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            })
            .on_press(|state: &mut AppState| state.setup_details = !state.setup_details)
            .build(kit)
            .key("worktree-setup-details"),
    );
    if controls.can_cancel {
        buttons = buttons
            .child(
                Button::new(jsx!("Work locally"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .icon(&icons::FOLDER)
                    .on_press(|state: &mut AppState| state.work_locally())
                    .build(kit)
                    .key("worktree-setup-local"),
            )
            .child(
                Button::new(jsx!("Cancel"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .icon(&icons::CLOSE)
                    .on_press(|state: &mut AppState| state.cancel_worktree_setup())
                    .build(kit)
                    .key("worktree-setup-cancel"),
            );
    }
    let mut out = col()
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
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(header_label(setup))
                        .font(kit.ty.small_medium)
                        .color(header_color),
                )
                .child(el().grow(1.0))
                .children(total.map(|t| text(t).font(kit.ty.small).color(kit.c.text_muted))),
        )
        .child(stages);
    if setup.phase == SetupPhase::Failed
        && let Some(error) = &setup.error
    {
        out = out.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    }
    out = out.child(buttons);
    if controls.details_open {
        let mut dl = col().w_full().gap(2.0).px(4.0);
        let mut line = |label: String, value: &Option<String>| {
            if let Some(value) = value {
                dl = std::mem::replace(&mut dl, col()).child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(
                            text(label)
                                .font(kit.ty.small)
                                .color(kit.c.text_base)
                                .w(56.0),
                        )
                        .child(
                            text(value.clone())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate()
                                .shrink()
                                .min_w(0.0),
                        ),
                );
            }
        };
        line(jsx!("Branch"), &setup.branch);
        line(jsx!("Base", context = "git base branch"), &setup.base_ref);
        line(jsx!("Path"), &setup.path);
        line(
            jsx!("Setup", context = "setup script"),
            &setup.script.as_ref().map(|(_, command)| command.clone()),
        );
        out = out.child(dl);
    }
    out
}
