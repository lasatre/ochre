//! Model prices (T3's `usagePricing.ts`): LiteLLM's public table, fetched and kept for a day,
//! plus the user's own prices. T3 ships no prices of its own, and neither does Ochre.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Record, Speed};

pub const RATES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const RATES_API_URL: &str = "https://api.github.com/repos/BerriAI/litellm/contents/model_prices_and_context_window.json?ref=main";
pub const RATES_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const UNPRICEABLE: [&str; 6] = [
    "<synthetic>",
    "synthetic",
    "opus",
    "sonnet",
    "haiku",
    "fable",
];
const FIRST_PARTY: [&str; 7] = [
    "anthropic",
    "deepseek",
    "gemini",
    "meta",
    "mistral",
    "openai",
    "xai",
];

/// Per-token USD rates of one speed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_1h: f64,
}

impl Rates {
    fn scaled(&self, by: f64) -> Rates {
        Rates {
            input: self.input * by,
            output: self.output * by,
            cache_read: self.cache_read * by,
            cache_write: self.cache_write * by,
            cache_write_1h: self.cache_write_1h * by,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpeedRates {
    pub standard: Rates,
    pub fast: Option<Rates>,
    pub ultrafast: Option<Rates>,
}

impl SpeedRates {
    fn at(&self, speed: Speed) -> Option<Rates> {
        match speed {
            Speed::Standard => Some(self.standard),
            Speed::Fast => self.fast,
            Speed::Ultrafast => self.ultrafast,
        }
    }
}

/// A model's prices: its base, and tiers that bill a whole request above a prompt size.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRate {
    pub base: SpeedRates,
    /// (threshold tokens, rates), largest threshold first.
    pub tiers: Vec<(u64, SpeedRates)>,
}

fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// One speed's rates from fields with `suffix` (`""`, `_priority`, `_ultrafast`, or a tier's
/// `_above_200k_tokens…`), missing cache rates scaled off `fallback`'s ratios.
fn rates_with(entry: &Value, suffix: &str, fallback: Option<&Rates>) -> Option<Rates> {
    let input = num(entry, &format!("input_cost_per_token{suffix}"))?;
    let output = num(entry, &format!("output_cost_per_token{suffix}"))
        .or_else(|| fallback.map(|f| f.output))?;
    let ratio = |pick: fn(&Rates) -> f64| {
        fallback
            .filter(|f| f.input > 0.0)
            .map_or(input, |f| pick(f) / f.input * input)
    };
    let cache_read = num(entry, &format!("cache_read_input_token_cost{suffix}"))
        .unwrap_or_else(|| ratio(|r| r.cache_read));
    let cache_write = num(entry, &format!("cache_creation_input_token_cost{suffix}"))
        .unwrap_or_else(|| ratio(|r| r.cache_write));
    let cache_write_1h = num(
        entry,
        &format!("cache_creation_input_token_cost_above_1hr{suffix}"),
    )
    .unwrap_or(cache_write);
    Some(Rates {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h,
    })
}

fn speeds(entry: &Value, tier: &str, base: Option<&SpeedRates>) -> Option<SpeedRates> {
    let standard = rates_with(entry, tier, base.map(|b| &b.standard))?;
    let fast_scale = entry["provider_specific_entry"]["fast"]
        .as_f64()
        .filter(|n| *n > 0.0);
    let fast = match fast_scale {
        Some(by) => Some(standard.scaled(by)),
        None => rates_with(entry, &format!("{tier}_priority"), Some(&standard)),
    };
    let ultrafast = rates_with(entry, &format!("{tier}_ultrafast"), Some(&standard));
    Some(SpeedRates {
        standard,
        fast,
        ultrafast,
    })
}

/// A LiteLLM entry's rates; entries without input and output prices are not models.
pub fn parse_entry(entry: &Value) -> Option<ModelRate> {
    let base = speeds(entry, "", None)?;
    let mut thresholds: Vec<u64> = entry
        .as_object()?
        .keys()
        .filter_map(|k| {
            let rest = k.strip_prefix("input_cost_per_token_above_")?;
            let (n, after) = rest.split_once("k_tokens")?;
            if !matches!(after, "" | "_priority" | "_ultrafast")
                || n.is_empty()
                || n.len() > 7
                || !n.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            n.parse::<u64>().ok().map(|n| n * 1000)
        })
        .collect();
    thresholds.sort_unstable_by(|a, b| b.cmp(a));
    thresholds.dedup();
    let tiers = thresholds
        .into_iter()
        .filter_map(|t| {
            let suffix = format!("_above_{}k_tokens", t / 1000);
            speeds(entry, &suffix, Some(&base)).map(|r| (t, r))
        })
        .collect();
    Some(ModelRate { base, tiers })
}

/// The price table: names lowercased, with bare and Bedrock-less aliases.
#[derive(Clone, Debug, Default)]
pub struct RateTable {
    pub rates: HashMap<String, ModelRate>,
}

fn class(key: &str) -> bool {
    let prefix = key
        .split('/')
        .next()
        .unwrap_or_default()
        .split('.')
        .next()
        .unwrap_or_default();
    FIRST_PARTY.contains(&prefix)
}

impl RateTable {
    pub fn parse(doc: &Value) -> RateTable {
        let mut rates: HashMap<String, ModelRate> = HashMap::new();
        let Some(entries) = doc.as_object() else {
            return RateTable::default();
        };
        for (name, entry) in entries {
            if let Some(r) = parse_entry(entry) {
                rates.insert(name.trim().to_lowercase(), r);
            }
        }
        // Bare names: the first-party provider wins; equal claims that differ are dropped.
        let mut aliases: HashMap<String, Option<(bool, ModelRate)>> = HashMap::new();
        for (key, rate) in &rates {
            let bare = if let Some((_, b)) = key.rsplit_once('/') {
                b.to_owned()
            } else if let Some(b) = key.strip_prefix("anthropic.") {
                b.to_owned()
            } else {
                continue;
            };
            if rates.contains_key(&bare) {
                continue;
            }
            let first = class(key);
            match aliases.get_mut(&bare) {
                None => {
                    aliases.insert(bare, Some((first, rate.clone())));
                }
                Some(slot) => {
                    if let Some((held_first, held)) = slot.clone() {
                        if first && !held_first {
                            *slot = Some((true, rate.clone()));
                        } else if first == held_first && held != *rate {
                            *slot = None;
                        }
                    }
                }
            }
        }
        for (bare, r) in aliases {
            if let Some((_, r)) = r {
                rates.insert(bare, r);
            }
        }
        RateTable { rates }
    }

    /// A model's rate: lowercased, its `[…]` variant dropped; a placeholder name has none.
    pub fn lookup(&self, model: &str) -> Option<&ModelRate> {
        let mut key = model.trim().to_lowercase();
        if let Some(i) = key.find('[') {
            key.truncate(i);
        }
        let bare = key.rsplit('/').next().unwrap_or(&key);
        if UNPRICEABLE.contains(&bare) {
            return None;
        }
        self.rates.get(&key)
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

impl PriceOverride {
    fn rate(&self) -> ModelRate {
        let m = 1e-6;
        let input = self.input_cost_per_million_tokens * m;
        let write = self
            .cache_write_cost_per_million_tokens
            .map_or(input, |w| w * m);
        let standard = Rates {
            input,
            output: self.output_cost_per_million_tokens * m,
            cache_read: self
                .cache_read_cost_per_million_tokens
                .map_or(input, |r| r * m),
            cache_write: write,
            cache_write_1h: write,
        };
        ModelRate {
            base: SpeedRates {
                standard,
                fast: None,
                ultrafast: None,
            },
            tiers: vec![],
        }
    }
}

/// What a record cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Priced {
    pub cost: f64,
    pub source: CostSource,
    /// input, cache read, cache write, output.
    pub categories: Option<[f64; 4]>,
    pub premium: f64,
    pub savings: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostSource {
    ProviderReported,
    ModelPriced,
    #[default]
    Unpriced,
}

fn category_costs(r: &Rates, rec: &Record) -> [f64; 4] {
    let t = &rec.totals;
    let one_hour = rec.cache_1h.min(t.cache_creation) as f64;
    [
        t.uncached_input as f64 * r.input,
        t.cached_input as f64 * r.cache_read,
        (t.cache_creation as f64 - one_hour) * r.cache_write + one_hour * r.cache_write_1h,
        t.output as f64 * r.output,
    ]
}

/// The rates that apply to a request: the tier its prompt exceeds, at its speed.
fn applicable(rate: &ModelRate, rec: &Record, speed: Speed) -> Option<Rates> {
    let t = &rec.totals;
    let prompt =
        (t.uncached_input + t.cached_input + t.cache_creation) / u64::from(rec.model_calls.max(1));
    if let Some((_, tier)) = rate.tiers.iter().find(|(threshold, _)| prompt > *threshold) {
        return tier
            .at(speed)
            .or_else(|| rate.base.at(speed))
            .or(Some(tier.standard));
    }
    rate.base.at(speed).or(Some(rate.base.standard))
}

/// Prices one record (T3's `priceUsage`): the user's price, else the table's; a provider's own
/// figure scales the split; without a rate the provider's figure or nothing.
pub fn price(
    rec: &Record,
    table: &RateTable,
    overrides: &BTreeMap<String, PriceOverride>,
) -> Priced {
    let own = overrides.get(rec.model.trim()).map(PriceOverride::rate);
    let reported = if own.is_some() {
        None
    } else {
        rec.reported_cost
    };
    let rate = own.as_ref().or_else(|| {
        rec.rate_model
            .as_deref()
            .and_then(|m| table.lookup(m))
            .or_else(|| table.lookup(&rec.model))
    });
    let Some(rate) = rate else {
        return match reported {
            Some(cost) => Priced {
                cost,
                source: CostSource::ProviderReported,
                ..Default::default()
            },
            None => Priced::default(),
        };
    };
    let Some(rates) = applicable(rate, rec, rec.speed) else {
        return Priced::default();
    };
    let cats = category_costs(&rates, rec);
    let list: f64 = cats.iter().sum();
    if let Some(cost) = reported
        && list <= 0.0
    {
        return Priced {
            cost,
            source: CostSource::ProviderReported,
            ..Default::default()
        };
    }
    let premium = if rec.speed == Speed::Standard {
        0.0
    } else {
        applicable(rate, rec, Speed::Standard)
            .map_or(0.0, |s| list - category_costs(&s, rec).iter().sum::<f64>())
    };
    let scale = match reported {
        Some(r) if list > 0.0 => r / list,
        _ => 1.0,
    };
    Priced {
        cost: reported.unwrap_or(list),
        source: if reported.is_some() {
            CostSource::ProviderReported
        } else {
            CostSource::ModelPriced
        },
        categories: Some(cats.map(|c| c * scale)),
        premium: premium * scale,
        savings: rec.totals.cached_input as f64 * (rates.input - rates.cache_read),
    }
}

/// How fresh the table is (T3's `UsagePricing`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingInfo {
    pub status: PricingStatus,
    pub source: String,
    pub fetched_at: Option<i64>,
    pub known_models: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PricingStatus {
    Fresh,
    Cached,
    #[default]
    Unavailable,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheFile {
    fetched_at_ms: i64,
    document: Value,
}

pub fn cache_path(home: &Path) -> std::path::PathBuf {
    home.join("usage-model-rates.json")
}

/// The saved table and when it was fetched.
pub fn load(home: &Path) -> Option<(i64, Value)> {
    let f: CacheFile = serde_json::from_slice(&std::fs::read(cache_path(home)).ok()?).ok()?;
    Some((f.fetched_at_ms, f.document))
}

/// LiteLLM's table from GitHub (raw, else the API), saved for the next day.
pub fn fetch(home: &Path, now: i64) -> Result<Value, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .new_agent();
    let get = |url: &str, accept: &str| -> Result<Value, String> {
        let mut r = agent
            .get(url)
            .header("Accept", accept)
            .header("User-Agent", "ochre")
            .call()
            .map_err(|e| e.to_string())?;
        let text = r
            .body_mut()
            .with_config()
            .limit(64 << 20)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    };
    let doc = get(RATES_URL, "application/json")
        .or_else(|_| get(RATES_API_URL, "application/vnd.github.raw+json"))?;
    if !doc.is_object() {
        return Err("The price table is not a JSON object.".into());
    }
    let file = CacheFile {
        fetched_at_ms: now,
        document: doc.clone(),
    };
    if let Ok(bytes) = serde_json::to_vec(&file) {
        let tmp = cache_path(home).with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, cache_path(home));
        }
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use crate::usage::{Provider, Totals};
    use serde_json::json;

    fn rec(model: &str, totals: Totals, speed: Speed) -> Record {
        Record {
            provider: Provider::Claude,
            ts: 0,
            model: model.into(),
            rate_model: None,
            session: "s".into(),
            totals,
            cache_1h: 0,
            reported_cost: None,
            speed,
            model_calls: 1,
            dedupe: None,
        }
    }

    #[test]
    fn table_aliases_tiers_and_speeds() {
        let doc = json!({
            "claude-opus-4-5": { "input_cost_per_token": 5e-6, "output_cost_per_token": 25e-6,
                "cache_read_input_token_cost": 5e-7, "cache_creation_input_token_cost": 6.25e-6,
                "cache_creation_input_token_cost_above_1hr": 1e-5,
                "provider_specific_entry": { "fast": 2.0 } },
            "gemini/gemini-3-pro": { "input_cost_per_token": 2e-6, "output_cost_per_token": 1.2e-5,
                "input_cost_per_token_above_200k_tokens": 4e-6, "output_cost_per_token_above_200k_tokens": 1.8e-5 },
            "openrouter/gemini-3-pro": { "input_cost_per_token": 9e-6, "output_cost_per_token": 9e-6 },
            "sample_spec": { "max_tokens": 10 }
        });
        let t = RateTable::parse(&doc);
        assert!(t.lookup("sample_spec").is_none());
        // The first-party bare alias wins over a router's.
        assert_eq!(t.lookup("gemini-3-pro").unwrap().base.standard.input, 2e-6);
        assert!(t.lookup("claude-opus-4-5[1m]").is_some());
        assert!(t.lookup("opus").is_none());

        let small = Totals {
            uncached_input: 1000,
            cached_input: 0,
            cache_creation: 0,
            output: 1000,
            reasoning: 0,
        };
        let p = price(
            &rec("gemini-3-pro", small, Speed::Standard),
            &t,
            &BTreeMap::new(),
        );
        assert!((p.cost - (1000.0 * 2e-6 + 1000.0 * 1.2e-5)).abs() < 1e-12);
        let big = Totals {
            uncached_input: 300_000,
            ..small
        };
        let p = price(
            &rec("gemini-3-pro", big, Speed::Standard),
            &t,
            &BTreeMap::new(),
        );
        assert!((p.cost - (300_000.0 * 4e-6 + 1000.0 * 1.8e-5)).abs() < 1e-9);

        let mut r = rec("claude-opus-4-5", small, Speed::Fast);
        r.totals.cached_input = 2000;
        let p = price(&r, &t, &BTreeMap::new());
        assert_eq!(p.source, CostSource::ModelPriced);
        assert!(p.premium > 0.0 && (p.premium - p.cost / 2.0).abs() < 1e-12);
        assert!((p.savings - 2000.0 * (1e-5 - 1e-6)).abs() < 1e-12);

        // A user's price wins, even over a provider's own figure.
        let mut r = rec("my-model", small, Speed::Standard);
        r.reported_cost = Some(9.0);
        let own = BTreeMap::from([(
            "my-model".to_owned(),
            PriceOverride {
                input_cost_per_million_tokens: 1.0,
                output_cost_per_million_tokens: 2.0,
                cache_read_cost_per_million_tokens: None,
                cache_write_cost_per_million_tokens: None,
            },
        )]);
        assert!((price(&r, &t, &own).cost - 0.003).abs() < 1e-12);
        assert_eq!(
            price(&r, &t, &BTreeMap::new()).source,
            CostSource::ProviderReported
        );
        assert_eq!(
            price(
                &rec("unknown", small, Speed::Standard),
                &t,
                &BTreeMap::new()
            )
            .source,
            CostSource::Unpriced
        );
    }
}
