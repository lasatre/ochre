//! T3's "Link pull request" dialog (`LinkPullRequestDialog.tsx`): a pull request URL, or its
//! number in the thread's own repository, attached to the open thread.

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::ThreadId;
use ochre_i18n::{jsx, t};
use ochre_wire::pr_watch::TargetInput;
use ochre_wire::pr_watch::parse_pull_request_url;
use rune::{Key, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::{AppState, Incoming};

pub(crate) struct LinkPr {
    thread: ThreadId,
    edit: TextEdit,
    dirty: bool,
    pending: bool,
    error: Option<String>,
}

/// What the typed reference means: a URL, a number, or nothing usable.
fn resolve(reference: &str) -> Option<TargetInput> {
    let reference = reference.trim();
    if reference.starts_with("http://") || reference.starts_with("https://") {
        parse_pull_request_url(reference)?;
        return Some(TargetInput {
            url: Some(reference.to_owned()),
            ..Default::default()
        });
    }
    let number = reference
        .trim_start_matches('#')
        .trim()
        .parse::<u64>()
        .ok()?;
    (number > 0).then(|| TargetInput {
        number: Some(number),
        ..Default::default()
    })
}

impl AppState {
    pub(crate) fn open_link_pr(&mut self, tx: &mut Tx) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        self.link_pr = Some(Box::new(LinkPr {
            thread,
            edit: TextEdit::default(),
            dirty: false,
            pending: false,
            error: None,
        }));
        tx.focus_when_shown("link-pr-input", true);
    }

    fn link_pr_submit(&mut self) {
        let Some(dialog) = self.link_pr.as_mut() else {
            return;
        };
        dialog.dirty = true;
        if dialog.pending {
            return;
        }
        let Some(input) = resolve(&dialog.edit.text) else {
            return;
        };
        dialog.pending = true;
        dialog.error = None;
        let (thread, client) = (dialog.thread.clone(), self.client.clone());
        self.spawn_message(async move {
            let result = async {
                let target = client
                    .call::<ochre_wire::method::PullRequestResolve>(
                        ochre_wire::pr_watch::ResolveParams {
                            thread_id: thread.clone(),
                            input,
                        },
                    )
                    .await
                    .map_err(|e| crate::client_calls::engine_text(&e))?;
                client
                    .call::<ochre_wire::method::PullRequestLink>(ochre_wire::pr_watch::LinkParams {
                        thread_id: thread,
                        targets: vec![target],
                    })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::client_calls::engine_text(&e))
            }
            .await;
            Incoming::LinkPrDone(result)
        });
    }

    pub(crate) fn link_pr_done(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.link_pr = None,
            Err(error) => {
                if let Some(dialog) = self.link_pr.as_mut() {
                    dialog.pending = false;
                    dialog.error = Some(error);
                }
            }
        }
    }
}

pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let Some(d) = &state.link_pr else {
        return;
    };
    let resolved = resolve(&d.edit.text);
    let validation = if !d.dirty {
        None
    } else if d.edit.text.trim().is_empty() {
        Some(t!("Paste a pull request URL or enter 123 / #123."))
    } else if resolved.is_none() {
        Some(t!("Use a pull request URL, 123, or #123."))
    } else {
        None
    };
    let input = TextInput::new(&d.edit)
        .label(t!("Pull request URL or #42"))
        .placeholder(t!("Pull request URL or #42"))
        .width(None)
        .on_edit(|state: &mut AppState| {
            &mut state
                .link_pr
                .get_or_insert_with(|| {
                    Box::new(LinkPr {
                        thread: ThreadId::new(),
                        edit: TextEdit::default(),
                        dirty: false,
                        pending: false,
                        error: None,
                    })
                })
                .edit
        })
        .on_change(|state: &mut AppState, _| {
            if let Some(d) = state.link_pr.as_mut() {
                d.dirty = true;
            }
        })
        .on_key(|state: &mut AppState, event, _| match event.key {
            Key::Enter => {
                state.link_pr_submit();
                true
            }
            _ => false,
        })
        .build(kit)
        .key("link-pr-input");
    let actions = row()
        .w_full()
        .pt(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .disabled(d.pending)
                .on_press(|state: &mut AppState| state.link_pr = None)
                .build(kit),
        )
        .child(
            Button::new(if d.pending {
                t!("Linking...")
            } else {
                t!("Link", context = "verb, button")
            })
            .disabled(d.pending || resolved.is_none())
            .on_press(|state: &mut AppState| state.link_pr_submit())
            .build(kit)
            .key("link-pr-submit"),
        );
    let mut body = col().w_full().padding(16.0).pt(0.0).gap(6.0).child(input);
    if let Some(message) = validation.or_else(|| d.error.clone()) {
        body = body.child(text(message).font(kit.ty.small).color(kit.c.danger.fg));
    }
    Dialog::new("link-pr", jsx!("Link pull request"))
        .description(jsx!(
            "Attach a pull request to this thread by its URL, or by its number for this thread's repository."
        ))
        .width(512.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| {
            if state.link_pr.as_ref().is_some_and(|d| !d.pending) {
                state.link_pr = None;
            }
        })
        .child(body.child(actions))
        .build(kit, overlays);
}
