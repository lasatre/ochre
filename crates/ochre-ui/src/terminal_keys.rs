//! The terminal on a touch screen: a line to type on, since a canvas brings up no soft keyboard,
//! and T3's row of the keys such a keyboard lacks (`ThreadTerminalScreen.tsx`).

use ochre_client::TerminalInput;
use ochre_i18n::t;
use ochre_wire::terminal_keys::{Key, Modifiers, encode_key};
use rune::{El, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::broadcast::TextInput;
use crate::icons;
use crate::view::glyph;

/// The modifier that goes with the next key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Held {
    Ctrl,
    Alt,
}

#[derive(Clone, Copy)]
enum Press {
    Key(Key),
    Text(&'static str),
    Hold(Held),
    Paste,
}

/// T3's order, with Ctrl+C on a key of its own: it is what stops a command.
const KEYS: [(&str, &str, Press); 15] = [
    ("up", "\u{2191}", Press::Key(Key::Up)),
    ("down", "\u{2193}", Press::Key(Key::Down)),
    ("left", "\u{2190}", Press::Key(Key::Left)),
    ("right", "\u{2192}", Press::Key(Key::Right)),
    ("interrupt", "^C", Press::Text("\u{3}")),
    ("esc", "esc", Press::Key(Key::Escape)),
    ("ctrl", "CTRL", Press::Hold(Held::Ctrl)),
    ("alt", "ALT", Press::Hold(Held::Alt)),
    ("tab", "tab", Press::Key(Key::Tab)),
    ("clear", "CLEAR", Press::Text("\u{c}")),
    ("tilde", "~", Press::Text("~")),
    ("pipe", "|", Press::Text("|")),
    ("slash", "/", Press::Text("/")),
    ("dash", "-", Press::Text("-")),
    ("paste", "", Press::Paste),
];

fn modifiers(held: Option<Held>) -> Modifiers {
    match held {
        Some(Held::Ctrl) => Modifiers::with_ctrl(),
        Some(Held::Alt) => Modifiers::with_alt(),
        None => Modifiers::NONE,
    }
}

/// What a key sends with `held`.
fn sent(press: Press, held: Option<Held>, app_cursor: bool) -> Vec<u8> {
    match press {
        Press::Key(key) => encode_key(key, modifiers(held), app_cursor),
        Press::Text(typed) => match (held, typed.chars().next()) {
            (Some(_), Some(c)) if !c.is_control() => {
                encode_key(Key::Char(c), modifiers(held), app_cursor)
            }
            _ => typed.as_bytes().to_vec(),
        },
        Press::Hold(_) | Press::Paste => Vec::new(),
    }
}

impl AppState {
    fn terminal_send(&mut self, bytes: Vec<u8>) {
        if let Some(id) = self.active_terminal_id().filter(|_| !bytes.is_empty()) {
            let typed = String::from_utf8_lossy(&bytes).into_owned();
            self.pane_input(&id, TerminalInput::Write(typed));
        }
    }

    /// Scrolls the terminal a line for each line's height the finger has gone.
    pub(crate) fn pan_terminal(&mut self, terminal_id: &str, drag: &rune::Drag, line: f32) {
        if drag.phase == rune::Phase::Down {
            self.phone.terminal_pan = 0.0;
            return;
        }
        let lines = ((drag.dy - self.phone.terminal_pan) / line).trunc();
        if lines != 0.0 {
            self.phone.terminal_pan += lines * line;
            self.pane_input(terminal_id, TerminalInput::Scroll(lines as i32));
        }
    }

    fn app_cursor(&self) -> bool {
        self.active_terminal_id()
            .and_then(|id| self.pane_state(&id))
            .is_some_and(|pane| pane.app_cursor)
    }

    fn terminal_press(&mut self, press: Press, tx: &mut Tx) {
        match press {
            Press::Hold(held) => {
                self.phone.held_key = (self.phone.held_key != Some(held)).then_some(held);
            }
            Press::Paste => tx.request_paste(),
            _ => {
                let held = self.phone.held_key.take();
                self.terminal_send(sent(press, held, self.app_cursor()));
            }
        }
    }

    /// The line goes to the shell with its Enter; an empty one is Enter alone.
    fn terminal_line_sent(&mut self) {
        let mut line = self.phone.terminal_line.text.clone();
        self.phone.terminal_line.replace_text("");
        line.push('\r');
        self.terminal_send(line.into_bytes());
    }

    /// A held modifier takes the next character out of the line and sends it as a chord.
    fn terminal_line_changed(&mut self) {
        let Some(held) = self.phone.held_key else {
            return;
        };
        let line = &self.phone.terminal_line.text;
        let Some(typed) = line.chars().last() else {
            return;
        };
        let rest = line[..line.len() - typed.len_utf8()].to_owned();
        self.phone.held_key = None;
        self.phone.terminal_line = TextEdit::new(rest);
        self.terminal_send(encode_key(
            Key::Char(typed),
            modifiers(Some(held)),
            self.app_cursor(),
        ));
    }

    fn terminal_line_key(&mut self, event: &KeyEvent) -> bool {
        // Backspace on an empty line is the shell's: a program may hold text of its own.
        if matches!(event.key, rune::Key::Backspace) && self.phone.terminal_line.text.is_empty() {
            self.terminal_send(vec![0x7f]);
            return true;
        }
        false
    }
}

pub(crate) fn rows(state: &AppState, kit: &Kit) -> El {
    let mut keys = row()
        .key("terminal-keys")
        .w_full()
        .h(44.0)
        .px(4.0)
        .gap(4.0)
        .center_y()
        .scroll_x();
    for (id, label, press) in KEYS {
        let held = matches!(press, Press::Hold(h) if state.phone.held_key == Some(h));
        let said = match press {
            Press::Paste => t!("Paste", context = "verb"),
            _ if id == "interrupt" => "Ctrl+C".to_owned(),
            _ => label.to_owned(),
        };
        let face = match press {
            Press::Paste => glyph(&icons::COPY, 16.0, kit.c.icon_base),
            _ => text(label).font(kit.ty.small_medium).color(if held {
                kit.c.text_inverse
            } else {
                kit.c.text_base
            }),
        };
        keys = keys.child(
            el().key(format!("terminal-key-{id}"))
                .role("button")
                .label(said)
                .checked(held)
                .h(40.0)
                .min_w(44.0)
                .px(10.0)
                .center()
                .radius(kit.radius.md)
                .fill(if held {
                    kit.c.bg_inverse
                } else {
                    kit.c.layer_02
                })
                // The line keeps the keyboard.
                .preserve_focus_on_press(true)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.terminal_press(press, tx)
                })
                .child(face),
        );
    }
    col()
        .key("terminal-touch")
        .w_full()
        .fill(kit.c.bg_base)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .pb(4.0)
        .child(keys)
        .child(
            row()
                .w_full()
                .px(8.0)
                .gap(8.0)
                .center_y()
                .child(
                    TextInput::new(&state.phone.terminal_line)
                        .label(t!("Type a command"))
                        .placeholder(t!("Type a command"))
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut state.phone.terminal_line)
                        .on_change(|state: &mut AppState, _| state.terminal_line_changed())
                        .on_submit(|state: &mut AppState, _| state.terminal_line_sent())
                        .on_key(|state: &mut AppState, event, _| state.terminal_line_key(event))
                        .build(kit)
                        .key("terminal-line")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    el().key("terminal-line-send")
                        .role("button")
                        .label(t!("Send"))
                        .size(44.0, 44.0)
                        .center()
                        .radius(22.0)
                        .fill(kit.c.bg_accent)
                        .preserve_focus_on_press(true)
                        .on_press_tx(|state: &mut AppState, _: &mut Tx| state.terminal_line_sent())
                        .child(glyph(&icons::ARROW_UP, 18.0, kit.c.submit_fg)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_send_what_a_terminal_expects() {
        assert_eq!(sent(Press::Key(Key::Up), None, false), b"\x1b[A");
        assert_eq!(sent(Press::Key(Key::Up), None, true), b"\x1bOA");
        assert_eq!(sent(Press::Key(Key::Escape), None, false), b"\x1b");
        assert_eq!(sent(Press::Text("\u{3}"), None, false), [3]);
        // The interrupt key is Ctrl+C with any modifier held.
        assert_eq!(sent(Press::Text("\u{3}"), Some(Held::Alt), false), [3]);
        assert_eq!(sent(Press::Text("/"), None, false), b"/");
        assert_eq!(sent(Press::Text("-"), Some(Held::Alt), false), b"\x1b-");
        assert_eq!(
            sent(Press::Key(Key::Right), Some(Held::Ctrl), false),
            b"\x1b[1;5C"
        );
    }
}
