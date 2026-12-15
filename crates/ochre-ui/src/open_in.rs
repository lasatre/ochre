//! T3's "Open in" picker (`OpenInPicker.tsx`): a split button that opens the thread's folder, or
//! the file being viewed, in the favorite editor, and a menu to change the favorite. It sits in
//! the thread details card ("Open in editor") and in the file viewer's header, and `Ctrl+O`
//! (`editor.openFavorite`) presses the same button.

use std::path::PathBuf;

use ochre_engine::editors::{self, FILE_MANAGER};
use ochre_engine::source_control::Cta;
use ochre_i18n::{jsx, t};
use ochre_wire::editors::{OpenRequest, Position};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::view::glyph;

/// An editor's name in the UI: the file manager is the host's own.
pub(crate) fn label(id: &str) -> String {
    match editors::find(id) {
        Some(e) if e.id == FILE_MANAGER => editors::file_manager_name().to_owned(),
        Some(e) => e.label.to_owned(),
        None => id.to_owned(),
    }
}

impl AppState {
    /// The installed editors and the favorite, from the engine's cache.
    pub(crate) fn editor_choices(&self) -> (Vec<&'static str>, Option<&'static str>) {
        let available = editors::available_cached();
        let preferred = editors::preferred(self.settings.last_editor.as_deref(), &available);
        (available, preferred)
    }

    /// Opens `target` (a folder, or a file with `is_file`) in `editor`, else the favorite. The
    /// file manager shows a file in its folder instead of opening it.
    pub(crate) fn open_in_editor(
        &mut self,
        editor: Option<&'static str>,
        target: PathBuf,
        is_file: bool,
    ) {
        self.open_in_editor_at(editor, target, is_file, Position::default());
    }

    /// [`Self::open_in_editor`] at a line and column of the file.
    pub(crate) fn open_in_editor_at(
        &mut self,
        editor: Option<&'static str>,
        target: PathBuf,
        is_file: bool,
        position: Position,
    ) {
        let Some(editor) = editor.or_else(|| self.editor_choices().1) else {
            return;
        };
        let request = OpenRequest {
            target: target.to_string_lossy().into_owned(),
            // The path is exact: a colon in a folder name is not a position.
            position: Some(position),
            project_root: self
                .workspace_root()
                .map(|p| p.to_string_lossy().into_owned()),
            reveal: editor == FILE_MANAGER && is_file,
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            let opened = client
                .call::<ochre_wire::method::EditorOpen>(ochre_wire::editors::OpenParams {
                    editor: Some(editor.to_owned()),
                    request,
                })
                .await
                .map(|opened| opened.editor)
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::EditorOpened(opened)
        });
    }

    pub(crate) fn editor_opened(&mut self, result: Result<String, String>) {
        match result {
            Ok(id) => {
                let name = label(&id);
                self.settings.last_editor = Some(id);
                self.toast(
                    t!("Opened in {editor}", editor = name),
                    None,
                    false,
                    Cta::None,
                );
            }
            Err(error) => self.toast(t!("Unable to open file"), Some(error), true, Cta::None),
        }
    }

    /// The shortcut in force for `editor.openFavorite`, as the menu shows it.
    fn favorite_editor_shortcut(&self) -> Option<rune::Shortcut> {
        self.shortcut_label("editor.openFavorite")?.parse().ok()
    }

    /// `editor.openFavorite`: opens the thread's folder in the favorite editor. `false` when
    /// there is nothing to open or no editor, so the chord goes on.
    pub(crate) fn open_favorite_editor(&mut self) -> bool {
        let (_, preferred) = self.editor_choices();
        let Some(folder) = self.workspace_root().filter(|_| self.thread.is_some()) else {
            return false;
        };
        if preferred.is_none() {
            return false;
        }
        self.open_in_editor(None, folder, false);
        true
    }
}

/// The menu of installed editors; the favorite is checked. Picking one makes it the favorite
/// without opening anything, as in T3's toolbar.
fn editor_menu(
    available: &[&'static str],
    preferred: Option<&str>,
    shortcut: Option<rune::Shortcut>,
) -> rune::PopupMenu {
    let mut menu = rune::PopupMenu::new();
    if available.is_empty() {
        return menu.item(
            rune::PopupItem::new("_none", jsx!("No installed editors found")).enabled(false),
        );
    }
    for id in available {
        let favorite = preferred == Some(*id);
        let mut item = rune::PopupItem::new(*id, label(id)).checked(favorite);
        // T3 shows the open-favorite shortcut beside the favorite.
        if let Some(shortcut) = shortcut.clone().filter(|_| favorite) {
            item = item.key_equivalent(shortcut);
        }
        menu = menu.item(item);
    }
    menu
}

fn choose_menu(
    key: &'static str,
    available: Vec<&'static str>,
    preferred: Option<&'static str>,
    shortcut: Option<rune::Shortcut>,
    tx: &mut Tx,
) {
    tx.popup_menu(
        editor_menu(&available, preferred, shortcut),
        key,
        |state: &mut AppState, picked, _| {
            if let Some(id) = picked.and_then(editors::find) {
                state.settings.last_editor = Some(id.id.to_owned());
                state.save_settings();
            }
        },
    );
}

/// T3's panel presentation: "Open in {editor}" with a chevron that picks the favorite. Shown in
/// the details card while the thread has a folder.
pub(crate) fn details_row(state: &AppState, kit: &Kit) -> Option<El> {
    state.thread.as_ref()?;
    let folder = state.workspace_root();
    let (available, preferred) = state.editor_choices();
    let name = match preferred {
        Some(id) => t!("Open in {editor}", editor = label(id)),
        None => t!("Open in editor"),
    };
    let enabled = folder.is_some() && preferred.is_some();
    let base = |key: &'static str| {
        row()
            .key(key)
            .h(32.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .hover(kit.c.text_base.alpha(0.08))
            .focusable(true)
            .role("button")
    };
    let primary = base("details-open-in")
        .label(name.clone())
        .help(name.clone())
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .on_press(move |state: &mut AppState| {
            if let Some(folder) = state.workspace_root() {
                state.open_in_editor(None, folder, false);
            }
        })
        .child(glyph(&icons::EXTERNAL_LINK, 16.0, kit.c.text_muted))
        .child(
            text(name)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base.alpha(0.8))
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    let chooser = t!("Choose editor");
    let chevron = el()
        .key("details-open-in-menu")
        .role("button")
        .label(chooser.clone())
        .help(chooser)
        .focusable(true)
        .size(32.0, 32.0)
        .center()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let shortcut = state.favorite_editor_shortcut();
            choose_menu(
                "details-open-in-menu",
                available.clone(),
                preferred,
                shortcut,
                tx,
            )
        })
        .child(glyph(&icons::CHEVRON_DOWN, 16.0, kit.c.text_muted));
    let body = row().w_full().gap(2.0).child(primary).child(chevron);
    let body = if enabled { body } else { body.opacity(0.5) };
    Some(col().key("details-open-in-row").w_full().child(body))
}

/// T3's compact presentation in the file viewer's header: an icon button that opens the file
/// (the file manager shows it in its folder) and a chevron that picks the favorite.
pub(crate) fn file_picker(state: &AppState, kit: &Kit, absolute: PathBuf) -> El {
    let (available, preferred) = state.editor_choices();
    let tip = t!("Open file in preferred editor");
    let color: Color = kit.c.icon_muted;
    let open = el()
        .key("file-open-in")
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| state.open_in_editor(None, absolute.clone(), true))
        .child(glyph(&icons::EXTERNAL_LINK, 14.0, color));
    let chooser = t!("Choose editor");
    let chevron = el()
        .key("file-open-in-menu")
        .role("button")
        .label(chooser.clone())
        .help(chooser)
        .focusable(true)
        .size(20.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let shortcut = state.favorite_editor_shortcut();
            choose_menu(
                "file-open-in-menu",
                available.clone(),
                preferred,
                shortcut,
                tx,
            )
        })
        .child(glyph(&icons::CHEVRON_DOWN, 12.0, color));
    let group = row().gap(0.0).center_y().child(open).child(chevron);
    if preferred.is_some() {
        group
    } else {
        group.opacity(0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_favorite_chord_needs_a_thread_and_an_editor_and_the_menu_marks_the_favorite() {
        let mut state = crate::browser_ui::tests::state();
        state.thread = None;
        assert!(!state.open_favorite_editor());
        assert!(!state.run_command("editor.openFavorite", &mut rune::Tx::default()));
        let have = ["vscode", "zed", FILE_MANAGER];
        let menu = format!(
            "{:?}",
            editor_menu(&have, Some("zed"), "ctrl+o".parse().ok())
        );
        assert!(menu.contains("zed") && menu.contains("vscode"));
        assert!(format!("{:?}", editor_menu(&[], None, None)).contains("_none"));
        assert!(menu.contains("key_equivalent: Some"));
        assert_eq!(label(FILE_MANAGER), editors::file_manager_name());
        assert_eq!(label("vscode"), "VS Code");
    }
}
