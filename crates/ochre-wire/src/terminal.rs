//! A terminal screen as it crosses the wire: runs of equally styled text, one character per
//! cell, so a client rebuilds the cell grid exactly (a wide character is followed by its blank
//! spacer cell). After the first full frame a host sends only the rows that changed.

use ochre_core::ThreadId;
use serde::{Deserialize, Serialize};

pub const FLAG_BOLD: u8 = 1;
pub const FLAG_ITALIC: u8 = 2;
pub const FLAG_UNDERLINE: u8 = 4;
pub const FLAG_INVERSE: u8 = 8;

/// Welcome's install and sign-in shells live under this pseudo thread.
pub const SETUP_THREAD_ID: &str = "onboarding-agent-setup";
/// A provider's login terminal lives under this pseudo thread, named `auth:<target key>`.
pub const AUTH_THREAD_ID: &str = "ochre-provider-login";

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
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub cols: usize,
    pub rows: usize,
    pub cursor: Cursor,
    /// How many lines of scrollback the viewport is scrolled up by.
    pub display_offset: usize,
    pub title: String,
    /// `Some` once the shell has exited.
    pub exit_status: Option<i32>,
    /// Lines of scrollback above the screen.
    #[serde(default)]
    pub history: usize,
    /// Application cursor keys mode: how arrow keys are encoded.
    #[serde(default)]
    pub app_cursor: bool,
    /// `None`: `lines` holds every row. `Some`: `lines` holds only these rows (in this order),
    /// to be applied over the screen the client already has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<Vec<usize>>,
    pub lines: Vec<Vec<Run>>,
}

/// A point in a terminal's buffer: `row` 0 is the top visible row, negative rows reach into
/// scrollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellPoint {
    pub row: i32,
    pub col: usize,
}

/// A fingerprint of one row, so a host can tell which rows a client already has.
pub fn row_hash(runs: &[Run]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut put = |byte: u8| {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    for run in runs {
        run.text.bytes().for_each(&mut put);
        run.fg.iter().chain(&run.bg).copied().for_each(&mut put);
        put(run.flags);
        put(0xff);
    }
    hash
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

pub const DEFAULT_FOREGROUND: Rgb = Rgb::new(0xc5, 0xc8, 0xc6);
pub const DEFAULT_BACKGROUND: Rgb = Rgb::new(0x1d, 0x1f, 0x21);

/// One cell of the visible grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenCell {
    /// The character; a wide character's spacer cell is `' '`.
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Colors are already swapped for inverse cells.
    pub inverse: bool,
}

impl Default for ScreenCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: DEFAULT_FOREGROUND,
            bg: DEFAULT_BACKGROUND,
            bold: false,
            italic: false,
            underline: false,
            inverse: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenRow {
    pub cells: Vec<ScreenCell>,
}

/// The cell grid a client draws, rebuilt from frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    pub rows_cells: Vec<ScreenRow>,
    pub cursor: Cursor,
    pub display_offset: usize,
}

fn row_of(runs: &[Run], cols: usize) -> ScreenRow {
    let mut cells = Vec::with_capacity(cols);
    for run in runs {
        let (fg, bg) = (
            Rgb::new(run.fg[0], run.fg[1], run.fg[2]),
            Rgb::new(run.bg[0], run.bg[1], run.bg[2]),
        );
        for ch in run.text.chars() {
            cells.push(ScreenCell {
                ch,
                fg,
                bg,
                bold: run.flags & FLAG_BOLD != 0,
                italic: run.flags & FLAG_ITALIC != 0,
                underline: run.flags & FLAG_UNDERLINE != 0,
                inverse: run.flags & FLAG_INVERSE != 0,
            });
        }
    }
    cells.resize(cols, ScreenCell::default());
    ScreenRow { cells }
}

impl Screen {
    /// Every row of a full frame; `None` for a frame that holds only changed rows.
    pub fn from_frame(frame: &TerminalFrame) -> Option<Screen> {
        if frame.changed.is_some() || frame.lines.len() != frame.rows {
            return None;
        }
        Some(Screen {
            cols: frame.cols,
            rows: frame.rows,
            rows_cells: frame.lines.iter().map(|l| row_of(l, frame.cols)).collect(),
            cursor: frame.cursor,
            display_offset: frame.display_offset,
        })
    }

    /// Takes in a frame over this screen. `false`: the frame is a delta this screen cannot take
    /// (other size, or a row out of range), so the client must ask for a full one.
    pub fn apply(&mut self, frame: &TerminalFrame) -> bool {
        let Some(changed) = &frame.changed else {
            return match Screen::from_frame(frame) {
                Some(full) => {
                    *self = full;
                    true
                }
                None => false,
            };
        };
        if frame.cols != self.cols
            || frame.rows != self.rows
            || changed.len() != frame.lines.len()
            || changed.iter().any(|row| *row >= self.rows)
        {
            return false;
        }
        for (row, runs) in changed.iter().zip(&frame.lines) {
            self.rows_cells[*row] = row_of(runs, self.cols);
        }
        self.cursor = frame.cursor;
        self.display_offset = frame.display_offset;
        true
    }

    /// The visible text, one string per visible row.
    pub fn text(&self) -> String {
        self.rows_cells
            .iter()
            .map(|row| row.cells.iter().map(|c| c.ch).collect::<String>())
            .map(|line| line.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// `terminal_scroll`: positive lines go up into scrollback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalScrollParams {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub lines: i32,
}

/// `terminal_selection_text`: the text between two points of the buffer, scrollback included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSelectionParams {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub start: CellPoint,
    pub end: CellPoint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalText {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalIdList {
    pub ids: Vec<String>,
}

/// `run_chat_command`: type a command into a terminal of the thread, opening it when needed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCommandParams {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub command: String,
}
