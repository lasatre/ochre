//!! The Snap Shot settings and the types they use.

use serde::{Deserialize, Serialize};

/// The modifier pair of the shortcut (T3's `SnapShotModifier`); Shift is T3's default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Modifier {
    #[default]
    Shift,
    Meta,
    Control,
    Alt,
}

impl Modifier {
    pub const ALL: [Modifier; 4] = [
        Modifier::Shift,
        Modifier::Meta,
        Modifier::Control,
        Modifier::Alt,
    ];

    pub fn keys(self) -> (u32, u32) {
        match self {
            Modifier::Shift => (0xA0, 0xA1),
            Modifier::Meta => (0x5B, 0x5C),
            Modifier::Control => (0xA2, 0xA3),
            Modifier::Alt => (0xA4, 0xA5),
        }
    }
}

/// T3's `SnapShotSound`: "Whoosh" (soft-pop, the default) or "Click" (camera-shutter).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sound {
    #[default]
    SoftPop,
    CameraShutter,
}

/// T3's client settings `snapShot*`, off by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapShotSettings {
    pub enabled: bool,
    pub include_accessibility: bool,
    pub shortcut: Modifier,
    pub play_sound: bool,
    pub sound: Sound,
    pub flash: bool,
}

impl Default for SnapShotSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            include_accessibility: true,
            shortcut: Modifier::Shift,
            play_sound: true,
            sound: Sound::SoftPop,
            flash: true,
        }
    }
}
