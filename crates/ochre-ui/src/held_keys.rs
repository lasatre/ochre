//! Which keys are down, as the window hears them: Linux lets no window ask the keyboard itself
//! (Wayland has no such call), so presses and releases are counted as they arrive.

use rune::KeyEvent;

use crate::app::AppState;

#[derive(Default)]
pub(crate) struct Held {
    down: Vec<Down>,
    /// Whether a key has come this way at all: until then nothing is known.
    heard: bool,
}

struct Down {
    key: u32,
    /// Pressed with Ctrl: it counts as up once Ctrl is, since a dialog the press opened can
    /// keep the release from the window's root.
    with_ctrl: bool,
}

impl Held {
    fn press(&mut self, keys: impl Iterator<Item = u32>, with_ctrl: bool) {
        self.heard = true;
        for key in keys {
            self.down.retain(|d| d.key != key);
            self.down.push(Down { key, with_ctrl });
        }
    }

    fn release(&mut self, keys: impl Iterator<Item = u32>) {
        for key in keys {
            self.down.retain(|d| d.key != key);
        }
    }

    pub(crate) fn ctrl_released(&mut self) {
        self.down.retain(|d| !d.with_ctrl);
    }

    /// Another window has the keyboard: no release comes here.
    pub(crate) fn clear(&mut self) {
        self.down.clear();
    }

    fn is_down(&self, key: u32) -> Option<bool> {
        self.heard.then(|| self.down.iter().any(|d| d.key == key))
    }
}

impl AppState {
    fn virtual_keys(&self, event: &KeyEvent) -> Vec<u32> {
        crate::keys::event_keys(event)
            .iter()
            .filter_map(|name| self.platform.virtual_key(name))
            .collect()
    }

    pub(crate) fn note_key_press(&mut self, event: &KeyEvent) {
        if cfg!(target_os = "linux") {
            let keys = self.virtual_keys(event);
            self.extra.held.press(keys.into_iter(), event.mods.ctrl);
        }
    }

    pub(crate) fn note_key_release(&mut self, event: &KeyEvent) {
        if cfg!(target_os = "linux") {
            let keys = self.virtual_keys(event);
            self.extra.held.release(keys.into_iter());
        }
    }

    /// Whether a key is down now; `None` where nobody can tell.
    pub(crate) fn key_is_down(&self, key: u32) -> Option<bool> {
        self.platform
            .key_down(key)
            .or_else(|| self.extra.held.is_down(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_down_from_its_press_to_its_release() {
        let mut held = Held::default();
        assert_eq!(held.is_down(0x1b), None);
        held.press([0x1b].into_iter(), false);
        held.press([0x1b].into_iter(), false);
        assert_eq!(held.is_down(0x1b), Some(true));
        held.release([0x1b].into_iter());
        assert_eq!(held.is_down(0x1b), Some(false));
        held.press([0x51].into_iter(), true);
        held.press([0x44].into_iter(), false);
        held.ctrl_released();
        assert_eq!(
            (held.is_down(0x51), held.is_down(0x44)),
            (Some(false), Some(true))
        );
        held.clear();
        assert_eq!(held.is_down(0x44), Some(false));
    }
}
