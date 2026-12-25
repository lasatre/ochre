//! T3's sidebar shelves (`client-runtime/state/threadSettled.ts`, `docs/user/thread-sidebar.md`):
//! snooze presets and wake labels, which section a thread sits in, and the undo notice in the
//! sidebar footer (`sidebar/SidebarThreadUndoNotice.tsx`).

use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone};
use ochre_core::{Millis, Shelf, ThreadActivity, ThreadId};
use ochre_i18n::t;
use ochre_wire::ThreadSummary;
use rune::{El, el, row, text};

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

fn short_time(at: &DateTime<Local>) -> String {
    ochre_i18n::format::Formats::current().time(crate::clock::civil(at))
}

thread_local! {
    /// T3's `snoozePresets`, set whenever the settings change.
    static PRESETS: std::cell::RefCell<Vec<ochre_wire::settings::SnoozePreset>> =
        std::cell::RefCell::new(ochre_wire::settings::default_snooze_presets());
}

pub(crate) fn set_snooze_presets(presets: &[ochre_wire::settings::SnoozePreset]) {
    PRESETS.with(|p| p.borrow_mut().clone_from(&presets.to_vec()));
}

const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

/// "In 3 hours", "In 90 minutes", "In 2 days": the largest unit that divides evenly.
fn duration_label(minutes: u32) -> String {
    if minutes.is_multiple_of(24 * 60) {
        t!(
            "{count, plural, one {In {count} day} other {In {count} days}}",
            count = minutes / (24 * 60)
        )
    } else if minutes.is_multiple_of(60) {
        t!(
            "{count, plural, one {In {count} hour} other {In {count} hours}}",
            count = minutes / 60
        )
    } else {
        t!(
            "{count, plural, one {In {count} minute} other {In {count} minutes}}",
            count = minutes
        )
    }
}

fn weekday_label(day: &str, next: bool) -> String {
    match (day, next) {
        ("sunday", false) => t!("Sunday"),
        ("monday", false) => t!("Monday"),
        ("tuesday", false) => t!("Tuesday"),
        ("wednesday", false) => t!("Wednesday"),
        ("thursday", false) => t!("Thursday"),
        ("friday", false) => t!("Friday"),
        ("saturday", false) => t!("Saturday"),
        ("sunday", true) => t!("Next Sunday"),
        ("monday", true) => t!("Next Monday"),
        ("tuesday", true) => t!("Next Tuesday"),
        ("wednesday", true) => t!("Next Wednesday"),
        ("thursday", true) => t!("Next Thursday"),
        ("friday", true) => t!("Next Friday"),
        ("saturday", true) => t!("Next Saturday"),
        _ => String::new(),
    }
}

/// How many days ahead a preset's day is (T3's `snoozePresetDaysAhead`).
fn days_ahead(day: &str, now: &DateTime<Local>) -> u32 {
    match day {
        "today" => 0,
        "tomorrow" => 1,
        weekday => {
            let target = WEEKDAYS.iter().position(|d| *d == weekday).unwrap_or(0) as u32;
            let today = now.weekday().num_days_from_sunday();
            match (target + 7 - today) % 7 {
                0 => 7,
                n => n,
            }
        }
    }
}

/// One preset as T3's `resolveSnoozePreset` does: `None` for a time today that has passed.
pub(crate) fn resolve_preset(
    setting: &ochre_wire::settings::SnoozePreset,
    now: &DateTime<Local>,
) -> Option<Preset> {
    use ochre_wire::settings::SnoozePreset;
    let today = now.date_naive();
    match setting {
        SnoozePreset::After { minutes } => {
            let at = *now + Duration::minutes(i64::from(*minutes));
            Some(Preset {
                label: duration_label(*minutes),
                detail: detail_of(&at, today, false),
                until: at.timestamp_millis(),
            })
        }
        SnoozePreset::At { day, time } => {
            let ahead = days_ahead(day, now);
            let (hour, minute) = time.split_once(':')?;
            let clock = NaiveTime::from_hms_opt(hour.parse().ok()?, minute.parse().ok()?, 0)?;
            let date = today.checked_add_days(chrono::Days::new(ahead.into()))?;
            let at = Local
                .from_local_datetime(&date.and_time(clock))
                .earliest()?;
            if at <= *now {
                return None;
            }
            let hour: u32 = hour.parse().ok()?;
            let label = match ahead {
                0 if hour < 12 => t!("This morning"),
                0 if hour < 17 => t!("This afternoon"),
                0 => t!("This evening"),
                1 => t!("Tomorrow"),
                _ if day == "monday" => t!("Next week"),
                _ if day == "today" || day == "tomorrow" => String::new(),
                _ => weekday_label(day, ahead == 7),
            };
            let names_day = !(ahead > 1 && day == "monday");
            Some(Preset {
                label,
                detail: detail_of(&at, today, names_day),
                until: at.timestamp_millis(),
            })
        }
    }
}

fn detail_of(at: &DateTime<Local>, today: chrono::NaiveDate, names_day: bool) -> String {
    if at.date_naive() == today || names_day {
        short_time(at)
    } else {
        format!(
            "{} {}",
            ochre_i18n::format::Formats::current().weekday(
                crate::clock::weekday(at),
                ochre_i18n::format::NameLength::Short
            ),
            short_time(at)
        )
    }
}

/// `OCHRE_UI_SNOOZE_NOW` (local `YYYY-MM-DDTHH:MM`) pins the clock the snooze rows are computed
/// from, so a headless run lists the same rows at every hour of the day.
fn fixed_now() -> Option<DateTime<Local>> {
    PINNED.get().copied().flatten()
}

static PINNED: std::sync::OnceLock<Option<DateTime<Local>>> = std::sync::OnceLock::new();

/// Pins the clock to `text` (what the platform says `OCHRE_UI_SNOOZE_NOW` is); the first call
/// decides.
pub(crate) fn pin_now(text: Option<String>) {
    let _ = PINNED.get_or_init(|| {
        let naive = chrono::NaiveDateTime::parse_from_str(&text?, "%Y-%m-%dT%H:%M").ok()?;
        Local.from_local_datetime(&naive).earliest()
    });
}

/// The snooze menu's rows: the presets in settings, soonest first, one row per wake minute.
pub(crate) fn presets(now: Millis) -> Vec<Preset> {
    let Some(now_at) = fixed_now().or_else(|| local(now)) else {
        return Vec::new();
    };
    let mut out: Vec<Preset> = PRESETS.with(|p| {
        p.borrow()
            .iter()
            .filter_map(|setting| resolve_preset(setting, &now_at))
            .collect()
    });
    out.sort_by_key(|p| p.until / 60_000);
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

thread_local! {
    /// T3's `sidebarWorkingShelfEnabled`, set whenever the settings change.
    static WORKING_SHELF: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

pub(crate) fn set_working_shelf(on: bool) {
    WORKING_SHELF.set(on);
}

#[cfg(test)]
pub(crate) fn working_shelf() -> bool {
    WORKING_SHELF.get()
}

/// Where a thread lists that `waits` for its subagents or not: one that waits still works, until
/// it has a plan to show (T3's `isThreadWorking`).
pub(crate) fn place_waiting(summary: &ThreadSummary, waits: bool, now: Millis) -> Place {
    let place = place(summary, now);
    let works = waits && !summary.plan_ready && WORKING_SHELF.get();
    if works && place != Place::Pinned {
        Place::Working
    } else {
        place
    }
}

pub(crate) fn place(summary: &ThreadSummary, now: Millis) -> Place {
    let thread = &summary.thread;
    let shelf = &thread.shelf;
    if shelf.pin.is_some() && !shelf.sleeping(now) {
        return Place::Pinned;
    }
    if summary.activity == ThreadActivity::Running && WORKING_SHELF.get() {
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
    pub(crate) fn summary(self, count: usize) -> String {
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

/// T3's footer notice: "Settled 3," and "Ctrl+Z to undo" in the space right of the icons, never
/// over them. Where the sentence does not fit only its button shows, and where the button's
/// words do not, its icon.
pub(crate) fn notice(state: &AppState, look: &Look) -> Option<El> {
    let undo = state.undo.as_ref()?;
    let kit = &look.kit;
    let side = &look.side;
    let n = undo.threads.len();
    // T3's `text-2xs`.
    let sized = |mut style: rune::TextStyle| {
        style.size *= 11.0 / 12.0;
        style
    };
    let summary = || {
        text(undo.kind.short(n))
            .font(sized(kit.ty.small))
            .color(side.muted)
    };
    let said = match state.shortcut_label("thread.undo") {
        Some(shortcut) => t!("{shortcut} to undo", shortcut = shortcut.as_str()),
        None => t!("Undo"),
    };
    let label = || {
        text(said.clone())
            .font(sized(kit.ty.small_medium))
            .color(side.fg)
    };
    let width = |key: &str| rune::memo::layout_size(key).map(|[w, _]| w);
    let fits = |key: &str| match (width("undo-notice"), width(key)) {
        (Some(room), Some(needed)) => needed <= room + 0.5,
        _ => false,
    };
    // Laid out for their widths only.
    let probe = el()
        .absolute(0.0, 0.0)
        .size(0.0, 0.0)
        .opacity(0.0)
        .a11y_hidden()
        .child(
            row()
                .key("undo-probe-all")
                .absolute(0.0, 0.0)
                .gap(4.0)
                .child(summary())
                .child(label()),
        )
        .child(
            row()
                .key("undo-probe-label")
                .absolute(0.0, 0.0)
                .child(label()),
        );
    let button = el()
        .key("undo-button")
        .role("button")
        .label(said.clone())
        .focusable(true)
        .h(24.0)
        .center()
        .on_press(|state: &mut AppState| state.undo_last())
        .child(if fits("undo-probe-label") {
            label()
        } else {
            crate::view::glyph(&crate::icons::UNDO_2, 16.0, side.fg)
        });
    Some(
        row()
            .key("undo-notice")
            .role("status")
            .label(undo.kind.summary(n))
            .w(0.0)
            .grow(1.0)
            .min_w(0.0)
            .h(24.0)
            .gap(4.0)
            .center_y()
            .justify_end()
            .clip_rounded(0.0)
            .transition(rune::Transition::opacity())
            .transition_motion(
                rune::Curve::tween(0.2, rune::Easing::EASE_OUT),
                rune::Curve::tween(0.2, rune::Easing::EASE_OUT),
            )
            .child(probe)
            .children(fits("undo-probe-all").then(summary))
            .child(button),
    )
}

#[cfg(test)]
#[path = "shelf_notice_tests.rs"]
mod notice_tests;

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
