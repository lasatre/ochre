//!! Usage data the settings and the Usage page share (T3's provider list, model filter and prices).

use serde::{Deserialize, Serialize};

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
