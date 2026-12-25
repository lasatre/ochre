//! Settings and Usage as T3 shows them (`AppRouteModal`): a large popup over the page they were
//! opened from, which stays as it was under the backdrop. A compact window gives them its whole
//! screen instead (`compact.rs`).
//!
//! The popup's layer is one modal that also holds whatever opened after it (dialogs, menus,
//! toasts, the palette), so all of that stays usable above it while the page behind is inert.

use ochre_i18n::t;
use rune::{Color, El, Key, KeyEvent, Shadow, Tx, col, el};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::Page;

/// The popup itself, which has the keyboard until something in it takes it.
pub(crate) const KEY: &str = "page-popup";
const MAX: [f32; 2] = [1280.0, 960.0];
/// T3's `rounded-2xl`.
const RADIUS: f32 = 18.0;
/// A header inside the popup: it stands clear of the window's buttons.
pub(crate) const HEADER: f32 = 48.0;

/// The room around the popup at the top and at the other sides (T3's `sm` and `lg` insets).
fn insets(width: f32) -> [f32; 2] {
    let side: f32 = if width >= 1024.0 { 40.0 } else { 24.0 };
    [side.max(crate::frame::below(0.0)), side]
}

/// The open popup's box, with what the page in it hung over itself in `overlays`.
pub(crate) fn panel(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> Option<El> {
    let (label, page) = match state.popup_shown()? {
        Page::Usage => (
            ochre_i18n::jsx!("Usage"),
            crate::usage_page::page(state, kit, overlays),
        ),
        _ => (
            t!("Settings"),
            crate::settings_view::settings_page(state, kit, overlays),
        ),
    };
    let [top, side] = insets(state.phone.layout.get().width);
    let popup = col()
        .key(KEY)
        .w_full()
        .h_full()
        .max_w(MAX[0])
        .max_h(MAX[1])
        .min_h(0.0)
        .radius(RADIUS)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .box_shadow(Shadow {
            y: 25.0,
            blur: 50.0,
            spread: -12.0,
            color: Color::BLACK.alpha(0.4),
            ..Shadow::default()
        })
        .focusable(true)
        .tab_index(-1)
        .autofocus()
        .no_focus_ring()
        // Inside the border, with its corners.
        .px(1.0)
        .py(1.0)
        .child(
            col()
                .w_full()
                .h_full()
                .min_h(0.0)
                .clip_rounded(RADIUS - 1.0)
                .child(page),
        );
    Some(
        col()
            .key("page-popup-place")
            .role("dialog")
            .label(label)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .pt(top)
            .px(side)
            .pb(side)
            .center()
            .child(
                // A press counts where it began: a selection dragged out of the popup is none.
                el().key("page-popup-backdrop")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .fill(kit.c.scrim)
                    .a11y_hidden()
                    .focusable(false)
                    .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.leave_popup(tx)),
            )
            .child(popup),
    )
}

/// The popup with everything above it.
pub(crate) fn layer(panel: El, above: Vec<El>) -> El {
    crate::motion::list(el().key("page-popup-layer"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .modal_tx(false, |state: &mut AppState, tx: &mut Tx| {
            state.popup_escape(tx)
        })
        // Ctrl+Tab's list takes its keys before a focused field, as it does on the page behind.
        .on_key_preview(|state: &mut AppState, event: &KeyEvent, tx: &mut Tx| {
            state.recent.ctrl = event.mods.ctrl;
            state.recent_preview(event, tx)
        })
        .child(crate::motion::floating(panel))
        .children(above)
}

/// The popup's X.
pub(crate) fn close_button(kit: &Kit) -> El {
    el().key("page-popup-close")
        .role("button")
        .label(t!("Close"))
        .help(ochre_i18n::jsx!("Close (Esc)"))
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.leave_popup(tx))
        .child(rune::icon(&icons::CLOSE, 16.0).color(kit.c.icon_muted))
}

/// Whether a shortcut still works while a popup covers the thread: what is behind it cannot be
/// reached by keyboard, as in T3.
pub(crate) fn takes_command(command: &str) -> bool {
    [
        "commandPalette.",
        "usage.",
        "theme.",
        "themeEditor.",
        "appearance.",
        "navigation.",
        "sidebar.",
        "thread.jump.",
        "thread.recent.",
    ]
    .iter()
    .any(|group| command.starts_with(group))
        || matches!(command, "thread.previous" | "thread.next")
}

impl AppState {
    /// Closes what hangs open over the chat before a popup covers it (T3's `closeOpenPopups`),
    /// and the page of a compact window, which shows one at a time.
    pub(crate) fn make_way_for_popup(&mut self) {
        if self.compact() {
            self.close_utility_page();
        }
        self.close_picker();
        self.branch_picker = None;
        self.workspace_menu_open = false;
        self.header_menu_open = false;
        self.details_popover = false;
    }

    /// Closes Settings or Usage, whichever is open.
    pub(crate) fn close_popup(&mut self) {
        self.close_settings();
        self.close_usage();
    }

    /// Closes the popup for the page behind it. A key gives the keyboard back to where it was;
    /// after a pointer the thread takes it, as nothing else has it.
    pub(crate) fn leave_popup(&mut self, tx: &mut Tx) {
        let popup = self.popup_shown().is_some();
        self.close_popup();
        if popup && !tx.by_keys() && self.page_drawn().is_none() && !self.palette_open {
            self.focus_thread(tx);
        }
    }

    /// A key nothing in the popup took. The thread behind it gets none.
    pub(crate) fn popup_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.settings_search_opens(event, tx) {
            return true;
        }
        let Some(command) = self.bound_command(event, tx) else {
            return false;
        };
        // T3's Ctrl+F in Settings is its search.
        if command == "chat.find" && self.settings_open && !self.palette_open {
            self.focus_settings_search(tx);
            return true;
        }
        // The shortcut that began a dictation ends it.
        let dictating = command == "composer.dictation" && self.voice.active();
        (takes_command(&command) || dictating) && self.run_command(&command, tx)
    }

    /// Escape that nothing in the popup took: a dictation first, then the popup.
    fn popup_escape(&mut self, tx: &mut Tx) {
        let escape = KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        };
        if !self.voice_key(&escape, tx) {
            self.leave_popup(tx);
        }
    }

    pub(crate) fn close_utility_page(&mut self) {
        self.close_pr_page();
        self.close_issues_page();
        self.close_workflows();
    }

    /// The sidebar's "Back": from a full page to the thread or start screen it was opened over.
    pub(crate) fn leave_utility_page(&mut self, tx: &mut Tx) {
        self.close_utility_page();
        self.focus_thread(tx);
    }
}

/// "Back" at the start of a full page's bar while the sidebar, whose footer has it, is hidden.
pub(crate) fn page_back(state: &AppState, kit: &Kit) -> Option<El> {
    state.sidebar_hidden.then(|| {
        let label = t!("Back");
        el().key("page-back")
            .role("button")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .size(28.0, 28.0)
            .ml(-8.0)
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.leave_utility_page(tx))
            .child(rune::icon(&icons::ARROW_LEFT, 16.0).color(kit.c.icon_muted))
    })
}

#[cfg(test)]
#[path = "page_popup_tests.rs"]
mod tests;
