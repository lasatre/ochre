//! The keyboard: which key a keycode is, and whether it is held.

use std::sync::Mutex;

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::Server;

/// The keysyms of every keycode, for all layouts and levels.
pub(super) struct Keymap {
    first: u8,
    per_code: usize,
    syms: Vec<u32>,
}

impl Keymap {
    pub(super) fn read(connection: &RustConnection) -> Option<Self> {
        let setup = connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let reply = connection
            .get_keyboard_mapping(first, last - first + 1)
            .ok()?
            .reply()
            .ok()?;
        Some(Self {
            first,
            per_code: usize::from(reply.keysyms_per_keycode).max(1),
            syms: reply.keysyms,
        })
    }

    fn codes(&self) -> impl Iterator<Item = (u8, &[u32])> {
        (self.first..=u8::MAX).zip(self.syms.chunks(self.per_code))
    }

    /// The modifier a keycode is, as the virtual-key code `chord` works with; any other key is 0.
    pub(super) fn modifier(&self, code: u32) -> u32 {
        let sym = u8::try_from(code)
            .ok()
            .and_then(|code| code.checked_sub(self.first))
            .and_then(|at| self.syms.get(usize::from(at) * self.per_code));
        match sym {
            Some(0xffe1) => 0xa0,
            Some(0xffe2) => 0xa1,
            Some(0xffe3) => 0xa2,
            Some(0xffe4) => 0xa3,
            Some(0xffe9 | 0xffe7) => 0xa4,
            // AltGr is the right Alt.
            Some(0xffea | 0xffe8 | 0xfe03) => 0xa5,
            Some(0xffeb) => 0x5b,
            Some(0xffec) => 0x5c,
            _ => 0,
        }
    }

    /// The keycodes of a virtual key. On a layout without it (a Cyrillic one has no D) it is the
    /// key that has it on a US keyboard.
    fn of_virtual(&self, vk: u32) -> Vec<u8> {
        let Some(sym) = keysym(vk) else {
            return Vec::new();
        };
        let found: Vec<u8> = self
            .codes()
            .filter(|(_, syms)| syms.contains(&sym))
            .map(|(code, _)| code)
            .collect();
        if found.is_empty() {
            us_keycode(vk).into_iter().collect()
        } else {
            found
        }
    }
}

/// The keysym of a virtual key that `keys::virtual_key` can name.
fn keysym(vk: u32) -> Option<u32> {
    Some(match vk {
        0x41..=0x5a => vk + 0x20,
        0x30..=0x39 | 0x20 => vk,
        0x70..=0x87 => 0xffbe + (vk - 0x70),
        0x0d => 0xff0d,
        0x09 => 0xff09,
        0x08 => 0xff08,
        0x1b => 0xff1b,
        0x2d => 0xff63,
        0x2e => 0xffff,
        0x24 => 0xff50,
        0x23 => 0xff57,
        0x21 => 0xff55,
        0x22 => 0xff56,
        0x25..=0x28 => 0xff51 + (vk - 0x25),
        0xc0 => u32::from(b'`'),
        0xbd => u32::from(b'-'),
        0xbb => u32::from(b'='),
        0xdb => u32::from(b'['),
        0xdd => u32::from(b']'),
        0xdc => u32::from(b'\\'),
        0xba => u32::from(b';'),
        0xde => u32::from(b'\''),
        0xbc => u32::from(b','),
        0xbe => u32::from(b'.'),
        0xbf => u32::from(b'/'),
        _ => return None,
    })
}

/// Where a letter or digit is on a US keyboard: the kernel's key number plus 8.
fn us_keycode(vk: u32) -> Option<u8> {
    let key = u8::try_from(vk).ok()?;
    [
        (&b"1234567890"[..], 10),
        (b"QWERTYUIOP", 24),
        (b"ASDFGHJKL", 38),
        (b"ZXCVBNM", 52),
    ]
    .into_iter()
    .find_map(|(row, first)| {
        let at = row.iter().position(|k| *k == key)?;
        u8::try_from(at).ok().map(|at| first + at)
    })
}

struct Reader {
    server: Server,
    keymap: Keymap,
}

/// Kept open: a held key is asked about many times a second.
static READER: Mutex<Option<Reader>> = Mutex::new(None);

pub(crate) fn key_down(vk: u32) -> Option<bool> {
    let mut reader = READER.lock().unwrap_or_else(|e| e.into_inner());
    if reader.is_none() {
        let server = Server::connect()?;
        let keymap = Keymap::read(&server.connection)?;
        *reader = Some(Reader { server, keymap });
    }
    let down = reader.as_mut().and_then(|reader| reader.down(vk));
    if down.is_none() {
        // The server went away or does not know the key; a new connection finds out.
        *reader = None;
    }
    down
}

impl Reader {
    fn down(&mut self, vk: u32) -> Option<bool> {
        while let Some(event) = self.server.connection.poll_for_event().ok()? {
            if matches!(event, Event::MappingNotify(_)) {
                self.keymap = Keymap::read(&self.server.connection)?;
            }
        }
        let codes = self.keymap.of_virtual(vk);
        if codes.is_empty() {
            return None;
        }
        let held = self.server.connection.query_keymap().ok()?.reply().ok()?;
        Some(
            codes
                .into_iter()
                .any(|code| held.keys[usize::from(code / 8)] & (1 << (code % 8)) != 0),
        )
    }
}

#[cfg(test)]
mod keymap_tests {
    use super::*;

    #[test]
    fn a_key_is_found_by_its_meaning_and_else_by_its_place() {
        let mut syms = vec![0; 248 * 2];
        let mut set = |code: usize, pair: [u32; 2]| {
            syms[(code - 8) * 2..][..2].copy_from_slice(&pair);
        };
        // An AZERTY keyboard has its A where a US one has Q.
        set(24, [0x61, 0x41]);
        // A Cyrillic letter where a US keyboard has D.
        set(40, [0x6d7, 0x6f7]);
        set(50, [0xffe1, 0]);
        set(62, [0xffe2, 0]);
        let map = Keymap {
            first: 8,
            per_code: 2,
            syms,
        };
        assert_eq!(map.of_virtual(0x41), [24]);
        assert_eq!(map.of_virtual(0x44), [40]);
        assert_eq!((map.modifier(50), map.modifier(62)), (0xa0, 0xa1));
        assert_eq!((map.modifier(24), map.modifier(3)), (0, 0));
    }
}
