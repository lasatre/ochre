//! T3's secret request card (`SecretRequestCard.tsx`): an agent's `request_secret` asks for a
//! value only the user has. Typed values go to Ochre's secret store, never into the thread.

use crate::broadcast::TextInput;
use ochre_core::{Item, ItemId, ItemKind, SecretStatus};
use ochre_i18n::{jsx, t};
use ochre_wire::threads::SecretAnswer;
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::view::{glyph, icon_action_tx};

pub(crate) fn input_key(item: &ItemId, field: &str) -> String {
    format!("{item}\0{field}")
}

/// The card while it waits, else one line saying how it ended. A thread's agent waits on its
/// card, so a thread shows at most one waiting card and its controls take plain keys.
pub(crate) fn render(item: &Item, state: &AppState, kit: &Kit) -> El {
    let ItemKind::SecretRequest {
        label,
        reason,
        url,
        placeholder,
        file,
        fields,
        status,
    } = &item.kind
    else {
        return el();
    };
    if *status != SecretStatus::Pending {
        let (icon, said) = match status {
            SecretStatus::Saved => (&icons::LOCK, t!("Saved securely and kept private")),
            SecretStatus::Declined => (&icons::SHIELD_OFF, t!("Declined")),
            _ => (&icons::SHIELD_OFF, t!("Request ended")),
        };
        return row()
            .key(item.id.to_string())
            .w_full()
            .gap(6.0)
            .center_y()
            .child(glyph(icon, 12.0, kit.c.icon_faint))
            .child(
                text(format!("{label} \u{b7} {said}"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
    }
    let id = item.id.clone();
    // One input for a single value, else one per field; `false` shows the typed value.
    let inputs: Vec<(String, String, String, bool)> = if fields.is_empty() {
        vec![(
            String::new(),
            label.clone(),
            placeholder
                .clone()
                .unwrap_or_else(|| t!("Paste the secret")),
            true,
        )]
    } else {
        fields
            .iter()
            .map(|f| {
                (
                    f.name.clone(),
                    f.label.clone(),
                    f.placeholder.clone().unwrap_or_default(),
                    f.secret,
                )
            })
            .collect()
    };
    let empty = TextEdit::default();
    let filled = inputs.iter().all(|(name, ..)| {
        state
            .secret_inputs
            .get(&input_key(&id, name))
            .is_some_and(|t| !t.text.trim().is_empty())
    });
    let busy = state.secret_busy.contains(&id.to_string());
    let mut body = col()
        .key(item.id.to_string())
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_base)
        .fill(kit.c.layer_01.alpha(0.7))
        .child(
            text(label.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        );
    if !reason.trim().is_empty() {
        body = body.child(
            text(reason.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    }
    if let Some(url) = url.clone() {
        let host = url
            .split("://")
            .nth(1)
            .and_then(|r| r.split(['/', '?', '#']).next())
            .unwrap_or(&url)
            .to_owned();
        let open = url.clone();
        body = body.child(
            col()
                .gap(4.0)
                .child(
                    row().child(
                        Button::new(t!("Open {host}", host = host.as_str()))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                state.open_host_url(&open, tx);
                            })
                            .build(kit)
                            .key("secret-open"),
                    ),
                )
                .child(text(url).font(kit.ty.mono).color(kit.c.text_faint)),
        );
    }
    for (name, field_label, field_placeholder, secret) in inputs {
        let key = input_key(&id, &name);
        let revealed = state.secret_revealed.contains(&key);
        let edit = state.secret_inputs.get(&key).unwrap_or(&empty);
        let (k1, k2) = (key.clone(), key.clone());
        let mut input = TextInput::new(edit)
            .label(field_label.clone())
            .placeholder(field_placeholder)
            .width(None)
            .on_edit(move |state: &mut AppState| {
                state.secret_inputs.entry(k1.clone()).or_default()
            });
        if secret {
            input = input.secure().revealed(revealed).trailing(icon_action_tx(
                if revealed {
                    &icons::EYE_OFF
                } else {
                    &icons::EYE
                },
                t!("Show {label}", label = field_label.as_str()),
                kit,
                move |state: &mut AppState, _| {
                    if !state.secret_revealed.remove(&k2) {
                        state.secret_revealed.insert(k2.clone());
                    }
                },
            ));
        }
        if !fields.is_empty() {
            body = body.child(
                text(field_label)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base),
            );
        }
        body = body.child(input.build(kit).key(format!("secret-input-{name}")));
    }
    if let Some(error) = state.secret_errors.get(&id.to_string()) {
        body = body.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    let (save_id, decline_id) = (id.clone(), id.clone());
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new(jsx!("Save securely"))
                    .disabled(!filled || busy)
                    .on_press(move |state: &mut AppState| state.save_secret(&save_id))
                    .build(kit)
                    .key("secret-save"),
            )
            .child(
                Button::new(jsx!("Decline"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(move |state: &mut AppState| state.decline_secret(&decline_id))
                    .build(kit)
                    .key("secret-decline"),
            ),
    );
    let privacy = match (*file, fields.is_empty()) {
        (false, _) => t!("Stored securely, never shown to the agent"),
        (true, true) => {
            t!("Kept out of chat, in a private file this agent's commands can read for 24 hours")
        }
        (true, false) => {
            t!("Kept out of chat, in private files this agent's commands can read for 24 hours")
        }
    };
    body.child(
        row()
            .gap(6.0)
            .center_y()
            .child(glyph(&icons::LOCK, 12.0, kit.c.icon_faint))
            .child(text(privacy).font(kit.ty.small).color(kit.c.text_muted)),
    )
}

impl AppState {
    /// The typed values leave the inputs at once, so nothing lingers on screen; they come back
    /// if saving fails (as T3's card).
    pub(crate) fn save_secret(&mut self, item_id: &ItemId) {
        let prefix = input_key(item_id, "");
        let taken: Vec<(String, TextEdit)> = self
            .secret_inputs
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let values: std::collections::BTreeMap<String, String> = taken
            .iter()
            .map(|(k, v)| (k[prefix.len()..].to_owned(), v.text.clone()))
            .collect();
        for (k, _) in &taken {
            self.secret_inputs.remove(k);
        }
        let answer = match values.get("") {
            Some(v) if values.len() == 1 => SecretAnswer::Save(v.clone()),
            _ => SecretAnswer::SaveFields(values),
        };
        self.answer_secret(item_id, answer, taken);
    }

    pub(crate) fn decline_secret(&mut self, item_id: &ItemId) {
        self.answer_secret(item_id, SecretAnswer::Decline, vec![]);
    }

    fn answer_secret(
        &mut self,
        item_id: &ItemId,
        answer: SecretAnswer,
        typed: Vec<(String, TextEdit)>,
    ) {
        let (client, id) = (self.client.clone(), item_id.clone());
        self.secret_busy.insert(id.to_string());
        self.secret_errors.remove(&id.to_string());
        self.spawn_message(async move {
            let result = client
                .answer_secret_request(&id, answer)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::SecretAnswered {
                item_id: id,
                result,
                typed,
            }
        });
    }
}
