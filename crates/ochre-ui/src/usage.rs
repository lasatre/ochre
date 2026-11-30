//! T3's usage surfaces: the thread details card with its Context bar
//! (`chat/ThreadDetailsUsage.tsx`) and the "Usage limit reached" banner
//! (`chat/UsageLimitRecoveryBanner.tsx`).

use chrono::{Local, TimeZone};
use ochre_core::{ContextUsage, Millis, Thread};
use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// T3's token counts: `950`, `4.5k`, `45k`, `1.2m`.
pub(crate) fn tokens(n: u64) -> String {
    let trim = |s: String| s.trim_end_matches(".0").to_owned();
    match n {
        n if n < 1000 => n.to_string(),
        n if n < 10_000 => format!("{}k", trim(format!("{:.1}", n as f64 / 1000.0))),
        n if n < 999_500 => format!("{}k", (n as f64 / 1000.0).round()),
        n => format!("{}m", trim(format!("{:.1}", n as f64 / 1_000_000.0))),
    }
}

/// Percent of the window used, capped at 100.
pub(crate) fn used_percent(c: &ContextUsage) -> Option<f32> {
    let window = c.window.filter(|w| *w > 0)?;
    Some((c.used as f32 / window as f32 * 100.0).min(100.0))
}

/// T3's local time: "3:05 PM" today, "tomorrow at 3:05 PM", else the date and time.
pub(crate) fn when(at: Millis, now: Millis) -> String {
    let (Some(at), Some(now)) = (
        Local.timestamp_millis_opt(at).single(),
        Local.timestamp_millis_opt(now).single(),
    ) else {
        return String::new();
    };
    let time = at.format("%-I:%M %p").to_string();
    let days = (at.date_naive() - now.date_naive()).num_days();
    match days {
        0 => time,
        1 => format!("tomorrow at {time}"),
        _ => format!("{} {time}", at.format("%-m/%-d/%Y")),
    }
}

/// The thread details card: T3's floating card with the Workspace and branch rows and the
/// Context row.
pub(crate) fn details_card(state: &AppState, thread: &Thread, kit: &Kit) -> Option<El> {
    // T3 lists the project's actions under the workspace row; without git they stand alone.
    let actions = crate::actions::details_row(state, kit);
    let branch = if state.is_git_folder() {
        crate::branches::details_rows(state, kit, actions)
    } else {
        actions
    };
    let git = crate::git_actions::details_rows(state, kit);
    let branch = match (branch, git) {
        (Some(b), Some(g)) => Some(col().w_full().child(b).child(g)),
        (b, g) => b.or(g),
    };
    let context = thread.context.as_ref().map(|c| context_row(c, kit));
    if branch.is_none() && context.is_none() {
        return None;
    }
    let divider = (branch.is_some() && context.is_some())
        .then(|| el().w_full().h(1.0).my(4.0).fill(kit.c.border_muted));
    Some(
        col()
            .key("thread-details")
            .w(280.0)
            .padding(6.0)
            .radius(16.0)
            .fill(kit.c.surface_float)
            .border(1.0, kit.c.border_muted)
            .children(branch)
            .children(divider)
            .children(context),
    )
}

fn context_row(context: &ContextUsage, kit: &Kit) -> El {
    let percent = used_percent(context);
    let (fill, value_color) = match percent {
        Some(p) if p >= 90.0 => (kit.c.danger.fg, kit.c.danger.fg),
        Some(p) if p >= 80.0 => (kit.c.warning.fg, kit.c.warning.fg),
        _ => (kit.c.text_muted, kit.c.text_base.alpha(0.8)),
    };
    let value = match context.window {
        Some(w) => format!("{} / {}", tokens(context.used), tokens(w)),
        None => tokens(context.used),
    };
    let help = match (percent, context.window) {
        (Some(p), Some(w)) => format!(
            "Context: {p:.0}% used\n{} of {} tokens\nContext compacts automatically when needed.",
            context.used, w
        ),
        _ => format!("{} tokens used", context.used),
    };
    let bar_width = 96.0;
    let filled = percent.map_or(0.0, |p| (p / 100.0 * bar_width).max(6.0));
    row()
        .key("thread-details-context")
        .role("meter")
        .label(match percent {
            Some(p) => format!("{p:.0}% used"),
            None => format!("{} tokens used", context.used),
        })
        .help(help)
        .w_full()
        .h(24.0)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .child(text("Context").font(kit.ty.small).color(kit.c.text_muted))
        .child(
            el().grow(1.0).h(3.0).radius(2.0).child(
                el().w(bar_width)
                    .h(3.0)
                    .radius(2.0)
                    .fill(kit.c.text_muted.alpha(0.25))
                    .child(
                        el().absolute(0.0, 0.0)
                            .w(filled)
                            .h(3.0)
                            .radius(2.0)
                            .fill(fill),
                    ),
            ),
        )
        .child(text(value).font(kit.ty.small_medium).color(value_color))
}

/// T3's banner after a usage limit: what reset is coming and how to continue.
pub(crate) fn limit_banner(thread: &Thread, now: Millis, kit: &Kit) -> Option<El> {
    let limit = thread.usage_limit.as_ref()?;
    let passed = limit.reset_at.is_some_and(|at| at <= now);
    let description = match limit.reset_at {
        None => "Reset time unavailable; retry manually".to_owned(),
        Some(at) if passed => format!("Reset {}", when(at, now)),
        Some(at) if limit.auto_resume => format!("Resumes {}", when(at, now)),
        Some(at) => format!("Resets {}", when(at, now)),
    };
    let action = |label: &'static str, key: &'static str, on: fn(&mut AppState)| {
        text(label)
            .key(key)
            .role("button")
            .focusable(true)
            .font(kit.ty.small_medium)
            .color(kit.c.text_base)
            .on_press(on)
    };
    let mut actions = row().gap(12.0).center_y();
    if passed {
        actions = actions.child(action("Resume now", "limit-resume-now", |s| {
            s.resume_after_limit()
        }));
    } else if limit.reset_at.is_some() {
        actions = actions.child(if limit.auto_resume {
            action("Cancel auto-resume", "limit-cancel", |s| {
                s.set_auto_resume(false)
            })
        } else {
            action("Resume at reset", "limit-resume-at-reset", |s| {
                s.set_auto_resume(true)
            })
        });
    }
    Some(
        row()
            .key("usage-limit-banner")
            .role("alert")
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .fill(kit.c.warning.fg.alpha(0.08))
            .border(1.0, kit.c.warning.fg.alpha(0.28))
            .child(glyph(&icons::GAUGE, 14.0, kit.c.warning.fg))
            .child(
                text("Usage limit reached")
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base),
            )
            .child(
                text(description)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(actions),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_read_like_t3() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(4500), "4.5k");
        assert_eq!(tokens(4000), "4k");
        assert_eq!(tokens(45_013), "45k");
        assert_eq!(tokens(200_000), "200k");
        assert_eq!(tokens(1_000_000), "1m");
        assert_eq!(tokens(1_250_000), "1.2m");
        let c = ContextUsage {
            used: 180_000,
            window: Some(200_000),
            at: 0,
        };
        assert_eq!(used_percent(&c), Some(90.0));
    }
}
