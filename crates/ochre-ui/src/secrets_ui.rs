//! T3's Settings > Secrets (`SecretsSettings.tsx`, `SecretProviderDialog.tsx`): the 1Password
//! accounts a provider variable can read from. The page and everything behind it follow T3's
//! `secretProviders` feature flag (`OCHRE_FEATURE_FLAGS=secretProviders`).

use ochre_engine::secret_providers::{self, ONE_PASSWORD};
use ochre_i18n::{jsx, t};
use ochre_wire::secret_providers::SecretProvider;
use rune::{El, TextEdit, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, TextInput};

use crate::app::AppState;
use crate::icons;
use crate::settings_view::{plain_row, section};

pub(crate) struct Draft {
    id: Option<String>,
    name: TextEdit,
    account: TextEdit,
    name_error: Option<String>,
    account_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Secrets {
    draft: Option<Box<Draft>>,
    removing: Option<String>,
}

impl AppState {
    fn open_secret_provider(&mut self, existing: Option<(&str, &SecretProvider)>) {
        self.extra.secrets.draft = Some(Box::new(Draft {
            id: existing.map(|(id, _)| id.to_owned()),
            name: crate::app::seeded_edit(existing.map(|(_, p)| p.label.as_str())),
            account: crate::app::seeded_edit(existing.map(|(_, p)| p.account.as_str())),
            name_error: None,
            account_error: None,
        }));
    }

    fn save_secret_provider(&mut self) {
        let Some(draft) = self.extra.secrets.draft.as_mut() else {
            return;
        };
        let label = draft.name.text.trim().to_owned();
        let account = draft.account.text.trim().to_owned();
        draft.name_error = label.is_empty().then(|| t!("Enter a name."));
        draft.account_error = secret_providers::valid_account(&account).err();
        if draft.name_error.is_some() || draft.account_error.is_some() {
            return;
        }
        let id = draft.id.clone().unwrap_or_else(|| {
            let mut slug: String = label
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            slug = slug.trim_matches('-').to_owned();
            if !secret_providers::valid_id(&slug) {
                slug = "one-password".into();
            }
            let mut candidate = slug.clone();
            let mut n = 2;
            while self.settings.secret_providers.contains_key(&candidate) {
                candidate = format!("{slug}-{n}");
                n += 1;
            }
            candidate
        });
        self.settings.secret_providers.insert(
            id,
            SecretProvider {
                kind: ONE_PASSWORD.into(),
                label,
                account,
            },
        );
        secret_providers::forget_reads();
        self.extra.secrets.draft = None;
        self.save_settings();
    }
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let providers = &state.settings.secret_providers;
    let mut rows: Vec<El> = Vec::new();
    if providers.is_empty() {
        rows.push(plain_row(
            kit,
            &t!("No secret providers configured."),
            Some(&t!(
                "Add a 1Password account, then pick it as the source of a provider variable."
            )),
            el(),
        ));
    }
    for (id, provider) in providers {
        let kind = if provider.kind == ONE_PASSWORD {
            "1Password".to_owned()
        } else {
            t!(
                "Unsupported provider ({kind})",
                kind = provider.kind.as_str()
            )
        };
        let (edit_id, remove_id) = (id.clone(), id.clone());
        let action = |key: String, label: String, icon: &'static rune::Icon, danger: bool| {
            el().key(key)
                .role("button")
                .label(label.clone())
                .help(label)
                .focusable(true)
                .size(28.0, 28.0)
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .child(rune::icon(icon, 14.0).color(if danger {
                    kit.c.danger.fg
                } else {
                    kit.c.icon_muted
                }))
        };
        rows.push(plain_row(
            kit,
            &provider.label,
            Some(&format!("{kind} \u{b7} {}", provider.account)),
            row()
                .gap(4.0)
                .child(
                    action(
                        format!("secret-edit-{id}"),
                        jsx!("Edit"),
                        &icons::PENCIL,
                        false,
                    )
                    .on_press(move |state: &mut AppState| {
                        let found = state.settings.secret_providers.get(&edit_id).cloned();
                        state.open_secret_provider(found.as_ref().map(|p| (edit_id.as_str(), p)));
                    }),
                )
                .child(
                    action(
                        format!("secret-remove-{id}"),
                        jsx!("Remove"),
                        &icons::TRASH,
                        true,
                    )
                    .on_press(move |state: &mut AppState| {
                        state.extra.secrets.removing = Some(remove_id.clone());
                    }),
                ),
        ));
    }
    let add = Button::new(jsx!("Add provider"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(|state: &mut AppState| state.open_secret_provider(None))
        .build(kit)
        .key("secret-provider-add");
    rune::col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().justify_end().child(add))
        .child(section(kit, &t!("Secret providers"), "", rows))
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    draft_dialog(state, kit, overlays);
    remove_dialog(state, kit, overlays);
}

fn draft_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(draft) = state.extra.secrets.draft.as_deref() else {
        return;
    };
    let field = |label: String, input: El, error: Option<&String>, hint: Option<String>| {
        rune::col()
            .w_full()
            .gap(4.0)
            .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
            .child(input)
            .children(error.map(|e| {
                text(e.clone())
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap()
            }))
            .children(hint.map(|h| text(h).font(kit.ty.small).color(kit.c.text_muted).wrap()))
    };
    let body = rune::col()
        .w_full()
        .padding(16.0)
        .pt(0.0)
        .gap(12.0)
        .child(field(
            jsx!("Name"),
            TextInput::new(&draft.name)
                .label(t!("Name"))
                .placeholder(t!("Personal"))
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state.extra.secrets.draft.as_mut().expect("draft").name
                })
                .on_submit(|state: &mut AppState, _| state.save_secret_provider())
                .build(kit)
                .key("secret-provider-name"),
            draft.name_error.as_ref(),
            None,
        ))
        .child(field(
            jsx!("Account"),
            TextInput::new(&draft.account)
                .label(t!("Account"))
                .placeholder("my.1password.com")
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state.extra.secrets.draft.as_mut().expect("draft").account
                })
                .on_submit(|state: &mut AppState, _| state.save_secret_provider())
                .build(kit)
                .key("secret-provider-account"),
            draft.account_error.as_ref(),
            Some(jsx!(
                "The account shorthand, sign-in address without https://, or ID that op account list shows."
            )),
        ));
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.secrets.draft = None)
                .build(kit),
        )
        .child(
            Button::new(if draft.id.is_some() {
                t!("Save changes")
            } else {
                t!("Add provider")
            })
            .on_press(|state: &mut AppState| state.save_secret_provider())
            .build(kit)
            .key("secret-provider-save"),
        );
    let title = match draft
        .id
        .as_deref()
        .and_then(|id| state.settings.secret_providers.get(id))
    {
        Some(p) => t!("Edit {label}", label = p.label.as_str()),
        None => t!("Add a 1Password provider"),
    };
    Dialog::new("secret-provider", title)
        .description(t!(
            "Provider variables on this computer can read values from it by name. Values are read with the op CLI when a provider starts."
        ))
        .width(460.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.extra.secrets.draft = None)
        .child(body)
        .child(actions)
        .build(kit, overlays);
}

fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(id) = state.extra.secrets.removing.clone() else {
        return;
    };
    let label = state
        .settings
        .secret_providers
        .get(&id)
        .map(|p| p.label.clone())
        .unwrap_or_default();
    let uses: Vec<String> = state
        .settings
        .providers
        .iter()
        .flat_map(|(kind, p)| {
            let id = &id;
            p.sensitive_env
                .iter()
                .filter_map(move |(name, var)| match var {
                    ochre_wire::settings::SensitiveVar::Provider { provider, .. }
                        if provider == id =>
                    {
                        Some(format!("{} \u{b7} {name}", kind.label()))
                    }
                    _ => None,
                })
        })
        .collect();
    let description = if uses.is_empty() {
        t!(
            "Nothing reads from {label}. The secrets themselves are untouched.",
            label = label.as_str()
        )
    } else {
        format!(
            "{}\n{}",
            t!(
                "These read from {label} and will be unset. The secrets themselves are untouched.",
                label = label.as_str()
            ),
            uses.join("\n")
        )
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.secrets.removing = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Remove provider"))
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| {
                    if let Some(id) = state.extra.secrets.removing.take() {
                        state.settings.secret_providers.remove(&id);
                        for p in state.settings.providers.values_mut() {
                            p.sensitive_env.retain(|_, v| {
                                !matches!(v, ochre_wire::settings::SensitiveVar::Provider { provider, .. } if provider == &id)
                            });
                        }
                        secret_providers::forget_reads();
                        state.save_settings();
                    }
                })
                .build(kit)
                .key("secret-provider-remove-confirm"),
        );
    Dialog::new(
        "secret-provider-remove",
        t!("Remove {label}?", label = label.as_str()),
    )
    .description(description)
    .width(440.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.extra.secrets.removing = None)
    .child(actions)
    .build(kit, overlays);
}

/// The configured secret providers a variable can read from, when the feature is on.
pub(crate) fn providers_on(state: &AppState) -> Vec<(String, String)> {
    if !secret_providers::feature_enabled() {
        return Vec::new();
    }
    state
        .settings
        .secret_providers
        .iter()
        .map(|(id, p)| (id.clone(), p.label.clone()))
        .collect()
}
