//! The app's pop-up and context menus, drawn in the window in the theme's colours.
//! [`AppState::show_menu`] stands in for `rune::Tx::popup_menu`, whose menu on Windows is the
//! system's own and ignores the theme: the same menu, anchor and callback, kept in the state
//! until something is picked or the menu is dismissed.

use std::cell::Cell;

use ochre_core::{ProjectId, ThreadId};
use rune::{Cx, El, KeyEvent, PopupAnchor, PopupEntry, PopupItem, PopupMenu, Tx};
use rune_kit::{Kit, Menu, MenuEntry, MenuItem};

use crate::app::AppState;

const KEY: &str = "app-menu";
/// The narrowest a menu is, and the widest it grows to match the button it opens under.
const WIDTH: [f32; 2] = [160.0, 320.0];
/// The space between a button and its menu (T3's `sideOffset`).
const GAP: f32 = 4.0;
/// How [`Look`] marks an item: rune draws symbols on macOS only.
const DANGER: &str = "danger";
const PROGRAM: &str = "program";

type OnPick = Box<dyn FnOnce(&mut AppState, Option<&str>, &mut Tx)>;

/// The menu on screen.
pub(crate) struct OpenMenu {
    menu: PopupMenu,
    anchor: PopupAnchor,
    /// Where the anchor last was: a button that shows on hover goes once the menu is over it.
    rect: Cell<[f32; 4]>,
    /// The entries whose submenus are open, outermost first.
    submenu: Vec<usize>,
    over: Place,
    on_pick: OnPick,
}

/// The thread or draft a menu opened over; it closes when another one shows.
type Place = (Option<ThreadId>, Option<ProjectId>);

/// What a menu item can say beyond rune's own settings.
pub(crate) trait Look {
    /// An item that deletes something, in the danger colour.
    fn danger(self) -> Self;
    /// An item whose id is a program's ([`crate::open_in::item_icon`]), with its icon.
    fn program(self) -> Self;
}

impl Look for PopupItem {
    fn danger(self) -> Self {
        self.symbol(DANGER)
    }

    fn program(self) -> Self {
        self.symbol(PROGRAM)
    }
}

impl AppState {
    /// Opens `menu` under the element `anchor` names, or at a point. `on_pick` runs once, with
    /// the picked item's id or with `None` when the menu closes without one. A menu that is
    /// already open is dismissed first.
    pub(crate) fn show_menu(
        &mut self,
        tx: &mut Tx,
        menu: PopupMenu,
        anchor: impl Into<PopupAnchor>,
        on_pick: impl FnOnce(&mut AppState, Option<&str>, &mut Tx) + 'static,
    ) {
        self.ask_menu(tx, menu, anchor.into(), Box::new(on_pick));
    }

    fn ask_menu(&mut self, tx: &mut Tx, menu: PopupMenu, anchor: PopupAnchor, on_pick: OnPick) {
        if !self.front {
            // The window shows it, and the answer comes back to this machine.
            let place = self.place.clone();
            let answer: OnPick = Box::new(move |state, picked, tx| {
                state.on_row(&place, tx, |state, tx| on_pick(state, picked, tx));
            });
            self.tell_window(tx, |state, tx| state.ask_menu(tx, menu, anchor, answer));
            return;
        }
        self.answer_menu(None, tx);
        let rect = match anchor {
            PopupAnchor::Point(x, y) => [x, y, 0.0, 0.0],
            PopupAnchor::Key(_) => [0.0; 4],
        };
        self.extra.menu = Some(OpenMenu {
            menu,
            anchor,
            rect: Cell::new(rect),
            submenu: Vec::new(),
            over: self.menu_place(),
            on_pick,
        });
    }

    /// Closes the open menu with its answer.
    fn answer_menu(&mut self, picked: Option<&str>, tx: &mut Tx) {
        if let Some(open) = self.extra.menu.take() {
            (open.on_pick)(self, picked, tx);
        }
    }

    pub(crate) fn dismiss_menu(&mut self, tx: &mut Tx) {
        self.answer_menu(None, tx);
    }

    /// Dismisses a menu whose thread is no longer the one on screen. True when it did.
    pub(crate) fn dismiss_stale_menu(&mut self, tx: &mut Tx) -> bool {
        let stale = self.extra.menu.is_some() && self.open_menu().is_none();
        if stale {
            self.answer_menu(None, tx);
        }
        stale
    }

    fn menu_place(&self) -> Place {
        (self.selected.clone(), self.draft_project.clone())
    }

    pub(crate) fn open_menu(&self) -> Option<&OpenMenu> {
        self.extra
            .menu
            .as_ref()
            .filter(|open| open.over == self.menu_place())
    }

    /// While a menu is open the window's own shortcuts rest, as under a system menu: a chord is
    /// taken here, and any other key is left (`false`) for rune to move through the menu with.
    pub(crate) fn menu_key(&self, event: &KeyEvent) -> Option<bool> {
        let mods = event.mods;
        self.open_menu()
            .map(|_| mods.ctrl || mods.cmd || mods.alt || mods.logo)
    }

    fn toggle_submenu(&mut self, path: &[usize], open: bool) {
        let Some(menu) = &mut self.extra.menu else {
            return;
        };
        if open {
            menu.submenu = path.to_vec();
        } else if menu.submenu.starts_with(path) {
            menu.submenu.truncate(path.len() - 1);
        }
    }
}

/// Whether each entry shows a check mark or room for one: in a group with a checked item the
/// others are unchecked choices, not plain commands.
fn checks(entries: &[PopupEntry]) -> Vec<Option<bool>> {
    entries
        .split_inclusive(|e| matches!(e, PopupEntry::Separator))
        .flat_map(|group| {
            let marked = |e: &PopupEntry| matches!(e, PopupEntry::Item(i) if i.is_checked());
            let choices = group.iter().any(marked);
            group.iter().map(move |e| choices.then(|| marked(e)))
        })
        .collect()
}

fn rows(
    entries: &[PopupEntry],
    at: &[usize],
    open: &[usize],
    icon: &dyn Fn(&str) -> El,
) -> Vec<MenuEntry> {
    entries
        .iter()
        .zip(checks(entries))
        .enumerate()
        .map(|(index, (entry, checked))| match entry {
            PopupEntry::Item(item) => MenuEntry::item(command(item, checked, icon)),
            PopupEntry::Submenu {
                title,
                menu,
                enabled,
            } => {
                let path: Vec<usize> = at.iter().copied().chain([index]).collect();
                let shown = *enabled && open.starts_with(&path);
                let slug: Vec<String> = path.iter().map(usize::to_string).collect();
                let inside = rows(menu.entries(), &path, open, icon);
                let pressed = path.clone();
                MenuEntry::item(
                    MenuItem::new(title)
                        .key(format!("menu-sub-{}", slug.join("-")))
                        .disabled(!*enabled)
                        .submenu(inside, shown)
                        .on_submenu(move |state: &mut AppState, on| state.toggle_submenu(&path, on))
                        .on_select(move |state: &mut AppState| {
                            state.toggle_submenu(&pressed, true)
                        }),
                )
            }
            _ => MenuEntry::Separator,
        })
        .collect()
}

fn command(item: &PopupItem, checked: Option<bool>, icon: &dyn Fn(&str) -> El) -> MenuItem {
    let id = item.id().to_owned();
    let mut row = MenuItem::new(item.title())
        .key(format!("menu-item-{id}"))
        .danger(item.symbol_name() == Some(DANGER))
        .disabled(!item.is_enabled())
        .on_select_tx(move |state: &mut AppState, tx: &mut Tx| state.answer_menu(Some(&id), tx));
    if item.symbol_name() == Some(PROGRAM) {
        row = row.lead(icon(item.id()));
    }
    if let Some(on) = checked {
        row = row.checked(on);
    }
    if let Some(shortcut) = item.key_equivalent_shortcut() {
        row = row.shortcut(shortcut.menu_keycaps().join("+"));
    }
    row
}

/// Draws the open menu above everything already in `overlays`.
pub(crate) fn overlay(state: &AppState, kit: &Kit, cx: &mut Cx<AppState>, overlays: &mut Vec<El>) {
    let Some(open) = state.open_menu() else {
        return;
    };
    let mut menu = Menu::new(KEY)
        .label(rune::labels::label(rune::Label::ContextMenu))
        .open(true)
        // The app's floating surface, solid whatever the glass setting: a menu lies over text.
        .surface_fill(kit.c.surface_float.alpha(1.0))
        .inner_border(1.0)
        .padding(4.0)
        .on_close_tx(AppState::dismiss_menu);
    if let PopupAnchor::Key(key) = &open.anchor {
        // Where the window shows it: `layout` leaves out how far its page is scrolled.
        if let Some(rect) = cx.window_layout(key) {
            open.rect.set(rect);
        }
        menu = menu
            .gutter(GAP)
            .min_width(open.rect.get()[2].clamp(WIDTH[0], WIDTH[1]));
    } else {
        menu = menu.gutter(0.0).min_width(WIDTH[0]);
    }
    let icon = |id: &str| crate::open_in::item_icon(state, id, 16.0, kit);
    for entry in rows(open.menu.entries(), &[], &open.submenu, &icon) {
        menu = match entry {
            MenuEntry::Item(item) => menu.item(*item),
            MenuEntry::Separator => menu.separator(),
            MenuEntry::Label(label) => menu.group_label(label),
        };
    }
    let mut layer = Vec::new();
    let [x, y, w, h] = open.rect.get();
    let anchor = menu
        .build(kit, &mut layer)
        .absolute(x, y)
        .size(w, h)
        .unmirrored()
        .a11y_hidden();
    overlays.push(anchor);
    overlays.append(&mut layer);
}

#[cfg(test)]
#[path = "app_menu_tests.rs"]
mod tests;
