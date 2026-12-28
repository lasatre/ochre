//! T3's sidebar warning when the machine is under pressure
//! (`sidebar/SidebarHostPressureWarning.tsx`): one notice for the severe kinds the user has not
//! hidden, with what each means and how long to hide it.
//!
//! The sampler runs while the sidebar is shown (T3's pressure stream runs while a client is
//! connected) and the UI repaints only when the graded pressure or the shown kinds change.
//! Not ported: the heaviest-agent list and Force stop (they need per-agent readings), the
//! per-thread marker for those agents, and the notice's multi-machine wording.

use ochre_client::TopicWatch;
use ochre_i18n::{jsx, t};
use ochre_wire::host_pressure::{Hide, hide, shown_kinds};
use ochre_wire::host_resources::{self, Pressure};
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::settings_view::format_bytes;
use crate::theme::Look;

/// What the notice holds.
#[derive(Default)]
pub(crate) struct PressureNotice {
    guard: Option<TopicWatch>,
    seen_seq: u64,
    next_check: f64,
    pressure: Option<Pressure>,
    /// The severe kinds not hidden, as the notice shows them.
    shown: Vec<&'static str>,
    open: bool,
}

/// Overload covers both CPU and storage stalls, which share one title.
fn title_group(kind: &str) -> &str {
    if kind == "io" { "cpu" } else { kind }
}

fn starts_group(kinds: &[&str], index: usize) -> bool {
    index == 0 || title_group(kinds[index]) != title_group(kinds[index - 1])
}

fn kind_title(kind: &str) -> String {
    match kind {
        "memory" => t!("Memory is slowing agents down"),
        "disk" => t!("Almost out of disk space"),
        _ => t!("Machine overloaded"),
    }
}

fn kind_explanation(kind: &str, disk_free: Option<u64>) -> String {
    match kind {
        "memory" => t!(
            "Agents keep waiting while the system frees up memory, so they may stop responding. Stopping the largest agent helps the rest."
        ),
        "disk" => match disk_free {
            None => t!("Agents fail once the disk is full. Remove worktrees you no longer need."),
            Some(free) => t!(
                "{free} left where Ochre keeps its data and worktrees. Agents fail once it is full. Remove worktrees you no longer need.",
                free = format_bytes(free)
            ),
        },
        "cpu" => t!("Work waits for a free CPU most of the time, so agents and builds run slowly."),
        _ => t!("Work waits on disk reads and writes most of the time, so agents run slowly."),
    }
}

impl AppState {
    fn recompute_pressure_shown(&mut self) -> bool {
        let now = crate::view::now_millis().max(0) as u64;
        let held = &mut self.pressure_notice;
        let shown = held.pressure.as_ref().map_or_else(Vec::new, |p| {
            shown_kinds(&self.settings.appearance.host_pressure_dismissals, p, now)
        });
        if shown == held.shown {
            return false;
        }
        held.open &= !shown.is_empty();
        held.shown = shown;
        true
    }

    /// Samples the machine while the sidebar is shown and takes each reading whose pressure
    /// differs; returns whether the notice changed.
    pub(crate) fn pressure_notice_tick(&mut self, tx: &mut Tx) -> bool {
        if self.sidebar_hidden {
            let held = &mut self.pressure_notice;
            if held.guard.is_none() {
                return false;
            }
            **held = PressureNotice::default();
            return true;
        }
        let held = &mut self.pressure_notice;
        if held.guard.is_none() {
            held.guard = Some(self.client.watch_topic(host_resources::TOPIC));
        }
        let mut changed = false;
        if let Some((_, feed)) = self
            .client
            .topic_as::<host_resources::Feed>(host_resources::TOPIC)
            && feed.pressure_seq != held.seen_seq
            // The first feed may have none yet; the one that comes next has the same number.
            && let Some(reading) = feed.reading
        {
            held.seen_seq = feed.pressure_seq;
            held.pressure = Some(reading.pressure);
            changed = true;
        }
        // A timed hide ends on its own, so the kinds are re-read every tick.
        changed |= self.recompute_pressure_shown();
        let clock = self.clock;
        crate::app::wake_every(clock, &mut self.pressure_notice.next_check, 1.0, tx);
        changed
    }

    fn hide_pressure(&mut self, how: Hide) {
        let held = &self.pressure_notice;
        let Some(pressure) = held.pressure.clone() else {
            return;
        };
        let shown = held.shown.clone();
        let now = crate::view::now_millis().max(0) as u64;
        self.set_appearance(true, |a| {
            a.host_pressure_dismissals = hide(
                &a.host_pressure_dismissals,
                &shown,
                &pressure,
                how,
                now,
                tomorrow_morning(now),
            );
        });
        self.recompute_pressure_shown();
    }
}

/// 9:00 the next local day, the default "Tomorrow" snooze.
fn tomorrow_morning(now: u64) -> u64 {
    use chrono::{Duration, Local, TimeZone};
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;
    let Some(at) = Local.timestamp_millis_opt(now as i64).single() else {
        return now + DAY_MS;
    };
    let next = (at.date_naive() + Duration::days(1))
        .and_hms_opt(9, 0, 0)
        .and_then(|t| Local.from_local_datetime(&t).earliest());
    next.map_or(now + DAY_MS, |t| t.timestamp_millis() as u64)
}

/// The notice above the sidebar footer: its details when open, then the pill.
pub(crate) fn notice(state: &AppState, look: &Look) -> Option<El> {
    // The reading is old then, and the notice of the outage lies over this place.
    if state.outage_shows() {
        return None;
    }
    let held = &state.pressure_notice;
    let first = *held.shown.first()?;
    let pressure = held.pressure.as_ref()?;
    let kit = &look.kit;
    let ink = kit.c.warning.fg;
    let title = kind_title(first);
    let pill = row()
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, ink.alpha(0.5))
        .child(
            row()
                .key("host-pressure")
                .role("button")
                .label(title.clone())
                .help(title.clone())
                .focusable(true)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .gap(6.0)
                .center_y()
                .on_press(|state: &mut AppState| {
                    state.pressure_notice.open = !state.pressure_notice.open;
                })
                .child(rune::icon(&icons::ALERT, 14.0).color(ink))
                .child(
                    text(title)
                        .font(kit.ty.small_medium)
                        .color(ink)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
        )
        .child(
            el().key("host-pressure-dismiss")
                .role("button")
                .label(t!("Dismiss notice"))
                .help(t!("Dismiss notice"))
                .focusable(true)
                .size(20.0, 20.0)
                .center()
                .radius(4.0)
                .hover(ink.alpha(0.12))
                .on_press(|state: &mut AppState| state.hide_pressure(Hide::UntilClear))
                .child(rune::icon(&icons::CLOSE, 12.0).color(ink)),
        );
    let mut out = col().w_full().px(INSET).pt(4.0).gap(6.0);
    if held.open {
        out = out.child(details(&held.shown, pressure, look));
    }
    Some(out.child(pill))
}

const INSET: f32 = 8.0;

fn details(kinds: &[&'static str], pressure: &Pressure, look: &Look) -> El {
    let kit: &Kit = &look.kit;
    let mut card = col()
        .key("host-pressure-details")
        .w_full()
        .padding(10.0)
        .gap(10.0)
        .radius(kit.radius.md)
        .fill(kit.c.surface_float)
        .border(1.0, kit.c.border_muted);
    for (index, kind) in kinds.iter().enumerate() {
        let mut block = col().gap(4.0);
        if starts_group(kinds, index) {
            block = block.child(
                text(kind_title(kind))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base),
            );
        }
        card = card.child(
            block.child(
                text(kind_explanation(kind, pressure.disk_free_bytes))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
            ),
        );
    }
    let link = |label: String, key: &'static str, how: Hide| {
        text(label)
            .key(key)
            .role("button")
            .focusable(true)
            .font(kit.ty.small_medium)
            .color(kit.c.text_base)
            .on_press(move |state: &mut AppState| state.hide_pressure(how))
    };
    card.child(el().w_full().h(1.0).fill(kit.c.border_muted))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    text(jsx!("Dismiss notice"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .child(link(
                    jsx!("Until it clears"),
                    "host-pressure-until-clear",
                    Hide::UntilClear,
                )),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(link(jsx!("For 1 hour"), "host-pressure-hour", Hide::Hour))
                .child(link(
                    jsx!("Until tomorrow"),
                    "host-pressure-tomorrow",
                    Hide::Tomorrow,
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_explanations_read_like_t3s() {
        assert_eq!(kind_title("memory"), "Memory is slowing agents down");
        assert_eq!(kind_title("disk"), "Almost out of disk space");
        assert_eq!(kind_title("cpu"), "Machine overloaded");
        assert_eq!(kind_title("io"), "Machine overloaded");
        assert_eq!(
            kind_explanation("disk", Some(3 * 1024 * 1024 * 1024)),
            "3.00 GB left where Ochre keeps its data and worktrees. Agents fail once it is full. Remove worktrees you no longer need."
        );
        assert_eq!(
            kind_explanation("disk", None),
            "Agents fail once the disk is full. Remove worktrees you no longer need."
        );
        assert_eq!(
            kind_explanation("io", None),
            "Work waits on disk reads and writes most of the time, so agents run slowly."
        );
    }

    #[test]
    fn overload_is_titled_once_for_cpu_and_io() {
        let kinds = ["memory", "cpu", "io"];
        let titled: Vec<bool> = (0..3).map(|i| starts_group(&kinds, i)).collect();
        assert_eq!(titled, [true, true, false]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_first_feed_without_a_reading_does_not_hide_the_one_that_follows() {
        use ochre_wire::host_resources::{Feed, Level, Pressure, Reading};
        use ochre_wire::{Push, ServerMessage};
        let mut w = crate::machines::tests::window();
        w.go(&crate::machines::tests::there());
        let says = |reading| {
            let feed = Feed {
                seq: 7,
                pressure_seq: 7,
                reading,
            };
            ServerMessage::Push {
                push: Push::Topic {
                    topic: host_resources::TOPIC.into(),
                    data: serde_json::to_value(feed).expect("a feed"),
                },
            }
        };
        w.say(says(None));
        w.settle();
        assert!(w.ui.state.pressure_notice.shown.is_empty());
        w.say(says(Some(Reading {
            snapshot: crate::fake_host::load(0.5),
            pressure: Pressure {
                memory: Level::Severe,
                ..Pressure::default()
            },
        })));
        w.until("the notice", |s| s.pressure_notice.shown == ["memory"]);
    }
}
