//! What a person does over the page, as the protocol's input commands.

use serde_json::{Value, json};

use crate::{Button, Input, KeyStroke, Mods};

pub fn bits(mods: Mods) -> u8 {
    u8::from(mods.alt)
        | u8::from(mods.ctrl) << 1
        | u8::from(mods.meta) << 2
        | u8::from(mods.shift) << 3
}

fn button(button: Button) -> (&'static str, u8) {
    match button {
        Button::Left => ("left", 1),
        Button::Right => ("right", 2),
        Button::Middle => ("middle", 4),
        Button::Back => ("back", 8),
        Button::Forward => ("forward", 16),
    }
}

/// The command for one input, its points divided by `scale` (window points per CSS pixel).
/// `held` is the button that is down.
pub fn command(input: &Input, scale: f32, held: Option<Button>) -> Option<(&'static str, Value)> {
    const MOUSE: &str = "Input.dispatchMouseEvent";
    let css = |v: f32| f64::from(v / scale);
    Some(match input {
        Input::Move { x, y, mods } => {
            let (name, mask) = held.map_or(("none", 0), button);
            (
                MOUSE,
                json!({"type": "mouseMoved", "x": css(*x), "y": css(*y), "button": name,
                    "buttons": mask, "modifiers": bits(*mods)}),
            )
        }
        Input::Button {
            x,
            y,
            button: which,
            down,
            clicks,
            mods,
        } => {
            let (name, mask) = button(*which);
            (
                MOUSE,
                json!({"type": if *down { "mousePressed" } else { "mouseReleased" },
                    "x": css(*x), "y": css(*y), "button": name,
                    "buttons": if *down { mask } else { 0 },
                    "clickCount": clicks, "modifiers": bits(*mods)}),
            )
        }
        Input::Wheel { x, y, dx, dy, mods } => (
            MOUSE,
            json!({"type": "mouseWheel", "x": css(*x), "y": css(*y),
                "deltaX": -css(*dx), "deltaY": -css(*dy), "modifiers": bits(*mods)}),
        ),
        Input::Key(key) => ("Input.dispatchKeyEvent", stroke(key)),
        Input::Compose { text, cursor } => {
            // The protocol counts UTF-16 units.
            let units = |at: usize| text.get(..at).map_or(0, |t| t.encode_utf16().count());
            let (from, to) = cursor.unwrap_or((text.len(), text.len()));
            (
                "Input.imeSetComposition",
                json!({"text": text, "selectionStart": units(from), "selectionEnd": units(to)}),
            )
        }
        Input::Text(text) => ("Input.insertText", json!({"text": text})),
        Input::Paste(_) | Input::Focus(_) => return None,
    })
}

fn stroke(key: &KeyStroke) -> Value {
    let chord = (key.mods.ctrl || key.mods.meta) && !(key.mods.ctrl && key.mods.alt);
    // What the key types: a chord types nothing, Enter types a carriage return.
    let text = match key.key.as_str() {
        _ if chord || !key.down => "",
        "Enter" => "\r",
        k if k.chars().count() == 1 && !(key.mods.alt && k.is_ascii()) => k,
        _ => "",
    };
    let kind = match (key.down, text.is_empty()) {
        (false, _) => "keyUp",
        (true, true) => "rawKeyDown",
        (true, false) => "keyDown",
    };
    let mut event = json!({"type": kind, "key": key.key, "code": key.code,
        "windowsVirtualKeyCode": key_code(&key.key, &key.code), "modifiers": bits(key.mods),
        "autoRepeat": key.repeat});
    if !text.is_empty() {
        event["text"] = text.into();
    }
    if let Some(edit) = edit_command(key) {
        event["commands"] = json!([edit]);
    }
    event
}

/// The editing command of a chord that a browser's window, which this one has not, would run.
fn edit_command(key: &KeyStroke) -> Option<&'static str> {
    let m = key.mods;
    if !key.down || !m.ctrl || m.alt || m.meta {
        return None;
    }
    Some(match (key.key.to_ascii_lowercase().as_str(), m.shift) {
        ("a", false) => "selectAll",
        ("c", false) => "copy",
        ("x", false) => "cut",
        ("z", false) => "undo",
        ("z", true) | ("y", false) => "redo",
        _ => return None,
    })
}

/// The legacy `keyCode` pages still read.
fn key_code(key: &str, code: &str) -> u32 {
    if let Some(letter) = code.strip_prefix("Key").and_then(|k| k.bytes().next()) {
        return letter.into();
    }
    if let Some(digit) = code.strip_prefix("Digit").and_then(|k| k.bytes().next()) {
        return digit.into();
    }
    if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return 111 + n;
    }
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Pause" => 19,
        "Escape" => 27,
        " " => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Insert" => 45,
        "Delete" => 46,
        "ContextMenu" => 93,
        ";" | ":" => 186,
        "=" | "+" => 187,
        "," | "<" => 188,
        "-" | "_" => 189,
        "." | ">" => 190,
        "/" | "?" => 191,
        "`" | "~" => 192,
        "[" | "{" => 219,
        "\\" | "|" => 220,
        "]" | "}" => 221,
        "'" | "\"" => 222,
        _ => match key.as_bytes() {
            [c] if c.is_ascii_alphanumeric() => c.to_ascii_uppercase().into(),
            _ => 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, code: &str, mods: Mods) -> KeyStroke {
        KeyStroke {
            key: name.into(),
            code: code.into(),
            mods,
            down: true,
            repeat: false,
        }
    }

    #[test]
    fn typing_types_and_chords_do_not() {
        let plain = stroke(&key("é", "Digit2", Mods::default()));
        assert_eq!(
            (&plain["type"], &plain["text"]),
            (&json!("keyDown"), &json!("é"))
        );
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let all = stroke(&key("a", "KeyA", ctrl));
        assert_eq!(all["type"], "rawKeyDown");
        assert!(all.get("text").is_none());
        assert_eq!(all["commands"], json!(["selectAll"]));
        assert_eq!(all["windowsVirtualKeyCode"], 65);
        // AltGr arrives as Ctrl and Alt together and types.
        let altgr = Mods {
            ctrl: true,
            alt: true,
            ..Mods::default()
        };
        assert_eq!(stroke(&key("€", "KeyE", altgr))["text"], "€");
        assert_eq!(
            stroke(&key("Enter", "Enter", Mods::default()))["text"],
            "\r"
        );
        assert_eq!(
            stroke(&key("F5", "F5", Mods::default()))["windowsVirtualKeyCode"],
            116
        );
    }

    #[test]
    fn points_become_css_pixels_and_the_wheel_turns_the_other_way() {
        let (_, moved) = command(
            &Input::Move {
                x: 30.0,
                y: 15.0,
                mods: Mods::default(),
            },
            1.5,
            Some(Button::Left),
        )
        .expect("a command");
        assert_eq!((&moved["x"], &moved["y"]), (&json!(20.0), &json!(10.0)));
        assert_eq!(
            (&moved["button"], &moved["buttons"]),
            (&json!("left"), &json!(1))
        );
        let (_, wheel) = command(
            &Input::Wheel {
                x: 0.0,
                y: 0.0,
                dx: 0.0,
                dy: -120.0,
                mods: Mods::default(),
            },
            2.0,
            None,
        )
        .expect("a command");
        assert_eq!(wheel["deltaY"], 60.0);
    }

    #[test]
    fn a_composition_counts_in_utf16() {
        let (_, params) = command(
            &Input::Compose {
                text: "日😀".into(),
                cursor: Some((3, 7)),
            },
            1.0,
            None,
        )
        .expect("a command");
        assert_eq!(
            (&params["selectionStart"], &params["selectionEnd"]),
            (&json!(1), &json!(3))
        );
    }
}
