//! A settings row's model selection: the agent, its model and the reasoning effort, as T3's
//! settings picker (provider, model and traits) offers them. Used by the default model, the
//! fallback model and the text generation model.

use ochre_core::ProviderKind;
use ochre_wire::models::ModelInfo;
use rune::{El, row};
use rune_kit::Kit;

use crate::app::AppState;
use crate::settings_view::owned_select;
use ochre_i18n::t;

/// What a selection row shows and sets. An empty model is the agent's own default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) provider: ProviderKind,
    /// A text generator instead of an agent.
    pub(crate) generator: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
}

/// How a row's selection is read and written.
#[derive(Clone, Copy)]
pub(crate) struct Binding {
    /// Element keys of the agent, model and effort selects.
    pub(crate) keys: [&'static str; 3],
    /// The accessible name of the provider select.
    pub(crate) name: fn() -> String,
    /// Offers "Provider default" as a model and the next name as a provider (no selection).
    pub(crate) optional: bool,
    pub(crate) none: fn() -> String,
    /// Offers the text generators that are on beside the agents.
    pub(crate) generators: bool,
    pub(crate) set: fn(&mut AppState, Option<Selection>),
}

fn enabled_providers(state: &AppState) -> Vec<ProviderKind> {
    ProviderKind::SUPPORTED
        .into_iter()
        .filter(|kind| state.settings.provider(*kind).enabled)
        .collect()
}

fn model_of<'a>(models: &'a [ModelInfo], slug: Option<&str>) -> Option<&'a ModelInfo> {
    match slug {
        Some(slug) => models.iter().find(|m| m.slug == slug),
        None => models.iter().find(|m| m.default),
    }
}

/// The select, model select and effort select of one selection.
pub(crate) fn controls(
    state: &AppState,
    kit: &Kit,
    bind: Binding,
    current: Option<Selection>,
) -> El {
    let providers = enabled_providers(state);
    let mut items: Vec<(String, String)> = Vec::new();
    if bind.optional {
        items.push(("none".into(), (bind.none)()));
    }
    items.extend(
        providers
            .iter()
            .map(|kind| (kind.label().to_owned(), kind.label().to_owned())),
    );
    let [provider_key, model_key, effort_key] = bind.keys;
    let generators: Vec<(String, String)> = if bind.generators {
        state
            .settings
            .text_generators
            .iter()
            .filter(|g| g.enabled)
            .map(|g| (format!("generator:{}", g.id), generator_name(g)))
            .collect()
    } else {
        Vec::new()
    };
    items.extend(generators.iter().cloned());
    let provider_current = match &current {
        None => "none".to_owned(),
        Some(c) => match &c.generator {
            Some(id) => format!("generator:{id}"),
            None => c.provider.label().to_owned(),
        },
    };
    let chosen = current.clone();
    let mut controls = crate::layout::flow(row())
        .gap(6.0)
        .center_y()
        .wrap()
        .justify_end();
    if crate::layout::narrow() {
        controls = controls.justify_start();
    }
    controls = controls.child(owned_select(
        kit,
        provider_key,
        &(bind.name)(),
        items,
        provider_current,
        move |state, id| {
            if let Some(generator) = id.strip_prefix("generator:") {
                state.load_generator_models(generator);
                (bind.set)(
                    state,
                    Some(Selection {
                        provider: ProviderKind::ClaudeCode,
                        generator: Some(generator.to_owned()),
                        model: None,
                        effort: None,
                    }),
                );
                return;
            }
            let Some(kind) = ProviderKind::SUPPORTED
                .into_iter()
                .find(|kind| kind.label() == id)
            else {
                (bind.set)(state, None);
                return;
            };
            // A new agent starts at its own default model.
            let model = (!bind.optional)
                .then(|| {
                    let models = state.client.models_for(kind, None);
                    model_of(&models, None).map(|m| m.slug.clone())
                })
                .flatten();
            (bind.set)(
                state,
                Some(Selection {
                    provider: kind,
                    generator: None,
                    model,
                    effort: None,
                }),
            );
        },
    ));
    let Some(chosen) = chosen else {
        return controls;
    };
    if let Some(id) = &chosen.generator {
        // A generator's models come from its service, listed when it was picked.
        let mut names: Vec<String> = state
            .extra
            .generators
            .models(id)
            .map(<[String]>::to_vec)
            .unwrap_or_default();
        if let Some(model) = &chosen.model
            && !names.contains(model)
        {
            names.insert(0, model.clone());
        }
        let picked = chosen.clone();
        return controls.child(owned_select(
            kit,
            model_key,
            &t!("Model"),
            names.into_iter().map(|m| (m.clone(), m)).collect(),
            chosen.model.clone().unwrap_or_default(),
            move |state, id| {
                let mut next = picked.clone();
                next.model = Some(id.to_owned());
                (bind.set)(state, Some(next));
            },
        ));
    }
    let models = state.client.models_for(chosen.provider, None);
    let mut model_items: Vec<(String, String)> = Vec::new();
    if bind.optional || chosen.model.is_none() {
        model_items.push((String::new(), t!("Provider default")));
    }
    model_items.extend(
        models
            .iter()
            .filter(|m| !m.slug.is_empty())
            .map(|m| (m.slug.clone(), m.name.clone())),
    );
    let picked = chosen.clone();
    controls = controls.child(owned_select(
        kit,
        model_key,
        &t!("Model"),
        model_items,
        chosen.model.clone().unwrap_or_default(),
        move |state, id| {
            let mut next = picked.clone();
            next.model = (!id.is_empty()).then(|| id.to_owned());
            next.effort = None;
            (bind.set)(state, Some(next));
        },
    ));
    if let Some(option) = model_of(&models, chosen.model.as_deref())
        .and_then(|m| crate::model_picker::reasoning(&Some(m.clone())).cloned())
    {
        let default = option
            .choices
            .iter()
            .find(|c| c.is_default)
            .map(|c| c.id.clone());
        let shown = chosen
            .effort
            .clone()
            .or(default.clone())
            .unwrap_or_default();
        let picked = chosen.clone();
        controls = controls.child(owned_select(
            kit,
            effort_key,
            &option.label,
            option
                .choices
                .iter()
                .map(|c| (c.id.clone(), c.label.clone()))
                .collect(),
            shown,
            move |state, id| {
                let mut next = picked.clone();
                next.effort = (Some(id) != default.as_deref()).then(|| id.to_owned());
                (bind.set)(state, Some(next));
            },
        ));
    }
    controls
}

fn generator_name(g: &ochre_wire::text_generators::TextGenerator) -> String {
    if g.name.trim().is_empty() {
        g.base_url.clone()
    } else {
        g.name.clone()
    }
}
