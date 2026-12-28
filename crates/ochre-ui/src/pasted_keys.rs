//! API keys pasted in the composer (T3's `PastedSecretChips`, `pendingKeys` and
//! `AddSecretDialog`): they wait as chips beside the draft and are saved in private files on the
//! host, so a message carries a file's path and never the key.
//!
//! A waiting key lives only here, in memory: not in the draft (which is written to disk), its
//! undo steps, an event or a log. Nothing in this module has `Debug` for that reason.

use std::collections::{HashMap, HashSet};

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::{ItemId, ItemKind, SecretStatus, ThreadId};
use ochre_i18n::{jsx, t};
use ochre_wire::source_control::Cta;
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Placement};

use crate::app::AppState;
use crate::composer::{Pane, act};
use crate::icons;
use crate::layout::tap;
use crate::machines::for_here;
use crate::pasted_secret::{NameProblem, Secret, detect, detect_lines, name_problem};
use crate::view::{glyph, icon_action_tx};

/// T3's `maxLength` of the dialog's value.
const MAX_VALUE: usize = 4096;

/// A key that waits beside a draft.
#[derive(Clone, PartialEq)]
struct Waiting {
    id: u64,
    secret: Secret,
    /// The question whose answer it was pasted in; the reference goes there while it is open.
    answer: Option<String>,
}

/// Where references go: the draft as it was, and the place in it. A draft that changed since
/// gets them at its end.
#[derive(Clone)]
struct Place {
    draft: String,
    at: usize,
}

/// The popover over a chip.
struct Details {
    pane: Pane,
    owner: String,
    id: u64,
    name: TextEdit,
    revealed: bool,
    confirming: bool,
}

/// The "Add a secret" dialog.
struct Adding {
    pane: Pane,
    owner: String,
    place: Place,
    value: TextEdit,
    revealed: bool,
    name: TextEdit,
    /// The name follows the value until it is typed in.
    name_edited: bool,
}

#[derive(Default)]
pub(crate) struct PastedKeys {
    /// By the draft they were pasted in (`AppState::draft_key`).
    waiting: HashMap<String, Vec<Waiting>>,
    next_id: u64,
    saving: HashSet<String>,
    /// A save asked for while another of the same draft ran: it follows.
    queued: HashMap<String, Option<Place>>,
    details: Option<Details>,
    adding: Option<Adding>,
}

/// `name_edited`, `value` and `name` are the dialog's; the popover's is `name`.
fn details_mut(state: &mut AppState) -> &mut Details {
    state.keys.details.as_mut().expect("the popover is open")
}

fn adding_mut(state: &mut AppState) -> &mut Adding {
    state.keys.adding.as_mut().expect("the dialog is open")
}

/// The keys that wait beside one draft.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
pub(crate) struct Kept(Vec<Waiting>);

#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
impl PastedKeys {
    pub(crate) fn saves_for(&self, draft: &str) -> bool {
        self.saving.contains(draft)
    }

    /// Takes the keys beside a draft that goes to another machine, which saves them then.
    pub(crate) fn take(&mut self, draft: &str) -> Kept {
        self.details = None;
        self.adding = None;
        Kept(self.waiting.remove(draft).unwrap_or_default())
    }

    pub(crate) fn put(&mut self, draft: String, kept: Kept) {
        for mut key in kept.0 {
            self.next_id += 1;
            key.id = self.next_id;
            self.waiting.entry(draft.clone()).or_default().push(key);
        }
    }
}

impl AppState {
    /// The keys that wait beside the subject composer's draft.
    fn waiting_keys(&self) -> &[Waiting] {
        self.draft_key()
            .and_then(|owner| self.keys.waiting.get(&owner))
            .map_or(&[], Vec::as_slice)
    }

    /// The names the draft and an open answer already use.
    fn saved_key_names(&self) -> Vec<String> {
        let draft = crate::commands::serialize(&self.cs().edit);
        let answer = self
            .question_target()
            .and_then(|key| self.question_answers.get(&key));
        crate::pasted_secret::references(&draft)
            .into_iter()
            .chain(
                answer
                    .map(|edit| crate::pasted_secret::references(&edit.text))
                    .unwrap_or_default(),
            )
            .map(|(_, name)| name.to_owned())
            .collect()
    }

    /// The waiting keys whose name another key before them has.
    fn duplicate_keys(&self) -> HashSet<u64> {
        let mut seen: HashSet<String> = self.saved_key_names().into_iter().collect();
        self.waiting_keys()
            .iter()
            .filter(|key| !seen.insert(key.secret.name.clone()))
            .map(|key| key.id)
            .collect()
    }

    /// Ctrl+Shift+V: pastes without looking for keys.
    pub(crate) fn paste_as_is(&mut self, tx: &mut Tx) {
        let pane = self.subject_pane();
        let paste = for_here(move |state, content: rune::ClipboardContent, _| {
            state.as_pane(&pane, |state| state.paste_text(&content));
        });
        tx.read_clipboard(move |state: &mut AppState, content, tx| {
            paste(state, content.clone(), tx);
        });
    }

    fn paste_text(&mut self, content: &rune::ClipboardContent) {
        if content.text().is_empty() {
            self.composer_paste(content);
            return;
        }
        self.cs_mut().edit.insert(content.text());
        self.composer_changed();
    }

    /// Takes the keys out of a paste into the composer, or (`answer`) into a question's answer.
    /// `true` when nothing is left for the field to insert.
    pub(crate) fn paste_keys(
        &mut self,
        content: &rune::ClipboardContent,
        answer: bool,
        tx: &mut Tx,
    ) -> bool {
        if content.image().is_some() || !content.files().is_empty() {
            return false;
        }
        #[cfg(target_arch = "wasm32")]
        if !content.web_files().is_empty() {
            return false;
        }
        let Some((mut found, rest)) = detect_lines(content.text()) else {
            return false;
        };
        if found.len() == 1
            && rest.is_empty()
            && let Some(input) = self.fill_secret_card(&found[0].value)
        {
            tx.focus(input, false);
            return true;
        }
        let Some(owner) = self.draft_key() else {
            return false;
        };
        let answer = answer.then(|| self.question_target()).flatten();
        self.forget_keys_of_gone_threads();
        let keys = &mut *self.keys;
        let waiting = keys.waiting.entry(owner).or_default();
        for secret in found.drain(..) {
            keys.next_id += 1;
            waiting.push(Waiting {
                id: keys.next_id,
                secret,
                answer: answer.clone(),
            });
        }
        if let Some(question) = answer {
            if !rest.is_empty() {
                self.question_answers
                    .entry(question)
                    .or_default()
                    .insert(rest.trim());
            }
        } else if rest.len() >= crate::attachments::LARGE_PASTE {
            let name = crate::attachments::pasted_name(&self.cs().pending);
            self.attach_bytes(name, rest.into_bytes());
        } else {
            let edit = &mut self.cs_mut().edit;
            if !rest.is_empty() || edit.anchor != edit.focus {
                edit.insert(&rest);
            }
            self.composer_changed();
        }
        true
    }

    /// Puts a pasted key in the first empty hidden field of the thread's open secret card
    /// (T3's `fillPendingSecretRequest`); the user still chooses to save it. Returns the field.
    fn fill_secret_card(&mut self, value: &str) -> Option<String> {
        let (item, fields): (ItemId, Vec<(String, bool)>) = self
            .view()?
            .items
            .iter()
            .rev()
            .find_map(|i| match &i.kind {
                ItemKind::SecretRequest {
                    fields,
                    status: SecretStatus::Pending,
                    ..
                } => Some((
                    i.id.clone(),
                    if fields.is_empty() {
                        vec![(String::new(), true)]
                    } else {
                        fields.iter().map(|f| (f.name.clone(), f.secret)).collect()
                    },
                )),
                _ => None,
            })?;
        if self.secret_busy.contains(&item.to_string()) {
            return None;
        }
        for (name, secret) in fields {
            let edit = self
                .secret_inputs
                .entry(crate::secret_card::input_key(&item, &name))
                .or_default();
            if secret && edit.text.is_empty() {
                edit.replace_text(value);
                self.secret_errors.remove(&item.to_string());
                return Some(format!("secret-input-{name}"));
            }
        }
        None
    }

    fn forget_keys_of_gone_threads(&mut self) {
        let live: HashSet<String> = self
            .threads
            .iter()
            .map(|s| s.thread.id.to_string())
            .chain(self.side_chats.panes.keys().map(ThreadId::to_string))
            .chain(self.selected.iter().map(ThreadId::to_string))
            .collect();
        self.keys
            .waiting
            .retain(|owner, _| owner.starts_with("draft:") || live.contains(owner));
    }

    /// Says why a message or a stash has to wait, when keys wait beside the draft.
    pub(crate) fn keys_block_send(&mut self) -> bool {
        if self.waiting_keys().is_empty() {
            return false;
        }
        self.toast(
            t!("Secure or remove pending keys before sending."),
            None,
            false,
            Cta::None,
        );
        true
    }

    /// The same for the open question, when a key pasted in its answer still waits.
    pub(crate) fn keys_block_answer(&mut self) -> bool {
        let question = self.question_target();
        question.is_some()
            && self.waiting_keys().iter().any(|k| k.answer == question)
            && self.keys_block_send()
    }

    pub(crate) fn keys_block_stash(&mut self) -> bool {
        if self.waiting_keys().is_empty() {
            return false;
        }
        self.toast(
            t!("Secure or remove pending keys before stashing."),
            None,
            false,
            Cta::None,
        );
        true
    }

    fn remove_key(&mut self, id: u64) {
        if self.keys.details.as_ref().is_some_and(|d| d.id == id) {
            self.keys.details = None;
        }
        let Some(owner) = self.draft_key() else {
            return;
        };
        if let Some(waiting) = self.keys.waiting.get_mut(&owner) {
            waiting.retain(|key| key.id != id);
            if waiting.is_empty() {
                self.keys.waiting.remove(&owner);
            }
        }
    }

    fn open_key(&mut self, id: u64) {
        let (Some(owner), Some(key)) = (
            self.draft_key(),
            self.waiting_keys().iter().find(|key| key.id == id),
        ) else {
            return;
        };
        let mut name = TextEdit::default();
        name.replace_text(&key.secret.name);
        self.keys.details = Some(Details {
            pane: self.subject_pane(),
            owner,
            id,
            name,
            revealed: false,
            confirming: false,
        });
    }

    fn rename_problem(&self) -> Option<NameProblem> {
        let name = self.keys.details.as_ref()?.name.text.trim();
        let saved = self.saved_key_names();
        let taken = saved
            .iter()
            .map(String::as_str)
            .chain(self.waiting_keys().iter().map(|k| k.secret.name.as_str()));
        name_problem(name, taken)
    }

    fn rename_key(&mut self) {
        if self.rename_problem().is_some() {
            return;
        }
        let Some(details) = &self.keys.details else {
            return;
        };
        let (id, name) = (details.id, details.name.text.trim().to_owned());
        let owner = details.owner.clone();
        if let Some(key) = self
            .keys
            .waiting
            .get_mut(&owner)
            .and_then(|keys| keys.iter_mut().find(|key| key.id == id))
        {
            key.secret.name = name;
        }
    }

    /// "Paste as is": the user chose to send the key as text.
    fn paste_key_plain(&mut self, id: u64) {
        let Some(line) = self
            .waiting_keys()
            .iter()
            .find(|key| key.id == id)
            .map(|key| key.secret.text.clone())
        else {
            return;
        };
        self.remove_key(id);
        let edit = &mut self.cs_mut().edit;
        edit.set_caret(edit.text.len());
        if !edit.text.is_empty() && !edit.text.ends_with(char::is_whitespace) {
            edit.insert(" ");
        }
        edit.insert(&line);
        self.composer_changed();
    }

    /// "Replace existing": the other key of that name goes, saved or waiting.
    fn replace_key(&mut self, id: u64) {
        let Some(name) = self
            .waiting_keys()
            .iter()
            .find(|key| key.id == id)
            .map(|key| key.secret.name.clone())
        else {
            return;
        };
        let saved = self
            .cs()
            .edit
            .pills()
            .find(|(_, pill)| {
                crate::pasted_secret::references(pill)
                    .iter()
                    .any(|(_, n)| *n == name)
            })
            .map(|(range, _)| range);
        if let Some(range) = saved {
            let edit = &mut self.cs_mut().edit;
            edit.set_selection(range.start, range.end);
            edit.insert("");
            self.composer_changed();
        } else if let Some(other) = self
            .waiting_keys()
            .iter()
            .find(|key| key.secret.name == name && key.id != id)
            .map(|key| key.id)
        {
            self.remove_key(other);
        }
    }

    /// "Secure key" and "Secure all": saves the waiting keys and puts their references in the
    /// message.
    fn secure_keys(&mut self, place: Option<Place>) {
        let Some(owner) = self.draft_key() else {
            return;
        };
        if !self.duplicate_keys().is_empty() {
            return;
        }
        if self.keys.saving.contains(&owner) {
            self.keys.queued.insert(owner, place);
            return;
        }
        let waiting: Vec<(u64, String)> = self
            .waiting_keys()
            .iter()
            .map(|key| (key.id, key.secret.value.clone()))
            .collect();
        if waiting.is_empty() {
            return;
        }
        self.keys.details = None;
        self.keys.saving.insert(owner.clone());
        let (client, thread, pane) = (self.client.clone(), self.subject_id(), self.subject_pane());
        self.ask_then(
            async move {
                let mut saved = Vec::new();
                for (id, value) in waiting {
                    // What went wrong is not shown or kept: a failure could quote the key.
                    match client.store_pasted_secret(thread.as_ref(), &value).await {
                        Ok(file) => saved.push((id, file)),
                        Err(_) => return (saved, true),
                    }
                }
                (saved, false)
            },
            move |state, (saved, failed)| {
                state.as_pane(&pane, |state| {
                    state.keys_saved(&owner, saved, failed, place);
                });
            },
        );
    }

    fn keys_saved(
        &mut self,
        owner: &str,
        saved: Vec<(u64, String)>,
        failed: bool,
        place: Option<Place>,
    ) {
        self.keys.saving.remove(owner);
        let queued = self.keys.queued.remove(owner);
        // Another draft is open now: the keys go on waiting beside theirs.
        if self.draft_key().as_deref() != Some(owner) {
            return;
        }
        if failed {
            self.toast(
                t!("Could not secure all keys. Try again."),
                None,
                true,
                Cta::None,
            );
        }
        let taken = self.saved_key_names();
        let ready: Vec<(Waiting, String)> = saved
            .into_iter()
            .filter_map(|(id, file)| {
                let key = self.waiting_keys().iter().find(|key| key.id == id)?;
                (!taken.contains(&key.secret.name)).then(|| (key.clone(), file))
            })
            .collect();
        for (key, _) in &ready {
            self.remove_key(key.id);
        }
        let question = self.question_target();
        let (answers, message): (Vec<_>, Vec<_>) = ready
            .into_iter()
            .partition(|(key, _)| key.answer.is_some() && key.answer == question);
        for (key, file) in answers {
            let edit = self
                .question_answers
                .entry(key.answer.unwrap_or_default())
                .or_default();
            edit.set_caret(edit.text.len());
            if !edit.text.is_empty() && !edit.text.ends_with(char::is_whitespace) {
                edit.insert(" ");
            }
            edit.insert(&crate::pasted_secret::reference(&key.secret.name, &file));
        }
        if !message.is_empty() {
            let edit = &mut self.cs_mut().edit;
            let at = place
                .filter(|place| place.draft == edit.text)
                .map_or(edit.text.len(), |place| place.at);
            edit.set_caret(at);
            if !edit.text[..at].is_empty() && !edit.text[..at].ends_with(char::is_whitespace) {
                edit.insert(" ");
            }
            for (key, file) in message {
                edit.insert_pill(
                    crate::pasted_secret::reference(&key.secret.name, &file),
                    &key.secret.name,
                );
                edit.insert(" ");
            }
            self.composer_changed();
        }
        if let Some(place) = queued {
            self.secure_keys(place);
        }
    }

    /// `/secret` and the attach menu's "Secret…": opens the dialog; the reference will go where
    /// the caret is.
    pub(crate) fn open_add_secret(&mut self, tx: &mut Tx) {
        let Some(owner) = self.draft_key() else {
            return;
        };
        let edit = &self.cs().edit;
        self.keys.adding = Some(Adding {
            pane: self.subject_pane(),
            owner,
            place: Place {
                draft: edit.text.clone(),
                at: edit.anchor.min(edit.focus),
            },
            value: TextEdit::default(),
            revealed: false,
            name: TextEdit::default(),
            name_edited: false,
        });
        tx.focus("add-secret-value", false);
    }

    fn close_add_secret(&mut self) {
        self.keys.adding = None;
    }

    fn add_secret_problem(&self, adding: &Adding) -> Option<NameProblem> {
        let name = adding.name.text.trim();
        if name.is_empty() {
            return None;
        }
        let saved = self.saved_key_names();
        name_problem(
            name,
            saved
                .iter()
                .map(String::as_str)
                .chain(self.waiting_keys().iter().map(|k| k.secret.name.as_str())),
        )
    }

    fn can_add_secret(&self, adding: &Adding) -> bool {
        let value = adding.value.text.trim();
        !value.is_empty()
            && value.len() <= MAX_VALUE
            && !adding.name.text.trim().is_empty()
            && self.add_secret_problem(adding).is_none()
    }

    /// A key added on purpose is saved at once, with any that wait beside it.
    fn add_secret(&mut self) {
        let Some(adding) = self.keys.adding.take() else {
            return;
        };
        let pane = adding.pane.clone();
        self.as_pane(&pane, |state| {
            if state.draft_key().as_deref() != Some(adding.owner.as_str()) {
                return;
            }
            if !state.can_add_secret(&adding) {
                state.keys.adding = Some(adding);
                return;
            }
            let typed = adding.value.text.trim();
            // A pasted `NAME=value` line saves only the key.
            let value = detect(typed).map_or_else(|| typed.to_owned(), |s| s.value);
            let keys = &mut *state.keys;
            keys.next_id += 1;
            keys.waiting.entry(adding.owner).or_default().push(Waiting {
                id: keys.next_id,
                secret: Secret {
                    text: value.clone(),
                    value,
                    name: adding.name.text.trim().to_owned(),
                },
                answer: None,
            });
            state.secure_keys(Some(adding.place));
        });
    }
}

fn chip_key(state: &AppState, id: u64) -> String {
    state.ckey(&format!("pasted-key-{id}"))
}

/// The chips of the keys that wait beside a composer's draft.
pub(crate) fn chips(state: &AppState, kit: &Kit, pane: &Pane) -> Option<El> {
    let waiting = state.waiting_keys();
    if waiting.is_empty() {
        return None;
    }
    let duplicates = state.duplicate_keys();
    let mut line = row()
        .key(state.ckey("pasted-keys"))
        .w_full()
        .gap(6.0)
        .pb(4.0)
        .flex_wrap();
    for key in waiting {
        let (id, duplicate) = (key.id, duplicates.contains(&key.id));
        line = line.child(
            row()
                .key(chip_key(state, id))
                .role("button")
                .label(key.secret.name.clone())
                .focusable(true)
                .h(tap(24.0))
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(kit.radius.md)
                .border(
                    1.0,
                    if duplicate {
                        kit.c.warning.icon
                    } else {
                        kit.c.border_base
                    },
                )
                .hover(kit.c.hover)
                .on_press(act(pane, move |state: &mut AppState| state.open_key(id)))
                .child(glyph(
                    if duplicate {
                        &icons::ALERT
                    } else {
                        &icons::KEY_ROUND
                    },
                    13.0,
                    kit.c.warning.fg,
                ))
                .child(
                    text(key.secret.name.clone())
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .max_w(224.0)
                        .truncate(),
                )
                .child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint)),
        );
    }
    Some(line)
}

/// The composer footer's "Secure key" or "Secure all (2)".
pub(crate) fn secure_button(state: &AppState, kit: &Kit, pane: &Pane) -> Option<El> {
    let count = state.waiting_keys().len();
    if count == 0 {
        return None;
    }
    let saving = state
        .draft_key()
        .is_some_and(|owner| state.keys.saving.contains(&owner));
    Some(
        Button::new(if count == 1 {
            t!("Secure key")
        } else {
            t!("Secure all ({count})", count = count)
        })
        .control_size(ControlSize::Small)
        .disabled(saving || !state.duplicate_keys().is_empty())
        .on_press(act(pane, |state: &mut AppState| state.secure_keys(None)))
        .build(kit)
        .key(state.ckey("secure-keys")),
    )
}

pub(crate) fn privacy_note() -> String {
    t!("Kept out of chat, in a private file this agent's commands can read for 24 hours")
}

/// The popover of a chip and the "Add a secret" dialog.
pub(crate) fn overlays(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if let Some(details) = &state.keys.details {
        let _entered = state.entered(&details.pane);
        // Another draft is open now, or the key went: there is no chip to hang on.
        let key = state
            .waiting_keys()
            .iter()
            .find(|key| key.id == details.id)
            .filter(|_| state.draft_key().as_deref() == Some(details.owner.as_str()));
        if let Some(key) = key {
            let content = if details.confirming {
                confirm_plain(details, kit)
            } else {
                key_details(state, details, key, kit)
            };
            let close = |state: &mut AppState| state.keys.details = None;
            overlays.push(rune_kit::scrim("pasted-key-scrim", close));
            let surface = rune_kit::popover::raised(
                kit,
                col()
                    .key("pasted-key-details")
                    .label(key.secret.name.clone())
                    .w(320.0)
                    .padding(12.0)
                    .gap(8.0)
                    .child(content),
                kit.radius.lg,
            )
            .modal(true, close);
            overlays.push(rune_kit::popover::anchored(
                kit,
                surface,
                &chip_key(state, details.id),
                Placement::TopStart,
                4.0,
            ));
        }
    }
    add_dialog(state, kit, overlays);
}

fn confirm_plain(details: &Details, kit: &Kit) -> El {
    let (id, pane) = (details.id, details.pane.clone());
    col()
        .w_full()
        .gap(8.0)
        .child(
            text(jsx!(
                "The full key will appear in your draft and chat history if you send it."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_base)
            .wrap(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(4.0)
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|state: &mut AppState| details_mut(state).confirming = false)
                        .build(kit)
                        .key("pasted-key-keep"),
                )
                .child(
                    Button::new(jsx!("Paste as is"))
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(act(&pane, move |state: &mut AppState| {
                            state.paste_key_plain(id)
                        }))
                        .build(kit)
                        .key("pasted-key-plain-confirm"),
                ),
        )
}

fn key_details(state: &AppState, details: &Details, key: &Waiting, kit: &Kit) -> El {
    let (id, pane) = (details.id, &details.pane);
    let busy = state.keys.saving.contains(&details.owner);
    let (key_pane, name_pane) = (pane.clone(), pane.clone());
    let changed = details.name.text.trim() != key.secret.name;
    let mut name = row().w_full().gap(4.0).center_y().child(
        TextInput::new(&details.name)
            .label(t!("Key name"))
            .width(None)
            .disabled(busy)
            .on_edit(|state: &mut AppState| &mut details_mut(state).name)
            .on_submit(move |state: &mut AppState, _| {
                state.as_pane(&key_pane, AppState::rename_key);
            })
            .build(kit)
            .key("pasted-key-name")
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if changed {
        name = name.child(
            Button::new(jsx!("Rename"))
                .control_size(ControlSize::Small)
                .disabled(busy || state.rename_problem().is_some())
                .on_press(act(&name_pane, AppState::rename_key))
                .build(kit)
                .key("pasted-key-rename"),
        );
    }
    let value = &key.secret.value;
    let tail: String = {
        let chars: Vec<char> = value.chars().collect();
        chars[chars.len().saturating_sub(4)..].iter().collect()
    };
    let shown = if details.revealed {
        value.clone()
    } else {
        format!("•••• •••• {tail}")
    };
    let reveal = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(shown)
                .key("pasted-key-value")
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .wrap_anywhere()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            icon_action_tx(
                if details.revealed {
                    &icons::EYE_OFF
                } else {
                    &icons::EYE
                },
                t!("Show {label}", label = key.secret.name.as_str()),
                kit,
                |state: &mut AppState, _| details_mut(state).revealed ^= true,
            )
            .key("pasted-key-reveal"),
        );
    let duplicate = state.duplicate_keys().contains(&id).then(|| {
        row()
            .w_full()
            .gap(4.0)
            .center_y()
            .child(
                text(jsx!("Duplicate key name"))
                    .font(kit.ty.small)
                    .color(kit.c.warning.fg)
                    .grow(1.0),
            )
            .child(
                Button::new(jsx!("Replace existing"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(act(pane, move |state: &mut AppState| state.replace_key(id)))
                    .build(kit)
                    .key("pasted-key-replace"),
            )
    });
    col()
        .w_full()
        .gap(8.0)
        .child(name)
        .child(reveal)
        .children(duplicate)
        .child(
            text(privacy_note())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(
                    Button::new(jsx!("Remove"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(act(pane, move |state: &mut AppState| state.remove_key(id)))
                        .build(kit)
                        .key("pasted-key-remove"),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new(jsx!("Paste as is"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(|state: &mut AppState| details_mut(state).confirming = true)
                        .build(kit)
                        .key("pasted-key-plain"),
                ),
        )
}

fn add_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(adding) = &state.keys.adding else {
        return;
    };
    let _entered = state.entered(&adding.pane);
    let revealed = adding.revealed;
    let field = |label: String, input: El| {
        col()
            .w_full()
            .gap(6.0)
            .child(text(label).font(kit.ty.small_medium).color(kit.c.text_base))
            .child(input)
    };
    let value = TextInput::new(&adding.value)
        .label(jsx!("Value"))
        .placeholder(t!("Paste the secret"))
        .width(None)
        .secure()
        .revealed(revealed)
        .trailing(icon_action_tx(
            if revealed {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            t!("Show {label}", label = jsx!("Value")),
            kit,
            |state: &mut AppState, _| adding_mut(state).revealed ^= true,
        ))
        .on_edit(|state: &mut AppState| &mut adding_mut(state).value)
        .on_change(|state: &mut AppState, _| {
            let adding = adding_mut(state);
            if !adding.name_edited {
                let name = detect(&adding.value.text).map(|s| s.name);
                adding.name.replace_text(name.unwrap_or_default());
            }
        })
        .on_submit(|state: &mut AppState, _| state.add_secret())
        .build(kit)
        .key("add-secret-value");
    let name = TextInput::new(&adding.name)
        .label(jsx!("Name"))
        .placeholder("API_KEY".to_owned())
        .width(None)
        .on_edit(|state: &mut AppState| &mut adding_mut(state).name)
        .on_change(|state: &mut AppState, _| adding_mut(state).name_edited = true)
        .on_submit(|state: &mut AppState, _| state.add_secret())
        .build(kit)
        .key("add-secret-name");
    let problem = state.add_secret_problem(adding).map(|problem| {
        let (said, color) = match problem {
            NameProblem::Taken => (
                jsx!("This message already has a key with that name."),
                kit.c.warning.fg,
            ),
            NameProblem::Invalid => (
                jsx!("Use letters, digits and underscores, starting with a letter or underscore."),
                kit.c.text_muted,
            ),
        };
        text(said)
            .key("add-secret-problem")
            .font(kit.ty.small)
            .color(color)
            .wrap()
    });
    let actions = row()
        .w_full()
        .pt(4.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Ghost)
                .on_press(AppState::close_add_secret)
                .build(kit)
                .key("add-secret-cancel"),
        )
        .child(
            Button::new(jsx!("Add to message"))
                .disabled(!state.can_add_secret(adding))
                .on_press(AppState::add_secret)
                .build(kit)
                .key("add-secret-confirm"),
        );
    Dialog::new("add-secret", jsx!("Add a secret"))
        .description(privacy_note())
        .width(448.0)
        .fit()
        .open(true)
        .on_close(AppState::close_add_secret)
        .child(
            col()
                .w_full()
                .padding(16.0)
                .pt(0.0)
                .gap(12.0)
                .child(field(jsx!("Value"), value))
                .child(field(jsx!("Name"), name).children(problem))
                .child(actions),
        )
        .build(kit, overlays);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::pasted_secret::tests::made_up_keys;
    use rune::ClipboardContent;

    fn state() -> AppState {
        let mut state = crate::browser_ui::tests::state();
        state.selected = Some(ThreadId::from("thread-a"));
        state
    }

    fn paste(state: &mut AppState, text: &str) -> bool {
        state.paste_keys(&ClipboardContent::new(text), false, &mut Tx::default())
    }

    fn names(state: &AppState) -> Vec<String> {
        let keys = state.waiting_keys().iter();
        keys.map(|k| k.secret.name.clone()).collect()
    }

    fn file(n: u8) -> String {
        format!(
            "/home/me/.ochre/secrets/files/{}",
            format!("{n:02x}").repeat(16)
        )
    }

    #[test]
    fn every_kind_of_key_waits_as_a_chip_and_never_enters_the_draft() {
        for (key, name) in made_up_keys() {
            let mut state = state();
            state.cs_mut().edit.replace_text("use this ");
            assert!(paste(&mut state, &key), "{name}");
            assert_eq!(state.cs().edit.text, "use this ");
            assert_eq!(names(&state), [name]);
            let draft = state.memory.draft("thread-a");
            assert!(!draft.contains(&key), "{name}");
            // Nothing to undo: the key was never in the field.
            state.cs_mut().edit.undo();
            assert!(!state.cs().edit.text.contains(&key), "{name}");
        }
        let mut state = state();
        assert!(!paste(
            &mut state,
            "5724323f0c9d8b7a6e5f4d3c2b1a09f8e7d6c5b4"
        ));
    }

    #[test]
    fn the_other_lines_stay_and_a_send_or_a_stash_waits_for_the_keys() {
        let key = &made_up_keys()[7].0;
        let mut state = state();
        assert!(paste(
            &mut state,
            &format!("deploy with\nTOKEN={key}\nplease")
        ));
        assert_eq!(state.cs().edit.text, "deploy with\nplease");
        assert_eq!(names(&state), ["TOKEN"]);
        state.send_composer_as(false);
        assert_eq!(state.cs().edit.text, "deploy with\nplease");
        state.stash_key();
        assert!(state.memory.stash.is_empty());
        assert_eq!(state.toasts.len(), 2);
        // Another thread's draft has none of them.
        state.selected = Some(ThreadId::from("thread-b"));
        assert!(names(&state).is_empty());
    }

    #[test]
    fn saved_keys_become_references_and_duplicates_have_to_be_settled() {
        let keys = made_up_keys();
        let mut state = state();
        paste(&mut state, &format!("A={}\nA={}", keys[0].0, keys[7].0));
        let ids: Vec<u64> = state.waiting_keys().iter().map(|k| k.id).collect();
        assert_eq!(state.duplicate_keys(), HashSet::from([ids[1]]));
        state.secure_keys(None);
        assert!(state.keys.saving.is_empty(), "nothing is saved yet");
        state.open_key(ids[1]);
        details_mut(&mut state).name.replace_text("B C");
        assert_eq!(state.rename_problem(), Some(NameProblem::Invalid));
        details_mut(&mut state).name.replace_text("B");
        state.rename_key();
        assert_eq!(names(&state), ["A", "B"]);

        state.cs_mut().edit.replace_text("run it");
        let saved = vec![(ids[0], file(1)), (ids[1], file(2))];
        state.keys_saved("thread-a", saved, false, None);
        assert!(names(&state).is_empty());
        assert_eq!(state.cs().edit.text, "run it A B ");
        let sent = crate::commands::serialize(&state.cs().edit);
        assert!(sent.contains(&file(1)) && sent.contains(&file(2)));
        assert!(!sent.contains(&keys[0].0) && !sent.contains(&keys[7].0));

        // The same name again: replacing takes the saved reference out.
        paste(&mut state, &format!("A={}", keys[1].0));
        let id = state.waiting_keys()[0].id;
        assert!(state.duplicate_keys().contains(&id));
        state.replace_key(id);
        assert!(state.duplicate_keys().is_empty());
        assert!(!state.cs().edit.text.contains('A'));
    }

    #[test]
    fn a_failed_save_keeps_the_key_and_does_not_quote_it() {
        let key = &made_up_keys()[7].0;
        let mut state = state();
        paste(&mut state, key);
        state.keys_saved("thread-a", Vec::new(), true, None);
        assert_eq!(names(&state), ["GITHUB_TOKEN"]);
        let toast = &state.toasts[0];
        assert!(toast.error && toast.description.is_none() && !toast.title.contains(key));
    }

    #[test]
    fn only_paste_as_is_puts_a_key_in_the_draft() {
        let key = &made_up_keys()[7].0;
        let mut state = state();
        state.cs_mut().edit.replace_text("here:");
        paste(&mut state, &format!("export T={key}"));
        let id = state.waiting_keys()[0].id;
        state.paste_key_plain(id);
        assert_eq!(state.cs().edit.text, format!("here: export T={key}"));
        assert!(names(&state).is_empty());
        // Ctrl+Shift+V does not look for keys.
        state.cs_mut().edit.replace_text("");
        state.paste_text(&ClipboardContent::new(key.as_str()));
        assert!(state.cs().edit.text == *key && names(&state).is_empty());
    }

    #[test]
    fn the_dialog_names_a_key_from_its_value_and_keeps_its_place() {
        let mut state = state();
        state.cs_mut().edit.replace_text("log in with  now");
        state.cs_mut().edit.set_caret(12);
        state.open_add_secret(&mut Tx::default());
        assert!(!state.can_add_secret(state.keys.adding.as_ref().unwrap()));
        let adding = adding_mut(&mut state);
        adding.value.replace_text("hunter2");
        adding.name.replace_text("PASSWORD");
        let place = adding.place.clone();
        state.add_secret();
        assert!(state.keys.adding.is_none() && state.keys.saving.contains("thread-a"));
        let id = state.waiting_keys()[0].id;
        state.keys_saved("thread-a", vec![(id, file(3))], false, Some(place));
        assert_eq!(state.cs().edit.text, "log in with PASSWORD  now");
    }
}
