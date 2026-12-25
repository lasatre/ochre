//! The Snap Shot settings and the types they use.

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

// ---- what a capture holds ----

/// A rectangle in screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// One element of a window's accessibility tree, in T3's `SnapShotAccessibilityNode` shape.
/// Bounds are pixels of the captured image.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibilityNode {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub bounds: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<AccessibilityState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    pub children: Vec<AccessibilityNode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibilityState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

/// T3's `SnapShotAccessibility`: flat text, or an element tree in captured-image pixels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "kebab-case")]
#[allow(clippy::large_enum_variant, reason = "a snapshot holds one")]
pub enum Accessibility {
    FlatText {
        text: String,
        truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    ElementTree {
        coordinate_space: String,
        image_size: ImageSize,
        truncated: bool,
        root: AccessibilityNode,
    },
}

/// T3's `SnapShotSource`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub kind: String,
    pub captured_at: String,
    pub app_name: String,
    pub window_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessibility: Option<Accessibility>,
    /// The captured app's icon as a `data:image/png;base64,` URL, 64 pixels square (T3's
    /// `appIconDataUrl`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_icon_data_url: Option<String>,
}

impl Source {
    /// The app icon's PNG bytes.
    pub fn app_icon_png(&self) -> Option<Vec<u8>> {
        use base64::Engine as _;
        let data = self
            .app_icon_data_url
            .as_deref()?
            .strip_prefix("data:image/png;base64,")?;
        base64::engine::general_purpose::STANDARD.decode(data).ok()
    }

    /// T3's `snapShotAccessibilityDetails`: what the contents button shows, as JSON for a tree and
    /// as text otherwise.
    pub fn details(&self) -> Option<(String, bool)> {
        match &self.accessibility {
            Some(tree @ Accessibility::ElementTree { .. }) => {
                serde_json::to_string_pretty(tree).ok().map(|s| (s, true))
            }
            Some(Accessibility::FlatText { text, .. }) => Some(text.trim().to_owned())
                .filter(|t| !t.is_empty())
                .map(|t| (t, false)),
            None => self
                .accessible_text
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| (t.to_owned(), false)),
        }
    }

    /// Whether any accessibility data came with it (T3's `snapShotIncludesAccessibility`).
    pub fn includes_accessibility(&self) -> bool {
        self.accessibility.is_some()
            || self
                .accessible_text
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
    }
}

/// A snapshot taken: the PNG, its file name for the attachment, and what was captured.
pub struct Captured {
    pub name: String,
    pub png: Vec<u8>,
    pub source: Source,
    /// Where the window was, for the flash.
    pub bounds: Rect,
}

/// Why nothing was captured.
#[derive(Debug, PartialEq, Eq)]
pub enum Skipped {
    /// No window has focus.
    NoWindow,
    /// The window is Ochre's own.
    OwnWindow,
    Failed(String),
}

/// How Snap Shots work on a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// Ochre watches for a pair of keys and captures the window in use itself.
    Keys,
    /// The desktop holds the shortcut and takes the picture (Wayland), so there is no app text
    /// and no flash.
    Desktop,
    /// The desktop offers no way.
    Missing,
}

/// What a shortcut held by the desktop tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopShortcut {
    Pressed,
    /// The keys the desktop gave it, in the desktop's words; `None` when it has none.
    Keys(Option<String>),
}

/// The attachment beside a Snap Shot image that holds its [`Source`].
pub fn sidecar_name(file: &str) -> String {
    format!("{file}.snapshot.json")
}

/// Reads a sidecar; anything that is not a Snap Shot's data is `None`.
pub fn parse_source(bytes: &[u8]) -> Option<Source> {
    let source: Source = serde_json::from_slice(bytes).ok()?;
    (source.kind == "snap-shot").then_some(source)
}
