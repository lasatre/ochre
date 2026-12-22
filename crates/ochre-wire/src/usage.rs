//! Usage data the settings and the Usage page share (T3's provider list, model filter and prices).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod limits;
pub mod pricing;

use pricing::{CostSource, PricingInfo};

/// The agents whose usage T3 reads that Ochre knows, in T3's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
    Grok,
    Opencode,
    Pi,
    Muse,
}

impl Provider {
    pub const ALL: [Provider; 6] = [
        Provider::Codex,
        Provider::Claude,
        Provider::Grok,
        Provider::Opencode,
        Provider::Pi,
        Provider::Muse,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Provider::Codex => "Codex",
            Provider::Claude => "Claude Code",
            Provider::Grok => "Grok Build",
            Provider::Opencode => "OpenCode",
            Provider::Pi => "Pi",
            Provider::Muse => "Muse Code",
        }
    }

    /// T3's provider colour (`None`: the foreground colour).
    pub fn color(self) -> Option<&'static str> {
        match self {
            Provider::Codex => None,
            Provider::Claude => Some("#d97757"),
            Provider::Grok => Some("#a3a3a3"),
            Provider::Opencode => Some("#5b9bbd"),
            Provider::Pi => Some("#4d9f8a"),
            Provider::Muse => Some("#0081fb"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::Grok => "grok",
            Provider::Opencode => "opencode",
            Provider::Pi => "pi",
            Provider::Muse => "muse",
        }
    }

    pub fn from_key(k: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.key() == k)
    }

    /// What reading it means, for the consent question (T3's short `usageAccessReadsLabel`).
    pub fn reads(self) -> &'static str {
        match self {
            Provider::Claude | Provider::Grok => "Session history and sign-in",
            Provider::Opencode => "Usage database and Go key",
            Provider::Codex | Provider::Pi | Provider::Muse => "Session history",
        }
    }
}

/// T3's model filter (`usageModelFilter`): kept iff included (when any) and not excluded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<ModelSelector>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<ModelSelector>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    pub model: String,
}

impl ModelFilter {
    pub fn keeps(&self, provider: Provider, model: &str) -> bool {
        let model = model.trim();
        let hit = |s: &ModelSelector| s.model == model && s.provider.is_none_or(|p| p == provider);
        self.include.as_ref().is_none_or(|i| i.iter().any(hit))
            && !self.exclude.as_ref().is_some_and(|e| e.iter().any(hit))
    }
}

/// A user's price for a model, per million tokens (T3's `usagePriceOverrides`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceOverride {
    pub input_cost_per_million_tokens: f64,
    pub output_cost_per_million_tokens: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_cost_per_million_tokens: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_cost_per_million_tokens: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub uncached_input: u64,
    pub cached_input: u64,
    pub cache_creation: u64,
    pub output: u64,
    /// Part of `output`, never added to it.
    pub reasoning: u64,
}

impl Totals {
    /// Processed tokens: input of every kind and output.
    pub fn sum(&self) -> u64 {
        self.uncached_input + self.cached_input + self.cache_creation + self.output
    }

    pub fn add(&mut self, o: &Totals) {
        self.uncached_input += o.uncached_input;
        self.cached_input += o.cached_input;
        self.cache_creation += o.cache_creation;
        self.output += o.output;
        self.reasoning += o.reasoning;
    }
}

/// The days (or the 24 hours) a summary covers, in this computer's time zone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub since_day: String,
    pub until_day: String,
    pub since_ms: i64,
    pub until_ms: i64,
    pub hourly: bool,
}

/// A time zone, as far as a usage window needs one: which calendar day a moment falls on and
/// when a day starts. The host's zone buckets the logs; a client builds windows in its own.
pub trait Zone {
    fn date_of(&self, ts: i64) -> Option<chrono::NaiveDate>;
    fn start_of(&self, day: chrono::NaiveDate) -> Option<i64>;

    fn day_of(&self, ts: i64) -> String {
        self.date_of(ts)
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    }
}

impl Window {
    /// The last `days` days, today included (T3's `makeWindow`).
    pub fn days(days: u32, now: i64, zone: &dyn Zone) -> Window {
        let until = zone.date_of(now).unwrap_or_default();
        let since = until - chrono::Days::new(u64::from(days.max(1) - 1));
        let start = |d: chrono::NaiveDate| zone.start_of(d).unwrap_or(0);
        Window {
            since_day: since.format("%Y-%m-%d").to_string(),
            until_day: until.format("%Y-%m-%d").to_string(),
            since_ms: start(since),
            until_ms: start(until + chrono::Days::new(1)),
            hourly: false,
        }
    }

    /// The past 24 hours to this minute, by hour.
    pub fn past_day(now: i64, zone: &dyn Zone) -> Window {
        let until = now - now.rem_euclid(60_000);
        let since = until - 24 * 3_600_000;
        Window {
            since_day: zone.day_of(since),
            until_day: zone.day_of(until),
            since_ms: since,
            until_ms: until,
            hourly: true,
        }
    }

    pub fn contains(&self, ts: i64, day: &str) -> bool {
        if self.hourly {
            ts >= self.since_ms && ts < self.until_ms
        } else {
            day >= self.since_day.as_str() && day <= self.until_day.as_str()
        }
    }

    /// The periods the chart shows: every day, or every hour start.
    pub fn periods(&self, zone: &dyn Zone) -> Vec<Period> {
        if self.hourly {
            (0..24)
                .map(|i| self.since_ms + i * 3_600_000)
                .take_while(|t| *t < self.until_ms)
                .map(|t| Period {
                    day: zone.day_of(t),
                    hour_start: Some(t),
                })
                .collect()
        } else {
            let parse = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok();
            let (Some(mut d), Some(end)) = (parse(&self.since_day), parse(&self.until_day)) else {
                return vec![];
            };
            let mut out = vec![];
            while d <= end && out.len() < 400 {
                out.push(Period {
                    day: d.format("%Y-%m-%d").to_string(),
                    hour_start: None,
                });
                d = d + chrono::Days::new(1);
            }
            out
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Period {
    pub day: String,
    pub hour_start: Option<i64>,
}

/// One cell of the summary (T3's `UsageBucket`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    pub day: String,
    pub hour_start: Option<i64>,
    pub provider: Option<Provider>,
    pub model: String,
    pub totals: Totals,
    pub cost_usd: f64,
    pub cache_savings_usd: f64,
    /// Cached input whose price is known; the savings of the rest are unknown.
    #[serde(default)]
    pub priced_cached_input: u64,
    /// input, cache read, cache write, output; when some record was priced from a rate.
    pub category_cost_usd: Option<[f64; 4]>,
    pub fast_cost_usd: f64,
    pub ultrafast_cost_usd: f64,
    pub speed_premium_usd: f64,
    pub cost_source: CostSource,
    pub records: u64,
    pub unpriced_records: u64,
    pub unpriced_tokens: u64,
    pub provider_reported_records: u64,
    pub sessions: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceStatus {
    #[default]
    Ok,
    Missing,
    Partial,
    Failed,
}

/// One log folder's scan (T3's `UsageSource`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub provider: Option<Provider>,
    pub dir: String,
    pub status: SourceStatus,
    pub scanned_files: u64,
    pub skipped_files: u64,
    pub malformed_records: u64,
    pub distinct_sessions: u64,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub window: Option<Window>,
    pub read_at: i64,
    pub buckets: Vec<Bucket>,
    pub sources: Vec<Source>,
    pub pricing: PricingInfo,
    pub scan_ms: u64,
    /// Providers with logs here whose reading the user has not answered yet.
    pub access_requests: Vec<(Provider, Vec<String>)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderRow {
    pub provider: Option<Provider>,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub records: u64,
    pub sessions: u64,
    pub cost_share: f64,
    pub token_share: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelRow {
    pub provider: Option<Provider>,
    pub model: String,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub tokens: Totals,
    pub records: u64,
    pub unpriced_records: u64,
    pub unpriced_tokens: u64,
    pub cost_share: f64,
    pub token_share: f64,
}

impl ModelRow {
    /// Every record unpriced: its cost is unknown, not zero.
    pub fn cost_unknown(&self) -> bool {
        self.records > 0 && self.unpriced_records >= self.records
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeriodRow {
    pub period: Period,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub by_provider: BTreeMap<Provider, (f64, u64)>,
}

/// How much of the cache savings is known (T3's `cacheSavingsStatus`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Savings {
    #[default]
    Unavailable,
    Partial,
    Complete,
}

impl Savings {
    /// `cached` input tokens in `records`, `priced` of them with a known price.
    pub fn of(records: u64, cached: u64, priced: u64) -> Self {
        if records == 0 {
            Savings::Unavailable
        } else if priced >= cached {
            Savings::Complete
        } else if priced > 0 {
            Savings::Partial
        } else {
            Savings::Unavailable
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub cost_usd: f64,
    pub totals: Totals,
    pub total_tokens: u64,
    pub records: u64,
    pub sessions: u64,
    pub providers: Vec<ProviderRow>,
    pub models: Vec<ModelRow>,
    /// Every period of the window, oldest first.
    pub periods: Vec<PeriodRow>,
    pub unpriced_share: f64,
    pub cache_savings_usd: f64,
    pub cache_savings: Savings,
    /// input, cache read, cache write, output, other.
    pub category_cost: [f64; 5],
    /// standard, fast, ultrafast, premium.
    pub speed_cost: [f64; 4],
    pub messages: Vec<String>,
}

fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole } else { 0.0 }
}

impl View {
    /// The summary with some providers (and models) left out, as the page shows it.
    pub fn new(
        summary: &Summary,
        hidden: &[Provider],
        only: Option<(Provider, &str)>,
        zone: &dyn Zone,
    ) -> View {
        let keep = |p: Option<Provider>, model: &str| {
            p.is_some_and(|p| !hidden.contains(&p))
                && only.is_none_or(|(op, om)| p == Some(op) && model == om)
        };
        let mut v = View::default();
        let mut providers: BTreeMap<Provider, ProviderRow> = BTreeMap::new();
        let mut models: BTreeMap<(Provider, String), ModelRow> = BTreeMap::new();
        let mut periods: BTreeMap<Period, PeriodRow> = summary
            .window
            .as_ref()
            .map(|w| w.periods(zone))
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                (
                    p.clone(),
                    PeriodRow {
                        period: p,
                        ..Default::default()
                    },
                )
            })
            .collect();
        let mut unpriced = 0u64;
        let mut priced_cached = 0u64;
        let mut categorized = [0.0f64; 4];
        let (mut fast, mut ultra, mut premium) = (0.0, 0.0, 0.0);
        for b in summary
            .buckets
            .iter()
            .filter(|b| keep(b.provider, &b.model))
        {
            let Some(p) = b.provider else { continue };
            let tokens = b.totals.sum();
            v.cost_usd += b.cost_usd;
            v.totals.add(&b.totals);
            v.records += b.records;
            v.cache_savings_usd += b.cache_savings_usd;
            priced_cached += b.priced_cached_input;
            unpriced += b.unpriced_records;
            if let Some(c) = b.category_cost_usd {
                for i in 0..4 {
                    categorized[i] += c[i];
                }
            }
            fast += b.fast_cost_usd;
            ultra += b.ultrafast_cost_usd;
            premium += b.speed_premium_usd;
            let pr = providers.entry(p).or_default();
            pr.provider = Some(p);
            pr.cost_usd += b.cost_usd;
            pr.total_tokens += tokens;
            pr.records += b.records;
            let m = models.entry((p, b.model.clone())).or_default();
            m.provider = Some(p);
            m.model = b.model.clone();
            m.cost_usd += b.cost_usd;
            m.total_tokens += tokens;
            m.tokens.add(&b.totals);
            m.records += b.records;
            m.unpriced_records += b.unpriced_records;
            m.unpriced_tokens += b.unpriced_tokens;
            let key = Period {
                day: b.day.clone(),
                hour_start: b.hour_start,
            };
            let row = periods.entry(key.clone()).or_insert_with(|| PeriodRow {
                period: key,
                ..Default::default()
            });
            row.cost_usd += b.cost_usd;
            row.total_tokens += tokens;
            let e = row.by_provider.entry(p).or_default();
            e.0 += b.cost_usd;
            e.1 += tokens;
        }
        v.cache_savings = Savings::of(v.records, v.totals.cached_input, priced_cached);
        // Sessions per provider count each folder's distinct sessions (with a model filter,
        // the buckets' instead).
        for s in &summary.sources {
            if let Some(p) = s.provider.filter(|p| !hidden.contains(p))
                && only.is_none()
                && let Some(row) = providers.get_mut(&p)
            {
                row.sessions += s.distinct_sessions;
            }
        }
        if only.is_some() {
            for b in summary
                .buckets
                .iter()
                .filter(|b| keep(b.provider, &b.model))
            {
                if let Some(row) = b.provider.and_then(|p| providers.get_mut(&p)) {
                    row.sessions += b.sessions;
                }
            }
        }
        v.total_tokens = v.totals.sum();
        v.sessions = providers.values().map(|p| p.sessions).sum();
        let (cost, tokens) = (v.cost_usd, v.total_tokens as f64);
        v.providers = providers
            .into_values()
            .map(|mut p| {
                p.cost_share = share(p.cost_usd, cost);
                p.token_share = share(p.total_tokens as f64, tokens);
                p
            })
            .collect();
        v.providers
            .sort_by(|a, b| b.cost_usd.total_cmp(&a.cost_usd));
        v.models = models
            .into_values()
            .map(|mut m| {
                m.cost_share = share(m.cost_usd, cost);
                m.token_share = share(m.total_tokens as f64, tokens);
                m
            })
            .collect();
        v.models.sort_by(|a, b| {
            b.cost_usd
                .total_cmp(&a.cost_usd)
                .then(b.total_tokens.cmp(&a.total_tokens))
        });
        v.periods = periods.into_values().collect();
        v.unpriced_share = share(unpriced as f64, v.records as f64);
        let split: f64 = categorized.iter().sum();
        v.category_cost = [
            categorized[0],
            categorized[1],
            categorized[2],
            categorized[3],
            (cost - split).max(0.0),
        ];
        v.speed_cost = [(cost - fast - ultra).max(0.0), fast, ultra, premium];
        // Folder notes worth reading (T3's `usageSourceMessages`), malformed records summed.
        let mut malformed = 0;
        for s in &summary.sources {
            if s.provider.is_some_and(|p| hidden.contains(&p)) {
                continue;
            }
            malformed += s.malformed_records;
            if matches!(s.status, SourceStatus::Partial | SourceStatus::Failed)
                && let Some(m) = &s.message
            {
                // The malformed note is summed once below.
                let base = match m.find(" malformed or inconsistent") {
                    Some(i) => m[..i].trim_end_matches(|c: char| c.is_ascii_digit()).trim(),
                    None => m.trim(),
                };
                if !base.is_empty() {
                    v.messages.push(base.to_owned());
                }
            }
        }
        if malformed > 0 {
            v.messages.push(format!(
                "{malformed} malformed or inconsistent usage record{} skipped; usage may be incomplete.",
                if malformed == 1 { " was" } else { "s were" }
            ));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    /// UTC plus one hour, whole days.
    struct Plus1;

    impl Zone for Plus1 {
        fn date_of(&self, ts: i64) -> Option<chrono::NaiveDate> {
            chrono::DateTime::from_timestamp_millis(ts + 3_600_000).map(|t| t.date_naive())
        }

        fn start_of(&self, day: chrono::NaiveDate) -> Option<i64> {
            Some(day.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis() - 3_600_000)
        }
    }

    #[test]
    fn a_window_is_cut_in_the_zone_it_is_given() {
        // 2026-12-15 23:30 UTC is already the 16th at UTC+1.
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-15T23:30:00Z")
            .unwrap()
            .timestamp_millis();
        let w = Window::days(3, now, &Plus1);
        assert_eq!(
            (w.since_day.as_str(), w.until_day.as_str()),
            ("2026-12-14", "2026-12-16")
        );
        assert_eq!(w.periods(&Plus1).len(), 3);
        assert!(w.until_ms > now);
        let day = Window::past_day(now, &Plus1);
        assert_eq!(day.periods(&Plus1).len(), 24);
        let back: Window = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(back, w);
    }

    #[test]
    fn a_summary_survives_the_wire() {
        let summary = Summary {
            window: Some(Window::days(1, 0, &Plus1)),
            read_at: 5,
            buckets: vec![Bucket {
                provider: Some(Provider::Claude),
                model: "m".into(),
                records: 2,
                ..Default::default()
            }],
            access_requests: vec![(Provider::Codex, vec!["d".into()])],
            ..Default::default()
        };
        let text = serde_json::to_string(&summary).unwrap();
        assert_eq!(serde_json::from_str::<Summary>(&text).unwrap(), summary);
        let view = View::new(&summary, &[], None, &Plus1);
        assert_eq!(view.models.len(), 1);
    }

    #[test]
    fn unknown_cache_savings_are_not_zero() {
        let bucket = |cached: u64, priced: u64| Bucket {
            provider: Some(Provider::Claude),
            records: 1,
            totals: Totals {
                cached_input: cached,
                ..Default::default()
            },
            priced_cached_input: priced,
            ..Default::default()
        };
        let savings = |buckets: Vec<Bucket>| {
            let summary = Summary {
                buckets,
                ..Default::default()
            };
            View::new(&summary, &[], None, &Plus1).cache_savings
        };
        assert_eq!(savings(vec![]), Savings::Unavailable);
        assert_eq!(savings(vec![bucket(10, 0)]), Savings::Unavailable);
        assert_eq!(savings(vec![bucket(10, 0), bucket(5, 5)]), Savings::Partial);
        assert_eq!(savings(vec![bucket(5, 5)]), Savings::Complete);
        // Nothing was read from the cache, so nothing is unknown.
        assert_eq!(savings(vec![bucket(0, 0)]), Savings::Complete);
    }
}
