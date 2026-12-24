//! T3's side chats beside a thread (`useSideChat`, `SideThreadPane`, the right panel's "Side
//! chat" surface, `/side` and `/btw`): a thread forked to ask questions while the main one keeps
//! working, shown as a tab of the main thread's right panel with its own timeline and composer.

use std::collections::HashMap;

use crate::dialog::Dialog;
use ochre_core::{RequestKind, Thread, ThreadActivity, ThreadId};
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::settings::SideThreadOpenTarget;
use ochre_wire::{ThreadSummary, ThreadView};
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::attachments::Pending;
use crate::files::Tab;
use crate::icons;
use crate::layout::tap;
use crate::view::{glyph, non_empty_title};

pub(crate) const DEFAULT_TITLE: Msg = msg!("Side chat");
const COULD_NOT_START: Msg = msg!("Could not start a side chat.");
const NO_LONGER_AVAILABLE: Msg = msg!("The side chat is no longer available.");
const COULD_NOT_SEND: Msg = msg!("Could not send the side chat message.");
/// Why a draft, which has no thread to fork, offers no side chat.
pub(crate) const STARTS_AFTER_FIRST_MESSAGE: Msg =
    msg!("Side chats start after the first message.");
const AFTER_FIRST_MESSAGE: Msg = msg!("Available after the first message.");
pub(crate) const LAUNCHER_DESCRIPTION: Msg =
    msg!("Ask a side question while this thread keeps working.");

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
pub(crate) fn disabled_reason(thread: Option<&Thread>) -> Option<Msg> {
    let Some(thread) = thread else {
        return Some(STARTS_AFTER_FIRST_MESSAGE);
    };
    if thread.side_chat.is_some() {
        Some(msg!("Side chats cannot start side chats."))
    } else if thread.delegated_from.is_some() || thread.provider_subagent.is_some() {
        Some(msg!("Subagent threads cannot start side chats."))
    } else {
        None
    }
}

/// What a side chat tab's dot says (T3's `sideChatTabState`): an English key, shown through
/// [`tab_state_label`].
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

/// A tab state of [`tab_state`] in the active language.
pub(crate) fn tab_state_label(state: &str) -> String {
    match state {
        "needs approval" => t!("needs approval"),
        "needs input" => t!("needs input"),
        _ => t!("running", context = "side chat status"),
    }
}

/// The details card's "Side chats" heading.
pub(crate) fn side_chats_heading(running: usize) -> String {
    if running > 0 {
        t!(
            "Side chats \u{b7} {runningSideChats} running",
            runningSideChats = running
        )
    } else {
        t!("Side chats")
    }
}

/// The details card's "Lineage" heading.
pub(crate) fn lineage_heading(running: usize) -> String {
    if running > 0 {
        t!("Lineage \u{b7} {running} running", running = running)
    } else {
        t!(
            "Lineage",
            context = "thread details item: parent and child agents"
        )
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
    let kind = if side == count {
        "sideChat"
    } else if side == 0 {
        "subagent"
    } else {
        "thread"
    };
    if count == 1 {
        return t!(
            "{kind, select, sideChat {{need, select, input {Side chat needs input} approval {Side chat needs approval} other {Side chat needs you}}} other {{need, select, input {Subagent needs input} approval {Subagent needs approval} other {Subagent needs you}}}}",
            kind = kind,
            need = need
        );
    }
    t!(
        "{kind, select, sideChat {{need, select, input {{count} side chats need input} approval {{count} side chats need approval} other {{count} side chats need you}}} subagent {{need, select, input {{count} subagents need input} approval {{count} subagents need approval} other {{count} subagents need you}}} other {{need, select, input {{count} threads need input} approval {{count} threads need approval} other {{count} threads need you}}}}",
        kind = kind,
        need = need,
        count = count.to_string()
    )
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
    /// The side chat's stream, held while its tab is open.
    pub(crate) _watch: Option<ochre_client::ThreadWatch>,
}

#[derive(Default)]
pub(crate) struct SideChats {
    pub(crate) panes: HashMap<ThreadId, Pane>,
    /// Each open side chat's own composer (T3 mounts a `ChatView` per pane).
    pub(crate) slots: HashMap<ThreadId, Box<crate::composer::ComposerState>>,
    /// One start at a time (T3's `pendingRef`).
    starting: bool,
    /// Files are being dragged over this side chat's pane.
    drop_hover: Option<ThreadId>,
    delete_confirm: Option<ThreadId>,
    deleting: bool,
}

impl AppState {
    /// Why the open thread cannot start a side chat.
    pub(crate) fn side_chat_reason(&self) -> Option<Msg> {
        disabled_reason(self.view().map(|t| &t.summary.thread))
    }

    /// The slash menu's `/side` and `/btw` rows: listed where side chats are offered, with the
    /// reason that stops them in place of their description.
    pub(crate) fn side_chat_menu(&self) -> Option<Option<Msg>> {
        Some(self.side_chat_reason())
    }

    /// The `@` menu's thread rows (T3's `matchComposerThreadItems`): the other listed threads
    /// and the open thread's own side chats that have a message (closing an unused side chat
    /// deletes it), ranked by the query, at most five. Subagents, other threads' side chats and
    /// archived threads are left out.
    pub(crate) fn side_chat_mentions(&self, query: &str) -> Vec<crate::commands::Entry> {
        let Some(open) = self.view().map(|t| &t.summary.thread.id) else {
            return Vec::new();
        };
        if query.trim().is_empty() {
            return Vec::new();
        }
        let own_side = |s: &ThreadSummary| {
            s.thread
                .side_chat
                .as_ref()
                .is_some_and(|side| &side.parent_thread_id == open)
                && s.has_user_message
        };
        let mut found: Vec<&ThreadSummary> = self
            .threads
            .iter()
            .filter(|s| {
                !s.thread.archived
                    && &s.thread.id != open
                    && (crate::sidebar::listed(s) || own_side(s))
            })
            .collect();
        // Recent first, so equal matches keep T3's recency order.
        found.sort_by_key(|s| std::cmp::Reverse(s.thread.updated_at));
        let candidates = found
            .iter()
            .map(|s| (s.thread.id.clone(), non_empty_title(s)))
            .collect();
        mention_candidates(query, candidates)
            .into_iter()
            .map(|(id, title)| {
                let context = crate::review::ThreadContext::new(id.as_str(), &title);
                let side = found
                    .iter()
                    .any(|s| s.thread.id == id && s.thread.side_chat.is_some());
                crate::commands::Entry {
                    name: title,
                    description: if side {
                        t!("Side chat")
                    } else {
                        t!("Thread", context = "noun, search result type")
                    },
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
        let client = self.client.clone();
        self.spawn_message(async move {
            let said = |error: String, fallback: Msg| {
                if error.trim().is_empty() {
                    fallback.text()
                } else {
                    error
                }
            };
            let result = async {
                let id = client
                    .start_side_chat(&parent, None, model.as_deref())
                    .await
                    .map_err(|e| said(crate::client_calls::engine_text(&e), COULD_NOT_START))?;
                // A side chat that did not get its message is thrown away; one that did stays.
                if client.read_thread(&id).await.ok().flatten().is_none() {
                    let _ = client.delete_thread_if_unused(&id).await;
                    return Err(NO_LONGER_AVAILABLE.text());
                }
                if let Some(text) = message
                    && let Err(error) = client.send_message(&id, &text).await
                {
                    let _ = client.delete_thread_if_unused(&id).await;
                    return Err(said(
                        crate::client_calls::engine_text(&error),
                        COULD_NOT_SEND,
                    ));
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
                    if self.cs().edit.text.is_empty() {
                        crate::commands::restore(&mut self.cs_mut().edit, &prompt);
                    }
                    if self.cs().pending.is_empty() {
                        self.cs_mut().pending = pending;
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
                t!("Side chat not started"),
                Some(reason.text()),
                false,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        if self.side_chats.starting {
            return;
        }
        let typed = crate::commands::serialize(&self.cs().edit);
        let pending = std::mem::take(&mut self.cs_mut().pending);
        let message = crate::attachments::message_with(&prompt, &pending);
        let message = (!message.trim().is_empty()).then_some(message);
        self.cs_mut().edit.replace_text("");
        self.composer_changed();
        self.error = None;
        self.start_side_chat(message, Some((typed, pending)));
    }

    /// Shows a side chat as a tab of the open thread's right panel.
    pub(crate) fn open_side_tab(&mut self, id: ThreadId, tx: &mut Tx) {
        let watch = self.watch_thread(&id);
        let view = self.read_view(&id);
        self.side_chats.panes.insert(
            id.clone(),
            Pane {
                view,
                _watch: watch,
            },
        );
        self.load_side_draft(&id);
        self.show_tab(Tab::Side(id.clone()));
        tx.focus_when_shown(crate::composer::key(&Some(id), "composer"), false);
    }

    /// The side chat's unsent message, as T3's composer drafts keep one per thread.
    fn load_side_draft(&mut self, id: &ThreadId) {
        if self.side_chats.slots.contains_key(id) {
            return;
        }
        let draft = self.memory.draft(id.as_str());
        let mut slot = crate::composer::ComposerState::default();
        crate::commands::restore(&mut slot.edit, &draft);
        // The picker starts on the side chat's own model and options, as a thread's does.
        if let Some(thread) = self.side_chats.panes.get(id).and_then(|p| p.view.as_ref()) {
            let thread = &thread.summary.thread;
            slot.picker
                .model
                .replace_text(thread.model.as_deref().unwrap_or(""));
            slot.picker.options = thread.model_options.clone();
        }
        self.side_chats.slots.insert(id.clone(), Box::new(slot));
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
            let Some(summary) = self.client_or_engine_summary(&id) else {
                continue;
            };
            let beside = ochre_core::side_chat::child_parent(&summary.thread) == Some(&parent);
            if !beside {
                continue;
            }
            let watch = self.watch_thread(&id);
            let view = self.read_view(&id);
            self.side_chats.panes.insert(
                id.clone(),
                Pane {
                    view,
                    _watch: watch,
                },
            );
            self.load_side_draft(&id);
            if saved.active.as_deref() == Some(key.as_str()) {
                active = Some(self.files.tabs.len());
            }
            self.files.tabs.push(Tab::Side(id));
        }
        self.files.active = active.unwrap_or(0);
        self.save_side_tabs();
    }

    /// The side chats shown, each with its history once that is here.
    pub(crate) fn side_views(&self) -> impl Iterator<Item = (&ThreadId, Option<&ThreadView>)> {
        self.files.tabs.iter().filter_map(|tab| match tab {
            Tab::Side(id) => Some((id, self.side_chats.panes.get(id)?.view.as_ref())),
            _ => None,
        })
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
            let view = self.read_view(&id);
            if let Some(view) = &view {
                self.streaming.retain(|item_id, stream| {
                    stream.thread_id != id || !view.items.iter().any(|item| &item.id == item_id)
                });
            }
            match self.side_chats.panes.get_mut(&id) {
                Some(pane) => {
                    if let (Some(slot), Some(old), Some(new)) =
                        (self.side_chats.slots.get_mut(&id), &pane.view, &view)
                    {
                        slot.picker.follow_model(
                            old.summary.thread.model.as_deref(),
                            new.summary.thread.model.as_deref(),
                        );
                    }
                    pane.view = view;
                }
                None => {
                    let watch = self.watch_thread(&id);
                    self.side_chats.panes.insert(
                        id,
                        Pane {
                            view,
                            _watch: watch,
                        },
                    );
                }
            }
        }
    }

    /// A closed tab lets go of its side chat; one that never ran is deleted with it
    /// (`useRightPanelSurfaceClose`).
    pub(crate) fn close_side_tab(&mut self, id: ThreadId) {
        // Only a side chat is thrown away with its tab; a subagent is the parent's work.
        let subagent = is_subagent_tab(self, &id);
        self.side_chats.panes.remove(&id);
        self.side_chats.slots.remove(&id);
        if subagent {
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            match client.delete_thread_if_unused(&id).await {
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
        self.side_chats.slots.remove(&id);
        self.save_side_tabs();
        self.select_thread(id, tx);
    }

    /// A thread chip's click (T3's `ThreadContextChip`): a side chat opens as a tab beside its
    /// parent, any other thread, or a modified click, opens as itself.
    pub(crate) fn open_thread_chip(&mut self, id: ThreadId, modified: bool, tx: &mut Tx) {
        let Some(thread) = self.summary_of(&id).map(|s| s.thread.clone()) else {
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
        if !self.thread_exists(&id) {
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
            .cs()
            .edit
            .pills()
            .any(|(_, existing)| existing == element)
        {
            return;
        }
        self.insert_chip(element, &context.label(), false);
    }

    fn request_delete_side(&mut self, id: ThreadId) {
        if self.settings.confirm_thread_delete {
            self.side_chats.delete_confirm = Some(id);
        } else {
            self.delete_side_chat(id);
        }
    }

    fn delete_side_chat(&mut self, id: ThreadId) {
        self.side_chats.delete_confirm = None;
        if self.side_chats.deleting {
            return;
        }
        self.side_chats.deleting = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .delete_thread(&id)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::SideChatDeleted { id, result }
        });
    }

    pub(crate) fn side_chat_deleted(&mut self, id: ThreadId, result: Result<(), String>) {
        self.side_chats.deleting = false;
        match result {
            Ok(()) => {
                self.side_chats.panes.remove(&id);
                self.side_chats.slots.remove(&id);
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
                    t!("Could not delete the side chat"),
                    (!error.trim().is_empty()).then_some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
        }
    }

    pub(crate) fn side_chat_failed(&mut self, id: ThreadId, error: String) {
        if let Some(slot) = self.side_chats.slots.get_mut(&id) {
            slot.error = Some(error);
        }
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

/// A side chat's or subagent's tab title (T3 drops the "Subagent:" prefix of a subagent's).
pub(crate) fn tab_title(state: &AppState, id: &ThreadId) -> String {
    let Some(view) = state.side_chats.panes.get(id).and_then(|p| p.view.as_ref()) else {
        return DEFAULT_TITLE.text();
    };
    let title = non_empty_title(&view.summary);
    if view.summary.thread.side_chat.is_some() {
        return title;
    }
    title
        .strip_prefix("Subagent:")
        .map(str::trim)
        .map_or(title.clone(), str::to_owned)
}

/// Whether the tab's thread is a subagent rather than a side chat.
pub(crate) fn is_subagent_tab(state: &AppState, id: &ThreadId) -> bool {
    state
        .side_chats
        .panes
        .get(id)
        .and_then(|p| p.view.as_ref())
        .is_some_and(|v| v.summary.thread.side_chat.is_none())
}

/// The side chats, delegated tasks and subagents under `parent`, at any depth, that wait on the
/// user, with what each asks (T3 rolls a child's approvals and questions up to its parent).
pub(crate) fn waiting_side_chats<'a>(
    state: &'a AppState,
    parent: &ThreadId,
) -> Vec<(&'a ThreadSummary, Need)> {
    let found = ochre_core::side_chat::descendants(state.threads.iter().map(|s| &s.thread), parent);
    found
        .into_iter()
        .filter_map(|t| state.threads.iter().find(|s| s.thread.id == t.id))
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
            .map(|(summary, need)| (*need == Need::Approval, summary.thread.side_chat.is_some()))
            .collect::<Vec<_>>(),
    );
    let (icon, action) = match first_need {
        Need::Approval => (&icons::SHIELD_QUESTION, jsx!("Open approval")),
        Need::Input => (&icons::MESSAGE_CIRCLE, jsx!("Open question")),
    };
    let link = |key: String, id: ThreadId, label: String, color: rune::Color| {
        let side = state
            .threads
            .iter()
            .any(|s| s.thread.id == id && s.thread.side_chat.is_some());
        el().key(key)
            .role("button")
            .label(label.clone())
            .focusable(true)
            .radius(kit.radius.sm)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                if side {
                    state.open_side_chat(
                        id.clone(),
                        OpenIntent::Place(SideThreadOpenTarget::Panel),
                        tx,
                    )
                } else {
                    state.select_thread(id.clone(), tx)
                }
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
        let name = link(
            format!("side-waiting-{}", summary.thread.id),
            summary.thread.id.clone(),
            label,
            kit.c.text_muted,
        );
        names = names.child(name.shrink().min_w(0.0));
    }
    Some(
        row()
            .key("side-chat-waiting")
            .role("status")
            .label(
                if waiting.iter().all(|(s, _)| s.thread.side_chat.is_some()) {
                    t!("Side chat waiting")
                } else {
                    t!("Subagent waiting")
                },
            )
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
                action,
                kit.c.text_accent,
            )),
    )
}

/// The tab's dot: static, muted while it runs, the info color when it waits on the user.
pub(crate) fn tab_dot(state: &AppState, id: &ThreadId, kit: &Kit) -> Option<(El, String)> {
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
        tab_state_label(said),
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
    let tool = |icon: &'static rune::Icon, label: String| {
        el().role("button")
            .label(label.clone())
            .help(label)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.md)
            .focusable(true)
            .hover(kit.c.hover)
            .child(glyph(icon, 14.0, kit.c.icon_muted))
    };
    let subagent = is_subagent_tab(state, id);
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
            Button::new(jsx!("Add to chat"))
                .control_size(ControlSize::Mini)
                .variant(ButtonVariant::Ghost)
                .on_press(move |state: &mut AppState| state.add_side_to_chat(&add_id))
                .build(kit)
                .key("side-add-to-chat")
                .opacity(if can_add { 1.0 } else { 0.5 })
                .help(if can_add {
                    t!("Adds this side chat to the main thread's next message.")
                } else {
                    AFTER_FIRST_MESSAGE.text()
                }),
        )
        .child(
            tool(&icons::TRASH, t!("Delete side chat"))
                .key("side-delete")
                .opacity(if view.is_some() { 1.0 } else { 0.4 })
                .on_press(move |state: &mut AppState| {
                    if state.thread_exists(&delete_id) {
                        state.request_delete_side(delete_id.clone());
                    }
                }),
        )
        .child(
            tool(&icons::CLOSE, t!("Close side chat"))
                .key("side-close")
                .on_press(move |state: &mut AppState| state.close_side_pane(&close_id)),
        );
    let body = match view {
        None if state.thread_exists(id) => crate::thread_loading::placeholder(state, id, kit),
        None => text(if subagent {
            jsx!("This thread is no longer available.")
        } else {
            jsx!("This side chat was deleted.")
        })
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
            .child(
                match crate::view::provider_subagent_bar_of(state, kit, &view.summary.thread) {
                    Some(bar) => bar,
                    None => crate::view::composer(state, kit, &Some(id.clone())),
                },
            ),
    };
    let (drop_id, hover_id) = (id.clone(), id.clone());
    col()
        .key(format!("side-pane-{id}"))
        .w_full()
        .h_full()
        // The tab names and closes a subagent: only a side chat gets a header of its own.
        .children((!subagent).then_some(header))
        .child(body)
        // Files dropped on the pane attach to its composer, not the main one's.
        .on_drop_files(
            move |state: &mut AppState, paths: &[std::path::PathBuf], _| {
                state.side_chats.drop_hover = None;
                state.as_pane(&Some(drop_id.clone()), |state| {
                    state.attach_paths(paths.to_vec())
                });
            },
        )
        .on_drop_hover(move |state: &mut AppState, over: bool, _| {
            state.side_chats.drop_hover = over.then(|| hover_id.clone());
        })
        .children(
            (state.side_chats.drop_hover.as_ref() == Some(id))
                .then(|| crate::view::drop_overlay(kit)),
        )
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
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.side_chats.delete_confirm = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Delete"))
                .variant(ButtonVariant::Danger)
                .on_press(move |state: &mut AppState| state.delete_side_chat(confirm_id.clone()))
                .build(kit)
                .key("delete-side-chat-confirm"),
        );
    Dialog::new(
        "delete-side-chat",
        t!("Delete side chat \"{title}\"?", title = title),
    )
    .description(t!("This permanently clears its conversation history."))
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
            parked_sessions: Vec::new(),
            set_aside: None,
            context_boundary: None,
            recover_context: false,
            pending_context: None,
            forked_from: None,
            track: Default::default(),
            worktree: None,
            context: None,
            usage_limit: None,
            goal: None,
            shelf: Default::default(),
            tool_overrides: Default::default(),
            delegated_from: None,
            provider_subagent: None,
            side_chat: None,
            workflow: None,
            pull_requests: Vec::new(),
            issues: Vec::new(),
            group: None,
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
    fn every_child_at_any_depth_rolls_up_to_the_parent() {
        let parent = fixture("parent");
        let mut task = fixture("task");
        task.delegated_from = Some(ochre_core::Delegation {
            parent_thread_id: "parent".into(),
            wake: true,
            delivered: false,
        });
        let mut inner = fixture("inner");
        inner.provider_subagent = Some(ochre_core::ProviderSubagent {
            parent_thread_id: "task".into(),
            tool_use_id: "t".into(),
            native_id: None,
        });
        let mut side = fixture("side");
        side.side_chat = Some(side_of("parent"));
        let mut gone = fixture("gone");
        gone.side_chat = Some(side_of("parent"));
        gone.archived = true;
        let unrelated = fixture("other");
        let all = [parent.clone(), task, inner, side, gone, unrelated];
        let ids: Vec<String> = ochre_core::side_chat::descendants(&all, &parent.id)
            .iter()
            .map(|t| t.id.to_string())
            .collect();
        assert_eq!(ids, ["task", "side", "inner"]);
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
            Some(msg!("Side chats cannot start side chats."))
        );
        both.side_chat = None;
        assert_eq!(
            disabled_reason(Some(&both)),
            Some(msg!("Subagent threads cannot start side chats."))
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
            unread: false,
            failed: false,
            latest_user_message_at: None,
            notice: Default::default(),
            timing: None,
            last_failed: false,
            has_completed_turn: false,
            has_user_message: false,
            child_status: None,
            fork_turn: None,
            diff_turn: None,
            last_reply: None,
            workspace_missing: None,
        }
    }

    #[test]
    fn a_waiting_threads_need_reads_a_question_as_input() {
        assert_eq!(need_of(&waiting(1, 0)), Some(Need::Approval));
        assert_eq!(need_of(&waiting(0, 1)), Some(Need::Input));
        assert_eq!(need_of(&waiting(0, 0)), None);
    }
}
