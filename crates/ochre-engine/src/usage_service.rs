//! The Usage page's engine side (T3's `UsageService`): summaries of what the agents used, the
//! price table, the consent to read each agent's files, and subscription limit windows.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use ochre_core::{CommandError, ProviderKind};

use crate::usage::limits::{self, Limits};
use crate::usage::pricing::{self, PricingInfo, PricingStatus, RateTable};
use crate::usage::{Options, Provider, ScanCache, Summary, Window};
use crate::{Ochre, OchreError, Update};

/// A forced price refresh waits at least this long after the last try.
const RATES_RETRY_MS: i64 = 60_000;
/// Limits are read again at most this often unless asked.
const LIMITS_INTERVAL_MS: i64 = 5 * 60_000;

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
            roots.push(crate::usage::Root {
                provider: Provider::Muse,
                dir: home.join("sessions"),
            });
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
                roots.push(crate::usage::Root {
                    provider: Provider::Pi,
                    dir,
                });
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

impl Ochre {
    /// Whether `kind`'s agent is out of usage: one of its limit windows is used up and has not
    /// reset, or a thread of it stopped at a limit that still holds (T3's fallback model rule).
    pub fn provider_out_of_usage(&self, kind: ProviderKind) -> bool {
        let now = crate::provider::now_ms();
        let provider = match kind {
            ProviderKind::ClaudeCode => Some(Provider::Claude),
            ProviderKind::Codex => Some(Provider::Codex),
            ProviderKind::OpenCode => Some(Provider::Opencode),
            ProviderKind::Grok => Some(Provider::Grok),
            ProviderKind::Pi => Some(Provider::Pi),
            ProviderKind::Muse => Some(Provider::Muse),
            _ => None,
        };
        let used_up = provider.is_some_and(|p| {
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
}
