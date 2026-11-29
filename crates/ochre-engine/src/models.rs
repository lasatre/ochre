//! Model catalogs for the picker, and turning a thread's model options into launch flags.
//! Claude's catalog is T3's bundled manifest (`resources/claude-models.json`); other providers
//! have none yet and take a free-text model.

use ochre_core::ProviderKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Manifest {
    current: Vec<String>,
    default: String,
    models: Vec<ManifestModel>,
    profiles: BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
struct ManifestModel {
    slug: String,
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    profile: String,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(default)]
    options: Vec<Descriptor>,
    #[serde(default, rename = "promptInjected")]
    prompt_injected: Vec<String>,
    #[serde(default, rename = "effortMap")]
    effort_map: BTreeMap<String, Option<String>>,
}

#[derive(Deserialize)]
struct Descriptor {
    id: String,
    label: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    options: Vec<Choice>,
}

/// One model the picker offers.
#[derive(Clone, Debug, Serialize)]
pub struct ModelInfo {
    pub slug: String,
    pub name: String,
    /// In the provider's current lineup (older ones are still selectable).
    pub current: bool,
    pub default: bool,
    pub options: Vec<ModelOption>,
}

/// A per-model setting, e.g. Reasoning (select) or Fast Mode (boolean).
#[derive(Clone, Debug, Serialize)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
    /// `select` or `boolean`.
    pub kind: String,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    #[serde(default, rename = "isDefault")]
    pub is_default: bool,
}

/// Options Ochre passes through faithfully. Context-window variants and prompt-injected
/// efforts (Ultrathink) are not offered until they are implemented.
const SUPPORTED_OPTIONS: [&str; 3] = ["effort", "fastMode", "thinking"];

fn claude() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        // INFALLIBLE: the file is bundled and checked by `catalog_loads` below.
        serde_json::from_str(include_str!("../resources/claude-models.json")).unwrap_or_else(|e| {
            tracing::error!(error = %e, "bundled Claude model manifest does not parse");
            Manifest {
                current: vec![],
                default: String::new(),
                models: vec![],
                profiles: BTreeMap::new(),
            }
        })
    })
}

fn find<'a>(m: &'a Manifest, model: &str) -> Option<&'a ManifestModel> {
    m.models
        .iter()
        .find(|x| x.slug == model || x.aliases.iter().any(|a| a == model))
}

/// The models a provider offers, current ones first.
pub fn catalog(kind: ProviderKind) -> Vec<ModelInfo> {
    if kind != ProviderKind::ClaudeCode {
        return vec![];
    }
    let m = claude();
    let mut out: Vec<ModelInfo> = m
        .models
        .iter()
        .map(|x| {
            let profile = m.profiles.get(&x.profile);
            let options = profile
                .map(|p| {
                    p.options
                        .iter()
                        .filter(|d| SUPPORTED_OPTIONS.contains(&d.id.as_str()))
                        .map(|d| ModelOption {
                            id: d.id.clone(),
                            label: d.label.clone(),
                            kind: d.kind.clone(),
                            choices: d
                                .options
                                .iter()
                                .filter(|c| !p.prompt_injected.contains(&c.id))
                                .cloned()
                                .collect(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            ModelInfo {
                slug: x.slug.clone(),
                name: x.name.clone(),
                current: m.current.contains(&x.slug),
                default: m.default == x.slug,
                options,
            }
        })
        .collect();
    out.sort_by_key(|x| !x.current);
    out
}

/// Claude Code flags for a model's options: `--effort` (through the profile's effort map) and
/// `--settings` for boolean toggles, as T3's `claudeModelOptions.ts` does. Unknown options and
/// values the model does not offer are dropped.
pub fn claude_option_args(model: Option<&str>, options: &BTreeMap<String, String>) -> Vec<String> {
    let m = claude();
    // No model means the provider default, which is the manifest's default chat model.
    let model = model.unwrap_or(m.default.as_str());
    let profile = find(m, model).and_then(|x| m.profiles.get(&x.profile));
    let offered = |id: &str| -> Option<&Descriptor> {
        profile?
            .options
            .iter()
            .find(|d| d.id == id && SUPPORTED_OPTIONS.contains(&d.id.as_str()))
    };
    let mut args = vec![];
    let mut settings = serde_json::Map::new();
    if let Some(effort) = options.get("effort")
        && let Some(d) = offered("effort")
        && d.options.iter().any(|c| &c.id == effort)
        && !profile.is_some_and(|p| p.prompt_injected.contains(effort))
    {
        let mapped = match profile.and_then(|p| p.effort_map.get(effort)) {
            Some(Some(m)) => Some(m.clone()),
            Some(None) => None,
            None => Some(effort.clone()),
        };
        if let Some(level) = mapped {
            args.extend(["--effort".to_owned(), level]);
        }
        if effort == "ultracode" {
            settings.insert("ultracode".into(), true.into());
        }
    }
    for (id, key) in [
        ("fastMode", "fastMode"),
        ("thinking", "alwaysThinkingEnabled"),
    ] {
        if offered(id).is_some()
            && let Some(v) = options.get(id)
        {
            settings.insert(key.into(), (v == "true").into());
        }
    }
    if !settings.is_empty() {
        args.extend([
            "--settings".to_owned(),
            serde_json::Value::Object(settings).to_string(),
        ]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_with_current_models_first() {
        let c = catalog(ProviderKind::ClaudeCode);
        assert!(c.len() > 5);
        assert!(c[0].current);
        assert!(c.iter().any(|m| m.default));
        let opus = c
            .iter()
            .find(|m| m.slug == "claude-opus-5-5")
            .expect("opus in catalog");
        assert!(opus.options.iter().any(|o| o.id == "effort"));
        assert!(catalog(ProviderKind::OpenCode).is_empty());
    }

    #[test]
    fn options_become_claude_flags_and_bad_values_are_dropped() {
        let opts = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        assert_eq!(
            claude_option_args(Some("opus"), &opts(&[("effort", "high")])),
            ["--effort", "high"]
        );
        assert!(claude_option_args(Some("opus"), &opts(&[("effort", "nonsense")])).is_empty());
        assert_eq!(
            claude_option_args(None, &opts(&[("effort", "low")])),
            ["--effort", "low"],
            "default model"
        );
        assert!(
            claude_option_args(Some("my-custom-model"), &opts(&[("effort", "high")])).is_empty(),
            "unknown model: no flags"
        );
        let fast = claude_option_args(Some("claude-opus-5-5"), &opts(&[("fastMode", "true")]));
        assert_eq!(fast, ["--settings", r#"{"fastMode":true}"#]);
    }
}

/// A model's display name as its provider reports it, as T3's picker labels it: OpenCode's
/// "opencode-go/GLM-5.3-Flash" is "GLM-5.3-Flash" from the "opencode-go" provider.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelName {
    pub slug: String,
    pub name: String,
    /// The upstream provider, unless it is the agent's own (T3's `subProviderLabelFor`).
    pub sub_provider: Option<String>,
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

#[cfg(test)]
mod name_tests {
    use super::ModelName;

    #[test]
    fn opencode_names_drop_the_provider_prefix_like_t3() {
        let go = ModelName::opencode("opencode-go/glm-5.3-flash", "opencode-go/GLM-5.3-Flash");
        assert_eq!(go.name, "GLM-5.3-Flash");
        assert_eq!(go.sub_provider.as_deref(), Some("opencode-go"));
        let zen = ModelName::opencode("opencode/kimi-k3", "opencode/Kimi K3");
        assert_eq!((zen.name.as_str(), zen.sub_provider), ("Kimi K3", None));
        assert_eq!(ModelName::opencode("x/y", "").name, "x/y");
    }
}
