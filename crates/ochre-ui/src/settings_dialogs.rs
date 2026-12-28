//! State and dialogs of the settings parity features: the archive and unpin confirmations and
//! the quit shortcut's confirmation. Pages that need more state keep it in their own module's
//! struct under [`Extra`].

use ochre_core::time::Instant;
use std::time::Duration;

use crate::dialog::Dialog;
use ochre_core::ThreadId;
use ochre_i18n::{jsx, t};
use ochre_wire::settings::ConfirmQuit;
use rune::{El, KeyEvent, Tx, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::AppState;

/// A thread action waiting for T3's confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ThreadConfirm {
    Archive(ThreadId),
    Unpin(ThreadId),
}

/// T3's `QUIT_DOUBLE_PRESS_MS` and `QUIT_HOLD_DURATION_MS`.
const DOUBLE_PRESS: Duration = Duration::from_millis(500);
const HOLD: Duration = Duration::from_millis(1200);
/// The Q key's virtual key code.
const VK_Q: u32 = 0x51;

/// The quit shortcut's press in progress (T3's `QuitHold`).
#[derive(Default)]
pub(crate) struct QuitPress {
    last_press: Option<Instant>,
    /// Hold mode: when the key went down, while it is held.
    held_since: Option<Instant>,
    /// The hint on screen and when it goes.
    hint: Option<(ConfirmQuit, Instant)>,
    next_check: f64,
}

#[cfg(test)]
impl QuitPress {
    pub(crate) fn hints(&self) -> bool {
        self.hint.is_some()
    }
}

#[derive(Default)]
pub(crate) struct Extra {
    /// The pop-up or context menu on screen.
    pub(crate) menu: Option<crate::app_menu::OpenMenu>,
    pub(crate) thread_confirm: Option<ThreadConfirm>,
    /// Where a field types whose machine or dialog has just gone.
    pub(crate) nowhere: rune::TextEdit,
    pub(crate) quit: QuitPress,
    pub(crate) stop_key: crate::stop_key::StopKey,
    /// The question before closing while work runs.
    pub(crate) closing: Option<crate::close_ui::Asking>,
    pub(crate) snooze: crate::snooze_ui::SnoozeEdits,
    pub(crate) proactive: crate::proactive_ui::Proactive,
    pub(crate) a11y: crate::a11y_ui::Announcer,
    /// The broadcast mode the diffs and the window titles are drawn for.
    pub(crate) broadcast: bool,
    pub(crate) licenses: crate::licenses_ui::Licenses,
    pub(crate) models: crate::provider_models_ui::ModelsUi,
    pub(crate) instances: crate::provider_instance_ui::Instances,
    pub(crate) generators: crate::text_generators_ui::Generators,
    pub(crate) scm: crate::scm_hosts_ui::Hosts,
    pub(crate) secrets: crate::secrets_ui::Secrets,
    /// When the window lost focus, while timed toasts are paused.
    pub(crate) toasts_paused_at: Option<f64>,
    /// The keybindings problems already warned about, so each shows once.
    pub(crate) keybindings_warned: String,
    pub(crate) cli_path: crate::cli_path::CliPath,
    /// The programs "Open in" lists, as the host last answered.
    pub(crate) editors: ochre_wire::editors::Available,
    pub(crate) programs: crate::open_in_settings::Programs,
    /// The variant each theme collection's card shows for light and for dark.
    pub(crate) theme_variants: std::collections::HashMap<String, (Option<String>, Option<String>)>,
    /// The themes ticked in the remove-from-collection dialog.
    pub(crate) theme_remove_sel: std::collections::BTreeSet<String>,
    pub(crate) settings_search: crate::settings_search::SettingsSearch,
    /// A setting to scroll to once its Settings page shows.
    pub(crate) setting_scroll: Option<String>,
    pub(crate) mcp_use: crate::mcp_use_ui::McpUse,
    pub(crate) workspace: crate::workspace_ui::WorkspaceUi,
    pub(crate) found_servers: crate::tools_ui::FoundServers,
    pub(crate) archive_search: rune::TextEdit,
    pub(crate) groups: crate::groups_ui::GroupsUi,
    pub(crate) stop_watch: Option<crate::now_rows::StopWatch>,
    /// The next paste joins the tiles only (Ctrl+Shift+V).
    pub(crate) paste_plain: bool,
    pub(crate) removal: Option<crate::inline_attachments::Removal>,
    /// How the open draft began, before anything was chosen for it.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) draft_began: crate::composer::DraftSetup,
    /// The base chosen for a draft on another machine, used if this one has it too.
    pub(crate) wanted_base: Option<(ochre_core::ProjectId, String)>,
    /// Where the keyboard was in each thread seen.
    pub(crate) focus_owners: crate::thread_focus::Owners,
    pub(crate) background_work: crate::background_work_ui::BackgroundWorkUi,
    pub(crate) history_waits: crate::thread_loading::Waits,
    pub(crate) sent: crate::sent_now::SentNow,
    pub(crate) held: crate::held_keys::Held,
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    thread_confirm(state, kit, overlays);
    quit_hint(state, kit, overlays);
    overlays.extend(crate::stop_key::hint(state, kit));
    crate::machines::dialogs(state, kit, overlays);
    crate::text_generators_ui::dialogs(state, kit, overlays);
    crate::open_in_settings::dialogs(state, kit, overlays);
    crate::secrets_ui::dialogs(state, kit, overlays);
    crate::mcp_use_ui::dialog(state, kit, overlays);
    crate::workspace_ui::dialog(state, kit, overlays);
    crate::groups_ui::dialogs(state, kit, overlays);
    crate::inline_attachments::dialog(state, kit, overlays);
}

impl AppState {
    /// Ctrl+Q (T3's quit shortcut): quits at once, after two presses, or after a hold,
    /// as "Quit shortcut" in Settings says, or asks first while work runs. `true` when the press
    /// was Ctrl+Q.
    pub(crate) fn quit_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if !event.mods.ctrl || event.mods.alt || event.mods.shift || !event.is_command('q') {
            return false;
        }
        let now = Instant::now();
        let quit = &mut self.extra.quit;
        // Auto-repeat while the key is still down is not another press.
        if quit.held_since.is_some() && self.key_is_down(VK_Q) == Some(true) {
            return true;
        }
        if self.extra.closing.is_some() {
            return true;
        }
        // While work would stop, that question is the only one: no hold or second press before it.
        if self.ask_before_close(tx) {
            self.extra.quit = QuitPress::default();
            return true;
        }
        let quit = &mut self.extra.quit;
        let double = quit
            .last_press
            .is_some_and(|at| now.duration_since(at) <= DOUBLE_PRESS);
        quit.last_press = Some(now);
        quit.held_since = None;
        quit.hint = None;
        if double {
            tx.quit();
            return true;
        }
        match self.settings.confirm_quit {
            ConfirmQuit::Direct => tx.quit(),
            ConfirmQuit::DoubleClick => {
                quit.hint = Some((ConfirmQuit::DoubleClick, now + DOUBLE_PRESS));
            }
            ConfirmQuit::Hold => {
                quit.held_since = Some(now);
                quit.hint = Some((ConfirmQuit::Hold, now + HOLD + Duration::from_millis(600)));
            }
        }
        true
    }

    /// Hold mode's timer and the hint's end.
    pub(crate) fn quit_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let released =
            self.extra.quit.held_since.is_some() && self.key_is_down(VK_Q) == Some(false);
        let quit = &mut self.extra.quit;
        let now = Instant::now();
        let mut changed = false;
        if let Some(since) = quit.held_since {
            if released {
                quit.held_since = None;
                quit.hint = None;
                changed = true;
            } else if now.duration_since(since) >= HOLD {
                // Work may have started since the press.
                *quit = QuitPress::default();
                self.quit_or_ask(tx);
                return true;
            }
        }
        if quit.hint.is_some_and(|(_, until)| now >= until) {
            quit.hint = None;
            quit.held_since = None;
            changed = true;
        }
        if quit.hint.is_some() {
            crate::app::wake_every(clock, &mut quit.next_check, 0.05, tx);
        }
        changed
    }
}

/// T3's `QuitHoldOverlay`: a pill that says how to finish quitting.
fn quit_hint(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some((mode, _)) = state.extra.quit.hint else {
        return;
    };
    let shortcut = "Ctrl+Q";
    let message = match mode {
        ConfirmQuit::DoubleClick => t!("Press {shortcut} again to quit", shortcut = shortcut),
        _ => t!(
            "Hold {shortcut} or press twice to quit",
            shortcut = shortcut
        ),
    };
    overlays.push(press_hint(kit, "quit-hint", message));
}

/// The pill that says which key finishes what the last press began.
pub(crate) fn press_hint(kit: &Kit, key: &'static str, message: String) -> El {
    let style = rune::TextStyle {
        size: 20.0,
        weight: 700.0,
        line_height: 28.0,
        ..kit.ty.body
    };
    row()
        .key(key)
        .role("status")
        .label(message.clone())
        .absolute(0.0, 0.0)
        .w_full()
        .pt(120.0)
        .justify_center()
        .child(
            row()
                .px(32.0)
                .py(14.0)
                .radius(999.0)
                .fill(kit.c.text_base.alpha(0.95))
                .child(text(message).font(style).color(kit.c.bg_base)),
        )
}

fn title_of(state: &AppState, id: &ThreadId) -> String {
    state
        .threads
        .iter()
        .chain(state.archived.iter())
        .find(|s| &s.thread.id == id)
        .map(crate::view::non_empty_title)
        .unwrap_or_default()
}

fn thread_confirm(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(state) = state.asker(|s| s.extra.thread_confirm.is_some()) else {
        return;
    };
    let owner = crate::owner::Owner::of(state);
    let Some(confirm) = &state.extra.thread_confirm else {
        return;
    };
    let (id, archive) = match confirm {
        ThreadConfirm::Archive(id) => (id, true),
        ThreadConfirm::Unpin(id) => (id, false),
    };
    let title = title_of(state, id);
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(owner.act(|state| state.extra.thread_confirm = None))
                .build(kit),
        )
        .child(
            Button::new(if archive {
                t!("Archive thread")
            } else {
                t!("Unpin thread")
            })
            .on_press(owner.act(|state| match state.extra.thread_confirm.take() {
                Some(ThreadConfirm::Archive(id)) => state.archive_thread_now(id),
                Some(ThreadConfirm::Unpin(id)) => {
                    state.shelve_now(id, ochre_wire::threads::ShelfAction::Unpin)
                }
                None => {}
            }))
            .build(kit)
            .key("thread-confirm-ok"),
        );
    let dialog = if archive {
        Dialog::new(
            "thread-confirm",
            t!("Archive thread \"{title}\"?", title = title.as_str()),
        )
    } else {
        Dialog::new(
            "thread-confirm",
            t!("Unpin thread \"{title}\"?", title = title.as_str()),
        )
        .description(t!("This will move the thread out of your pinned section."))
    };
    dialog
        .width(440.0)
        .fit()
        .open(true)
        .on_close(owner.act(|state| state.extra.thread_confirm = None))
        .child(actions)
        .build(kit, overlays);
}
