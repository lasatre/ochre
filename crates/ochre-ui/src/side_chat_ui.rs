//! T3's side chats beside a thread (`useSideChat`, `SideThreadPane`, the right panel's "Side
//! chat" surface, `/side` and `/btw`): a thread forked to ask questions while the main one keeps
//! working, shown as a tab of the main thread's right panel with its own timeline and composer.

use std::collections::HashMap;

use ochre_core::{RequestDecision, RequestKind, Thread, ThreadActivity, ThreadId};
use ochre_engine::settings::SideThreadOpenTarget;
use ochre_engine::{ThreadSummary, ThreadView};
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

/// How a click, an auxiliary click or a key press asked to open a side thread (T3's
/// `SideThreadOpenIntent`): the plain way, the modified way, or one place named outright.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenIntent {
    Primary,
    Alternate,
    Place(SideThreadOpenTarget),
}

/// T3's `sideThreadOpenIntentOf`: the primary modifier or a middle click takes the other place.
pub(crate) fn intent_of(modifier: bool, middle: bool) -> OpenIntent {
    if middle || modifier {
        OpenIntent::Alternate
    } else {
        OpenIntent::Primary
    }
}

/// T3's `resolveSideThreadOpenTarget`: the setting names the plain click's place and the
/// modifier takes the other; without a panel to open in, everything goes to the main view.
pub(crate) fn resolve_target(
    preference: SideThreadOpenTarget,
    intent: OpenIntent,
    panel_available: bool,
) -> SideThreadOpenTarget {
    if !panel_available {
        return SideThreadOpenTarget::Main;
    }
    match intent {
        OpenIntent::Primary => preference,
        OpenIntent::Alternate => match preference {
            SideThreadOpenTarget::Panel => SideThreadOpenTarget::Main,
            SideThreadOpenTarget::Main => SideThreadOpenTarget::Panel,
        },
        OpenIntent::Place(place) => place,
    }
}

/// The details card's "Side chats" heading.
pub(crate) fn side_chats_heading(running: usize) -> String {
    if running > 0 {
        format!("Side chats \u{b7} {running} running")
    } else {
        "Side chats".to_owned()
    }
}

/// The details card's "Lineage" heading.
pub(crate) fn lineage_heading(running: usize) -> String {
    if running > 0 {
        format!("Lineage \u{b7} {running} running")
    } else {
        "Lineage".to_owned()
    }
}

/// What a waiting side chat asks of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Approval,
    Input,
}

/// A thread's own pending request, as T3's roll-up reads it: a question is input, anything else
/// an approval.
pub(crate) fn need_of(summary: &ThreadSummary) -> Option<Need> {
    if summary.pending_questions > 0 {
        Some(Need::Input)
    } else if summary.pending_requests > 0 {
        Some(Need::Approval)
    } else {
        None
    }
}

/// T3's `childThreadInputsTitle` for waiting children, each `(has approval, is a side chat)`.
pub(crate) fn waiting_title(children: &[(bool, bool)]) -> String {
    let count = children.len();
    let approvals = children.iter().filter(|(approval, _)| *approval).count();
    let need = if approvals == 0 {
        "input"
    } else if approvals == count {
        "approval"
    } else {
        "you"
    };
    let side = children.iter().filter(|(_, side)| *side).count();
    if count == 1 {
        let kind = if side == 1 { "Side chat" } else { "Subagent" };
        return format!("{kind} needs {need}");
    }
    let kind = if side == count {
        "side chats"
    } else if side == 0 {
        "subagents"
    } else {
        "threads"
    };
    format!("{count} {kind} need {need}")
}

/// T3's `composerThreadItems` side chat rows: the open thread's own side chats that have a
/// message, ranked by the query, at most five.
pub(crate) fn mention_candidates(
    query: &str,
    candidates: Vec<(ThreadId, String)>,
) -> Vec<(ThreadId, String)> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<(u32, usize, (ThreadId, String))> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(order, c)| crate::commands::rank(&c.1, query).map(|r| (r, order, c)))
        .collect();
    ranked.sort_by_key(|(rank, order, _)| (*rank, *order));
    ranked.into_iter().take(5).map(|(_, _, c)| c).collect()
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

    /// The `@` menu's side chat rows (T3's `matchComposerThreadItems`): the open thread's own
    /// side chats that have a message, since closing an unused one deletes it.
    pub(crate) fn side_chat_mentions(&self, query: &str) -> Vec<crate::commands::Entry> {
        let Some(parent) = self.thread.as_ref().map(|t| &t.summary.thread.id) else {
            return Vec::new();
        };
        let own: Vec<&ThreadSummary> = self
            .threads
            .iter()
            .filter(|s| {
                !s.thread.archived
                    && s.thread
                        .side_chat
                        .as_ref()
                        .is_some_and(|side| &side.parent_thread_id == parent)
            })
            .collect();
        if own.is_empty() || query.trim().is_empty() {
            return Vec::new();
        }
        let spoke: std::collections::HashSet<ThreadId> = self.ochre.read(|s| {
            s.items
                .values()
                .filter(|i| matches!(i.kind, ochre_core::ItemKind::UserMessage { .. }))
                .map(|i| i.thread_id.clone())
                .collect()
        });
        let candidates = own
            .into_iter()
            .filter(|s| spoke.contains(&s.thread.id))
            .map(|s| (s.thread.id.clone(), non_empty_title(s)))
            .collect();
        mention_candidates(query, candidates)
            .into_iter()
            .map(|(id, title)| {
                let context = crate::review::ThreadContext::new(id.as_str(), &title);
                crate::commands::Entry {
                    name: title,
                    description: "Side chat".to_owned(),
                    badge: None,
                    pick: crate::commands::Pick::Thread(context.element(), context.label()),
                    icon: Some(&icons::MESSAGES_SQUARE),
                }
            })
            .collect()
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
                } else {
                    // The tab waits beside its parent, as T3's per-thread panel keeps it.
                    let mut saved = self
                        .memory
                        .side_tabs
                        .get(parent.as_str())
                        .cloned()
                        .unwrap_or_default();
                    saved.tabs.push(id.to_string());
                    saved.active = Some(id.to_string());
                    self.memory.set_side_tabs(parent.as_str(), saved);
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
        self.load_side_draft(&id);
        self.show_tab(Tab::Side(id.clone()));
        tx.focus_when_shown(composer_key(&id), false);
    }

    /// The side chat's unsent message, as T3's composer drafts keep one per thread.
    fn load_side_draft(&mut self, id: &ThreadId) {
        if self.side_chats.composers.contains_key(id) {
            return;
        }
        let draft = self.memory.draft(id.as_str());
        if !draft.is_empty() {
            let mut edit = TextEdit::default();
            edit.replace_text(&draft);
            self.side_chats.composers.insert(id.clone(), edit);
        }
    }

    fn side_draft_changed(&mut self, id: &ThreadId) {
        if let Some(edit) = self.side_chats.composers.get(id) {
            self.memory.set_draft(id.as_str(), &edit.text);
        }
    }

    /// Keeps which side chats sit beside the open thread, and which tab shows (T3 keeps the
    /// right panel per thread, across restarts).
    pub(crate) fn save_side_tabs(&mut self) {
        let Some(parent) = self.selected.clone() else {
            return;
        };
        let tabs = self
            .files
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Side(id) => Some(id.to_string()),
                _ => None,
            })
            .collect();
        let active = match self.active_tab() {
            Some(Tab::Side(id)) => Some(id.to_string()),
            _ => None,
        };
        self.memory.set_side_tabs(
            parent.as_str(),
            crate::composer_memory::SideTabs { tabs, active },
        );
    }

    /// Brings back the side chats kept beside the open thread; one that is gone is forgotten.
    pub(crate) fn restore_side_tabs(&mut self) {
        let Some(parent) = self.selected.clone() else {
            return;
        };
        let Some(saved) = self.memory.side_tabs.get(parent.as_str()).cloned() else {
            return;
        };
        let mut active = None;
        for key in &saved.tabs {
            let id = ThreadId::from(key.as_str());
            let Some(view) = self.ochre.read_thread(&id) else {
                continue;
            };
            let beside = view
                .summary
                .thread
                .side_chat
                .as_ref()
                .is_some_and(|side| side.parent_thread_id == parent);
            if !beside {
                continue;
            }
            self.load_side_draft(&id);
            self.side_chats
                .panes
                .insert(id.clone(), Pane { view: Some(view) });
            if saved.active.as_deref() == Some(key.as_str()) {
                active = Some(self.files.tabs.len());
            }
            self.files.tabs.push(Tab::Side(id));
        }
        self.files.active = active.unwrap_or(0);
        self.save_side_tabs();
    }

    /// Reads every shown side chat again after the engine changed.
    pub(crate) fn refresh_side_chats(&mut self) {
        let shown: Vec<ThreadId> = self
            .files
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Side(id) => Some(id.clone()),
                _ => None,
            })
            .collect();
        for id in shown {
            let view = self.ochre.read_thread(&id);
            if let Some(view) = &view {
                self.streaming.retain(|item_id, stream| {
                    stream.thread_id != id || !view.items.iter().any(|item| &item.id == item_id)
                });
            }
            self.side_chats.panes.insert(id, Pane { view });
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

    /// Opens side chat `id`, one of the open thread's, where the click asked: as a tab beside
    /// it or as a thread in the main view (T3's `openSideThread`).
    pub(crate) fn open_side_chat(&mut self, id: ThreadId, intent: OpenIntent, tx: &mut Tx) {
        let beside = self.selected.is_some();
        match resolve_target(self.settings.side_thread_open_target, intent, beside) {
            SideThreadOpenTarget::Panel => self.open_side_tab(id, tx),
            SideThreadOpenTarget::Main => self.open_side_in_main(id, tx),
        }
    }

    /// A side chat as a thread of its own in the main view: its tab goes, the side chat stays
    /// (T3's `useOpenSurfaceInMainView`).
    pub(crate) fn open_side_in_main(&mut self, id: ThreadId, tx: &mut Tx) {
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
        self.side_chats.panes.remove(&id);
        self.save_side_tabs();
        self.select_thread(id, tx);
    }

    /// A thread chip's click (T3's `ThreadContextChip`): a side chat opens as a tab beside its
    /// parent, any other thread, or a modified click, opens as itself.
    pub(crate) fn open_thread_chip(&mut self, id: ThreadId, modified: bool, tx: &mut Tx) {
        let Some(thread) = self.ochre.read(|s| s.threads.get(&id).cloned()) else {
            return;
        };
        match thread.side_chat {
            Some(side) if !modified => {
                if self.selected.as_ref() != Some(&side.parent_thread_id) {
                    self.select_thread(side.parent_thread_id, tx);
                }
                self.open_side_tab(id, tx);
            }
            _ => self.select_thread(id, tx),
        }
    }

    /// Closes every side chat tab, as closing the whole panel does; moving to another thread
    /// keeps them, as T3 keeps the panel per thread.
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
                self.memory.set_draft(id.as_str(), "");
                self.save_side_tabs();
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
        self.memory.set_draft(id.as_str(), "");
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

/// The side chats of `parent` that wait on the user, with what each asks (T3 rolls a side
/// chat's approvals and questions up to its parent).
pub(crate) fn waiting_side_chats<'a>(
    state: &'a AppState,
    parent: &ThreadId,
) -> Vec<(&'a ThreadSummary, Need)> {
    state
        .threads
        .iter()
        .filter(|s| {
            !s.thread.archived
                && s.thread
                    .side_chat
                    .as_ref()
                    .is_some_and(|side| &side.parent_thread_id == parent)
        })
        .filter_map(|s| need_of(s).map(|need| (s, need)))
        .collect()
}

/// What a side chat of `parent` asks for, for the parent's sidebar row: an approval outranks
/// a question.
pub(crate) fn rolled_need(state: &AppState, parent: &ThreadId) -> Option<Need> {
    let waiting = waiting_side_chats(state, parent);
    if waiting.iter().any(|(_, need)| *need == Need::Approval) {
        Some(Need::Approval)
    } else if waiting.is_empty() {
        None
    } else {
        Some(Need::Input)
    }
}

/// T3's `childInputNowItem` for side chats: a line above the composer naming the side chats
/// that wait on the user, unless the thread itself is waiting on them.
pub(crate) fn waiting_banner(state: &AppState, kit: &Kit) -> Option<El> {
    let thread = state.thread.as_ref()?;
    if thread.summary.activity == ThreadActivity::WaitingOnRequest {
        return None;
    }
    let waiting = waiting_side_chats(state, &thread.summary.thread.id);
    let (first, first_need) = *waiting.first()?;
    let title = waiting_title(
        &waiting
            .iter()
            .map(|(_, need)| (*need == Need::Approval, true))
            .collect::<Vec<_>>(),
    );
    let (icon, action) = match first_need {
        Need::Approval => (&icons::SHIELD_QUESTION, "Open approval"),
        Need::Input => (&icons::MESSAGE_CIRCLE, "Open question"),
    };
    let link = |key: String, id: ThreadId, label: String, color: rune::Color| {
        el().key(key)
            .role("button")
            .label(label.clone())
            .focusable(true)
            .radius(kit.radius.sm)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_side_chat(
                    id.clone(),
                    OpenIntent::Place(SideThreadOpenTarget::Panel),
                    tx,
                )
            })
            .child(text(label).font(kit.ty.small).color(color).truncate())
    };
    let mut names = row().gap(6.0).center_y().min_w(0.0).shrink();
    let last = waiting.len() - 1;
    for (index, (summary, _)) in waiting.iter().enumerate() {
        let label = if index < last {
            format!("{},", non_empty_title(summary))
        } else {
            non_empty_title(summary)
        };
        names = names.child(link(
            format!("side-waiting-{}", summary.thread.id),
            summary.thread.id.clone(),
            label,
            kit.c.text_muted,
        ));
    }
    Some(
        row()
            .key("side-chat-waiting")
            .role("status")
            .label("Side chat waiting")
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .child(glyph(icon, 14.0, kit.c.info.icon))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(title).font(kit.ty.small_medium).color(kit.c.text_base))
                    .child(names),
            )
            .child(link(
                "side-waiting-open".to_owned(),
                first.thread.id.clone(),
                action.to_owned(),
                kit.c.text_accent,
            )),
    )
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
    let change_id = id.clone();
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
        .on_change(move |state: &mut AppState, _| state.side_draft_changed(&change_id))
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
pub(crate) mod tests {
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

    pub(crate) fn fixture(id: &str) -> Thread {
        Thread {
            id: ThreadId::from(id),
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

    pub(crate) fn side_of(parent: &str) -> ochre_core::SideChat {
        ochre_core::SideChat {
            parent_thread_id: parent.into(),
            root_thread_id: parent.into(),
            source_turn_id: None,
            context_pending: false,
            title_from_first_message: false,
            archived_with_parent: false,
        }
    }

    #[test]
    fn disabled_reasons_follow_t3s_order() {
        assert_eq!(disabled_reason(Some(&fixture("t1"))), None);
        assert_eq!(disabled_reason(None), Some(STARTS_AFTER_FIRST_MESSAGE));
        let mut both = fixture("t1");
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

    #[test]
    fn open_targets_follow_the_setting_and_the_modifier() {
        use OpenIntent::*;
        use SideThreadOpenTarget::{Main, Panel};
        // The setting names the plain click's place; the modifier or a middle click, the other.
        assert_eq!(resolve_target(Panel, Primary, true), Panel);
        assert_eq!(resolve_target(Panel, Alternate, true), Main);
        assert_eq!(resolve_target(Main, Primary, true), Main);
        assert_eq!(resolve_target(Main, Alternate, true), Panel);
        // A place named outright wins over the setting.
        assert_eq!(resolve_target(Panel, Place(Main), true), Main);
        assert_eq!(resolve_target(Main, Place(Panel), true), Panel);
        // With no panel to open in, everything is the main view.
        assert_eq!(resolve_target(Panel, Primary, false), Main);
        assert_eq!(resolve_target(Panel, Place(Panel), false), Main);
        assert_eq!(intent_of(false, false), Primary);
        assert_eq!(intent_of(true, false), Alternate);
        assert_eq!(intent_of(false, true), Alternate);
    }

    #[test]
    fn details_headings_count_the_running_ones() {
        assert_eq!(side_chats_heading(0), "Side chats");
        assert_eq!(side_chats_heading(2), "Side chats \u{b7} 2 running");
        assert_eq!(lineage_heading(0), "Lineage");
        assert_eq!(lineage_heading(1), "Lineage \u{b7} 1 running");
    }

    #[test]
    fn waiting_titles_name_what_is_needed_and_how_many() {
        // (has approval, is a side chat)
        assert_eq!(waiting_title(&[(true, true)]), "Side chat needs approval");
        assert_eq!(waiting_title(&[(false, true)]), "Side chat needs input");
        assert_eq!(waiting_title(&[(true, false)]), "Subagent needs approval");
        assert_eq!(
            waiting_title(&[(true, true), (true, true)]),
            "2 side chats need approval"
        );
        assert_eq!(
            waiting_title(&[(false, true), (false, true), (false, true)]),
            "3 side chats need input"
        );
        assert_eq!(
            waiting_title(&[(true, true), (false, true)]),
            "2 side chats need you"
        );
        assert_eq!(
            waiting_title(&[(false, false), (false, false)]),
            "2 subagents need input"
        );
        assert_eq!(
            waiting_title(&[(true, true), (true, false)]),
            "2 threads need approval"
        );
    }

    #[test]
    fn at_mentions_offer_matching_side_chats_by_rank() {
        let chats = vec![
            (ThreadId::from("a"), "Design the parser".to_owned()),
            (ThreadId::from("b"), "Parser benchmarks".to_owned()),
            (ThreadId::from("c"), "Unrelated".to_owned()),
        ];
        // Nothing is offered for a bare `@`: it stays a file picker.
        assert!(mention_candidates("", chats.clone()).is_empty());
        let found: Vec<String> = mention_candidates("parser", chats.clone())
            .into_iter()
            .map(|(id, _)| id.to_string())
            .collect();
        // A prefix outranks a later word, and a thread that does not match is left out.
        assert_eq!(found, ["b", "a"]);
        let many: Vec<(ThreadId, String)> = (0..9)
            .map(|i| {
                (
                    ThreadId::from(format!("t{i}").as_str()),
                    format!("chat {i}"),
                )
            })
            .collect();
        assert_eq!(mention_candidates("chat", many).len(), 5);
    }

    fn waiting(approvals: usize, questions: usize) -> ThreadSummary {
        ThreadSummary {
            thread: fixture("w"),
            activity: ThreadActivity::WaitingOnRequest,
            pending_requests: approvals + questions,
            pending_questions: questions,
            plan_ready: false,
            woke_at: None,
        }
    }

    #[test]
    fn a_waiting_threads_need_reads_a_question_as_input() {
        assert_eq!(need_of(&waiting(1, 0)), Some(Need::Approval));
        assert_eq!(need_of(&waiting(0, 1)), Some(Need::Input));
        assert_eq!(need_of(&waiting(0, 0)), None);
    }
}
