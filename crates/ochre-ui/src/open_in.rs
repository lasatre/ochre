//! T3's "Open in" picker (`OpenInPicker.tsx`): a split button that opens the thread's folder, or
//! the file being viewed, in the favorite editor, and a menu to change the favorite. It sits in
//! the thread details card ("Open in editor") and in the file viewer's header, and `Ctrl+O`
//! (`editor.openFavorite`) presses the same button.

use std::path::PathBuf;

use ochre_i18n::{jsx, t};
use ochre_wire::editors::{EditorInfo, FILE_MANAGER, OpenRequest, Position};
use ochre_wire::source_control::Cta;
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::app_menu::Look as _;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// An editor's name in the UI: the host's own, since the editor opens on the host. A Linux host's
/// "Files" is a word, not a program's name.
pub(crate) fn label(state: &AppState, id: &str) -> String {
    let label = state.extra.editors.label(id);
    if id == FILE_MANAGER && label == "Files" {
        return t!("Files").to_string();
    }
    label
}

/// How a program of the catalog is drawn; the others bring an icon of their own.
enum Drawn {
    /// Flat, in the text's color where it names none.
    Icon(&'static rune::Icon),
    Svg(&'static str),
}

fn drawn(id: &str, label: &str) -> Option<Drawn> {
    macro_rules! svg {
        ($name:literal) => {
            Drawn::Svg(include_str!(concat!("../assets/editors/", $name, ".svg")))
        };
    }
    Some(match id {
        "cursor" => Drawn::Icon(&icons::CURSOR_EDITOR),
        "trae" => Drawn::Icon(&icons::TRAE),
        "kiro" => Drawn::Icon(&icons::KIRO),
        "zed" => Drawn::Icon(&icons::ZED),
        "antigravity" => Drawn::Icon(&icons::ANTIGRAVITY),
        "vscode" => svg!("vscode"),
        "vscode-insiders" => svg!("vscode-insiders"),
        "vscodium" => svg!("vscodium"),
        "idea" => svg!("idea"),
        "aqua" => svg!("aqua"),
        "clion" => svg!("clion"),
        "datagrip" => svg!("datagrip"),
        "dataspell" => svg!("dataspell"),
        "goland" => svg!("goland"),
        "phpstorm" => svg!("phpstorm"),
        "pycharm" => svg!("pycharm"),
        "rider" => svg!("rider"),
        "rubymine" => svg!("rubymine"),
        "rustrover" => svg!("rustrover"),
        "webstorm" => svg!("webstorm"),
        // The host's system, by the name it gives its file manager.
        FILE_MANAGER => Drawn::Icon(match label {
            "Explorer" => &icons::FILE_EXPLORER,
            "Finder" => &icons::FINDER,
            _ => &icons::FOLDER,
        }),
        _ => return None,
    })
}

/// The icon of program `id`, `size` points square.
pub(crate) fn item_icon(state: &AppState, id: &str, size: f32, kit: &Kit) -> El {
    let info = state.extra.editors.editors.iter().find(|e| e.id == id);
    let own = info.and_then(|e| e.icon.as_ref()).map(|revision| {
        let asset = ochre_wire::workspace::AssetRef::ProgramIcon {
            id: id.to_owned(),
            revision: revision.clone(),
        };
        state.thumb(asset, 64)
    });
    let pixels = match (own, drawn(id, info.map_or("", |e| &e.label))) {
        (Some(pixels), _) => pixels,
        (None, Some(Drawn::Svg(svg))) => state.thumbs.drawing(&state.client, svg),
        (None, Some(Drawn::Icon(icon))) => {
            let color = match id {
                // T3's own ink for Cursor's mark.
                "cursor" => rune::color::hex(if kit.dark { "#EDECEC" } else { "#26251E" })
                    .unwrap_or(kit.c.text_base),
                FILE_MANAGER => kit.c.text_muted,
                _ => kit.c.text_base,
            };
            return glyph(icon, size, color);
        }
        (None, None) => return glyph(&icons::APP_WINDOW, size, kit.c.text_muted),
    };
    el().size(size, size)
        .pixels_fit(&pixels, rune::SurfaceFit::Fit)
}

impl AppState {
    /// Asks the host which editors it has; the lists and menus show the last answer.
    pub(crate) fn refresh_editors(&self) {
        // Another machine's programs open on its own screen.
        if self.platform.paired() {
            return;
        }
        self.call_then::<ochre_wire::method::EditorsAvailable>(
            Default::default(),
            |state, answer| {
                if let Ok(available) = answer {
                    state.extra.editors = available;
                }
            },
        );
    }

    /// The programs the lists show, in their order, and the favorite.
    pub(crate) fn editor_choices(&self) -> (Vec<EditorInfo>, Option<String>) {
        let (available, open_in) = (&self.extra.editors, &self.settings.open_in);
        let preferred = available
            .preferred(open_in, self.settings.last_editor.as_deref())
            .map(|e| e.id.clone());
        (
            available.shown(open_in).into_iter().cloned().collect(),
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
        if self.platform.paired() {
            return;
        }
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
    available: &[EditorInfo],
    preferred: Option<&str>,
    shortcut: Option<rune::Shortcut>,
) -> rune::PopupMenu {
    let mut menu = rune::PopupMenu::new();
    if available.is_empty() {
        return menu.item(
            rune::PopupItem::new("_none", jsx!("No installed editors found")).enabled(false),
        );
    }
    for program in available {
        let favorite = preferred == Some(program.id.as_str());
        let name = if program.missing {
            t!("{name} (not found)", name = program.label.as_str())
        } else {
            program.label.clone()
        };
        let mut item = rune::PopupItem::new(program.id.clone(), name)
            .checked(favorite)
            .enabled(!program.missing)
            .program();
        // T3 shows the open-favorite shortcut beside the favorite.
        if let Some(shortcut) = shortcut.clone().filter(|_| favorite) {
            item = item.key_equivalent(shortcut);
        }
        menu = menu.item(item);
    }
    menu
}

fn choose_menu(
    state: &mut AppState,
    key: &'static str,
    available: Vec<EditorInfo>,
    preferred: Option<String>,
    shortcut: Option<rune::Shortcut>,
    tx: &mut Tx,
) {
    let menu = editor_menu(&available, preferred.as_deref(), shortcut);
    state.show_menu(tx, menu, key, |state: &mut AppState, picked, _| {
        if let Some(id) = picked
            .filter(|id| state.extra.editors.editors.iter().any(|e| e.id == *id))
            .map(str::to_owned)
        {
            state.settings.last_editor = Some(id);
            state.save_settings();
        }
    });
}

/// T3's primary button: the favorite's icon, or an arrow while there is none.
fn favorite_icon(state: &AppState, preferred: Option<&str>, size: f32, kit: &Kit) -> El {
    match preferred {
        Some(id) => item_icon(state, id, size, kit),
        None => glyph(&icons::EXTERNAL_LINK, size, kit.c.text_muted),
    }
}

/// A button for each program, `size` points square, when the setting asks for them and they fit
/// in `width`; without, the caller shows the one with the menu.
fn button_row(
    state: &AppState,
    kit: &Kit,
    key: &str,
    size: f32,
    width: f32,
    open: impl Fn(&mut AppState, &str) + Clone + 'static,
) -> Option<El> {
    const GAP: f32 = 2.0;
    let programs = state.extra.editors.shown(&state.settings.open_in);
    let needed = programs.len() as f32 * (tap(size) + GAP) - GAP;
    if !state.settings.open_in.buttons || programs.is_empty() || needed > width {
        return None;
    }
    let mut buttons = row().gap(GAP).center_y();
    for program in programs {
        let tip = if program.missing {
            t!("{name} (not found)", name = program.label.as_str())
        } else {
            t!("Open in {editor}", editor = program.label.as_str())
        };
        let button = el()
            .key(format!("{key}-{}", program.id))
            .role("button")
            .label(tip.clone())
            .help(tip)
            .size(tap(size), tap(size))
            .center()
            .radius(kit.radius.md)
            .child(item_icon(state, &program.id, 16.0, kit));
        buttons = buttons.child(if program.missing {
            button.opacity(0.4)
        } else {
            let (open, id) = (open.clone(), program.id.clone());
            button
                .focusable(true)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| open(state, &id))
        });
    }
    Some(buttons)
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
    // The card's width inside its padding, less what lines the icons up with the other rows'.
    let buttons = button_row(state, kit, "details-open-in", 32.0, 264.0, |state, id| {
        if let Some(folder) = state.workspace_root() {
            state.open_in_editor(Some(id), folder, false);
        }
    });
    if let Some(buttons) = buttons.filter(|_| folder.is_some()) {
        return Some(
            col()
                .key("details-open-in-row")
                .w_full()
                .px(2.0)
                .child(buttons),
        );
    }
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
        .child(favorite_icon(state, preferred.as_deref(), 16.0, kit))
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
    /// What the path and the header's other buttons keep.
    const REST: f32 = 300.0;
    if state.platform.paired() {
        return el();
    }
    let panel = if state.compact() {
        state.window_width()
    } else {
        state.right_panel_width_for_children()
    };
    let target = absolute.clone();
    if let Some(buttons) = button_row(
        state,
        kit,
        "file-open-in",
        28.0,
        panel - REST,
        move |state, id| state.open_in_editor(Some(id), target.clone(), true),
    ) {
        return buttons;
    }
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
        .child(favorite_icon(state, preferred.as_deref(), 14.0, kit));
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
    use ochre_wire::editors::Available;

    fn have() -> Available {
        Available {
            editors: vec![
                EditorInfo::new("vscode", "VS Code"),
                EditorInfo::new("zed", "Zed"),
                EditorInfo::new(FILE_MANAGER, "Explorer"),
            ],
            may_change: true,
        }
    }

    #[test]
    fn a_button_for_each_program_shows_when_asked_for_and_where_they_fit() {
        let mut state = crate::browser_ui::tests::state();
        state.extra.editors = have();
        let kit = crate::theme::look(&state.settings.appearance, false)
            .kit
            .clone();
        let fits = |state: &AppState, width: f32| {
            button_row(state, &kit, "k", 32.0, width, |_, _| {}).is_some()
        };
        assert!(!fits(&state, 268.0));
        state.settings.open_in.buttons = true;
        assert!(fits(&state, 268.0));
        // Three of 32 with 2 between them.
        assert!(fits(&state, 100.0) && !fits(&state, 99.0));
        state.settings.open_in.hidden.push("zed".into());
        assert!(fits(&state, 66.0) && !fits(&state, 65.0));
        let more = |n: usize| EditorInfo::new(&format!("custom-{n}"), "Mine");
        state.extra.editors.editors.extend((0..5).map(more));
        assert!(fits(&state, 268.0));
        state.extra.editors.editors.push(more(6));
        assert!(!fits(&state, 268.0));
        state.settings.open_in.hidden = state
            .extra
            .editors
            .editors
            .iter()
            .map(|e| e.id.clone())
            .collect();
        assert!(!fits(&state, 268.0));
    }

    #[test]
    fn every_program_of_the_catalog_has_an_icon_that_draws() {
        for editor in ochre_os::editors::EDITORS {
            match drawn(editor.id, editor.label).expect(editor.id) {
                Drawn::Icon(icon) => assert!(!icon.body.is_empty(), "{}", editor.id),
                Drawn::Svg(svg) => {
                    let img = crate::attachments::decode("a.svg", svg.as_bytes(), 32)
                        .expect(editor.id)
                        .to_rgba8();
                    let painted = img.pixels().filter(|p| p.0[3] > 0).count();
                    assert!(painted > 200, "{} draws {painted} pixels", editor.id);
                }
            }
        }
        assert!(drawn("custom-1", "Mine").is_none());
    }

    #[test]
    fn the_favorite_chord_needs_a_thread_and_an_editor_and_the_menu_marks_the_favorite() {
        let mut state = crate::browser_ui::tests::state();
        state.thread = None;
        assert!(!state.open_favorite_editor());
        assert!(!state.run_command("editor.openFavorite", &mut rune::Tx::default()));
        state.extra.editors = have();
        let (shown, _) = state.editor_choices();
        let menu = format!(
            "{:?}",
            editor_menu(&shown, Some("zed"), "ctrl+o".parse().ok())
        );
        assert!(menu.contains("zed") && menu.contains("vscode"));
        assert!(format!("{:?}", editor_menu(&[], None, None)).contains("_none"));
        assert!(menu.contains("key_equivalent: Some"));
        assert_eq!(label(&state, FILE_MANAGER), "Explorer");
        assert_eq!(label(&state, "vscode"), "VS Code");
    }
}
