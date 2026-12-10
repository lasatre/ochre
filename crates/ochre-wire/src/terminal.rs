//! A terminal screen as it crosses the wire: runs of equally styled text, not cells.

use serde::{Deserialize, Serialize};

pub const FLAG_BOLD: u8 = 1;
pub const FLAG_ITALIC: u8 = 2;
pub const FLAG_UNDERLINE: u8 = 4;
pub const FLAG_INVERSE: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorShape {
    Block,
    Beam,
    Underline,
    Hollow,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub shape: CursorShape,
    pub visible: bool,
}

/// Consecutive cells with one style. Colors are already swapped for inverse cells.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub text: String,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    #[serde(default, skip_serializing_if = "is_zero")]
    pub flags: u8,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// The visible screen of one terminal, with what a client needs to draw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalFrame {
    pub thread_id: ochre_core::ThreadId,
    pub terminal_id: String,
    pub cols: usize,
    pub rows: usize,
    pub cursor: Cursor,
    /// How many lines of scrollback the viewport is scrolled up by.
    pub display_offset: usize,
    pub title: String,
    /// `Some` once the shell has exited.
    pub exit_status: Option<i32>,
    pub lines: Vec<Vec<Run>>,
}
