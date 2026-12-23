//! The composer's model picker, after T3's `ProviderModelPicker`: a trigger showing the model
//! and its reasoning level, and a popover with a provider rail, a searchable model list, a
//! Reasoning column, and a footer for speed, Ultracode and permissions.

use crate::broadcast::{TextArea, TextInput};
use ochre_core::{PermissionMode, ProviderKind};
use ochre_i18n::{jsx, t};
use ochre_wire::models::{ModelInfo, ModelOption, UpdateRequired};
use rune::{Color, El, Icon, Key, Tx, col, el, row, text};
use rune_kit::{Kit, Placement, popover};

use crate::app::AppState;
use crate::composer::{Pane, act, owned, owned_key};
use crate::icons;
use crate::labels::{permission_label, supported_modes};
use crate::layout::tap;

const EFFORT: &str = "effort";
const FAST: &str = "fastMode";
/// Effort levels T3 keeps out of the Reasoning column: Ultracode is a footer toggle and
/// Ultrathink is injected into the prompt.
const NOT_LEVELS: [&str; 2] = ["ultracode", "ultrathink"];

/// How the composer's text drives Claude's Ultrathink (T3's `PromptUltrathink`): the word in the
/// body, or a leading `Ultrathink:` prefix on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptUltrathink {
    None,
    Prefix,
    Body,
}

fn strip_ultrathink_prefix(prompt: &str) -> &str {
    let head = prompt.get(.."Ultrathink:".len());
    if head.is_some_and(|h| h.eq_ignore_ascii_case("Ultrathink:")) {
        prompt["Ultrathink:".len()..].trim_start()
    } else {
        prompt
    }
}

pub(crate) fn prompt_ultrathink(prompt: &str) -> PromptUltrathink {
    use ochre_wire::models::is_ultrathink_prompt;
    if !is_ultrathink_prompt(prompt) {
        PromptUltrathink::None
    } else if is_ultrathink_prompt(strip_ultrathink_prefix(prompt)) {
        PromptUltrathink::Body
    } else {
        PromptUltrathink::Prefix
    }
}

/// What the composer's text does to the picker: only a model with a prompt-injected level
/// (Claude's Ultrathink) listens to it.
pub(crate) fn ultrathink(state: &AppState, model: &Option<ModelInfo>) -> PromptUltrathink {
    let Some(model) = model else {
        return PromptUltrathink::None;
    };
    if model.prompt_injected.is_empty() || state.picker_provider() != ProviderKind::ClaudeCode {
        return PromptUltrathink::None;
    }
    prompt_ultrathink(&state.cs().edit.text)
}

impl AppState {
    /// A reasoning pick. With an `Ultrathink:` prefix in the prompt, the pick takes the prefix
    /// out, as T3 does; a body mention locks the column (the rows are disabled).
    pub(crate) fn pick_reasoning(&mut self, id: String, value: String) {
        let model = current_model(self);
        if ultrathink(self, &model) == PromptUltrathink::Prefix {
            let text = self.cs().edit.text.clone();
            self.cs_mut()
                .edit
                .replace_text(strip_ultrathink_prefix(&text));
            self.composer_changed();
        }
        self.set_model_option(id, value);
    }

    /// T3's `composer.increaseEffort` / `decreaseEffort`: the next (or previous) reasoning
    /// level, wrapping, from where a typed Ultrathink sits in the catalog order. `false` when
    /// there is no level to step, or the prompt's own "ultrathink" owns it.
    pub(crate) fn step_reasoning(&mut self, direction: i32) -> bool {
        if self.selected.is_none() && self.draft_project.is_none() {
            return false;
        }
        let model = current_model(self);
        let typed = ultrathink(self, &model);
        let Some(effort) = reasoning(&model) else {
            return false;
        };
        let pickable = |id: &str| !NOT_LEVELS.contains(&id);
        if typed == PromptUltrathink::Body
            || effort.choices.iter().filter(|c| pickable(&c.id)).count() < 2
        {
            return false;
        }
        let ids: Vec<&str> = effort.choices.iter().map(|c| c.id.as_str()).collect();
        let current = if typed == PromptUltrathink::None {
            chosen(self, effort)
        } else {
            Some("ultrathink".to_owned())
        };
        let Some(next) = next_level(&ids, current.as_deref(), direction, pickable) else {
            return false;
        };
        let id = effort.id.clone();
        self.pick_reasoning(id, next.to_owned());
        true
    }
}

/// The level a step lands on: walk the catalog order from the current level, wrapping, to the
/// next pickable one.
fn next_level<'a>(
    ids: &[&'a str],
    current: Option<&str>,
    direction: i32,
    pickable: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    let ordered: Vec<&str> = if direction >= 0 {
        ids.to_vec()
    } else {
        ids.iter().rev().copied().collect()
    };
    let position = current
        .and_then(|c| ordered.iter().position(|o| *o == c))
        .map_or(-1, |p| p as isize);
    let after = ordered.iter().skip((position + 1) as usize);
    let before = ordered.iter().take(position.max(0) as usize);
    after.chain(before).copied().find(|id| pickable(id))
}

/// A favorite as settings keep it: provider, instance and model.
fn favorite_key(kind: ProviderKind, instance: Option<&str>, slug: &str) -> String {
    ochre_wire::settings::favorite_model_key(kind, instance, slug)
}

impl AppState {
    pub(crate) fn is_favorite(
        &self,
        kind: ProviderKind,
        instance: Option<&str>,
        slug: &str,
    ) -> bool {
        let key = favorite_key(kind, instance, slug);
        self.settings.favorite_models.contains(&key)
    }

    /// T3's star on a model row: "Add to favorites" / "Remove from favorites".
    pub(crate) fn toggle_favorite(
        &mut self,
        kind: ProviderKind,
        instance: Option<&str>,
        slug: &str,
    ) {
        let key = favorite_key(kind, instance, slug);
        match self.settings.favorite_models.iter().position(|k| *k == key) {
            Some(at) => {
                self.settings.favorite_models.remove(at);
            }
            None => self.settings.favorite_models.push(key),
        }
        self.save_settings();
    }

    /// The favorites with a catalog entry, in the order they were starred.
    pub(crate) fn favorite_models(&self) -> Vec<(ProviderKind, Option<String>, ModelInfo)> {
        let mut out = Vec::new();
        for key in &self.settings.favorite_models {
            let mut parts = key.splitn(3, '|');
            let (Some(kind), Some(instance), Some(slug)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let instance = (!instance.is_empty()).then(|| instance.to_owned());
            let Some(kind) = ProviderKind::SUPPORTED
                .into_iter()
                .chain([ProviderKind::Acp])
                .find(|k| format!("{k:?}") == kind)
            else {
                continue;
            };
            if let Some(model) = self
                .client
                .models_for(kind, instance.as_deref())
                .into_iter()
                .find(|m| m.slug == slug)
            {
                out.push((kind, instance, model));
            }
        }
        out
    }
}

pub(crate) fn provider_icon(kind: ProviderKind) -> (&'static Icon, Color) {
    match kind {
        ProviderKind::ClaudeCode => (&icons::CLAUDE, crate::theme::color("#d97757")),
        // The Kiro mark carries its own colours.
        ProviderKind::Kiro => (&icons::KIRO, crate::theme::color("#ffffff")),
        ProviderKind::Grok => (&icons::BOLT, crate::theme::color("#e5e5e5")),
        ProviderKind::Codex => (&icons::CODE, crate::theme::color("#e5e5e5")),
        ProviderKind::Pi => (&icons::PI, crate::theme::color("#f5f5f5")),
        // The Muse mark carries its own colours.
        ProviderKind::Muse => (&icons::MUSE, crate::theme::color("#ffffff")),
        ProviderKind::Fx => (&icons::CODE, crate::theme::color("#a3a3a3")),
        // The Antigravity mark carries its own colours.
        ProviderKind::Antigravity => (&icons::ANTIGRAVITY, crate::theme::color("#ffffff")),
        _ => (&icons::OPENCODE, crate::theme::color("#a3a3a3")),
    }
}

/// "Claude Opus 5.5" reads "Opus 5.5" next to the Claude mark.
pub(crate) fn short_name(name: &str) -> &str {
    name.strip_prefix("Claude ").unwrap_or(name)
}

pub(crate) fn current_model(state: &AppState) -> Option<ModelInfo> {
    let list = state
        .client
        .models_for(state.picker_provider(), state.picker_instance().as_deref());
    match state.picker_model_value() {
        Some(slug) => list.into_iter().find(|m| m.slug == slug),
        None if state.model_unknown() => None,
        None => list.into_iter().find(|m| m.default),
    }
}

fn option<'a>(model: &'a Option<ModelInfo>, id: &str) -> Option<&'a ModelOption> {
    model.as_ref()?.options.iter().find(|o| o.id == id)
}

/// The model's reasoning select: Claude's `effort`, or the select an ACP agent marked as
/// reasoning (T3's `isReasoningSelect`).
pub(crate) fn reasoning(model: &Option<ModelInfo>) -> Option<&ModelOption> {
    model
        .as_ref()?
        .options
        .iter()
        .find(|o| o.kind == "select" && (o.id == EFFORT || o.role.as_deref() == Some("reasoning")))
}

/// An ACP agent's other session options, shown as T3's traits menu shows them.
fn extra_options(model: &Option<ModelInfo>) -> Vec<&ModelOption> {
    let Some(m) = model.as_ref() else {
        return vec![];
    };
    let reasoning_id = reasoning(model).map(|o| o.id.as_str());
    m.options
        .iter()
        .filter(|o| Some(o.id.as_str()) != reasoning_id && o.id != FAST && o.id != "thinking")
        .collect()
}

/// The chosen value of an option, else its default choice, which also runs when the model does
/// not offer the choice made for another one.
fn chosen(state: &AppState, option: &ModelOption) -> Option<String> {
    state
        .cs()
        .picker
        .options
        .get(&option.id)
        .filter(|v| option.choices.is_empty() || option.choices.iter().any(|c| &c.id == *v))
        .cloned()
        .or_else(|| {
            option
                .choices
                .iter()
                .find(|c| c.is_default)
                .map(|c| c.id.clone())
        })
}

fn permission(state: &AppState) -> PermissionMode {
    state
        .thread
        .as_ref()
        .map_or(state.permission_mode, |t| t.summary.thread.permission_mode)
}

fn permission_glyph(mode: PermissionMode) -> &'static Icon {
    match mode {
        PermissionMode::Supervised => &icons::LOCK,
        PermissionMode::AcceptEdits => &icons::PENCIL,
        PermissionMode::FullAccess => &icons::SHIELD_OFF,
        PermissionMode::Plan => &icons::LIST,
    }
}

fn permission_description(mode: PermissionMode) -> String {
    match mode {
        PermissionMode::Supervised => t!("Ask before commands and file changes."),
        PermissionMode::AcceptEdits => t!("Auto-approve edits, ask before other actions."),
        PermissionMode::FullAccess => t!("Allow commands and edits without prompts."),
        PermissionMode::Plan => t!("Plan first; nothing changes until you approve the plan."),
    }
}

/// The composer trigger: provider mark, model, and the reasoning level in muted text.
pub(crate) fn trigger(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    if let Some(picks) = state.multi_models() {
        return multi_trigger(state, kit, pane, picks);
    }
    let kind = state.picker_provider();
    let (icon, tint) = provider_icon(kind);
    let model = current_model(state);
    let name = match (&model, state.picker_model_value()) {
        // An agent without a model choice is named for itself.
        (Some(m), _) if m.slug.is_empty() => {
            provider_name(state, kind, state.picker_instance().as_deref())
        }
        (Some(m), _) => short_name(&m.name).to_owned(),
        (None, Some(typed)) => state
            .client
            .model_names_for(kind, state.picker_instance().as_deref())
            .iter()
            .find(|m| m.slug == typed)
            .map_or(typed, |m| m.name.clone()),
        (None, None) => provider_name(state, kind, state.picker_instance().as_deref()),
    };
    // The context window the model starts with (Opus 4.6's 200k or 1M), as T3's trigger names it.
    let window = option(&model, "contextWindow").and_then(|o| {
        let id = chosen(state, o)?;
        o.choices
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.label.clone())
    });
    let typed_ultrathink = ultrathink(state, &model) != PromptUltrathink::None;
    let effort = reasoning(&model).and_then(|o| {
        if typed_ultrathink {
            return Some(text("Ultrathink").font(kit.ty.ui).color(kit.c.text_muted));
        }
        let id = chosen(state, o)?;
        let word = o
            .choices
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.label.clone())?;
        // T3's effort display: bars where the levels allow, else the word.
        let bars = (state.settings.appearance.effort_display
            == ochre_wire::settings::EffortDisplay::Bars)
            .then(|| {
                let levels: Vec<String> = o.choices.iter().map(|c| c.id.clone()).collect();
                crate::appearance_ui::effort_bars(&levels, &id, kit.c.text_muted)
            })
            .flatten();
        Some(match bars {
            Some(b) => b.help(word_help(&word)).label(word),
            None => text(word).font(kit.ty.ui).color(kit.c.text_muted),
        })
    });
    row()
        .key(state.ckey("model-picker-trigger"))
        .role("button")
        .label(t!("Model, reasoning and permissions"))
        .focusable(true)
        .h(tap(28.0))
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .fill(if state.cs().picker.open {
            kit.c.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .on_press(act(pane, |state: &mut AppState| state.toggle_picker()))
        .child(rune::icon(icon, 15.0).color(tint))
        .child(text(name).font(kit.ty.ui_medium).color(kit.c.text_base))
        .children(effort)
        .children(window.map(|w| text(w).font(kit.ty.ui).color(kit.c.text_muted)))
}

/// The trigger of a multiple-model send: the providers' marks overlapped, then the names.
fn multi_trigger(
    state: &AppState,
    kit: &Kit,
    pane: &Pane,
    picks: &[crate::fanout::ModelPick],
) -> El {
    let names: Vec<(String, String)> = picks.iter().map(|p| state.pick_names(p)).collect();
    let short: Vec<String> = names.iter().map(|(short, _)| short.clone()).collect();
    let full: Vec<String> = names.into_iter().map(|(_, full)| full).collect();
    let mut marks = row().center_y();
    for (index, pick) in picks.iter().take(3).enumerate() {
        let (icon, tint) = provider_icon(pick.kind);
        marks = marks.child(
            el().ml(if index == 0 { 0.0 } else { -4.0 })
                .size(18.0, 18.0)
                .radius(9.0)
                .center()
                .fill(kit.c.layer_03)
                .child(rune::icon(icon, 12.0).color(tint)),
        );
    }
    if picks.len() > 3 {
        marks = marks.child(
            el().ml(-4.0)
                .size(18.0, 18.0)
                .radius(9.0)
                .center()
                .fill(kit.c.layer_03)
                .child(
                    text(format!("+{}", picks.len() - 3))
                        .font(kit.ty.small)
                        .color(kit.c.text_base),
                ),
        );
    }
    row()
        .key(state.ckey("model-picker-trigger"))
        .role("button")
        .label(crate::fanout::all_names(&full))
        .help(crate::fanout::all_names(&full))
        .focusable(true)
        .h(tap(28.0))
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .fill(if state.cs().picker.open {
            kit.c.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .on_press(act(pane, |state: &mut AppState| state.toggle_picker()))
        .child(marks)
        .child(
            text(crate::fanout::trigger_label(&short))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
}

fn word_help(word: &str) -> String {
    t!("Reasoning: {word}", word = word)
}

/// The popover and its click-away layer, pushed into the overlay layer while open.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(owner) = state.open_picker_pane() else {
        return;
    };
    let _entered = state.entered(&owner);
    overlays.push(
        el().key("model-picker-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(owned(|state: &mut AppState| state.close_picker()))
            .a11y_hidden(),
    );
    let body = col()
        .key("model-picker")
        .role("dialog")
        .label(t!("Model picker"))
        .w(crate::layout::fit(552.0))
        .min_h(0.0)
        .on_key(owned_key(|state: &mut AppState, event| {
            if matches!(event.key, Key::Escape) {
                state.close_picker();
                return true;
            }
            false
        }))
        .children(if state.compact() {
            // The levels stand under the models: beside them neither has room for a name.
            let layout = state.phone.layout.get();
            // Over the composer it belongs to, and clear of the keyboard.
            let room = layout.height - layout.insets[0] - layout.insets[2] - 180.0;
            let models = row()
                .w_full()
                .h((room * 0.5).clamp(90.0, 300.0))
                .child(rail(state, kit))
                .child(model_column(state, kit));
            let levels = reasoning_column(state, kit).map(|column| {
                column
                    .w_full()
                    .h((room * 0.4).clamp(60.0, 250.0))
                    .scroll(rune::ScrollSpec::default())
                    .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
            });
            vec![models].into_iter().chain(levels).collect()
        } else {
            vec![
                row()
                    .w_full()
                    // T3's `h-86.5`; a short window shrinks it and keeps the footer.
                    .h(346.0)
                    .shrink()
                    .min_h(0.0)
                    .child(rail(state, kit))
                    .child(model_column(state, kit))
                    .children(reasoning_column(state, kit)),
            ]
        })
        .child(footer(state, kit));
    overlays.push(popover::anchored(
        kit,
        popover::raised(kit, body, kit.radius.xl),
        &state.ckey("model-picker-trigger"),
        Placement::TopEnd,
        8.0,
    ));
    if state.cs().picker.permissions_open {
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, permissions_card(state, kit), kit.radius.lg),
            "permissions-trigger",
            Placement::TopEnd,
            8.0,
        ));
    }
}

/// The provider rail. A thread can move to another provider with its next message; where it
/// cannot (a turn is running, a side chat, a provider's subagent) the others are disabled.
fn rail(state: &AppState, kit: &Kit) -> El {
    let tab = state.picker_tab();
    let mut rail = col().w_full().padding(4.0).gap(4.0);
    let favorites = state.cs().picker.favorites;
    rail = rail
        .child(
            rail_button(
                kit,
                "picker-tab-favorites".into(),
                t!("Favorites"),
                favorites,
                rune::icon(&icons::STAR, 20.0).color(kit.c.icon_muted),
            )
            .focusable(true)
            .hover(kit.c.hover)
            .on_press(owned(|state: &mut AppState| {
                state.cs_mut().picker.favorites = true
            })),
        )
        .child(el().w_full().h(1.0).fill(kit.c.border_muted));
    for kind in ProviderKind::SUPPORTED {
        let (icon, tint) = provider_icon(kind);
        let selected = kind == tab && !favorites;
        let enabled = state.settings.provider(kind).enabled;
        let usable = enabled && !state.provider_locked(kind, None);
        let label = if !enabled {
            t!("{label}: Disabled in settings.", label = kind.label())
        } else if usable {
            kind.label().to_owned()
        } else {
            crate::provider_switch::tab_tooltip(kind.label())
        };
        let mut button = rail_button(
            kit,
            format!("picker-tab-{kind:?}"),
            label,
            selected,
            rune::icon(icon, 20.0).color(tint),
        );
        if usable {
            button = button.focusable(true).hover(kit.c.hover).on_press(owned(
                move |state: &mut AppState| state.show_picker_tab(kind, None),
            ));
        } else {
            button = button.opacity(0.5);
        }
        rail = rail.child(button);
    }
    // Added ACP agents, each its own tab (T3's provider instances).
    let tab_instance = state.picker_tab_instance();
    for agent in state.settings.acp_agents.iter() {
        let selected = !favorites
            && tab == ProviderKind::Acp
            && tab_instance.as_deref() == Some(agent.id.as_str());
        let usable =
            agent.enabled && !state.provider_locked(ProviderKind::Acp, Some(agent.id.as_str()));
        let label = if !agent.enabled {
            t!(
                "{label}: Disabled in settings.",
                label = agent.label.as_str()
            )
        } else if usable {
            agent.label.clone()
        } else {
            crate::provider_switch::tab_tooltip(&agent.label)
        };
        let id = agent.id.clone();
        let mut button = rail_button(
            kit,
            format!("picker-tab-acp-{}", agent.id),
            label,
            selected,
            monogram(&agent.label, kit),
        );
        if usable {
            button = button.focusable(true).hover(kit.c.hover).on_press(owned(
                move |state: &mut AppState| {
                    state.show_picker_tab(ProviderKind::Acp, Some(id.clone()))
                },
            ));
        } else {
            button = button.opacity(0.5);
        }
        rail = rail.child(button);
    }
    col()
        .w(44.0)
        .h_full()
        .fill(kit.c.text_base.alpha(0.02))
        .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
        .child(
            col()
                .key("picker-rail")
                .role("tablist")
                .label(t!("Providers"))
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(rail),
        )
        .child(
            col().w_full().px(4.0).pb(4.0).child(
                rail_button(
                    kit,
                    "picker-add-provider".into(),
                    t!("Add provider"),
                    false,
                    rune::icon(&icons::PLUS, 20.0).color(kit.c.icon_muted),
                )
                .role("button")
                .focusable(true)
                .hover(kit.c.hover)
                .on_press(owned(|state: &mut AppState| {
                    state.close_picker();
                    state.open_acp_add();
                })),
            ),
        )
}

/// One square of the rail; the chosen one has T3's bar at its right edge.
fn rail_button(kit: &Kit, key: String, label: String, selected: bool, mark: El) -> El {
    el().key(key)
        .role("tab")
        .label(label.clone())
        .help(label)
        .size(35.0, 35.0)
        .center()
        .radius(kit.radius.md)
        .child(mark)
        .children(selected.then(|| {
            el().absolute(32.0, 7.5)
                .w(3.0)
                .h(20.0)
                .radius(1.5)
                .fill(kit.c.border_focus)
        }))
}

/// An added ACP agent's mark: its name's first letter.
pub(crate) fn monogram(label: &str, kit: &Kit) -> El {
    let letter: String = label
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "A".into());
    el().size(18.0, 18.0)
        .radius(5.0)
        .center()
        .fill(kit.c.text_base.alpha(0.12))
        .child(
            text(letter)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
}

/// What the trigger calls a provider without a chosen model: an added agent's label, else the
/// provider's.
fn provider_name(state: &AppState, kind: ProviderKind, instance: Option<&str>) -> String {
    instance
        .filter(|_| kind == ProviderKind::Acp)
        .and_then(|id| state.settings.acp_agents.iter().find(|a| a.id == id))
        .map_or_else(|| kind.label().to_owned(), |a| a.label.clone())
}

fn model_column(state: &AppState, kit: &Kit) -> El {
    let kind = state.picker_tab();
    let tab_instance = state.picker_tab_instance();
    let models = state.client.models_for(kind, tab_instance.as_deref());
    let query = ochre_wire::search_fold::fold_search(state.cs().picker.query.text.trim());
    let search = row()
        .w_full()
        .h(40.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(rune::icon(&icons::SEARCH, 14.0).color(kit.c.icon_muted))
        .child(
            col().grow(1.0).shrink().min_w(0.0).child(
                TextArea::new(&state.cs().picker.query)
                    .label(t!("Search models"))
                    .placeholder(t!("Search models..."))
                    .plain()
                    .width(None)
                    .auto_grow(1, 1)
                    .on_edit(|state: &mut AppState| {
                        let owner = state.open_picker_pane().unwrap_or_default();
                        &mut state.cs_mut_of(&owner).picker.query
                    })
                    .on_key(owned_key(|state: &mut AppState, event| {
                        if matches!(event.key, Key::Escape) {
                            state.close_picker();
                            return true;
                        }
                        if matches!(event.key, Key::Enter) && event.mods.shift {
                            state.toggle_first_match();
                        }
                        matches!(event.key, Key::Enter)
                    }))
                    .build(kit)
                    .key("picker-search"),
            ),
        );
    let mut list = col().w_full().gap(1.0).px(6.0).py(6.0);
    if state.cs().picker.favorites {
        let shown: Vec<_> = state
            .favorite_models()
            .into_iter()
            .filter(|(_, _, m)| {
                query.is_empty() || ochre_wire::search_fold::fold_search(&m.name).contains(&query)
            })
            .collect();
        for (kind, instance, m) in &shown {
            let blocked = state
                .provider_locked(*kind, instance.as_deref())
                .then(crate::provider_switch::model_reason);
            let selected = *kind == state.picker_provider()
                && *instance == state.picker_instance()
                && current_model(state).is_some_and(|c| c.slug == m.slug);
            list = list.child(model_row(
                kit,
                *kind,
                instance.as_deref(),
                m,
                selected,
                None,
                blocked.as_deref(),
                true,
                true,
            ));
        }
        if shown.is_empty() {
            list = list.child(
                text(if query.is_empty() {
                    t!("No favorites yet")
                } else {
                    jsx!("No models match.")
                })
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .px(10.0)
                .py(8.0),
            );
        }
    } else if models.is_empty() {
        // Providers without a catalog (OpenCode) take a model id as typed.
        list = list.child(
            col()
                .w_full()
                .padding(6.0)
                .gap(6.0)
                .child(
                    text(t!("Model id, or empty for the provider's default"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                )
                .child(
                    TextInput::new(&state.cs().picker.model)
                        .label(t!("Model"))
                        .placeholder("provider/model")
                        .width(None)
                        .on_edit(|state: &mut AppState| {
                            let owner = state.open_picker_pane().unwrap_or_default();
                            &mut state.cs_mut_of(&owner).picker.model
                        })
                        .on_submit(move |state: &mut AppState, _| {
                            let owner = state.open_picker_pane().unwrap_or_default();
                            state.as_pane(&owner, |state| state.apply_typed_model(kind))
                        })
                        .build(kit),
                ),
        );
    } else {
        let selected = (kind == state.picker_provider() && tab_instance == state.picker_instance())
            .then(|| current_model(state).map(|m| m.slug))
            .flatten();
        let multi = state.multi_models();
        let checked = |slug: &str| match multi {
            Some(picks) => picks
                .iter()
                .any(|p| p.is(kind, tab_instance.as_deref(), slug)),
            None => selected.as_deref() == Some(slug),
        };
        let matches = |m: &&ModelInfo| {
            query.is_empty() || ochre_wire::search_fold::fold_search(&m.name).contains(&query)
        };
        // T3's `getModelDisabledReason`: nothing while the picker is busy, and a thread that
        // cannot switch providers keeps its own models only.
        let blocked = if state.launching && state.subject_id().is_none() {
            Some(crate::provider_switch::PICKER_DISABLED.text())
        } else if state.provider_locked(kind, tab_instance.as_deref()) {
            Some(crate::provider_switch::model_reason())
        } else {
            None
        };
        let current: Vec<&ModelInfo> = models
            .iter()
            .filter(|m| m.current)
            .filter(matches)
            .collect();
        let older: Vec<&ModelInfo> = models
            .iter()
            .filter(|m| !m.current)
            .filter(matches)
            .collect();
        let fav = |slug: &str| state.is_favorite(kind, tab_instance.as_deref(), slug);
        for (index, m) in current.iter().enumerate() {
            list = list.child(model_row(
                kit,
                kind,
                tab_instance.as_deref(),
                m,
                checked(&m.slug),
                Some(index + 1),
                blocked.as_deref(),
                fav(&m.slug),
                false,
            ));
        }
        if state.cs().picker.more || !query.is_empty() {
            for m in &older {
                list = list.child(model_row(
                    kit,
                    kind,
                    tab_instance.as_deref(),
                    m,
                    checked(&m.slug),
                    None,
                    blocked.as_deref(),
                    fav(&m.slug),
                    false,
                ));
            }
            if query.is_empty() && !older.is_empty() {
                list = list.child(
                    text(t!(
                        "Show less",
                        context = "collapses the list of older models"
                    ))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .px(10.0)
                    .py(7.0)
                    .key("picker-show-less")
                    .role("button")
                    .focusable(true)
                    .on_press(owned(|state: &mut AppState| {
                        state.cs_mut().picker.more = false
                    })),
                );
            }
        } else if !older.is_empty() {
            list = list.child(
                text(t!(
                    "Show more",
                    context = "expands the list of older models"
                ))
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .px(10.0)
                .py(7.0)
                .key("picker-show-more")
                .role("button")
                .focusable(true)
                .on_press(owned(|state: &mut AppState| {
                    state.cs_mut().picker.more = true
                })),
            );
        }
        if current.is_empty() && older.is_empty() {
            list = list.child(
                text(jsx!("No models match."))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .px(10.0)
                    .py(8.0),
            );
        }
    }
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(kit.c.text_base.alpha(0.02))
        .child(search)
        .child(
            col()
                .key("picker-models")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(list),
        )
        .children(
            (!state.cs().picker.favorites && tab_instance.is_none())
                .then(|| update_notice(kind, &state.client.update_required(kind), &query))
                .flatten()
                .map(|notice| {
                    col()
                        .key("picker-update-required")
                        .w_full()
                        .px(12.0)
                        .py(8.0)
                        .gap(4.0)
                        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
                        .child(
                            text(notice)
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .wrap(),
                        )
                        .child(
                            text(jsx!("Provider settings"))
                                .key("picker-provider-settings")
                                .role("button")
                                .focusable(true)
                                .font(kit.ty.small)
                                .color(kit.c.text_accent)
                                .on_press(owned(|state: &mut AppState| {
                                    state.close_picker();
                                    state.settings_page =
                                        crate::settings_view::page_index("Providers");
                                    state.open_settings();
                                })),
                        )
                }),
        )
}

/// T3's `formatProviderUpdateRequiredNotice`: which models of the search a newer CLI would add.
/// Ochre does not know what the install can update to, so T3's "wait for a newer release" forms
/// are left out.
fn update_notice(kind: ProviderKind, missing: &[UpdateRequired], query: &str) -> Option<String> {
    let missing: Vec<&UpdateRequired> = missing
        .iter()
        .filter(|m| {
            ochre_wire::search_fold::fold_search(&m.name).contains(query)
                || ochre_wire::search_fold::fold_search(&m.slug).contains(query)
        })
        .collect();
    let version = missing
        .iter()
        .map(|m| m.min_version.as_str())
        .max_by(|a, b| {
            ochre_wire::providers::compare_versions(a, b).unwrap_or(std::cmp::Ordering::Equal)
        })?;
    let names: Vec<String> = missing.iter().map(|m| m.name.clone()).collect();
    Some(t!(
        "{runtime, select, codex {Update the Codex CLI to {version} or newer to use {names}.} other {Update {providerName} to {version} or newer to use {names}.}}",
        runtime = if kind == ProviderKind::Codex {
            "codex"
        } else {
            "other"
        },
        providerName = kind.label(),
        version = format!("v{}", version.trim_start_matches('v')),
        names = crate::pr_reactions::conjunction(&names)
    ))
}

#[allow(clippy::too_many_arguments)]
fn model_row(
    kit: &Kit,
    kind: ProviderKind,
    instance: Option<&str>,
    m: &ModelInfo,
    is_selected: bool,
    number: Option<usize>,
    blocked: Option<&str>,
    favorite: bool,
    from_favorites: bool,
) -> El {
    let (icon, tint) = provider_icon(kind);
    let slug = m.slug.clone();
    let pick_instance = instance.map(str::to_owned);
    let mut item = row()
        .key(format!("picker-model-{}", m.slug))
        .role("option")
        .label(m.name.clone())
        .w_full()
        .h(tap(34.0))
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.md)
        .hover_group();
    item = match blocked {
        Some(reason) => item.opacity(0.4).help(reason.to_owned()),
        None => item
            .focusable(true)
            .hover(kit.c.text_base.alpha(0.06))
            // Shift-click adds the model to a multiple-model send (T3's additive select).
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                let additive = tx.mods().shift;
                let pane = state.open_picker_pane().unwrap_or_default();
                state.as_pane(&pane, |state| {
                    // A favorite of another provider moves the picker to it first.
                    state.show_picker_tab(kind, pick_instance.clone());
                    state.pick_row(kind, slug.clone(), additive)
                });
            }),
    };
    let star_label = if favorite {
        t!("Remove from favorites")
    } else {
        t!("Add to favorites")
    };
    let (star_slug, star_instance) = (m.slug.clone(), instance.map(str::to_owned));
    let mut star = el()
        .key(format!("picker-fav-{}", m.slug))
        .role("button")
        .label(star_label.clone())
        .help(star_label)
        .size(tap(22.0), tap(22.0))
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| {
            state.toggle_favorite(kind, star_instance.as_deref(), &star_slug)
        })
        .child(if favorite {
            rune::icon(&icons::STAR_FILLED, 13.0).color(kit.c.warning.fg)
        } else {
            rune::icon(&icons::STAR, 13.0).color(kit.c.icon_muted)
        });
    // T3 shows the star on hover, and a favorite's star stays (on hover only in the Favorites tab).
    if !favorite || from_favorites {
        star = star.group_opacity(crate::layout::at_rest(), 1.0);
    }
    item.child(rune::icon(icon, 15.0).color(tint))
        .child(
            text(m.name.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
        .children(m.new.then(|| {
            text(t!("New", context = "badge on a newly added model"))
                .font(kit.ty.small_medium)
                .color(kit.c.info.fg)
                .px(4.0)
                .radius(kit.radius.sm)
                .fill(kit.c.info.bg)
                .label(t!("New model"))
        }))
        .children(is_selected.then(|| rune::icon(&icons::CHECK, 13.0).color(kit.c.text_muted)))
        .child(el().grow(1.0))
        .child(star)
        .children(
            number
                .filter(|n| *n <= 9 && !crate::layout::narrow())
                .map(|n| kbd(kit, &format!("Ctrl+{n}"))),
        )
}

pub(crate) fn kbd(kit: &Kit, keys: &str) -> El {
    text(keys.to_owned())
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .px(5.0)
        .py(1.0)
        .radius(kit.radius.sm)
        .fill(kit.c.text_base.alpha(0.07))
}

fn choice_row(
    kit: &Kit,
    key: String,
    label: String,
    on: bool,
    option: String,
    value: String,
    reasoning: bool,
) -> El {
    row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .focusable(true)
        .w_full()
        .h(tap(34.0))
        .px(8.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.text_base.alpha(0.06))
        .on_press(owned(move |state: &mut AppState| {
            if reasoning {
                state.pick_reasoning(option.clone(), value.clone())
            } else {
                state.set_model_option(option.clone(), value.clone())
            }
        }))
        .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
        .child(el().grow(1.0))
        .children(on.then(|| rune::icon(&icons::CHECK, 13.0).color(kit.c.text_muted)))
}

fn column_heading(kit: &Kit, label: String) -> El {
    row()
        .w_full()
        .h(32.0)
        .px(8.0)
        .center_y()
        .child(text(label).font(kit.ty.ui).color(kit.c.text_muted))
}

/// The Reasoning column: the model's effort levels, the chosen one checked; then an ACP agent's
/// other session options (T3's traits menu: a radio group per select, On / Off per toggle).
fn reasoning_column(state: &AppState, kit: &Kit) -> Option<El> {
    if state.picker_tab() != state.picker_provider()
        || state.picker_tab_instance() != state.picker_instance()
    {
        return None;
    }
    let model = current_model(state);
    let effort = reasoning(&model);
    let extras = extra_options(&model);
    if effort.is_none() && extras.is_empty() {
        return None;
    }
    let mut column = col()
        .w(192.0)
        .h_full()
        .px(6.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted);
    if let Some(effort) = effort {
        let typed = ultrathink(state, &model);
        // A typed Ultrathink owns the level: none is checked, and one in the body locks them.
        let value = if typed == PromptUltrathink::None {
            chosen(state, effort)
        } else {
            None
        };
        column = column.child(
            row()
                .w_full()
                .h(40.0)
                .px(8.0)
                .center_y()
                .child(
                    text(t!("Reasoning", context = "model option name"))
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted),
                )
                .child(el().grow(1.0))
                .children(model.as_ref().map(|m| {
                    text(short_name(&m.name).to_owned())
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                })),
        );
        if typed == PromptUltrathink::Body {
            column = column.child(
                text(t!(
                    "Your prompt contains \"ultrathink\" in the text. Remove it to change this option."
                ))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .px(8.0)
                .pb(6.0),
            );
        }
        for choice in effort
            .choices
            .iter()
            .filter(|c| !NOT_LEVELS.contains(&c.id.as_str()))
        {
            let row = choice_row(
                kit,
                format!("picker-effort-{}", choice.id),
                choice.label.clone(),
                value.as_deref() == Some(choice.id.as_str()),
                effort.id.clone(),
                choice.id.clone(),
                true,
            );
            column = column.child(if typed == PromptUltrathink::Body {
                row.disabled(true).opacity(0.5)
            } else {
                row
            });
        }
    }
    for o in extras {
        column = column.child(column_heading(kit, o.label.clone()));
        if o.kind == "boolean" {
            let on = state.cs().picker.options.get(&o.id).map(String::as_str) == Some("true");
            for (label, value) in [
                (t!("On", context = "option state"), true),
                (t!("Off", context = "option state"), false),
            ] {
                column = column.child(choice_row(
                    kit,
                    format!("picker-option-{}-{value}", o.id),
                    label,
                    on == value,
                    o.id.clone(),
                    value.to_string(),
                    false,
                ));
            }
        } else {
            let value = chosen(state, o);
            for choice in &o.choices {
                column = column.child(choice_row(
                    kit,
                    format!("picker-option-{}-{}", o.id, choice.id),
                    choice.label.clone(),
                    value.as_deref() == Some(choice.id.as_str()),
                    o.id.clone(),
                    choice.id.clone(),
                    false,
                ));
            }
        }
    }
    Some(
        col()
            .key("picker-options")
            .h_full()
            .scroll(rune::ScrollSpec::default())
            .child(column),
    )
}

fn footer(state: &AppState, kit: &Kit) -> El {
    // In a multiple-model send these belong to the composer's own model (T3's
    // `selectedModelSelection`); the others start with their defaults.
    let model = current_model(state);
    let mut bar = row()
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    if option(&model, FAST).is_some() {
        let fast = state.cs().picker.options.get(FAST).map(String::as_str) == Some("true");
        let segment =
            |id: &str, label: String, on: bool, icon: Option<&'static Icon>, value: bool| {
                row()
                    .key(format!("picker-speed-{id}"))
                    .role("radio")
                    .label(label.clone())
                    .focusable(true)
                    .h(tap(24.0))
                    .px(8.0)
                    .gap(4.0)
                    .center_y()
                    .radius(kit.radius.sm)
                    .fill(if on {
                        kit.c.layer_03
                    } else {
                        Color::TRANSPARENT
                    })
                    .on_press(owned(move |state: &mut AppState| {
                        state.set_model_option(FAST.into(), value.to_string())
                    }))
                    .children(icon.map(|i| rune::icon(i, 12.0).color(kit.c.icon_muted)))
                    .child(text(label).font(kit.ty.small_medium).color(if on {
                        kit.c.text_base
                    } else {
                        kit.c.text_muted
                    }))
            };
        bar = bar.child(
            row()
                .padding(2.0)
                .gap(2.0)
                .radius(kit.radius.md)
                .fill(kit.c.text_base.alpha(0.04))
                .child(segment(
                    "standard",
                    t!("Standard", context = "response speed"),
                    !fast,
                    None,
                    false,
                ))
                .child(segment(
                    "fast",
                    t!("Fast", context = "response speed"),
                    fast,
                    Some(&icons::BOLT),
                    true,
                )),
        );
    }
    if let Some(effort) = option(&model, EFFORT)
        && effort.choices.iter().any(|c| c.id == "ultracode")
    {
        let on = state.cs().picker.options.get(EFFORT).map(String::as_str) == Some("ultracode");
        let fallback = effort
            .choices
            .iter()
            .find(|c| c.is_default)
            .map(|c| c.id.clone())
            .unwrap_or_else(|| "medium".into());
        bar = bar.child(
            row()
                .key("picker-ultracode")
                .role("switch")
                .label("Ultracode")
                .help(t!(
                    "Extra high effort plus multi-agent workflow orchestration"
                ))
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(kit.radius.md)
                .border(
                    1.0,
                    if on {
                        kit.c.border_focus
                    } else {
                        kit.c.border_muted
                    },
                )
                .fill(if on {
                    kit.c.layer_03
                } else {
                    Color::TRANSPARENT
                })
                .on_press(owned(move |state: &mut AppState| {
                    let next = if on {
                        fallback.clone()
                    } else {
                        "ultracode".into()
                    };
                    state.set_model_option(EFFORT.into(), next)
                }))
                .child(rune::icon(&icons::WORKFLOW, 12.0).color(kit.c.icon_muted))
                .child(text("Ultracode").font(kit.ty.small_medium).color(if on {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })),
        );
    }
    let mode = permission(state);
    bar.child(el().grow(1.0)).child(
        row()
            .key("permissions-trigger")
            .role("button")
            .label(t!("Permissions"))
            .focusable(true)
            .h(tap(28.0))
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_muted)
            .hover(kit.c.hover)
            .on_press(owned(|state: &mut AppState| {
                state.cs_mut().picker.permissions_open = !state.cs().picker.permissions_open
            }))
            .child(rune::icon(permission_glyph(mode), 13.0).color(kit.c.icon_muted))
            .child(
                text(permission_label(mode))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base),
            )
            .child(rune::icon(&icons::CHEVRON_UP, 12.0).color(kit.c.icon_faint)),
    )
}

/// T3's permissions card: one icon per mode, then the chosen mode's name and description.
fn permissions_card(state: &AppState, kit: &Kit) -> El {
    let modes = supported_modes(state.picker_provider());
    let mode = permission(state);
    let mut strip = row()
        .w_full()
        .padding(2.0)
        .gap(2.0)
        .radius(kit.radius.md)
        .fill(kit.c.text_base.alpha(0.04));
    for m in modes {
        let on = m == mode;
        strip = strip.child(
            el().key(format!("permission-{m:?}"))
                .role("radio")
                .label(permission_label(m))
                .help(permission_label(m))
                .focusable(true)
                .grow(1.0)
                .h(tap(28.0))
                .center()
                .radius(kit.radius.sm)
                .fill(if on {
                    kit.c.layer_03
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if on {
                        kit.c.border_focus
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover(kit.c.hover)
                .on_press(owned(move |state: &mut AppState| state.pick_permission(m)))
                .child(rune::icon(permission_glyph(m), 14.0).color(if on {
                    kit.c.icon_base
                } else {
                    kit.c.icon_muted
                })),
        );
    }
    col()
        .key("permissions-card")
        .w(290.0)
        .padding(12.0)
        .gap(8.0)
        .child(
            text(t!("Permissions"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(strip)
        .child(
            text(permission_label(mode))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(permission_description(mode))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        )
}

/// T3's `modelPicker.previousProvider` / `nextProvider`: the next provider tab the picker can
/// show, skipping disabled ones and, in a thread, the ones it cannot switch to.
pub(crate) fn adjacent_provider(
    state: &AppState,
    step: isize,
) -> Option<(ProviderKind, Option<String>)> {
    let usable: Vec<(ProviderKind, Option<String>)> = ProviderKind::SUPPORTED
        .into_iter()
        .filter(|k| state.settings.provider(*k).enabled)
        .map(|k| (k, None))
        .chain(
            state
                .settings
                .acp_agents
                .iter()
                .filter(|a| a.enabled)
                .map(|a| (ProviderKind::Acp, Some(a.id.clone()))),
        )
        .filter(|p| !state.provider_locked(p.0, p.1.as_deref()))
        .collect();
    if usable.is_empty() {
        return None;
    }
    let tab = (state.picker_tab(), state.picker_tab_instance());
    let at = usable.iter().position(|p| *p == tab).unwrap_or(0) as isize;
    let n = usable.len() as isize;
    usable
        .get(((at + step) % n + n) as usize % usable.len())
        .cloned()
}

/// Ctrl+1..9 while the picker is open: the numbered current models of the shown provider.
pub(crate) fn numbered_model(state: &AppState, n: usize) -> Option<(ProviderKind, String)> {
    let kind = state.picker_tab();
    state
        .client
        .models_for(kind, state.picker_tab_instance().as_deref())
        .into_iter()
        .filter(|m| m.current)
        .nth(n.checked_sub(1)?)
        .map(|m| (kind, m.slug))
}

#[cfg(test)]
mod tests {
    #[test]
    fn stepping_walks_the_catalog_and_wraps() {
        let ids = ["low", "medium", "high", "ultrathink", "max"];
        let pick = |id: &str| id != "ultrathink";
        let step = |cur, dir| super::next_level(&ids, cur, dir, pick);
        assert_eq!(step(Some("low"), 1), Some("medium"));
        assert_eq!(step(Some("high"), 1), Some("max"));
        assert_eq!(step(Some("ultrathink"), 1), Some("max"));
        assert_eq!(step(Some("ultrathink"), -1), Some("high"));
        assert_eq!(step(Some("max"), 1), Some("low"));
        assert_eq!(step(Some("low"), -1), Some("max"));
        assert_eq!(step(None, 1), Some("low"));
    }

    use super::{PromptUltrathink, prompt_ultrathink, short_name, strip_ultrathink_prefix};

    #[test]
    fn the_trigger_drops_the_claude_prefix() {
        assert_eq!(short_name("Claude Opus 5.5"), "Opus 5.5");
        assert_eq!(short_name("gpt-5"), "gpt-5");
    }

    #[test]
    fn a_typed_ultrathink_is_a_prefix_or_a_body_mention() {
        assert_eq!(prompt_ultrathink("fix it"), PromptUltrathink::None);
        assert_eq!(
            prompt_ultrathink("Ultrathink:\nfix it"),
            PromptUltrathink::Prefix
        );
        assert_eq!(
            prompt_ultrathink("fix it, ultrathink about it"),
            PromptUltrathink::Body
        );
        assert_eq!(
            prompt_ultrathink("Ultrathink: also ultrathink here"),
            PromptUltrathink::Body
        );
        assert_eq!(strip_ultrathink_prefix("ULTRATHINK:  hi"), "hi");
        assert_eq!(strip_ultrathink_prefix("hi"), "hi");
    }
}
