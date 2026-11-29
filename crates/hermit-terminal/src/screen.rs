//! Plain-data snapshot types: the UI (rune) never touches alacritty types.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color as VteColor, CursorShape as VteCursorShape};

use crate::palette::{self, Rgb};

/// A point in the terminal buffer, viewport-relative: row 0 is the top visible
/// row, negative rows reach into scrollback above the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPoint {
    pub row: i32,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Beam,
    Underline,
    /// Box outline, typically when the terminal loses focus.
    Hollow,
    Hidden,
}

impl From<VteCursorShape> for CursorShape {
    fn from(value: VteCursorShape) -> Self {
        match value {
            VteCursorShape::Block => Self::Block,
            VteCursorShape::Beam => Self::Beam,
            VteCursorShape::Underline => Self::Underline,
            VteCursorShape::HollowBlock => Self::Hollow,
            VteCursorShape::Hidden => Self::Hidden,
        }
    }
}

/// Cursor state for the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorInfo {
    /// Viewport-relative row (0 = top visible row).
    pub row: usize,
    pub col: usize,
    pub shape: CursorShape,
    pub visible: bool,
}

/// One cell of the visible grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenCell {
    /// The character; wide-character spacer cells are rendered as `' '`.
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
            fg: palette::DEFAULT_FOREGROUND,
            bg: palette::DEFAULT_BACKGROUND,
            bold: false,
            italic: false,
            underline: false,
            inverse: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenRow {
    pub cells: Vec<ScreenCell>,
}

/// A plain-data copy of the visible screen plus cursor and scroll state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    pub rows_cells: Vec<ScreenRow>,
    pub cursor: CursorInfo,
    /// How many lines of scrollback the viewport is scrolled up by.
    pub display_offset: usize,
}

impl Screen {
    /// The visible text, one string per visible row.
    pub fn text(&self) -> String {
        self.rows_cells
            .iter()
            .map(|row| {
                let mut line = String::new();
                for cell in &row.cells {
                    line.push(cell.ch);
                }
                line.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether the visible text contains `needle`.
    pub fn text_contains(&self, needle: &str) -> bool {
        self.text().contains(needle)
    }
}

/// Build a snapshot from the visible viewport of a `Term`.
pub(crate) fn snapshot<T: EventListener>(term: &Term<T>) -> Screen {
    let grid = term.grid();
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let display_offset = grid.display_offset();
    let overrides = term.colors();
    let show_cursor = term.mode().contains(TermMode::SHOW_CURSOR);

    let mut rows_cells = Vec::with_capacity(rows);
    for row in 0..rows {
        let line = Line(row as i32 - display_offset as i32);
        let mut cells = Vec::with_capacity(cols);
        for col in 0..cols {
            let cell = &grid[line][Column(col)];
            let flags = cell.flags;
            let mut fg = palette::resolve_color(cell.fg, overrides);
            let mut bg = palette::resolve_color(cell.bg, overrides);
            // Bold maps base ANSI colors to their bright variant, like xterm and alacritty.
            if flags.contains(Flags::BOLD)
                && let VteColor::Named(named) = cell.fg
                && named as usize <= 15
            {
                fg = palette::resolve_color(VteColor::Named(named.to_bright()), overrides);
            }
            let inverse = flags.contains(Flags::INVERSE);
            if inverse {
                std::mem::swap(&mut fg, &mut bg);
            }
            cells.push(ScreenCell {
                ch: cell.c,
                fg,
                bg,
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underline: flags.contains(Flags::UNDERLINE),
                inverse,
            });
        }
        rows_cells.push(ScreenRow { cells });
    }

    let cursor_point = grid.cursor.point;
    let cursor_row = (cursor_point.line.0 + display_offset as i32).clamp(0, rows as i32 - 1);
    let shape = CursorShape::from(term.cursor_style().shape);
    let cursor = CursorInfo {
        row: cursor_row as usize,
        col: cursor_point.column.0.min(cols.saturating_sub(1)),
        shape,
        visible: show_cursor && shape != CursorShape::Hidden,
    };

    Screen {
        cols,
        rows,
        rows_cells,
        cursor,
        display_offset,
    }
}
