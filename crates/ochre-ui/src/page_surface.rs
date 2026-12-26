//! A page that has no window of its own (`ochre_webview::View::paint_to`; every page on Linux):
//! its picture as an element, and what a person does over that element as the page's input. It
//! lies in the tree like anything else, so menus and dialogs show above it and nothing has to
//! step aside. Where a page is a native window (Windows) none of this is made.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ochre_i18n::{jsx, t};
use ochre_webview::{
    Bounds, Button, Input, KeyStroke, MenuTarget, Mods, PageAsks, PageDialog, Problem, View,
};
use rune::{Cursor, El, Key, KeyEvent, Phase, Pixels, PixelsWrap, PointerButton, PopupAnchor};
use rune::{PopupItem, PopupMenu, TextEdit, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::broadcast::TextInput;

pub(crate) struct Painted {
    view: Rc<dyn View>,
    /// The element's key, which is what has the keyboard.
    key: String,
    pixels: Pixels,
    /// The picture has another size, or the pointer another shape: build the view again.
    stale: Arc<AtomicBool>,
    cursor: Cell<Cursor>,
    focused: Cell<bool>,
    /// The element's corner in the window and the display's scale.
    place: Cell<([f32; 2], f32)>,
    /// Where the pointer was last pressed, in the element and in the window.
    pressed: Cell<[f32; 2]>,
    /// Shortcuts that are the window's, not the page's.
    kept: Vec<String>,
}

impl Painted {
    /// The page's picture, or none for a page with a window of its own.
    pub(crate) fn new(
        view: &Rc<dyn View>,
        name: &str,
        kept: Vec<String>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Rc<Self>> {
        let (pixels, stale) = (Pixels::new(), Arc::new(AtomicBool::new(false)));
        let (canvas, changed) = (pixels.clone(), stale.clone());
        let painted = view.paint_to(Arc::new(move |width, height, rgba| {
            let other = canvas.size() != (width, height);
            let spare = canvas.replace(width, height, rgba);
            if other {
                changed.store(true, Ordering::Release);
                wake();
            }
            spare
        }));
        painted.then(|| {
            Rc::new(Self {
                view: view.clone(),
                key: format!("page-surface-{name}"),
                pixels,
                stale,
                cursor: Cell::default(),
                focused: Cell::new(false),
                place: Cell::new(([0.0; 2], 1.0)),
                pressed: Cell::default(),
                kept,
            })
        })
    }

    /// Whether the element must be built again; asked once per change.
    pub(crate) fn take_stale(&self) -> bool {
        self.stale.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn focused(&self) -> bool {
        self.focused.get()
    }

    /// What an input method did while the page has the keyboard.
    pub(crate) fn ime(&self, event: &rune::Ime) -> bool {
        self.view.input(match event {
            rune::Ime::Preedit(text, cursor, _) => Input::Compose {
                text: text.clone(),
                cursor: *cursor,
            },
            rune::Ime::Commit(text) => Input::Text(text.clone()),
            _ => return false,
        });
        true
    }

    /// The page over the part `at` of its parent (`x`, `y`, `width`, `height`).
    pub(crate) fn element<S: 'static>(self: &Rc<Self>, at: Bounds) -> El {
        let (corner, scale) = self.place.get();
        let scale = if scale > 0.0 { scale } else { 1.0 };
        // One picture point on one display point: the corner goes to a whole one.
        let whole = |v: f32| (v * scale).round() / scale - v;
        let (width, height) = self.pixels.size();
        let picture = [
            whole(corner[0]),
            whole(corner[1]),
            width as f32 / scale,
            height as f32 / scale,
        ];
        let mut page = el()
            .key(self.key.clone())
            .absolute(at.x, at.y)
            .size(at.width, at.height)
            .role("document")
            .label(t!("Browser"))
            .focusable(true)
            .no_focus_ring()
            .cursor(self.cursor.get());
        if width > 0 {
            page = page.pixels_wrap(&self.pixels, picture, PixelsWrap::Extend);
        }
        if self.focused.get() {
            // Where candidate windows open: the page does not say where its caret is.
            let [x, y] = self.pressed.get();
            page = page.child(el().absolute(x, y).size(1.0, 18.0).ime_cursor());
        }
        let on = self.clone();
        let page = page.on_layout_tx(move |_: &mut S, rect, tx: &mut Tx| {
            let place = ([rect[0], rect[1]], tx.scale());
            if on.place.replace(place) == place {
                tx.live_only();
            }
        });
        let on = self.clone();
        let page = page
            .pointer_buttons([
                PointerButton::Secondary,
                PointerButton::Middle,
                PointerButton::Back,
                PointerButton::Forward,
            ])
            .on_drag(move |_: &mut S, drag, tx: &mut Tx| {
                let mods = mods(tx.mods());
                let (x, y) = (drag.x, drag.y);
                let button = match tx.button() {
                    PointerButton::Primary => Button::Left,
                    PointerButton::Secondary => Button::Right,
                    PointerButton::Middle => Button::Middle,
                    PointerButton::Back => Button::Back,
                    PointerButton::Forward => Button::Forward,
                    _ => return,
                };
                match drag.phase {
                    Phase::Down => {
                        on.pressed.set([x, y]);
                        if !on.focused.get() {
                            tx.focus(on.key.clone(), false);
                        }
                    }
                    Phase::Move => {
                        on.view.input(Input::Move { x, y, mods });
                        return tx.live_only();
                    }
                    Phase::Up => {}
                }
                on.view.input(Input::Button {
                    x,
                    y,
                    button,
                    down: drag.phase == Phase::Down,
                    clicks: drag.clicks,
                    mods,
                });
            });
        let on = self.clone();
        let page = page.on_pointer_move_local(move |_: &mut S, at, tx: &mut Tx| {
            if !at.pressing {
                on.view.input(Input::Move {
                    x: at.x,
                    y: at.y,
                    mods: mods(tx.mods()),
                });
            }
            tx.live_only();
        });
        let on = self.clone();
        let page = page.on_hover_change(move |_: &mut S, inside, tx: &mut Tx| {
            if !inside {
                on.view.input(Input::Move {
                    x: -1.0,
                    y: -1.0,
                    mods: Mods::default(),
                });
            }
            tx.live_only();
        });
        let on = self.clone();
        let page = page.on_wheel(move |_: &mut S, wheel, tx: &mut Tx| {
            on.view.input(Input::Wheel {
                x: wheel.x,
                y: wheel.y,
                dx: wheel.dx,
                dy: wheel.dy,
                mods: mods(wheel.mods),
            });
            tx.live_only();
            true
        });
        let on = self.clone();
        let page = page.on_focus_change(move |_: &mut S, focused, _| {
            if on.focused.replace(focused) != focused {
                on.view.input(Input::Focus(focused));
            }
        });
        let on = self.clone();
        let page = page
            .on_key(move |_: &mut S, event: &KeyEvent, tx: &mut Tx| on.key_down::<S>(event, tx));
        let on = self.clone();
        page.on_key_up(move |_: &mut S, event: &KeyEvent, tx: &mut Tx| {
            // A paste presses and releases its own.
            if let Some(stroke) = stroke(event, tx, false).filter(|_| !event.is_command('v')) {
                on.view.input(Input::Key(stroke));
            }
            true
        })
    }

    /// The page over the whole of its parent, whose size is `size`.
    pub(crate) fn filling<S: 'static>(self: &Rc<Self>, size: [f32; 2]) -> El {
        self.element::<S>(Bounds {
            width: size[0],
            height: size[1],
            ..Bounds::default()
        })
    }

    fn key_down<S: 'static>(self: &Rc<Self>, event: &KeyEvent, tx: &mut Tx) -> bool {
        let combo = combo(event);
        // A sign on a shifted key (`+`) is written without its Shift.
        let sign = !combo.ends_with(char::is_alphanumeric);
        if self.kept.contains(&combo) || sign && self.kept.contains(&combo.replace("shift+", "")) {
            return false;
        }
        // What a browser does with these itself.
        match (&event.key, event.mods.alt) {
            (Key::Function(5), false) => {
                self.view.reload();
                return true;
            }
            (Key::Left, true) => {
                self.view.go_back();
                return true;
            }
            (Key::Right, true) => {
                self.view.go_forward();
                return true;
            }
            _ => {}
        }
        let shift_insert = event.key == Key::Insert && event.mods.shift;
        if event.is_command('v') || shift_insert {
            self.paste::<S>(tx);
            return true;
        }
        match (&event.key, stroke(event, tx, true)) {
            (_, Some(stroke)) => self.view.input(Input::Key(stroke)),
            // More than one character in one press: a dead key that did not combine.
            (Key::Text(text), None) => self.view.input(Input::Text(text.clone())),
            _ => return false,
        }
        true
    }

    fn paste<S: 'static>(self: &Rc<Self>, tx: &mut Tx) {
        let on = self.clone();
        tx.read_clipboard(move |_: &mut S, content, _| {
            if !content.text().is_empty() {
                on.view.input(Input::Paste(content.text().to_owned()));
            }
        });
    }

    /// Presses an editing chord in the page, as the context menu's rows do.
    fn chord(&self, letter: char) {
        for down in [true, false] {
            self.view.input(Input::Key(KeyStroke {
                key: letter.to_string(),
                code: format!("Key{}", letter.to_ascii_uppercase()),
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
                down,
                repeat: false,
            }));
        }
    }

    /// Does what the page asks; a dialog is for the caller to show.
    pub(crate) fn asked(
        self: &Rc<Self>,
        state: &mut AppState,
        asks: PageAsks,
        in_window: bool,
        tx: &mut Tx,
    ) {
        match asks {
            PageAsks::Cursor(shape) => {
                self.cursor.set(cursor(&shape));
                self.stale.store(true, Ordering::Release);
            }
            PageAsks::Copied(text) => tx.copy(text),
            PageAsks::Focus if in_window => tx.focus(self.key.clone(), false),
            PageAsks::Menu(target) if in_window => self.menu(state, target, tx),
            PageAsks::Files { multiple } => {
                let on = self.clone();
                tx.open_files(
                    rune::FileDialogOptions::default(),
                    move |_: &mut AppState, answer, _| {
                        let mut files = answer.ok().flatten().unwrap_or_default();
                        if !multiple {
                            files.truncate(1);
                        }
                        on.view.choose_files(files);
                    },
                );
            }
            PageAsks::Focus | PageAsks::Menu(_) | PageAsks::Dialog(_) => {}
        }
    }

    fn menu(self: &Rc<Self>, state: &mut AppState, target: MenuTarget, tx: &mut Tx) {
        let mut menu = PopupMenu::new();
        if target.link.is_some() {
            menu = menu
                .item(PopupItem::new("open", t!("Open in system browser")))
                .item(PopupItem::new("copy-link", t!("Copy link")))
                .separator();
        }
        if target.editable {
            menu = menu.item(PopupItem::new("cut", t!("Cut")).enabled(target.selection));
        }
        menu = menu.item(PopupItem::new("copy", t!("Copy")).enabled(target.selection));
        if target.editable {
            menu = menu.item(PopupItem::new("paste", t!("Paste", context = "verb")));
        }
        menu = menu.item(PopupItem::new("select-all", t!("Select all")));
        let (corner, [x, y]) = (self.place.get().0, self.pressed.get());
        let on = self.clone();
        let at = PopupAnchor::Point(corner[0] + x, corner[1] + y);
        state.show_menu(tx, menu, at, move |state: &mut AppState, picked, tx| {
            match (picked, target.link) {
                (Some("open"), Some(link)) => {
                    state.open_host_url(&link, tx);
                }
                (Some("copy-link"), Some(link)) => tx.copy(link),
                (Some("cut"), _) => on.chord('x'),
                (Some("copy"), _) => on.chord('c'),
                (Some("paste"), _) => on.paste::<AppState>(tx),
                (Some("select-all"), _) => on.chord('a'),
                _ => {}
            }
            tx.focus(on.key.clone(), false);
        });
    }
}

fn mods(mods: rune::Mods) -> Mods {
    Mods {
        alt: mods.alt,
        ctrl: mods.ctrl,
        meta: mods.logo,
        shift: mods.shift,
    }
}

/// The key as the forwarded shortcuts write it (`mod+shift+j`).
fn combo(event: &KeyEvent) -> String {
    let m = event.mods;
    let key = dom_key(event).unwrap_or_default().to_lowercase();
    let mut out = String::new();
    for (held, name) in [
        (m.ctrl || m.logo, "mod+"),
        (m.alt, "alt+"),
        (m.shift, "shift+"),
    ] {
        if held {
            out.push_str(name);
        }
    }
    out + &key
}

/// `KeyboardEvent.key`; none for what is not one key.
fn dom_key(event: &KeyEvent) -> Option<String> {
    Some(
        match &event.key {
            Key::Text(text) if text.chars().count() == 1 => return Some(text.clone()),
            Key::Command(letter) if event.mods.shift => {
                return Some(letter.to_uppercase().collect());
            }
            Key::Command(letter) => return Some(letter.to_string()),
            Key::Function(n) => return Some(format!("F{n}")),
            Key::Enter => "Enter",
            Key::Backspace => "Backspace",
            Key::Delete => "Delete",
            Key::Left => "ArrowLeft",
            Key::Right => "ArrowRight",
            Key::Up => "ArrowUp",
            Key::Down => "ArrowDown",
            Key::Home => "Home",
            Key::End => "End",
            Key::PageUp => "PageUp",
            Key::PageDown => "PageDown",
            Key::Insert => "Insert",
            Key::Pause => "Pause",
            Key::Escape => "Escape",
            Key::Tab => "Tab",
            Key::ContextMenu => "ContextMenu",
            _ => return None,
        }
        .to_owned(),
    )
}

fn stroke(event: &KeyEvent, tx: &Tx, down: bool) -> Option<KeyStroke> {
    Some(KeyStroke {
        key: dom_key(event)?,
        // The names of physical keys are the DOM's.
        code: tx
            .physical_key()
            .map(|key| format!("{key:?}"))
            .unwrap_or_default(),
        mods: mods(event.mods),
        down,
        repeat: down && tx.key_repeat(),
    })
}

fn cursor(shape: &str) -> Cursor {
    match shape {
        "pointer" => Cursor::Pointer,
        "text" | "vertical-text" => Cursor::Text,
        "grab" => Cursor::Grab,
        "grabbing" => Cursor::Grabbing,
        "not-allowed" | "no-drop" => Cursor::NotAllowed,
        "move" | "all-scroll" => Cursor::Move,
        "col-resize" => Cursor::ResizeColumn,
        "row-resize" => Cursor::ResizeRow,
        "ew-resize" => Cursor::ResizeEw,
        "ns-resize" => Cursor::ResizeNs,
        "nwse-resize" | "nw-resize" | "se-resize" => Cursor::ResizeNwse,
        "nesw-resize" | "ne-resize" | "sw-resize" => Cursor::ResizeNesw,
        "n-resize" => Cursor::ResizeN,
        "e-resize" => Cursor::ResizeE,
        "s-resize" => Cursor::ResizeS,
        "w-resize" => Cursor::ResizeW,
        "alias" => Cursor::Alias,
        "copy" => Cursor::Copy,
        "crosshair" => Cursor::Crosshair,
        "cell" => Cursor::Cell,
        "zoom-in" => Cursor::ZoomIn,
        "zoom-out" => Cursor::ZoomOut,
        "help" => Cursor::Help,
        "wait" | "progress" => Cursor::Progress,
        "none" => Cursor::Hidden,
        _ => Cursor::Default,
    }
}

// --- a page's own dialog ---------------------------------------------------------------------

/// The dialog a tab's page waits for.
#[derive(Default)]
pub(crate) struct WaitingDialog {
    dialog: Option<PageDialog>,
    text: TextEdit,
}

impl AppState {
    /// What a tab's page asked of the window.
    pub(crate) fn browser_asked(&mut self, tab: &str, asks: PageAsks, tx: &mut Tx) {
        if let PageAsks::Dialog(dialog) = asks {
            let Some(dialog) = dialog else {
                self.browser.tools.dialogs.remove(tab);
                return;
            };
            // The floating player has no room for the card: the panel does.
            self.browser_unfloat(tab);
            let mut waiting = WaitingDialog::default();
            waiting.text.replace_text(&dialog.text);
            let first = if dialog.kind == "prompt" {
                "browser-dialog-text"
            } else {
                "browser-dialog-ok"
            };
            tx.focus_when_shown(first, false);
            waiting.dialog = Some(dialog);
            self.browser
                .tools
                .dialogs
                .insert(tab.to_owned(), Box::new(waiting));
            return;
        }
        let in_window = !self.browser.popped(tab);
        if let Some(painted) = self.browser.painted(tab) {
            painted.asked(self, asks, in_window, tx);
        }
    }

    fn answer_page_dialog(&mut self, tab: &str, agreed: bool) {
        if let Some(waiting) = self.browser.tools.dialogs.remove(tab)
            && let Some(page) = self.browser.pages.get(tab)
        {
            page.view().answer_dialog(agreed, &waiting.text.text);
            page.focus_page();
        }
    }

    /// Whether any painted page needs its element built again.
    pub(crate) fn painted_stale(&self) -> bool {
        let tabs = self
            .browser
            .pages
            .keys()
            .filter(|tab| !self.browser.popped(tab))
            .filter_map(|tab| self.browser.painted(tab));
        tabs.chain(self.dialog_painted())
            .fold(false, |stale, painted| painted.take_stale() | stale)
    }

    /// The input method spoke while no field has the keyboard.
    pub(crate) fn page_ime(&mut self, event: &rune::Ime, _: &mut Tx) -> bool {
        self.browser
            .pages
            .keys()
            .filter(|tab| !self.browser.popped(tab))
            .filter_map(|tab| self.browser.painted(tab))
            .chain(self.dialog_painted())
            .find(|painted| painted.focused())
            .is_some_and(|painted| painted.ime(event))
    }

    /// The window was minimised or came back: a painted page nobody sees draws nothing.
    pub(crate) fn painted_follow_window(&self, visible: bool) {
        for (tab, page) in &self.browser.pages {
            if self.browser.painted(tab).is_some() && !self.browser.popped(tab) {
                page.view().set_visible(visible && page.visible.get());
            }
        }
    }
}

/// `alert`, `confirm`, `prompt` and "leave this page?", as a card over the page's top: a page
/// that waits for its dialog cannot lay itself out for less room.
pub(crate) fn dialog_card(state: &AppState, tab: &str, kit: &Kit) -> Option<El> {
    let waiting = state.browser.tools.dialogs.get(tab)?;
    let dialog = waiting.dialog.as_ref()?;
    let message = if dialog.message.is_empty() && dialog.kind == "beforeunload" {
        t!("Leave this page? Changes you made may not be saved.")
    } else {
        dialog.message.clone()
    };
    let field = (dialog.kind == "prompt").then(|| {
        let (a, b) = (tab.to_owned(), tab.to_owned());
        TextInput::new(&waiting.text)
            .label(t!("Browser dialog"))
            .width(None)
            .on_edit(move |state: &mut AppState| {
                &mut state
                    .browser
                    .tools
                    .dialogs
                    .entry(a.clone())
                    .or_default()
                    .text
            })
            .on_key(move |state: &mut AppState, event, _tx| match event.key {
                Key::Enter | Key::Escape => {
                    state.answer_page_dialog(&b, event.key == Key::Enter);
                    true
                }
                _ => false,
            })
            .build(kit)
            .key("browser-dialog-text")
    });
    let (no, yes) = (tab.to_owned(), tab.to_owned());
    let cancel = (dialog.kind != "alert").then(|| {
        rune_kit::Button::new(t!("Cancel"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(move |state: &mut AppState| state.answer_page_dialog(&no, false))
            .build(kit)
            .key("browser-dialog-cancel")
    });
    Some(
        col()
            .key("browser-dialog")
            .role("dialog")
            .label(t!("Browser dialog"))
            .absolute(0.0, 0.0)
            .w_full()
            .gap(8.0)
            .px(12.0)
            .py(10.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
            .fill(kit.c.bg_base)
            .child(
                text(message)
                    .font(kit.ty.small)
                    .color(kit.c.text_base)
                    .wrap(),
            )
            .children(field)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .children(cancel)
                    .child(
                        rune_kit::Button::new(jsx!("Accept"))
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| {
                                state.answer_page_dialog(&yes, true)
                            })
                            .build(kit)
                            .key("browser-dialog-ok"),
                    ),
            ),
    )
}

// --- no browser --------------------------------------------------------------------------------

/// Instead of the page when no browser can show it: why, and the way out.
pub(crate) fn problem_page(problem: &Problem, install: &ochre_webview::Install, kit: &Kit) -> El {
    use ochre_webview::Install;
    let (title, why) = match problem {
        Problem::Missing => (
            t!("No browser to show pages with"),
            t!(
                "Install Chromium, Chrome, Edge, Brave or Vivaldi, or let Ochre download Chrome for Testing from Google. It goes into Ochre''s own folder."
            ),
        ),
        Problem::NoSandbox => (
            t!("The browser may not use its sandbox here"),
            t!(
                "This system does not allow unprivileged user namespaces, and Ochre does not show pages without a sandbox. A Chromium from the system''s own packages usually may use them."
            ),
        ),
        Problem::Failed(reason) => (t!("The browser did not start"), reason.clone()),
    };
    let progress = match install {
        Install::Running { done, total } => {
            let percent = if *total > 0 { done * 100 / total } else { 0 };
            Some(format!("{} {percent}%", t!("Downloading\u{2026}")))
        }
        Install::Failed(reason) => Some(reason.clone()),
        Install::Idle => None,
    };
    let running = matches!(install, Install::Running { .. });
    let button = match problem {
        Problem::Missing => (!running).then(|| {
            rune_kit::Button::new(t!("Download", context = "verb"))
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| {
                    if let Some(factory) = state.browser_factory() {
                        factory.install();
                    }
                })
                .build(kit)
                .key("browser-install")
        }),
        _ => None,
    };
    let line = |words: String| {
        text(words)
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .align(rune::Align::Center)
            .max_w(420.0)
            .wrap()
    };
    col()
        .key("browser-problem")
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .padding(24.0)
        .child(
            text(title)
                .font(rune::TextStyle::new(17.0, 600.0).lh(24.0))
                .color(kit.c.text_base),
        )
        .child(line(why))
        .children(progress.map(line))
        .children(button)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(key: Key, mods: rune::Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    #[test]
    fn a_shortcut_is_written_as_the_key_rules_write_it() {
        let ctrl = rune::Mods {
            ctrl: true,
            cmd: true,
            ..rune::Mods::default()
        };
        let both = rune::Mods {
            shift: true,
            ..ctrl
        };
        assert_eq!(combo(&event(Key::Command('l'), ctrl)), "mod+l");
        assert_eq!(combo(&event(Key::Command('j'), both)), "mod+shift+j");
        assert_eq!(
            combo(&event(Key::Text("a".into()), rune::Mods::default())),
            "a"
        );
    }

    #[test]
    fn keys_have_their_dom_names() {
        let none = rune::Mods::default();
        for (key, name) in [
            (Key::Left, Some("ArrowLeft")),
            (Key::Text("ß".into()), Some("ß")),
            (Key::Text("´x".into()), None),
            (Key::Function(5), Some("F5")),
        ] {
            assert_eq!(dom_key(&event(key, none)).as_deref(), name);
        }
        let shift = rune::Mods {
            shift: true,
            ..none
        };
        assert_eq!(
            dom_key(&event(Key::Command('z'), shift)).as_deref(),
            Some("Z")
        );
    }
}
