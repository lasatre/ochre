//! Whether a key is held right now, for the dictation shortcut's Hold mode: the window system
//! reports key presses but not releases, so the release is read from the keyboard's own state.
//! Nothing is sent, blocked or changed; the state is only read.

/// The virtual-key code of a shortcut key as Ochre's keybinding rules name it (`d`, `5`, `f9`,
/// `space`, ...), or `None` for a key this does not know.
pub fn virtual_key(name: &str) -> Option<u32> {
    let name = name.to_ascii_lowercase();
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_lowercase() {
            return Some(u32::from(c.to_ascii_uppercase()));
        }
        if c.is_ascii_digit() {
            return Some(u32::from(c));
        }
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1);
    }
    Some(match name.as_str() {
        "space" | " " => 0x20,
        "enter" => 0x0D,
        "tab" => 0x09,
        "backspace" => 0x08,
        "escape" => 0x1B,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "arrowleft" => 0x25,
        "arrowup" => 0x26,
        "arrowright" => 0x27,
        "arrowdown" => 0x28,
        "`" => 0xC0,
        "-" => 0xBD,
        "=" => 0xBB,
        "[" => 0xDB,
        "]" => 0xDD,
        "\\" => 0xDC,
        ";" => 0xBA,
        "'" => 0xDE,
        "," => 0xBC,
        "." => 0xBE,
        "/" => 0xBF,
        _ => return None,
    })
}

/// Whether [`key_down`] can tell: not under Wayland, where only the window in use gets keys.
pub fn readable() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        !crate::linux::wayland()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Whether the key is down now; `None` where the keyboard cannot be read (see [`readable`]).
pub fn key_down(vk: u32) -> Option<bool> {
    #[cfg(windows)]
    {
        Some(crate::win::keys::is_down(vk))
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::x11::key_down(vk)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = vk;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_virtual_keys() {
        assert_eq!(virtual_key("d"), Some(0x44));
        assert_eq!(virtual_key("D"), Some(0x44));
        assert_eq!(virtual_key("5"), Some(0x35));
        assert_eq!(virtual_key("f1"), Some(0x70));
        assert_eq!(virtual_key("f24"), Some(0x87));
        assert_eq!(virtual_key("f25"), None);
        assert_eq!(virtual_key("space"), Some(0x20));
        assert_eq!(virtual_key("arrowup"), Some(0x26));
        assert_eq!(virtual_key("nonsense"), None);
    }
}
