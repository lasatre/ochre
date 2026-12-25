//! What the UI and a page without a window of its own say to each other.

use std::sync::Arc;

/// Takes a picture of the page (width, height, RGBA) on any thread and gives a buffer back to
/// be filled again.
pub type FrameSink = Arc<dyn Fn(u32, u32, Vec<u8>) -> Vec<u8> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

/// A key as the DOM names it (`KeyboardEvent.key` and `.code`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyStroke {
    pub key: String,
    pub code: String,
    pub mods: Mods,
    pub down: bool,
    pub repeat: bool,
}

/// What a person did over a page. Points are the window's, from the page's top left corner.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Move {
        x: f32,
        y: f32,
        mods: Mods,
    },
    Button {
        x: f32,
        y: f32,
        button: Button,
        down: bool,
        clicks: u32,
        mods: Mods,
    },
    /// Positive turns move the page's content right and down.
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        mods: Mods,
    },
    Key(KeyStroke),
    /// An input method's unfinished text and the part it marks, in bytes.
    Compose {
        text: String,
        cursor: Option<(usize, usize)>,
    },
    /// Finished text.
    Text(String),
    /// The window's clipboard text, to be pasted.
    Paste(String),
    Focus(bool),
}

/// `alert`, `confirm`, `prompt` or `beforeunload`, as the protocol names them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDialog {
    pub kind: String,
    pub message: String,
    /// What a prompt's field starts with.
    pub text: String,
}

/// What lies under a right press.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuTarget {
    pub link: Option<String>,
    pub editable: bool,
    pub selection: bool,
}

/// The download of a browser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Install {
    #[default]
    Idle,
    /// Bytes; a `total` of 0 is not known yet.
    Running {
        done: u64,
        total: u64,
    },
    Failed(String),
}

/// Why no page can be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// There is no browser to run.
    Missing,
    /// The system does not let the browser put its pages in a sandbox, and it is never run
    /// without one.
    NoSandbox,
    /// The browser ended at once; its last words.
    Failed(String),
}
