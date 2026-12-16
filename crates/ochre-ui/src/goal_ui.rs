//! The thread's goal above the composer (T3's `goalNowItem` and `presentProviderGoal`): what it
//! is pursuing, how many checks it has failed, and Resume and Clear.

use ochre_core::{GoalStatus, ProviderGoal};
use ochre_i18n::{jsx, t};
use rune::{El, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// T3's title for a goal: "Goal set" while it is active and nothing works on it.
fn title(goal: &ProviderGoal, working: bool) -> String {
    match goal.status {
        GoalStatus::Active if !working => t!("Goal set"),
        GoalStatus::Active => t!("Pursuing goal"),
        GoalStatus::Paused => t!("Goal paused"),
        GoalStatus::Blocked => t!("Goal blocked"),
        GoalStatus::UsageLimited => t!("Goal hit a usage limit"),
        GoalStatus::BudgetLimited => t!("Goal reached its token budget"),
        GoalStatus::Complete => t!("Goal complete"),
    }
}

/// The usage line: what the provider counted.
fn usage(goal: &ProviderGoal) -> Option<String> {
    (goal.checks > 0).then(|| {
        t!(
            "{count, plural, one {{count} check} other {{count} checks}}",
            count = goal.checks
        )
    })
}

/// The heading: the title, and the usage after a dot.
pub(crate) fn heading(goal: &ProviderGoal, working: bool) -> String {
    match usage(goal) {
        Some(usage) => format!("{} · {usage}", title(goal, working)),
        None => title(goal, working),
    }
}

impl AppState {
    /// Sends a goal command as a message (T3's `onSendCommand`); a failure says which.
    fn send_goal_command(&mut self, command: &'static str, failure: String) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .steer(&thread, command)
                .await
                .map_err(|e| format!("{failure} {}", crate::client_calls::engine_text(&e)))
        });
    }
}

pub(crate) fn banner(state: &AppState, kit: &Kit) -> Option<El> {
    let thread = state.thread.as_ref()?;
    let goal = thread.summary.thread.goal.as_ref()?;
    let working = state.is_running();
    let heading = heading(goal, working);
    let link = |key: &'static str, label: String, color: rune::Color, on: fn(&mut AppState)| {
        el_button(key, label, color, kit, on)
    };
    let mut actions = row().gap(8.0).center_y();
    if goal.can_resume() && !working {
        actions = actions.child(link(
            "goal-resume",
            jsx!("Resume", context = "verb, resumes the goal"),
            kit.c.text_accent,
            |state| state.send_goal_command("/goal resume", t!("Failed to resume goal.")),
        ));
    }
    actions = actions.child(link(
        "goal-clear",
        jsx!("Clear", context = "verb, clears the goal"),
        kit.c.text_muted,
        |state| state.send_goal_command("/goal clear", t!("Failed to clear goal.")),
    ));
    Some(
        row()
            .key("thread-goal")
            .role("status")
            .label(heading.clone())
            .help(t!("Goal objective") + ": " + &goal.objective)
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .child(glyph(&icons::TARGET, 14.0, kit.c.info.icon))
            .child(
                rune::col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        text(heading)
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(goal.objective.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .truncate(),
                    ),
            )
            .child(actions),
    )
}

fn el_button(
    key: &'static str,
    label: String,
    color: rune::Color,
    kit: &Kit,
    on: fn(&mut AppState),
) -> El {
    rune::el()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .px(6.0)
        .py(2.0)
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press(on)
        .child(text(label).font(kit.ty.small).color(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_follow_t3s_presentation() {
        let mut goal = ProviderGoal::active("ship it", 0);
        assert_eq!(heading(&goal, false), "Goal set");
        assert_eq!(heading(&goal, true), "Pursuing goal");
        goal.checks = 1;
        assert_eq!(heading(&goal, true), "Pursuing goal · 1 check");
        goal.checks = 3;
        goal.status = GoalStatus::Complete;
        assert_eq!(heading(&goal, false), "Goal complete · 3 checks");
        goal.status = GoalStatus::Blocked;
        assert_eq!(heading(&goal, false), "Goal blocked · 3 checks");
    }
}
