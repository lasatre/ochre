//! Asking before the window closes while that would stop work (Ochre only: T3 asks about the
//! quit shortcut alone).

use crate::dialog::Dialog;
use ochre_i18n::t;
use ochre_wire::closing::{Work, WorkKind, asks_first};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::{AppState, Incoming};

/// The threads, runs and terminals named before "and N more".
const NAMED: usize = 3;
/// How often the open dialog looks again, in seconds.
const LOOK_AGAIN: f64 = 1.0;

/// The question on screen.
pub(crate) struct Asking {
    /// What would stop, as last looked; empty once the work ended by itself.
    pub(crate) work: Vec<Work>,
    looking: bool,
    next_look: f64,
}

impl AppState {
    /// Shows the question when closing would stop work, or when it already shows. `false`: the
    /// window may close. Closing stops this computer's work only, so its state asks.
    pub(crate) fn ask_before_close(&mut self, tx: &mut Tx) -> bool {
        if self.place.is_some() {
            let mut asks = false;
            self.on_machine(&None, tx, |here, tx| asks = here.ask_before_close(tx));
            if asks {
                self.bring_forward(&None, tx);
                tx.focus_when_shown("close-keep-open", true);
            }
            return asks;
        }
        if self.extra.closing.is_none() {
            let work = if self.settings.confirm_close_while_working {
                self.platform.closing_stops()
            } else {
                None
            };
            let enabled = self.settings.confirm_close_while_working;
            if !asks_first(enabled, work.as_deref()) {
                return false;
            }
            self.extra.closing = Some(Asking {
                work: work.unwrap_or_default(),
                looking: false,
                next_look: self.clock + LOOK_AGAIN,
            });
            self.browser_focus_parent();
            tx.focus_when_shown("close-keep-open", true);
        }
        // The taskbar closes a minimized window too: its question must be seen.
        self.platform.focus_own_window();
        true
    }

    /// Quits, or asks first. What the quit shortcut does once its own press is complete.
    pub(crate) fn quit_or_ask(&mut self, tx: &mut Tx) {
        if !self.ask_before_close(tx) {
            tx.quit();
        }
    }

    /// Keeps the open question true: what ended leaves the list.
    pub(crate) fn closing_tick(&mut self, clock: f64, tx: &mut Tx) {
        let Some(asking) = self.extra.closing.as_mut() else {
            return;
        };
        if clock < asking.next_look || asking.looking {
            tx.wake_at(asking.next_look.max(clock + 0.1));
            return;
        }
        asking.looking = true;
        crate::app::wake_every(clock, &mut asking.next_look, LOOK_AGAIN, tx);
        let (platform, sender, wake) = (
            self.platform.clone(),
            self.sender.clone(),
            self.wake.clone(),
        );
        self.spawn_blocking(move || {
            let work = platform.closing_stops().unwrap_or_default();
            let apply = Box::new(move |state: &mut AppState| state.closing_is(work));
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    fn closing_is(&mut self, work: Vec<Work>) {
        if let Some(asking) = self.extra.closing.as_mut() {
            asking.looking = false;
            asking.work = work;
        }
    }
}

fn name_of(work: &Work) -> String {
    match (work.name.trim(), work.kind) {
        ("", WorkKind::Terminal) => t!("Terminal"),
        ("", WorkKind::Workflow) => t!("Workflow"),
        ("", _) => t!("Untitled thread"),
        (name, _) => name.to_owned(),
    }
}

fn kind_of(kind: WorkKind) -> String {
    match kind {
        WorkKind::Turn => t!("Working"),
        WorkKind::Queued => t!("Queued"),
        WorkKind::Background => t!("Background work"),
        WorkKind::Workflow => t!("Workflow"),
        WorkKind::Terminal => t!("Terminal"),
    }
}

fn list(work: &[Work], kit: &Kit) -> El {
    col()
        .key("close-work")
        .w_full()
        .px(16.0)
        .gap(6.0)
        .children(work.iter().take(NAMED).enumerate().map(|(i, w)| {
            row()
                .key(format!("close-work-{i}"))
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text(name_of(w))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(kind_of(w.kind))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
        }))
        .children((work.len() > NAMED).then(|| {
            text(t!("and {count} more", count = work.len() - NAMED))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
        }))
}

pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(asking) = &state.extra.closing else {
        return;
    };
    let ended = asking.work.is_empty();
    let actions = row()
        .key("close-actions")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .flex_wrap()
        .justify_end()
        .child(
            Button::new(t!("Keep open"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.closing = None)
                .build(kit)
                .key("close-keep-open")
                .default_button()
                .press_on_return(),
        )
        .child(
            Button::new(if ended {
                t!("Close Ochre")
            } else {
                t!("Close anyway")
            })
            .variant(if ended {
                ButtonVariant::default()
            } else {
                ButtonVariant::Danger
            })
            .on_press_tx(|_: &mut AppState, tx: &mut Tx| tx.quit())
            .build(kit)
            .key(if ended { "close-now" } else { "close-anyway" })
            .press_on_return(),
        );
    Dialog::new("close-window", t!("Close Ochre?"))
        .description(if ended {
            t!("The work has finished. Closing Ochre no longer stops anything.")
        } else {
            t!("Work is still running. Closing Ochre stops it:")
        })
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.extra.closing = None)
        .child(
            col()
                .w_full()
                .children((!ended).then(|| list(&asking.work, kit)))
                .child(actions),
        )
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::settings::ConfirmQuit;
    use rune::{Key, KeyEvent, Mods};
    use std::sync::{Arc, Mutex};

    type Stops = Arc<Mutex<Option<Vec<Work>>>>;

    fn work(names: &[&str]) -> Option<Vec<Work>> {
        let one = |name: &&str| Work {
            kind: WorkKind::Turn,
            name: (*name).to_owned(),
        };
        Some(names.iter().map(one).collect())
    }

    /// A window that owns `stops`.
    fn window(stops: &Stops) -> AppState {
        let rt = crate::test_home::keep(tokio::runtime::Runtime::new().expect("runtime"));
        let home = crate::test_home::new("closing");
        let ochre = rt
            .block_on(ochre_engine::Ochre::open(ochre_engine::Config {
                home: home.clone(),
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let mut state = AppState::over_engine(ochre, rt.clone());
        let stops = stops.clone();
        state.platform = Arc::new(
            crate::NativePlatform::new(home, rt.clone())
                .with_closing(Arc::new(move || stops.lock().expect("stops").clone())),
        );
        state
    }

    fn press_quit(state: &mut AppState) {
        let event = KeyEvent {
            key: Key::Command('q'),
            mods: Mods {
                ctrl: true,
                cmd: true,
                ..Mods::default()
            },
        };
        assert!(state.quit_key(&event, &mut Tx::default()));
    }

    #[test]
    fn the_window_asks_while_it_owns_work_and_not_twice() {
        let stops = Stops::default();
        let mut state = window(&stops);
        assert!(
            !state.ask_before_close(&mut Tx::default()),
            "another process is the host"
        );
        *stops.lock().expect("stops") = work(&[]);
        assert!(!state.ask_before_close(&mut Tx::default()), "nothing runs");
        *stops.lock().expect("stops") = work(&["One"]);
        state.settings.confirm_close_while_working = false;
        assert!(
            !state.ask_before_close(&mut Tx::default()),
            "the setting is off"
        );
        state.settings.confirm_close_while_working = true;
        assert!(state.ask_before_close(&mut Tx::default()));
        let kit = crate::theme::look(&state.settings.appearance, false)
            .kit
            .clone();
        let mut overlays = Vec::new();
        dialog(&state, &kit, &mut overlays);
        assert_eq!(overlays.len(), 2, "the scrim and the dialog");
        // A second close keeps the question, also once the work has ended.
        assert!(state.ask_before_close(&mut Tx::default()));
        *stops.lock().expect("stops") = work(&[]);
        for _ in 0..500 {
            if state
                .extra
                .closing
                .as_ref()
                .is_some_and(|a| a.work.is_empty())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            let clock = state.clock + 2.0;
            let _ = state.poll(clock, &mut Tx::default());
        }
        let asking = state.extra.closing.as_ref().expect("it stays open");
        assert!(asking.work.is_empty(), "and says that the work ended");
        assert!(state.ask_before_close(&mut Tx::default()));
        state.extra.closing = None;
        assert!(!state.ask_before_close(&mut Tx::default()));
    }

    #[test]
    fn the_quit_shortcut_asks_one_question() {
        let stops = Stops::default();
        let mut state = window(&stops);
        for mode in [
            ConfirmQuit::Direct,
            ConfirmQuit::Hold,
            ConfirmQuit::DoubleClick,
        ] {
            state.settings.confirm_quit = mode;
            *stops.lock().expect("stops") = work(&["One"]);
            press_quit(&mut state);
            assert!(state.extra.closing.is_some(), "{mode:?}");
            assert!(!state.extra.quit.hints(), "{mode:?}: no hint beside it");
            press_quit(&mut state);
            assert!(state.extra.closing.is_some(), "{mode:?}: a second press");
            state.extra.closing = None;
        }
        // Without work the shortcut's own way of asking is back.
        *stops.lock().expect("stops") = work(&[]);
        press_quit(&mut state);
        assert!(state.extra.closing.is_none() && state.extra.quit.hints());
    }
}
