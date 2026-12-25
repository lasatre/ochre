//! The Usage page's engine side (T3's `UsageService`): summaries of what the agents used, the
//! price table, the consent to read each agent's files, and subscription limit windows.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use ochre_core::{CommandError, ProviderKind};

use crate::usage::limits::{self, Limits};
use crate::usage::pricing::{self, PricingInfo, PricingStatus, RateTable};
use crate::usage::{Options, Provider, ScanCache, Summary, Totals, Window, Zone};
use crate::{Ochre, OchreError, Update};

/// A forced price refresh waits at least this long after the last try.
const RATES_RETRY_MS: i64 = 60_000;
/// How long a limits report waits for an engine that just started to read them once.
const FIRST_LIMITS_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
/// Limits are read again at most this often unless asked.
const LIMITS_INTERVAL_MS: i64 = 5 * 60_000;
/// How old they may be for a caller that asked for new ones.
const LIMITS_RECHECK_MS: i64 = 60_000;

#[derive(Default)]
pub(crate) struct UsageState {
    cache: Option<ScanCache>,
    table: Arc<RateTable>,
    info: PricingInfo,
    fetched_at: Option<i64>,
    last_try: Option<i64>,
    /// Models a refresh was already tried for.
    retried: HashSet<String>,
}

#[derive(Default)]
pub(crate) struct LimitsState {
    limits: BTreeMap<Provider, Limits>,
    read_at: Option<i64>,
    reading: bool,
}

impl Ochre {
    fn usage(&self) -> std::sync::MutexGuard<'_, UsageState> {
        self.inner.usage.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn claude_env(&self) -> BTreeMap<String, String> {
        self.settings().provider(ProviderKind::ClaudeCode).env
    }

    /// The log folders of the agents the user allowed (`all`: of every agent).
    fn usage_roots(&self, all: bool) -> Vec<crate::usage::Root> {
        let settings = self.settings();
        let access = settings.usage_access.clone();
        let mut roots = crate::usage::roots(&self.claude_env());
        // Pi's sessions Ochre launches live where its provider settings say: the environment
        // moves them, and a `--session-dir` launch argument moves only these (terminal sessions
        // stay in Pi's own folder, which is read too).
        // Muse's sessions live in the home it reports; a host asked once says where.
        if let Some(home) = self.muse_home() {
            roots.push(crate::usage::Root::new(
                Provider::Muse,
                home.join("sessions"),
            ));
        }
        let pi = settings.provider(ProviderKind::Pi);
        let env: Vec<(String, String)> = pi.env.into_iter().collect();
        let launch = crate::provider::pi_wire::launch_session_dir(&pi.args);
        for dir in [
            launch.map(|l| crate::provider::pi_wire::sessions_dir(&env, Some(&l))),
            Some(crate::provider::pi_wire::sessions_dir(&env, None)),
        ]
        .into_iter()
        .flatten()
        {
            if !roots
                .iter()
                .any(|r| r.provider == Provider::Pi && r.dir == dir)
            {
                roots.push(crate::usage::Root::new(Provider::Pi, dir));
            }
        }
        roots
            .into_iter()
            .filter(|r| all || access.get(r.provider.key()).map(String::as_str) == Some("allowed"))
            .collect()
    }

    /// Muse's home folder: asked of `muse serve` once per binary (its `initialize` reports it) and
    /// remembered. Until it answers there is none, and the answer is read at the next scan.
    fn muse_home(&self) -> Option<std::path::PathBuf> {
        let spec = self.launch_spec(ProviderKind::Muse);
        if !spec.enabled && !self.settings().usage_access.contains_key("muse") {
            return None;
        }
        if !spec.binary.exists() && which::which(&spec.binary).is_err() {
            return None;
        }
        let key = spec.binary.display().to_string();
        let slot = crate::provider::muse_wire::homes();
        let mut homes = slot.lock().unwrap_or_else(|e| e.into_inner());
        match homes.get(&key) {
            Some(Some(home)) => return Some(home.clone()),
            Some(None) => return None,
            None => {}
        }
        homes.insert(key.clone(), None);
        drop(homes);
        let cwd = self.config().home.clone();
        self.inner.runtime.spawn(async move {
            let env: Vec<(String, String)> = spec.env.clone();
            let found =
                crate::provider::muse_wire::discover_home(&spec.binary, &spec.args, &env, &cwd)
                    .await;
            let slot = crate::provider::muse_wire::homes();
            let mut homes = slot.lock().unwrap_or_else(|e| e.into_inner());
            match found {
                Some(home) => {
                    homes.insert(key, Some(home));
                }
                // Asked again at a later scan.
                None => {
                    homes.remove(&key);
                }
            }
        });
        None
    }

    /// Agents with files here whose reading the user has not answered (T3's access requests).
    pub fn usage_access_requests(&self) -> Vec<(Provider, Vec<String>)> {
        let access = self.settings().usage_access;
        let mut out: BTreeMap<Provider, Vec<String>> = BTreeMap::new();
        for r in self.usage_roots(true) {
            if access.contains_key(r.provider.key()) || !r.dir.exists() {
                continue;
            }
            out.entry(r.provider)
                .or_default()
                .push(r.dir.display().to_string());
        }
        out.into_iter().collect()
    }

    /// The user's answer: these agents may be read, the others not; neither is asked again.
    pub fn answer_usage_access(&self, answers: &[(Provider, bool)]) -> Result<(), OchreError> {
        let mut settings = self.settings();
        for (p, allowed) in answers {
            settings.usage_access.insert(
                p.key().to_owned(),
                if *allowed { "allowed" } else { "denied" }.to_owned(),
            );
        }
        self.update_settings(settings)?;
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            ochre.refresh_usage_limits(true).await;
        });
        Ok(())
    }

    /// The price table: from memory, the day-old saved copy, or LiteLLM (`force`: fetched now,
    /// at most once a minute).
    async fn usage_rates(&self, force: bool) -> (Arc<RateTable>, PricingInfo) {
        let now = crate::provider::now_ms();
        let home = self.inner.config.home.clone();
        {
            let mut u = self.usage();
            if u.fetched_at.is_none()
                && let Some((at, doc)) = pricing::load(&home)
            {
                u.table = Arc::new(RateTable::parse(&doc));
                u.fetched_at = Some(at);
                u.info = PricingInfo {
                    status: PricingStatus::Cached,
                    source: pricing::RATES_URL.into(),
                    fetched_at: Some(at),
                    known_models: u.table.rates.len(),
                };
            }
            let stale = u
                .fetched_at
                .is_none_or(|t| now - t >= pricing::RATES_TTL_MS);
            let recent_try = u.last_try.is_some_and(|t| now - t < RATES_RETRY_MS);
            if !(force || stale) || recent_try {
                return (u.table.clone(), u.info.clone());
            }
            u.last_try = Some(now);
        }
        let fetched = tokio::task::spawn_blocking(move || pricing::fetch(&home, now))
            .await
            .ok();
        let mut u = self.usage();
        match fetched {
            Some(Ok(doc)) => {
                u.table = Arc::new(RateTable::parse(&doc));
                u.fetched_at = Some(now);
                u.info = PricingInfo {
                    status: PricingStatus::Fresh,
                    source: pricing::RATES_URL.into(),
                    fetched_at: Some(now),
                    known_models: u.table.rates.len(),
                };
            }
            _ => {
                u.info.source = pricing::RATES_URL.into();
                u.info.status = if u.table.rates.is_empty() {
                    PricingStatus::Unavailable
                } else {
                    PricingStatus::Cached
                };
            }
        }
        (u.table.clone(), u.info.clone())
    }

    /// Fetches the price table again (T3's `refreshUsageRates`).
    pub async fn refresh_usage_rates(&self) -> PricingInfo {
        self.usage_rates(true).await.1
    }

    /// What the allowed agents used in `window` (T3's `getUsageSummary`).
    pub async fn usage_summary(&self, window: Window) -> Result<Summary, OchreError> {
        let _one = self.inner.usage_scan.lock().await;
        let started = std::time::Instant::now();
        let (mut table, mut info) = self.usage_rates(false).await;
        let settings = self.settings();
        let options = Options {
            overrides: settings.usage_price_overrides.clone(),
            aliases: settings.usage_model_aliases.clone(),
            filter: settings.usage_model_filter.clone(),
            codex_tiers: self.read(codex_tiers),
        };
        let roots = self.usage_roots(false);
        let home = self.inner.config.home.clone();
        let retention = settings.usage_retention_days;
        let mut cache = self.usage().cache.take();
        let run = |cache: Option<ScanCache>, table: Arc<RateTable>| {
            let (roots, window, options, home) =
                (roots.clone(), window.clone(), options.clone(), home.clone());
            tokio::task::spawn_blocking(move || {
                let mut cache = cache.unwrap_or_else(|| ScanCache::load(&home));
                let now = crate::provider::now_ms();
                let out = crate::usage::summarize(
                    &mut cache, &roots, &window, retention, &table, &options, now,
                );
                cache.save(&home);
                (cache, out)
            })
        };
        let (scanned, (mut buckets, mut sources)) = run(cache.take(), table.clone())
            .await
            .map_err(|e| CommandError::Invalid(format!("Usage read failed (scanFailed): {e}")))?;
        // A priced-looking model missing from the table: fetch it once more.
        let missing: Vec<String> = buckets
            .iter()
            .filter(|b| b.unpriced_records > 0 && !options.overrides.contains_key(&b.model))
            .map(|b| b.model.clone())
            .filter(|m| !self.usage().retried.contains(m))
            .collect();
        let mut scanned = scanned;
        if !missing.is_empty() {
            self.usage().retried.extend(missing);
            let (t, i) = self.usage_rates(true).await;
            if i.status == PricingStatus::Fresh {
                table = t;
                info = i;
                let (c, out) = run(Some(scanned), table.clone()).await.map_err(|e| {
                    CommandError::Invalid(format!("Usage read failed (scanFailed): {e}"))
                })?;
                scanned = c;
                (buckets, sources) = out;
            }
        }
        self.usage().cache = Some(scanned);
        Ok(Summary {
            window: Some(window),
            read_at: crate::provider::now_ms(),
            buckets,
            sources,
            pricing: info,
            scan_ms: started.elapsed().as_millis() as u64,
            access_requests: self.usage_access_requests(),
        })
    }

    /// The models seen in usage, for the price editor's suggestions.
    pub fn usage_models(&self, summary: &Summary) -> Vec<String> {
        let mut m: Vec<String> = summary.buckets.iter().map(|b| b.model.clone()).collect();
        m.extend(self.settings().usage_price_overrides.keys().cloned());
        m.sort();
        m.dedup();
        m
    }

    /// Each allowed agent's limit windows, as last read.
    pub fn usage_limits(&self) -> BTreeMap<Provider, Limits> {
        self.inner
            .usage_limits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .limits
            .clone()
    }

    /// A running session reported its provider's limit windows (Codex's rate-limit updates):
    /// they replace the last read, which is at most five minutes old.
    pub(crate) fn note_live_limits(&self, provider: Provider, limits: Limits) {
        self.inner
            .usage_limits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .limits
            .insert(provider, limits);
        let _ = self.inner.updates.send(Update::UsageLimits);
    }

    /// Limits for an agent that acts on them: read again unless they are under a minute old.
    pub async fn recheck_usage_limits(&self) {
        let read_at = self
            .inner
            .usage_limits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_at;
        let now = crate::provider::now_ms();
        if read_at.is_none_or(|t| now - t >= LIMITS_RECHECK_MS) {
            self.refresh_usage_limits(true).await;
        }
    }

    /// What is left of the subscription `kind` runs on, for an agent that picks who does a task.
    /// None when its limits are unknown or the user has not allowed reading them.
    pub fn usage_left(&self, kind: ProviderKind) -> Option<serde_json::Value> {
        let limits = self.usage_limits().remove(&usage_provider(kind)?)?;
        let mut left = left(&limits)?;
        left["out_of_usage"] = self.provider_out_of_usage(kind).into();
        Some(left)
    }

    /// Reads the allowed agents' limits (`manual`: now; else at most every five minutes).
    pub async fn refresh_usage_limits(&self, manual: bool) {
        let now = crate::provider::now_ms();
        {
            let mut s = self
                .inner
                .usage_limits
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if s.reading || (!manual && s.read_at.is_some_and(|t| now - t < LIMITS_INTERVAL_MS)) {
                return;
            }
            s.reading = true;
        }
        // The headless UI scripts show limits without an account (never asked in a release).
        #[cfg(debug_assertions)]
        if let Some(fake) = std::env::var_os("OCHRE_FAKE_USAGE_LIMITS")
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
        {
            let mut s = self
                .inner
                .usage_limits
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            s.limits = fake;
            s.read_at = Some(now);
            s.reading = false;
            drop(s);
            let _ = self.inner.updates.send(Update::UsageLimits);
            return;
        }
        let access = self.settings().usage_access;
        let allowed: Vec<Provider> = Provider::ALL
            .into_iter()
            .filter(|p| access.get(p.key()).map(String::as_str) == Some("allowed"))
            .collect();
        // Muse reports its windows only while a session runs: what a session last said stays.
        let (allowed, live_only): (Vec<Provider>, Vec<Provider>) =
            allowed.into_iter().partition(|p| *p != Provider::Muse);
        let claude_dir = self
            .claude_env()
            .get("CLAUDE_CONFIG_DIR")
            .map(std::path::PathBuf::from);
        let read = tokio::task::spawn_blocking(move || {
            allowed
                .into_iter()
                .map(|p| (p, limits::read(p, claude_dir.as_deref(), now)))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        {
            let mut s = self
                .inner
                .usage_limits
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut next = BTreeMap::new();
            for (p, l) in read {
                next.insert(p, limits::after_probe(s.limits.get(&p), l));
            }
            for p in live_only {
                if let Some(held) = s.limits.get(&p) {
                    next.insert(p, held.clone());
                }
            }
            s.limits = next;
            s.read_at = Some(now);
            s.reading = false;
        }
        let _ = self.inner.updates.send(Update::UsageLimits);
    }

    /// Limits are read every five minutes while any agent may be read.
    pub(crate) fn start_usage_limits(&self) {
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            loop {
                ochre.refresh_usage_limits(false).await;
                tokio::time::sleep(std::time::Duration::from_millis(LIMITS_INTERVAL_MS as u64))
                    .await;
            }
        });
    }
}

/// What each Codex turn Ochre ran was asked for (T3's `CodexUsageHistory`). A turn two threads
/// remember differently is left out.
fn codex_tiers(
    s: &ochre_core::State,
) -> std::collections::HashMap<String, (Option<String>, crate::usage::Speed)> {
    use crate::usage::Speed;
    let mut known = std::collections::HashMap::new();
    let mut unsure = std::collections::HashSet::new();
    for turn in s.turns.values() {
        let (Some(native), Some(asked)) = (&turn.provider_cursor, &turn.selection) else {
            continue;
        };
        if asked.provider != ProviderKind::Codex {
            continue;
        }
        let speed = match asked.model_options.get("serviceTier").map(String::as_str) {
            Some("fast" | "priority") => Speed::Fast,
            Some("ultrafast") => Speed::Ultrafast,
            None | Some("" | "default" | "standard") => Speed::Standard,
            Some(_) => continue,
        };
        let asked = (asked.model.clone(), speed);
        if let Some(before) = known.insert(native.clone(), asked.clone())
            && before != asked
        {
            unsure.insert(native.clone());
        }
    }
    known.retain(|turn, _| !unsure.contains(turn));
    known
}

/// The agent whose usage a provider's turns count against.
fn usage_provider(kind: ProviderKind) -> Option<Provider> {
    Some(match kind {
        ProviderKind::ClaudeCode => Provider::Claude,
        ProviderKind::Codex => Provider::Codex,
        ProviderKind::OpenCode => Provider::Opencode,
        ProviderKind::Grok => Provider::Grok,
        ProviderKind::Pi => Provider::Pi,
        ProviderKind::Muse => Provider::Muse,
        _ => return None,
    })
}

/// The windows of a subscription and what is left in each.
fn left(limits: &Limits) -> Option<serde_json::Value> {
    if limits.windows.is_empty() {
        return None;
    }
    let windows: Vec<_> = limits
        .windows
        .iter()
        .map(|w| {
            serde_json::json!({
                "window": w.label,
                "remaining_percent": w.remaining(),
                "resets_at": w.resets_at.map(crate::milestones::iso),
            })
        })
        .collect();
    Some(serde_json::json!({
        "windows": windows,
        "checked_at": crate::milestones::iso(limits.checked_at),
    }))
}

/// Whether a limit window is used up and has not reset.
fn windows_used_up(l: &Limits, now: i64) -> bool {
    // Claude's monthly spend cap covers extra usage when the account has plan windows.
    let has_plan_windows = l
        .windows
        .iter()
        .any(|w| matches!(w.id.as_str(), "five_hour" | "seven_day"));
    l.windows
        .iter()
        .filter(|w| !(has_plan_windows && w.id == "monthly_spend"))
        .any(|w| w.remaining() <= 0 && w.resets_at.is_none_or(|r| r > now))
}

/// What a usage report covers (T3's `t3 usage limits|tokens|cost`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageReport {
    Limits,
    Tokens,
    Cost,
}

impl Ochre {
    /// Usage or subscription limits as one JSON object (T3's `t3 usage`). `since` and `until`
    /// are inclusive `YYYY-MM-DD` days in this computer's time zone, today when left out. T3
    /// takes UTC days; Ochre's logs are summed by local day, as its Usage page shows them.
    pub async fn usage_report(
        &self,
        report: UsageReport,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<serde_json::Value, OchreError> {
        if report == UsageReport::Limits {
            return Ok(self.limits_report().await);
        }
        let window = day_window(since, until, crate::provider::now_ms())?;
        let summary = self.usage_summary(window).await?;
        Ok(summary_report(report, &summary))
    }

    /// The limits as last read: a report never asks the providers.
    async fn limits_report(&self) -> serde_json::Value {
        let allowed = self
            .settings()
            .usage_access
            .values()
            .any(|a| a == "allowed");
        let read_at = || {
            self.inner
                .usage_limits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .read_at
        };
        let started = std::time::Instant::now();
        while allowed && read_at().is_none() && started.elapsed() < FIRST_LIMITS_WAIT {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let mut accounts = vec![];
        let mut notices = vec![];
        for (provider, limits) in self.usage_limits() {
            if let Some(text) = limits.notice() {
                notices.push(serde_json::json!({ "provider": provider, "message": text }));
            }
            let windows: Vec<_> = limits
                .windows
                .iter()
                .map(|w| {
                    let mut v = serde_json::json!(w);
                    v["remainingPercent"] = w.remaining().into();
                    v
                })
                .collect();
            let runs = ProviderKind::SUPPORTED
                .iter()
                .find(|k| usage_provider(**k) == Some(provider));
            accounts.push(serde_json::json!({
                "provider": provider,
                "delegateProvider": runs,
                "displayName": provider.label(),
                "email": limits.email,
                "plan": limits.plan,
                "limits": { "checkedAt": limits.checked_at, "windows": windows },
            }));
        }
        let access: BTreeMap<_, _> = self.usage_access_requests().into_iter().collect();
        serde_json::json!({
            "readAt": crate::provider::now_ms(),
            "cached": true,
            "accounts": accounts,
            "notices": notices,
            "accessRequests": access,
        })
    }
}

fn day_window(since: Option<&str>, until: Option<&str>, now: i64) -> Result<Window, CommandError> {
    let today = crate::usage::day_of(now);
    let day = |text: Option<&str>| {
        let text = text.unwrap_or(&today);
        // Only the padded form: days are compared as text.
        chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()
            .filter(|d| d.format("%Y-%m-%d").to_string() == text)
            .ok_or_else(|| {
                CommandError::Invalid(format!(
                    "'{text}' is not a valid calendar date (YYYY-MM-DD)."
                ))
            })
    };
    let (since, until) = (day(since)?, day(until)?);
    if since > until {
        return Err(CommandError::Invalid(
            "The first day must not be after the last.".into(),
        ));
    }
    let start = |d: chrono::NaiveDate| crate::usage::LocalZone.start_of(d).unwrap_or(0);
    Ok(Window {
        since_day: since.to_string(),
        until_day: until.to_string(),
        since_ms: start(since),
        until_ms: start(until + chrono::Days::new(1)),
        hourly: false,
    })
}

fn summary_report(report: UsageReport, summary: &Summary) -> serde_json::Value {
    let mut out = serde_json::json!(summary);
    let buckets = &summary.buckets;
    if report == UsageReport::Cost {
        out["costKind"] = "api-equivalent".into();
        out["costUsd"] = buckets.iter().map(|b| b.cost_usd).sum::<f64>().into();
        out["cacheSavingsUsd"] = buckets
            .iter()
            .map(|b| b.cache_savings_usd)
            .sum::<f64>()
            .into();
        let sum = |of: fn(&ochre_wire::usage::Bucket) -> u64| buckets.iter().map(of).sum();
        out["cacheSavingsStatus"] = serde_json::json!(ochre_wire::usage::Savings::of(
            sum(|b| b.records),
            sum(|b| b.totals.cached_input),
            sum(|b| b.priced_cached_input),
        ));
        out["unpricedRecords"] = buckets
            .iter()
            .map(|b| b.unpriced_records)
            .sum::<u64>()
            .into();
    } else {
        let mut totals = Totals::default();
        for b in buckets {
            totals.add(&b.totals);
        }
        out["totals"] = serde_json::json!(totals);
        out["totalTokens"] = totals.sum().into();
    }
    out
}

impl Ochre {
    /// Whether `kind`'s agent is out of usage: one of its limit windows is used up and has not
    /// reset, or a thread of it stopped at a limit that still holds (T3's fallback model rule).
    pub fn provider_out_of_usage(&self, kind: ProviderKind) -> bool {
        let now = crate::provider::now_ms();
        let used_up = usage_provider(kind).is_some_and(|p| {
            self.usage_limits()
                .get(&p)
                .is_some_and(|l| windows_used_up(l, now))
        });
        used_up
            || self.read(|s| {
                s.threads.values().any(|t| {
                    t.provider == kind
                        && t.usage_limit
                            .as_ref()
                            .is_some_and(|l| l.reset_at.is_some_and(|r| r > now))
                })
            })
    }

    /// T3's new-thread model for a project: its default, or the fallback model when the
    /// default agent is out of usage and the fallback's is not.
    pub fn new_thread_model(
        &self,
        project: Option<&ochre_core::ProjectId>,
    ) -> (ProviderKind, Option<String>, Option<String>) {
        let settings = match project {
            Some(p) => self.settings_for(p),
            None => self.settings(),
        };
        if let Some(fallback) = &self.settings().fallback_model
            && self.provider_out_of_usage(settings.default_provider)
            && !self.provider_out_of_usage(fallback.provider)
        {
            return (
                fallback.provider,
                Some(fallback.model.clone()).filter(|m| !m.is_empty()),
                fallback.effort.clone(),
            );
        }
        (
            settings.default_provider,
            settings.default_model,
            settings.default_effort,
        )
    }
}

#[cfg(test)]
mod report_tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use crate::usage::Bucket;

    #[test]
    fn days_are_checked_and_default_to_today() {
        let now = 1_790_000_000_000;
        let today = crate::usage::day_of(now);
        let w = day_window(None, None, now).unwrap();
        assert_eq!((&w.since_day, &w.until_day), (&today, &today));
        assert!(w.since_ms <= now && now < w.until_ms);
        let w = day_window(Some("2026-09-01"), Some("2026-09-26"), now).unwrap();
        assert!(w.contains(0, "2026-09-26") && !w.contains(0, "2026-09-27"));
        for (since, until) in [
            ("2026-02-30", "2026-03-01"),
            ("2026-9-1", "2026-09-26"),
            ("2026-09-26", "2026-09-01"),
        ] {
            assert!(day_window(Some(since), Some(until), now).is_err());
        }
    }

    #[test]
    fn reasoning_tokens_are_counted_once_and_costs_are_summed() {
        let bucket = |cost: f64, unpriced: u64| Bucket {
            totals: Totals {
                uncached_input: 10,
                cached_input: 5,
                cache_creation: 2,
                output: 7,
                reasoning: 3,
            },
            cost_usd: cost,
            unpriced_records: unpriced,
            records: 1,
            priced_cached_input: if unpriced == 0 { 5 } else { 0 },
            ..Default::default()
        };
        let summary = Summary {
            buckets: vec![bucket(1.5, 0), bucket(0.25, 2)],
            ..Default::default()
        };
        let tokens = summary_report(UsageReport::Tokens, &summary);
        assert_eq!(tokens["totalTokens"], 48);
        assert_eq!(tokens["totals"]["reasoning"], 6);
        assert_eq!(tokens["buckets"].as_array().unwrap().len(), 2);
        let cost = summary_report(UsageReport::Cost, &summary);
        assert_eq!(cost["costUsd"], 1.75);
        assert_eq!(cost["unpricedRecords"], 2);
        assert_eq!(cost["cacheSavingsStatus"], "partial");
        assert_eq!(cost["costKind"], "api-equivalent");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::limits::{LimitWindow, WindowKind};

    fn limits(windows: &[(&str, f64)]) -> Limits {
        Limits {
            windows: windows
                .iter()
                .map(|(id, used)| LimitWindow {
                    id: (*id).into(),
                    kind: WindowKind::Other,
                    label: String::new(),
                    used_percent: *used,
                    resets_at: None,
                    window_duration_mins: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn what_is_left_names_each_window_and_unknown_limits_say_nothing() {
        assert_eq!(left(&limits(&[])), None);
        let mut l = limits(&[("five_hour", 37.0)]);
        l.windows[0].label = "5-hour".into();
        l.windows[0].resets_at = Some(0);
        l.checked_at = 0;
        assert_eq!(
            left(&l),
            Some(serde_json::json!({
                "windows": [{
                    "window": "5-hour",
                    "remaining_percent": 63,
                    "resets_at": crate::milestones::iso(0),
                }],
                "checked_at": crate::milestones::iso(0),
            }))
        );
    }

    #[test]
    fn a_used_up_spend_cap_counts_only_without_plan_windows() {
        let seat = [("five_hour", 20.0), ("seven_day", 40.0)];
        let capped = [seat.as_slice(), &[("monthly_spend", 100.0)]].concat();
        assert!(!windows_used_up(&limits(&capped), 0));
        assert!(windows_used_up(&limits(&[("monthly_spend", 100.0)]), 0));
        assert!(windows_used_up(
            &limits(&[("five_hour", 100.0), ("monthly_spend", 100.0)]),
            0
        ));
    }

    #[test]
    fn a_codex_turns_tier_is_what_ochre_asked_for() {
        use crate::usage::Speed;
        let turn = |id: &str, native: &str, tier: Option<&str>| -> ochre_core::Turn {
            let mut options = serde_json::Map::new();
            if let Some(tier) = tier {
                options.insert("serviceTier".into(), tier.into());
            }
            serde_json::from_value(serde_json::json!({
                "id": id, "thread_id": "t", "status": { "state": "completed" }, "created_at": 1,
                "started_at": 1, "ended_at": 2, "checkpoint_before": null, "checkpoint_after": null,
                "provider_cursor": native,
                "selection": { "provider": "codex", "model": "gpt-x", "model_options": options },
            }))
            .expect("a turn")
        };
        let mut state = ochre_core::State::default();
        for t in [
            turn("1", "a", Some("priority")),
            turn("2", "b", None),
            turn("3", "c", Some("flex")),
            // A fork keeps its source's turns; one that disagrees says nothing.
            turn("4", "d", Some("fast")),
            turn("5", "d", None),
        ] {
            state.turns.insert(t.id.clone(), t);
        }
        let tiers = codex_tiers(&state);
        assert_eq!(tiers["a"], (Some("gpt-x".to_owned()), Speed::Fast));
        assert_eq!(tiers["b"].1, Speed::Standard);
        assert_eq!(tiers.len(), 2);
    }
}
