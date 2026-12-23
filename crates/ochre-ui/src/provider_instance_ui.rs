//! T3's provider instance card rows (`ProviderInstanceCard.tsx`) that Ochre's cards lacked: the
//! display name, the accent color, usage access, and the variables editor with its sensitive
//! values kept apart. Ochre runs one instance per agent; a second account of an agent is set
//! up with its config folder variable, as the card says.

use std::collections::BTreeMap;

use crate::broadcast::TextInput;
use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use ochre_wire::providers::provider_env_secret;
use ochre_wire::settings::SensitiveVar;
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, seeded_edit};
use crate::icons;
use crate::layout::tap;
use crate::settings_view::{owned_select, plain_row};

/// A few accents to pick from, then any `#rrggbb` typed.
const SWATCHES: [&str; 8] = [
    "#2563eb", "#7c3aed", "#db2777", "#dc2626", "#ea580c", "#ca8a04", "#16a34a", "#0891b2",
];

/// One variable row.
pub(crate) struct VarRow {
    name: TextEdit,
    value: TextEdit,
    sensitive: bool,
    /// The secret provider the value is read from, when sensitive.
    source: Option<String>,
    /// A sensitive value is saved (the name it was saved under).
    saved: Option<String>,
}

#[derive(Default)]
pub(crate) struct Instances {
    names: BTreeMap<ProviderKind, TextEdit>,
    accents: BTreeMap<ProviderKind, TextEdit>,
    vars: BTreeMap<ProviderKind, Vec<VarRow>>,
}

impl AppState {
    /// Starts the editors from the saved provider settings.
    pub(crate) fn sync_instances(&mut self) {
        let mut instances = Instances::default();
        for kind in ProviderKind::SUPPORTED {
            let p = self.settings.provider(kind);
            instances
                .names
                .insert(kind, seeded_edit(p.display_name.as_deref()));
            instances
                .accents
                .insert(kind, seeded_edit(p.accent.as_deref()));
            let mut rows: Vec<VarRow> = p
                .env
                .iter()
                .map(|(name, value)| VarRow {
                    name: seeded_edit(Some(name)),
                    value: seeded_edit(Some(value)),
                    sensitive: false,
                    source: None,
                    saved: None,
                })
                .collect();
            for (name, var) in &p.sensitive_env {
                rows.push(match var {
                    SensitiveVar::Local => VarRow {
                        name: seeded_edit(Some(name)),
                        value: TextEdit::default(),
                        sensitive: true,
                        source: None,
                        saved: Some(name.clone()),
                    },
                    SensitiveVar::Provider {
                        provider,
                        reference,
                    } => VarRow {
                        name: seeded_edit(Some(name)),
                        value: seeded_edit(Some(reference)),
                        sensitive: true,
                        source: Some(provider.clone()),
                        saved: Some(name.clone()),
                    },
                });
            }
            instances.vars.insert(kind, rows);
        }
        self.extra.instances = instances;
    }

    /// Writes the card's text fields into the provider's settings.
    fn commit_instance(&mut self, kind: ProviderKind) {
        let name = self
            .extra
            .instances
            .names
            .get(&kind)
            .map(|e| e.text.trim().to_owned())
            .unwrap_or_default();
        let accent = self
            .extra
            .instances
            .accents
            .get(&kind)
            .map(|e| e.text.trim().to_owned())
            .unwrap_or_default();
        let client = self.client.clone();
        let mut p = self.settings.provider(kind);
        p.display_name = (!name.is_empty()).then_some(name);
        p.accent = valid_accent(&accent);
        let rows = self.extra.instances.vars.entry(kind).or_default();
        let mut env = BTreeMap::new();
        let mut sensitive = BTreeMap::new();
        let mut keep: Vec<String> = Vec::new();
        let mut ops: Vec<crate::client_calls::SecretOp> = Vec::new();
        for row in rows.iter_mut() {
            let name = row.name.text.trim().to_owned();
            if name.is_empty() {
                continue;
            }
            let value = row.value.text.trim().to_owned();
            if !row.sensitive {
                env.insert(name, row.value.text.trim_end().to_owned());
                continue;
            }
            match &row.source {
                Some(provider) => {
                    sensitive.insert(
                        name.clone(),
                        SensitiveVar::Provider {
                            provider: provider.clone(),
                            reference: value,
                        },
                    );
                }
                None => {
                    let secret = provider_env_secret(kind, &name);
                    if !value.is_empty() {
                        ops.push(crate::client_calls::SecretOp::Set(
                            secret.clone(),
                            row.value.text.clone(),
                        ));
                        row.value.replace_text("");
                    } else if let Some(old) = row.saved.as_ref().filter(|old| **old != name) {
                        // A saved value follows its variable's new name.
                        let from = provider_env_secret(kind, old);
                        ops.push(crate::client_calls::SecretOp::Copy(from, secret.clone()));
                    } else if row.saved.is_none() {
                        continue;
                    }
                    row.saved = Some(name.clone());
                    sensitive.insert(name.clone(), SensitiveVar::Local);
                    keep.push(secret);
                }
            }
        }
        // Local secrets the variables no longer have go.
        for old in p.sensitive_env.keys() {
            let secret = provider_env_secret(kind, old);
            if matches!(p.sensitive_env.get(old), Some(SensitiveVar::Local))
                && !keep.contains(&secret)
            {
                ops.push(crate::client_calls::SecretOp::Remove(secret));
            }
        }
        if !ops.is_empty() {
            self.ask_then(
                async move {
                    let _ = crate::client_calls::secrets(&client, ops).await;
                },
                |_, ()| {},
            );
        }
        p.env = env;
        p.sensitive_env = sensitive;
        if p == ochre_wire::settings::ProviderSettings::default_for(kind) {
            self.settings.providers.remove(&kind);
        } else {
            self.settings.providers.insert(kind, p);
        }
        self.save_settings();
    }
}

/// `#rrggbb`, lowercased; anything else is no accent.
fn valid_accent(text: &str) -> Option<String> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_lowercase()))
}

/// The accent a provider card draws, when it has one.
pub(crate) fn accent(state: &AppState, kind: ProviderKind) -> Option<rune::Color> {
    state
        .settings
        .provider(kind)
        .accent
        .map(|hex| crate::theme::color(&hex))
}

/// The provider's name as the user set it, else the agent's own.
pub(crate) fn display_name(state: &AppState, kind: ProviderKind) -> String {
    state
        .settings
        .providers
        .get(&kind)
        .and_then(|p| p.display_name.clone())
        .unwrap_or_else(|| kind.label().to_owned())
}

/// The display name, accent and usage access rows of a card.
pub(crate) fn rows(state: &AppState, kit: &Kit, kind: ProviderKind) -> Vec<El> {
    let fallback = TextEdit::default();
    let ui = &state.extra.instances;
    let name = TextInput::new(ui.names.get(&kind).unwrap_or(&fallback))
        .label(t!("Display name"))
        .placeholder(kind.label())
        .width(Some(240.0))
        .on_edit(move |state: &mut AppState| state.extra.instances.names.entry(kind).or_default())
        .on_change(move |state: &mut AppState, _| state.commit_instance(kind))
        .build(kit)
        .key(format!("provider-display-name-{kind:?}"));
    let current = state.settings.provider(kind).accent.unwrap_or_default();
    let mut swatches = row().gap(6.0).center_y().wrap();
    for hex in SWATCHES {
        let selected = current == hex;
        swatches = swatches.child(
            el().key(format!("provider-accent-{kind:?}-{hex}"))
                .role("button")
                .label(hex)
                .focusable(true)
                .size(18.0, 18.0)
                .radius(9.0)
                .fill(crate::theme::color(hex))
                .border(
                    if selected { 2.0 } else { 1.0 },
                    if selected {
                        kit.c.text_base
                    } else {
                        kit.c.border_strong
                    },
                )
                .on_press(move |state: &mut AppState| {
                    state
                        .extra
                        .instances
                        .accents
                        .entry(kind)
                        .or_default()
                        .replace_text(hex);
                    state.commit_instance(kind);
                }),
        );
    }
    if !current.is_empty() {
        swatches = swatches.child(
            Button::new(t!("Reset to default"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |state: &mut AppState| {
                    state
                        .extra
                        .instances
                        .accents
                        .entry(kind)
                        .or_default()
                        .replace_text("");
                    state.commit_instance(kind);
                })
                .build(kit),
        );
    }
    let mut out = vec![
        plain_row(kit, &t!("Display name"), None, name),
        plain_row(kit, &jsx!("Accent color"), None, swatches),
    ];
    if let Some(usage) = usage_provider(kind) {
        let allowed = state
            .settings
            .usage_access
            .get(usage.key())
            .map(String::as_str)
            == Some("allowed");
        out.push(plain_row(
            kit,
            &t!("Usage access"),
            Some(&t!(
                "Let Ochre read {provider}'s own usage files and limits.",
                provider = kind.label()
            )),
            crate::settings_view::switch_row(
                &t!("Usage access for {provider}", provider = kind.label()),
                allowed,
                move |state: &mut AppState| {
                    let key = usage.key().to_owned();
                    let next = if allowed { "denied" } else { "allowed" };
                    state.settings.usage_access.insert(key, next.to_owned());
                    state.save_settings();
                },
            )
            .build(kit),
        ));
    }
    out
}

fn usage_provider(kind: ProviderKind) -> Option<ochre_wire::usage::Provider> {
    use ochre_wire::usage::Provider;
    Some(match kind {
        ProviderKind::ClaudeCode => Provider::Claude,
        ProviderKind::Codex => Provider::Codex,
        ProviderKind::OpenCode => Provider::Opencode,
        ProviderKind::Grok => Provider::Grok,
        ProviderKind::Pi => Provider::Pi,
        ProviderKind::Muse => Provider::Muse,
        _ => return None,
    })
}

/// T3's "Variables" row: names and values, each plain or sensitive.
pub(crate) fn variables(state: &AppState, kit: &Kit, kind: ProviderKind) -> El {
    let ui = &state.extra.instances;
    let providers = crate::secrets_ui::providers_on(state);
    let mut list = col().w_full().px(16.0).pb(12.0).gap(8.0);
    for (index, var) in ui.vars.get(&kind).into_iter().flatten().enumerate() {
        let key = |what: &str| format!("var-{kind:?}-{index}-{what}");
        let name = TextInput::new(&var.name)
            .label(t!("Environment variable name {number}", number = index + 1))
            .placeholder("KEY")
            .width(Some(190.0))
            .on_edit(move |state: &mut AppState| {
                &mut state.extra.instances.vars.get_mut(&kind).expect("rows")[index].name
            })
            .on_change(move |state: &mut AppState, _| state.commit_instance(kind))
            .build(kit)
            .key(key("name"));
        let placeholder = match (&var.source, var.saved.is_some(), var.sensitive) {
            (Some(_), _, _) => "op://vault/item/field".to_owned(),
            (None, true, true) => t!("Saved. Enter a new value to replace it."),
            _ => t!(
                "value",
                context = "placeholder for an environment variable value"
            ),
        };
        let mut value = TextInput::new(&var.value)
            .label(t!(
                "Environment variable value {number}",
                number = index + 1
            ))
            .placeholder(placeholder)
            .width(Some(250.0))
            .on_edit(move |state: &mut AppState| {
                &mut state.extra.instances.vars.get_mut(&kind).expect("rows")[index].value
            })
            .on_change(move |state: &mut AppState, _| state.commit_instance(kind));
        if var.sensitive && var.source.is_none() {
            value = value.secure();
        }
        let lock = el()
            .key(key("sensitive"))
            .role("button")
            .label(t!(
                "Mark environment variable {name} as sensitive",
                name = var.name.text.as_str()
            ))
            .help(if var.sensitive {
                t!("Sensitive, stored separately")
            } else {
                t!("Plain text")
            })
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                if let Some(row) = state
                    .extra
                    .instances
                    .vars
                    .get_mut(&kind)
                    .and_then(|rows| rows.get_mut(index))
                {
                    row.sensitive = !row.sensitive;
                    row.source = None;
                }
                state.commit_instance(kind);
            })
            .child(rune::icon(&icons::LOCK, 13.0).color(if var.sensitive {
                kit.c.icon_muted
            } else {
                kit.c.icon_faint
            }));
        let remove = el()
            .key(key("remove"))
            .role("button")
            .label(t!(
                "Remove environment variable {name}",
                name = var.name.text.as_str()
            ))
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                if let Some(rows) = state.extra.instances.vars.get_mut(&kind)
                    && index < rows.len()
                {
                    rows.remove(index);
                }
                state.commit_instance(kind);
            })
            .child(rune::icon(&icons::CLOSE, 13.0).color(kit.c.icon_muted));
        let mut line = row()
            .gap(6.0)
            .center_y()
            .wrap()
            .child(name)
            .child(value.build(kit).key(key("value")));
        if var.sensitive && !providers.is_empty() {
            let mut items = vec![("local".to_owned(), t!("Local", context = "secret source"))];
            items.extend(
                providers
                    .iter()
                    .map(|(id, label)| (id.clone(), label.clone())),
            );
            line = line.child(owned_select(
                kit,
                SOURCE_KEYS[index.min(SOURCE_KEYS.len() - 1)],
                &t!("Source"),
                items,
                var.source.clone().unwrap_or_else(|| "local".into()),
                move |state, id| {
                    if let Some(row) = state
                        .extra
                        .instances
                        .vars
                        .get_mut(&kind)
                        .and_then(|rows| rows.get_mut(index))
                    {
                        row.source = (id != "local").then(|| id.to_owned());
                        row.value.replace_text("");
                    }
                    state.commit_instance(kind);
                },
            ));
        }
        list = list.child(line.child(lock).child(remove));
    }
    list = list.child(
        text(if ui
            .vars
            .get(&kind)
            .is_some_and(|rows| rows.iter().any(|r| r.saved.is_some()))
        {
            t!(
                "Sensitive values are stored separately and never returned to the app. Enter a new value to rename a saved one or make it plain text."
            )
        } else {
            t!("Sensitive values are stored separately and never returned to the app.")
        })
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .wrap(),
    );
    col()
        .w_full()
        .child(plain_row(
            kit,
            &t!("Variables"),
            Some(&t!(
                "API keys, base URLs, and other per-instance CLI settings."
            )),
            Button::new(jsx!("Add variable"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| {
                    state
                        .extra
                        .instances
                        .vars
                        .entry(kind)
                        .or_default()
                        .push(VarRow {
                            name: TextEdit::default(),
                            value: TextEdit::default(),
                            sensitive: true,
                            source: None,
                            saved: None,
                        });
                })
                .build(kit)
                .key(format!("var-add-{kind:?}")),
        ))
        .child(list)
}

const SOURCE_KEYS: [&str; 8] = [
    "var-source-0",
    "var-source-1",
    "var-source-2",
    "var-source-3",
    "var-source-4",
    "var-source-5",
    "var-source-6",
    "var-source-7",
];
