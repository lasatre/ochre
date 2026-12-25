//! T3's usage surfaces: the thread details card with its Context bar
//! (`chat/ThreadDetailsUsage.tsx`) and the "Usage limit reached" banner
//! (`chat/UsageLimitRecoveryBanner.tsx`).

use chrono::{Datelike, Local, TimeZone};
use ochre_core::{ContextUsage, Millis, Thread};
use ochre_i18n::t;
use ochre_wire::ThreadSummary;
use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::layout::tap;

/// This computer's time zone, in which a usage window's days are cut.
pub(crate) struct LocalZone;

impl ochre_wire::usage::Zone for LocalZone {
    fn date_of(&self, ts: i64) -> Option<chrono::NaiveDate> {
        Local
            .timestamp_millis_opt(ts)
            .earliest()
            .map(|t| t.date_naive())
    }

    fn start_of(&self, day: chrono::NaiveDate) -> Option<i64> {
        Local
            .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap_or_default())
            .earliest()
            .map(|t| t.timestamp_millis())
    }
}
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
    let formats = ochre_i18n::format::Formats::current();
    let time = formats.time(crate::clock::civil(&at));
    let days = (at.date_naive() - now.date_naive()).num_days();
    match days {
        0 => time,
        1 => t!("tomorrow at {time}", time = time),
        -1 => t!("yesterday at {time}", time = time),
        _ => format!(
            "{} {time}",
            formats.numeric_date(crate::clock::civil(&at), at.year() != now.year())
        ),
    }
}

/// T3's `formatChatTimestampTooltip`: a message's time and its date in words, "3:05 PM, 10th
/// December 2026" in English and "{time}, {date}" with the locale's long date elsewhere.
pub(crate) fn message_tooltip(at: Millis) -> String {
    let Some(civil) = crate::clock::civil_at(at) else {
        return String::new();
    };
    let formats = ochre_i18n::format::Formats::current();
    let time = formats.time(civil);
    if ochre_i18n::active_locale() != "en" {
        return t!(
            "{time}, {date}",
            context = "message time, then its date",
            time = time,
            date = formats.long_date(civil)
        );
    }
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let day = u32::from(civil.day);
    let suffix = match (day % 100, day % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    let month = MONTHS[usize::from(civil.month.clamp(1, 12)) - 1];
    format!("{time}, {day}{suffix} {month} {}", civil.year)
}

static SAME_DAY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// `OCHRE_UI_SAME_DAY=1` reads the messages of the last hours as today's, so a headless run that
/// crosses midnight shows "11:58 PM" and not "yesterday at 11:58 PM". The first call decides.
pub(crate) fn pin_same_day(text: Option<String>) {
    let _ = SAME_DAY.get_or_init(|| text.as_deref() == Some("1"));
}

fn same_day() -> bool {
    SAME_DAY.get().copied().unwrap_or(false)
}

/// The moment a message's day is measured from.
fn day_of_reading(at: Millis, now: Millis, same_day: bool) -> Millis {
    const RUN: Millis = 12 * 3_600_000;
    if same_day && (0..RUN).contains(&(now - at)) {
        at
    } else {
        now
    }
}

/// A message's day-aware time with its tooltip, for the timeline's hover rows (T3's
/// `formatDayAwareTimestamp`, which reads as `when` does for a past time).
pub(crate) fn message_time(at: Millis, kit: &Kit) -> El {
    let now = crate::view::now_millis();
    text(when(at, day_of_reading(at, now, same_day())))
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .help(message_tooltip(at))
}

/// The thread details card: T3's floating card with the Workspace and branch rows and the
/// Context row.
pub(crate) fn details_card(state: &AppState, thread: &Thread, kit: &Kit) -> Option<El> {
    let block = |id: &str| -> Option<El> {
        match id {
            "environment" => crate::branches::details_workspace(state, kit),
            "openIn" => crate::open_in::details_row(state, kit),
            "scripts" => crate::actions::details_row(state, kit),
            "branch" => {
                let branch = crate::branches::details_branch(state, kit);
                let issues = crate::issue_detail::linked_rows(state, kit);
                match (branch, issues) {
                    (Some(b), Some(i)) => Some(col().w_full().child(b).child(i)),
                    (b, i) => b.or(i),
                }
            }
            "git" => crate::git_actions::details_rows(state, kit),
            "usage" => limits_block(state, thread, kit),
            "relationships" => crate::relationships_ui::block(state, thread, kit),
            "context" => thread.context.as_ref().map(|c| context_row(c, kit)),
            "servers" => crate::servers_ui::block(state, kit),
            "automations" => crate::details_blocks::automations(state, kit),
            "tasks" => crate::details_blocks::tasks(state, kit),
            "machineLoad" => crate::machine_load::block(state, kit),
            _ => None,
        }
    };
    let body = crate::details_items::compose(state, kit, block)?;
    Some(
        col()
            .key("thread-details")
            .w(280.0)
            .padding(6.0)
            .radius(16.0)
            .fill(kit.c.surface_float)
            // Beside the chat nothing lies behind it, and any blur on screen has every frame
            // draw the whole window.
            .backdrop_blur(if state.details_inline() {
                0.0
            } else {
                crate::theme::glass_blur(&state.settings.appearance, kit)
            })
            .border(1.0, kit.c.border_muted)
            // T3: right-click the card for its checklist.
            .on_secondary_press(
                |state: &mut AppState, press: rune::PointerPress, tx: &mut rune::Tx| {
                    crate::details_items::open_menu(state, press, tx);
                },
            )
            .child(body),
    )
}

/// T3's Usage limits block: the thread's provider's windows, compact.
fn limits_block(state: &AppState, thread: &Thread, kit: &Kit) -> Option<El> {
    let provider = match thread.provider {
        ochre_core::ProviderKind::ClaudeCode => ochre_wire::usage::Provider::Claude,
        ochre_core::ProviderKind::OpenCode => ochre_wire::usage::Provider::Opencode,
        ochre_core::ProviderKind::Grok => ochre_wire::usage::Provider::Grok,
        ochre_core::ProviderKind::Codex => ochre_wire::usage::Provider::Codex,
        ochre_core::ProviderKind::Muse => ochre_wire::usage::Provider::Muse,
        _ => return None,
    };
    let limits = state.client.usage_limits().remove(&provider)?;
    if limits.windows.is_empty() {
        return None;
    }
    Some(limits_card(state, provider, &limits, kit))
}

fn provider_kind(provider: ochre_wire::usage::Provider) -> Option<ochre_core::ProviderKind> {
    use ochre_core::ProviderKind;
    use ochre_wire::usage::Provider;
    match provider {
        Provider::Claude => Some(ProviderKind::ClaudeCode),
        Provider::Codex => Some(ProviderKind::Codex),
        Provider::Opencode => Some(ProviderKind::OpenCode),
        Provider::Grok => Some(ProviderKind::Grok),
        Provider::Muse => Some(ProviderKind::Muse),
        _ => None,
    }
}

/// T3's `ThreadDetailsUsage`: a row for the agent that folds its windows away, showing the weekly
/// one (or the first few) while folded.
fn limits_card(
    state: &AppState,
    provider: ochre_wire::usage::Provider,
    limits: &ochre_wire::usage::limits::Limits,
    kit: &Kit,
) -> El {
    use ochre_wire::usage::limits::{LimitWindow, WindowKind};
    let now = chrono::Utc::now().timestamp_millis();
    let used = state.settings.usage_limits_show_used;
    // Claude's per-model weekly windows do not stand for the whole allowance.
    let weekly = limits.windows.iter().find(|w| {
        w.kind == WindowKind::Weekly
            && (provider != ochre_wire::usage::Provider::Claude || w.id == "seven_day")
    });
    let open = state
        .settings
        .usage_limits_open
        .get(provider.key())
        .copied()
        .unwrap_or(weekly.is_none());
    let tone = |w: &LimitWindow| {
        let left = w.remaining();
        let time_left = w.elapsed(now).map(|e| (1.0 - e) * 100.0);
        let ahead = left > 0
            && time_left.is_some_and(|t| {
                w.used_percent > (100.0 - t) + 5.0 && (left as f64) < t && t < 100.0
            });
        if left <= 10 {
            (Some(kit.c.danger.fg), ahead)
        } else if left <= 20 || ahead {
            (Some(kit.c.warning.fg), ahead)
        } else {
            (None, ahead)
        }
    };
    // T3 names the account as the user named its provider.
    let agent = provider_kind(provider)
        .and_then(|kind| state.settings.provider(kind).display_name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| provider.label().to_owned());
    let ink = |w: &LimitWindow| tone(w).0.unwrap_or(kit.c.text_base);
    let mut head = row()
        .key("thread-details-limits")
        .role("button")
        .label(t!("Usage limits"))
        .expanded(open)
        .focusable(true)
        .w_full()
        .h(tap(28.0))
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press(move |state: &mut AppState| {
            let key = provider.key().to_owned();
            state.settings.usage_limits_open.insert(key, !open);
            state.save_settings();
        })
        .child(crate::usage_page::logo(provider, 16.0, kit))
        .child(text(agent).font(kit.ty.small).color(kit.c.text_base));
    if !open {
        head = head.children(weekly.map(|w| {
            text(w.label.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate()
        }));
    }
    head = head.child(el().grow(1.0));
    if !open {
        let (shown, more) = match weekly {
            Some(w) => (vec![w], 0),
            None if limits.windows.len() > 3 => (
                limits.windows.iter().take(2).collect(),
                limits.windows.len() - 2,
            ),
            None => (limits.windows.iter().collect(), 0),
        };
        for w in shown {
            head = head.child(
                text(format!("{}%", crate::usage_page::shown_percent(w, used)))
                    .font(kit.ty.small)
                    .color(ink(w))
                    .help(format!(
                        "{}: {}",
                        w.label,
                        crate::usage_page::shown_label(w, used)
                    )),
            );
        }
        if more > 0 {
            head = head.child(
                text(format!("+{more}"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
    }
    head = head.child(glyph(
        if open {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_RIGHT
        },
        12.0,
        kit.c.icon_faint,
    ));
    let mut out = col().w_full().gap(2.0).child(head);
    if !open {
        return out;
    }
    // Two short windows share a line; a long name takes a line of its own.
    let wide = |w: &LimitWindow| w.label.chars().count() > 9 || w.label.contains('·');
    let mut rest = limits.windows.as_slice();
    let mut lines = col().w_full().px(10.0).gap(4.0);
    while let Some((first, after)) = rest.split_first() {
        let pair = after.first().filter(|next| !wide(first) && !wide(next));
        rest = if pair.is_some() { &after[1..] } else { after };
        lines = lines.child(
            row()
                .w_full()
                .gap(12.0)
                .child(limit_pill(first, used, now, tone(first), kit))
                .children(pair.map(|next| limit_pill(next, used, now, tone(next), kit))),
        );
    }
    out = out.child(lines);
    out
}

/// One window as a filled pill that opens Usage on Limits.
fn limit_pill(
    w: &ochre_wire::usage::limits::LimitWindow,
    used: bool,
    now: Millis,
    (tone, ahead): (Option<rune::Color>, bool),
    kit: &Kit,
) -> El {
    let value = crate::usage_page::shown_label(w, used);
    let title = t!(
        "{label}: {value}",
        label = w.label.clone(),
        value = value.clone()
    );
    let mut tip = vec![title.clone()];
    if let Some((_, pace)) = crate::usage_page::pace(w, now) {
        tip.push(pace);
    }
    tip.extend(ochre_wire::usage::limits::resets_in(w, now));
    tip.push(t!("Open usage"));
    let fill = tone.map_or(kit.c.text_base.alpha(0.10), |c| c.alpha(0.15));
    let (track, tick) = (kit.c.text_base.alpha(0.045), kit.c.text_base.alpha(0.5));
    let share = crate::usage_page::shown_percent(w, used) as f32 / 100.0;
    let mark = w
        .elapsed(now)
        .map(|e| if used { e as f32 } else { 1.0 - e as f32 });
    row()
        .key(format!("thread-limit-{}", w.id))
        .role("button")
        .label(title)
        .help(tip.join("\n"))
        .focusable(true)
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .h(tap(32.0))
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(kit.radius.md)
        .clip_rounded(kit.radius.md)
        .on_press(|state: &mut AppState| state.open_usage_limits())
        .child(
            rune::canvas_with(move |[cw, h], _| {
                let mut s = rune::shape::Shape::new()
                    .rect([0.0, 0.0, cw, h], track)
                    .rect([0.0, 0.0, cw * share, h], fill);
                if let Some(at) = mark {
                    let x = (cw * at).clamp(3.0, cw - 4.0);
                    s = s.rect([x, 5.0, 1.0, h - 10.0], tick);
                }
                s
            })
            .absolute(0.0, 0.0)
            .w_full()
            .h(32.0),
        )
        .child(
            text(w.label.clone())
                .font(kit.ty.small)
                .color(kit.c.text_base.alpha(0.8))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(ahead.then(|| glyph(&icons::TRENDING_UP, 12.0, tone.unwrap_or(kit.c.icon_muted))))
        .child(
            text(format!("{}%", crate::usage_page::shown_percent(w, used)))
                .font(kit.ty.small_medium)
                .color(tone.unwrap_or(kit.c.text_base)),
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
            "{}\n{}\n{}",
            t!("Context: {used}% used", used = format!("{p:.0}")),
            t!(
                "{used} of {max} tokens",
                used = ochre_i18n::format::Formats::current().integer(context.used as i64),
                max = ochre_i18n::format::Formats::current().integer(w as i64)
            ),
            t!("Context compacts automatically when needed.")
        ),
        _ => t!(
            "Context: {usedTokens} tokens used",
            usedTokens = context.used
        ),
    };
    let bar_width = 96.0;
    let filled = percent.map_or(0.0, |p| (p / 100.0 * bar_width).max(6.0));
    row()
        .key("thread-details-context")
        .role("meter")
        .label(match percent {
            Some(p) => t!("{used}% used", used = format!("{p:.0}")),
            None => t!("{usedTokens} tokens used", usedTokens = context.used),
        })
        .help(help)
        .w_full()
        .h(24.0)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .child(
            text(t!("Context"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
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

/// T3's `UsageLimitRecoveryBanner`: what reset is coming, and resuming or snoozing until it.
pub(crate) fn limit_banner(summary: &ThreadSummary, now: Millis, kit: &Kit) -> Option<El> {
    let thread = &summary.thread;
    let limit = thread.usage_limit.as_ref()?;
    let passed = limit.reset_at.is_some_and(|at| at <= now);
    // The snooze the banner set: until the reset, which has not come yet.
    let snoozed = !passed
        && limit.reset_at.is_some()
        && thread
            .shelf
            .snooze
            .as_ref()
            .is_some_and(|z| z.until == limit.reset_at);
    let shown_at = match (
        limit.reset_at,
        thread.shelf.snooze.as_ref().and_then(|z| z.until),
    ) {
        (Some(reset), Some(until)) if limit.auto_resume && snoozed && until > reset => until,
        (Some(reset), _) => reset,
        (None, _) => 0,
    };
    let description = match limit.reset_at {
        None => t!("Reset time unavailable; retry manually"),
        Some(_) if passed => t!("Reset {time}", time = when(shown_at, now)),
        Some(_) if limit.auto_resume => t!("Resumes {time}", time = when(shown_at, now)),
        Some(_) => t!("Resets {time}", time = when(shown_at, now)),
    };
    // T3 offers the buttons only while the thread can be scheduled.
    let can_schedule = thread.shelf.settled_at.is_none()
        && summary.pending_requests == 0
        && limit.reset_at.is_some();
    let action = |label: String, key: &'static str, enabled: bool, on: fn(&mut AppState)| {
        let mut t = text(label.clone())
            .key(key)
            .role("button")
            .label(label)
            .focusable(enabled)
            .font(kit.ty.small_medium)
            .color(if enabled {
                kit.c.text_base
            } else {
                kit.c.text_faint
            });
        if enabled {
            t = t.on_press(on);
        }
        t
    };
    let mut actions = row().gap(12.0).center_y();
    if can_schedule {
        actions = actions.child(if limit.auto_resume {
            action(t!("Cancel auto-resume"), "limit-cancel", true, |s| {
                s.set_auto_resume(false)
            })
        } else if passed {
            action(t!("Resume now"), "limit-resume-now", true, |s| {
                s.resume_after_limit()
            })
        } else {
            action(t!("Resume at reset"), "limit-resume-at-reset", true, |s| {
                s.set_auto_resume(true)
            })
        });
        actions = actions.child(if snoozed {
            action(t!("Wake now"), "limit-wake", true, |s| s.wake_selected())
        } else {
            action(t!("Snooze until reset"), "limit-snooze", !passed, |s| {
                s.snooze_until_reset()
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
                text(t!("Usage limit reached"))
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

/// T3's lifecycle line for a snoozed thread ("Snoozed, 3h left" with Wake now) or one that
/// woke ("Woke from snooze" with Dismiss). The usage-limit banner owns a snooze it set.
pub(crate) fn snooze_line(summary: &ThreadSummary, now: Millis, kit: &Kit) -> Option<El> {
    let thread = &summary.thread;
    let snooze = thread.shelf.snooze.as_ref()?;
    let limit_owned = thread
        .usage_limit
        .as_ref()
        .is_some_and(|l| l.reset_at.is_some_and(|r| r > now) && snooze.until == l.reset_at);
    let woke = crate::shelf::woke(summary, now);
    if limit_owned && !woke {
        return None;
    }
    let (label, button, key, on): (String, String, &str, fn(&mut AppState)) = if woke {
        (
            t!("Woke from snooze"),
            t!("Dismiss"),
            "snooze-dismiss",
            |s| s.wake_selected(),
        )
    } else {
        let left = crate::shelf::wake_label(snooze.until, now);
        (
            if left == "∞" {
                t!("Snoozed", context = "thread status")
            } else {
                t!("Snoozed, {remaining} left", remaining = left)
            },
            t!("Wake now"),
            "snooze-wake",
            |s| s.wake_selected(),
        )
    };
    Some(
        row()
            .key("snooze-line")
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .fill(kit.c.layer_01)
            .border(1.0, kit.c.border_muted)
            .child(glyph(&icons::CLOCK, 14.0, kit.c.icon_muted))
            .child(
                text(label)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(
                text(button.clone())
                    .key(key)
                    .role("button")
                    .label(button)
                    .focusable(true)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .on_press(on),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::message_tooltip;

    #[test]
    fn the_tooltip_names_the_date_in_words() {
        // 2026-12-01 12:30 UTC lands on the first or second in any zone the tests run in.
        let tip = message_tooltip(1_796_128_200_000);
        assert!(tip.contains("December 2026"), "{tip}");
        assert!(
            ["1st", "2nd"].iter().any(|d| tip.contains(d)),
            "an ordinal day: {tip}"
        );
    }

    use super::*;

    #[test]
    fn a_pinned_run_reads_its_messages_as_todays() {
        const HOUR: Millis = 3_600_000;
        // Whatever the zone, one of these hours is the last of its day.
        let crosses = |same_day: bool| {
            (0..24).any(|h| {
                let at = 1_796_128_200_000 + h * HOUR;
                when(at, day_of_reading(at, at + HOUR, same_day)).contains("yesterday")
            })
        };
        assert!(crosses(false));
        assert!(!crosses(true));
        assert_eq!(day_of_reading(0, 13 * HOUR, true), 13 * HOUR, "an old one");
    }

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
            cache_ttl_ms: None,
        };
        assert_eq!(used_percent(&c), Some(90.0));
    }
}
