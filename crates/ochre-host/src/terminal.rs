use ochre_core::ThreadId;
use ochre_engine::terminal::Terminal;
use ochre_wire::{
    Cursor, CursorShape, FLAG_BOLD, FLAG_INVERSE, FLAG_ITALIC, FLAG_UNDERLINE, Run, TerminalFrame,
    row_hash,
};

/// The terminal's whole visible screen as runs of equally styled text, one character per cell.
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
        history: terminal.history_lines(),
        app_cursor: terminal.app_cursor(),
        changed: None,
        lines,
    }
}

/// What one client has been sent of one terminal: the size and a fingerprint of each row, and the
/// rest of the frame.
#[derive(Default)]
pub struct Sent {
    size: (usize, usize),
    rows: Vec<u64>,
    header: Option<String>,
}

/// The part of `full` the client does not have yet, and what to remember of it. `None`: the client
/// already holds exactly this.
pub fn delta(mut full: TerminalFrame, sent: &mut Sent) -> Option<TerminalFrame> {
    let rows: Vec<u64> = full.lines.iter().map(|runs| row_hash(runs)).collect();
    let header = format!(
        "{:?}{}{:?}{}{}{}",
        full.cursor,
        full.display_offset,
        full.exit_status,
        full.history,
        full.app_cursor,
        full.title
    );
    let same_size = sent.size == (full.cols, full.rows) && sent.rows.len() == rows.len();
    if same_size {
        let changed: Vec<usize> = (0..rows.len())
            .filter(|i| rows[*i] != sent.rows[*i])
            .collect();
        if changed.is_empty() && sent.header.as_deref() == Some(header.as_str()) {
            return None;
        }
        let mut lines = std::mem::take(&mut full.lines).into_iter().enumerate();
        full.lines = changed
            .iter()
            .filter_map(|want| lines.find(|(i, _)| i == want).map(|(_, l)| l))
            .collect();
        full.changed = Some(changed);
    }
    *sent = Sent {
        size: (full.cols, full.rows),
        rows,
        header: Some(header),
    };
    Some(full)
}
