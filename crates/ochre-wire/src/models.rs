//! The models a provider offers, as a picker shows them.

use ochre_core::ProviderKind;
use serde::{Deserialize, Serialize};

/// One model the picker offers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ModelInfo {
    pub slug: String,
    pub name: String,
    /// In the provider's current lineup (older ones are still selectable).
    pub current: bool,
    pub default: bool,
    /// Released in the last week: T3's "New" mark.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
    pub options: Vec<ModelOption>,
    /// The effort levels the model takes from its prompt rather than a flag (T3's
    /// `promptInjectedValues`: Ultrathink). They are not among `options`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_injected: Vec<String>,
}

/// A model the installed CLI is too old to run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRequired {
    pub slug: String,
    pub name: String,
    pub min_version: String,
}

/// A per-model setting, e.g. Reasoning (select) or Fast Mode (boolean).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
    /// `select` or `boolean`.
    pub kind: String,
    pub choices: Vec<Choice>,
    /// T3's descriptor role: `reasoning` (the picker's Reasoning column) or `mode`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    #[serde(default, rename = "isDefault")]
    pub is_default: bool,
}

/// A model's display name as its provider reports it, as T3's picker labels it: OpenCode's
/// "opencode-go/GLM-5.3-Flash" is "GLM-5.3-Flash" from the "opencode-go" provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelName {
    pub slug: String,
    pub name: String,
    /// The upstream provider, unless it is the agent's own (T3's `subProviderLabelFor`).
    pub sub_provider: Option<String>,
}

/// An ACP model's display name: OpenCode's names carry their upstream provider, which T3 shows
/// apart (`subProviderLabelFor`); other agents' names are used as given.
pub fn display_name(kind: ProviderKind, slug: &str, reported: &str) -> ModelName {
    if kind == ProviderKind::OpenCode {
        return ModelName::opencode(slug, reported);
    }
    ModelName {
        slug: slug.to_owned(),
        name: if reported.trim().is_empty() {
            slug
        } else {
            reported.trim()
        }
        .to_owned(),
        // T3 shows a Pi model's own provider apart (`subProvider`).
        sub_provider: (kind == ProviderKind::Pi)
            .then(|| slug.split_once('/').map(|(p, _)| p.to_owned()))
            .flatten(),
    }
}

impl ModelName {
    /// From an OpenCode model id (`provider/model`) and the name its ACP server gives it.
    pub fn opencode(slug: &str, reported: &str) -> ModelName {
        let provider = slug.split_once('/').map(|(p, _)| p);
        let name = provider
            .and_then(|p| reported.strip_prefix(p)?.strip_prefix('/'))
            .unwrap_or(reported)
            .trim();
        ModelName {
            slug: slug.to_owned(),
            name: if name.is_empty() { slug } else { name }.to_owned(),
            sub_provider: provider
                .filter(|p| !p.eq_ignore_ascii_case("opencode"))
                .map(str::to_owned),
        }
    }
}

/// One provider's (or added ACP agent's) models: what a picker offers, what Settings lists with
/// the hidden ones, and the display names. `known` is false while the agent's catalog probe has
/// not answered. `default_from_env`: the default is what `ANTHROPIC_MODEL` names on the host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelList {
    pub kind: ProviderKind,
    pub instance: Option<String>,
    pub models: Vec<ModelInfo>,
    pub unfiltered: Vec<ModelInfo>,
    pub names: Vec<ModelName>,
    pub known: bool,
    #[serde(default)]
    pub default_from_env: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub update_required: Vec<UpdateRequired>,
}

/// `models_refresh`: look for a newer model manifest. `now` skips the wait between looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshModels {
    #[serde(default)]
    pub now: bool,
}

/// `models_load`: which list to start the probe of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadModels {
    pub kind: ProviderKind,
    pub instance: Option<String>,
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
