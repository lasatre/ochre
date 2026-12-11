//! Dates, times and numbers in the user's regional locale, as T3 formats them.
//!
//! T3 uses `Intl` with the host's regional locale (which can differ from the catalog language,
//! see [`crate::formatting_locale`]) and the user's 12/24-hour setting (`timestampFormat`). This
//! is the same over ICU4X's CLDR data. T3 formats these by hand, so Ochre does too: byte sizes,
//! durations, percentages and token counts ("1.5K") are plain ASCII in every language.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicU8, Ordering};

use fixed_decimal::Decimal;
use icu_calendar::{Date, Gregorian};
use icu_datetime::fieldsets::{E, MD, T, YMD};
use icu_datetime::options::{Length, TimePrecision, YearStyle};
use icu_datetime::preferences::HourCycle;
use icu_datetime::{
    DateTimeFormatterPreferences, FixedCalendarDateTimeFormatter, NoCalendarFormatter,
};
use icu_decimal::DecimalFormatter;
use icu_locale_core::Locale;
use icu_time::{DateTime, Time};

/// T3's `timestampFormat`: `locale` follows the regional locale's clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeFormat {
    #[default]
    Locale,
    Hour12,
    Hour24,
}

impl TimeFormat {
    /// The saved value: `locale`, `12-hour` or `24-hour`; anything else is `locale`.
    pub fn parse(value: &str) -> Self {
        match value {
            "12-hour" => Self::Hour12,
            "24-hour" => Self::Hour24,
            _ => Self::Locale,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Locale => "locale",
            Self::Hour12 => "12-hour",
            Self::Hour24 => "24-hour",
        }
    }

    fn hour_cycle(self) -> Option<HourCycle> {
        match self {
            Self::Locale => None,
            Self::Hour12 => Some(HourCycle::Clock12),
            Self::Hour24 => Some(HourCycle::Clock24),
        }
    }
}

static TIME_FORMAT: AtomicU8 = AtomicU8::new(0);

/// Applies the saved 12/24-hour setting to [`Formats::current`].
pub fn set_time_format(format: TimeFormat) {
    TIME_FORMAT.store(format as u8, Ordering::Relaxed);
}

/// The 12/24-hour setting in use.
pub fn time_format() -> TimeFormat {
    match TIME_FORMAT.load(Ordering::Relaxed) {
        1 => TimeFormat::Hour12,
        2 => TimeFormat::Hour24,
        _ => TimeFormat::Locale,
    }
}

/// How much of a name to write: `Mar`, `March`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameLength {
    Short,
    Long,
}

impl NameLength {
    fn length(self) -> Length {
        match self {
            Self::Short => Length::Medium,
            Self::Long => Length::Long,
        }
    }
}

/// A wall-clock moment: what a user sees on a clock and calendar, with no zone attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

impl Civil {
    pub const fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
        }
    }

    fn date(self) -> Option<Date<Gregorian>> {
        Date::try_new_gregorian(self.year, self.month, self.day).ok()
    }

    fn time(self) -> Option<Time> {
        Time::try_new(self.hour, self.minute, 0, 0).ok()
    }

    fn date_time(self) -> Option<DateTime<Gregorian>> {
        Some(DateTime {
            date: self.date()?,
            time: self.time()?,
        })
    }
}

/// CLDR puts U+202F before AM/PM; V8 (so T3) swaps it for a plain space, which every UI font has.
fn ascii_space(text: String) -> String {
    text.replace('\u{202f}', " ")
}

/// A built formatter's locale, kind and clock variant.
type CacheKey = (String, &'static str, u8);

thread_local! {
    /// Built formatters by locale and kind; construction reads CLDR data, so it runs once.
    static CACHE: RefCell<HashMap<CacheKey, Rc<dyn Any>>> =
        RefCell::new(HashMap::new());
}

fn cached<F: 'static>(
    locale: &str,
    kind: &'static str,
    variant: u8,
    build: impl FnOnce(&Locale) -> Option<F>,
) -> Option<Rc<F>> {
    let key = (locale.to_owned(), kind, variant);
    if let Some(found) = CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return found.downcast::<F>().ok();
    }
    let parsed = Locale::from_str(locale).unwrap_or(Locale::UNKNOWN);
    let built = Rc::new(build(&parsed)?);
    CACHE.with(|cache| cache.borrow_mut().insert(key, built.clone()));
    Some(built)
}

/// Formats in one locale and clock setting. [`Formats::current`] follows the app's settings.
#[derive(Clone, Debug)]
pub struct Formats {
    locale: String,
    time: TimeFormat,
}

impl Formats {
    pub fn new(locale: &str, time: TimeFormat) -> Self {
        Self {
            locale: locale.to_owned(),
            time,
        }
    }

    /// The active formatting locale and 12/24-hour setting.
    pub fn current() -> Self {
        Self::new(&crate::formatting_locale(), time_format())
    }

    fn prefs(&self, locale: &Locale) -> DateTimeFormatterPreferences {
        let mut prefs = DateTimeFormatterPreferences::from(locale);
        prefs.hour_cycle = self.time.hour_cycle();
        prefs
    }

    fn variant(&self) -> u8 {
        self.time as u8
    }

    /// `3:05 PM`, `15:05`: T3's `formatShortTimestamp`.
    pub fn time(&self, at: Civil) -> String {
        let formatter = cached(&self.locale, "time", self.variant(), |locale| {
            NoCalendarFormatter::try_new(self.prefs(locale), T::hm()).ok()
        });
        match (formatter, at.time()) {
            (Some(formatter), Some(time)) => ascii_space(formatter.format(&time).to_string()),
            _ => String::new(),
        }
    }

    /// Whether the clock in use counts to 12 (`3 PM`) rather than 24.
    fn twelve_hour(&self) -> bool {
        match self.time {
            TimeFormat::Hour12 => true,
            TimeFormat::Hour24 => false,
            TimeFormat::Locale => !self.time(Civil::new(2000, 1, 1, 13, 0)).contains("13"),
        }
    }

    /// `3 PM` on a 12-hour clock and `15:00` on a 24-hour one: T3's `formatHourShort`.
    pub fn hour(&self, at: Civil) -> String {
        if !self.twelve_hour() {
            return self.time(Civil { minute: 0, ..at });
        }
        let formatter = cached(&self.locale, "hour", self.variant(), |locale| {
            NoCalendarFormatter::try_new(
                self.prefs(locale),
                T::hm().with_time_precision(TimePrecision::Hour),
            )
            .ok()
        });
        match (formatter, at.time()) {
            (Some(formatter), Some(time)) => ascii_space(formatter.format(&time).to_string()),
            _ => String::new(),
        }
    }

    /// `Mar 4`, `4. März`, `3月4日`: month and day.
    pub fn month_day(&self, at: Civil, length: NameLength) -> String {
        let kind = match length {
            NameLength::Short => "md-short",
            NameLength::Long => "md-long",
        };
        let formatter = cached(&self.locale, kind, 0, |locale| {
            FixedCalendarDateTimeFormatter::try_new(
                DateTimeFormatterPreferences::from(locale),
                MD::for_length(length.length()),
            )
            .ok()
        });
        match (formatter, at.date()) {
            (Some(formatter), Some(date)) => formatter.format(&date).to_string(),
            _ => String::new(),
        }
    }

    /// `Mar 4, 3 PM`, `4. März, 15:00`: a day and the hour, for chart buckets.
    pub fn day_hour(&self, at: Civil) -> String {
        let (precision, at) = if self.twelve_hour() {
            (TimePrecision::Hour, at)
        } else {
            (TimePrecision::Minute, Civil { minute: 0, ..at })
        };
        let formatter = cached(&self.locale, "day-hour", self.variant(), |locale| {
            FixedCalendarDateTimeFormatter::try_new(
                self.prefs(locale),
                MD::medium().with_time(precision),
            )
            .ok()
        });
        match (formatter, at.date_time()) {
            (Some(formatter), Some(at)) => ascii_space(formatter.format(&at).to_string()),
            _ => String::new(),
        }
    }

    /// `3/4`, or `3/4/2026` with the year: T3's numeric day for days before yesterday.
    pub fn numeric_date(&self, at: Civil, with_year: bool) -> String {
        let Some(date) = at.date() else {
            return String::new();
        };
        if with_year {
            let formatter = cached(&self.locale, "ymd-numeric", 0, |locale| {
                FixedCalendarDateTimeFormatter::try_new(
                    DateTimeFormatterPreferences::from(locale),
                    YMD::short().with_year_style(YearStyle::Full),
                )
                .ok()
            });
            formatter.map(|f| f.format(&date).to_string())
        } else {
            let formatter = cached(&self.locale, "md-numeric", 0, |locale| {
                FixedCalendarDateTimeFormatter::try_new(
                    DateTimeFormatterPreferences::from(locale),
                    MD::short(),
                )
                .ok()
            });
            formatter.map(|f| f.format(&date).to_string())
        }
        .unwrap_or_default()
    }

    /// `December 4, 2026`, `4. Dezember 2026`: the day, the month in words and the year (T3's
    /// `getLongDateFormatter`).
    pub fn long_date(&self, at: Civil) -> String {
        let Some(date) = at.date() else {
            return String::new();
        };
        let formatter = cached(&self.locale, "ymd-long", 0, |locale| {
            FixedCalendarDateTimeFormatter::try_new(
                DateTimeFormatterPreferences::from(locale),
                YMD::long().with_year_style(YearStyle::Full),
            )
            .ok()
        });
        formatter
            .map(|f| f.format(&date).to_string())
            .unwrap_or_default()
    }

    /// `Mar 4, 2026, 3:05 PM`: `dateStyle: "medium", timeStyle: "short"`.
    pub fn date_time(&self, at: Civil) -> String {
        let formatter = cached(&self.locale, "date-time", self.variant(), |locale| {
            FixedCalendarDateTimeFormatter::try_new(
                self.prefs(locale),
                YMD::medium().with_time_hm(),
            )
            .ok()
        });
        match (formatter, at.date_time()) {
            (Some(formatter), Some(at)) => ascii_space(formatter.format(&at).to_string()),
            _ => String::new(),
        }
    }

    /// The weekday's name, `0` being Sunday: `Mon`, `Montag`, `月`.
    pub fn weekday(&self, day: u8, length: NameLength) -> String {
        let kind = match length {
            NameLength::Short => "weekday-short",
            NameLength::Long => "weekday-long",
        };
        let formatter = cached(&self.locale, kind, 0, |locale| {
            FixedCalendarDateTimeFormatter::try_new(
                DateTimeFormatterPreferences::from(locale),
                E::for_length(length.length()),
            )
            .ok()
        });
        // 2024-01-07 was a Sunday.
        match (
            formatter,
            Date::try_new_gregorian(2024, 1, 7 + day % 7).ok(),
        ) {
            (Some(formatter), Some(date)) => formatter.format(&date).to_string(),
            _ => String::new(),
        }
    }

    /// A whole number with the locale's grouping: `1,234`, `1.234`, `1 234`.
    pub fn integer(&self, value: i64) -> String {
        self.decimal_text(&Decimal::from(value))
    }

    /// `value` rounded to at most `max_fraction` digits, trailing zeros dropped, in the
    /// locale's separators: `Intl.NumberFormat` with `maximumFractionDigits`.
    pub fn decimal(&self, value: f64, max_fraction: usize) -> String {
        let fixed = format!("{value:.max_fraction$}");
        let trimmed = if fixed.contains('.') {
            fixed.trim_end_matches('0').trim_end_matches('.')
        } else {
            &fixed
        };
        let trimmed = if trimmed == "-0" { "0" } else { trimmed };
        match Decimal::from_str(trimmed) {
            Ok(decimal) => self.decimal_text(&decimal),
            Err(_) => trimmed.to_owned(),
        }
    }

    fn decimal_text(&self, value: &Decimal) -> String {
        let formatter = cached(&self.locale, "decimal", 0, |locale| {
            DecimalFormatter::try_new(locale.into(), Default::default()).ok()
        });
        formatter.map_or_else(|| value.to_string(), |f| f.format(value).to_string())
    }

    /// US dollars as T3's `formatUsd`: `$1,234.57`, `1.234,57 $`, `US$ 1.234,57`.
    pub fn usd(&self, value: f64) -> String {
        let cents = (value.abs() * 100.0).round();
        let decimal = Decimal::from_str(&format!("{:.2}", cents / 100.0)).unwrap_or_default();
        let amount = self.decimal_text(&decimal);
        let language = self.locale.split(['-', '_']).next().unwrap_or("en");
        let (before, after) = usd_affixes(language, &self.locale);
        let sign = if value < 0.0 && cents > 0.0 { "-" } else { "" };
        format!("{sign}{before}{amount}{after}")
    }
}

/// CLDR's US dollar pattern per language, as the text before and after the amount. ICU4X has
/// no stable currency formatter, and this is the one currency T3 shows.
fn usd_affixes(language: &str, locale: &str) -> (&'static str, &'static str) {
    match language {
        "de" => ("", "\u{a0}$"),
        "es" => ("", "\u{a0}US$"),
        "fr" => ("", "\u{a0}$US"),
        "ko" | "zh" => ("US$", ""),
        "pl" => ("", "\u{a0}USD"),
        "pt" if locale.eq_ignore_ascii_case("pt-PT") => ("", "\u{a0}US$"),
        "pt" => ("US$\u{a0}", ""),
        "ru" => ("", "\u{a0}$"),
        "sv" => ("", "\u{a0}US$"),
        "en" if !matches!(locale, "en" | "en-US" | "en-us") => ("US$", ""),
        _ => ("$", ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARCH_4: Civil = Civil::new(2026, 3, 4, 15, 5);

    fn locale(tag: &str) -> Formats {
        Formats::new(tag, TimeFormat::Locale)
    }

    #[test]
    fn german_groups_with_dots_and_commas_the_decimal() {
        let de = locale("de");
        assert_eq!(de.integer(1_234_567), "1.234.567");
        assert_eq!(de.decimal(2.5, 1), "2,5");
        assert_eq!(de.usd(1234.567), "1.234,57\u{a0}$");
    }

    #[test]
    fn french_groups_with_a_narrow_no_break_space() {
        let fr = locale("fr");
        assert_eq!(fr.integer(1_234_567), "1\u{202f}234\u{202f}567");
        assert_eq!(fr.usd(1234.567), "1\u{202f}234,57\u{a0}$US");
    }

    #[test]
    fn spanish_and_polish_leave_four_digits_alone() {
        assert_eq!(locale("es").integer(1234), "1234");
        assert_eq!(locale("pl").integer(1234), "1234");
        assert_eq!(locale("es").integer(12345), "12.345");
    }

    #[test]
    fn english_and_japanese_group_with_commas() {
        assert_eq!(locale("en").integer(-1234), "-1,234");
        assert_eq!(locale("ja").integer(1_234_567), "1,234,567");
        assert_eq!(locale("en").usd(-3.0), "-$3.00");
        assert_eq!(locale("en").usd(-0.001), "$0.00");
    }

    #[test]
    fn decimals_round_and_drop_trailing_zeros() {
        let en = locale("en");
        assert_eq!(en.decimal(2.0, 1), "2");
        assert_eq!(en.decimal(2.25, 1), "2.2");
        assert_eq!(en.decimal(1234.56, 1), "1,234.6");
        assert_eq!(en.decimal(-0.01, 1), "0");
        assert_eq!(locale("ru").decimal(0.5, 1), "0,5");
    }

    #[test]
    fn japanese_writes_dates_with_kanji_and_a_24_hour_clock() {
        let ja = locale("ja");
        assert_eq!(ja.month_day(MARCH_4, NameLength::Short), "3月4日");
        assert_eq!(ja.date_time(MARCH_4), "2026/03/04 15:05");
        assert_eq!(ja.time(MARCH_4), "15:05");
        assert_eq!(ja.weekday(3, NameLength::Short), "水");
        assert_eq!(ja.weekday(3, NameLength::Long), "水曜日");
    }

    #[test]
    fn russian_months_are_genitive_beside_a_day() {
        let ru = locale("ru");
        assert_eq!(ru.month_day(MARCH_4, NameLength::Long), "4 марта");
        assert_eq!(ru.weekday(3, NameLength::Long), "среда");
    }

    #[test]
    fn english_dates_read_month_first() {
        let en = locale("en");
        assert_eq!(en.month_day(MARCH_4, NameLength::Short), "Mar 4");
        assert_eq!(en.month_day(MARCH_4, NameLength::Long), "March 4");
        assert_eq!(en.numeric_date(MARCH_4, false), "3/4");
        assert_eq!(en.numeric_date(MARCH_4, true), "3/4/2026");
        assert_eq!(en.date_time(MARCH_4), "Mar 4, 2026, 3:05 PM");
        assert_eq!(en.weekday(0, NameLength::Short), "Sun");
    }

    #[test]
    fn german_dates_read_day_first() {
        let de = locale("de");
        assert_eq!(de.month_day(MARCH_4, NameLength::Short), "4. März");
        assert_eq!(de.numeric_date(MARCH_4, true), "04.03.2026");
        assert_eq!(de.date_time(MARCH_4), "04.03.2026, 15:05");
        assert_eq!(de.weekday(1, NameLength::Long), "Montag");
    }

    #[test]
    fn the_clock_follows_the_locale_unless_set() {
        let evening = Civil::new(2026, 3, 4, 15, 5);
        let midnight = Civil::new(2026, 3, 4, 0, 5);
        assert_eq!(locale("en").time(evening), "3:05 PM");
        assert_eq!(locale("en").time(midnight), "12:05 AM");
        assert_eq!(locale("de").time(evening), "15:05");
        let en24 = Formats::new("en", TimeFormat::Hour24);
        assert_eq!(en24.time(evening), "15:05");
        assert_eq!(en24.time(midnight), "00:05");
        let de12 = Formats::new("de", TimeFormat::Hour12);
        assert_eq!(de12.time(evening), "3:05 PM");
        let ja12 = Formats::new("ja", TimeFormat::Hour12);
        assert_eq!(ja12.time(evening), "午後3:05");
    }

    #[test]
    fn hours_drop_the_minutes_on_a_12_hour_clock() {
        assert_eq!(locale("en").hour(MARCH_4), "3 PM");
        assert_eq!(locale("de").hour(MARCH_4), "15:00");
        assert_eq!(
            Formats::new("en", TimeFormat::Hour24).hour(MARCH_4),
            "15:00"
        );
        assert_eq!(
            Formats::new("ja", TimeFormat::Hour12).hour(MARCH_4),
            "午後3時"
        );
        assert_eq!(locale("en").day_hour(MARCH_4), "Mar 4, 3 PM");
        assert_eq!(locale("de").day_hour(MARCH_4), "4. März, 15:00");
    }

    #[test]
    fn the_setting_round_trips() {
        for format in [TimeFormat::Locale, TimeFormat::Hour12, TimeFormat::Hour24] {
            assert_eq!(TimeFormat::parse(format.as_str()), format);
        }
        assert_eq!(TimeFormat::parse("nonsense"), TimeFormat::Locale);
    }

    #[test]
    fn every_shipped_locale_formats_without_falling_back_to_nothing() {
        for tag in crate::SUPPORTED_LOCALES {
            let f = locale(tag);
            assert!(!f.time(MARCH_4).is_empty(), "{tag} time");
            assert!(!f.hour(MARCH_4).is_empty(), "{tag} hour");
            assert!(
                !f.month_day(MARCH_4, NameLength::Short).is_empty(),
                "{tag} md"
            );
            assert!(!f.numeric_date(MARCH_4, true).is_empty(), "{tag} date");
            assert!(!f.date_time(MARCH_4).is_empty(), "{tag} date time");
            assert!(!f.weekday(2, NameLength::Short).is_empty(), "{tag} weekday");
            assert!(!f.usd(1.5).is_empty(), "{tag} usd");
        }
    }

    #[test]
    fn a_bad_date_is_empty_not_a_panic() {
        assert_eq!(locale("en").time(Civil::new(2026, 3, 4, 25, 0)), "");
        assert_eq!(
            locale("en").month_day(Civil::new(2026, 13, 40, 0, 0), NameLength::Short),
            ""
        );
    }
}
