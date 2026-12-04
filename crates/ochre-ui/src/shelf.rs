//! T3's sidebar shelves (`client-runtime/state/threadSettled.ts`, `docs/user/thread-sidebar.md`):
//! snooze presets and wake labels, which section a thread sits in, and the undo notice in the
//! sidebar footer (`sidebar/SidebarThreadUndoNotice.tsx`).

use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone};
use ochre_core::{Millis, Shelf, ThreadActivity, ThreadId};
use ochre_engine::ThreadSummary;
use ochre_i18n::t;
use rune::{El, row, text};

use crate::app::AppState;
use crate::theme::Look;

/// How long the undo notice stays.
pub(crate) const UNDO_SECONDS: f64 = 5.0;

/// A snooze choice: its label, the time shown beside it, and when it wakes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Preset {
    pub(crate) label: String,
    pub(crate) detail: String,
    pub(crate) until: Millis,
}

fn local(at: Millis) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(at).single()
}

fn at_time(day: chrono::NaiveDate, hour: u32) -> Option<DateTime<Local>> {
    let time = NaiveTime::from_hms_opt(hour, 0, 0)?;
    Local.from_local_datetime(&day.and_time(time)).earliest()
}

fn short_time(at: &DateTime<Local>) -> String {
    ochre_i18n::format::Formats::current().time(crate::clock::civil(at))
}

/// T3's default presets: in 1 and 3 hours, this evening, tomorrow and next week, soonest first.
pub(crate) fn presets(now: Millis) -> Vec<Preset> {
    let Some(now_at) = local(now) else {
        return Vec::new();
    };
    let today = now_at.date_naive();
    let mut out = Vec::new();
    let mut push = |label: String, at: DateTime<Local>, names_day: bool| {
        if at <= now_at {
            return;
        }
        let detail = if at.date_naive() == today || names_day {
            short_time(&at)
        } else {
            format!(
                "{} {}",
                ochre_i18n::format::Formats::current().weekday(
                    crate::clock::weekday(&at),
                    ochre_i18n::format::NameLength::Short
                ),
                short_time(&at)
            )
        };
        out.push(Preset {
            label,
            detail,
            until: at.timestamp_millis(),
        });
    };
    let in_hours = |count: i64| {
        t!(
            "{count, plural, one {In {count} hour} other {In {count} hours}}",
            count = count
        )
    };
    push(in_hours(1), now_at + Duration::hours(1), false);
    push(in_hours(3), now_at + Duration::hours(3), false);
    if let Some(evening) = at_time(today, 18) {
        // T3 names a today preset by its own hour: before 12 morning, before 17 afternoon.
        push(t!("This evening"), evening, true);
    }
    if let Some(tomorrow) = today.succ_opt().and_then(|d| at_time(d, 9)) {
        push(t!("Tomorrow"), tomorrow, true);
    }
    let to_monday = (7 - today.weekday().num_days_from_monday()) % 7;
    let monday = today + chrono::Days::new(if to_monday == 0 { 7 } else { to_monday.into() });
    if let Some(next) = at_time(monday, 9) {
        let tomorrow = monday == today + chrono::Days::new(1);
        let label = if tomorrow {
            t!("Tomorrow")
        } else {
            t!("Next week")
        };
        push(label, next, tomorrow);
    }
    out.sort_by_key(|p| p.until);
    out.dedup_by_key(|p| p.until / 60_000);
    out
}

/// T3's snooze choices: the presets with their times, Indefinitely, then Custom….
pub(crate) fn snooze_menu(now: Millis) -> rune::PopupMenu {
    let presets = presets(now).into_iter().map(|p| {
        // A tab right-aligns the time, as a native menu shows a shortcut.
        rune::PopupItem::new(
            format!("snooze:{}", p.until),
            format!("{}\t{}", p.label, p.detail),
        )
    });
    rune::PopupMenu::new()
        .items(presets)
        .item(rune::PopupItem::new(
            "snooze-forever",
            t!("Indefinitely", context = "snooze until woken by hand"),
        ))
        .separator()
        .item(rune::PopupItem::new("snooze-custom", t!("Custom…")))
}

/// When a snoozed row wakes: "now", "45m", "3h", "2d", or "∞".
pub(crate) fn wake_label(until: Option<Millis>, now: Millis) -> String {
    let Some(until) = until else {
        return "∞".into();
    };
    if until <= now {
        return t!("now", context = "a snoozed thread wakes now");
    }
    let minutes = (until.div_euclid(60_000) - now.div_euclid(60_000)).max(1);
    match minutes {
        m if m < 60 => t!("{minutes}m", minutes = m.to_string()),
        m if m < 24 * 60 => t!("{hours}h", hours = ((m + 59) / 60).to_string()),
        m => t!(
            "{days}d",
            days = ((m + 24 * 60 - 1) / (24 * 60)).to_string()
        ),
    }
}

/// Parses a custom snooze time: `HH:MM` (today, or tomorrow if past), or `YYYY-MM-DD HH:MM`.
pub(crate) fn parse_custom(input: &str, now: Millis) -> Option<Millis> {
    let input = input.trim();
    let now_at = local(now)?;
    let at = if let Ok(time) = NaiveTime::parse_from_str(input, "%H:%M") {
        let today = Local
            .from_local_datetime(&now_at.date_naive().and_time(time))
            .earliest()?;
        if today > now_at {
            today
        } else {
            today + Duration::days(1)
        }
    } else {
        let naive = chrono::NaiveDateTime::parse_from_str(input, "%Y-%m-%d %H:%M").ok()?;
        Local.from_local_datetime(&naive).earliest()?
    };
    (at > now_at).then(|| at.timestamp_millis())
}

/// The sidebar section a thread sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Pinned,
    Active,
    Working,
    Snoozed,
    Settled,
}

pub(crate) fn place(summary: &ThreadSummary, now: Millis) -> Place {
    let thread = &summary.thread;
    let shelf = &thread.shelf;
    if shelf.pin.is_some() && !shelf.sleeping(now) {
        return Place::Pinned;
    }
    if summary.activity == ThreadActivity::Running {
        return Place::Working;
    }
    // T3 wakes a snoozed thread early on an approval, a question asked after the snooze, or a
    // failure after it (the engine's `woke_at`).
    if shelf.sleeping(now) {
        return if summary.woke_at.is_some() {
            Place::Active
        } else {
            Place::Snoozed
        };
    }
    if summary.activity == ThreadActivity::WaitingOnRequest {
        return Place::Active;
    }
    // Auto-settle happens in the engine (T3's settlement sweep), which sets `settled_at`.
    if shelf.settled_at.is_some() {
        return Place::Settled;
    }
    Place::Active
}

/// Snoozed until a time that has passed, and not opened since (T3's "Woke").
pub(crate) fn woke(summary: &ThreadSummary, now: Millis) -> bool {
    summary.thread.shelf.snooze.is_some()
        && (!summary.thread.shelf.sleeping(now) || summary.woke_at.is_some())
}

/// Orders threads within their section as T3 does.
pub(crate) fn sort<T>(place: Place, list: &mut [T], get: impl Fn(&T) -> &ThreadSummary) {
    match place {
        Place::Pinned => list.sort_by_key(|t| get(t).thread.shelf.pin),
        Place::Snoozed => list.sort_by_key(|t| {
            let until = get(t).thread.shelf.snooze.as_ref().and_then(|z| z.until);
            (until.is_none(), until)
        }),
        Place::Settled => list.sort_by(|a, b| {
            let key = |s: &ThreadSummary| s.thread.shelf.settled_at.unwrap_or(s.thread.updated_at);
            let (a, b) = (get(a), get(b));
            key(b)
                .cmp(&key(a))
                .then_with(|| a.thread.id.cmp(&b.thread.id))
        }),
        Place::Active | Place::Working => {}
    }
}

/// What the undo notice can put back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UndoKind {
    Settled,
    Snoozed,
    Unpinned,
    Archived,
}

impl UndoKind {
    /// The footer's short summary: "Settled 3,".
    fn short(self, count: usize) -> String {
        match self {
            UndoKind::Settled => t!(
                "{count, plural, =1 {Settled,} other {Settled {count},}}",
                count = count
            ),
            UndoKind::Snoozed => t!(
                "{count, plural, =1 {Snoozed,} other {Snoozed {count},}}",
                count = count
            ),
            UndoKind::Unpinned => t!(
                "{count, plural, =1 {Unpinned,} other {Unpinned {count},}}",
                count = count
            ),
            UndoKind::Archived => t!(
                "{count, plural, =1 {Archived,} other {Archived {count},}}",
                count = count
            ),
        }
    }

    /// The whole sentence screen readers hear.
    fn summary(self, count: usize) -> String {
        match self {
            UndoKind::Settled => t!(
                "Settled {count, plural, one {{count} thread} other {{count} threads}}",
                count = count
            ),
            UndoKind::Snoozed => t!(
                "Snoozed {count, plural, one {{count} thread} other {{count} threads}}",
                count = count
            ),
            UndoKind::Unpinned => t!(
                "Unpinned {count, plural, one {{count} thread} other {{count} threads}}",
                count = count
            ),
            UndoKind::Archived => t!(
                "Archived {count, plural, one {{count} thread} other {{count} threads}}",
                count = count
            ),
        }
    }
}

pub(crate) struct Undo {
    pub(crate) kind: UndoKind,
    /// Each thread and its shelf before the action.
    pub(crate) threads: Vec<(ThreadId, Shelf)>,
    /// rune clock time the notice goes away.
    pub(crate) due: f64,
    /// No other key since the action: Ctrl+Z undoes it even in a text field.
    pub(crate) fresh: bool,
}

/// T3's footer notice: "Settled 3," and "Ctrl+Z to undo".
pub(crate) fn notice(state: &AppState, look: &Look) -> Option<El> {
    let undo = state.undo.as_ref()?;
    let kit = &look.kit;
    let side = &look.side;
    let n = undo.threads.len();
    let summary = undo.kind.short(n);
    Some(
        row()
            .key("undo-notice")
            .role("status")
            .label(undo.kind.summary(n))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(24.0)
            .gap(4.0)
            .center_y()
            .justify_end()
            .child(text(summary).font(kit.ty.small).color(side.muted))
            .child(
                text(t!("{shortcut} to undo", shortcut = "Ctrl+Z"))
                    .key("undo-button")
                    .role("button")
                    .focusable(true)
                    .font(kit.ty.small_medium)
                    .color(side.fg)
                    .on_press(|state: &mut AppState| state.undo_last()),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> Millis {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .expect("valid time")
            .timestamp_millis()
    }

    #[test]
    fn presets_read_like_t3() {
        // Wednesday 2026-11-25, 10:00.
        let labels: Vec<(String, String)> = presets(at(2026, 11, 25, 10, 0))
            .into_iter()
            .map(|p| (p.label, p.detail))
            .collect();
        assert_eq!(
            labels,
            [
                ("In 1 hour".into(), "11:00 AM".into()),
                ("In 3 hours".into(), "1:00 PM".into()),
                ("This evening".into(), "6:00 PM".into()),
                ("Tomorrow".into(), "9:00 AM".into()),
                ("Next week".into(), "Mon 9:00 AM".into()),
            ]
        );
        // Sunday 20:00: the evening has passed and Monday is tomorrow.
        let labels: Vec<String> = presets(at(2026, 11, 29, 20, 0))
            .into_iter()
            .map(|p| p.label)
            .collect();
        assert_eq!(labels, ["In 1 hour", "In 3 hours", "Tomorrow"]);
    }

    #[test]
    fn wake_labels_and_custom_times() {
        let now = at(2026, 11, 25, 10, 0);
        assert_eq!(wake_label(None, now), "∞");
        assert_eq!(wake_label(Some(now), now), "now");
        assert_eq!(wake_label(Some(now + 30_000), now), "1m");
        assert_eq!(wake_label(Some(now + 25 * 3_600_000), now), "2d");
        assert_eq!(wake_label(Some(now + 45 * 60_000), now), "45m");
        assert_eq!(wake_label(Some(now + 61 * 60_000), now), "2h");
        assert_eq!(wake_label(Some(now + 50 * 3_600_000), now), "3d");
        assert_eq!(parse_custom("09:30", now), Some(at(2026, 11, 26, 9, 30)));
        assert_eq!(
            parse_custom("2026-12-01 08:00", now),
            Some(at(2026, 12, 1, 8, 0))
        );
        assert_eq!(parse_custom("2020-01-01 08:00", now), None);
        assert_eq!(parse_custom("soon", now), None);
    }
}
