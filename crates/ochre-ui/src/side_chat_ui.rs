//! T3's side chats beside a thread (`useSideChat`, `SideThreadPane`, the right panel's "Side
//! chat" surface, `/side` and `/btw`): a thread forked to ask questions while the main one keeps
//! working, shown as a tab of the main thread's right panel with its own timeline and composer.

use std::collections::HashMap;

use ochre_core::{RequestDecision, RequestKind, Thread, ThreadActivity, ThreadId};
use ochre_engine::ThreadView;
use rune::{El, Key, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, TextArea};

use crate::app::{AppState, Incoming};
use crate::attachments::Pending;
use crate::files::Tab;
use crate::icons;
use crate::view::{glyph, non_empty_title};

pub(crate) const DEFAULT_TITLE: &str = "Side chat";
const COULD_NOT_START: &str = "Could not start a side chat.";
const NO_LONGER_AVAILABLE: &str = "The side chat is no longer available.";
const COULD_NOT_SEND: &str = "Could not send the side chat message.";
/// Why a draft, which has no thread to fork, offers no side chat.
pub(crate) const STARTS_AFTER_FIRST_MESSAGE: &str = "Side chats start after the first message.";
const AFTER_FIRST_MESSAGE: &str = "Available after the first message.";
pub(crate) const LAUNCHER_DESCRIPTION: &str =
    "Ask a side question while this thread keeps working.";

/// T3's `parseSideChatCommand`: `/side [prompt]` or `/btw [prompt]` as the whole message. The
/// prompt, which may be empty.
pub(crate) fn parse_command(text: &str) -> Option<String> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let name_len = ["side", "btw"].iter().find_map(|name| {
        let head = rest.get(..name.len())?;
        head.eq_ignore_ascii_case(name).then_some(name.len())
    })?;
    let after = &rest[name_len..];
    match after.chars().next() {
        None => Some(String::new()),
        Some(c) if c.is_whitespace() => Some(after.trim().to_owned()),
        Some(_) => None,
    }
}

/// Why `thread` cannot start a side chat, in T3's order (`sideChatDisabledReason`); no thread is
/// a draft. T3's other reasons (an environment still loading or too old, a worktree still being
/// set up) do not arise: Ochre's engine is in-process and a thread's folder exists once it does.
pub(crate) fn disabled_reason(thread: Option<&Thread>) -> Option<&'static str> {
    let Some(thread) = thread else {
        return Some(STARTS_AFTER_FIRST_MESSAGE);
    };
    if thread.side_chat.is_some() {
        Some("Side chats cannot start side chats.")
    } else if thread.delegated_from.is_some() || thread.provider_subagent.is_some() {
        Some("Subagent threads cannot start side chats.")
    } else {
        None
    }
}

/// What a side chat tab's dot says (T3's `sideChatTabState`).
pub(crate) fn tab_state(view: &ThreadView) -> Option<&'static str> {
    let waiting = |wanted: fn(&RequestKind) -> bool| {
        view.requests
            .iter()
            .any(|r| r.decision.is_none() && wanted(&r.kind))
    };
    if waiting(|k| matches!(k, RequestKind::ToolApproval { .. })) {
        Some("needs approval")
    } else if waiting(|k| matches!(k, RequestKind::Questions { .. })) {
        Some("needs input")
    } else if view.summary.activity != ThreadActivity::Idle {
        Some("running")
    } else {
        None
    }
}

/// One open side chat: its thread as last read.
pub(crate) struct Pane {
    pub(crate) view: Option<ThreadView>,
}

#[derive(Default)]
pub(crate) struct SideChats {
    pub(crate) panes: HashMap<ThreadId, Pane>,
    composers: HashMap<ThreadId, TextEdit>,
    errors: HashMap<ThreadId, String>,
    /// One start at a time (T3's `pendingRef`).
    starting: bool,
    delete_confirm: Option<ThreadId>,
    deleting: bool,
}

impl AppState {
    /// Why the open thread cannot start a side chat.
    pub(crate) fn side_chat_reason(&self) -> Option<&'static str> {
        disabled_reason(self.thread.as_ref().map(|t| &t.summary.thread))
    }

    /// The slash menu's `/side` and `/btw` rows: listed where side chats are offered, with the
    /// reason that stops them in place of their description.
    pub(crate) fn side_chat_menu(&self) -> Option<Option<&'static str>> {
        let thread = &self.thread.as_ref()?.summary.thread;
        disabled_reason(Some(thread)).is_none().then_some(None)
    }

    /// Forks the open thread into a side chat, sends `message` there with the composer's model
    /// and shows the tab. `restore` is the composer's content to put back if it does not start.
    pub(crate) fn start_side_chat(
        &mut self,
        message: Option<String>,
        restore: Option<(String, Vec<Pending>)>,
    ) -> bool {
        let Some(parent) = self.selected.clone() else {
            return false;
        };
        if self.side_chat_reason().is_some() || self.side_chats.starting {
            return false;
        }
        self.side_chats.starting = true;
        let model = self.picker_model_value();
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let said = |error: String, fallback: &str| {
                if error.trim().is_empty() {
                    fallback.to_owned()
                } else {
                    error
                }
            };
            let result = async {
                let id = ochre
                    .start_side_chat(&parent, None, model.as_deref())
                    .await
                    .map_err(|e| said(e.to_string(), COULD_NOT_START))?;
                // A side chat that did not get its message is thrown away; one that did stays.
                if ochre.read_thread(&id).is_none() {
                    let _ = ochre.delete_thread_if_unused(&id).await;
                    return Err(NO_LONGER_AVAILABLE.to_owned());
                }
                if let Some(text) = message
                    && let Err(error) = ochre.send(&id, &text).await
                {
                    let _ = ochre.delete_thread_if_unused(&id).await;
                    return Err(said(error.to_string(), COULD_NOT_SEND));
                }
                Ok(id)
            }
            .await;
            Incoming::SideChatStarted {
                parent,
                result,
                restore,
            }
        });
        true
    }

    pub(crate) fn side_chat_started(
        &mut self,
        parent: ThreadId,
        result: Result<ThreadId, String>,
        restore: Option<(String, Vec<Pending>)>,
        tx: &mut Tx,
    ) {
        self.side_chats.starting = false;
        match result {
            Ok(id) => {
                self.error = None;
                if self.selected.as_ref() == Some(&parent) {
                    self.open_side_tab(id, tx);
                }
            }
            Err(error) => {
                if let Some((prompt, pending)) = restore {
                    if self.composer.text.is_empty() {
                        crate::commands::restore(&mut self.composer, &prompt);
                    }
                    if self.pending.is_empty() {
                        self.pending = pending;
                    }
                }
                self.error = Some(error);
            }
        }
    }

    /// `/side [prompt]` as the composer's message: the content leaves the composer as it does
    /// for any send, and comes back if the side chat does not start.
    pub(crate) fn send_side_command(&mut self, prompt: String) {
        if let Some(reason) = self.side_chat_reason() {
            self.toast(
                "Side chat not started",
                Some(reason.to_owned()),
                false,
                ochre_engine::source_control::Cta::None,
            );
            return;
        }
        if self.side_chats.starting {
            return;
        }
        let typed = crate::commands::serialize(&self.composer);
        let pending = std::mem::take(&mut self.pending);
        let message = crate::attachments::message_with(&prompt, &pending);
        let message = (!message.trim().is_empty()).then_some(message);
        self.composer.replace_text("");
        self.composer_changed();
        self.error = None;
        self.start_side_chat(message, Some((typed, pending)));
    }

    /// Shows a side chat as a tab of the open thread's right panel.
    pub(crate) fn open_side_tab(&mut self, id: ThreadId, tx: &mut Tx) {
        let view = self.ochre.read_thread(&id);
        self.side_chats.panes.insert(id.clone(), Pane { view });
        self.show_tab(Tab::Side(id.clone()));
        tx.focus_when_shown(composer_key(&id), false);
    }

    /// Reads every open side chat again after the engine changed.
    pub(crate) fn refresh_side_chats(&mut self) {
        for (id, pane) in &mut self.side_chats.panes {
            pane.view = self.ochre.read_thread(id);
            if let Some(view) = &pane.view {
                self.streaming.retain(|item_id, stream| {
                    stream.thread_id != *id || !view.items.iter().any(|item| &item.id == item_id)
                });
            }
        }
    }

    /// A closed tab lets go of its side chat; one that never ran is deleted with it
    /// (`useRightPanelSurfaceClose`).
    pub(crate) fn close_side_tab(&mut self, id: ThreadId) {
        self.side_chats.panes.remove(&id);
        self.side_chats.composers.remove(&id);
        self.side_chats.errors.remove(&id);
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            match ochre.delete_thread_if_unused(&id).await {
                Ok(true) => Incoming::SideChatDiscarded(id),
                _ => Incoming::Done,
            }
        });
    }

    /// Lets go of every side chat tab (the panel is closing or moving to another thread).
    pub(crate) fn release_side_tabs(&mut self) {
        let ids: Vec<ThreadId> = self
            .files
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Side(id) => Some(id.clone()),
                _ => None,
            })
            .collect();
        for id in ids {
            self.close_side_tab(id);
        }
    }

    /// A deleted side chat cannot come back with "Reopen closed tab".
    pub(crate) fn side_chat_discarded(&mut self, id: &ThreadId) {
        self.files
            .closed
            .retain(|tab| !matches!(tab, Tab::Side(closed) if closed == id));
    }

    /// The tab is `Reopen closed tab`'s to show again, if the side chat still exists.
    pub(crate) fn reopen_side_tab(&mut self, id: ThreadId, tx: &mut Tx) -> bool {
        if self.ochre.read_thread(&id).is_none() {
            return false;
        }
        self.open_side_tab(id, tx);
        true
    }

    /// "Add to chat": the side chat joins the main thread's next message as a context chip, at
    /// the end of the draft rather than the caret, once.
    fn add_side_to_chat(&mut self, id: &ThreadId) {
        let Some(view) = self.side_chats.panes.get(id).and_then(|p| p.view.as_ref()) else {
            return;
        };
        if !has_user_message(view) {
            return;
        }
        let context =
            crate::review::ThreadContext::new(id.as_str(), &non_empty_title(&view.summary));
        let element = context.element();
        if self
            .composer
            .pills()
            .any(|(_, existing)| existing == element)
        {
            return;
        }
        self.insert_chip(element, &context.label(), false);
    }

    fn request_delete_side(&mut self, id: ThreadId) {
        self.side_chats.delete_confirm = Some(id);
    }

    fn delete_side_chat(&mut self, id: ThreadId) {
        self.side_chats.delete_confirm = None;
        if self.side_chats.deleting {
            return;
        }
        self.side_chats.deleting = true;
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let result = ochre.delete_thread(&id).await.map_err(|e| e.to_string());
            Incoming::SideChatDeleted { id, result }
        });
    }

    pub(crate) fn side_chat_deleted(&mut self, id: ThreadId, result: Result<(), String>) {
        self.side_chats.deleting = false;
        match result {
            Ok(()) => {
                self.side_chats.panes.remove(&id);
                self.side_chats.composers.remove(&id);
                self.side_chats.errors.remove(&id);
                self.side_chat_discarded(&id);
                if let Some(at) = self
                    .files
                    .tabs
                    .iter()
                    .position(|tab| matches!(tab, Tab::Side(open) if *open == id))
                {
                    self.files.tabs.remove(at);
                    self.files.active = self
                        .files
                        .active
                        .min(self.files.tabs.len().saturating_sub(1));
                }
            }
            Err(error) => {
                self.toast(
                    "Could not delete the side chat",
                    (!error.trim().is_empty()).then_some(error),
                    true,
                    ochre_engine::source_control::Cta::None,
                );
            }
        }
    }

    pub(crate) fn side_chat_failed(&mut self, id: ThreadId, error: String) {
        self.side_chats.errors.insert(id, error);
    }

    fn send_side(&mut self, id: &ThreadId) {
        let edit = self.side_chats.composers.entry(id.clone()).or_default();
        let typed = edit.text.trim().to_owned();
        if typed.is_empty() {
            return;
        }
        edit.replace_text("");
        self.side_chats.errors.remove(id);
        let pending = self
            .side_chats
            .panes
            .get(id)
            .and_then(|p| p.view.as_ref())
            .and_then(|view| {
                view.requests.iter().find_map(|r| {
                    (r.decision.is_none() && matches!(r.kind, RequestKind::ToolApproval { .. }))
                        .then(|| r.id.clone())
                })
            });
        // As in the main composer, a message typed while an approval waits declines it.
        if let Some(request) = pending {
            self.respond(
                request,
                RequestDecision::Deny {
                    message: Some(typed),
                },
            );
            return;
        }
        let ochre = self.ochre.clone();
        let id = id.clone();
        self.spawn_message(async move {
            match ochre.send(&id, &typed).await {
                Ok(_) => Incoming::Done,
                Err(error) => Incoming::SideChatFailed {
                    id,
                    error: error.to_string(),
                },
            }
        });
    }

    fn interrupt_side(&mut self, id: &ThreadId) {
        let ochre = self.ochre.clone();
        let id = id.clone();
        self.spawn_unit(async move { ochre.interrupt(&id).await.map_err(|e| e.to_string()) });
    }

    fn close_side_pane(&mut self, id: &ThreadId) {
        if let Some(at) = self
            .files
            .tabs
            .iter()
            .position(|tab| matches!(tab, Tab::Side(open) if open == id))
        {
            self.close_tab(at);
        }
    }
}

fn has_user_message(view: &ThreadView) -> bool {
    view.items
        .iter()
        .any(|item| matches!(item.kind, ochre_core::ItemKind::UserMessage { .. }))
}

fn composer_key(id: &ThreadId) -> String {
    format!("side-composer-{id}")
}

/// A side chat's tab title.
pub(crate) fn tab_title(state: &AppState, id: &ThreadId) -> String {
    state
        .side_chats
        .panes
        .get(id)
        .and_then(|p| p.view.as_ref())
        .map_or_else(|| DEFAULT_TITLE.to_owned(), |v| non_empty_title(&v.summary))
}

/// The tab's dot: static, muted while it runs, the info color when it waits on the user.
pub(crate) fn tab_dot(state: &AppState, id: &ThreadId, kit: &Kit) -> Option<(El, &'static str)> {
    let view = state.side_chats.panes.get(id)?.view.as_ref()?;
    let said = tab_state(view)?;
    let color = if said == "running" {
        kit.c.text_muted
    } else {
        kit.c.info.icon
    };
    Some((
        el().absolute(10.0, -1.0)
            .size(6.0, 6.0)
            .radius(3.0)
            .fill(color)
            .a11y_hidden(),
        said,
    ))
}

/// The pane: T3's `SideThreadPane`.
pub(crate) fn pane(state: &AppState, id: &ThreadId, kit: &Kit) -> El {
    let view = state.side_chats.panes.get(id).and_then(|p| p.view.as_ref());
    let title = tab_title(state, id);
    let can_add = view.is_some_and(has_user_message);
    let add_id = id.clone();
    let delete_id = id.clone();
    let close_id = id.clone();
    let tool = |icon: &'static rune::Icon, label: &'static str| {
        el().role("button")
            .label(label)
            .help(label)
            .size(24.0, 24.0)
            .center()
            .radius(kit.radius.md)
            .focusable(true)
            .hover(kit.c.hover)
            .child(glyph(icon, 14.0, kit.c.icon_muted))
    };
    let header = row()
        .w_full()
        .h(36.0)
        .pl(12.0)
        .pr(4.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            text(title.clone())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(
            Button::new("Add to chat")
                .control_size(ControlSize::Mini)
                .variant(ButtonVariant::Ghost)
                .on_press(move |state: &mut AppState| state.add_side_to_chat(&add_id))
                .build(kit)
                .key("side-add-to-chat")
                .opacity(if can_add { 1.0 } else { 0.5 })
                .help(if can_add {
                    "Adds this side chat to the main thread's next message."
                } else {
                    AFTER_FIRST_MESSAGE
                }),
        )
        .child(
            tool(&icons::TRASH, "Delete side chat")
                .key("side-delete")
                .opacity(if view.is_some() { 1.0 } else { 0.4 })
                .on_press(move |state: &mut AppState| {
                    if state.ochre.read_thread(&delete_id).is_some() {
                        state.request_delete_side(delete_id.clone());
                    }
                }),
        )
        .child(
            tool(&icons::CLOSE, "Close side chat")
                .key("side-close")
                .on_press(move |state: &mut AppState| state.close_side_pane(&close_id)),
        );
    let body = match view {
        None => text("This side chat was deleted.")
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .padding(12.0),
        Some(view) => col()
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(crate::view::timeline_in(
                state,
                kit,
                view,
                &format!("side-timeline-{id}"),
                true,
            ))
            .child(composer(state, kit, id, view)),
    };
    col()
        .key(format!("side-pane-{id}"))
        .w_full()
        .h_full()
        .child(header)
        .child(body)
}

fn composer(state: &AppState, kit: &Kit, id: &ThreadId, view: &ThreadView) -> El {
    let mut panel = col().w_full().gap(8.0);
    if let Some(error) = state.side_chats.errors.get(id) {
        let dismiss_id = id.clone();
        panel = panel.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .fill(kit.c.danger.bg)
                .child(
                    text(error.clone())
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .grow(1.0)
                        .wrap(),
                )
                .child(
                    Button::new("Dismiss")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |state: &mut AppState| {
                            state.side_chats.errors.remove(&dismiss_id);
                        })
                        .build(kit),
                ),
        );
    }
    let first_questions = view
        .requests
        .iter()
        .find(|r| r.decision.is_none() && matches!(r.kind, RequestKind::Questions { .. }))
        .map(|r| r.id.clone());
    for request in view.requests.iter().filter(|request| {
        request.decision.is_none()
            && (!matches!(request.kind, RequestKind::Questions { .. })
                || Some(&request.id) == first_questions.as_ref())
    }) {
        let key = format!("approval-details-{}", request.id);
        panel = panel.child(match &request.kind {
            RequestKind::Questions { questions } => {
                crate::view::render_questions(request, questions, state, kit)
            }
            RequestKind::ToolApproval { .. } => {
                crate::view::render_approval(request, state.expanded.contains(&key), kit)
            }
        });
    }
    let running = view.summary.activity == ThreadActivity::Running;
    if view.summary.activity != ThreadActivity::Idle {
        let elapsed = crate::view::active_turn_started(Some(view))
            .map(|started| {
                crate::view::format_duration(crate::view::now_millis().saturating_sub(started))
            })
            .unwrap_or_default();
        panel = panel.child(
            row()
                .w_full()
                .h(20.0)
                .px(4.0)
                .gap(6.0)
                .center_y()
                .children(running.then(|| {
                    rune_kit::Spinner::new()
                        .size(12.0)
                        .color(kit.c.info.icon)
                        .build(kit)
                }))
                .children((!running).then(|| glyph(&icons::ALERT, 12.0, kit.c.warning.icon)))
                .child(
                    text(if running {
                        format!("Working\u{2026} {elapsed}")
                    } else if first_questions.is_some() {
                        "Waiting for your answer".to_owned()
                    } else {
                        "Waiting for approval".to_owned()
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
        );
    }
    let blank = TextEdit::default();
    let edit = state.side_chats.composers.get(id).unwrap_or(&blank);
    let empty = edit.text.trim().is_empty();
    let waiting_approval = view
        .requests
        .iter()
        .any(|r| r.decision.is_none() && matches!(r.kind, RequestKind::ToolApproval { .. }));
    let edit_id = id.clone();
    let key_id = id.clone();
    let input = TextArea::new(edit)
        .label("Message")
        .placeholder(if waiting_approval {
            "Send feedback to decline this request"
        } else {
            "Ask anything"
        })
        .plain()
        .width(None)
        .auto_grow(2, 6)
        .scroll_bar(true)
        .on_edit(rune::edit_access(move |state: &mut AppState| {
            state
                .side_chats
                .composers
                .entry(edit_id.clone())
                .or_default()
        }))
        .on_key(move |state: &mut AppState, event, _tx| {
            if matches!(event.key, Key::Enter) && !event.mods.shift {
                state.send_side(&key_id);
                true
            } else {
                false
            }
        })
        .build(&crate::theme::prompt_kit(
            kit,
            &state.settings.appearance.typography,
        ))
        .key(composer_key(id));
    let action_id = id.clone();
    let action = if running && empty {
        el().key("side-stop")
            .role("button")
            .label("Stop generation")
            .help("Stop generation")
            .size(32.0, 32.0)
            .center()
            .radius(16.0)
            .fill(kit.c.danger.fg)
            .focusable(true)
            .on_press(move |state: &mut AppState| state.interrupt_side(&action_id))
            .child(glyph(&icons::STOP, 12.0, rune::Color::WHITE))
    } else {
        let button = el()
            .key("side-send")
            .role("button")
            .label("Send message")
            .help("Send message")
            .size(32.0, 32.0)
            .center()
            .radius(16.0)
            .fill(if empty {
                kit.c.layer_03
            } else {
                kit.c.bg_accent
            })
            .focusable(!empty)
            .disabled(empty)
            .child(glyph(
                &icons::ARROW_UP,
                16.0,
                if empty {
                    kit.c.icon_faint
                } else {
                    rune::Color::WHITE
                },
            ));
        if empty {
            button
        } else {
            button.on_press(move |state: &mut AppState| state.send_side(&action_id))
        }
    };
    panel = panel.child(
        col()
            .w_full()
            .px(10.0)
            .pt(8.0)
            .pb(8.0)
            .gap(4.0)
            .radius(12.0)
            .fill(crate::theme::glass_fill(
                kit.c.layer_01,
                &state.settings.appearance,
            ))
            .border(1.0, kit.c.border_base)
            .child(input)
            .child(row().w_full().h(32.0).child(el().grow(1.0)).child(action)),
    );
    col().w_full().px(12.0).pt(4.0).pb(12.0).child(panel)
}

/// "Delete side chat \"{title}\"?" (T3's confirm).
pub(crate) fn delete_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(id) = &state.side_chats.delete_confirm else {
        return;
    };
    let title = tab_title(state, id);
    let confirm_id = id.clone();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.side_chats.delete_confirm = None)
                .build(kit),
        )
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .on_press(move |state: &mut AppState| state.delete_side_chat(confirm_id.clone()))
                .build(kit)
                .key("delete-side-chat-confirm"),
        );
    Dialog::new("delete-side-chat", format!("Delete side chat \"{title}\"?"))
        .description("This permanently clears its conversation history.")
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.side_chats.delete_confirm = None)
        .child(actions)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_and_btw_take_the_whole_message() {
        assert_eq!(parse_command("/side what is X?"), Some("what is X?".into()));
        assert_eq!(
            parse_command("  /BTW  hello\nthere  "),
            Some("hello\nthere".into())
        );
        assert_eq!(parse_command("/side"), Some(String::new()));
        assert_eq!(parse_command("/btw   "), Some(String::new()));
        assert_eq!(parse_command("/sideways"), None);
        assert_eq!(parse_command("/sid"), None);
        assert_eq!(parse_command("side what"), None);
        assert_eq!(parse_command("please /side"), None);
        assert_eq!(parse_command("/clear"), None);
    }

    fn thread() -> Thread {
        Thread {
            id: ThreadId::from("t1"),
            project_id: "p1".into(),
            title: "x".into(),
            provider: ochre_core::ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: ochre_core::PermissionMode::Supervised,
            provider_session_id: None,
            provider_resume_at: None,
            provider_fork: false,
            forked_from: None,
            worktree: None,
            context: None,
            usage_limit: None,
            shelf: Default::default(),
            tool_overrides: Default::default(),
            delegated_from: None,
            provider_subagent: None,
            side_chat: None,
            pull_requests: Vec::new(),
            archived: false,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn disabled_reasons_follow_t3s_order() {
        assert_eq!(disabled_reason(Some(&thread())), None);
        assert_eq!(disabled_reason(None), Some(STARTS_AFTER_FIRST_MESSAGE));
        let mut both = thread();
        both.side_chat = Some(ochre_core::SideChat {
            parent_thread_id: "a".into(),
            root_thread_id: "a".into(),
            source_turn_id: None,
            context_pending: false,
            title_from_first_message: false,
            archived_with_parent: false,
        });
        both.delegated_from = Some(ochre_core::Delegation {
            parent_thread_id: "a".into(),
            wake: true,
            delivered: false,
        });
        // A side chat is told so before it is told it is a subagent.
        assert_eq!(
            disabled_reason(Some(&both)),
            Some("Side chats cannot start side chats.")
        );
        both.side_chat = None;
        assert_eq!(
            disabled_reason(Some(&both)),
            Some("Subagent threads cannot start side chats.")
        );
    }
}
