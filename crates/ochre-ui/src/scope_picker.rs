//! The sidebar's project scope, after T3's project scope combobox: any number of projects (a
//! click picks one, Shift+click or Shift+Enter toggles), "All projects" clears it, and a search
//! field narrows the list.

use crate::broadcast::TextInput;
use ochre_core::{Project, ProjectId};
use ochre_i18n::t;
use rune::{Color, El, Key, KeyEvent, PopupItem, PopupMenu, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, Placement, popover};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::theme::Side;
use crate::view::{glyph, project_chip};

/// The open scope picker.
#[derive(Default)]
pub(crate) struct ScopePicker {
    query: TextEdit,
    active: usize,
}

/// One row of the picker.
#[derive(Clone, PartialEq)]
enum Entry {
    Add,
    All,
    Project(ProjectId),
}

impl AppState {
    /// The projects the sidebar is limited to; empty shows every project. Archived and removed
    /// projects read as every project, as T3's scope does.
    pub(crate) fn scope(&self) -> Vec<ProjectId> {
        self.project_scope
            .iter()
            .filter(|id| {
                self.projects
                    .iter()
                    .any(|p| &p.id == *id && p.archived_at.is_none())
            })
            .cloned()
            .collect()
    }

    /// A scope change drops a selection the new list may hide, and starts the list at the top.
    pub(crate) fn set_scope(&mut self, scope: Vec<ProjectId>) {
        self.project_scope = scope;
        self.clear_selection();
    }

    pub(crate) fn toggle_scope(&mut self, project: &ProjectId) {
        let mut scope = self.scope();
        match scope.iter().position(|p| p == project) {
            Some(at) => {
                scope.remove(at);
            }
            None => scope.push(project.clone()),
        }
        self.set_scope(scope);
    }

    fn scope_entries(&self) -> Vec<Entry> {
        let query = self
            .scope_picker
            .as_ref()
            .map(|p| ochre_wire::search_fold::fold_search(p.query.text.trim()))
            .unwrap_or_default();
        let mut entries = vec![];
        if query.is_empty() {
            entries.push(Entry::Add);
            entries.push(Entry::All);
        }
        entries.extend(
            crate::projects::pickable(self)
                .into_iter()
                .filter(|p| {
                    query.is_empty()
                        || ochre_wire::search_fold::fold_search(&p.name).contains(&query)
                })
                .map(|p| Entry::Project(p.id.clone())),
        );
        entries
    }

    pub(crate) fn open_scope_picker(&mut self) {
        let at = self
            .scope()
            .first()
            .and_then(|id| {
                crate::projects::pickable(self)
                    .iter()
                    .position(|p| &p.id == id)
            })
            .map_or(1, |i| i + 2);
        self.scope_picker = Some(Box::new(ScopePicker {
            query: TextEdit::default(),
            active: at,
        }));
    }

    pub(crate) fn close_scope_picker(&mut self) {
        self.scope_picker = None;
    }

    fn scope_apply(&mut self, entry: &Entry, additive: bool, tx: &mut Tx) {
        match entry {
            Entry::Add => {
                self.close_scope_picker();
                self.open_add_project(tx);
            }
            Entry::All => {
                self.set_scope(vec![]);
                self.close_scope_picker();
            }
            Entry::Project(id) if additive => self.toggle_scope(id),
            Entry::Project(id) => {
                self.set_scope(vec![id.clone()]);
                self.close_scope_picker();
            }
        }
    }

    fn scope_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let entries = self.scope_entries();
        let Some(picker) = self.scope_picker.as_mut() else {
            return false;
        };
        match event.key {
            Key::Escape => {
                self.close_scope_picker();
                true
            }
            Key::Down if !entries.is_empty() => {
                picker.active = (picker.active + 1) % entries.len();
                true
            }
            Key::Up if !entries.is_empty() => {
                picker.active = (picker.active + entries.len() - 1) % entries.len();
                true
            }
            Key::Enter => {
                if let Some(entry) = entries.get(picker.active).cloned() {
                    self.scope_apply(&entry, event.mods.shift, tx);
                }
                true
            }
            _ => false,
        }
    }
}

/// The sidebar button's label: T3's "Projects: A, B".
pub(crate) fn trigger_label(state: &AppState) -> String {
    let names: Vec<&str> = state
        .scope()
        .iter()
        .filter_map(|id| state.projects.iter().find(|p| &p.id == id))
        .map(|p| p.name.as_str())
        .collect();
    if names.is_empty() {
        t!("Projects")
    } else {
        t!("Projects: {projects}", projects = names.join(", "))
    }
}

/// The button's mark: the project's own icon for one, two overlapping for several.
pub(crate) fn trigger_icon(state: &AppState, kit: &Kit, side: &Side) -> El {
    let scoped: Vec<&Project> = state
        .scope()
        .iter()
        .filter_map(|id| state.projects.iter().find(|p| &p.id == id))
        .collect();
    match scoped.as_slice() {
        [] => glyph(&icons::FOLDER_PLUS, 16.0, side.icon),
        [one] => project_chip(state, kit, one, 16.0),
        [a, b, ..] => row()
            .child(project_chip(state, kit, a, 14.0))
            .child(el().w(-4.0))
            .child(project_chip(state, kit, b, 14.0)),
    }
}

pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(picker) = &state.scope_picker else {
        return;
    };
    overlays.push(
        el().key("scope-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|state: &mut AppState| state.close_scope_picker())
            .a11y_hidden(),
    );
    overlays.push(popover::anchored(
        kit,
        popover::raised(kit, body(state, picker, kit), kit.radius.lg),
        "project-scope",
        Placement::BottomStart,
        6.0,
    ));
}

fn body(state: &AppState, picker: &ScopePicker, kit: &Kit) -> El {
    let search = row().w_full().px(12.0).pt(10.0).child(
        row()
            .w_full()
            .pb(6.0)
            .gap(6.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_focus)
            .child(glyph(
                &icons::SEARCH,
                16.0,
                kit.c.text_muted.alpha(0.55 * kit.c.text_muted.a),
            ))
            .child(
                TextInput::new(&picker.query)
                    .label(t!("Search projects"))
                    .placeholder(t!("Search projects..."))
                    .plain()
                    .width(None)
                    .on_edit(|state: &mut AppState| {
                        &mut state
                            .scope_picker
                            .get_or_insert_with(Default::default)
                            .query
                    })
                    .on_change(|state: &mut AppState, _| {
                        if let Some(p) = state.scope_picker.as_mut() {
                            p.active = 0;
                        }
                    })
                    .on_key(|state: &mut AppState, event, tx: &mut Tx| state.scope_key(event, tx))
                    .build(kit)
                    .key("scope-search")
                    .grow(1.0),
            ),
    );
    let entries = state.scope_entries();
    let chosen = state.scope();
    let mut list = col().w_full();
    if entries.is_empty() {
        list = list.child(
            row().w_full().padding(8.0).center().child(
                text(t!("No matching projects."))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            ),
        );
    }
    for (index, entry) in entries.iter().enumerate() {
        list = list.child(entry_row(state, kit, index, entry, &chosen, picker.active));
    }
    col()
        .key("scope-picker")
        .role("dialog")
        .label(t!("Projects"))
        .w(288.0)
        .child(search)
        .child(
            col()
                .key("scope-list")
                .w_full()
                .max_h(280.0)
                .scroll(rune::ScrollSpec::default())
                .px(4.0)
                .py(8.0)
                .child(list),
        )
}

fn entry_row(
    state: &AppState,
    kit: &Kit,
    index: usize,
    entry: &Entry,
    chosen: &[ProjectId],
    active: usize,
) -> El {
    let (label, selected, leading) = match entry {
        Entry::Add => (
            t!("Add project"),
            false,
            glyph(&icons::FOLDER_PLUS, 16.0, kit.c.icon_muted),
        ),
        Entry::All => (
            t!("All projects"),
            chosen.is_empty(),
            glyph(&icons::FOLDER, 16.0, kit.c.icon_muted),
        ),
        Entry::Project(id) => {
            let project = state.projects.iter().find(|p| &p.id == id);
            (
                project.map(|p| p.name.clone()).unwrap_or_default(),
                chosen.contains(id),
                match project {
                    Some(p) => project_chip(state, kit, p, 16.0),
                    None => el().size(16.0, 16.0),
                },
            )
        }
    };
    let entry_for_press = entry.clone();
    let mut r = row()
        .key(format!("scope-row-{index}"))
        .role("option")
        .label(label.clone())
        .checked(selected)
        .focusable(true)
        .w_full()
        .h(tap(32.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.sm)
        .fill(if index == active {
            kit.c.text_base.alpha(0.09)
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.text_base.alpha(0.06))
        .on_hover(move |state: &mut AppState| {
            if let Some(p) = state.scope_picker.as_mut() {
                p.active = index;
            }
        })
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let additive = tx.mods().shift;
            state.scope_apply(&entry_for_press, additive, tx);
        })
        .child(leading)
        .child(
            text(label)
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if selected && !matches!(entry, Entry::Add) {
        r = r.child(glyph(&icons::CHECK, 14.0, kit.c.text_accent));
    }
    if let Entry::Project(id) = entry {
        let id = id.clone();
        let menu = {
            let pinned = state
                .projects
                .iter()
                .find(|p| p.id == id)
                .is_some_and(|p| p.pinned_at.is_some());
            PopupMenu::new()
                .item(if pinned {
                    PopupItem::new("unpin", t!("Unpin project"))
                } else {
                    PopupItem::new("pin", t!("Pin project"))
                })
                .item(PopupItem::new("project-settings", t!("Project settings")))
        };
        r = r.on_secondary_press(
            move |state: &mut AppState, press: rune::PointerPress, tx: &mut Tx| {
                let id = id.clone();
                state.show_menu(
                    tx,
                    menu.clone(),
                    press,
                    move |state: &mut AppState, picked, _tx| match picked {
                        Some("pin" | "unpin") => state.toggle_project_pin(id.clone()),
                        Some("project-settings") => {
                            state.close_scope_picker();
                            state.open_project_settings(id.clone());
                        }
                        _ => {}
                    },
                );
            },
        );
    }
    r
}
