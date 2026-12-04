//! Local wall-clock times for [`ochre_i18n::format`], which formats them in the user's locale.

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use ochre_core::Millis;
use ochre_i18n::format::Civil;

/// The date and time on the wall clock.
pub(crate) fn civil<T: Datelike + Timelike>(at: &T) -> Civil {
    Civil::new(
        at.year(),
        at.month() as u8,
        at.day() as u8,
        at.hour() as u8,
        at.minute() as u8,
    )
}

/// `at` in this machine's zone.
pub(crate) fn local(at: Millis) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(at).earliest()
}

/// `at` on this machine's wall clock.
pub(crate) fn civil_at(at: Millis) -> Option<Civil> {
    local(at).map(|at| civil(&at))
}

/// The weekday as T3 numbers it: 0 is Sunday.
pub(crate) fn weekday(at: &impl Datelike) -> u8 {
    at.weekday().num_days_from_sunday() as u8
}
