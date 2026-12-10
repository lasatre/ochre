//! Whether a stream of key events is a deliberate press of a modifier pair (both Shift keys,
//! both Controls, ...), as T3's `GlobalShiftShortcutWorker` decides it: the pair counts when both
//! keys are down together, once per press, and not when a key was typed since the pair was last
//! fully up (rolled Shifts for consecutive capitals are typing, not a press). Pure logic: no OS.

/// Virtual-key codes of the modifier pairs (T3's `WINDOWS_MODIFIER_PAIR_VIRTUAL_KEYS`).
pub const SHIFT: (u32, u32) = (0xA0, 0xA1);
pub const CONTROL: (u32, u32) = (0xA2, 0xA3);
pub const ALT: (u32, u32) = (0xA4, 0xA5);
pub const META: (u32, u32) = (0x5B, 0x5C);

/// Keys that are not typing: the generic and sided modifiers and the "no key" code.
fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0xFF | 0xA0..=0xA5 | 0x5B | 0x5C)
}

#[derive(Debug)]
pub struct PairDetector {
    left: u32,
    right: u32,
    left_down: bool,
    right_down: bool,
    active: bool,
    typed: bool,
}

impl PairDetector {
    pub fn new(pair: (u32, u32)) -> Self {
        Self {
            left: pair.0,
            right: pair.1,
            left_down: false,
            right_down: false,
            active: false,
            typed: false,
        }
    }

    /// Feeds one key event; true when the pair was just pressed on purpose.
    pub fn key(&mut self, vk: u32, down: bool) -> bool {
        if vk == self.left {
            self.left_down = down;
        } else if vk == self.right {
            self.right_down = down;
        } else if down && !is_modifier(vk) {
            self.typed = true;
        }
        let pressed = self.left_down && self.right_down;
        let trigger = pressed && !self.active && !self.typed;
        self.active = pressed;
        if !self.left_down && !self.right_down {
            self.typed = false;
        }
        trigger
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(events: &[(u32, bool)]) -> usize {
        let mut d = PairDetector::new(SHIFT);
        events.iter().filter(|(vk, down)| d.key(*vk, *down)).count()
    }

    #[test]
    fn both_shifts_together_trigger_once_per_press() {
        // Press left, press right: triggers; releasing and pressing again triggers again.
        assert_eq!(run(&[(0xA0, true), (0xA1, true)]), 1);
        // Lifting one key and pressing it again while the other is held is a new press.
        assert_eq!(
            run(&[(0xA0, true), (0xA1, true), (0xA1, false), (0xA1, true)]),
            2
        );
        assert_eq!(
            run(&[
                (0xA0, true),
                (0xA1, true),
                (0xA0, false),
                (0xA1, false),
                (0xA0, true),
                (0xA1, true)
            ]),
            2
        );
        // Key repeat sends more downs of a held key: still one trigger.
        assert_eq!(
            run(&[(0xA0, true), (0xA1, true), (0xA1, true), (0xA0, true)]),
            1
        );
    }

    #[test]
    fn one_shift_or_the_wrong_pair_never_triggers() {
        assert_eq!(run(&[(0xA0, true), (0xA0, false)]), 0);
        assert_eq!(run(&[(0xA2, true), (0xA3, true)]), 0);
    }

    #[test]
    fn rolled_shifts_while_typing_do_not_trigger() {
        // Typing "AB": Shift down, A, Shift (other) down, B; the overlap is typing.
        assert_eq!(
            run(&[
                (0xA0, true),
                (0x41, true),
                (0x41, false),
                (0xA1, true),
                (0x42, true)
            ]),
            0
        );
        // After both are up, a deliberate press works again.
        assert_eq!(
            run(&[
                (0xA0, true),
                (0x41, true),
                (0xA1, true),
                (0xA0, false),
                (0xA1, false),
                (0xA0, true),
                (0xA1, true)
            ]),
            1
        );
    }

    #[test]
    fn other_modifiers_do_not_count_as_typing() {
        assert_eq!(run(&[(0xA2, true), (0xA0, true), (0xA1, true)]), 1);
    }

    #[test]
    fn the_other_pairs_work_the_same_way() {
        let mut d = PairDetector::new(CONTROL);
        assert!(!d.key(0xA2, true));
        assert!(d.key(0xA3, true));
        let mut d = PairDetector::new(META);
        assert!(!d.key(0x5B, true));
        assert!(d.key(0x5C, true));
    }
}
