//! T3's bundled Claude model manifest and what the prompt can do with it.

use crate::models::Choice;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Deserialize)]
pub struct Manifest {
    pub current: Vec<String>,
    pub default: String,
    pub models: Vec<ManifestModel>,
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
pub struct ManifestModel {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub profile: String,
}

#[derive(Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub options: Vec<Descriptor>,
    #[serde(default, rename = "promptInjected")]
    pub prompt_injected: Vec<String>,
    #[serde(default, rename = "effortMap")]
    pub effort_map: BTreeMap<String, Option<String>>,
    /// Option id -> choice id -> text appended to the model id (`contextWindow` `1m` -> `[1m]`).
    #[serde(default, rename = "modelSuffixes")]
    pub model_suffixes: BTreeMap<String, BTreeMap<String, String>>,
    /// The context window of a `contextWindow` choice, in tokens.
    #[serde(default, rename = "contextWindowTokens")]
    pub context_window_tokens: BTreeMap<String, u64>,
    #[serde(default, rename = "fixedContextWindowTokens")]
    pub fixed_context_window_tokens: Option<u64>,
}

#[derive(Deserialize)]
pub struct Descriptor {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub options: Vec<Choice>,
}

pub fn claude() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        // INFALLIBLE: the file is bundled and checked by `catalog_loads` in ochre-engine.
        serde_json::from_str(include_str!("../resources/claude-models.json")).unwrap_or_else(|_| {
            Manifest {
                current: vec![],
                default: String::new(),
                models: vec![],
                profiles: BTreeMap::new(),
            }
        })
    })
}

pub fn find<'a>(m: &'a Manifest, model: &str) -> Option<&'a ManifestModel> {
    m.models
        .iter()
        .find(|x| x.slug == model || x.aliases.iter().any(|a| a == model))
}

/// The effort levels a Claude model takes from its prompt rather than a flag (T3's
/// `promptInjectedValues`: Ultrathink), empty for a model without them.
pub fn prompt_injected_efforts(model: Option<&str>) -> Vec<String> {
    let m = claude();
    let model = model.unwrap_or(m.default.as_str());
    find(m, model)
        .and_then(|x| m.profiles.get(&x.profile))
        .map(|p| p.prompt_injected.clone())
        .unwrap_or_default()
}

/// The word that makes Claude think harder when it is in the prompt (T3's
/// `isClaudeUltrathinkPrompt`).
pub fn is_ultrathink_prompt(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.match_indices("ultrathink").any(|(at, word)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + word.len()..].chars().next();
        let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        boundary(before) && boundary(after)
    })
}
