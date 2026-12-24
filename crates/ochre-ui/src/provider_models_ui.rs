//! T3's Providers > Models (`ProviderModelsSection.tsx`): which models a provider's picker
//! shows. Star a model to list it first, hide one from the picker, or add a model id the
//! provider does not list.

use std::collections::BTreeMap;

use crate::broadcast::TextInput;
use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use ochre_wire::settings::{CustomModel, ModelPrefs};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;

/// T3's `MAX_CUSTOM_MODEL_LENGTH`.
const MAX_SLUG: usize = 256;

#[derive(Default)]
pub(crate) struct ModelsUi {
    filters: BTreeMap<ProviderKind, TextEdit>,
    adding: Option<ProviderKind>,
    slug: TextEdit,
    name: TextEdit,
    error: Option<String>,
}

impl AppState {
    fn model_prefs_mut(&mut self, kind: ProviderKind) -> &mut ModelPrefs {
        self.settings.model_prefs.entry(kind).or_default()
    }

    fn save_model_prefs(&mut self, kind: ProviderKind) {
        if self
            .settings
            .model_prefs
            .get(&kind)
            .is_some_and(ModelPrefs::is_empty)
        {
            self.settings.model_prefs.remove(&kind);
        }
        self.save_settings();
    }

    fn toggle_hidden(&mut self, kind: ProviderKind, slug: &str) {
        let prefs = self.model_prefs_mut(kind);
        match prefs.hidden.iter().position(|s| s == slug) {
            Some(at) => {
                prefs.hidden.remove(at);
            }
            None => prefs.hidden.push(slug.to_owned()),
        }
        self.save_model_prefs(kind);
    }

    fn add_custom_provider_model(&mut self, kind: ProviderKind) {
        let slug = self.extra.models.slug.text.trim().to_owned();
        let name = self.extra.models.name.text.trim().to_owned();
        let builtin = self.client.models_unfiltered(kind);
        let error = if slug.is_empty() {
            Some(t!("Enter a model slug."))
        } else if builtin.iter().any(|m| m.slug == slug) {
            Some(t!("That model is already built in."))
        } else if slug.chars().count() > MAX_SLUG {
            Some(t!(
                "Model slugs must be {max} characters or less.",
                max = MAX_SLUG
            ))
        } else if self
            .settings
            .model_prefs
            .get(&kind)
            .is_some_and(|p| p.custom.iter().any(|c| c.slug == slug))
        {
            Some(t!("That custom model is already saved."))
        } else {
            None
        };
        if error.is_some() {
            self.extra.models.error = error;
            return;
        }
        self.model_prefs_mut(kind).custom.push(CustomModel {
            name: if name.is_empty() { slug.clone() } else { name },
            slug,
        });
        self.extra.models.adding = None;
        self.extra.models.error = None;
        self.save_model_prefs(kind);
    }
}

/// One provider's "Models" section.
pub(crate) fn section(state: &AppState, kit: &Kit, kind: ProviderKind) -> El {
    let ui = &state.extra.models;
    let prefs = state
        .settings
        .model_prefs
        .get(&kind)
        .cloned()
        .unwrap_or_default();
    let favorite_prefix = ochre_wire::settings::favorite_model_key(kind, None, "");
    let favorites: Vec<String> = state
        .settings
        .favorite_models
        .iter()
        .filter_map(|key| key.strip_prefix(&favorite_prefix))
        .map(str::to_owned)
        .collect();
    let models = state.client.models_unfiltered(kind);
    let query = ui
        .filters
        .get(&kind)
        .map(|f| ochre_wire::search_fold::fold_search(f.text.trim()))
        .unwrap_or_default();
    let matches = |slug: &str, name: &str| {
        query.is_empty()
            || ochre_wire::search_fold::fold_search(slug).contains(&query)
            || ochre_wire::search_fold::fold_search(name).contains(&query)
    };
    let hidden_count = prefs.hidden.len();
    let all_hidden = !models.is_empty() && models.iter().all(|m| prefs.hidden.contains(&m.slug));
    let counts = {
        let mut line = t!(
            "{count, plural, one {{count} model} other {{count} models}}",
            count = models.len() + prefs.custom.len()
        );
        if !favorites.is_empty() {
            line.push_str(" \u{b7} ");
            line.push_str(&t!(
                "{count, plural, one {{count} favorite} other {{count} favorites}}",
                count = favorites.len()
            ));
        }
        if hidden_count > 0 {
            line.push_str(" \u{b7} ");
            line.push_str(&t!(
                "{count, plural, other {{count} hidden}}",
                count = hidden_count
            ));
        }
        line
    };
    let fallback = TextEdit::default();
    let filter = TextInput::new(ui.filters.get(&kind).unwrap_or(&fallback))
        .label(t!("Filter models"))
        .placeholder(t!("Filter models"))
        .small()
        .width(Some(200.0))
        .on_edit(move |state: &mut AppState| state.extra.models.filters.entry(kind).or_default())
        .on_submit(|_: &mut AppState, _| {})
        .build(kit)
        .key(format!("models-filter-{kind:?}"));
    let toggle_all = Button::new(if all_hidden {
        t!("Enable all")
    } else {
        t!("Disable all")
    })
    .control_size(ControlSize::Small)
    .variant(ButtonVariant::Ghost)
    .on_press({
        let slugs: Vec<String> = models.iter().map(|m| m.slug.clone()).collect();
        move |state: &mut AppState| {
            let prefs = state.model_prefs_mut(kind);
            prefs.hidden = if all_hidden {
                Vec::new()
            } else {
                slugs.clone()
            };
            state.save_model_prefs(kind);
        }
    })
    .build(kit)
    .key(format!("models-toggle-all-{kind:?}"));
    let add_button = Button::new(jsx!("Add custom model"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .on_press(move |state: &mut AppState| {
            state.extra.models.adding = Some(kind);
            state.extra.models.error = None;
            state.extra.models.slug.replace_text("");
            state.extra.models.name.replace_text("");
        })
        .build(kit)
        .key(format!("models-add-{kind:?}"));
    let mut rows: Vec<El> = vec![
        row()
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .wrap()
            .child(filter)
            .child(toggle_all)
            .child(el().grow(1.0))
            .child(text(counts).font(kit.ty.small).color(kit.c.text_muted))
            .child(add_button),
    ];
    if ui.adding == Some(kind) {
        rows.push(add_form(ui, kit, kind));
    }
    let favorite_models: Vec<(&str, &str, bool)> = favorites
        .iter()
        .filter_map(|slug| {
            models
                .iter()
                .find(|m| &m.slug == slug)
                .map(|m| (m.slug.as_str(), m.name.as_str(), false))
                .or_else(|| {
                    prefs
                        .custom
                        .iter()
                        .find(|c| &c.slug == slug)
                        .map(|c| (c.slug.as_str(), c.name.as_str(), true))
                })
        })
        .filter(|(slug, name, _)| matches(slug, name))
        .collect();
    let others: Vec<(&str, &str, bool)> = models
        .iter()
        .map(|m| (m.slug.as_str(), m.name.as_str(), false))
        .chain(
            prefs
                .custom
                .iter()
                .map(|c| (c.slug.as_str(), c.name.as_str(), true)),
        )
        .filter(|(slug, name, _)| matches(slug, name) && !favorites.iter().any(|f| f == slug))
        .collect();
    let (visible, hidden): (Vec<_>, Vec<_>) = others
        .into_iter()
        .partition(|(slug, _, custom)| *custom || !prefs.hidden.iter().any(|h| h == slug));
    if favorite_models.is_empty() && visible.is_empty() && hidden.is_empty() {
        rows.push(
            col().w_full().px(16.0).py(16.0).child(
                text(if query.is_empty() {
                    t!("No models reported for this provider yet.")
                } else {
                    t!("No models match.")
                })
                .font(kit.ty.small)
                .color(kit.c.text_muted),
            ),
        );
    }
    let multiple = [&favorite_models, &visible, &hidden]
        .iter()
        .filter(|g| !g.is_empty())
        .count()
        > 1;
    for (label, group, hidden_group) in [
        (t!("Favorites"), favorite_models, false),
        (
            t!("All", context = "group of all visible models"),
            visible,
            false,
        ),
        (t!("Hidden from picker"), hidden, true),
    ] {
        if group.is_empty() {
            continue;
        }
        if multiple {
            rows.push(
                row().w_full().px(16.0).pt(8.0).pb(2.0).child(
                    text(label)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                ),
            );
        }
        for (slug, name, custom) in group {
            rows.push(model_row(
                kit,
                kind,
                slug,
                name,
                custom,
                favorites.iter().any(|f| f == slug),
                hidden_group || prefs.hidden.iter().any(|h| h == slug),
            ));
        }
    }
    crate::settings_view::section(kit, &t!("Models"), "", vec![col().w_full().children(rows)])
}

fn add_form(ui: &ModelsUi, kit: &Kit, kind: ProviderKind) -> El {
    let slug = TextInput::new(&ui.slug)
        .label(t!("Model slug"))
        .placeholder("provider/model")
        .width(Some(220.0))
        .on_edit(|state: &mut AppState| &mut state.extra.models.slug)
        .on_submit(move |state: &mut AppState, _| state.add_custom_provider_model(kind))
        .build(kit)
        .key("models-add-slug");
    let name = TextInput::new(&ui.name)
        .label(t!("Name (optional)"))
        .placeholder(t!("Name (optional)"))
        .width(Some(180.0))
        .on_edit(|state: &mut AppState| &mut state.extra.models.name)
        .on_submit(move |state: &mut AppState, _| state.add_custom_provider_model(kind))
        .build(kit)
        .key("models-add-name");
    col()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(6.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .wrap()
                .child(slug)
                .child(name)
                .child(
                    Button::new(t!("Add", context = "verb, adds a custom model"))
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| state.add_custom_provider_model(kind))
                        .build(kit)
                        .key("models-add-confirm"),
                )
                .child(
                    Button::new(jsx!("Cancel"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|state: &mut AppState| state.extra.models.adding = None)
                        .build(kit),
                ),
        )
        .children(ui.error.as_ref().map(|error| {
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }))
}

fn model_row(
    kit: &Kit,
    kind: ProviderKind,
    slug: &str,
    name: &str,
    custom: bool,
    favorite: bool,
    hidden: bool,
) -> El {
    let icon_button = |key: String, label: String, icon: &'static rune::Icon, on: bool| {
        el().key(key)
            .role("button")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .child(rune::icon(icon, 13.0).color(if on {
                kit.c.warning.fg
            } else {
                kit.c.icon_muted
            }))
    };
    let owned = slug.to_owned();
    let star = icon_button(
        format!("model-star-{kind:?}-{slug}"),
        if favorite {
            t!("Remove {name} from favorites", name = name)
        } else {
            t!("Add {name} to favorites", name = name)
        },
        &icons::STAR,
        favorite,
    )
    .on_press({
        let slug = owned.clone();
        move |state: &mut AppState| state.toggle_favorite(kind, None, &slug)
    });
    let eye = (!custom).then(|| {
        icon_button(
            format!("model-eye-{kind:?}-{slug}"),
            t!("Show {name} in the model picker", name = name),
            if hidden { &icons::EYE_OFF } else { &icons::EYE },
            false,
        )
        .help(if hidden {
            t!("Hidden from picker")
        } else {
            t!("Shown in picker")
        })
        .on_press({
            let slug = owned.clone();
            move |state: &mut AppState| state.toggle_hidden(kind, &slug)
        })
    });
    let remove = custom.then(|| {
        icon_button(
            format!("model-remove-{kind:?}-{slug}"),
            t!("Remove {name}", name = slug),
            &icons::CLOSE,
            false,
        )
        .on_press({
            let slug = owned.clone();
            move |state: &mut AppState| {
                let prefs = state.model_prefs_mut(kind);
                prefs.custom.retain(|c| c.slug != slug);
                let key = ochre_wire::settings::favorite_model_key(kind, None, &slug);
                state.settings.favorite_models.retain(|k| *k != key);
                state.save_model_prefs(kind);
            }
        })
    });
    row()
        .w_full()
        .px(12.0)
        .min_h(32.0)
        .gap(8.0)
        .center_y()
        .opacity(if hidden { 0.55 } else { 1.0 })
        .child(star)
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(name.to_owned())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(slug.to_owned())
                        .font(kit.ty.mono)
                        .color(kit.c.text_faint)
                        .truncate(),
                )
                .children(custom.then(|| {
                    text(t!("custom", context = "badge, user-added model"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                })),
        )
        .children(eye)
        .children(remove)
}
