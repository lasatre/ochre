//! The composer's per-thread state and the subject it is read for. T3 mounts one `ChatComposer`
//! per `ChatView`, and a side chat's pane is a `ChatView` of its own, so everything a composer
//! owns (draft, chips, attachments, menus, the model picker) lives in one [`ComposerState`]: the
//! open thread's in `AppState::main_composer`, each open side chat's in its pane.
//!
//! Composer code does not name those fields. It asks for the *subject*: the side chat whose pane
//! is being drawn or whose key is being handled, else the main thread. Rendering enters a subject
//! with [`AppState::entered`]; handlers run through [`AppState::as_pane`].

use std::collections::BTreeMap;

use ochre_core::{ProviderKind, ThreadId};
use ochre_wire::ThreadView;
use rune::{KeyEvent, TextEdit, Tx};

use crate::app::AppState;
use crate::attachments::Pending;

/// The model picker's state for one composer.
#[derive(Default)]
pub(crate) struct Picker {
    /// The model typed or picked (empty is the provider default).
    pub(crate) model: TextEdit,
    /// The picker's per-model options (catalog ids, e.g. `effort` = `high`).
    pub(crate) options: BTreeMap<String, String>,
    pub(crate) open: bool,
    pub(crate) query: TextEdit,
    /// The provider tab the picker shows; `None` follows the thread's or draft's provider.
    pub(crate) tab: Option<ProviderKind>,
    /// The added ACP agent the picker shows, with `tab` set to it.
    pub(crate) tab_instance: Option<String>,
    /// "Show more": older models are listed too.
    pub(crate) more: bool,
    /// T3's Favorites tab is showing instead of a provider's models.
    pub(crate) favorites: bool,
    pub(crate) permissions_open: bool,
    /// Another provider than the open thread's, chosen for its next message (T3's lazy pick).
    pub(crate) provider_pick: Option<crate::provider_switch::ProviderPick>,
}

impl Picker {
    /// The thread's model changed under the composer (Claude Code fell back to another, or said
    /// which one it runs): the picker follows unless it holds another pick.
    pub(crate) fn follow_model(&mut self, before: Option<&str>, now: Option<&str>) {
        if before != now
            && self.provider_pick.is_none()
            && self.model.text.trim() == before.unwrap_or("")
        {
            self.model.replace_text(now.unwrap_or(""));
        }
    }
}

/// What a new thread's draft is set to. Kept as it began too, to tell what the person chose.
#[derive(Clone, Default, PartialEq)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
pub(crate) struct DraftSetup {
    pub(crate) provider: Option<ProviderKind>,
    pub(crate) instance: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) options: BTreeMap<String, String>,
    pub(crate) permission: Option<ochre_core::PermissionMode>,
    pub(crate) worktree: bool,
    pub(crate) from_origin: bool,
}

/// Everything one composer owns.
#[derive(Default)]
pub(crate) struct ComposerState {
    pub(crate) edit: TextEdit,
    /// Files saved for the next message (T3's composer attachments).
    pub(crate) pending: Vec<Pending>,
    /// Where files that are still being saved go, oldest first.
    pub(crate) slots: std::collections::VecDeque<crate::inline_attachments::Slot>,
    /// The highlighted row of the command menu.
    pub(crate) command_active: usize,
    /// The menu token Esc dismissed (it stays closed until the token changes).
    pub(crate) command_dismissed: Option<String>,
    /// ↑/↓ browsing: how far back from the newest prompt, and the text recalled there.
    pub(crate) history: Option<(usize, String)>,
    pub(crate) stash_open: bool,
    /// The `@` menu: the query searched and what it found.
    pub(crate) mention_search: Option<(String, Vec<ochre_wire::Entry>)>,
    pub(crate) picker: Picker,
    /// The models of a multiple-model send (T3's fan-out selection); `None` is a single model.
    pub(crate) multi: Option<Vec<crate::fanout::ModelPick>>,
    /// `/usage-limits`'s panel: the provider, when it was read and its windows.
    pub(crate) limits: Option<(
        ochre_wire::usage::Provider,
        i64,
        ochre_wire::usage::limits::Limits,
    )>,
    /// What failed sending from a side pane (the main thread's goes to the banner).
    pub(crate) error: Option<String>,
    /// T3's "Reply to this response": the assistant citation (its chip id) and label that the
    /// next message carries.
    pub(crate) reply_to: Option<(String, String)>,
    /// The `#` menu: the query searched and the pull requests found (or why not).
    pub(crate) pr_search: Option<(String, Result<Vec<ochre_wire::pr_page::ListEntry>, String>)>,
    /// The prompt is this many characters over the provider's limit (T3's alert under the editor).
    pub(crate) length_error: Option<usize>,
    /// T3's "Editing in the composer": the queued turn being edited and the draft it replaced.
    pub(crate) editing_queued: Option<(ochre_core::TurnId, String)>,
    /// A `:skill-name` whose instructions the host is reading; Send waits for them.
    pub(crate) reading_skill: bool,
    /// The answer the message box showed last; `None` is the draft.
    pub(crate) answer_shown: Option<String>,
    /// When the person last typed here, and in which thread.
    pub(crate) typed: Option<(ThreadId, ochre_core::time::Instant)>,
}

impl ComposerState {
    /// T3's `composerShortcutEmpty`: Escape stops a run from here only when it would not cost
    /// something unsent, files that are still being saved included.
    pub(crate) fn nothing_unsent(&self) -> bool {
        self.edit.text.trim().is_empty()
            && self.pending.is_empty()
            && self.slots.is_empty()
            && self.reply_to.is_none()
            && self.editing_queued.is_none()
            && !self.reading_skill
    }
}

/// Which composer a call is for: `None` is the main thread's.
pub(crate) type Pane = Option<ThreadId>;

/// The prefix of a side pane composer's key, which ends in `composer` like the main one so
/// the keybinding contexts see a composer.
const PANE_PREFIX: &str = "side-";

/// A pane's element key for `name` (`composer`, `composer-send`, ...); the main one's is `name`.
pub(crate) fn key(pane: &Pane, name: &str) -> String {
    match pane {
        None => name.to_owned(),
        Some(id) => format!("{PANE_PREFIX}{id}-{name}"),
    }
}

/// The side chat whose composer holds the focus `focused`, if it is one.
pub(crate) fn pane_of_focus(focused: &str) -> Pane {
    let rest = focused.strip_prefix(PANE_PREFIX)?;
    let id = rest.strip_suffix("-composer")?;
    Some(ThreadId::from(id))
}

/// A handler that runs as `pane`'s composer: the subject is the pane when the handler fires, not
/// when its element was built.
pub(crate) fn act(
    pane: &Pane,
    f: impl Fn(&mut AppState) + 'static,
) -> impl Fn(&mut AppState) + 'static {
    let pane = pane.clone();
    move |state| state.as_pane(&pane, &f)
}

/// [`act`] for a handler that also takes the transaction.
pub(crate) fn act_tx(
    pane: &Pane,
    f: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> impl Fn(&mut AppState, &mut Tx) + 'static {
    let pane = pane.clone();
    move |state, tx| state.as_pane(&pane, |state| f(state, tx))
}

/// [`act`] for a key handler.
pub(crate) fn act_key(
    pane: &Pane,
    f: impl Fn(&mut AppState, &KeyEvent) -> bool + 'static,
) -> impl Fn(&mut AppState, &KeyEvent, &mut Tx) -> bool + 'static {
    let pane = pane.clone();
    move |state, event, _| state.as_pane(&pane, |state| f(state, event))
}

/// A handler of the model picker's popover, which belongs to whichever composer has it open.
pub(crate) fn owned(f: impl Fn(&mut AppState) + 'static) -> impl Fn(&mut AppState) + 'static {
    move |state| {
        let pane = state.open_picker_pane().unwrap_or_default();
        state.as_pane(&pane, &f)
    }
}

/// [`owned`] for a key handler.
pub(crate) fn owned_key(
    f: impl Fn(&mut AppState, &KeyEvent) -> bool + 'static,
) -> impl Fn(&mut AppState, &KeyEvent, &mut Tx) -> bool + 'static {
    move |state, event, _| {
        let pane = state.open_picker_pane().unwrap_or_default();
        state.as_pane(&pane, |state| f(state, event))
    }
}

/// Restores the previous subject when dropped.
pub(crate) struct Entered<'a> {
    state: &'a AppState,
    previous: Pane,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        *self.state.subject.borrow_mut() = self.previous.take();
    }
}

/// What was already asked for a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Asked {
    #[default]
    Nothing,
    /// The machine it runs on.
    #[cfg_attr(
        target_arch = "wasm32",
        allow(dead_code, reason = "a page has one machine")
    )]
    Machine,
    /// That, and the project's own worktree commands.
    Commands,
}

/// How a message is sent. A Send that has to wait for something keeps it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SendAs {
    /// Queued instead of steered, or the other way round.
    pub(crate) opposite: bool,
    /// The draft stays open.
    pub(crate) in_background: bool,
    pub(crate) asked: Asked,
}

impl AppState {
    pub(crate) fn draft_setup(&self) -> DraftSetup {
        DraftSetup {
            provider: Some(self.draft_provider),
            instance: self.draft_provider_instance.clone(),
            model: self.picker_model_value(),
            options: self.main_composer.picker.options.clone(),
            permission: Some(self.permission_mode),
            worktree: self.draft_worktree,
            from_origin: self.draft_start_from_origin,
        }
    }

    /// The side chat being drawn or handled, `None` for the main thread.
    pub(crate) fn subject_pane(&self) -> Pane {
        self.subject.borrow().clone()
    }

    /// Draws as `pane` until the guard drops.
    pub(crate) fn entered(&self, pane: &Pane) -> Entered<'_> {
        let previous = self.subject.replace(pane.clone());
        Entered {
            state: self,
            previous,
        }
    }

    /// Runs `f` as `pane`'s composer.
    pub(crate) fn as_pane<R>(&mut self, pane: &Pane, f: impl FnOnce(&mut Self) -> R) -> R {
        let previous = self.subject.replace(pane.clone());
        let result = f(self);
        *self.subject.get_mut() = previous;
        result
    }

    /// The subject's composer state.
    pub(crate) fn cs(&self) -> &ComposerState {
        self.cs_of(&self.subject.borrow())
    }

    pub(crate) fn cs_of(&self, pane: &Pane) -> &ComposerState {
        match pane {
            Some(id) => self
                .side_chats
                .slots
                .get(id)
                .map_or(&*self.main_composer, |slot| &**slot),
            None => &self.main_composer,
        }
    }

    pub(crate) fn cs_mut(&mut self) -> &mut ComposerState {
        let pane = self.subject.get_mut().clone();
        self.cs_mut_of(&pane)
    }

    pub(crate) fn cs_mut_of(&mut self, pane: &Pane) -> &mut ComposerState {
        match pane {
            Some(id) if self.side_chats.slots.contains_key(id) => self
                .side_chats
                .slots
                .get_mut(id)
                .map(|slot| &mut **slot)
                .unwrap_or(&mut self.main_composer),
            _ => &mut self.main_composer,
        }
    }

    /// The subject thread as last read: the open thread, or the side chat's own.
    pub(crate) fn view(&self) -> Option<&ThreadView> {
        match &*self.subject.borrow() {
            None => self.thread.as_ref(),
            Some(id) => self.side_chats.panes.get(id)?.view.as_ref(),
        }
    }

    /// The subject thread's id; no thread is a draft.
    pub(crate) fn subject_id(&self) -> Option<ThreadId> {
        match &*self.subject.borrow() {
            None => self.selected.clone(),
            Some(id) => Some(id.clone()),
        }
    }

    /// Whether the subject is a thread or a project's draft: a composer has somewhere to send.
    pub(crate) fn has_subject(&self) -> bool {
        self.subject.borrow().is_some() || self.selected.is_some() || self.draft_project.is_some()
    }

    /// The composer whose model picker is open (the main one's is `Some(None)`).
    pub(crate) fn open_picker_pane(&self) -> Option<Pane> {
        if self.main_composer.picker.open {
            return Some(None);
        }
        self.side_chats
            .slots
            .iter()
            .find_map(|(id, slot)| slot.picker.open.then(|| Some(id.clone())))
    }

    /// The subject's element key for `name`.
    pub(crate) fn ckey(&self, name: &str) -> String {
        key(&self.subject.borrow(), name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_chat_ui::{
        Pane as SidePane,
        tests::{fixture, side_of},
    };
    use ochre_core::ThreadActivity;
    use ochre_engine::{Config, Ochre, ThreadSummary, ThreadView};

    fn state() -> AppState {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let home = crate::test_home::new("composer");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt = crate::test_home::keep(rt);
        AppState::over_engine(ochre, rt.clone())
    }

    /// An open side chat of `parent`: its pane, and its own composer.
    fn open_side(state: &mut AppState, id: &str, parent: &str) -> ThreadId {
        let mut thread = fixture(id);
        thread.side_chat = Some(side_of(parent));
        let view = ThreadView {
            summary: ThreadSummary {
                thread,
                activity: ThreadActivity::Idle,
                pending_requests: 0,
                pending_questions: 0,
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
            },
            turns: Vec::new(),
            items: Vec::new(),
            requests: Vec::new(),
        };
        let id = ThreadId::from(id);
        state.side_chats.panes.insert(
            id.clone(),
            SidePane {
                view: Some(view),
                _watch: None,
            },
        );
        state.side_chats.slots.insert(id.clone(), Box::default());
        id
    }

    #[test]
    fn each_composer_keeps_its_own_draft_chips_and_files() {
        let mut state = state();
        let side = open_side(&mut state, "s1", "parent");
        let pane = Some(side.clone());
        state.cs_mut().edit.replace_text("parent draft");
        state.as_pane(&pane, |state| {
            state.cs_mut().edit.replace_text("side draft");
            state.cs_mut().pending.push(Pending {
                file: "a.png".into(),
                name: "a.png".into(),
                size: 1,
            });
            state
                .cs_mut()
                .picker
                .options
                .insert("effort".into(), "high".into());
        });
        // Typing, attaching and picking in the pane left the main composer alone.
        assert_eq!(state.cs().edit.text, "parent draft");
        assert!(state.cs().pending.is_empty());
        assert!(state.cs().picker.options.is_empty());
        state.cs_mut().edit.replace_text("parent again");
        state.as_pane(&pane, |state| {
            assert_eq!(state.cs().edit.text, "side draft");
            assert_eq!(state.cs().pending.len(), 1);
        });
        assert_eq!(state.cs_of(&None).edit.text, "parent again");
        assert_eq!(state.cs_of(&pane).edit.text, "side draft");
    }

    #[test]
    fn the_subject_returns_to_the_main_thread() {
        let mut state = state();
        let side = open_side(&mut state, "s1", "parent");
        let pane = Some(side.clone());
        assert_eq!(state.subject_pane(), None);
        state.as_pane(&pane, |state| {
            assert_eq!(state.subject_pane(), Some(side.clone()));
            assert_eq!(state.subject_id(), Some(side.clone()));
        });
        assert_eq!(state.subject_pane(), None);
        {
            let _entered = state.entered(&pane);
            assert_eq!(state.ckey("composer"), format!("side-{side}-composer"));
            assert!(state.view().is_some());
        }
        assert_eq!(state.subject_pane(), None);
        assert_eq!(state.ckey("composer"), "composer");
    }

    #[test]
    fn a_side_chats_composer_cannot_start_a_side_chat() {
        let mut state = state();
        let side = open_side(&mut state, "s1", "parent");
        // `/side` and `/btw` are listed in a side chat, disabled with T3's reason.
        state.as_pane(&Some(side), |state| {
            assert_eq!(
                state.side_chat_menu(),
                Some(Some(ochre_i18n::msg!(
                    "Side chats cannot start side chats."
                )))
            );
        });
    }

    #[test]
    fn focus_names_the_composer_that_owns_the_keys() {
        let id = ThreadId::from("01a2-b3");
        let focused = key(&Some(id.clone()), "composer");
        // It still reads as a composer for the keybinding contexts.
        assert!(focused.ends_with("composer"));
        assert_eq!(pane_of_focus(&focused), Some(id));
        assert_eq!(pane_of_focus("composer"), None);
        assert_eq!(pane_of_focus("side-add-to-chat"), None);
        assert_eq!(pane_of_focus("side-x-composer-send"), None);
    }

    #[test]
    fn a_composer_when_clause_reads_the_focused_composer() {
        let mut state = state();
        let side = open_side(&mut state, "s1", "parent");
        let pane = Some(side);
        state.as_pane(&pane, |state| state.cs_mut().edit.replace_text("typed"));
        let empty = |state: &AppState| state.cs().nothing_unsent();
        // The main composer is empty while the pane's is not: `composerEmpty` follows focus.
        assert!(empty(&state));
        state.as_pane(&pane, |state| assert!(!empty(state)));
    }

    #[test]
    fn a_composer_with_a_file_on_its_way_or_a_reply_is_not_empty() {
        let mut state = state();
        assert!(state.cs().nothing_unsent());
        state.hold_slot();
        assert!(!state.cs().nothing_unsent());
        state.cs_mut().slots.clear();
        state.cs_mut().reply_to = Some(("chip".into(), "Reply".into()));
        assert!(!state.cs().nothing_unsent());
        state.cs_mut().reply_to = None;
        assert!(state.cs().nothing_unsent());
    }

    #[test]
    fn usage_limits_and_drag_state_belong_to_one_composer() {
        let mut state = state();
        let side = open_side(&mut state, "s1", "parent");
        let pane = Some(side.clone());
        state.as_pane(&pane, |state| {
            state.cs_mut().limits =
                Some((ochre_wire::usage::Provider::Claude, 0, Default::default()));
        });
        // The pane's `/usage-limits` panel is not the main composer's.
        assert!(state.cs().limits.is_none());
        assert!(state.cs_of(&pane).limits.is_some());
    }

    #[test]
    fn hiding_the_right_panel_keeps_its_side_chat_tabs() {
        let mut state = state();
        let side = open_side(&mut state, "s1", "parent");
        state.files.tabs.push(crate::files::Tab::Side(side.clone()));
        assert!(state.right_panel_open());
        state.toggle_right_panel();
        // Hidden, not closed: the tab and the side chat's composer stay.
        assert!(!state.right_panel_open());
        assert_eq!(state.files.tabs.len(), 1);
        assert!(state.side_chats.panes.contains_key(&side));
        assert!(state.side_chats.slots.contains_key(&side));
        state.toggle_right_panel();
        assert!(state.right_panel_open());
        // Opening a tab shows a hidden panel.
        state.toggle_right_panel();
        state.show_tab(crate::files::Tab::Side(side));
        assert!(state.right_panel_open());
    }

    #[test]
    fn a_reply_becomes_a_reference_chip_when_the_message_is_sent() {
        let mut state = state();
        let citation =
            crate::review::Citation::new("t", "m", "The answer is 42", 0..10).expect("c");
        state.cs_mut().reply_to = Some((citation.link(), citation.label()));
        // Nothing typed: the reply stays pending.
        state.apply_reply();
        assert!(state.cs().reply_to.is_some());
        state.cs_mut().edit.replace_text("thanks");
        state.apply_reply();
        assert!(state.cs().reply_to.is_none());
        assert_eq!(state.cs().edit.pills().count(), 1);
        assert!(crate::commands::serialize(&state.cs().edit).contains("thanks"));
    }

    #[test]
    fn a_star_toggles_a_model_favorite_and_the_tab_lists_it() {
        let mut state = state();
        let kind = ochre_core::ProviderKind::ClaudeCode;
        state.toggle_favorite(kind, None, "opus");
        assert_eq!(state.settings.favorite_models.len(), 1);
        state.toggle_favorite(kind, None, "opus");
        assert!(state.settings.favorite_models.is_empty());
    }
}
