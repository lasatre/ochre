//! The sidebar's project scope, after T3's project scope combobox: any number of projects (a
//! click picks one, Shift+click or Shift+Enter toggles), "All projects" clears it, and a search
//! field narrows the list.

use crate::broadcast::TextInput;
use ochre_core::ProjectId;
use ochre_i18n::t;
use rune::{Color, El, Key, KeyEvent, PopupItem, PopupMenu, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, Placement, popover};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::machines::Place;
use crate::owner::Owner;
use crate::project_groups::{Group, members};
use crate::theme::Side;
use crate::view::{glyph, project_chip};

/// The open scope picker.
#[derive(Default)]
pub(crate) struct ScopePicker {
    query: TextEdit,
    active: usize,
    /// The machines are listed at its foot.
    pub(crate) machines_open: bool,
}

/// One row of the picker.
#[derive(Clone, PartialEq)]
enum Entry {
    Add,
    All,
    /// A project, wherever it is checked out.
    Project(Vec<(Place, ProjectId)>),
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

    /// The projects the whole sidebar is limited to.
    pub(crate) fn all_scope(&self) -> Vec<(Place, ProjectId)> {
        let states = crate::sidebar_list::shown(self).into_iter();
        states
            .flat_map(|s| s.scope().into_iter().map(|id| (s.place.clone(), id)))
            .collect()
    }

    /// A scope change drops a selection the new list may hide.
    pub(crate) fn scope_to(&mut self, scope: Vec<(Place, ProjectId)>) {
        self.everywhere(|state| {
            let own = scope.iter().filter(|(place, _)| *place == state.place);
            state.project_scope = own.map(|(_, id)| id.clone()).collect();
        });
        self.clear_selection();
    }

    pub(crate) fn toggle_scope(&mut self, group: &[(Place, ProjectId)]) {
        let mut scope = self.all_scope();
        let had = scope.len();
        scope.retain(|member| !group.contains(member));
        if scope.len() == had {
            scope.extend_from_slice(group);
        }
        self.scope_to(scope);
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
        let all = crate::sidebar_list::shown(self).into_iter().flat_map(|on| {
            crate::projects::pickable(on)
                .into_iter()
                .map(move |p| (on, p))
        });
        let found = self.grouped(all).into_iter().filter(|group| {
            let named = |name: &str| ochre_wire::search_fold::fold_search(name).contains(&query);
            query.is_empty()
                || named(&Self::group_name(group))
                || group.iter().any(|(_, p)| named(&p.name))
        });
        entries.extend(found.map(|group| Entry::Project(members(&group))));
        entries
    }

    pub(crate) fn open_scope_picker(&mut self) {
        // None is open yet, so these are the entries without a search.
        let entries = self.scope_entries();
        let first = self.all_scope().into_iter().next();
        let at = first
            .and_then(|first| {
                entries
                    .iter()
                    .position(|e| matches!(e, Entry::Project(group) if group.contains(&first)))
            })
            .unwrap_or(1);
        self.scope_picker = Some(Box::new(ScopePicker {
            query: TextEdit::default(),
            active: at,
            machines_open: self.machines_filtered(),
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
                self.scope_to(vec![]);
                self.close_scope_picker();
            }
            Entry::Project(group) if additive => self.toggle_scope(group),
            Entry::Project(group) => {
                self.scope_to(group.clone());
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

/// The projects the sidebar is limited to.
fn scoped(state: &AppState) -> Vec<Group<'_>> {
    let mut out = Vec::new();
    for (place, id) in state.all_scope() {
        if let Some(on) = state.at(&place) {
            out.extend(on.projects.iter().find(|p| p.id == id).map(|p| (on, p)));
        }
    }
    state.grouped(out)
}

/// The sidebar button's label: T3's "Projects: A, B", and the machines when some are left out.
pub(crate) fn trigger_label(state: &AppState) -> String {
    let names: Vec<String> = scoped(state).iter().map(AppState::group_name).collect();
    let projects = if names.is_empty() {
        t!("Projects")
    } else {
        t!("Projects: {projects}", projects = names.join(", "))
    };
    if state.machines_filtered() {
        format!(
            "{projects} \u{b7} {}",
            crate::machines::filter::label(state)
        )
    } else {
        projects
    }
}

/// The button's mark: the project's own icon for one, two overlapping for several. A dot says
/// that machines are left out.
pub(crate) fn trigger_icon(state: &AppState, kit: &Kit, side: &Side) -> El {
    let scoped: Vec<_> = scoped(state).into_iter().map(|group| group[0]).collect();
    let icon = match scoped.as_slice() {
        [] => glyph(&icons::FOLDER_PLUS, 16.0, side.icon),
        [(on, one)] => project_chip(on, kit, one, 16.0),
        [(on_a, a), (on_b, b), ..] => row()
            .child(project_chip(on_a, kit, a, 14.0))
            .child(el().w(-4.0))
            .child(project_chip(on_b, kit, b, 14.0)),
    };
    if !state.machines_filtered() {
        return icon;
    }
    el().child(icon).child(
        el().pin(None, Some(-2.0), Some(-2.0), None)
            .size(6.0, 6.0)
            .radius(3.0)
            .fill(kit.c.text_accent),
    )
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
    let chosen = state.all_scope();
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
        .children(crate::machines::filter::section(
            state,
            picker.machines_open,
            kit,
        ))
}

fn entry_row(
    state: &AppState,
    kit: &Kit,
    index: usize,
    entry: &Entry,
    chosen: &[(Place, ProjectId)],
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
        Entry::Project(group) => {
            let found: Group = group
                .iter()
                .filter_map(|(place, id)| {
                    let on = state.at(place)?;
                    Some((on, on.projects.iter().find(|p| p.id == *id)?))
                })
                .collect();
            (
                AppState::group_name(&found),
                group.iter().any(|member| chosen.contains(member)),
                match found.first() {
                    Some((on, p)) => project_chip(on, kit, p, 16.0),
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
    if let Entry::Project(group) = entry {
        let mut places: Vec<&Place> = group.iter().map(|(place, _)| place).collect();
        places.dedup();
        for place in places.into_iter().filter(|place| place.is_some()) {
            let on = t!("On {name}", name = state.name_of(place));
            r = r.child(el().role("img").label(on.clone()).help(on).child(glyph(
                state.icon_of(place),
                14.0,
                kit.c.icon_muted,
            )));
        }
    }
    if selected && !matches!(entry, Entry::Add) {
        r = r.child(glyph(&icons::CHECK, 14.0, kit.c.text_accent));
    }
    if let Entry::Project(group) = entry
        && let Some((place, id)) = group.first().cloned()
    {
        let on = state.at(&place).unwrap_or(state);
        let owner = Owner::of(on);
        let pinned = group.iter().any(|(place, id)| {
            let on = state.at(place);
            let project = on.and_then(|on| on.projects.iter().find(|p| p.id == *id));
            project.is_some_and(|p| p.pinned_at.is_some())
        });
        let mut reached = group.clone();
        reached.retain(|(place, _)| state.at(place).is_some_and(|on| !on.row_away()));
        let menu = PopupMenu::new()
            .item(if pinned {
                PopupItem::new("unpin", t!("Unpin project")).enabled(!reached.is_empty())
            } else {
                PopupItem::new("pin", t!("Pin project")).enabled(!reached.is_empty())
            })
            .item(PopupItem::new("project-settings", t!("Project settings")));
        r = r.on_secondary_press(owner.secondary(move |state, press, tx| {
            let (id, reached) = (id.clone(), reached.clone());
            state.show_menu(
                tx,
                menu.clone(),
                press,
                move |state: &mut AppState, picked, tx| match picked {
                    Some("pin" | "unpin") => state.tell_window(tx, move |state, tx| {
                        for (place, id) in reached {
                            state.on_row(&place, tx, |on, _| on.pin_project(id, !pinned));
                        }
                    }),
                    Some("project-settings") => {
                        state.tell_window(tx, |state, _| state.close_scope_picker());
                        state.in_window(tx, |state, _| state.open_project_settings(id));
                    }
                    _ => {}
                },
            );
        }));
    }
    r
}
