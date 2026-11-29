use std::rc::Rc;

use ochre_engine::terminal::{
    CursorShape, DEFAULT_BACKGROUND, DEFAULT_FOREGROUND, Rgb, ScreenCell, ScreenRow,
};
use rune::{Color, Cursor, Drag, El, GridRow, Phase, Span, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;

pub(crate) fn terminal_drawer(state: &AppState, kit: &Kit) -> El {
    let resize_handle = el()
        .key("terminal-resize")
        .w_full()
        .h(4.0)
        .fill(kit.c.bg_deep)
        .hit()
        .cursor(Cursor::ResizeNs)
        .on_drag(|state: &mut AppState, drag: &mut Drag, _| resize_terminal_drawer(state, drag));
    let tool = |icon: &'static rune::Icon, label: &'static str, key: &'static str| {
        el().role("button")
            .label(label)
            .help(label)
            .key(key)
            .size(22.0, 22.0)
            .center()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .focusable(true)
            .child(rune::icon(icon, 13.0).color(kit.c.icon_muted))
    };
    // T3 shows no title bar, only a few tools at the top right of the terminal.
    let toolbar = row()
        .w_full()
        .h(26.0)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .on_drag(|state: &mut AppState, drag: &mut Drag, _| resize_terminal_drawer(state, drag))
        .child(el().grow(1.0))
        .child(
            tool(
                &icons::CHEVRON_DOWN,
                "Hide terminal (Ctrl+`); the shell keeps running",
                "terminal-hide",
            )
            .on_press_tx(|state: &mut AppState, tx| state.hide_terminal(tx)),
        )
        .child(
            tool(
                &icons::TRASH,
                "Close terminal (ends the shell)",
                "terminal-close",
            )
            .on_press_tx(|state: &mut AppState, tx| state.close_terminal(tx)),
        );
    let content = col()
        .key("terminal-surface")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(kit.c.bg_deep)
        .child(terminal_screen(state, kit));

    col()
        .key("terminal-drawer")
        .w_full()
        .h(state.terminal_height)
        .shrink()
        .min_h(0.0)
        .fill(kit.c.bg_deep)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .child(resize_handle)
        .child(toolbar)
        .child(content)
}

fn resize_terminal_drawer(state: &mut AppState, drag: &mut Drag) {
    match drag.phase {
        Phase::Down => drag.data = state.terminal_height,
        Phase::Move => state.terminal_height = (drag.data - drag.dy).clamp(140.0, 560.0),
        Phase::Up if drag.cancelled() => state.terminal_height = drag.data,
        Phase::Up => {}
    }
}

fn terminal_screen(state: &AppState, kit: &Kit) -> El {
    let Some(screen) = &state.terminal_screen else {
        return col().w_full().h_full().center().child(
            text("Starting terminal…")
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    };
    let cell_w = rune::text::measure("M", &[], kit.ty.mono, None).0.max(1.0);
    let cell_h = kit.ty.mono.line_px().max(1.0);
    let rows = screen
        .rows_cells
        .iter()
        .map(|row| Rc::new(terminal_row(row, kit)))
        .collect::<Vec<_>>();
    let mut grid = rune::grid(
        screen.cols.min(u16::MAX as usize) as u16,
        cell_w,
        cell_h,
        rows,
    )
    .key("terminal-input")
    .label("Terminal output. Type to send keys to the shell.")
    .w(screen.cols as f32 * cell_w)
    .h(screen.rows_cells.len() as f32 * cell_h)
    .focusable(true)
    .focus_ring(1.0, 0.0, kit.c.border_focus)
    .on_key(|state: &mut AppState, event, tx| state.terminal_key(event, tx))
    .on_wheel(|state: &mut AppState, event, tx| {
        let handled = state.scroll_terminal(event.dy);
        if event.dy == 0.0 {
            tx.live_only();
        }
        handled
    });
    if screen.cursor.visible {
        grid = grid.grid_caret(
            screen.cursor.col.min(u16::MAX as usize) as u16,
            screen.cursor.row.min(u16::MAX as usize) as u16,
        );
    }
    let mut surface = el()
        .w_full()
        .h_full()
        .on_layout_tx(move |state: &mut AppState, [_, _, width, height], tx| {
            let cols = ((width - 16.0) / cell_w)
                .floor()
                .clamp(2.0, u16::MAX as f32) as u16;
            let rows = (height / cell_h).floor().clamp(1.0, u16::MAX as f32) as u16;
            if !state.resize_terminal(cols, rows) {
                tx.live_only();
            }
        })
        .child(grid);
    if screen.cursor.visible && screen.display_offset == 0 {
        surface = surface.child(terminal_cursor(screen, cell_w, cell_h, kit));
    }
    col().w_full().h_full().px(8.0).py(4.0).child(surface)
}

fn terminal_row(row: &ScreenRow, kit: &Kit) -> GridRow {
    let mut source = String::new();
    let mut spans = Vec::new();
    let mut fills = Vec::new();
    let mut start = 0;
    while start < row.cells.len() {
        let mut end = start + 1;
        while end < row.cells.len() && same_style(&row.cells[start], &row.cells[end]) {
            end += 1;
        }
        let byte_start = source.len();
        for cell in &row.cells[start..end] {
            source.push(cell.ch);
        }
        let first = &row.cells[start];
        // The shell's default colours follow the theme, as T3 maps its terminal palette.
        let fg = if first.fg == DEFAULT_FOREGROUND {
            kit.c.text_base
        } else {
            rgb(first.fg)
        };
        let mut span = Span::new(byte_start, source.len()).color(fg);
        if first.bold {
            span = span.bold();
        }
        if first.italic {
            span = span.italic();
        }
        if first.underline {
            span = span.underline(fg);
        }
        spans.push(span);
        if first.bg != DEFAULT_BACKGROUND {
            fills.push((start, end, rgb(first.bg)));
        }
        start = end;
    }

    let mut result = GridRow::new(source, spans, kit.ty.mono);
    for (start, end, color) in fills {
        result = result.fill(start as u16, end as u16, color);
    }
    for (column, cell) in row.cells.iter().enumerate() {
        let width = terminal_char_width(cell.ch);
        if width > 1 {
            let mut style = kit.ty.mono;
            style.weight = if cell.bold { 600.0 } else { 400.0 };
            style.italic = cell.italic;
            result = result.cell(
                column as u16,
                width as u16,
                cell.ch.to_string(),
                style,
                rgb(cell.fg),
            );
        }
    }
    result
}

fn same_style(left: &ScreenCell, right: &ScreenCell) -> bool {
    left.fg == right.fg
        && left.bg == right.bg
        && left.bold == right.bold
        && left.italic == right.italic
        && left.underline == right.underline
}

fn rgb(color: Rgb) -> Color {
    Color {
        r: rune::color::srgb_decode(f32::from(color.r) / 255.0),
        g: rune::color::srgb_decode(f32::from(color.g) / 255.0),
        b: rune::color::srgb_decode(f32::from(color.b) / 255.0),
        a: 1.0,
    }
}

fn terminal_cursor(
    screen: &ochre_engine::terminal::Screen,
    cell_w: f32,
    cell_h: f32,
    kit: &Kit,
) -> El {
    let x = screen.cursor.col as f32 * cell_w;
    let y = screen.cursor.row as f32 * cell_h;
    let color = kit.c.text_base.alpha(0.58);
    match screen.cursor.shape {
        CursorShape::Block => el().absolute(x, y).size(cell_w, cell_h).fill(color),
        CursorShape::Beam => el().absolute(x, y).size(2.0, cell_h).fill(color),
        CursorShape::Underline => el()
            .absolute(x, y + cell_h - 2.0)
            .size(cell_w, 2.0)
            .fill(color),
        CursorShape::Hollow => el().absolute(x, y).size(cell_w, cell_h).border(1.0, color),
        CursorShape::Hidden => el(),
    }
}

fn terminal_char_width(character: char) -> usize {
    let value = character as u32;
    if value == 0
        || (0x0300..=0x036f).contains(&value)
        || (0x200b..=0x200f).contains(&value)
        || (0xfe00..=0xfe0f).contains(&value)
    {
        0
    } else if (0x1100..=0x115f).contains(&value)
        || (0x2e80..=0xa4cf).contains(&value)
        || (0xac00..=0xd7a3).contains(&value)
        || (0xf900..=0xfaff).contains(&value)
        || (0xfe10..=0xfe6f).contains(&value)
        || (0xff00..=0xff60).contains(&value)
        || (0xffe0..=0xffe6).contains(&value)
        || (0x1f300..=0x1faff).contains(&value)
        || (0x20000..=0x3fffd).contains(&value)
    {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::terminal_char_width;

    #[test]
    fn terminal_cells_account_for_wide_and_combining_characters() {
        assert_eq!(terminal_char_width('a'), 1);
        assert_eq!(terminal_char_width('界'), 2);
        assert_eq!(terminal_char_width('\u{301}'), 0);
    }
}
