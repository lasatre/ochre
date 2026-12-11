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
    /// Option id -> choice id -> text appended to the model id (`contextWindow` `1m` -> `[1m]`).
    #[serde(default, rename = "modelSuffixes")]
    model_suffixes: BTreeMap<String, BTreeMap<String, String>>,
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

/// An ACP agent's session choice (`_t3/session-mode`), set with `session/set_mode` when the agent
/// has no mode config option (T3's `ACP_SESSION_MODE_OPTION_ID`).
pub const ACP_SESSION_MODE_OPTION_ID: &str = "_t3/session-mode";
/// An empty ACP choice, as a non-empty id (T3's `ACP_EMPTY_OPTION_VALUE`).
pub const ACP_EMPTY_OPTION_VALUE: &str = "_t3/empty";
const MAX_OPTION_DESCRIPTORS: usize = 16;
const MAX_OPTION_CHOICES: usize = 64;

/// What an ACP agent's `session/new` answer offers: its models, the current one, and its other
/// session options as picker descriptors (T3's `acpProviderOptionDescriptors`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AcpCatalog {
    /// (id, name), in the agent's order.
    pub models: Vec<(String, String)>,
    pub current_model: Option<String>,
    pub options: Vec<ModelOption>,
    /// A model's own options where they differ by model (Antigravity's thinking levels).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub per_model: std::collections::BTreeMap<String, Vec<ModelOption>>,
}

impl AcpCatalog {
    pub fn options_for(&self, model: &str) -> Vec<ModelOption> {
        self.per_model
            .get(model)
            .cloned()
            .unwrap_or_else(|| self.options.clone())
    }
}

/// A select option's choices, groups flattened: (value, name).
pub fn acp_choices(option: &serde_json::Value) -> Vec<(String, String)> {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| match c["options"].as_array() {
            Some(group) => group.clone(),
            None => vec![c.clone()],
        })
        .filter_map(|c| {
            let value = c["value"].as_str()?.to_owned();
            let name = c["name"].as_str().unwrap_or(&value).trim().to_owned();
            Some((value, name))
        })
        .collect()
}

fn acp_choice_id(value: &str) -> Option<String> {
    if value.is_empty() {
        Some(ACP_EMPTY_OPTION_VALUE.to_owned())
    } else {
        (value == value.trim() && value.len() <= 256).then(|| value.to_owned())
    }
}

/// The agent's model select: the first `category: "model"` select (ACP resolves a category by
/// array order).
pub fn acp_model_option(config_options: &serde_json::Value) -> Option<&serde_json::Value> {
    config_options.as_array()?.iter().find(|o| {
        o["category"] == "model"
            && o["type"] == "select"
            && o["id"].as_str().is_some_and(|id| !id.trim().is_empty())
    })
}

fn is_thought_level(o: &serde_json::Value) -> bool {
    o["category"] == "thought_level" || (o["category"] == "thinking" && o["type"] == "select")
}

/// Reads a `session/new` (or `session/load`) result.
pub fn acp_catalog(result: &serde_json::Value) -> AcpCatalog {
    let config = &result["configOptions"];
    let mut catalog = AcpCatalog::default();
    if let Some(model) = acp_model_option(config) {
        catalog.models = acp_choices(model);
        catalog.current_model = model["currentValue"].as_str().map(str::to_owned);
    } else if let Some(models) = result["models"]["availableModels"].as_array() {
        catalog.models = models
            .iter()
            .filter_map(|m| {
                let id = m["modelId"].as_str()?.to_owned();
                let name = m["name"].as_str().unwrap_or(&id).trim().to_owned();
                Some((id, name))
            })
            .collect();
        catalog.current_model = result["models"]["currentModelId"]
            .as_str()
            .map(str::to_owned);
    }
    let mut seen = std::collections::HashSet::new();
    let mut thought_sets: Vec<Vec<String>> = vec![];
    let mut has_mode = false;
    for o in config.as_array().into_iter().flatten() {
        // The model and collaboration mode go through the model and interaction controls.
        if o["category"] == "model" || o["category"] == "collaboration_mode" {
            continue;
        }
        let Some(id) = o["id"].as_str().and_then(acp_choice_id) else {
            continue;
        };
        if id == ACP_EMPTY_OPTION_VALUE || !seen.insert(id.clone()) {
            continue;
        }
        let label = o["name"]
            .as_str()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or(&id)
            .to_owned();
        if o["type"] == "boolean" {
            if o["category"] == "mode" {
                has_mode = true;
            }
            catalog.options.push(ModelOption {
                id,
                label,
                kind: "boolean".into(),
                choices: vec![],
                role: (o["category"] == "mode").then(|| "mode".into()),
            });
        } else {
            let current = o["currentValue"].as_str().and_then(acp_choice_id);
            let mut ids = std::collections::HashSet::new();
            let choices: Vec<Choice> = acp_choices(o)
                .into_iter()
                .filter_map(|(value, name)| {
                    let cid = acp_choice_id(&value)?;
                    ids.insert(cid.clone()).then(|| Choice {
                        is_default: current.as_deref() == Some(cid.as_str()),
                        label: if name.is_empty() { cid.clone() } else { name },
                        id: cid,
                    })
                })
                .take(MAX_OPTION_CHOICES)
                .collect();
            if choices.is_empty() {
                seen.remove(&id);
                continue;
            }
            if o["category"] == "mode" {
                has_mode = true;
            }
            let thought = is_thought_level(o);
            if thought {
                thought_sets.push(choices.iter().map(|c| c.id.clone()).collect());
            }
            catalog.options.push(ModelOption {
                id,
                label,
                kind: "select".into(),
                choices,
                role: if thought {
                    Some("reasoning".into())
                } else if o["category"] == "mode" {
                    Some("mode".into())
                } else {
                    None
                },
            });
        }
        if catalog.options.len() == MAX_OPTION_DESCRIPTORS {
            return catalog;
        }
    }
    // Agents with only `modes` (ACP v1) get a Mode select, unless a config option mirrors it.
    if !has_mode && let Some(modes) = result["modes"]["availableModes"].as_array() {
        let current = result["modes"]["currentModeId"]
            .as_str()
            .unwrap_or_default();
        let choices: Vec<Choice> = modes
            .iter()
            .filter_map(|m| {
                let id = acp_choice_id(m["id"].as_str()?.trim())?;
                let name = m["name"].as_str()?.trim();
                (!name.is_empty()).then(|| Choice {
                    is_default: id == current,
                    label: name.to_owned(),
                    id,
                })
            })
            .take(MAX_OPTION_CHOICES)
            .collect();
        let mirrored = thought_sets
            .iter()
            .any(|set| set.len() == choices.len() && choices.iter().all(|c| set.contains(&c.id)));
        if choices.len() > 1 && !mirrored {
            catalog.options.push(ModelOption {
                id: ACP_SESSION_MODE_OPTION_ID.into(),
                label: "Mode".into(),
                kind: "select".into(),
                choices,
                role: Some("mode".into()),
            });
        }
    }
    catalog.options.truncate(MAX_OPTION_DESCRIPTORS);
    catalog
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    #[serde(default, rename = "isDefault")]
    pub is_default: bool,
}

/// Options Ochre passes through faithfully. Prompt-injected efforts (Ultrathink) are not
/// offered as choices: they work when the prompt says so (see [`prompt_injected_efforts`]).
const SUPPORTED_OPTIONS: [&str; 4] = ["effort", "fastMode", "thinking", "contextWindow"];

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
                            role: (d.id == "effort").then(|| "reasoning".into()),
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

/// T3's `applyClaudePromptEffortPrefix`: a thread whose effort is the prompt-injected
/// Ultrathink sends `Ultrathink:\n<prompt>`, except for a slash command or a prompt that
/// already starts so.
pub fn apply_prompt_effort_prefix(
    text: &str,
    model: Option<&str>,
    options: &BTreeMap<String, String>,
) -> String {
    let trimmed = text.trim();
    let injected = options
        .get("effort")
        .is_some_and(|effort| prompt_injected_efforts(model).contains(effort));
    if trimmed.is_empty()
        || !injected
        || options.get("effort").map(String::as_str) != Some("ultrathink")
    {
        return text.to_owned();
    }
    let slash = trimmed.starts_with('/')
        && trimmed[1..]
            .split(char::is_whitespace)
            .next()
            .is_some_and(|name| !name.is_empty() && !name.contains('/'));
    if slash || trimmed.starts_with("Ultrathink:") {
        return trimmed.to_owned();
    }
    format!("Ultrathink:\n{trimmed}")
}

/// The model id Claude Code is started with: the model plus the suffix its chosen options add
/// (T3's `resolveClaudeCatalogApiModelId`: Opus 4.6's 1M context window is `[1m]`).
pub fn claude_model_arg(model: &str, options: &BTreeMap<String, String>) -> String {
    let m = claude();
    let Some(profile) = find(m, model).and_then(|x| m.profiles.get(&x.profile)) else {
        return model.to_owned();
    };
    for (option, suffixes) in &profile.model_suffixes {
        let chosen = options.get(option).cloned().or_else(|| {
            profile
                .options
                .iter()
                .find(|d| &d.id == option)?
                .options
                .iter()
                .find(|c| c.is_default)
                .map(|c| c.id.clone())
        });
        if let Some(suffix) = chosen.and_then(|c| suffixes.get(&c)) {
            return format!("{model}{suffix}");
        }
    }
    model.to_owned()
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

    #[test]
    fn the_context_window_picks_the_one_million_suffix() {
        let opts = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        // 1M is Opus 4.6's default; 200k adds nothing; other models have no such option.
        assert_eq!(
            claude_model_arg("claude-opus-4-6", &BTreeMap::new()),
            "claude-opus-4-6[1m]"
        );
        assert_eq!(
            claude_model_arg("claude-opus-4-6", &opts(&[("contextWindow", "200k")])),
            "claude-opus-4-6"
        );
        assert_eq!(
            claude_model_arg("claude-sonnet-4-6", &opts(&[("contextWindow", "1m")])),
            "claude-sonnet-4-6[1m]"
        );
        assert_eq!(
            claude_model_arg("claude-opus-5-5", &BTreeMap::new()),
            "claude-opus-5-5"
        );
        assert_eq!(claude_model_arg("custom", &BTreeMap::new()), "custom");
        let has_window = catalog(ProviderKind::ClaudeCode)
            .iter()
            .find(|m| m.slug == "claude-opus-4-6")
            .is_some_and(|m| m.options.iter().any(|o| o.id == "contextWindow"));
        assert!(has_window);
    }

    #[test]
    fn ultrathink_is_a_word_in_the_prompt_and_an_optional_prefix() {
        assert!(is_ultrathink_prompt("please ULTRATHINK about it"));
        assert!(is_ultrathink_prompt("Ultrathink:\nfix it"));
        assert!(!is_ultrathink_prompt("ultrathinking is not it"));
        assert!(!is_ultrathink_prompt("no such word"));
        assert_eq!(
            prompt_injected_efforts(Some("claude-opus-5-5")),
            ["ultrathink"]
        );
        assert!(prompt_injected_efforts(Some("claude-opus-4-5")).is_empty());
        let ultra: BTreeMap<String, String> =
            [("effort".to_owned(), "ultrathink".to_owned())].into();
        let model = Some("claude-opus-5-5");
        assert_eq!(
            apply_prompt_effort_prefix("fix it", model, &ultra),
            "Ultrathink:\nfix it"
        );
        // Not twice, not before a slash command, not for another effort.
        assert_eq!(
            apply_prompt_effort_prefix("Ultrathink:\nfix it", model, &ultra),
            "Ultrathink:\nfix it"
        );
        assert_eq!(
            apply_prompt_effort_prefix("/compact", model, &ultra),
            "/compact"
        );
        let high: BTreeMap<String, String> = [("effort".to_owned(), "high".to_owned())].into();
        assert_eq!(apply_prompt_effort_prefix("fix it", model, &high), "fix it");
        // The flag path still leaves the prompt-injected level out.
        assert!(claude_option_args(model, &ultra).is_empty());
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
