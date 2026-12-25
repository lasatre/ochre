//! T3's resizable panel columns (`useResizableWidth`, `RightPanelResizeHandle`): a separator on
//! the left edge of the right panel, the file explorer and the Changes file list. Dragging it
//! (or Left/Right, Home, End) sets the width; the width is kept in settings.

use ochre_i18n::t;
use rune::{Cursor, El, Key, Phase, Tx, el};
use rune_kit::Kit;

use crate::app::AppState;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Panel {
    Right,
    Explorer,
    DiffList,
}

impl Panel {
    fn min(self) -> f32 {
        match self {
            Panel::Right => 360.0,
            Panel::Explorer | Panel::DiffList => 160.0,
        }
    }

    fn label(self) -> String {
        match self {
            Panel::Right => t!("Resize panel"),
            Panel::Explorer => t!("Resize file explorer"),
            Panel::DiffList => t!("Resize Changes files"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Panel::Right => "resize-right-panel",
            Panel::Explorer => "resize-file-explorer",
            Panel::DiffList => "resize-changes-files",
        }
    }
}

impl AppState {
    pub(crate) fn window_width(&self) -> f32 {
        let [w, _] = self.browser.window_size();
        if w > 0.0 { w } else { 1280.0 }
    }

    /// The column's width: the remembered one, else T3's default, held between its limits.
    pub(crate) fn panel_width(&self, panel: Panel) -> f32 {
        let saved = &self.settings.panel_widths;
        let (stored, default) = match panel {
            Panel::Right => (saved.right_panel, 540.0),
            Panel::Explorer => (saved.explorer, 256.0),
            Panel::DiffList => (
                saved.diff_list,
                (self.right_panel_width_for_children() * 0.4).min(256.0),
            ),
        };
        let wanted = if stored == 0 {
            default
        } else {
            f32::from(stored)
        };
        wanted.clamp(panel.min(), self.panel_max(panel))
    }

    /// The right panel's width, which the explorer and the file list share out.
    pub(crate) fn right_panel_width_for_children(&self) -> f32 {
        if self.right_panel_maximized() {
            self.window_width()
        } else {
            self.panel_width(Panel::Right)
        }
    }

    fn panel_max(&self, panel: Panel) -> f32 {
        let window = self.window_width();
        let max = match panel {
            // Seventy percent of the window, and room for the chat beside it.
            Panel::Right => (window * 0.7).min(window - 360.0),
            // The file keeps 256 points; the column stops at 560.
            Panel::Explorer | Panel::DiffList => {
                (self.right_panel_width_for_children() - 256.0).min(560.0)
            }
        };
        max.max(panel.min())
    }

    fn set_panel_width(&mut self, panel: Panel, width: f32) {
        let width = width.clamp(panel.min(), self.panel_max(panel)).round() as u16;
        let widths = &mut self.settings.panel_widths;
        match panel {
            Panel::Right => widths.right_panel = width,
            Panel::Explorer => widths.explorer = width,
            Panel::DiffList => widths.diff_list = width,
        }
    }
}

/// The separator, absolutely placed along its pane's left edge.
pub(crate) fn handle(panel: Panel, kit: &Kit) -> El {
    el().key(panel.key())
        .role("separator")
        .label(panel.label())
        .help(panel.label())
        .focusable(true)
        .absolute(0.0, 0.0)
        .w(6.0)
        .h_full()
        .cursor(Cursor::ResizeEw)
        .hover(kit.c.border_muted)
        .on_drag(
            move |state: &mut AppState, drag: &mut rune::Drag, _tx: &mut Tx| match drag.phase {
                Phase::Down => drag.data = state.panel_width(panel),
                Phase::Move => state.set_panel_width(panel, drag.data - drag.dx),
                Phase::Up => state.save_settings(),
            },
        )
        .on_key(move |state: &mut AppState, event, _tx| {
            let now = state.panel_width(panel);
            let next = match event.key {
                Key::Left => now + 16.0,
                Key::Right => now - 16.0,
                Key::Home => panel.min(),
                Key::End => state.panel_max(panel),
                _ => return false,
            };
            state.set_panel_width(panel, next);
            state.save_settings();
            true
        })
}
