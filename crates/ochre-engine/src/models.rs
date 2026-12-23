//! Model catalogs for the picker, and turning a thread's model options into launch flags.
//! Claude's catalog is T3's model manifest ([`crate::model_manifest`]); other providers list their
//! own models.

use crate::model_manifest::{Catalog, Descriptor, Manifest};
pub use ochre_wire::models::{
    Choice, ModelInfo, ModelName, ModelOption, UpdateRequired, display_name, is_ultrathink_prompt,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

/// Options Ochre passes through faithfully. Prompt-injected efforts (Ultrathink) are not
/// offered as choices: they work when the prompt says so ([`ModelInfo::prompt_injected`]).
const SUPPORTED_OPTIONS: [&str; 4] = ["effort", "fastMode", "thinking", "contextWindow"];

/// Claude's models for the installed CLI `version` (T3's `resolveClaudeModelsForVersion`; an
/// unknown one hides nothing), current ones first.
pub fn claude_catalog(manifest: &Manifest, version: Option<&str>, now: i64) -> Vec<ModelInfo> {
    let claude = manifest.claude();
    let mut out: Vec<ModelInfo> = claude
        .models
        .iter()
        .filter(|m| m.runs_on(version))
        .map(|m| ModelInfo {
            slug: m.slug.clone(),
            name: m.name.clone(),
            current: !m.legacy,
            default: claude.default == m.slug,
            new: m.is_new(now),
            options: m
                .profile
                .options
                .iter()
                .filter(|d| SUPPORTED_OPTIONS.contains(&d.id.as_str()))
                .map(|d| ModelOption {
                    role: (d.id == "effort").then(|| "reasoning".into()),
                    id: d.id.clone(),
                    label: d.label.clone(),
                    kind: d.kind.to_owned(),
                    choices: d
                        .options
                        .iter()
                        .filter(|c| !m.profile.prompt_injected.contains(&c.id))
                        .cloned()
                        .collect(),
                })
                .collect(),
            prompt_injected: m.profile.prompt_injected.clone(),
        })
        .collect();
    out.sort_by_key(|x| !x.current);
    // The CLI is too old for the default: the first model it has (T3's `getDefaultServerModel`).
    if !out.iter().any(|m| m.default)
        && let Some(first) = out.first_mut()
    {
        first.default = true;
    }
    out
}

/// What the manifest adds to the models a provider lists itself (T3's `applyModelCatalog`): the
/// ones it calls legacy, and the "New" mark. Its default is not taken over: a thread without a
/// model runs the provider's own, which is what the picker must show.
pub fn classify(catalog: &Catalog, models: &mut [ModelInfo], now: i64) {
    for model in models {
        if let Some(entry) = catalog.find(model_family(&model.slug)) {
            model.current = !entry.legacy;
            model.new = entry.is_new(now);
        }
    }
}

/// T3's `codexModelFamily`: Bedrock's `openai.gpt-*` is `gpt-*`.
fn model_family(slug: &str) -> &str {
    slug.strip_prefix("openai.")
        .filter(|rest| rest.starts_with("gpt-"))
        .unwrap_or(slug)
}

/// The current models the installed CLI is too old for, less those it lists anyway.
pub fn update_required(
    catalog: &Catalog,
    version: Option<&str>,
    listed: &[ModelInfo],
) -> Vec<UpdateRequired> {
    catalog
        .models
        .iter()
        .filter(|m| !listed.iter().any(|l| model_family(&l.slug) == m.slug))
        .filter_map(|m| {
            Some(UpdateRequired {
                slug: m.slug.clone(),
                name: m.name.clone(),
                min_version: m.update_needed(version)?.to_owned(),
            })
        })
        .collect()
}

/// The effort levels a Claude model takes from its prompt rather than a flag.
fn prompt_injected<'a>(manifest: &'a Manifest, model: Option<&str>) -> &'a [String] {
    let claude = manifest.claude();
    claude
        .find(model.unwrap_or(&claude.default))
        .map_or(&[], |m| m.profile.prompt_injected.as_slice())
}

/// T3's `applyClaudePromptEffortPrefix`: a thread whose effort is the prompt-injected
/// Ultrathink sends `Ultrathink:\n<prompt>`, except for a slash command or a prompt that
/// already starts so.
pub fn apply_prompt_effort_prefix(
    manifest: &Manifest,
    text: &str,
    model: Option<&str>,
    options: &BTreeMap<String, String>,
) -> String {
    let trimmed = text.trim();
    let injected = options
        .get("effort")
        .is_some_and(|effort| prompt_injected(manifest, model).contains(effort));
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

/// The catalog's id of a Claude model as Claude Code names it, which can be an alias, carry a
/// date or the 1M window's suffix (T3's `resolveClaudeReportedModelSlug`). `None` is the default.
pub fn claude_slug(manifest: &Manifest, reported: Option<&str>) -> String {
    let claude = manifest.claude();
    let id = reported.unwrap_or(&claude.default).trim();
    let id = id.strip_suffix("[1m]").unwrap_or(id);
    let undated = id
        .rsplit_once('-')
        .filter(|(_, date)| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
        .map(|(id, _)| id);
    claude
        .find(id)
        .or_else(|| claude.find(undated?))
        .map_or_else(|| id.to_owned(), |x| x.slug.clone())
}

/// The variable that names the model Claude Code runs when it is told none.
pub const ANTHROPIC_MODEL: &str = "ANTHROPIC_MODEL";

/// The default model Claude Code's environment names: `env` is what a provider's settings add to
/// this process's own.
pub fn env_model<'a>(mut env: impl Iterator<Item = (&'a str, &'a str)>) -> Option<String> {
    env.find(|(name, _)| *name == ANTHROPIC_MODEL)
        .map(|(_, value)| value.to_owned())
        .or_else(|| std::env::var(ANTHROPIC_MODEL).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Marks the model the environment names as the default, and lists one the catalog lacks.
pub fn set_claude_default(manifest: &Manifest, models: &mut Vec<ModelInfo>, model: &str) {
    let slug = claude_slug(manifest, Some(model));
    let listed = models.iter().any(|m| m.slug == slug);
    for m in models.iter_mut() {
        m.default = m.slug == slug;
    }
    if !listed {
        let default = ModelInfo {
            slug: model.to_owned(),
            name: if model.is_empty() { "Default" } else { model }.to_owned(),
            current: true,
            default: true,
            ..Default::default()
        };
        models.insert(0, default);
    }
}

/// The model id Claude Code is started with: the model plus the suffix its chosen options add
/// (T3's `resolveClaudeCatalogApiModelId`: Opus 4.6's 1M context window is `[1m]`).
pub fn claude_model_arg(
    manifest: &Manifest,
    model: &str,
    options: &BTreeMap<String, String>,
) -> String {
    let Some(profile) = manifest.claude().find(model).map(|m| &m.profile) else {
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

/// The context window the catalog gives a model, which wins over the one Claude Code reports: a
/// Claude Code older than the model guesses (T3's `resolveClaudeCatalogContextWindowTokens`).
pub fn claude_context_window(
    manifest: &Manifest,
    model: Option<&str>,
    options: &BTreeMap<String, String>,
) -> Option<u64> {
    let profile = &manifest.claude().find(model?)?.profile;
    if profile.fixed_context_window_tokens.is_some() {
        return profile.fixed_context_window_tokens;
    }
    let choices = &profile
        .options
        .iter()
        .find(|d| d.id == "contextWindow")?
        .options;
    let chosen = options
        .get("contextWindow")
        .filter(|v| choices.iter().any(|c| &c.id == *v))
        .or_else(|| choices.iter().find(|c| c.is_default).map(|c| &c.id))?;
    profile.context_window_tokens.get(chosen).copied()
}

/// What a thread's model and options mean to Claude Code (T3's `compileClaudeModelSelection`).
/// `effort` and `fast_mode` are what the picker shows, chosen or not, so neither Claude Code's
/// own default nor the user's `effortLevel` runs behind it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeSelection {
    /// The model id with its suffix; `None` leaves the model to Claude Code.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast_mode: Option<bool>,
    pub thinking: Option<bool>,
    pub ultracode: bool,
}

impl ClaudeSelection {
    /// What it adds to `--settings`.
    pub fn settings(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut settings = serde_json::Map::new();
        if let Some(thinking) = self.thinking {
            settings.insert("alwaysThinkingEnabled".into(), thinking.into());
        }
        if let Some(fast) = self.fast_mode {
            settings.insert("fastMode".into(), fast.into());
        }
        if self.ultracode {
            settings.insert("ultracode".into(), true.into());
        }
        settings
    }

    pub fn effort_args(&self) -> Vec<String> {
        self.effort
            .iter()
            .flat_map(|level| ["--effort".to_owned(), level.clone()])
            .collect()
    }
}

/// `model` is the thread's; `running` the one that runs, which without a thread model is what
/// `ANTHROPIC_MODEL` names, or `None` when only Claude Code knows. Unknown options and values
/// the model does not offer count as not chosen. With no known model the picker shows no effort,
/// so only a chosen one is passed.
pub fn claude_selection(
    manifest: &Manifest,
    model: Option<&str>,
    running: Option<&str>,
    options: &BTreeMap<String, String>,
) -> ClaudeSelection {
    let claude = manifest.claude();
    let profile = claude
        .find(running.unwrap_or(&claude.default))
        .map(|m| &m.profile);
    let offered = |id: &str| -> Option<&Descriptor> {
        profile?
            .options
            .iter()
            .find(|d| d.id == id && SUPPORTED_OPTIONS.contains(&d.id.as_str()))
    };
    let mut selection = ClaudeSelection {
        model: model.map(|m| claude_model_arg(manifest, m, options)),
        ..Default::default()
    };
    let chosen = options.get("effort");
    match profile {
        // The user's own model, or one a newer manifest dropped: Claude's own levels still apply
        // (T3's `resolveClaudeCatalogEffort`).
        None => {
            selection.effort = chosen
                .filter(|e| ["low", "medium", "high", "xhigh", "max"].contains(&e.as_str()))
                .cloned();
        }
        Some(p) => {
            let choices = offered("effort").map_or(&[][..], |d| d.options.as_slice());
            let default = || choices.iter().find(|c| c.is_default).map(|c| &c.id);
            let level = chosen
                .filter(|e| choices.iter().any(|c| &c.id == *e) && !p.prompt_injected.contains(e))
                .or_else(|| running.and_then(|_| default()));
            selection.effort = level.and_then(|level| match p.effort_map.get(level) {
                Some(mapped) => mapped.clone(),
                None => Some(level.clone()),
            });
            selection.ultracode = level.is_some_and(|l| l == "ultracode");
        }
    }
    let toggle = |id: &str| {
        offered(id)
            .and(options.get(id))
            .map(|value| value == "true")
    };
    selection.thinking = toggle("thinking");
    selection.fast_mode = toggle("fastMode")
        .or_else(|| (running.is_some() && offered("fastMode").is_some()).then_some(false));
    selection
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use crate::model_manifest::bundled;

    fn claude_option_args(
        manifest: &Manifest,
        model: Option<&str>,
        options: &BTreeMap<String, String>,
    ) -> Vec<String> {
        let selection = claude_selection(manifest, model, model, options);
        let mut args = selection.effort_args();
        let settings = selection.settings();
        if !settings.is_empty() {
            args.push(serde_json::Value::Object(settings).to_string());
        }
        args
    }

    fn catalog() -> Vec<ModelInfo> {
        claude_catalog(&bundled(), None, 0)
    }

    #[test]
    fn catalog_loads_with_current_models_first() {
        let c = catalog();
        assert!(c.len() > 5);
        assert!(c[0].current);
        assert!(c.iter().any(|m| m.default));
        let opus = c
            .iter()
            .find(|m| m.slug == "claude-opus-5-5")
            .expect("opus in catalog");
        assert!(opus.options.iter().any(|o| o.id == "effort"));
        let current: Vec<&str> = c
            .iter()
            .filter(|m| m.current)
            .map(|m| m.slug.as_str())
            .collect();
        assert_eq!(
            current,
            [
                "claude-opus-5-6",
                "claude-sonnet-5-6",
                "claude-opus-5-5",
                "claude-sonnet-5-5",
                "claude-fable-5-2",
                "claude-haiku-5-5"
            ]
        );
    }

    /// T3 4c102a8ba20.
    #[test]
    fn opus_and_sonnet_mean_version_5_6() {
        assert_eq!(bundled().claude().default, "claude-opus-5-6");
        let none = BTreeMap::new();
        for (alias, slug, name) in [
            ("opus", "claude-opus-5-6", "Claude Opus 5.6"),
            ("sonnet", "claude-sonnet-5-6", "Claude Sonnet 5.6"),
        ] {
            assert_eq!(claude_slug(&bundled(), Some(alias)), slug);
            let info = catalog().into_iter().find(|x| x.slug == slug).unwrap();
            assert_eq!(info.name, name);
            assert_eq!(info.default, alias == "opus");
            // No fast mode, unlike Opus 5.5.
            assert_eq!(info.options.len(), 1);
            let effort: Vec<_> = info.options[0]
                .choices
                .iter()
                .map(|c| (c.id.as_str(), c.is_default))
                .collect();
            assert_eq!(
                effort,
                [
                    ("low", false),
                    ("medium", true),
                    ("high", false),
                    ("xhigh", false),
                    ("max", false),
                    ("ultracode", false)
                ]
            );
            assert_eq!(
                claude_context_window(&bundled(), Some(slug), &none),
                Some(1_000_000)
            );
            assert_eq!(
                claude_option_args(
                    &bundled(),
                    Some(slug),
                    &[("effort".to_owned(), "ultracode".to_owned())].into()
                ),
                ["--effort", "xhigh", r#"{"ultracode":true}"#]
            );
        }
        // The earlier names keep their models.
        assert_eq!(claude_slug(&bundled(), Some("opus-5.5")), "claude-opus-5-5");
        assert_eq!(
            claude_slug(&bundled(), Some("sonnet-5.5")),
            "claude-sonnet-5-5"
        );
    }

    #[test]
    fn the_context_window_follows_the_chosen_option() {
        let window = |model, choice: Option<&str>| {
            let options = choice
                .map(|c| ("contextWindow".to_owned(), c.to_owned()))
                .into_iter()
                .collect();
            claude_context_window(&bundled(), Some(model), &options)
        };
        assert_eq!(window("claude-opus-4-6", None), Some(1_000_000));
        assert_eq!(window("claude-opus-4-6", Some("200k")), Some(200_000));
        assert_eq!(window("claude-sonnet-4-6", None), Some(200_000));
        assert_eq!(window("claude-haiku-4-5", None), Some(200_000));
        assert_eq!(window("my-custom-model", None), None);
        assert_eq!(
            claude_context_window(&bundled(), None, &BTreeMap::new()),
            None
        );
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
            claude_option_args(&bundled(), Some("opus"), &opts(&[("effort", "high")])),
            ["--effort", "high"]
        );
        for chosen in [opts(&[]), opts(&[("effort", "nonsense")])] {
            assert_eq!(
                claude_option_args(&bundled(), Some("opus"), &chosen),
                ["--effort", "medium"],
                "what the picker shows"
            );
        }
        assert!(
            claude_option_args(&bundled(), None, &opts(&[])).is_empty(),
            "nobody knows the model, so the picker shows no effort"
        );
        assert!(claude_option_args(&bundled(), Some("my-custom-model"), &opts(&[])).is_empty());
        assert_eq!(
            claude_option_args(&bundled(), None, &opts(&[("effort", "low")])),
            ["--effort", "low"],
            "default model"
        );
        assert_eq!(
            claude_option_args(
                &bundled(),
                Some("my-custom-model"),
                &opts(&[("effort", "high")])
            ),
            ["--effort", "high"],
            "unknown model: Claude's own levels"
        );
        assert!(
            claude_option_args(
                &bundled(),
                Some("my-custom-model"),
                &opts(&[("effort", "ultracode"), ("fastMode", "true")])
            )
            .is_empty(),
            "unknown model: nothing else"
        );
        let fast = claude_option_args(
            &bundled(),
            Some("claude-opus-5-5"),
            &opts(&[("fastMode", "true")]),
        );
        assert_eq!(fast, ["--effort", "medium", r#"{"fastMode":true}"#]);
        assert_eq!(
            claude_option_args(&bundled(), Some("claude-opus-5-5"), &opts(&[])),
            ["--effort", "medium", r#"{"fastMode":false}"#],
            "off, whatever the user's own settings say"
        );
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
            claude_model_arg(&bundled(), "claude-opus-4-6", &BTreeMap::new()),
            "claude-opus-4-6[1m]"
        );
        assert_eq!(
            claude_model_arg(
                &bundled(),
                "claude-opus-4-6",
                &opts(&[("contextWindow", "200k")])
            ),
            "claude-opus-4-6"
        );
        assert_eq!(
            claude_model_arg(
                &bundled(),
                "claude-sonnet-4-6",
                &opts(&[("contextWindow", "1m")])
            ),
            "claude-sonnet-4-6[1m]"
        );
        assert_eq!(
            claude_model_arg(&bundled(), "claude-opus-5-5", &BTreeMap::new()),
            "claude-opus-5-5"
        );
        assert_eq!(
            claude_model_arg(&bundled(), "custom", &BTreeMap::new()),
            "custom"
        );
        let has_window = catalog()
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
            prompt_injected(&bundled(), Some("claude-opus-5-5")),
            ["ultrathink"]
        );
        assert!(prompt_injected(&bundled(), Some("claude-opus-4-5")).is_empty());
        let ultra: BTreeMap<String, String> =
            [("effort".to_owned(), "ultrathink".to_owned())].into();
        let model = Some("claude-opus-5-5");
        assert_eq!(
            apply_prompt_effort_prefix(&bundled(), "fix it", model, &ultra),
            "Ultrathink:\nfix it"
        );
        // Not twice, not before a slash command, not for another effort.
        assert_eq!(
            apply_prompt_effort_prefix(&bundled(), "Ultrathink:\nfix it", model, &ultra),
            "Ultrathink:\nfix it"
        );
        assert_eq!(
            apply_prompt_effort_prefix(&bundled(), "/compact", model, &ultra),
            "/compact"
        );
        let high: BTreeMap<String, String> = [("effort".to_owned(), "high".to_owned())].into();
        assert_eq!(
            apply_prompt_effort_prefix(&bundled(), "fix it", model, &high),
            "fix it"
        );
        // The flag stays at the default; the prompt carries the rest.
        assert_eq!(
            claude_option_args(&bundled(), model, &ultra)[..2],
            ["--effort", "medium"]
        );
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
