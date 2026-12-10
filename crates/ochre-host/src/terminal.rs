use ochre_core::ThreadId;
use ochre_engine::terminal::Terminal;
use ochre_wire::{
    Cursor, CursorShape, FLAG_BOLD, FLAG_INVERSE, FLAG_ITALIC, FLAG_UNDERLINE, Run, TerminalFrame,
};

/// The terminal's visible screen as runs of equally styled text.
pub fn frame(thread_id: &ThreadId, terminal_id: &str, terminal: &Terminal) -> TerminalFrame {
    let screen = terminal.snapshot();
    let lines = screen
        .rows_cells
        .iter()
        .map(|row| {
            let mut runs: Vec<Run> = Vec::new();
            for cell in &row.cells {
                let flags = [
                    (cell.bold, FLAG_BOLD),
                    (cell.italic, FLAG_ITALIC),
                    (cell.underline, FLAG_UNDERLINE),
                    (cell.inverse, FLAG_INVERSE),
                ]
                .iter()
                .filter(|(on, _)| *on)
                .fold(0, |flags, (_, bit)| flags | bit);
                let (fg, bg) = (
                    [cell.fg.r, cell.fg.g, cell.fg.b],
                    [cell.bg.r, cell.bg.g, cell.bg.b],
                );
                match runs.last_mut() {
                    Some(run) if run.fg == fg && run.bg == bg && run.flags == flags => {
                        run.text.push(cell.ch);
                    }
                    _ => runs.push(Run {
                        text: cell.ch.to_string(),
                        fg,
                        bg,
                        flags,
                    }),
                }
            }
            runs
        })
        .collect();
    TerminalFrame {
        thread_id: thread_id.clone(),
        terminal_id: terminal_id.to_owned(),
        cols: screen.cols,
        rows: screen.rows,
        cursor: Cursor {
            row: screen.cursor.row,
            col: screen.cursor.col,
            shape: match screen.cursor.shape {
                ochre_engine::terminal::CursorShape::Block => CursorShape::Block,
                ochre_engine::terminal::CursorShape::Beam => CursorShape::Beam,
                ochre_engine::terminal::CursorShape::Underline => CursorShape::Underline,
                ochre_engine::terminal::CursorShape::Hollow => CursorShape::Hollow,
                ochre_engine::terminal::CursorShape::Hidden => CursorShape::Hidden,
            },
            visible: screen.cursor.visible,
        },
        display_offset: screen.display_offset,
        title: terminal.title(),
        exit_status: terminal.exit_status(),
        lines,
    }
}
