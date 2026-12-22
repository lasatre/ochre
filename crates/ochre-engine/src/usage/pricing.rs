//! Model prices (T3's `usagePricing.ts`): LiteLLM's public table, fetched and kept for a day,
//! plus the user's own prices. T3 ships no prices of its own, and neither does Ochre.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Record, Speed};
pub use ochre_wire::usage::PriceOverride;
pub use ochre_wire::usage::pricing::{CostSource, PricingInfo, PricingStatus};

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
const FIRST_PARTY: [&str; 10] = [
    "anthropic",
    "deepseek",
    "gemini",
    "meta",
    "minimax",
    "mistral",
    "moonshot",
    "openai",
    "xai",
    "zai",
];

/// Per-token USD rates of one speed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    /// `None` when unpublished: costs then count it as input, and savings are unknown.
    pub cache_read: Option<f64>,
    pub cache_write: f64,
    pub cache_write_1h: f64,
}

impl Rates {
    fn cache_read_or_input(&self) -> f64 {
        self.cache_read.unwrap_or(self.input)
    }

    fn scaled(&self, by: f64) -> Rates {
        Rates {
            input: self.input * by,
            output: self.output * by,
            cache_read: self.cache_read.map(|r| r * by),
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
    let cache_read = num(entry, &format!("cache_read_input_token_cost{suffix}")).or_else(|| {
        let f = fallback.filter(|f| f.input > 0.0)?;
        Some(f.cache_read? / f.input * input)
    });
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

/// A name's bare form: without its provider prefix or Bedrock's vendor one.
fn bare_name(key: &str) -> Option<&str> {
    match key.rsplit_once('/') {
        Some((_, bare)) => Some(bare),
        None => key.strip_prefix("anthropic."),
    }
    .filter(|bare| !bare.is_empty())
}

/// Two entries' shared rate, `None` when they disagree. Resellers often leave out speeds and
/// tiers, so what one lacks the other fills in (T3's `mergeAliasRate`).
fn merge_rates(a: &ModelRate, b: &ModelRate) -> Option<ModelRate> {
    let tokens = |a: &Rates, b: &Rates| -> Option<Rates> {
        let same = a.input == b.input
            && a.output == b.output
            && a.cache_read_or_input() == b.cache_read_or_input()
            && a.cache_write == b.cache_write
            && a.cache_write_1h == b.cache_write_1h;
        same.then_some(Rates {
            cache_read: a.cache_read.and(b.cache_read),
            ..*a
        })
    };
    let either = |a: Option<Rates>, b: Option<Rates>| match (a, b) {
        (Some(a), Some(b)) => tokens(&a, &b).map(Some),
        (a, b) => Some(a.or(b)),
    };
    let speeds = |a: &SpeedRates, b: &SpeedRates| {
        Some(SpeedRates {
            standard: tokens(&a.standard, &b.standard)?,
            fast: either(a.fast, b.fast)?,
            ultrafast: either(a.ultrafast, b.ultrafast)?,
        })
    };
    let tiers = match (a.tiers.is_empty(), b.tiers.is_empty()) {
        (true, _) => b.tiers.clone(),
        (_, true) => a.tiers.clone(),
        _ if a.tiers.len() != b.tiers.len() => return None,
        _ => a
            .tiers
            .iter()
            .zip(&b.tiers)
            .map(|((at, a), (bt, b))| (at == bt).then(|| speeds(a, b)).flatten().map(|r| (*at, r)))
            .collect::<Option<_>>()?,
    };
    Some(ModelRate {
        base: speeds(&a.base, &b.base)?,
        tiers,
    })
}

type RateMap = HashMap<String, ModelRate>;

/// Adds bare names: the first-party provider wins; equal claims that differ are dropped.
/// Returns the ones a reseller's price supplied.
fn add_bare_names(rates: &mut RateMap) -> Vec<String> {
    let mut claims: HashMap<String, (bool, Option<ModelRate>)> = HashMap::new();
    for (key, rate) in &*rates {
        let Some(bare) = bare_name(key).filter(|b| !rates.contains_key(*b)) else {
            continue;
        };
        let first = class(key);
        match claims.get_mut(bare) {
            Some((held_first, _)) if *held_first && !first => {}
            Some((held_first, held)) if *held_first == first => {
                *held = held.as_ref().and_then(|h| merge_rates(h, rate));
            }
            _ => {
                claims.insert(bare.to_owned(), (first, Some(rate.clone())));
            }
        }
    }
    let mut reseller = vec![];
    for (bare, (first, rate)) in claims {
        let Some(rate) = rate else { continue };
        if !first {
            reseller.push(bare.clone());
        }
        rates.insert(bare, rate);
    }
    reseller
}

/// The priced entry a chain of `alias_of` ends at; a chain that loops ends nowhere.
fn alias_end<'a>(
    rates: &RateMap,
    targets: &'a HashMap<String, String>,
    key: &str,
) -> Option<&'a str> {
    let mut next = targets.get(key)?;
    for _ in 0..=targets.len() {
        if rates.contains_key(next) {
            return Some(next);
        }
        next = targets.get(next)?;
    }
    None
}

/// T3's `correctResellerNames`: a maker's own `alias_of` beats the bare name a reseller's price
/// supplied. Names whose corrections depend on each other in a circle, and names the makers
/// disagree on, keep the reseller's, so entry order never matters.
fn correct_reseller_names(
    rates: &RateMap,
    targets: &HashMap<String, String>,
    reseller: &[String],
) -> RateMap {
    let mut makers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for key in targets.keys() {
        let Some(name) = bare_name(key).filter(|n| reseller.iter().any(|r| r == n)) else {
            continue;
        };
        if class(key)
            && !rates.contains_key(key)
            && let Some(end) = alias_end(rates, targets, key)
        {
            makers.entry(name).or_default().insert(end);
        }
    }
    fn reaches<'a>(
        makers: &BTreeMap<&'a str, BTreeSet<&'a str>>,
        from: &str,
        to: &str,
        seen: &mut BTreeSet<&'a str>,
    ) -> bool {
        makers.get(from).into_iter().flatten().any(|target| {
            *target == to || (seen.insert(target) && reaches(makers, target, to, seen))
        })
    }
    fn settled(
        rates: &RateMap,
        makers: &BTreeMap<&str, BTreeSet<&str>>,
        done: &mut RateMap,
        name: &str,
    ) -> Option<ModelRate> {
        if let Some(rate) = done.get(name) {
            return Some(rate.clone());
        }
        let own = rates.get(name)?.clone();
        let Some(targets) = makers.get(name) else {
            return Some(own);
        };
        let mut found = targets
            .iter()
            .map(|target| settled(rates, makers, done, target))
            .collect::<Vec<_>>()
            .into_iter();
        let first = found.next().flatten();
        let merged = found.fold(first, |a, b| merge_rates(&a?, &b?));
        let rate = merged.unwrap_or(own);
        done.insert(name.to_owned(), rate.clone());
        Some(rate)
    }
    let mut done = RateMap::new();
    for name in makers.keys() {
        if reaches(&makers, name, name, &mut BTreeSet::new())
            && let Some(rate) = rates.get(*name)
        {
            done.insert((*name).to_owned(), rate.clone());
        }
    }
    for name in makers.keys() {
        settled(rates, &makers, &mut done, name);
    }
    done
}

impl RateTable {
    pub fn parse(doc: &Value) -> RateTable {
        let Some(entries) = doc.as_object() else {
            return RateTable::default();
        };
        let mut rates = RateMap::new();
        let mut targets: HashMap<String, String> = HashMap::new();
        for (name, entry) in entries {
            let key = name.trim().to_lowercase();
            if let Some(r) = parse_entry(entry) {
                rates.insert(key, r);
            } else if let Some(target) = entry["alias_of"].as_str() {
                targets.insert(key, target.trim().to_lowercase());
            }
        }
        let reseller = add_bare_names(&mut rates);
        rates.extend(correct_reseller_names(&rates, &targets, &reseller));
        // After the priced entries, so an alias never replaces a name one of them supplied.
        let aliases: Vec<(String, ModelRate)> = targets
            .keys()
            .filter(|key| !rates.contains_key(*key))
            .filter_map(|key| {
                let end = alias_end(&rates, &targets, key)?;
                Some((key.clone(), rates.get(end)?.clone()))
            })
            .collect();
        rates.extend(aliases);
        add_bare_names(&mut rates);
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

fn override_rate(price: &PriceOverride) -> ModelRate {
    let m = 1e-6;
    let input = price.input_cost_per_million_tokens * m;
    let write = price
        .cache_write_cost_per_million_tokens
        .map_or(input, |w| w * m);
    let standard = Rates {
        input,
        output: price.output_cost_per_million_tokens * m,
        // A user who leaves it empty pays the input price for it: no savings, and known.
        cache_read: Some(
            price
                .cache_read_cost_per_million_tokens
                .map_or(input, |r| r * m),
        ),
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

/// What a record cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Priced {
    pub cost: f64,
    pub source: CostSource,
    /// input, cache read, cache write, output.
    pub categories: Option<[f64; 4]>,
    pub premium: f64,
    /// `None` when no price says what reading from the cache saved.
    pub savings: Option<f64>,
}

fn category_costs(r: &Rates, rec: &Record) -> [f64; 4] {
    let t = &rec.totals;
    let one_hour = rec.cache_1h.min(t.cache_creation) as f64;
    [
        t.uncached_input as f64 * r.input,
        t.cached_input as f64 * r.cache_read_or_input(),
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
    let own = overrides.get(rec.model.trim()).map(override_rate);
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
    let savings = rates
        .cache_read
        .map(|read| rec.totals.cached_input as f64 * (rates.input - read));
    let cats = category_costs(&rates, rec);
    let list: f64 = cats.iter().sum();
    if let Some(cost) = reported
        && list <= 0.0
    {
        return Priced {
            cost,
            source: CostSource::ProviderReported,
            savings,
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
        savings,
    }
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
    let agent = crate::outside::agent()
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
            tier_turn: None,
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
        assert!((p.savings.unwrap() - 2000.0 * (1e-5 - 1e-6)).abs() < 1e-12);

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

    fn input_of(doc: &Value, model: &str) -> Option<f64> {
        RateTable::parse(doc)
            .lookup(model)
            .map(|r| r.base.standard.input)
    }

    #[test]
    fn models_listed_by_alias_are_priced() {
        let doc = json!({
            "priced-1": { "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6 },
            "vendor/latest": { "alias_of": "Priced-1" },
            "vendor/newest": { "alias_of": "vendor/latest" },
            "vendor/loop-a": { "alias_of": "vendor/loop-b" },
            "vendor/loop-b": { "alias_of": "vendor/loop-a" },
            "vendor/nowhere": { "alias_of": "missing" }
        });
        for model in ["vendor/latest", "latest", "vendor/newest", "newest"] {
            assert_eq!(input_of(&doc, model), Some(1e-6), "{model}");
        }
        for model in ["loop-a", "vendor/loop-b", "nowhere"] {
            assert_eq!(input_of(&doc, model), None, "{model}");
        }
    }

    #[test]
    fn a_makers_alias_beats_a_resellers_price_for_the_bare_name() {
        let price = |n: f64| json!({ "input_cost_per_token": n, "output_cost_per_token": n });
        let doc = json!({
            "reseller/glm-9": price(9e-6),
            "zai/glm-9": { "alias_of": "zai/glm-9-0101" },
            "zai/glm-9-0101": price(1e-6),
            "reseller/kimi-9": price(9e-6),
            "moonshot/kimi-9": price(2e-6),
            "reseller/m-9": price(9e-6),
            "minimax/m-9": price(3e-6)
        });
        assert_eq!(input_of(&doc, "glm-9"), Some(1e-6));
        assert_eq!(input_of(&doc, "kimi-9"), Some(2e-6));
        assert_eq!(input_of(&doc, "m-9"), Some(3e-6));
        // A priced entry of the name itself is not an alias.
        assert_eq!(input_of(&doc, "reseller/glm-9"), Some(9e-6));
        // Corrections that depend on each other keep the reseller's prices, in any order.
        let doc = json!({
            "reseller/a": price(4e-6), "reseller/b": price(5e-6),
            "zai/a": { "alias_of": "b" }, "zai/b": { "alias_of": "a" }
        });
        assert_eq!(input_of(&doc, "a"), Some(4e-6));
        assert_eq!(input_of(&doc, "b"), Some(5e-6));
    }

    #[test]
    fn a_reseller_that_leaves_out_tiers_does_not_void_the_bare_name() {
        let doc = json!({
            "one/m": { "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6 },
            "two/m": { "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6,
                "input_cost_per_token_priority": 2e-6, "output_cost_per_token_priority": 4e-6 }
        });
        let table = RateTable::parse(&doc);
        assert_eq!(table.lookup("m").unwrap().base.fast.unwrap().input, 2e-6);
    }

    #[test]
    fn savings_are_unknown_without_a_cache_price() {
        let doc = json!({
            "bare": { "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6 },
            "same": { "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6, "cache_read_input_token_cost": 1e-6 }
        });
        let table = RateTable::parse(&doc);
        let cached = |model: &str| {
            let totals = Totals {
                cached_input: 1000,
                ..Default::default()
            };
            price(
                &rec(model, totals, Speed::Standard),
                &table,
                &BTreeMap::new(),
            )
        };
        // Priced as input, but nobody said what the cache costs.
        assert!((cached("bare").cost - 1e-3).abs() < 1e-12);
        assert_eq!(cached("bare").savings, None);
        assert_eq!(cached("same").savings, Some(0.0));
        assert_eq!(cached("unknown").savings, None);
    }
}
