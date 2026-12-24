//! Keyboard input encoding: a small `Key` enum plus `encode_key`, which turns
//! key presses into the xterm-style byte sequences a PTY expects. Handles the
//! application cursor keys mode (DECCKM / `CSI ?1h`) for arrows and Home/End.

/// A key press, as a GUI would report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// Function key F1-F12.
    F(u8),
    /// A printable character, already adjusted for Shift and the keyboard layout.
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
}

/// Modifier state for a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        ctrl: false,
        alt: false,
        super_key: false,
    };

    pub const fn with_shift() -> Self {
        Self {
            shift: true,
            ..Self::NONE
        }
    }

    pub const fn with_ctrl() -> Self {
        Self {
            ctrl: true,
            ..Self::NONE
        }
    }

    pub const fn with_alt() -> Self {
        Self {
            alt: true,
            ..Self::NONE
        }
    }

    fn any(self) -> bool {
        self.shift || self.ctrl || self.alt
    }

    /// The xterm `CSI 1;<m>` modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
    fn csi_value(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

fn ctrl_byte(ch: char) -> Option<u8> {
    let lower = ch.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        Some(lower as u8 - b'a' + 1)
    } else if ch == '@' || ch == ' ' {
        Some(0)
    } else if ('['..='_').contains(&ch) {
        Some(ch as u8 - 0x40)
    } else if ch == '?' || ch == '8' {
        Some(0x7f)
    } else if ch == '/' {
        Some(0x1f)
    // Terminals send controls for these digits too, such as Ctrl+6 to switch files in Vim.
    } else if ch == '2' {
        Some(0)
    } else if ('3'..='7').contains(&ch) {
        Some(ch as u8 - b'3' + 0x1b)
    } else {
        None
    }
}

/// Encode a key press into the bytes to write to the PTY.
///
/// `app_cursor` should come from the terminal mode (DECCKM): when set, arrows
/// and Home/End use SS3 (`ESC O A`) instead of CSI (`ESC [ A`). Returns an
/// empty vector when the key/modifier combination has no encoding.
pub fn encode_key(key: Key, mods: Modifiers, app_cursor: bool) -> Vec<u8> {
    use Key::*;

    // Alt prefixes the encoding with ESC.
    let mut out: Vec<u8> = Vec::new();
    if mods.alt {
        out.push(0x1b);
    }

    match key {
        Up | Down | Left | Right | Home | End => {
            let final_byte = match key {
                Up => 'A',
                Down => 'B',
                Right => 'C',
                Left => 'D',
                Home => 'H',
                _ => 'F',
            };
            if mods.any() {
                out.extend_from_slice(
                    format!("\x1b[1;{}{final_byte}", mods.csi_value()).as_bytes(),
                );
            } else if app_cursor {
                out.extend_from_slice(format!("\x1bO{final_byte}").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b[{final_byte}").as_bytes());
            }
        }
        Insert | Delete | PageUp | PageDown => {
            let code = match key {
                Insert => 2,
                Delete => 3,
                PageUp => 5,
                _ => 6,
            };
            if mods.any() {
                out.extend_from_slice(format!("\x1b[{code};{}~", mods.csi_value()).as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b[{code}~").as_bytes());
            }
        }
        F(number) => {
            // F1-F4 are SS3 when unmodified, CSI 1;<m> with modifiers.
            let ss3_byte = match number {
                1 => b'P',
                2 => b'Q',
                3 => b'R',
                4 => b'S',
                _ => 0,
            };
            if (1..=4).contains(&number) {
                if mods.any() {
                    out.extend_from_slice(
                        format!("\x1b[1;{}{}", mods.csi_value(), ss3_byte as char).as_bytes(),
                    );
                } else {
                    out.extend_from_slice(format!("\x1bO{}", ss3_byte as char).as_bytes());
                }
            } else if let Some(code) = function_key_code(number) {
                if mods.any() {
                    out.extend_from_slice(format!("\x1b[{code};{}~", mods.csi_value()).as_bytes());
                } else {
                    out.extend_from_slice(format!("\x1b[{code}~").as_bytes());
                }
            } else {
                return Vec::new();
            }
        }
        Enter => out.push(b'\r'),
        Tab => {
            if mods.shift {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                out.push(b'\t');
            }
        }
        Backspace => out.push(0x7f),
        Escape => out.push(0x1b),
        Char(ch) => {
            if mods.ctrl {
                if let Some(byte) = ctrl_byte(ch) {
                    out.push(byte);
                } else {
                    // No encoding for Ctrl + arbitrary character.
                    return Vec::new();
                }
            } else {
                let mut encoded = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut encoded).as_bytes());
            }
        }
    }

    out
}

/// xterm tilde-codes for F5-F12 (there is no 16).
fn function_key_code(number: u8) -> Option<u8> {
    match number {
        5 => Some(15),
        6 => Some(17),
        7 => Some(18),
        8 => Some(19),
        9 => Some(20),
        10 => Some(21),
        11 => Some(23),
        12 => Some(24),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: Key, mods: Modifiers, app_cursor: bool) -> String {
        String::from_utf8(encode_key(key, mods, app_cursor)).expect("encoded keys are ASCII/UTF-8")
    }

    #[test]
    fn arrows() {
        assert_eq!(enc(Key::Up, Modifiers::NONE, false), "\x1b[A");
        assert_eq!(enc(Key::Down, Modifiers::NONE, false), "\x1b[B");
        assert_eq!(enc(Key::Left, Modifiers::NONE, true), "\x1bOD");
        assert_eq!(enc(Key::Right, Modifiers::NONE, true), "\x1bOC");
        assert_eq!(enc(Key::Right, Modifiers::NONE, false), "\x1b[C");
    }

    #[test]
    fn home_end_with_app_cursor() {
        assert_eq!(enc(Key::Home, Modifiers::NONE, false), "\x1b[H");
        assert_eq!(enc(Key::End, Modifiers::NONE, true), "\x1bOF");
    }

    #[test]
    fn modified_arrows_use_csi() {
        assert_eq!(enc(Key::Left, Modifiers::with_ctrl(), false), "\x1b[1;5D");
        assert_eq!(enc(Key::Right, Modifiers::with_shift(), true), "\x1b[1;2C");
        assert_eq!(
            enc(
                Key::Up,
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                false
            ),
            "\x1b[1;6A"
        );
        assert_eq!(enc(Key::Home, Modifiers::with_ctrl(), true), "\x1b[1;5H");
    }

    #[test]
    fn navigation_tilde_keys() {
        assert_eq!(enc(Key::PageUp, Modifiers::NONE, false), "\x1b[5~");
        assert_eq!(enc(Key::PageDown, Modifiers::NONE, false), "\x1b[6~");
        assert_eq!(enc(Key::Insert, Modifiers::NONE, false), "\x1b[2~");
        assert_eq!(enc(Key::Delete, Modifiers::NONE, false), "\x1b[3~");
        assert_eq!(enc(Key::Delete, Modifiers::with_ctrl(), false), "\x1b[3;5~");
    }

    #[test]
    fn function_keys() {
        assert_eq!(enc(Key::F(1), Modifiers::NONE, false), "\x1bOP");
        assert_eq!(enc(Key::F(4), Modifiers::NONE, true), "\x1bOS");
        assert_eq!(enc(Key::F(1), Modifiers::with_shift(), false), "\x1b[1;2P");
        assert_eq!(enc(Key::F(5), Modifiers::NONE, false), "\x1b[15~");
        assert_eq!(enc(Key::F(6), Modifiers::NONE, false), "\x1b[17~");
        assert_eq!(enc(Key::F(12), Modifiers::NONE, false), "\x1b[24~");
        // Alt prepends ESC on top of the CSI sequence, as xterm does.
        assert_eq!(
            enc(Key::F(10), Modifiers::with_alt(), false),
            "\x1b\x1b[21;3~"
        );
        assert_eq!(enc(Key::F(13), Modifiers::NONE, false), "");
    }

    #[test]
    fn control_keys() {
        assert_eq!(enc(Key::Enter, Modifiers::NONE, false), "\r");
        assert_eq!(enc(Key::Tab, Modifiers::NONE, false), "\t");
        assert_eq!(enc(Key::Tab, Modifiers::with_shift(), false), "\x1b[Z");
        assert_eq!(enc(Key::Backspace, Modifiers::NONE, false), "\x7f");
        assert_eq!(enc(Key::Escape, Modifiers::NONE, false), "\x1b");
    }

    /// T3 #62684: what terminals send for `/` and the digits, such as Ctrl+6 in Vim.
    #[test]
    fn control_with_slash_and_digits() {
        let ctrl = |c| enc(Key::Char(c), Modifiers::with_ctrl(), false);
        assert_eq!(ctrl('/'), "\x1f");
        let digits: Vec<String> = ('2'..='8').map(ctrl).collect();
        assert_eq!(
            digits,
            ["\0", "\x1b", "\x1c", "\x1d", "\x1e", "\x1f", "\x7f"]
        );
    }

    #[test]
    fn characters_with_modifiers() {
        assert_eq!(enc(Key::Char('x'), Modifiers::NONE, false), "x");
        assert_eq!(enc(Key::Char('A'), Modifiers::NONE, false), "A");
        assert_eq!(enc(Key::Char('a'), Modifiers::with_ctrl(), false), "\x01");
        assert_eq!(enc(Key::Char('C'), Modifiers::with_ctrl(), false), "\x03");
        assert_eq!(enc(Key::Char(' '), Modifiers::with_ctrl(), false), "\x00");
        assert_eq!(enc(Key::Char('['), Modifiers::with_ctrl(), false), "\x1b");
        assert_eq!(enc(Key::Char('x'), Modifiers::with_alt(), false), "\x1bx");
        assert_eq!(
            enc(
                Key::Char('a'),
                Modifiers {
                    ctrl: true,
                    alt: true,
                    ..Modifiers::NONE
                },
                false
            ),
            "\x1b\x01"
        );
        assert_eq!(enc(Key::Enter, Modifiers::with_alt(), false), "\x1b\r");
        assert_eq!(enc(Key::Char('é'), Modifiers::NONE, false), "é");
    }
}
