//! Thread groups in the interface (T3's `SidebarThreadGroup.tsx`, `ThreadGroupDialog.tsx`,
//! `draftThreadGroup.ts`): the sidebar heading and its menu, the dialogs, and what the thread
//! menus offer. What a list shows of them is worked out in `ochre_wire::thread_groups`.

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::{Project, ProjectIcon, ProjectId, ThreadGroup, ThreadId};
use ochre_i18n::{jsx, t};
use ochre_wire::ThreadSummary;
use ochre_wire::source_control::Cta;
use ochre_wire::thread_groups::{self, GroupStatus, Heading, Rolled, Row, Section};
use ochre_wire::threads::ShelfAction;
use rune::{Color, El, PopupItem, PopupMenu, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::owner::Owner;
use crate::projects::{IconPicker, custom_icon, icon_color, icon_fields, lucide_icon};
use crate::status_icon::StatusIcon;
use crate::theme::Look;
use crate::view::{glyph, input_color, now_millis};

enum Ask {
    /// "Add to group…" for these threads.
    Add(Vec<ThreadId>),
    Edit(ThreadGroup),
    Dissolve(ThreadGroup),
}

pub(crate) struct GroupDialog {
    ask: Ask,
    name: TextEdit,
    /// Edit's icon fields; nothing they hold counts until one is touched.
    pub(crate) picker: Option<IconPicker>,
    icon: Option<ProjectIcon>,
    busy: bool,
}

#[derive(Default)]
pub(crate) struct GroupsUi {
    pub(crate) dialog: Option<GroupDialog>,
    /// "Unpin group" waiting for its confirmation.
    unpin: Option<ThreadGroup>,
    /// The group the open draft starts its thread in.
    pub(crate) draft: Option<ThreadGroup>,
    /// The group the next draft opens in.
    pub(crate) next: Option<ThreadGroup>,
    /// The heading under the pointer, by row key.
    hovered: Option<String>,
}

// ---- What the sidebar lists ----

/// Reads over every thread, made once per list and only when a group asks.
pub(crate) struct Lists<'a> {
    state: &'a AppState,
    on: bool,
    icons: HashMap<&'a str, &'a ProjectIcon>,
    rolled: OnceCell<(HashSet<ThreadId>, HashSet<ThreadId>)>,
}

impl<'a> Lists<'a> {
    pub(crate) fn new(state: &'a AppState) -> Self {
        let on = state.client.thread_groups_enabled();
        Self {
            state,
            on,
            icons: if on {
                thread_groups::icons(&state.threads)
            } else {
                HashMap::new()
            },
            rolled: OnceCell::new(),
        }
    }

    pub(crate) fn on(&self) -> bool {
        self.on
    }

    /// The threads a side chat or subagent asks something for, and those that wait on one.
    fn rolled(&self, thread: &ThreadSummary) -> Rolled {
        let (requests, waiting) = self.rolled.get_or_init(|| {
            let parents: HashMap<&ThreadId, ThreadId> = self
                .state
                .threads
                .iter()
                .filter_map(|s| {
                    let side = s.thread.side_chat.as_ref();
                    let parent = side
                        .map(|c| c.parent_thread_id.clone())
                        .or_else(|| crate::sidebar::parent_of(&s.thread))?;
                    Some((&s.thread.id, parent))
                })
                .collect();
            let (mut requests, mut waiting) = (HashSet::new(), HashSet::new());
            for s in &self.state.threads {
                let asks = crate::side_chat_ui::need_of(s).is_some();
                let works = crate::sidebar::subagent_works(s) && s.thread.side_chat.is_none();
                if !asks && !works {
                    continue;
                }
                let mut at = &s.thread.id;
                for _ in 0..16 {
                    let Some(parent) = parents.get(at) else { break };
                    if asks {
                        requests.insert(parent.clone());
                    }
                    if works {
                        waiting.insert(parent.clone());
                    }
                    at = parent;
                }
            }
            (requests, waiting)
        });
        Rolled {
            request: requests.contains(&thread.thread.id),
            waiting: waiting.contains(&thread.thread.id),
        }
    }

    /// One section's rows: headings and the threads under them, or only threads while groups
    /// are off.
    pub(crate) fn rows(
        &self,
        section: Section,
        threads: &[&'a ThreadSummary],
        open: Option<&ThreadId>,
    ) -> Vec<Row<'a>> {
        if !self.on {
            return threads
                .iter()
                .map(|summary| Row::Thread {
                    summary,
                    grouped: false,
                })
                .collect();
        }
        let context = thread_groups::Context {
            icons: &self.icons,
            toggled: &self.state.settings.thread_groups_toggled,
            open,
            partial: &BTreeSet::new(),
            rolled: |s: &ThreadSummary| self.rolled(s),
        };
        thread_groups::layout(section, threads, &context)
    }
}

/// The color a group's icon gives its rows (an emoji has none).
pub(crate) fn tint(state: &AppState, group: &ThreadGroup, kit: &Kit) -> Option<Color> {
    let color = match group.icon.as_ref()? {
        ProjectIcon::Lucide { color, .. } | ProjectIcon::Monogram { color, .. } => color,
        ProjectIcon::Emoji { .. } => return None,
    };
    state
        .settings
        .thread_group_tint
        .then(|| icon_color(kit, color).alpha(if kit.dark { 0.10 } else { 0.08 }))
}

// ---- Menus ----

/// "Add to group" with the groups to join, or the dialog's own entry when there is none (T3's
/// `buildGroupMenuItems`).
pub(crate) fn menu_items(
    menu: PopupMenu,
    state: &AppState,
    threads: &[&ThreadSummary],
) -> PopupMenu {
    if !state.client.thread_groups_enabled() || !threads.iter().all(|s| s.thread.can_share_group())
    {
        return menu;
    }
    let grouped = threads.iter().any(|s| s.thread.group.is_some());
    let groups = joinable(state, threads);
    let menu = if groups.is_empty() {
        menu.item(PopupItem::new(
            "group",
            if grouped {
                t!("Move to group…")
            } else {
                t!("Add to group…")
            },
        ))
    } else {
        menu.submenu(
            if grouped {
                t!("Move to group")
            } else {
                t!("Add to group")
            },
            PopupMenu::new()
                .items(
                    groups
                        .iter()
                        .map(|g| PopupItem::new(format!("group:{}", g.id), g.name.clone())),
                )
                .separator()
                .item(PopupItem::new("group", t!("New group…"))),
        )
    };
    if grouped {
        menu.item(PopupItem::new("ungroup", t!("Remove from group")))
    } else {
        menu
    }
}

/// The groups on offer: those with an open thread that do not already hold all of `threads`.
fn joinable(state: &AppState, threads: &[&ThreadSummary]) -> Vec<ThreadGroup> {
    let mut groups = thread_groups::listed(&state.threads);
    groups.retain(|g| {
        threads
            .iter()
            .any(|s| s.thread.group.as_ref().is_none_or(|own| own.id != g.id))
    });
    groups
}

impl AppState {
    /// The projects "New thread in group" can start in, in member order.
    fn group_projects(&self, group: &str) -> Vec<&Project> {
        let mut seen: Vec<&ProjectId> = Vec::new();
        for s in &self.threads {
            if s.thread.group.as_ref().is_some_and(|g| g.id == group)
                && !seen.contains(&&s.thread.project_id)
            {
                seen.push(&s.thread.project_id);
            }
        }
        seen.into_iter()
            .filter_map(|id| {
                self.projects
                    .iter()
                    .find(|p| &p.id == id && p.archived_at.is_none())
            })
            .collect()
    }

    fn heading_menu(&self, heading: &Heading) -> PopupMenu {
        let projects = self.group_projects(&heading.group.id);
        let new = jsx!("New thread in group");
        let mut menu = match projects.as_slice() {
            [] => PopupMenu::new().item(PopupItem::new("new", new).enabled(false)),
            [only] => PopupMenu::new().item(PopupItem::new(format!("new:{}", only.id), new)),
            many => PopupMenu::new().submenu(
                new,
                PopupMenu::new().items(many.iter().map(|p| {
                    PopupItem::new(
                        format!("new:{}", p.id),
                        if self.is_scratch(&p.id) {
                            crate::scratch_ui::no_project_label()
                        } else {
                            p.name.clone()
                        },
                    )
                })),
            ),
        }
        .separator();
        if heading.section.pinnable() {
            menu = menu.item(if heading.section == Section::Pinned {
                PopupItem::new("unpin", jsx!("Unpin group"))
            } else {
                PopupItem::new("pin", jsx!("Pin group"))
            });
        }
        menu = menu.item(if heading.section == Section::Settled {
            PopupItem::new("unsettle", jsx!("Reopen group"))
        } else {
            PopupItem::new("settle", jsx!("Settle group"))
        });
        menu = if heading.section == Section::Snoozed {
            menu.item(PopupItem::new("wake", jsx!("Wake group")))
        } else {
            menu.submenu(
                jsx!("Snooze group"),
                crate::shelf::snooze_menu(now_millis()),
            )
        };
        menu.separator()
            .item(PopupItem::new("edit", jsx!("Edit group")))
            .item(PopupItem::new("dissolve", jsx!("Ungroup threads")))
    }

    fn heading_pick(&mut self, heading: &Heading, picked: Option<&str>, tx: &mut Tx) {
        let all = |state: &mut Self, action: ShelfAction| {
            for id in &heading.threads {
                state.shelve(id.clone(), action);
            }
        };
        match picked {
            Some("pin") => all(self, ShelfAction::Pin),
            Some("unpin") => {
                if self.settings.confirm_thread_unpin {
                    self.extra.groups.unpin = Some(heading.group.clone());
                } else {
                    self.unpin_group(&heading.group.id);
                }
            }
            Some("settle") => all(self, ShelfAction::Settle),
            Some("unsettle") => all(self, ShelfAction::Unsettle),
            Some("wake") => all(self, ShelfAction::Wake),
            Some("edit") => {
                let group = heading.group.clone();
                self.extra.groups.dialog = Some(GroupDialog {
                    name: seeded(&group.name),
                    picker: Some(IconPicker::for_name(&group.name, group.icon.as_ref())),
                    icon: group.icon.clone(),
                    ask: Ask::Edit(group),
                    busy: false,
                });
                tx.focus_when_shown("group-name", true);
            }
            Some("dissolve") => {
                self.extra.groups.dialog = Some(GroupDialog {
                    ask: Ask::Dissolve(heading.group.clone()),
                    name: TextEdit::default(),
                    picker: None,
                    icon: None,
                    busy: false,
                });
            }
            Some("snooze-custom") => self.snooze_custom_for(heading.threads.clone(), tx),
            Some("snooze-forever") => all(self, ShelfAction::Snooze(None)),
            Some(other) => {
                if let Some(project) = other.strip_prefix("new:") {
                    let (project, group) = (ProjectId::from(project), heading.group.clone());
                    self.in_window(tx, |state, _| state.new_thread_in_group(project, group));
                } else if let Some(Ok(until)) = other.strip_prefix("snooze:").map(str::parse) {
                    all(self, ShelfAction::Snooze(Some(until)));
                }
            }
            None => {}
        }
    }

    fn unpin_group(&mut self, group: &str) {
        for id in thread_groups::unpin_targets(&self.threads, group) {
            self.shelve_now(id, ShelfAction::Unpin);
        }
    }

    /// The thread and bulk menus' group entries; `false` when `picked` is not one.
    pub(crate) fn group_pick(&mut self, threads: &[ThreadId], picked: &str, tx: &mut Tx) -> bool {
        match picked {
            "group" => {
                self.extra.groups.dialog = Some(GroupDialog {
                    ask: Ask::Add(threads.to_vec()),
                    name: TextEdit::default(),
                    picker: None,
                    icon: None,
                    busy: false,
                });
                tx.focus_when_shown("group-name", true);
            }
            "ungroup" => self.set_groups(threads.to_vec(), None),
            other => {
                let Some(id) = other.strip_prefix("group:") else {
                    return false;
                };
                // Read again: a group can be renamed or gone while the menu is open.
                let group = thread_groups::listed(&self.threads)
                    .into_iter()
                    .find(|g| g.id == id);
                if group.is_some() {
                    self.set_groups(threads.to_vec(), group);
                }
            }
        }
        true
    }

    /// Puts the threads in `group`, or takes them out. One that changed groups since this page
    /// last heard of it keeps its newer group.
    pub(crate) fn set_groups(&mut self, threads: Vec<ThreadId>, group: Option<ThreadGroup>) {
        let changes: Vec<(ThreadId, Option<ThreadGroup>)> = threads
            .into_iter()
            .filter_map(|id| {
                let seen = self.summary_of(&id)?.thread.group.clone();
                (seen != group).then_some((id, seen))
            })
            .collect();
        let client = self.client.clone();
        self.ask_then(
            async move {
                let mut failed = Vec::new();
                for (id, seen) in changes {
                    if let Err(e) = client.set_thread_group(&id, group.clone(), seen).await {
                        failed.push((id, crate::client_calls::engine_text(&e)));
                    }
                }
                failed
            },
            |state, failed| state.group_changed(failed),
        );
    }

    /// Closes the dialog, or keeps it for the threads that did not move.
    fn group_changed(&mut self, failed: Vec<(ThreadId, String)>) {
        let Some((_, error)) = failed.first().cloned() else {
            if self.extra.groups.dialog.as_ref().is_some_and(|d| d.busy) {
                self.extra.groups.dialog = None;
                self.clear_selection();
            }
            return;
        };
        if let Some(d) = &mut self.extra.groups.dialog {
            d.busy = false;
            if let Ask::Add(threads) = &mut d.ask {
                *threads = failed.into_iter().map(|(id, _)| id).collect();
            }
        }
        self.toast(
            t!("Some threads could not be updated"),
            Some(error),
            true,
            Cta::None,
        );
    }

    fn submit_group(&mut self) {
        let Some(d) = self.extra.groups.dialog.as_mut().filter(|d| !d.busy) else {
            return;
        };
        let name = ochre_core::group_name(&d.name.text);
        let (id, change) = match (&d.ask, name) {
            (Ask::Dissolve(group), _) => (group.id.clone(), None),
            (Ask::Edit(group), Some(name)) => {
                let Ok(icon) = d.shown_icon() else { return };
                let edited = ThreadGroup {
                    id: group.id.clone(),
                    name,
                    icon,
                };
                (group.id.clone(), Some(edited))
            }
            (Ask::Add(threads), Some(name)) => {
                let threads = threads.clone();
                d.busy = true;
                // Typing a listed group's name joins it; a settled group's name makes another.
                let named = thread_groups::listed(&self.threads)
                    .into_iter()
                    .find(|g| g.name.to_lowercase() == name.to_lowercase());
                self.set_groups(
                    threads,
                    Some(named.unwrap_or_else(|| ThreadGroup::new(&name))),
                );
                return;
            }
            (_, None) => return,
        };
        d.busy = true;
        let client = self.client.clone();
        self.ask_then(
            async move { client.edit_thread_group(&id, change).await },
            |state, done| {
                if let Some(d) = &mut state.extra.groups.dialog {
                    d.busy = false;
                }
                match done {
                    Ok(()) => state.extra.groups.dialog = None,
                    Err(e) => state.toast(
                        t!("Some threads could not be updated"),
                        Some(crate::client_calls::engine_text(&e)),
                        true,
                        Cta::None,
                    ),
                }
            },
        );
    }

    /// "New thread in group": a draft of its own, beside the project's normal one.
    fn new_thread_in_group(&mut self, project: ProjectId, group: ThreadGroup) {
        self.extra.groups.next = Some(group);
        self.new_thread(project);
    }

    /// The group the draft's thread starts in, under its current name (T3's `draftSendGroup`).
    pub(crate) fn draft_group(&self) -> Option<ThreadGroup> {
        let group = self.extra.groups.draft.as_ref()?;
        if !self.client.thread_groups_enabled() {
            return None;
        }
        let mut copies = self
            .threads
            .iter()
            .filter_map(|s| s.thread.group.as_ref())
            .filter(|g| g.id == group.id);
        let first = copies.next();
        let with_icon = first
            .filter(|g| g.icon.is_some())
            .or_else(|| copies.find(|g| g.icon.is_some()));
        with_icon.or(first).or(Some(group)).cloned()
    }

    fn toggle_group(&mut self, section: Section, group: &str) {
        thread_groups::toggle_collapsed(section, group, &mut self.settings.thread_groups_toggled);
        self.save_settings();
    }
}

fn seeded(value: &str) -> TextEdit {
    let mut edit = TextEdit::default();
    edit.replace_text(value);
    edit
}

impl GroupDialog {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn busy(&self) -> bool {
        self.busy
    }

    /// The icon as edited; `Err` while the fields hold none that is valid.
    fn shown_icon(&self) -> Result<Option<ProjectIcon>, ()> {
        match &self.picker {
            Some(p) if p.touched => p.chosen().map(Some).ok_or(()),
            _ => Ok(self.icon.clone()),
        }
    }
}

// ---- Drawing ----

fn group_glyph(group: &ThreadGroup, kit: &Kit, size: f32) -> El {
    match &group.icon {
        Some(icon) => custom_icon(kit, icon, size),
        None => glyph(
            lucide_icon("list-tree").unwrap_or(&icons::LIST),
            size,
            kit.c.icon_muted,
        ),
    }
}

/// What stands in place of a collapsed group's count: its most urgent thread.
fn status_mark(status: GroupStatus, look: &Look) -> El {
    let kit = &look.kit;
    let c = &kit.c;
    let filled = |icon: StatusIcon, color| icon.draw(14.0, color, look.side.bg);
    let (mark, label) = match status {
        GroupStatus::Input => (
            filled(StatusIcon::Input, input_color()),
            t!("Input", context = "thread status: needs user input"),
        ),
        GroupStatus::Approval | GroupStatus::Request => (
            filled(StatusIcon::Approval, c.warning.fg),
            t!("Approval", context = "thread status: needs approval"),
        ),
        GroupStatus::Limited => (
            filled(StatusIcon::Failed, c.warning.fg),
            t!("Usage limit reached"),
        ),
        GroupStatus::Failed => (
            filled(StatusIcon::Failed, c.danger.fg),
            t!("Failed", context = "thread status"),
        ),
        GroupStatus::Working => (
            glyph(
                crate::projects::lucide_icon("circle-dashed").unwrap_or(&icons::CLOCK),
                12.0,
                c.info.icon,
            ),
            t!("Working", context = "sidebar section"),
        ),
        GroupStatus::Waiting => (
            glyph(&icons::CLOCK, 12.0, c.info.fg),
            t!("Waiting", context = "thread status"),
        ),
        GroupStatus::Done => (
            filled(StatusIcon::Done, c.success.fg),
            t!("Done", context = "thread status"),
        ),
    };
    el().role("img")
        .label(label.clone())
        .help(label)
        .child(mark)
}

/// The heading's height, with the gap above it.
pub(crate) const HEADING_HEIGHT: f32 = 36.0;

/// `lit`: a dragged thread would join the group here.
pub(crate) fn heading_row(
    state: &AppState,
    win: &AppState,
    heading: &Heading,
    lit: bool,
    look: &Look,
) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let owner = Owner::of(state);
    let away = state.row_away();
    // Two machines can have a group with one id.
    let own_key = heading.key();
    let key = format!("{own_key}{}", crate::owner::tag(&state.place));
    let group = &heading.group;
    let count = heading.threads.len();
    let plus = if heading.partial { "+" } else { "" };
    let hovered = state.extra.groups.hovered.as_deref() == Some(own_key.as_str())
        && win.drag.is_none()
        && !away;
    let small = |s: String, color| text(s).font(kit.ty.small).color(color);
    let mut line = row()
        .key(key.clone())
        .role("button")
        .label(group.name.clone())
        .expanded(!heading.collapsed)
        .focusable(true)
        .w_full()
        .h(crate::layout::tap(HEADING_HEIGHT) - 4.0)
        .pl(6.0)
        .pr(10.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(side.row_hover)
        .child(glyph(
            if heading.collapsed {
                &icons::CHEVRON_RIGHT
            } else {
                &icons::CHEVRON_DOWN
            },
            12.0,
            side.muted,
        ))
        .children(group.icon.as_ref().map(|icon| custom_icon(kit, icon, 16.0)))
        .child(
            text(group.name.clone())
                .font(kit.ty.ui_medium)
                .color(if heading.active {
                    side.fg
                } else {
                    side.fg.alpha(0.75 * side.fg.a)
                })
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(heading.shared_wake.flatten().map(|until| {
            row()
                .gap(4.0)
                .center_y()
                .child(glyph(&icons::CLOCK, 12.0, kit.c.info.fg))
                .child(small(
                    crate::shelf::wake_label(Some(until), now_millis()),
                    kit.c.info.fg,
                ))
        }))
        .children((heading.pull_requests > 0).then(|| {
            let shown = format!("{}{plus}", heading.pull_requests);
            let said = t!("Pull requests: {count}", count = shown.clone());
            row()
                .gap(2.0)
                .center_y()
                .role("img")
                .label(said.clone())
                .help(said)
                .child(glyph(&icons::GIT_PR, 12.0, look.secondary_label))
                .child(small(shown, look.secondary_label))
        }))
        .children(crate::sidebar::machine_mark(state, win, &own_key, look));
    line = line.child(if hovered {
        // The menu button takes the count's place.
        let label = t!("Group actions for {name}", name = group.name.clone());
        let heading = heading.clone();
        el().key(format!("group-actions-{key}"))
            .role("button")
            .label(label.clone())
            .help(label)
            .size(20.0, 20.0)
            .mr(-4.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .hover(side.row_hover)
            .on_press_tx({
                // The button goes with the hover once the menu opens.
                let anchor = key.clone();
                owner.tx(move |state, tx| {
                    let heading = heading.clone();
                    state.show_menu(
                        tx,
                        state.heading_menu(&heading),
                        anchor.clone(),
                        move |state: &mut AppState, picked, tx| {
                            state.heading_pick(&heading, picked, tx)
                        },
                    );
                })
            })
            .child(glyph(&icons::ELLIPSIS, 14.0, side.muted))
    } else {
        match heading.status {
            Some(status) => status_mark(status, look),
            None => small(format!("{count}{plus}"), look.secondary_label),
        }
    });
    let (section, id) = (heading.section, group.id.clone());
    line = line
        .on_hover_change({
            let key = own_key.clone();
            owner.hover(move |state, on| {
                let hovered = &mut state.extra.groups.hovered;
                if on {
                    *hovered = Some(key.clone());
                } else if hovered.as_ref() == Some(&key) {
                    *hovered = None;
                }
            })
        })
        .on_press_tx({
            let (id, key) = (id.clone(), key.clone());
            owner.tx(move |state, tx| {
                state.toggle_group(section, &id);
                tx.keep_on_screen(key.clone());
            })
        })
        .on_secondary_press({
            let heading = heading.clone();
            owner.secondary(move |state, press, tx| {
                if state.row_away() {
                    return;
                }
                let heading = heading.clone();
                state.show_menu(
                    tx,
                    state.heading_menu(&heading),
                    press,
                    move |state: &mut AppState, picked, tx| {
                        state.heading_pick(&heading, picked, tx)
                    },
                );
            })
        });
    if lit {
        line = line
            .fill(side.row_hover)
            .border(1.0, kit.c.text_accent.alpha(0.7));
    }
    // A group moves among the pinned rows; elsewhere its place follows from its threads.
    if section == Section::Pinned && !state.settings.boring_sidebar && !away {
        if let Some(first) = heading.threads.first() {
            line = crate::sidebar::draggable(line, win, &state.place, &key, first, Some(&id), look);
        }
        let group = id.clone();
        line = line.on_key(owner.key(move |state, event, _| {
            crate::sidebar::move_key(event)
                .is_some_and(|up| state.move_pinned(crate::sidebar::Moved::Group(&group), up))
        }));
    }
    if away {
        line = line.opacity(crate::sidebar::AWAY);
    }
    let mut out = col().w_full().pt(4.0);
    if let Some(tint) = tint(state, group, kit) {
        let r = kit.radius.md;
        let bottom = if heading.collapsed { r } else { 0.0 };
        out = out.child(
            el().pin(Some(0.0), Some(4.0), Some(0.0), Some(0.0))
                .corners([r, r, bottom, bottom])
                .fill(tint),
        );
    }
    out.child(line)
}

/// T3's connector from the heading to a thread under it.
pub(crate) fn connector(last: bool, active: bool, look: &Look) -> El {
    let ink = look.side.fg.alpha(if active { 0.4 } else { 0.2 });
    rune::canvas_with(move |[w, h], _| {
        let mut s =
            rune::shape::Shape::new().rect([0.0, 0.0, 1.0, if last { 18.0 } else { h }], ink);
        s = s.rect([1.0, 17.0, w - 1.0, 1.0], ink);
        s
    })
    .w(8.0)
    .h_full()
}

fn unpin_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(state) = state.asker(|s| s.extra.groups.unpin.is_some()) else {
        return;
    };
    let owner = Owner::of(state);
    let Some(group) = &state.extra.groups.unpin else {
        return;
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(owner.act(|state| state.extra.groups.unpin = None))
                .build(kit),
        )
        .child(
            Button::new(jsx!("Unpin group"))
                .on_press(owner.act(|state| {
                    if let Some(group) = state.extra.groups.unpin.take() {
                        state.unpin_group(&group.id);
                    }
                }))
                .build(kit)
                .key("group-unpin-ok"),
        );
    Dialog::new(
        "group-unpin",
        t!("Unpin group \"{name}\"?", name = group.name.clone()),
    )
    .description(t!(
        "This will move the group's threads out of your pinned section."
    ))
    .width(440.0)
    .fit()
    .open(true)
    .on_close(owner.act(|state| state.extra.groups.unpin = None))
    .child(actions)
    .build(kit, overlays);
}

/// The machine whose group dialog is open.
pub(crate) fn asking(state: &AppState) -> Option<&AppState> {
    state.asker(|s| s.extra.groups.dialog.is_some())
}

/// T3's `ThreadGroupDialog`: Add to group, Edit group, and Ungroup threads.
pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    unpin_dialog(state, kit, overlays);
    let Some(state) = asking(state) else {
        return;
    };
    let owner = Owner::of(state);
    let Some(d) = &state.extra.groups.dialog else {
        return;
    };
    let name = ochre_core::group_name(&d.name.text);
    let field = |label: String, placeholder: String| {
        TextInput::new(&d.name)
            .label(label)
            .placeholder(placeholder)
            .width(None)
            .on_edit(owner.edit(|state| Some(&mut state.extra.groups.dialog.as_mut()?.name)))
            .on_key(owner.key(|state, event, _| {
                if event.key == rune::Key::Enter {
                    state.submit_group();
                    return true;
                }
                false
            }))
            .build(kit)
            .key("group-name")
    };
    let mut body = col().w_full().px(16.0).gap(16.0);
    let mut joins = false;
    match &d.ask {
        Ask::Dissolve(_) => {}
        Ask::Add(threads) => {
            let summaries: Vec<&ThreadSummary> = threads
                .iter()
                .filter_map(|id| state.summary_of(id))
                .collect();
            let typed = name.clone().unwrap_or_default().to_lowercase();
            let groups = joinable(state, &summaries);
            joins = thread_groups::listed(&state.threads)
                .iter()
                .any(|g| g.name.to_lowercase() == typed);
            let mut list = col()
                .w_full()
                .max_h(240.0)
                .key("group-list")
                .scroll(rune::ScrollSpec::default());
            let mut any = false;
            for g in groups.into_iter().filter(|g| {
                ochre_wire::search_fold::fold_search(&g.name)
                    .contains(&ochre_wire::search_fold::fold_search(&typed))
            }) {
                any = true;
                let icon = group_glyph(&g, kit, 16.0);
                let label = g.name.clone();
                let mut pick = row()
                    .key(format!("group-join-{}", g.id))
                    .role("button")
                    .label(label.clone())
                    .w_full()
                    .h(tap(36.0))
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .child(icon)
                    .child(
                        text(label)
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .shrink()
                            .min_w(0.0)
                            .truncate(),
                    );
                if !d.busy {
                    pick =
                        pick.focusable(true)
                            .hover(kit.c.hover)
                            .on_press(owner.act(move |state| {
                                let Some(d) = state.extra.groups.dialog.as_mut() else {
                                    return;
                                };
                                let Ask::Add(threads) = &d.ask else { return };
                                let threads = threads.clone();
                                d.busy = true;
                                state.set_groups(threads, Some(g.clone()));
                            }));
                }
                list = list.child(pick);
            }
            body = body.child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(field(t!("Group name"), t!("Group name")))
                    .children(any.then_some(list)),
            );
        }
        Ask::Edit(group) => {
            let icon = d.shown_icon();
            let members = state
                .threads
                .iter()
                .filter(|s| {
                    crate::sidebar::listed(s)
                        && s.thread.group.as_ref().is_some_and(|g| g.id == group.id)
                })
                .count();
            let label = |s: String| text(s).font(kit.ty.small_medium).color(kit.c.text_base);
            let shown = match &icon {
                Ok(Some(icon)) => Some(custom_icon(kit, icon, 16.0)),
                _ => None,
            };
            let remove = matches!(&icon, Ok(Some(_)) | Err(())).then(|| {
                Button::new(jsx!("Remove icon"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(owner.act(|state| {
                        if let Some(d) = &mut state.extra.groups.dialog {
                            d.icon = None;
                            if let Some(p) = &mut d.picker {
                                p.touched = false;
                            }
                        }
                    }))
                    .build(kit)
                    .key("group-remove-icon")
            });
            let preview = col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .h(24.0)
                        .center_y()
                        .justify_between()
                        .child(label(jsx!("Preview")))
                        .children(remove),
                )
                .child(
                    row()
                        .w_full()
                        .h(36.0)
                        .px(8.0)
                        .gap(8.0)
                        .center_y()
                        .radius(kit.radius.lg)
                        .border(1.0, kit.c.border_muted)
                        .children(shown)
                        .child(
                            text(name.clone().unwrap_or_else(|| group.name.clone()))
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            text(members.to_string())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted),
                        ),
                );
            body = body
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(label(jsx!("Name")))
                        .child(field(jsx!("Name"), String::new())),
                )
                .children(d.picker.as_ref().map(|p| icon_fields(kit, p)))
                .child(preview);
        }
    }
    let ready = !d.busy
        && match &d.ask {
            Ask::Dissolve(_) => true,
            Ask::Add(_) => name.is_some(),
            Ask::Edit(_) => name.is_some() && d.shown_icon().is_ok(),
        };
    let (title, description, submit) = match &d.ask {
        Ask::Add(_) => (
            t!("Add to group"),
            None,
            if joins {
                t!("Add to group")
            } else {
                t!("Create group")
            },
        ),
        Ask::Edit(_) => (
            t!("Edit group"),
            Some(jsx!("Change the group's name, icon, and color.")),
            t!("Save"),
        ),
        Ask::Dissolve(_) => (
            t!("Ungroup threads"),
            Some(jsx!("Threads stay in their current lists.")),
            t!("Ungroup threads"),
        ),
    };
    let close = |state: &mut AppState| {
        if state.extra.groups.dialog.as_ref().is_some_and(|d| !d.busy) {
            state.extra.groups.dialog = None;
        }
    };
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .disabled(d.busy)
                .on_press(owner.act(close))
                .build(kit),
        )
        .child(
            Button::new(submit)
                .variant(ButtonVariant::Submit)
                .disabled(!ready)
                .on_press(owner.act(AppState::submit_group))
                .build(kit)
                .key("group-submit"),
        );
    let mut dialog = Dialog::new("thread-group", title)
        .width(if matches!(d.ask, Ask::Edit(_)) {
            544.0
        } else {
            448.0
        })
        .fit()
        .open(true)
        .close_disabled(d.busy)
        .on_close(owner.act(close));
    if let Some(description) = description {
        dialog = dialog.description(description);
    }
    dialog.child(body).child(footer).build(kit, overlays);
}
