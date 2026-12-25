//! T3's "Open in" picker (`OpenInPicker.tsx`): a split button that opens the thread's folder, or
//! the file being viewed, in the favorite editor, and a menu to change the favorite. It sits in
//! the thread details card ("Open in editor") and in the file viewer's header, and `Ctrl+O`
//! (`editor.openFavorite`) presses the same button.

use std::path::PathBuf;

use ochre_i18n::{jsx, t};
use ochre_wire::editors::{Available, FILE_MANAGER, OpenRequest, Position};
use ochre_wire::source_control::Cta;
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// An editor's name in the UI: the host's own, since the editor opens on the host.
pub(crate) fn label(state: &AppState, id: &str) -> String {
    state.extra.editors.label(id)
}

impl AppState {
    /// Asks the host which editors it has; the lists and menus show the last answer.
    pub(crate) fn refresh_editors(&self) {
        self.call_then::<ochre_wire::method::EditorsAvailable>(
            Default::default(),
            |state, answer| {
                if let Ok(available) = answer {
                    state.extra.editors = available;
                }
            },
        );
    }

    /// The editors installed on the host and the favorite.
    pub(crate) fn editor_choices(&self) -> (Vec<String>, Option<String>) {
        let available: &Available = &self.extra.editors;
        let preferred = available
            .preferred(self.settings.last_editor.as_deref())
            .map(|e| e.id.clone());
        (
            available.editors.iter().map(|e| e.id.clone()).collect(),
            preferred,
        )
    }

    /// Opens `target` (a folder, or a file with `is_file`) in `editor`, else the favorite. The
    /// file manager shows a file in its folder instead of opening it.
    pub(crate) fn open_in_editor(&mut self, editor: Option<&str>, target: PathBuf, is_file: bool) {
        self.open_in_editor_at(editor, target, is_file, Position::default());
    }

    /// [`Self::open_in_editor`] at a line and column of the file.
    pub(crate) fn open_in_editor_at(
        &mut self,
        editor: Option<&str>,
        target: PathBuf,
        is_file: bool,
        position: Position,
    ) {
        let Some(editor) = editor
            .map(str::to_owned)
            .or_else(|| self.editor_choices().1)
        else {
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
                    editor: Some(editor),
                    request,
                })
                .await
                .map(|opened| opened.editor)
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::EditorOpened(opened)
        });
    }

    /// Shows a file of this window's own machine in its folder (a saved screenshot, the settings).
    pub(crate) fn reveal_here(&mut self, path: &std::path::Path, tx: &mut Tx) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let taken = self.platform.reveal_path(
            path.to_owned(),
            Box::new(move |shown| {
                if let Err(error) = shown {
                    let tell: Box<dyn FnOnce(&mut AppState) + Send> =
                        Box::new(move |state| state.reveal_failed(error));
                    if sender.send(Incoming::Settings(tell)).is_ok() {
                        wake();
                    }
                }
            }),
        );
        if !taken && let Err(error) = tx.reveal_path(path) {
            self.reveal_failed(error.to_string());
        }
    }

    fn reveal_failed(&mut self, error: String) {
        self.toast(t!("Unable to reveal file"), Some(error), true, Cta::None);
    }

    pub(crate) fn editor_opened(&mut self, result: Result<String, String>) {
        match result {
            Ok(id) => {
                let name = label(self, &id);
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
    state: &AppState,
    available: &[String],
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
        let favorite = preferred == Some(id.as_str());
        let mut item = rune::PopupItem::new(id.clone(), label(state, id)).checked(favorite);
        // T3 shows the open-favorite shortcut beside the favorite.
        if let Some(shortcut) = shortcut.clone().filter(|_| favorite) {
            item = item.key_equivalent(shortcut);
        }
        menu = menu.item(item);
    }
    menu
}

fn choose_menu(
    state: &AppState,
    key: &'static str,
    available: Vec<String>,
    preferred: Option<String>,
    shortcut: Option<rune::Shortcut>,
    tx: &mut Tx,
) {
    tx.popup_menu(
        editor_menu(state, &available, preferred.as_deref(), shortcut),
        key,
        |state: &mut AppState, picked, _| {
            if let Some(id) = picked
                .filter(|id| state.extra.editors.editors.iter().any(|e| e.id == *id))
                .map(str::to_owned)
            {
                state.settings.last_editor = Some(id);
                state.save_settings();
            }
        },
    );
}

/// T3's panel presentation: "Open in {editor}" with a chevron that picks the favorite. Shown in
/// the details card while the thread has a folder.
pub(crate) fn details_row(state: &AppState, kit: &Kit) -> Option<El> {
    state.thread.as_ref()?;
    // The host's programs open on the host's screen, not where a page is read.
    if !state.platform.capabilities().reveal_path {
        return None;
    }
    let folder = state.workspace_root();
    let (available, preferred) = state.editor_choices();
    let name = match &preferred {
        Some(id) => t!("Open in {editor}", editor = label(state, id)),
        None => t!("Open in editor"),
    };
    let enabled = folder.is_some() && preferred.is_some();
    let base = |key: &'static str| {
        row()
            .key(key)
            .h(tap(32.0))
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
        .size(tap(32.0), tap(32.0))
        .center()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let shortcut = state.favorite_editor_shortcut();
            state.refresh_editors();
            choose_menu(
                state,
                "details-open-in-menu",
                available.clone(),
                preferred.clone(),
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
    let has_favorite = preferred.is_some();
    let tip = t!("Open file in preferred editor");
    let color: Color = kit.c.icon_muted;
    let open = el()
        .key("file-open-in")
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(true)
        .size(tap(28.0), tap(28.0))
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
            state.refresh_editors();
            choose_menu(
                state,
                "file-open-in-menu",
                available.clone(),
                preferred.clone(),
                shortcut,
                tx,
            )
        })
        .child(glyph(&icons::CHEVRON_DOWN, 12.0, color));
    let group = row().gap(0.0).center_y().child(open).child(chevron);
    if has_favorite {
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
        let info = |id: &str, label: &str| ochre_wire::editors::EditorInfo {
            id: id.to_owned(),
            label: label.to_owned(),
        };
        state.extra.editors = Available {
            editors: vec![
                info("vscode", "VS Code"),
                info("zed", "Zed"),
                info(FILE_MANAGER, "Explorer"),
            ],
        };
        let have: Vec<String> = ["vscode", "zed", FILE_MANAGER]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let menu = format!(
            "{:?}",
            editor_menu(&state, &have, Some("zed"), "ctrl+o".parse().ok())
        );
        assert!(menu.contains("zed") && menu.contains("vscode"));
        assert!(format!("{:?}", editor_menu(&state, &[], None, None)).contains("_none"));
        assert!(menu.contains("key_equivalent: Some"));
        assert_eq!(label(&state, FILE_MANAGER), "Explorer");
        assert_eq!(label(&state, "vscode"), "VS Code");
    }
}
