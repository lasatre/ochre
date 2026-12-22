//! T3's model manifest (`ModelManifest.ts`): the file that says which models Claude Code has, with
//! their names, aliases, options and context windows. A copy is built in (T3's own file, MIT), a
//! newer one is downloaded from T3's repository, and the last good download is kept in the home.
//!
//! The file comes from the internet and decides what a provider is started with, so it is taken
//! whole or not at all, by the rules of T3's schema: fields this build does not know are ignored,
//! a value it does not know (another `version`, a new `status` or option type) refuses the file.
//! On top of T3's rules, sizes are limited and every Claude value that can reach a command line
//! must look like an identifier ([`is_argument`]).
//!
//! Not used: `compatibility`, which rates provider versions against releases of T3 Code.

use crate::models::Choice;
use chrono::{DateTime, NaiveDate, NaiveTime};
use ochre_core::ProviderKind;
use ochre_wire::providers::{compare_versions, parse_version};
use serde::Deserialize;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

pub const URL: &str = "https://raw.githubusercontent.com/pingdotgg/t3code/main/apps/server/src/provider/model-manifest.json";
/// Names another address (tests), or `off`.
pub const URL_ENV: &str = "OCHRE_MODEL_MANIFEST_URL";

const TTL_MS: i64 = 60 * 60 * 1000;
/// GitHub's raw CDN caches about this long, so a shorter window buys nothing.
const ON_DEMAND_TTL_MS: i64 = 5 * 60 * 1000;
const RETRY_MS: i64 = 5 * 60 * 1000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const NEW_BADGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// T3's file is 33 KB.
const MAX_BYTES: u64 = 1 << 20;
const MAX_MODELS: usize = 500;
const MAX_LIST: usize = 64;
const MAX_TEXT: usize = 300;
const MAX_ARGUMENT: usize = 128;
const MAX_WINDOW: f64 = 1e9;

#[derive(Debug, PartialEq)]
pub struct Manifest {
    /// 0 when the file has no date, which ranks below every dated one.
    updated_at: i64,
    catalogs: BTreeMap<String, Catalog>,
}

#[derive(Debug, PartialEq)]
pub struct Catalog {
    pub default: String,
    pub models: Vec<Model>,
}

#[derive(Debug, PartialEq)]
pub struct Model {
    pub slug: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub legacy: bool,
    released_at: Option<i64>,
    pub min_version: Option<String>,
    max_version_exclusive: Option<String>,
    pub profile: Arc<Profile>,
}

/// What a model's options are and what they do to the command line.
#[derive(Debug, Default, PartialEq)]
pub struct Profile {
    pub options: Vec<Descriptor>,
    /// Effort levels the prompt asks for, not a flag (T3's `promptInjectedValues`: Ultrathink).
    pub prompt_injected: Vec<String>,
    pub effort_map: BTreeMap<String, Option<String>>,
    /// Option id -> choice id -> text appended to the model id (`contextWindow` `1m` -> `[1m]`).
    pub model_suffixes: BTreeMap<String, BTreeMap<String, String>>,
    /// The context window of a `contextWindow` choice, in tokens.
    pub context_window_tokens: BTreeMap<String, u64>,
    pub fixed_context_window_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    pub id: String,
    pub label: String,
    pub kind: &'static str,
    pub options: Vec<Choice>,
}

impl Model {
    /// T3's "New" mark: a current model in the week after its release.
    pub fn is_new(&self, now: i64) -> bool {
        !self.legacy
            && self
                .released_at
                .is_some_and(|at| now >= at && now - at < NEW_BADGE_MS)
    }

    /// Whether this version of the CLI has the model. An unknown version hides nothing.
    pub fn runs_on(&self, version: Option<&str>) -> bool {
        let Some(version) = version else { return true };
        self.min_version
            .as_deref()
            .is_none_or(|min| compare_versions(version, min).is_none_or(Ordering::is_ge))
            && self
                .max_version_exclusive
                .as_deref()
                .is_none_or(|max| compare_versions(version, max).is_none_or(Ordering::is_lt))
    }

    /// The version to update to for a current model this CLI is too old for.
    pub fn update_needed(&self, version: Option<&str>) -> Option<&str> {
        let min = self.min_version.as_deref().filter(|_| !self.legacy)?;
        (compare_versions(version?, min) == Some(Ordering::Less)).then_some(min)
    }
}

impl Catalog {
    pub fn find(&self, model: &str) -> Option<&Model> {
        let model = model.trim();
        self.models.iter().find(|m| m.slug == model).or_else(|| {
            self.models
                .iter()
                .find(|m| m.aliases.iter().any(|a| a.eq_ignore_ascii_case(model)))
        })
    }
}

impl Manifest {
    /// Claude's models: the built-in ones when this file has none.
    pub fn claude(&self) -> &Catalog {
        self.catalogs.get(CLAUDE).unwrap_or_else(|| {
            // INFALLIBLE: `the_built_in_manifest_decodes`.
            bundled_ref()
                .catalogs
                .get(CLAUDE)
                .expect("the built-in manifest has Claude's models")
        })
    }

    /// What the file says about a provider that lists its own models.
    pub fn catalog(&self, kind: ProviderKind) -> Option<&Catalog> {
        self.catalogs.get(match kind {
            ProviderKind::ClaudeCode => CLAUDE,
            ProviderKind::Codex => "codex",
            ProviderKind::Antigravity => "antigravity",
            _ => return None,
        })
    }
}

const CLAUDE: &str = "claudeAgent";

fn bundled_ref() -> &'static Arc<Manifest> {
    static BUNDLED: OnceLock<Arc<Manifest>> = OnceLock::new();
    BUNDLED.get_or_init(|| {
        // INFALLIBLE: `the_built_in_manifest_decodes`.
        let manifest = serde_json::from_str(include_str!("../resources/model-manifest.json"))
            .map_err(|e| e.to_string())
            .and_then(|json| decode(&json))
            .expect("the built-in manifest decodes");
        Arc::new(manifest)
    })
}

/// The copy this build came with.
pub fn bundled() -> Arc<Manifest> {
    bundled_ref().clone()
}

// The file, as T3's schema has it.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    version: u64,
    updated_at: Option<String>,
    #[serde(rename = "currentModels")]
    _current_models: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    providers: BTreeMap<String, FileCatalog>,
}

#[derive(Deserialize)]
struct FileCatalog {
    #[serde(default)]
    defaults: FileDefaults,
    profiles: BTreeMap<String, FileProfile>,
    models: Vec<FileModel>,
}

#[derive(Default, Deserialize)]
struct FileDefaults {
    chat: Option<String>,
}

#[derive(Deserialize)]
struct FileProfile {
    #[serde(default)]
    capabilities: FileCapabilities,
    adapter: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileCapabilities {
    #[serde(default)]
    option_descriptors: Vec<FileDescriptor>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FileDescriptor {
    #[serde(rename_all = "camelCase")]
    Select {
        id: String,
        label: String,
        options: Vec<Choice>,
        #[serde(default)]
        prompt_injected_values: Vec<String>,
    },
    Boolean {
        id: String,
        label: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileModel {
    slug: String,
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    status: Status,
    released_at: Option<String>,
    profile: Option<String>,
    adapter: Option<Value>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Current,
    Legacy,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeProfileAdapter {
    #[serde(default)]
    claude_code: ClaudeProfile,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ClaudeProfile {
    effort_map: BTreeMap<String, Option<String>>,
    model_suffixes: BTreeMap<String, BTreeMap<String, String>>,
    context_window_tokens: BTreeMap<String, f64>,
    fixed_context_window_tokens: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ModelAdapter {
    claude_code: VersionRange,
    codex: VersionRange,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct VersionRange {
    min_version: Option<String>,
    max_version_exclusive: Option<String>,
}

/// A name or label: shown, never run.
fn text(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("a text is empty".into());
    }
    if value.chars().count() > MAX_TEXT || value.chars().any(char::is_control) {
        return Err("a text is too long or has control characters".into());
    }
    Ok(value.to_owned())
}

/// Characters that mean nothing to a command line or to `cmd.exe`, which runs npm's `claude.cmd`.
fn is_plain(value: &str) -> bool {
    value.len() <= MAX_ARGUMENT
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/@+[]".contains(&b))
}

/// Whether a value stays the one argument it is: never empty, never a flag.
fn is_argument(value: &str) -> bool {
    is_plain(value) && value.starts_with(|c: char| c.is_ascii_alphanumeric())
}

fn argument(value: &str) -> Result<String, String> {
    let value = value.trim();
    if is_argument(value) {
        Ok(value.to_owned())
    } else {
        Err(format!("{value:?} is not a model or option id"))
    }
}

fn at_most<T>(items: &[T], most: usize) -> Result<(), String> {
    if items.len() > most {
        return Err("a list is too long".into());
    }
    Ok(())
}

fn tokens(value: f64) -> Result<u64, String> {
    if (1.0..=MAX_WINDOW).contains(&value) {
        Ok(value as u64)
    } else {
        Err(format!("{value} is not a context window"))
    }
}

fn adapter<T: Default + serde::de::DeserializeOwned>(value: Option<Value>) -> Result<T, String> {
    value.map_or_else(
        || Ok(T::default()),
        |v| serde_json::from_value(v).map_err(|e| e.to_string()),
    )
}

fn version(value: Option<String>) -> Result<Option<String>, String> {
    value
        .map(|v| {
            let v = v.trim();
            match parse_version(v) {
                Some(_) => Ok(v.to_owned()),
                None => Err(format!("{v:?} is not a version")),
            }
        })
        .transpose()
}

fn profile(file: FileProfile, claude: bool) -> Result<Profile, String> {
    at_most(&file.capabilities.option_descriptors, MAX_LIST)?;
    let mut out = Profile::default();
    for descriptor in file.capabilities.option_descriptors {
        out.options.push(match descriptor {
            FileDescriptor::Boolean { id, label } => Descriptor {
                id: argument(&id)?,
                label: text(&label)?,
                kind: "boolean",
                options: vec![],
            },
            FileDescriptor::Select {
                id,
                label,
                options,
                prompt_injected_values,
            } => {
                at_most(&options, MAX_LIST)?;
                at_most(&prompt_injected_values, MAX_LIST)?;
                for value in &prompt_injected_values {
                    out.prompt_injected.push(argument(value)?);
                }
                Descriptor {
                    id: argument(&id)?,
                    label: text(&label)?,
                    kind: "select",
                    options: options
                        .into_iter()
                        .map(|c| {
                            Ok(Choice {
                                id: argument(&c.id)?,
                                label: text(&c.label)?,
                                is_default: c.is_default,
                            })
                        })
                        .collect::<Result<_, String>>()?,
                }
            }
        });
    }
    if !claude {
        return Ok(out);
    }
    let adapter: ClaudeProfileAdapter = adapter(file.adapter)?;
    let adapter = adapter.claude_code;
    for (level, sent) in adapter.effort_map {
        out.effort_map.insert(
            argument(&level)?,
            sent.as_deref().map(argument).transpose()?,
        );
    }
    for (option, suffixes) in adapter.model_suffixes {
        let suffixes = suffixes
            .into_iter()
            .map(|(choice, suffix)| {
                if suffix.is_empty() || !is_plain(&suffix) {
                    return Err(format!("{suffix:?} is not a model suffix"));
                }
                Ok((argument(&choice)?, suffix))
            })
            .collect::<Result<_, String>>()?;
        out.model_suffixes.insert(argument(&option)?, suffixes);
    }
    for (choice, window) in adapter.context_window_tokens {
        out.context_window_tokens
            .insert(argument(&choice)?, tokens(window)?);
    }
    out.fixed_context_window_tokens = adapter
        .fixed_context_window_tokens
        .map(tokens)
        .transpose()?;
    Ok(out)
}

fn catalog(file: FileCatalog, claude: bool) -> Result<Catalog, String> {
    if file.profiles.len() > MAX_MODELS {
        return Err("too many profiles".into());
    }
    at_most(&file.models, MAX_MODELS)?;
    let profiles = file
        .profiles
        .into_iter()
        .map(|(name, p)| Ok((name, Arc::new(profile(p, claude)?))))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let mut seen = HashSet::new();
    let mut models = Vec::with_capacity(file.models.len());
    for m in file.models {
        // Another provider's ids are only compared with the ones it lists itself.
        let id = |v: &str| if claude { argument(v) } else { text(v) };
        let slug = id(&m.slug)?;
        if !seen.insert(slug.clone()) {
            return Err(format!("the model {slug} is listed twice"));
        }
        at_most(&m.aliases, MAX_LIST)?;
        let profile = match m.profile {
            None => Arc::default(),
            Some(name) => profiles
                .get(name.trim())
                .cloned()
                .ok_or_else(|| format!("{slug} names a profile that is not there"))?,
        };
        let range = if claude {
            adapter::<ModelAdapter>(m.adapter)?.claude_code
        } else {
            // T3 reads Codex's leniently: a range that does not decode is no range.
            let codex = adapter::<ModelAdapter>(m.adapter).unwrap_or_default().codex;
            VersionRange {
                min_version: codex.min_version.filter(|v| parse_version(v).is_some()),
                max_version_exclusive: None,
            }
        };
        let (min_version, max_version_exclusive) = (
            version(range.min_version)?,
            version(range.max_version_exclusive)?,
        );
        if let (Some(min), Some(max)) = (&min_version, &max_version_exclusive)
            && compare_versions(min, max) != Some(Ordering::Less)
        {
            return Err(format!("{slug} needs a version below its own minimum"));
        }
        models.push(Model {
            name: text(&m.name)?,
            aliases: m
                .aliases
                .iter()
                .map(|a| id(a))
                .collect::<Result<_, String>>()?,
            legacy: m.status == Status::Legacy,
            released_at: m.released_at.as_deref().and_then(date_ms),
            min_version,
            max_version_exclusive,
            profile,
            slug,
        });
    }
    let default = match file.defaults.chat {
        Some(chat) => {
            let chat = chat.trim().to_owned();
            if !seen.contains(&chat) {
                return Err(format!("the default {chat:?} is not a listed model"));
            }
            chat
        }
        None => models
            .iter()
            .find(|m| !m.legacy)
            .or(models.first())
            .map(|m| m.slug.clone())
            .unwrap_or_default(),
    };
    if claude && models.is_empty() {
        return Err("Claude has no models".into());
    }
    Ok(Catalog { default, models })
}

/// Reads a manifest, or says why it is refused.
pub fn decode(json: &Value) -> Result<Manifest, String> {
    let file = File::deserialize(json).map_err(|e| e.to_string())?;
    if file.version != 1 {
        return Err(format!("version {} is not supported", file.version));
    }
    Ok(Manifest {
        updated_at: file.updated_at.as_deref().and_then(date_ms).unwrap_or(0),
        catalogs: file
            .providers
            .into_iter()
            .map(|(name, c)| {
                let catalog = catalog(c, name == CLAUDE).map_err(|e| format!("{name}: {e}"))?;
                Ok((name, catalog))
            })
            .collect::<Result<_, String>>()?,
    })
}

/// An ISO timestamp, or a date as midnight UTC, as `Date.parse` reads them.
fn date_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    DateTime::parse_from_rfc3339(value)
        .map(|t| t.timestamp_millis())
        .ok()
        .or_else(|| {
            let day = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
            Some(day.and_time(NaiveTime::MIN).and_utc().timestamp_millis())
        })
}

/// Where a newer manifest is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// Never fetched. The engine's own default, so a test cannot reach the network by accident:
    /// only the app turns the download on.
    #[default]
    Off,
    Url(String),
}

impl Source {
    /// T3's file, unless [`URL_ENV`] says otherwise. An Ochre that runs the fake Claude is a test.
    pub fn from_env(claude_binary: Option<&Path>) -> Self {
        Self::choose(std::env::var(URL_ENV).ok().as_deref(), claude_binary)
    }

    fn choose(named: Option<&str>, claude_binary: Option<&Path>) -> Self {
        match named.map(str::trim) {
            Some("" | "off") => Self::Off,
            Some(url) => Self::Url(url.to_owned()),
            None if claude_binary
                .and_then(Path::file_name)
                .is_some_and(|n| n.to_string_lossy().starts_with("ochre-fake-")) =>
            {
                Self::Off
            }
            None => Self::Url(URL.to_owned()),
        }
    }
}

/// How stale a manifest a refresh puts up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// Provider checks: an hour.
    Due,
    /// Someone looks at the model list: 5 minutes.
    OnDemand,
    /// Someone asked for it (Refresh), or a provider was just updated.
    Now,
}

struct State {
    source: Source,
    manifest: Arc<Manifest>,
    fetched_at: Option<i64>,
    last_attempt: Option<i64>,
    /// Downloads that ended, well or not.
    ended: u64,
}

/// The manifest in use and its downloads.
pub struct Service {
    cache: PathBuf,
    state: Mutex<State>,
    /// One download at a time. Reading the manifest never takes it.
    fetching: tokio::sync::Mutex<()>,
}

impl Service {
    /// Starts with the built-in manifest, or the home's copy unless it is older.
    pub fn open(home: &Path) -> Self {
        let cache = home.join("model-manifest.json");
        let (mut manifest, mut fetched_at) = (bundled(), None);
        if let Some((at, saved)) = load(&cache)
            && saved.updated_at >= manifest.updated_at
        {
            (manifest, fetched_at) = (Arc::new(saved), Some(at));
        }
        Self {
            cache,
            state: Mutex::new(State {
                source: Source::Off,
                manifest,
                fetched_at,
                last_attempt: None,
                ended: 0,
            }),
            fetching: tokio::sync::Mutex::new(()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn current(&self) -> Arc<Manifest> {
        self.state().manifest.clone()
    }

    pub fn set_source(&self, source: Source) {
        self.state().source = source;
    }

    /// Downloads the manifest when it is due and `allowed`; answers whether the one in use changed.
    /// A failure is logged and leaves everything as it was.
    pub async fn refresh(&self, how: Refresh, now: i64, allowed: impl Fn() -> bool) -> bool {
        let asked = self.state().ended;
        let _one = self.fetching.lock().await;
        let url = {
            let mut state = self.state();
            let Source::Url(url) = state.source.clone() else {
                return false;
            };
            // A time in the future is a clock that was set back.
            let within = |at: Option<i64>, ms: i64| at.is_some_and(|at| now >= at && now - at < ms);
            let fresh = match how {
                Refresh::Due => within(state.fetched_at, TTL_MS),
                Refresh::OnDemand => within(state.fetched_at, ON_DEMAND_TTL_MS),
                // One that ended while this waited is as good.
                Refresh::Now => state.ended != asked,
            };
            if fresh || how != Refresh::Now && within(state.last_attempt, RETRY_MS) || !allowed() {
                return false;
            }
            state.last_attempt = Some(now);
            url
        };
        tracing::info!(%url, "fetching the model manifest");
        let cache = self.cache.clone();
        let fetched = tokio::task::spawn_blocking(move || fetch(&url))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        self.state().ended += 1;
        let (json, manifest) = match fetched {
            Ok(fetched) => fetched,
            Err(error) => {
                tracing::warn!(%error, "the model manifest could not be used");
                return false;
            }
        };
        let changed = {
            let mut state = self.state();
            if manifest.updated_at < state.manifest.updated_at {
                tracing::info!("the model manifest on the network is older than the one in use");
                return false;
            }
            state.fetched_at = Some(now);
            let changed = *state.manifest != manifest;
            if changed {
                state.manifest = Arc::new(manifest);
            }
            changed
        };
        let saved = tokio::task::spawn_blocking(move || save(&cache, now, json)).await;
        if let Ok(Err(error)) = saved {
            tracing::warn!(%error, "the model manifest could not be saved");
        }
        changed
    }
}

fn load(cache: &Path) -> Option<(i64, Manifest)> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Saved {
        fetched_at_ms: i64,
        manifest: Value,
    }
    let mut bytes = Vec::new();
    std::fs::File::open(cache)
        .ok()?
        // The file as fetched, wrapped.
        .take(MAX_BYTES + 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let saved: Saved = serde_json::from_slice(&bytes).ok()?;
    Some((saved.fetched_at_ms, decode(&saved.manifest).ok()?))
}

fn save(cache: &Path, now: i64, manifest: Value) -> std::io::Result<()> {
    let file = serde_json::json!({ "fetchedAtMs": now, "manifest": manifest });
    let part = cache.with_extension("json.tmp");
    std::fs::write(&part, serde_json::to_vec(&file)?)?;
    std::fs::rename(&part, cache)
}

/// A plain GET that says nothing about this machine.
fn fetch(url: &str) -> Result<(Value, Manifest), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(FETCH_TIMEOUT))
        // No redirect leads from https to http.
        .https_only(url.starts_with("https://"))
        .user_agent("ochre")
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let manifest = decode(&json)?;
    Ok((json, manifest))
}

#[cfg(test)]
#[path = "model_manifest_tests.rs"]
mod tests;
