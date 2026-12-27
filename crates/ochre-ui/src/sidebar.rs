//! The thread sidebar, sized and coloured like T3's (`components/Sidebar.tsx`,
//! `components/sidebar/*`): card rows for recent and working threads, slim rows on the Settled
//! and Archived shelves, and rows that recede (dim) when nothing about them needs attention.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::broadcast::{TextArea, TextInput};
use ochre_core::{Millis, Project, ProjectId, ThreadActivity, ThreadGroup, ThreadId};
use ochre_wire::ThreadSummary;
use ochre_wire::thread_groups::{self, Row, Section};
use rune::{Color, El, GrowthSpec, Icon, Key, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, ScrollBar as _};

use crate::app::AppState;
use crate::boring_sidebar::{self, Dot, Listing};
use crate::groups_ui::Lists;
use crate::icons;
use crate::layout::{tap, touch_or};
use crate::status_icon::StatusIcon;
use crate::theme::{Look, Side};
use crate::view::{
    compact_elapsed, glyph, input_color, non_empty_title, now_millis, project_chip,
    thread_popup_menu,
};
use ochre_i18n::{jsx, t};

/// T3's drag boundary label row.
const MARKER_HEIGHT: f32 = 20.0;

/// A thread, or a group's heading, being dragged in the sidebar (T3's drag between Pinned,
/// Active and Settled, into and out of groups, and onto a project's folder).
pub(crate) struct Drag {
    /// The row's key.
    pub(crate) key: String,
    /// The thread; the first one under a heading.
    pub(crate) thread: ThreadId,
    /// Set when a heading is dragged.
    pub(crate) group: Option<String>,
    /// Where the pointer grabbed the row, from its top.
    pub(crate) grab_y: f32,
    /// The pointer's window y at the press, and now.
    pub(crate) start_y: f32,
    pub(crate) pointer_y: f32,
}

/// Where a dragged thread lands (T3's `SidebarDropTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Drop {
    /// Pinned, before the n-th pinned row shown.
    Pinned(usize),
    Active,
    Settled,
    /// A boring-sidebar folder: "Move to project…" opens with it picked.
    Project(ProjectId),
}

/// What a drop does to the thread's group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GroupSlot {
    Keep,
    Leave,
    Join(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Landing {
    pub(crate) drop: Drop,
    pub(crate) group: GroupSlot,
}

/// What Alt+Up and Alt+Down move.
pub(crate) enum Moved<'a> {
    Thread(&'a ThreadId),
    Group(&'a str),
}

/// What a sidebar row means to a drop over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    /// A row in Pinned; `None` for an unpinned thread that a pinned group keeps there.
    PinnedRow(Option<usize>),
    PinnedMarker,
    Active,
    Settled,
    Folder(ProjectId),
    Nothing,
}

/// Where a row stands in a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupHit {
    id: String,
    heading: bool,
    last: bool,
    /// In Pinned: the group's first pinned row, and the one after its last.
    span: (usize, usize),
}

/// A row's key, what it is to a drop, and where it stands in a group.
pub(crate) type RowHit = (String, Hit, Option<GroupHit>);

/// The drop for a pointer over the upper or lower half of a row. `own` is the dragged thread's
/// group; a dragged heading (`heading`) never lands inside another group.
fn resolve(
    hit: &Hit,
    row: Option<&GroupHit>,
    upper: bool,
    own: Option<&str>,
    heading: bool,
) -> Option<Landing> {
    if heading {
        let index = match (hit, row) {
            (Hit::PinnedMarker, _) => 0,
            (Hit::PinnedRow(_), Some(g)) if own == Some(&g.id) => return None,
            (Hit::PinnedRow(_), Some(g)) if upper => g.span.0,
            (Hit::PinnedRow(_), Some(g)) => g.span.1,
            (Hit::PinnedRow(Some(i)), None) => i + usize::from(!upper),
            _ => return None,
        };
        return Some(Landing {
            drop: Drop::Pinned(index),
            group: GroupSlot::Keep,
        });
    }
    // Between two of a group's threads, or right under its heading, is in the group; under its
    // last thread only a member stays in.
    let into = row.filter(|g| g.heading || upper || !g.last || own == Some(&g.id));
    let group = match (into, own) {
        (Some(g), own) if own == Some(g.id.as_str()) => GroupSlot::Keep,
        (Some(g), _) => GroupSlot::Join(g.id.clone()),
        (None, Some(_)) => GroupSlot::Leave,
        (None, None) => GroupSlot::Keep,
    };
    let drop = match hit {
        Hit::PinnedMarker => Drop::Pinned(0),
        Hit::PinnedRow(at) => Drop::Pinned(match (row, at) {
            (Some(g), _) if g.heading => g.span.0,
            (_, Some(i)) => i + usize::from(!upper),
            (Some(g), None) => g.span.1,
            (None, None) => return None,
        }),
        Hit::Active => Drop::Active,
        Hit::Settled => {
            return Some(Landing {
                drop: Drop::Settled,
                group: GroupSlot::Keep,
            });
        }
        Hit::Folder(_) | Hit::Nothing => return None,
    };
    Some(Landing { drop, group })
}

/// T3's sortable list while dragging into Pinned: the rows between the dragged row and where
/// it would land step aside by its height, opening a gap there. A dragged heading takes the
/// rows under it along.
fn drag_shifts(
    state: &AppState,
    rows: &[SidebarRow],
    landing: Option<&Landing>,
) -> (
    std::collections::HashMap<String, f32>,
    std::collections::HashSet<String>,
) {
    let mut out = std::collections::HashMap::new();
    let mut follow = std::collections::HashSet::new();
    let Some(drag) = state.drag.as_ref() else {
        return (out, follow);
    };
    let Some(from) = rows.iter().position(|r| r.key() == drag.key) else {
        return (out, follow);
    };
    let height = |r: &SidebarRow| state.row_rects.get(&r.key()).map_or(r.height(), |b| b[3]);
    let mut end = from + 1;
    let mut block = height(&rows[from]);
    if drag.group.is_some() {
        let top = state.row_rects.get(&drag.key).map_or(0.0, |r| r[1]);
        while let Some(SidebarRow::Thread(t)) = rows.get(end).filter(|r| r.group_row().is_some()) {
            let key = format!("thread-{}", t.summary.thread.id);
            out.insert(key.clone(), drag.pointer_y - drag.grab_y - top);
            follow.insert(key);
            block += height(&rows[end]);
            end += 1;
        }
    }
    let Some(Landing {
        drop: Drop::Pinned(target),
        group,
    }) = landing
    else {
        return (out, follow);
    };
    let pinned = |r: &SidebarRow| match r {
        SidebarRow::Thread(t) => t.pin_index,
        _ => None,
    };
    let to = match rows
        .iter()
        .position(|r| pinned(r).is_some_and(|i| i >= *target))
    {
        // Above a group, not under its heading.
        Some(i)
            if !matches!(group, GroupSlot::Join(_))
                && i > 0
                && matches!(rows[i - 1], SidebarRow::Group(_)) =>
        {
            i - 1
        }
        Some(i) => i,
        None => rows
            .iter()
            .rposition(|r| pinned(r).is_some())
            .or_else(|| {
                rows.iter()
                    .position(|r| matches!(r, SidebarRow::Marker(Marker::Pinned)))
            })
            .map_or(0, |i| i + 1),
    };
    if end < to {
        for row in &rows[end..to] {
            out.insert(row.key(), -block);
        }
    } else if to < from {
        for row in &rows[to..from] {
            out.insert(row.key(), block);
        }
    }
    (out, follow)
}

/// The drop under the pointer: the nearest row shown in the list decides.
pub(crate) fn drop_target(state: &AppState, drag: &Drag) -> Option<Landing> {
    let pointer_y = drag.pointer_y;
    let viewport = state.row_rects.get("sidebar-scroll")?;
    let (top, bottom) = (viewport[1], viewport[1] + viewport[3]);
    if pointer_y < top || pointer_y > bottom {
        return None;
    }
    let hits = state.sidebar_hits.borrow();
    let (distance, rect, hit, group) = hits
        .iter()
        .filter_map(|(key, hit, group)| {
            let r = state.row_rects.get(key)?;
            if r[1] + r[3] < top || r[1] > bottom {
                return None;
            }
            let d = if pointer_y < r[1] {
                r[1] - pointer_y
            } else {
                (pointer_y - (r[1] + r[3])).max(0.0)
            };
            Some((d, *r, hit, group))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    if distance > 24.0 {
        return None;
    }
    let summary = state.threads.iter().find(|s| s.thread.id == drag.thread)?;
    if state.settings.boring_sidebar {
        // Folders own their order; a thread only drags onto another project's.
        return match hit {
            Hit::Folder(id) if *id != summary.thread.project_id && !state.is_scratch(id) => {
                Some(Landing {
                    drop: Drop::Project(id.clone()),
                    group: GroupSlot::Keep,
                })
            }
            _ => None,
        };
    }
    let own = summary.thread.group.as_ref().map(|g| g.id.as_str());
    resolve(
        hit,
        group.as_ref(),
        pointer_y <= rect[1] + rect[3] / 2.0,
        own.filter(|_| group.is_some() || state.client.thread_groups_enabled()),
        drag.group.is_some(),
    )
}

/// Alt+Up (`true`) and Alt+Down move a pinned row.
pub(crate) fn move_key(event: &rune::KeyEvent) -> Option<bool> {
    let m = &event.mods;
    (m.alt && !m.ctrl && !m.shift && !m.cmd)
        .then_some(match event.key {
            Key::Up => Some(true),
            Key::Down => Some(false),
            _ => None,
        })
        .flatten()
}

/// Makes a row draggable and draws it under the pointer while it is.
pub(crate) fn draggable(
    mut surface: El,
    state: &AppState,
    key: &str,
    thread: &ThreadId,
    group: Option<&str>,
    look: &Look,
) -> El {
    // A finger that drags a row could not scroll the list; its menu moves it instead.
    if state.touch() {
        return surface;
    }
    if let Some(drag) = state.drag.as_ref().filter(|d| d.key == key) {
        let laid_out = state
            .row_rects
            .get(key)
            .map_or(drag.start_y - drag.grab_y, |r| r[1]);
        surface = surface
            .offset(0.0, drag.pointer_y - drag.grab_y - laid_out)
            .fill(look.side.row_active)
            .shadow(4.0, 12.0, Color::BLACK.alpha(0.25))
            .offset_motion(rune::Anim::INSTANT)
            .raise();
    }
    let (key, thread, group) = (key.to_owned(), thread.clone(), group.map(str::to_owned));
    surface.on_drag(
        move |state: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| match drag.phase {
            rune::Phase::Down => {}
            // Rows the dragged one passes slide aside on their springs.
            rune::Phase::Move => {
                tx.animated();
                match &mut state.drag {
                    Some(d) => d.pointer_y = d.start_y + drag.dy,
                    None if drag.dy.abs() > 4.0 => {
                        let top = state.row_rects.get(&key).map_or(0.0, |r| r[1]);
                        state.drag = Some(Drag {
                            key: key.clone(),
                            thread: thread.clone(),
                            group: group.clone(),
                            grab_y: drag.start_y,
                            start_y: top + drag.start_y,
                            pointer_y: top + drag.start_y + drag.dy,
                        });
                    }
                    None => {}
                }
            }
            rune::Phase::Up => {
                if let Some(d) = state.drag.take()
                    && !drag.cancelled()
                {
                    let target = drop_target(state, &d);
                    match d.group {
                        Some(group) => state.drop_group(&group, target),
                        None => state.drop_thread(d.thread, target, tx),
                    }
                }
            }
        },
    )
}

/// T3's default sidebar width (`threadSidebarWidth.ts`).
const WIDTH: f32 = 256.0;
/// `--sidebar-content-inset` and `--sidebar-row-content-inset`.
pub(crate) const INSET: f32 = 8.0;
const ROW_INSET: f32 = 10.0;

/// The threads as the sidebar lists them, top to bottom: pinned, active and working, then the
/// Snoozed and Settled sections when open (T3's thread.previous / next and Ctrl+1..9).
/// A thread the lists show: delegated tasks' children live under their parent, and side chats
/// inside it (T3's `isListedThreadLineage`).
pub(crate) fn listed(summary: &ThreadSummary) -> bool {
    parent_of(&summary.thread).is_none()
        && summary.thread.side_chat.is_none()
        && summary.thread.workflow.is_none()
}

/// The thread a subagent belongs to: a delegated task's, or a provider's own subagent's.
pub(crate) fn parent_of(thread: &ochre_core::Thread) -> Option<ThreadId> {
    thread
        .delegated_from
        .as_ref()
        .map(|d| d.parent_thread_id.clone())
        .or_else(|| {
            thread
                .provider_subagent
                .as_ref()
                .map(|p| p.parent_thread_id.clone())
        })
}

/// The thread a subagent belongs to, through any depth; a listed thread is its own.
pub(crate) fn listed_ancestor(state: &AppState, mut id: ThreadId) -> ThreadId {
    for _ in 0..16 {
        let parent = state
            .threads
            .iter()
            .chain(&state.archived)
            .find(|s| s.thread.id == id)
            .and_then(|s| parent_of(&s.thread));
        match parent {
            Some(p) => id = p,
            None => break,
        }
    }
    id
}

/// A subagent that has work left: it runs, asks something, or waits its turn.
pub(crate) fn subagent_works(summary: &ThreadSummary) -> bool {
    summary.activity != ThreadActivity::Idle || summary.child_status.is_some_and(|s| s.is_live())
}

/// How many of a thread's delegated tasks are working now.
pub(crate) fn running_subagents(state: &AppState, parent: &ThreadId) -> usize {
    state
        .threads
        .iter()
        .filter(|s| parent_of(&s.thread).as_ref() == Some(parent) && subagent_works(s))
        .count()
}

/// The agent has ended the open turn, and goes on when its background work does.
pub(crate) fn rests(summary: &ThreadSummary) -> bool {
    summary.activity == ThreadActivity::Running && summary.thread.track.background.turn_over
}

/// The thread's own turn is over and it waits for its subagents or background work (T3's
/// "Waiting").
pub(crate) fn waits(state: &AppState, summary: &ThreadSummary) -> bool {
    rests(summary)
        || summary.activity == ThreadActivity::Idle
            && running_subagents(state, &summary.thread.id) > 0
}

/// Every thread that has a subagent at work.
fn parents_of_work(state: &AppState) -> HashSet<ThreadId> {
    state
        .threads
        .iter()
        .filter(|s| subagent_works(s))
        .filter_map(|s| parent_of(&s.thread))
        .collect()
}

/// The threads of each section in list order: Pinned, Active, Working, Snoozed, Settled. Group
/// members stand together, and a pinned one keeps its group's active threads in Pinned.
fn sections<'a>(
    state: &AppState,
    groups: &Lists,
    threads: impl Iterator<Item = &'a ThreadSummary>,
    now: Millis,
) -> [Vec<&'a ThreadSummary>; 5] {
    use crate::shelf::Place;
    let mut shelves: [Vec<&ThreadSummary>; 5] = Default::default();
    // Folders already separate the work, so the Working section goes (T3's boring mode); a
    // grouped thread stays with its group.
    let boring = state.settings.boring_sidebar;
    let working = parents_of_work(state);
    for summary in threads {
        let waits = working.contains(&summary.thread.id);
        let index = match crate::shelf::place_waiting(summary, waits, now) {
            Place::Pinned => 0,
            Place::Working if boring || (groups.on() && summary.thread.group.is_some()) => 1,
            Place::Active => 1,
            Place::Working => 2,
            Place::Snoozed => 3,
            Place::Settled => 4,
        };
        shelves[index].push(summary);
    }
    for (place, list) in PLACES.into_iter().zip(&mut shelves) {
        crate::shelf::sort(place, list, |s| s);
    }
    if groups.on() {
        let [pinned, active, ..] = &mut shelves;
        thread_groups::place_pinned(pinned, active);
        for (at, list) in shelves.iter_mut().enumerate() {
            // Folders list the active threads their own way.
            if !(boring && at == 1) {
                *list = thread_groups::adjacent(std::mem::take(list), !matches!(at, 0 | 4));
            }
        }
    }
    shelves
}

const PLACES: [crate::shelf::Place; 5] = {
    use crate::shelf::Place;
    [
        Place::Pinned,
        Place::Active,
        Place::Working,
        Place::Snoozed,
        Place::Settled,
    ]
};
const SECTIONS: [Section; 5] = [
    Section::Pinned,
    Section::Active,
    Section::Working,
    Section::Snoozed,
    Section::Settled,
];

/// The sections as places in [`SECTIONS`], top to bottom.
fn order(state: &AppState) -> [usize; 5] {
    if state.settings.working_on_top {
        [2, 0, 1, 3, 4]
    } else {
        [0, 1, 2, 3, 4]
    }
}

pub(crate) fn thread_order(state: &AppState) -> Vec<ThreadId> {
    let now = now_millis();
    let scope = state.scope();
    let scope = scope.as_slice();
    let projects: HashSet<&ProjectId> = state.projects.iter().map(|p| &p.id).collect();
    let groups = Lists::new(state);
    let mut shelves = sections(
        state,
        &groups,
        state.threads.iter().filter(|s| {
            (scope.is_empty() || scope.contains(&s.thread.project_id))
                && listed(s)
                && projects.contains(&s.thread.project_id)
        }),
        now,
    );
    let open = state.selected.clone().map(|id| listed_ancestor(state, id));
    let mut out = Vec::new();
    for at in order(state) {
        let (section, list) = (SECTIONS[at], std::mem::take(&mut shelves[at]));
        let kind = match section {
            Section::Pinned => None,
            Section::Active if state.settings.boring_sidebar => {
                let active = list.into_iter().cloned().collect();
                for folder in folder_views(state, active, scope) {
                    out.extend(folder.listing.shown.into_iter().map(|s| s.thread.id));
                }
                continue;
            }
            Section::Active => None,
            Section::Working => Some(SectionKind::Working),
            Section::Snoozed => Some(SectionKind::Snoozed),
            Section::Settled => Some(SectionKind::Settled),
        };
        if kind.is_some_and(|kind| {
            !state
                .expanded
                .contains(&SidebarRow::Section { kind, count: 0 }.key())
        }) {
            continue;
        }
        out.extend(
            groups
                .rows(section, &list, open.as_ref())
                .into_iter()
                .filter_map(|row| match row {
                    Row::Thread { summary, .. } => Some(summary.thread.id.clone()),
                    Row::Heading(_) => None,
                }),
        );
    }
    out
}

/// A boring-sidebar folder: a project and what it lists of its active threads.
struct FolderView {
    project: Project,
    collapsed: bool,
    listing: Listing<ThreadSummary>,
}

/// T3's `projectFolders`: the active threads newest message first, in a folder per project. The
/// scoped project alone, else the open projects as the pickers order them and the archived
/// ones last; a folder with no threads stays only for a pinned project or a scope, so it can
/// start one.
fn folder_views(
    state: &AppState,
    mut active: Vec<ThreadSummary>,
    scope: &[ProjectId],
) -> Vec<FolderView> {
    boring_sidebar::sort_by_send(&mut active);
    let mut projects: Vec<&Project> = state.projects.iter().collect();
    state.sort_projects(&mut projects);
    projects.sort_by_key(|p| p.archived_at.is_some());
    let order: Vec<ProjectId> = if scope.is_empty() {
        projects.iter().map(|p| p.id.clone()).collect()
    } else {
        projects
            .iter()
            .map(|p| p.id.clone())
            .filter(|id| scope.contains(id))
            .collect()
    };
    // An open subagent keeps the thread it belongs to listed.
    let open = state.selected.clone().map(|id| listed_ancestor(state, id));
    boring_sidebar::group_by_project(
        &order,
        active,
        |s| &s.thread.project_id,
        |id| {
            !scope.is_empty()
                || state
                    .projects
                    .iter()
                    .any(|p| &p.id == id && p.pinned_at.is_some() && p.archived_at.is_none())
        },
    )
    .into_iter()
    .filter_map(|(id, threads)| {
        let project = state.projects.iter().find(|p| p.id == id)?.clone();
        let key = id.to_string();
        let collapsed = state.settings.boring_sidebar_closed.contains(&key);
        let listing = boring_sidebar::list_folder(
            &threads,
            collapsed,
            state.folder_show_all.contains(&key),
            |s| open.as_ref() == Some(&s.thread.id),
        );
        Some(FolderView {
            project,
            collapsed,
            listing,
        })
    })
    .collect()
}

/// The rows of the boring sidebar's folders: a header, the threads it lists, and its "Show
/// more" or "Show less".
fn folder_rows(
    state: &AppState,
    active: Vec<ThreadSummary>,
    scope: &[ProjectId],
) -> Vec<SidebarRow> {
    let multiline = state.settings.boring_sidebar_multiline;
    let mut rows = Vec::new();
    for (index, folder) in folder_views(state, active, scope).into_iter().enumerate() {
        let statuses: Vec<_> = folder
            .listing
            .hidden
            .iter()
            .map(|s| {
                let rolled = crate::side_chat_ui::rolled_need(state, &s.thread.id).is_some();
                boring_sidebar::row_status(s, rolled, waits(state, s))
            })
            .collect();
        let hidden = folder.listing.hidden.len();
        let project = folder.project.clone();
        rows.push(SidebarRow::Folder(Box::new(FolderHead {
            project: folder.project.clone(),
            collapsed: folder.collapsed,
            hidden,
            dot: boring_sidebar::folder_dot(&statuses),
            first: index == 0,
        })));
        for summary in folder.listing.shown {
            rows.push(SidebarRow::Thread(Box::new(SidebarThread {
                summary,
                project: project.clone(),
                slim: false,
                pin_index: None,
                in_pinned: false,
                group: None,
                meta: false,
                waits: false,
                folder: Some(multiline),
                found: None,
            })));
        }
        if (!folder.collapsed && hidden > 0) || folder.listing.can_show_less {
            rows.push(SidebarRow::More {
                project: project.id.clone(),
                hidden: if folder.listing.can_show_less {
                    0
                } else {
                    hidden
                },
            });
        }
    }
    rows
}

pub(crate) fn sidebar(state: &AppState, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let now = now_millis();
    let query = ochre_wire::search_fold::fold_search(state.search.text.trim());
    // An archived project's saved scope reads as every project.
    let scope = state.scope();
    let scope = scope.as_slice();
    let in_scope = |summary: &ThreadSummary| {
        (scope.is_empty() || scope.contains(&summary.thread.project_id)) && listed(summary)
    };
    let projects: HashMap<&ProjectId, &Project> =
        state.projects.iter().map(|p| (&p.id, p)).collect();
    let mut visible: Vec<&ThreadSummary> = Vec::new();
    let mut hints = std::collections::HashMap::new();
    for summary in state.threads.iter().filter(|s| in_scope(s)) {
        let Some(project) = projects.get(&summary.thread.project_id) else {
            continue;
        };
        if !query.is_empty() {
            let branch = summary.thread.worktree.as_ref().map(|w| w.branch.as_str());
            let in_title =
                ochre_wire::search_fold::fold_search(&summary.thread.title).contains(&query);
            let in_branch =
                branch.is_some_and(|b| ochre_wire::search_fold::fold_search(b).contains(&query));
            let in_project = ochre_wire::search_fold::fold_search(&project.name).contains(&query);
            if !in_title && !in_branch && !in_project {
                continue;
            }
            // A row whose title shows no match says why (T3's `SearchMatchHintLine`).
            if !in_title {
                let hint = match branch {
                    Some(branch) if in_branch => Found::Hint(t!("Branch"), branch.to_owned()),
                    _ => Found::Hint(t!("Project"), project.name.clone()),
                };
                hints.insert(summary.thread.id.clone(), hint);
            }
        }
        visible.push(summary);
    }
    // An open subagent highlights the thread it belongs to (T3's listed ancestor).
    let selected = state.selected.clone().map(|id| listed_ancestor(state, id));

    let mut rows = Vec::new();
    if query.is_empty() {
        let groups = Lists::new(state);
        let shelves = sections(state, &groups, visible.into_iter(), now);
        let boring = state.settings.boring_sidebar;
        // Pinned rows count in the order of every pinned thread, also of those the project
        // filter hides.
        let pins: HashMap<ThreadId, usize> = state
            .pinned_shown()
            .into_iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        let project_of =
            |s: &ThreadSummary| projects.get(&s.thread.project_id).map(|p| (*p).clone());
        let push = |rows: &mut Vec<SidebarRow>, section: Section, list: &[&ThreadSummary]| {
            let slim = matches!(section, Section::Snoozed | Section::Settled);
            let mut under: Option<InGroup> = None;
            for row in groups.rows(section, list, selected.as_ref()) {
                match row {
                    Row::Heading(heading) => {
                        under = Some(InGroup {
                            id: heading.group.id.clone(),
                            last: false,
                            active: heading.active,
                            tint: crate::groups_ui::tint(state, &heading.group, kit),
                        });
                        let mut span = heading.threads.iter().filter_map(|id| pins.get(id));
                        let first = span.next().copied().unwrap_or(0);
                        let end = span.next_back().copied().unwrap_or(first) + 1;
                        rows.push(SidebarRow::Group(Box::new(GroupHead {
                            heading: *heading,
                            span: (first, end),
                        })));
                    }
                    Row::Thread { summary, grouped } => {
                        let Some(project) = project_of(summary) else {
                            continue;
                        };
                        let mut row = if slim && !grouped {
                            SidebarRow::slim(summary.clone(), project)
                        } else {
                            SidebarRow::card(summary.clone(), project)
                        };
                        if let SidebarRow::Thread(thread) = &mut row {
                            thread.in_pinned = section == Section::Pinned;
                            thread.pin_index = pins
                                .get(&summary.thread.id)
                                .copied()
                                .filter(|_| section == Section::Pinned);
                            thread.group = under.clone().filter(|_| grouped);
                        }
                        rows.push(row);
                    }
                }
            }
            // The last thread of a group ends its connector.
            for i in 0..rows.len() {
                let ends = rows
                    .get(i + 1)
                    .is_none_or(|next| next.group_row().is_none());
                if let SidebarRow::Thread(t) = &mut rows[i]
                    && let Some(group) = &mut t.group
                {
                    group.last = ends;
                }
            }
        };
        let dragging = state.drag.as_ref().is_some_and(|d| d.group.is_none()) && !boring;
        for at in order(state) {
            let list = &shelves[at];
            let kind = match SECTIONS[at] {
                Section::Pinned => {
                    rows.extend(draft_rows(state, scope));
                    if dragging {
                        rows.push(SidebarRow::Marker(Marker::Pinned));
                    }
                    push(&mut rows, Section::Pinned, list);
                    continue;
                }
                Section::Active => {
                    if dragging {
                        rows.push(SidebarRow::Marker(Marker::Active));
                    }
                    if boring {
                        let active = list.iter().map(|s| (*s).clone()).collect();
                        rows.extend(folder_rows(state, active, scope));
                    } else {
                        push(&mut rows, Section::Active, list);
                    }
                    continue;
                }
                Section::Working => SectionKind::Working,
                Section::Snoozed => SectionKind::Snoozed,
                Section::Settled => SectionKind::Settled,
            };
            if list.is_empty() {
                continue;
            }
            let section = SidebarRow::Section {
                kind,
                count: list.len(),
            };
            let open = state.expanded.contains(&section.key());
            rows.push(section);
            if open {
                push(&mut rows, SECTIONS[at], list);
            }
        }
    } else {
        let raw = state.search.text.trim();
        let scope_ids: Vec<ProjectId> = scope.to_vec();
        let mut listed_ids = BTreeSet::new();
        for summary in visible {
            let Some(project) = projects.get(&summary.thread.project_id) else {
                continue;
            };
            listed_ids.insert(summary.thread.id.clone());
            let found = hints.remove(&summary.thread.id);
            let mut row = SidebarRow::card(summary.clone(), (*project).clone());
            if let SidebarRow::Thread(thread) = &mut row {
                thread.found = found;
            }
            rows.push(row);
        }
        // Then the threads whose messages hold the words (T3's `threadContentResults`).
        for hit in state.message_hits(raw, &scope_ids).unwrap_or_default() {
            let Some(snippet) = hit.snippet.clone() else {
                continue;
            };
            if listed_ids.contains(&hit.thread_id) {
                continue;
            }
            let Some(summary) = state
                .threads
                .iter()
                .find(|s| s.thread.id == hit.thread_id && in_scope(s))
            else {
                continue;
            };
            let Some(project) = state
                .projects
                .iter()
                .find(|p| p.id == summary.thread.project_id)
            else {
                continue;
            };
            let mut row = SidebarRow::card(summary.clone(), project.clone());
            if let SidebarRow::Thread(thread) = &mut row {
                thread.found = Some(Found::Message(hit.source, snippet));
            }
            rows.push(row);
        }
    }
    let archived: Vec<_> = state
        .archived
        .iter()
        .filter(|s| in_scope(s))
        .filter_map(|summary| {
            let project = state
                .projects
                .iter()
                .find(|p| p.id == summary.thread.project_id)?;
            let hit = query.is_empty()
                || ochre_wire::search_fold::fold_search(&summary.thread.title).contains(&query)
                || ochre_wire::search_fold::fold_search(&project.name).contains(&query);
            hit.then(|| (summary.clone(), project.clone()))
        })
        .collect();
    if !archived.is_empty() {
        rows.push(SidebarRow::Section {
            kind: SectionKind::Archived,
            count: archived.len(),
        });
        if state.expanded.contains("sidebar-archived") {
            rows.extend(
                archived
                    .into_iter()
                    .map(|(summary, project)| SidebarRow::slim(summary, project)),
            );
        }
    }

    let working = parents_of_work(state);
    for row in &mut rows {
        if let SidebarRow::Thread(thread) = row {
            let summary = &thread.summary;
            thread.waits = rests(summary)
                || summary.activity == ThreadActivity::Idle && working.contains(&summary.thread.id);
        }
        if let SidebarRow::Thread(thread) = row
            && !thread.slim
            && thread.folder != Some(false)
        {
            thread.meta = state.latest_diff(&thread.summary.thread.id).is_some();
        }
    }
    let on_top = state.settings.working_on_top;
    // T3 docks the shelves at the bottom of the sidebar when the list is short.
    let first_shelf = rows
        .iter()
        .position(|r| match r {
            SidebarRow::Section { kind, .. } => !(on_top && matches!(kind, SectionKind::Working)),
            _ => false,
        })
        .unwrap_or(rows.len());
    let rows_empty = rows.is_empty();
    *state.sidebar_hits.borrow_mut() = hits(&rows, now);
    let drop = state.drag.as_ref().and_then(|d| drop_target(state, d));
    let (shifts, follow) = drag_shifts(state, &rows, drop.as_ref());
    let rows = Rc::new(rows);
    let key_rows = rows.clone();
    let expanded = state.expanded.clone();
    let row_look = look.clone();
    let count = rows.len();
    let draw = Rc::new(move |state: &AppState, index: usize| {
        let key = rows[index].key();
        let row = rows[index].render(
            state,
            selected.as_ref(),
            &expanded,
            now,
            drop.as_ref(),
            &row_look,
        );
        let mut row =
            crate::broadcast::hide(row).offset(0.0, shifts.get(&key).copied().unwrap_or(0.0));
        if state.drag.is_some() {
            row = crate::motion::following(row);
        }
        if follow.contains(&key) {
            row = row.offset_motion(rune::Anim::INSTANT).raise();
        }
        row.on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
            state.row_rects.insert(key.clone(), rect);
            tx.live_only();
        })
    });
    let part = |name: &'static str, from: usize, to: usize| {
        let (keys, draw) = (key_rows.clone(), draw.clone());
        col()
            .key(name)
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                to - from,
                64.0,
                move |_: &AppState, index| keys[from + index].key().into(),
                move |state: &AppState, index| draw(state, from + index),
            )
    };
    // The layout, not a sum of guessed row heights, gives the room between threads and shelves.
    let room = state.row_rects.get("sidebar-scroll").map_or(0.0, |r| {
        if state.compact() {
            r[3] - crate::compact::COMPOSE_ROOM
        } else {
            r[3]
        }
    });
    let list = col()
        .key("sidebar-list")
        .w_full()
        .min_h(room.max(0.0))
        .child(part("sidebar-threads", 0, first_shelf))
        .children((first_shelf < count).then(|| el().grow(1.0)))
        .children((first_shelf < count).then(|| part("sidebar-shelves", first_shelf, count)));
    if query.is_empty()
        && (state.search_focused || state.recent_hover)
        && !state.memory.searches().is_empty()
    {
        return recent_searches(state, look);
    }
    let viewport = col()
        .key("sidebar-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .px(INSET)
        .scroll(ScrollSpec::default())
        .on_layout(|state: &mut AppState, rect| {
            state.row_rects.insert("sidebar-scroll".into(), rect);
        })
        .pb(if state.compact() {
            crate::compact::COMPOSE_ROOM
        } else {
            0.0
        })
        .child(list)
        .scroll_bar(kit);

    let mut content = frame(state, look)
        .child(header(state, look))
        .children(crate::connection_ui::strip(state, kit))
        .children(crate::machines::switcher(state, look));
    if state.machine_blank() {
        return content;
    }
    content = content.child(search_row(state, look));

    if state.compact() && crate::start_screen::shown(state) {
        // A phone shows one screen at a time: with no thread to list, this one starts the first.
        return content.child(crate::start_screen::page(state, kit));
    }
    if state.projects.is_empty() {
        content = content.child(empty_projects(side, look));
    } else if rows_empty {
        let scope_ids: Vec<ProjectId> = scope.to_vec();
        let message = if query.is_empty() {
            jsx!("No threads yet")
        } else if state.message_search_pending(state.search.text.trim(), &scope_ids) {
            t!("Searching thread messages…")
        } else {
            t!("No threads found")
        };
        content = content.child(
            text(message)
                .font(kit.ty.small)
                .color(side.muted)
                .px(INSET + ROW_INSET)
                .py(10.0),
        );
    }
    let mut content = content
        .child(viewport)
        .children(crate::pressure_notice::notice(state, look))
        .children((!state.compact()).then(|| footer(state, look)))
        .on_drop_files(|state: &mut AppState, paths: &[std::path::PathBuf], _| {
            state.sidebar_drop = false;
            state.drop_on_sidebar(paths);
        })
        .on_drop_hover(|state: &mut AppState, over: bool, _| state.sidebar_drop = over);
    if state.sidebar_drop {
        content = content.child(
            col()
                .pin(Some(6.0), Some(6.0), Some(6.0), Some(6.0))
                .items_center()
                .justify_center()
                .gap(8.0)
                .radius(kit.radius.lg)
                .fill(side.bg.alpha(0.9))
                .border(1.0, kit.c.text_accent.alpha(0.7))
                .child(glyph(&icons::FOLDER_PLUS, 20.0, side.muted))
                .child(
                    text(t!("Drop folders to add projects"))
                        .font(kit.ty.ui)
                        .color(side.fg),
                ),
        );
    }
    content
}

/// The sidebar's column, or a compact window's whole home screen.
fn frame(state: &AppState, look: &Look) -> El {
    let column = if state.compact() {
        col().w_full()
    } else {
        col()
            .w(WIDTH)
            // The ordinary divider: themes make their sidebar border stand out on the sidebar itself.
            .border_sides([0.0, 1.0, 0.0, 0.0], look.kit.c.border_muted)
    };
    column.h_full().min_h(0.0).fill(look.side.bg)
}

fn header(state: &AppState, look: &Look) -> El {
    if state.compact() {
        return crate::compact::home_bar(state, look);
    }
    let side = &look.side;
    row()
        .w_full()
        .h(crate::frame::bar(52.0))
        .pl(crate::frame::start(INSET))
        .pr(12.0)
        .gap(4.0)
        .center_y()
        .child(side_button(
            &icons::SIDEBAR,
            &format!("{} (Ctrl+B)", t!("Toggle Sidebar")),
            28.0,
            15.0,
            side,
            |state, _| state.sidebar_hidden = true,
        ))
        .child(
            text("Ochre")
                .font(look.kit.ty.ui_medium)
                .color(side.fg)
                .pl(2.0),
        )
        .child(el().grow(1.0))
        .child(history_button(
            &icons::ARROW_LEFT,
            &format!("{} (Ctrl+[)", t!("Back", context = "browser navigation")),
            state.back.is_empty(),
            side,
            |s, tx| s.go_back(tx),
        ))
        .child(history_button(
            &icons::ARROW_RIGHT,
            &format!("{} (Ctrl+])", t!("Forward", context = "browser navigation")),
            state.forward.is_empty(),
            side,
            |s, tx| s.go_forward(tx),
        ))
}

fn search_row(state: &AppState, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let scope_label = crate::scope_picker::trigger_label(state);
    let scope_icon = crate::scope_picker::trigger_icon(state, kit, side);
    let search = row().w_full().px(INSET).pb(4.0).gap(2.0).center_y().child(
        row()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(tap(32.0))
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.md)
            .fill(if state.compact() {
                kit.c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .hover(side.row_hover)
            .child(glyph(&icons::SEARCH, 16.0, side.icon))
            .child(
                col().grow(1.0).shrink().min_w(0.0).child(
                    TextArea::new(&state.search)
                        .label(t!("Search threads"))
                        .placeholder(t!("Search", context = "search field placeholder"))
                        .plain()
                        .width(None)
                        .auto_grow(1, 1)
                        .on_edit(|state: &mut AppState| &mut state.search)
                        .on_change(|state: &mut AppState, _| state.search_sidebar_messages())
                        .on_key(|state: &mut AppState, event, tx| {
                            state.sidebar_search_key(event, tx)
                        })
                        .build(kit)
                        .key("sidebar-search")
                        .px(0.0)
                        .on_focus_within_change(|state: &mut AppState, on: bool, _: &mut Tx| {
                            state.search_focused = on;
                            state.recent_search = None;
                        }),
                ),
            ),
    );
    if state.compact() {
        // Its bar has the filter, and "New thread" is under the thumb.
        return search;
    }
    search
        .child(
            el().role("button")
                .label(scope_label.clone())
                .help(scope_label)
                .key("project-scope")
                .size(tap(28.0), tap(28.0))
                .center()
                .radius(6.0)
                .focusable(true)
                .hover(side.row_hover)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    state.open_scope_picker();
                    tx.focus_when_shown("scope-search", true);
                })
                .child(scope_icon),
        )
        .child(
            side_button(
                &icons::COMPOSE,
                &format!("{} (Ctrl+N)", t!("New thread")),
                28.0,
                16.0,
                side,
                |state, tx| {
                    let shift = tx.mods().shift;
                    state.sidebar_new_thread(shift, tx)
                },
            )
            .help(state.new_thread_tooltip())
            .key("new-thread"),
        )
}

/// T3's recent searches, in place of the threads while the empty search field has focus.
fn recent_searches(state: &AppState, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let mut list = col()
        .w_full()
        .gap(1.0)
        .role("listbox")
        .label(t!("Recent searches"));
    for (index, query) in state.memory.searches().iter().enumerate() {
        let on = state.recent_search == Some(index);
        let pick = query.clone();
        list = list.child(
            row()
                .key(format!("recent-search-{index}"))
                .role("option")
                .label(query.clone())
                .w_full()
                .h(tap(32.0))
                .px(ROW_INSET)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.md)
                .fill(if on {
                    side.row_active
                } else {
                    Color::TRANSPARENT
                })
                .hover(side.row_hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.repeat_search(&pick);
                    tx.focus("sidebar-search", false);
                })
                .child(
                    text(query.clone())
                        .font(kit.ty.ui)
                        .color(side.fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    glyph(
                        crate::projects::lucide_icon("arrow-up-left").unwrap_or(&icons::ARROW_UP),
                        14.0,
                        side.muted,
                    )
                    .opacity(if on { 1.0 } else { 0.6 }),
                ),
        );
    }
    let clear = t!("Clear search history");
    let list = col()
        .key("sidebar-recent-searches")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(INSET)
        .scroll(ScrollSpec::default())
        .on_hover_change(|state: &mut AppState, on: bool, _: &mut Tx| state.recent_hover = on)
        .child(list)
        .child(
            row()
                .key("clear-search-history")
                .role("button")
                .label(clear.clone())
                .mt(8.0)
                .px(ROW_INSET)
                .h(tap(24.0))
                .center_y()
                .radius(kit.radius.md)
                .hover(side.row_hover)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    state.memory.clear_searches();
                    state.recent_hover = false;
                    tx.focus("sidebar-search", false);
                })
                .child(text(clear).font(kit.ty.small).color(side.muted)),
        );
    frame(state, look)
        .child(header(state, look))
        .child(search_row(state, look))
        .child(list)
        .children((!state.compact()).then(|| footer(state, look)))
}

/// T3's empty sidebar: a short line and a bordered "Add project" button.
fn empty_projects(side: &Side, look: &Look) -> El {
    let kit = &look.kit;
    col()
        .w_full()
        .px(INSET + ROW_INSET)
        .py(12.0)
        .gap(8.0)
        .child(
            text(jsx!("No projects yet"))
                .font(kit.ty.small)
                .color(side.muted),
        )
        .child(
            row()
                .key("empty-add-project")
                .role("button")
                .label(t!("Add project"))
                .focusable(true)
                .h(tap(26.0))
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(kit.radius.md)
                .border(1.0, side.border)
                .hover(side.row_hover)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.open_add_project(tx))
                .child(glyph(&icons::FOLDER_PLUS, 14.0, side.icon))
                .child(
                    text(t!("Add project"))
                        .font(kit.ty.small_medium)
                        .color(side.muted),
                ),
        )
}

/// T3's footer utility row; the undo notice fills the space beside the settings button.
fn footer(state: &AppState, look: &Look) -> El {
    let side = &look.side;
    let shown = |id: &str| !state.settings.hidden_navigation.iter().any(|h| h == id);
    let bar = row()
        .w_full()
        .px(INSET)
        .pt(4.0)
        .pb(INSET)
        .gap(2.0)
        .center_y();
    if state.utility_page().is_some() {
        let back = back_button(look);
        return match crate::shelf::notice(state, look) {
            Some(notice) => bar.child(back).child(notice),
            None => bar.child(back.grow(1.0)),
        };
    }
    bar.child(
        side_button(
            &icons::SETTINGS,
            &t!("Settings"),
            32.0,
            16.0,
            side,
            |state, _| state.toggle_settings(),
        )
        .key("open-settings"),
    )
    .children(shown("usage").then(|| {
        side_button(&icons::CHART, &t!("Usage"), 32.0, 16.0, side, |state, _| {
            state.toggle_usage()
        })
        .key("open-usage")
    }))
    .children(shown("pullRequests").then(|| {
        side_button(
            &icons::GIT_PR,
            &t!("Pull requests"),
            32.0,
            16.0,
            side,
            |state, _| state.toggle_pr_page(),
        )
        .key("open-pull-requests")
    }))
    .children(shown("issues").then(|| {
        side_button(
            &icons::CIRCLE_DOT,
            &t!("Issues"),
            32.0,
            16.0,
            side,
            |state, _| state.toggle_issues_page(),
        )
        .key("open-issues")
    }))
    .children(crate::shelf::notice(state, look))
}

/// What T3's footer shows on a full page (pull requests, issues, workflows) in place of its icons.
fn back_button(look: &Look) -> El {
    let side = &look.side;
    let label = jsx!("Back");
    row()
        .key("sidebar-back")
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(side.row_hover)
        .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.leave_utility_page(tx))
        .child(glyph(&icons::ARROW_LEFT, 16.0, side.icon))
        .child(text(label).font(look.kit.ty.ui_medium).color(side.muted))
}

/// T3's `SidebarMenuButton size="icon"`: a quiet square button in the sidebar's icon colour.
fn side_button(
    icon: &'static Icon,
    label: &str,
    size: f32,
    icon_size: f32,
    side: &Side,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(label)
        .size(size, size)
        .center()
        .radius(6.0)
        .focusable(true)
        .hover(side.row_hover)
        .on_press_tx(on_press)
        .child(glyph(icon, icon_size, side.icon))
}

fn history_button(
    icon: &'static Icon,
    label: &str,
    disabled: bool,
    side: &Side,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    if disabled {
        // `disabled:opacity-64`, and nothing to press.
        return el()
            .role("img")
            .label(label)
            .size(28.0, 28.0)
            .center()
            .opacity(0.64)
            .child(glyph(icon, 14.0, side.icon));
    }
    side_button(icon, label, 28.0, 14.0, side, on_press)
}

#[derive(Clone, Copy)]
enum SectionKind {
    Working,
    Snoozed,
    Settled,
    Archived,
}

struct SidebarThread {
    summary: ThreadSummary,
    project: Project,
    slim: bool,
    /// Its place among the pinned rows shown.
    pin_index: Option<usize>,
    /// A "+12 −3" line under the title (the latest run changed files).
    meta: bool,
    /// Its own turn is over and it waits for its subagents or background work.
    waits: bool,
    /// A boring-sidebar folder row: `Some(multiline)`.
    folder: Option<bool>,
    /// Why a search found the thread, shown under its row.
    found: Option<Found>,
    /// It lists in Pinned, pinned itself or with its group.
    in_pinned: bool,
    group: Option<InGroup>,
}

/// What a sidebar search says about a hit (T3's `ThreadSearchMatchExcerpt` and
/// `SearchMatchHintLine`).
#[derive(Clone)]
enum Found {
    Message(ochre_wire::thread_search::Source, String),
    /// A field other than the title that holds the words: its label ("Branch") and text.
    Hint(String, String),
}

/// A search hit's line under the row.
fn found_height(thread: &SidebarThread) -> f32 {
    if thread.found.is_some() { 16.0 } else { 0.0 }
}

/// T3's drag boundaries, shown only while a thread is dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Pinned,
    Active,
}

enum SidebarRow {
    Section {
        kind: SectionKind,
        count: usize,
    },
    Marker(Marker),
    Thread(Box<SidebarThread>),
    /// A thread group's heading.
    Group(Box<GroupHead>),
    /// A boring-sidebar project folder's header.
    Folder(Box<FolderHead>),
    /// An unsent draft (T3's `SidebarDraftBlock`).
    Draft(Box<DraftRow>),
    /// A folder's "Show N more" or "Show less".
    More {
        project: ProjectId,
        /// Threads "Show more" lists; zero on "Show less".
        hidden: usize,
    },
}

/// An unsent draft listed above the threads.
struct DraftRow {
    project: Project,
    /// The group its thread will start in.
    group: Option<ThreadGroup>,
    /// The first line of the prompt.
    preview: String,
    active: bool,
}

impl DraftRow {
    /// Where its text is kept (`AppState::draft_key`).
    fn memory_key(&self) -> String {
        match &self.group {
            Some(group) => format!("draft:{}:group:{}", self.project.id, group.id),
            None => format!("draft:{}", self.project.id),
        }
    }

    fn key(&self) -> String {
        match &self.group {
            Some(group) => format!("draft-{}-{}", self.project.id, group.id),
            None => format!("draft-{}", self.project.id),
        }
    }
}

/// A draft's text as the message box shows it: a file reads as its name, not as its link.
fn draft_words(draft: &str) -> String {
    let words = crate::inline_attachments::words_of(draft);
    if !words.contains("](") && !words.contains('<') {
        return words;
    }
    let mut edit = rune::TextEdit::default();
    crate::commands::restore(&mut edit, &words);
    edit.text.clone()
}

/// The drafts to list: a project's unsent text, and its groups' ones, in the projects' order,
/// within the scope.
fn draft_rows(state: &AppState, scope: &[ProjectId]) -> Vec<SidebarRow> {
    let here = state
        .selected
        .is_none()
        .then(|| state.draft_key())
        .flatten();
    let mut rows = Vec::new();
    for project in state
        .projects
        .iter()
        .filter(|p| p.archived_at.is_none() && (scope.is_empty() || scope.contains(&p.id)))
    {
        let plain = format!("draft:{}", project.id);
        let grouped = format!("{plain}:group:");
        let groups = state
            .memory
            .draft_keys()
            .filter_map(|key| key.strip_prefix(&grouped))
            .map(|id| Some(known_group(state, id)));
        for group in std::iter::once(None).chain(groups) {
            let mut draft = DraftRow {
                project: project.clone(),
                group,
                preview: String::new(),
                active: false,
            };
            let key = draft.memory_key();
            let text = draft_words(&state.memory.draft(&key));
            let Some(preview) = text.lines().map(str::trim).find(|l| !l.is_empty()) else {
                continue;
            };
            draft.preview = preview.to_owned();
            draft.active = here.as_ref() == Some(&key);
            rows.push(SidebarRow::Draft(Box::new(draft)));
        }
    }
    rows
}

/// A draft's group as its threads carry it now; one with no threads left keeps its id.
fn known_group(state: &AppState, id: &str) -> ThreadGroup {
    state
        .threads
        .iter()
        .filter_map(|s| s.thread.group.as_ref())
        .find(|g| g.id == id)
        .cloned()
        .unwrap_or_else(|| ThreadGroup {
            id: id.to_owned(),
            ..ThreadGroup::new("")
        })
}

/// What a boring-sidebar folder header says.
struct FolderHead {
    project: Project,
    collapsed: bool,
    /// Threads the folder does not list.
    hidden: usize,
    dot: Option<Dot>,
    first: bool,
}

/// Folder rows start under their header's name (`ps-9`): past its icon and gap.
const FOLDER_ROW_INDENT: f32 = 36.0;
/// The gap above every folder but the first (`mt-2`).
const FOLDER_GAP: f32 = 8.0;
/// A folder header (`h-8`), and its one-line thread rows and "Show more" (`h-9`).
const FOLDER_HEIGHT: f32 = 32.0;
const FOLDER_ROW_HEIGHT: f32 = 36.0;

/// A thread group's heading, and where its pinned threads stand.
struct GroupHead {
    heading: thread_groups::Heading,
    span: (usize, usize),
}

/// How a thread row stands under its group's heading.
#[derive(Clone)]
struct InGroup {
    id: String,
    last: bool,
    /// The group holds the open thread.
    active: bool,
    tint: Option<Color>,
}

/// Every row's meaning to a drop, for the drag to read.
fn hits(rows: &[SidebarRow], now: Millis) -> Vec<RowHit> {
    let mut span = (0, 0);
    rows.iter()
        .map(|row| {
            let group = match row {
                SidebarRow::Group(head) => {
                    span = head.span;
                    Some((head.heading.group.id.clone(), true, false))
                }
                _ => row.group_row().map(|g| (g.id.clone(), false, g.last)),
            };
            let group = group.map(|(id, heading, last)| GroupHit {
                id,
                heading,
                last,
                span,
            });
            (row.key(), row.hit(now), group)
        })
        .collect()
}

impl SidebarRow {
    fn card(summary: ThreadSummary, project: Project) -> Self {
        Self::Thread(Box::new(SidebarThread {
            summary,
            project,
            slim: false,
            pin_index: None,
            in_pinned: false,
            group: None,
            meta: false,
            waits: false,
            folder: None,
            found: None,
        }))
    }

    fn slim(summary: ThreadSummary, project: Project) -> Self {
        Self::Thread(Box::new(SidebarThread {
            summary,
            project,
            slim: true,
            pin_index: None,
            in_pinned: false,
            group: None,
            meta: false,
            waits: false,
            folder: None,
            found: None,
        }))
    }

    fn key(&self) -> String {
        match self {
            Self::Section { kind, .. } => match kind {
                SectionKind::Working => "sidebar-working".into(),
                SectionKind::Snoozed => "sidebar-snoozed".into(),
                SectionKind::Settled => "sidebar-settled".into(),
                SectionKind::Archived => "sidebar-archived".into(),
            },
            Self::Marker(Marker::Pinned) => "sidebar-marker-pinned".into(),
            Self::Marker(Marker::Active) => "sidebar-marker-active".into(),
            Self::Folder(head) => format!("folder-{}", head.project.id),
            Self::Draft(draft) => draft.key(),
            Self::More { project, .. } => format!("folder-more-{project}"),
            Self::Thread(thread) => format!("thread-{}", thread.summary.thread.id),
            Self::Group(head) => head.heading.key(),
        }
    }

    /// Laid-out height, rows' 1-point vertical padding included.
    fn height(&self) -> f32 {
        match self {
            Self::Section { .. } => tap(32.0),
            Self::Marker(_) => MARKER_HEIGHT,
            Self::Folder(head) => tap(FOLDER_HEIGHT) + if head.first { 0.0 } else { FOLDER_GAP },
            Self::More { .. } => tap(FOLDER_ROW_HEIGHT),
            Self::Draft(_) => touch_or(62.0, 73.0),
            Self::Group(_) => tap(crate::groups_ui::HEADING_HEIGHT),
            Self::Thread(thread) if thread.group.is_some() => touch_or(56.0, 62.0),
            Self::Thread(thread) if thread.folder == Some(false) => tap(FOLDER_ROW_HEIGHT),
            Self::Thread(thread) if thread.folder == Some(true) => touch_or(54.0, 60.0),
            Self::Thread(thread) if thread.slim => tap(36.0) + 2.0,
            Self::Thread(thread) if thread.meta => touch_or(82.0, 97.0) + found_height(thread),
            Self::Thread(thread) => touch_or(62.0, 73.0) + found_height(thread),
        }
    }

    fn hit(&self, now: Millis) -> Hit {
        use crate::shelf::Place;
        match self {
            Self::Section {
                kind: SectionKind::Settled,
                ..
            } => Hit::Settled,
            Self::Section { .. } | Self::More { .. } | Self::Draft(_) => Hit::Nothing,
            Self::Folder(head) if head.project.archived_at.is_none() => {
                Hit::Folder(head.project.id.clone())
            }
            Self::Folder(_) => Hit::Nothing,
            Self::Marker(Marker::Pinned) => Hit::PinnedMarker,
            Self::Marker(Marker::Active) => Hit::Active,
            Self::Group(head) => match head.heading.section {
                Section::Pinned => Hit::PinnedRow(Some(head.span.0)),
                Section::Active => Hit::Active,
                Section::Settled => Hit::Settled,
                Section::Working | Section::Snoozed => Hit::Nothing,
            },
            // Folders own their order, so nothing drops among their rows.
            Self::Thread(thread) if thread.summary.thread.archived || thread.folder.is_some() => {
                Hit::Nothing
            }
            Self::Thread(thread) if thread.in_pinned => Hit::PinnedRow(thread.pin_index),
            Self::Thread(thread) => {
                match crate::shelf::place_waiting(&thread.summary, thread.waits, now) {
                    Place::Active => Hit::Active,
                    Place::Working if thread.group.is_some() => Hit::Active,
                    Place::Settled => Hit::Settled,
                    _ => Hit::Nothing,
                }
            }
        }
    }

    /// The group a thread row lists under.
    fn group_row(&self) -> Option<&InGroup> {
        match self {
            Self::Thread(thread) => thread.group.as_ref(),
            _ => None,
        }
    }

    fn render(
        &self,
        state: &AppState,
        selected: Option<&ThreadId>,
        expanded: &BTreeSet<String>,
        now: Millis,
        landing: Option<&Landing>,
        look: &Look,
    ) -> El {
        let drop = landing.map(|l| &l.drop);
        match self {
            Self::Section { kind, count } => section_row(
                self.key(),
                *kind,
                *count,
                expanded,
                matches!(kind, SectionKind::Settled) && drop == Some(&Drop::Settled),
                look,
            ),
            Self::Marker(marker) => marker_row(*marker, drop, look),
            Self::Thread(thread) => thread_row(state, thread, selected, now, look),
            Self::Folder(head) => {
                let lit = drop == Some(&Drop::Project(head.project.id.clone()));
                folder_header(state, head, lit, look)
            }
            Self::Group(head) => {
                let joins = landing.is_some_and(
                    |l| matches!(&l.group, GroupSlot::Join(id) if *id == head.heading.group.id),
                );
                crate::groups_ui::heading_row(state, &head.heading, joins, look)
            }
            Self::Draft(draft) => draft_row(state, draft, look),
            Self::More { project, hidden } => more_row(project, *hidden, look),
        }
    }
}

/// A shelf header (`SidebarListMarkers.tsx`): xs medium muted label, count, chevron.
/// T3's "Pinned" / "Active" boundary while dragging; lit when the drop would land there.
fn marker_row(marker: Marker, drop: Option<&Drop>, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let (label, lit) = match marker {
        Marker::Pinned => (
            t!("Pinned", context = "sidebar section"),
            matches!(drop, Some(Drop::Pinned(_))),
        ),
        Marker::Active => (
            t!("Active", context = "sidebar section"),
            drop == Some(&Drop::Active),
        ),
    };
    let accent = kit.c.text_accent;
    row()
        .w_full()
        .h(MARKER_HEIGHT)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .child(text(label).font(kit.ty.small_medium).color(if lit {
            accent
        } else {
            side.fg.alpha(0.8 * side.fg.a)
        }))
        .child(el().grow(1.0).h(1.0).fill(if lit {
            accent.alpha(0.5)
        } else {
            side.fg.alpha(0.25 * side.fg.a)
        }))
}

fn section_row(
    key: String,
    kind: SectionKind,
    count: usize,
    expanded: &BTreeSet<String>,
    lit: bool,
    look: &Look,
) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let is_expanded = expanded.contains(&key);
    let label = match kind {
        SectionKind::Working => t!("Working", context = "sidebar section"),
        SectionKind::Snoozed => t!("Snoozed", context = "sidebar section"),
        SectionKind::Settled => t!("Settled", context = "sidebar section"),
        SectionKind::Archived => t!("Archived", context = "project state"),
    };
    let tone = if lit { kit.c.text_accent } else { side.muted };
    row()
        .key(format!("section-{key}"))
        .w_full()
        .h(tap(32.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .focusable(true)
        .expanded(is_expanded)
        .hover(side.row_hover)
        .on_press(move |state: &mut AppState| state.toggle_expanded(key.clone()))
        .child(text(label).font(kit.ty.small_medium).color(tone))
        .child(el().grow(1.0))
        .child(text(count.to_string()).font(kit.ty.small).color(tone))
        .child(glyph(
            if is_expanded {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            12.0,
            tone,
        ))
}

/// What a row's status slot says, in which colour, and with which of T3's filled icons.
fn status(
    summary: &ThreadSummary,
    now: Millis,
    look: &Look,
    rolled: Option<crate::side_chat_ui::Need>,
    waits: bool,
) -> (String, Color, Option<StatusIcon>) {
    use crate::side_chat_ui::Need;
    let c = &look.kit.c;
    // A side chat's approval or question outranks everything else the row could say, as T3's
    // `pendingSubagentRequest` does.
    if summary.activity != ThreadActivity::WaitingOnRequest
        && let Some(need) = rolled
    {
        return match need {
            Need::Approval => (
                t!("Approval", context = "thread status: needs approval"),
                c.warning.fg,
                Some(StatusIcon::Approval),
            ),
            Need::Input => (
                t!("Input", context = "thread status: needs user input"),
                input_color(),
                Some(StatusIcon::Input),
            ),
        };
    }
    match summary.activity {
        // T3 names the work a goal drives "Goal" instead of "Working".
        ThreadActivity::Running
            if summary
                .thread
                .goal
                .as_ref()
                .is_some_and(|g| g.status == ochre_core::GoalStatus::Active) =>
        {
            (
                format!(
                    "{} {}",
                    t!("Goal", context = "thread status: working on a goal"),
                    compact_elapsed(now.saturating_sub(summary.thread.updated_at))
                ),
                c.info.fg,
                None,
            )
        }
        ThreadActivity::WaitingOnRequest if summary.pending_questions > 0 => (
            t!("Input", context = "thread status: needs user input"),
            input_color(),
            Some(StatusIcon::Input),
        ),
        ThreadActivity::WaitingOnRequest => (
            t!("Approval", context = "thread status: needs approval"),
            c.warning.fg,
            Some(StatusIcon::Approval),
        ),
        // T3's "Failed": the latest turn failed since the user last looked. A usage limit has
        // its own words.
        ThreadActivity::Idle
            if summary.failed && summary.thread.usage_limit.is_none() && !summary.plan_ready =>
        {
            (
                t!("Failed", context = "thread status"),
                c.danger.fg,
                Some(StatusIcon::Failed),
            )
        }
        // T3's "Waiting", with the time since the thread's own turn ended.
        ThreadActivity::Running | ThreadActivity::Idle
            if waits && summary.thread.usage_limit.is_none() && !summary.plan_ready =>
        {
            let since = summary.timing.and_then(|t| t.end);
            let since = since.unwrap_or(summary.thread.updated_at);
            (
                format!(
                    "{} {}",
                    t!("Waiting", context = "thread status"),
                    compact_elapsed(now.saturating_sub(since))
                ),
                look.secondary_label,
                None,
            )
        }
        ThreadActivity::Running => (
            t!(
                "Working {elapsed}",
                elapsed = compact_elapsed(now.saturating_sub(summary.thread.updated_at))
            ),
            c.info.fg,
            None,
        ),
        // T3's violet "Plan Ready" (`text-violet-300/90` dark, `text-violet-600` light).
        ThreadActivity::Idle if crate::shelf::woke(summary, now) => (
            t!("Woke", context = "thread status: woke from snooze"),
            c.info.fg,
            Some(StatusIcon::Woke),
        ),
        ThreadActivity::Idle if summary.thread.shelf.sleeping(now) => (
            crate::shelf::wake_label(
                summary.thread.shelf.snooze.as_ref().and_then(|s| s.until),
                now,
            ),
            look.secondary_label,
            None,
        ),
        ThreadActivity::Idle if summary.plan_ready => (
            t!("Plan Ready"),
            crate::theme::color(if look.kit.c.text_base.luminance() > 0.5 {
                "#c4b5fde6"
            } else {
                "#7c3aed"
            }),
            None,
        ),
        // T3's "Done": a turn finished since the user last looked.
        ThreadActivity::Idle if summary.unread => (
            t!("Done", context = "thread status"),
            c.success.fg,
            Some(StatusIcon::Done),
        ),
        ThreadActivity::Idle => (
            compact_elapsed(now.saturating_sub(summary.thread.updated_at)),
            look.secondary_label,
            None,
        ),
    }
}

/// A few of the user's threads drawn as rows, for the row layout's preview.
pub(crate) fn preview_rows(state: &AppState) -> Vec<El> {
    let look = crate::theme::look(&state.settings.appearance, state.system_dark.get());
    let now = now_millis();
    state
        .threads
        .iter()
        .filter(|s| listed(s))
        .filter_map(|s| {
            let project = state
                .projects
                .iter()
                .find(|p| p.id == s.thread.project_id)?;
            Some(SidebarThread {
                summary: s.clone(),
                project: project.clone(),
                slim: false,
                pin_index: None,
                in_pinned: false,
                group: None,
                meta: true,
                waits: false,
                folder: None,
                found: None,
            })
        })
        .take(3)
        .map(|t| thread_row(state, &t, None, now, &look).inert())
        .collect()
}

fn thread_row(
    state: &AppState,
    thread: &SidebarThread,
    selected: Option<&ThreadId>,
    now: Millis,
    look: &Look,
) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let summary = &thread.summary;
    let project = &thread.project;
    let thread_id = summary.thread.id.clone();
    let is_selected = selected == Some(&thread_id);
    // `shouldRecedeSidebarThread`: rows that need nothing from the user step back.
    let rolled = crate::side_chat_ui::rolled_need(state, &thread_id);
    // The open row and rows picked with Ctrl or Shift look the same hovered or not.
    let picked = is_selected || state.is_selected(&thread_id);
    let receded = !picked
        && summary.activity != ThreadActivity::WaitingOnRequest
        && !summary.plan_ready
        && rolled.is_none();
    let waits = thread.waits && summary.thread.usage_limit.is_none() && !summary.plan_ready;
    let (mut status_text, status_color, status_icon) =
        status(summary, now, look, rolled, thread.waits);
    // T3's rows under a heading name a status, never a plain time.
    if thread.group.is_some()
        && status_color == look.secondary_label
        && !waits
        && !summary.thread.shelf.sleeping(now)
    {
        status_text.clear();
    }
    // T3's `useThreadHasUnsentDraft`: what was typed in a thread and left there, but not in the
    // open one, whose composer shows it.
    let unsent = !is_selected && state.memory.has_draft(thread_id.as_str());
    let draft_mark = || {
        glyph(&icons::COMPOSE, 12.0, side.draft_pen)
            .key(format!("draft-mark-{thread_id}"))
            .role("img")
            .label(t!("Unsent draft"))
            .help(t!("Unsent draft"))
    };
    let title = non_empty_title(summary);
    let lit = state.hovered_row.as_ref() == Some(&thread_id) && state.drag.is_none();

    let renaming = state.rename.as_ref() == Some(&thread_id);
    let title_el = if renaming {
        TextInput::new(&state.rename_edit)
            .label(t!("Thread title"))
            .width(None)
            .on_edit(|state: &mut AppState| &mut state.rename_edit)
            .on_key(|state: &mut AppState, event, _| match event.key {
                Key::Enter => {
                    state.commit_rename();
                    true
                }
                Key::Escape => {
                    state.cancel_rename();
                    true
                }
                _ => false,
            })
            .plain()
            .build(kit)
            .key("rename-input")
            .grow(1.0)
    } else {
        let (font, color) = if thread.slim {
            let color = if is_selected || !receded || lit {
                side.fg
            } else {
                look.secondary_label.alpha(0.7 * look.secondary_label.a)
            };
            (kit.ty.ui, color)
        } else if receded {
            let rest = if lit { 1.0 } else { 0.75 };
            (kit.ty.ui, side.fg.alpha(rest * side.fg.a))
        } else {
            (kit.ty.ui_medium, side.fg)
        };
        // Beside a spacer the title takes the width it needs, and the spacer the rest.
        let stretches = thread.slim
            || thread.folder.is_some()
            || thread.group.is_some()
            || !state.row_layout().lines.iter().any(|line| {
                line.iter().any(|e| e.id == "title") && line.iter().any(|e| e.id == "spacer")
            });
        let t = text(title)
            .font(font)
            .color(color)
            .grow(if stretches { 1.0 } else { 0.0 })
            .shrink()
            .min_w(if stretches { 0.0 } else { 48.0 });
        let wraps = !thread.slim
            && thread.folder.is_none()
            && thread.group.is_none()
            && state
                .row_layout()
                .lines
                .iter()
                .flatten()
                .any(|e| e.id == "title" && e.form() == "wrap");
        if wraps {
            t.wrap().max_lines(2)
        } else {
            t.truncate()
        }
    };

    // T3's hover actions (`SidebarThreadRow.tsx`): snooze and settle replace the time, and a
    // pin button joins the project line.
    let place = crate::shelf::place_waiting(summary, thread.waits, now);
    let card = !thread.slim && thread.folder.is_none() && thread.group.is_none();
    let title_el = if unsent && !card {
        row()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(draft_mark())
            .child(title_el)
    } else {
        title_el
    };
    let hover_button = |label: String, icon: &'static Icon, size: f32, word: Option<String>| {
        row_button(label, icon, size, kit)
            .h(if card { 20.0 } else { 24.0 })
            .px(6.0)
            .gap(4.0)
            .children(word.map(|w| {
                text(w)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .group_color(kit.c.text_base)
            }))
    };
    let hover_actions = || -> Option<El> {
        let id = thread_id.clone();
        let actions = match place {
            crate::shelf::Place::Snoozed => row().child(
                hover_button(t!("Wake thread now"), &icons::ALARM_OFF, 12.0, None)
                    .key(format!("wake-{id}"))
                    .on_press(move |state: &mut AppState| {
                        state.shelve(id.clone(), ochre_wire::threads::ShelfAction::Wake)
                    }),
            ),
            crate::shelf::Place::Settled => row().child(
                hover_button(t!("Un-settle thread"), &icons::UNDO, 14.0, None)
                    .key(format!("unsettle-{id}"))
                    .on_press(move |state: &mut AppState| {
                        state.shelve(id.clone(), ochre_wire::threads::ShelfAction::Unsettle)
                    }),
            ),
            crate::shelf::Place::Pinned
            | crate::shelf::Place::Active
            | crate::shelf::Place::Working => {
                let snooze_id = id.clone();
                // An approval would wake it at once (T3's `canSnooze`).
                let snooze = rolled.is_none()
                    && (summary.activity != ThreadActivity::WaitingOnRequest
                        || summary.pending_questions > 0);
                let (settle_icon, settle_word) = match card {
                    true => (14.0, Some(jsx!("Settle"))),
                    false => (12.0, None),
                };
                row()
                    .children(snooze.then(|| {
                        hover_button(t!("Snooze thread"), &icons::CLOCK, 12.0, None)
                            .key(format!("snooze-{id}"))
                            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                let id = snooze_id.clone();
                                state.show_menu(
                                    tx,
                                    crate::shelf::snooze_menu(now_millis()),
                                    format!("snooze-{id}"),
                                    move |state: &mut AppState, picked, tx| {
                                        state.thread_menu_pick(id.clone(), picked, tx)
                                    },
                                );
                            })
                    }))
                    .child(
                        hover_button(t!("Settle thread"), &icons::CHECK, settle_icon, settle_word)
                            .px(if card { 6.0 } else { 8.0 })
                            .key(format!("settle-{id}"))
                            .on_press(move |state: &mut AppState| {
                                state.shelve(id.clone(), ochre_wire::threads::ShelfAction::Settle)
                            }),
                    )
            }
        };
        let thread = thread_id.clone();
        let discard = unsent.then(|| {
            hover_button(t!("Discard draft"), &icons::CLOSE, 14.0, None)
                .key(format!("draft-discard-{thread}"))
                .on_press(move |state: &mut AppState| state.discard_draft(thread.as_str()))
        });
        let actions = row().center_y().children(discard).child(actions);
        let settles = !matches!(
            place,
            crate::shelf::Place::Snoozed | crate::shelf::Place::Settled
        );
        let over = if settles && !card { -8.0 } else { -4.0 };
        Some(actions.center_y().mr(over))
    };
    let hover_slot = (lit && !state.offline()).then(hover_actions).flatten();
    // T3's pin stands after the project's icon, on pinned rows only, and unpins.
    let pin_mark = || {
        summary.thread.shelf.pin.is_some().then(|| {
            let id = thread_id.clone();
            let faint = kit.c.text_muted.alpha(0.65 * kit.c.text_muted.a);
            let mark = |icon, from: f32| glyph(icon, 12.0, faint).group_opacity(from, 1.0 - from);
            el().key(format!("unpin-{id}"))
                .role("button")
                .label(t!("Unpin thread"))
                .help(t!("Unpin thread"))
                .size(12.0, 12.0)
                .hover_group()
                .focusable(true)
                .on_press(move |state: &mut AppState| {
                    state.shelve(id.clone(), ochre_wire::threads::ShelfAction::Unpin)
                })
                .child(mark(&icons::PIN, 1.0).absolute(0.0, 0.0))
                .child(
                    mark(
                        crate::projects::lucide_icon("pin-off").unwrap_or(&icons::PIN),
                        0.0,
                    )
                    .group_color(kit.c.text_base)
                    .absolute(0.0, 0.0),
                )
        })
    };
    let status_el = || -> El {
        let mut slot = row().gap(4.0).center_y();
        match summary.activity {
            _ if status_icon.is_some() => {}
            ThreadActivity::Running | ThreadActivity::Idle if waits => {
                let waiting = crate::projects::lucide_icon("circle-dot-dashed");
                slot = slot.child(glyph(waiting.unwrap_or(&icons::CLOCK), 14.0, status_color))
            }
            ThreadActivity::Running => {
                let working = crate::projects::lucide_icon("circle-dashed");
                slot = slot.child(glyph(working.unwrap_or(&icons::CLOCK), 14.0, status_color))
            }
            ThreadActivity::Idle if summary.thread.shelf.sleeping(now) => {
                slot = slot.child(glyph(&icons::CLOCK, 12.0, status_color))
            }
            _ => {}
        }
        let mark = status_icon.map(|icon| icon.draw(14.0, status_color, side.bg));
        // T3's running-subagents badge (its own item in full rows).
        let running = if thread.slim {
            running_subagents(state, &thread_id)
        } else {
            0
        };
        if running > 0 {
            let said = t!(
                "{count, plural, one {# subagent running} other {# subagents running}}",
                count = running
            );
            slot = slot.child(
                row()
                    .gap(2.0)
                    .center_y()
                    .role("img")
                    .label(said.clone())
                    .help(said)
                    .child(glyph(&icons::SUBAGENT, 12.0, look.secondary_label))
                    .child(
                        text(running.to_string())
                            .font(kit.ty.small)
                            .color(look.secondary_label),
                    ),
            );
        }
        let weight = if summary.activity == ThreadActivity::Idle {
            kit.ty.small
        } else {
            kit.ty.small_medium
        };
        // T3's "Woke" is a button: it dismisses the notification.
        if summary.activity == ThreadActivity::Idle && crate::shelf::woke(summary, now) {
            let id = thread_id.clone();
            let label = t!("Dismiss Woke notification");
            return slot.child(
                row()
                    .key(format!("dismiss-woke-{id}"))
                    .role("button")
                    .label(label.clone())
                    .help(label)
                    .gap(4.0)
                    .center_y()
                    .focusable(true)
                    .on_press(move |state: &mut AppState| {
                        state.shelve(id.clone(), ochre_wire::threads::ShelfAction::Wake)
                    })
                    .children(mark)
                    .child(text(status_text.clone()).font(weight).color(status_color)),
            );
        }
        slot.children(mark)
            .child(text(status_text.clone()).font(weight).color(status_color))
    };

    // T3's provider mark (60% opacity) ends the meta line, or the title line without one.
    let provider = || {
        let (icon, color) = crate::model_picker::provider_icon(summary.thread.provider);
        glyph(icon, 12.0, color).opacity(0.6)
    };
    let diff = thread.meta.then(|| state.latest_diff(&thread_id)).flatten();
    // T3's PR badge sits before the diff counts: the state glyph, its lead and title on hover.
    let pr = state
        .workspace_root_of(Some(&thread_id), None)
        .and_then(|cwd| state.folder_prs.get(&cwd)?.1.as_ref())
        .filter(|pr| {
            !crate::git_actions::pr_linked_elsewhere(
                &state.threads,
                &summary.thread,
                &pr.url,
                pr.number,
            )
        })
        .cloned();
    let mut surface = if thread.slim {
        let chip = project_chip(state, kit, project, 16.0);
        row()
            .w_full()
            .h(tap(36.0))
            .px(ROW_INSET)
            .gap(10.0)
            .center_y()
            .child(if is_selected || lit {
                chip
            } else {
                chip.opacity(0.4)
            })
            .child(title_el)
            .children(pin_mark())
            .child(match hover_slot {
                Some(actions) => actions,
                None => status_el(),
            })
    } else {
        let pr_el = pr.as_ref().map(|pr| {
            let url = pr.url.clone();
            let (icon, color) = crate::git_actions::pr_glyph(pr);
            el().key(format!("thread-pr-{thread_id}"))
                .role("link")
                .label(crate::git_actions::pr_lead(pr))
                .help(crate::git_actions::pr_tooltip(pr))
                .focusable(true)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_link(&url, false, tx);
                })
                .child(glyph(icon, 12.0, color))
        });
        let issues_el =
            crate::issue_detail::sidebar_badge(state, &summary.thread, look.secondary_label, kit);
        let changes = diff.map(|(added, removed)| {
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text(format!("+{}", crate::diff_view::compact_count(added)))
                        .font(kit.ty.mono)
                        .color(kit.c.success.fg),
                )
                .child(
                    text(format!(
                        "\u{2212}{}",
                        crate::diff_view::compact_count(removed)
                    ))
                    .font(kit.ty.mono)
                    .color(kit.c.danger.fg),
                )
        });
        let running = running_subagents(state, &thread_id);
        let subagents = (running > 0).then(|| {
            let said = t!(
                "{count, plural, one {# subagent running} other {# subagents running}}",
                count = running
            );
            row()
                .gap(2.0)
                .center_y()
                .role("img")
                .label(said.clone())
                .help(said)
                .child(glyph(&icons::SUBAGENT, 12.0, look.secondary_label))
                .child(
                    text(running.to_string())
                        .font(kit.ty.small)
                        .color(look.secondary_label),
                )
        });
        let terminal_count = state
            .terminal_layouts
            .by_thread
            .get(&thread_id)
            .map_or(0, crate::terminals::Layout::count);
        let terminals = (terminal_count > 0).then(|| {
            let said = t!(
                "{count, plural, one {{count} terminal process running} other {{count} terminal processes running}}",
                count = terminal_count
            );
            row()
                .gap(2.0)
                .center_y()
                .role("img")
                .label(said.clone())
                .help(said)
                .child(glyph(&icons::TERMINAL, 12.0, look.secondary_label))
                .child(
                    text(terminal_count.to_string())
                        .font(kit.ty.small)
                        .color(look.secondary_label),
                )
        });
        let branch = summary.thread.worktree.as_ref().map(|w| {
            let icon = glyph(&icons::GIT_BRANCH, 12.0, look.secondary_label);
            (
                row()
                    .gap(4.0)
                    .center_y()
                    .shrink()
                    .min_w(0.0)
                    .child(icon.clone())
                    .child(
                        text(w.branch.clone())
                            .font(kit.ty.small)
                            .color(look.secondary_label)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    ),
                icon.help(w.branch.clone()).label(w.branch.clone()),
            )
        });
        let parts = crate::row_layout::RowParts {
            draft: (unsent && card).then(draft_mark),
            title: title_el,
            project_icon: row()
                .gap(6.0)
                .center_y()
                .child(project_chip(state, kit, project, 16.0))
                .children(pin_mark()),
            project_name: text(project.name.clone())
                .key(format!("row-project-{thread_id}"))
                .font(kit.ty.small)
                .color(look.secondary_label)
                .shrink()
                .min_w(0.0)
                .truncate(),
            time: match hover_slot {
                Some(actions) => actions,
                None => status_el(),
            },
            agents: provider(),
            pull_request: pr_el,
            issues: issues_el,
            subagents,
            terminals,
            branch,
            changes,
        };
        match thread.folder {
            // T3's folder rows sit under their project's header, in line with its name.
            Some(multiline) => {
                let layout = crate::row_layout::folder_layout(&state.row_layout(), multiline);
                row()
                    .w_full()
                    .min_h(tap(FOLDER_ROW_HEIGHT))
                    .pl(FOLDER_ROW_INDENT)
                    .pr(ROW_INSET)
                    .py(if multiline { 6.0 } else { 0.0 })
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .children(crate::row_layout::compose(&layout, parts)),
                    )
            }
            // T3's outline rows: the project's icon leads the title, under the heading's
            // connector.
            None if thread.group.is_some() => {
                let base = state.row_layout();
                let mut layout = crate::row_layout::folder_layout(&base, true);
                if let Some(icon) = base.lines.iter().flatten().find(|e| e.id == "projectIcon") {
                    layout.lines[1].insert(0, icon.clone());
                }
                col()
                    .w_full()
                    .pl(12.0)
                    .pr(ROW_INSET)
                    .py(6.0)
                    .children(crate::row_layout::compose(&layout, parts))
            }
            None => col()
                .w_full()
                .px(ROW_INSET)
                .py(touch_or(INSET, 12.0))
                .children(crate::row_layout::compose(&state.row_layout(), parts))
                .children(found_line(state, thread, look)),
        }
    };
    surface = surface
        .on_hover_change({
            let id = thread_id.clone();
            move |state: &mut AppState, on: bool, _: &mut Tx| {
                if on {
                    state.hovered_row = Some(id.clone());
                } else if state.hovered_row.as_ref() == Some(&id) {
                    state.hovered_row = None;
                }
            }
        })
        .key(format!("thread-{}", summary.thread.id))
        .radius(kit.radius.md)
        .fill(match picked {
            true if is_selected => side.row_active,
            true => side.row_selected,
            false if unsent => side.draft[0],
            false => Color::TRANSPARENT,
        })
        .border(
            1.0,
            side.ring.filter(|_| picked).unwrap_or(Color::TRANSPARENT),
        )
        .focusable(true)
        .on_press_tx({
            let thread_id = thread_id.clone();
            move |state: &mut AppState, tx| {
                let mods = tx.mods();
                if mods.ctrl || mods.cmd {
                    state.toggle_selection(thread_id.clone());
                } else if mods.shift {
                    state.range_select(thread_id.clone());
                } else {
                    state.clear_selection();
                    state.remember_search();
                    state.select_thread(thread_id.clone(), tx);
                }
            }
        })
        .on_drop_files({
            let thread_id = thread_id.clone();
            move |state: &mut AppState, paths: &[std::path::PathBuf], tx: &mut Tx| {
                let thread_id = thread_id.clone();
                state.drop_on_row(paths, tx, |state, tx| state.select_thread(thread_id, tx));
            }
        })
        // T3: F2 on a focused row, or a double-click, renames the thread in place.
        .on_key({
            let thread_id = thread_id.clone();
            let pinned = thread.pin_index.is_some() && !state.settings.boring_sidebar;
            move |state: &mut AppState, event, tx| {
                if matches!(event.key, Key::Function(2))
                    && !(event.mods.ctrl || event.mods.cmd || event.mods.alt || event.mods.shift)
                    && state.rename.is_none()
                {
                    state.start_rename(thread_id.clone(), tx);
                    return true;
                }
                if pinned && let Some(up) = move_key(event) {
                    return state.move_pinned(Moved::Thread(&thread_id), up);
                }
                false
            }
        })
        .on_double_press_tx({
            let thread_id = thread_id.clone();
            move |state: &mut AppState, tx| {
                if state.rename.is_none() {
                    state.start_rename(thread_id.clone(), tx);
                }
            }
        })
        .on_secondary_press({
            let thread_id = thread_id.clone();
            move |state: &mut AppState, press: rune::PointerPress, tx: &mut Tx| {
                let thread_id = thread_id.clone();
                if state.is_selected(&thread_id) {
                    state.show_menu(
                        tx,
                        state.bulk_menu(),
                        press,
                        move |state: &mut AppState, picked, tx| state.bulk_pick(picked, tx),
                    );
                    return;
                }
                let Some(menu) = state
                    .summary_of(&thread_id)
                    .map(|summary| thread_popup_menu(state, summary))
                else {
                    return;
                };
                state.show_menu(tx, menu, press, move |state: &mut AppState, picked, tx| {
                    state.thread_menu_pick(thread_id.clone(), picked, tx)
                });
            }
        });
    // T3 drags any row but a working one: between Pinned, Active and Settled, or out of Snoozed.
    // With the boring sidebar a thread only drags onto another project's folder.
    let can_drag = if state.settings.boring_sidebar {
        summary.activity == ThreadActivity::Idle && crate::workspace_ui::can_move(summary)
    } else {
        !summary.thread.archived && thread.folder.is_none() && place != crate::shelf::Place::Working
    };
    if can_drag && thread.found.is_none() {
        let key = format!("thread-{thread_id}");
        surface = draggable(surface, state, &key, &thread_id, None, look);
    }
    if !picked {
        surface = surface.hover_fill(if unsent {
            side.draft[1]
        } else {
            side.row_hover
        });
    }
    // Receded working rows sit at 70% until hovered.
    if receded && !lit && (summary.activity == ThreadActivity::Running || waits) {
        surface = surface.opacity(0.7);
    }
    let surface = crate::compact::swipeable(surface, state, summary, side, kit);
    let Some(group) = &thread.group else {
        // T3's cards have 2 points of their own above and below, on top of the list's gap.
        let room = if card { 2.5 } else { 0.5 };
        return col().w_full().py(room).child(surface);
    };
    let radius = if group.last { kit.radius.md } else { 0.0 };
    col()
        .w_full()
        .py(1.0)
        .pl(20.0)
        .children(group.tint.map(|tint| {
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .corners([0.0, 0.0, radius, radius])
                .fill(tint)
        }))
        .child(
            row()
                .pin(Some(12.0), Some(0.0), None, Some(0.0))
                .child(crate::groups_ui::connector(group.last, group.active, look)),
        )
        .child(surface)
}

/// T3's controls in a row: no ground of their own, only the ink answers the pointer.
fn row_button(label: String, icon: &'static Icon, size: f32, kit: &Kit) -> El {
    row()
        .role("button")
        .label(label.clone())
        .help(label)
        .center_y()
        .radius(kit.radius.md)
        .focusable(true)
        .hover_group()
        .hover_motion(rune::Anim::INSTANT, rune::Anim::INSTANT)
        .child(glyph(icon, size, kit.c.text_muted).group_color(kit.c.text_base))
}

/// The line that says why a search found the row: "You:" or "Agent:" and the message's words,
/// or the field ("Branch:", "Project:") that holds them.
fn found_line(state: &AppState, thread: &SidebarThread, look: &Look) -> Option<El> {
    let kit = &look.kit;
    let found = thread.found.as_ref()?;
    let query = state.search.text.as_str();
    let (label, color, body) = match found {
        Found::Message(source, snippet) => {
            let (label, color) = crate::thread_find::source_label(*source, kit)?;
            (label, color, snippet.as_str())
        }
        Found::Hint(label, text) => (format!("{label}:"), look.side.muted, text.as_str()),
    };
    Some(crate::thread_find::excerpt(
        label,
        color,
        body,
        query,
        kit,
        look.side.muted,
        look.side.fg,
    ))
}

/// T3's draft row: the pen, the project, a Discard button on hover, and the prompt's first line.
fn draft_row(state: &AppState, draft: &DraftRow, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let project = &draft.project;
    let id = draft.key();
    let name = match &draft.group {
        Some(group) => format!("{} \u{b7} {}", project.name, group.name),
        None => project.name.clone(),
    };
    let hovered = state.hovered_draft.as_ref() == Some(&id);
    let discard = t!("Discard draft");
    let said = format!("{}, {}, {}", draft.preview, t!("Unsent draft"), name);
    let surface = col()
        .key(id.clone())
        .role("button")
        .label(said)
        .focusable(true)
        .w_full()
        .px(ROW_INSET)
        .py(INSET)
        .gap(2.0)
        .radius(kit.radius.md)
        .fill(if draft.active {
            side.row_active
        } else {
            side.draft[0]
        })
        .hover_fill(if draft.active {
            side.row_active
        } else {
            side.draft[1]
        })
        .on_hover_change({
            let id = id.clone();
            move |state: &mut AppState, on: bool, _: &mut Tx| {
                if on {
                    state.hovered_draft = Some(id.clone());
                } else if state.hovered_draft.as_ref() == Some(&id) {
                    state.hovered_draft = None;
                }
            }
        })
        .on_drop_files({
            let (project, group) = (project.id.clone(), draft.group.clone());
            move |state: &mut AppState, paths: &[std::path::PathBuf], tx: &mut Tx| {
                let (project, group) = (project.clone(), group.clone());
                state.drop_on_row(paths, tx, |state, _| {
                    state.extra.groups.next = group;
                    state.new_thread(project);
                });
            }
        })
        .on_press_tx({
            let (project, group) = (project.id.clone(), draft.group.clone());
            move |state: &mut AppState, _: &mut Tx| {
                state.clear_selection();
                state.extra.groups.next = group.clone();
                state.new_thread(project.clone());
            }
        })
        .child(
            row()
                .w_full()
                .h(20.0)
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::COMPOSE, 12.0, side.draft_pen))
                .child(project_chip(state, kit, project, 16.0))
                .child(
                    text(name.clone())
                        .font(kit.ty.small_medium)
                        .color(look.secondary_label)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .children(hovered.then(|| {
                    let memory = draft.memory_key();
                    row_button(discard.clone(), &icons::CLOSE, 12.0, kit)
                        .key(match &draft.group {
                            Some(group) => format!("draft-discard-{}-{}", project.id, group.id),
                            None => format!("draft-discard-{}", project.id),
                        })
                        .h(20.0)
                        .px(4.0)
                        .on_press(move |state: &mut AppState| state.discard_draft(&memory))
                })),
        )
        .child(
            text(draft.preview.clone())
                .font(kit.ty.ui_medium)
                .color(side.fg.alpha(0.9 * side.fg.a))
                .truncate(),
        );
    col().w_full().py(2.5).child(surface)
}

// ---- Boring-sidebar folders ----

/// T3's `SidebarProjectFolderHeader`: the project's icon and name, a dot for the most urgent
/// hidden thread, the count of hidden threads while closed, a chevron, and on hover (or focus)
/// "New thread in {project}".
fn folder_header(state: &AppState, head: &FolderHead, lit: bool, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let project = &head.project;
    let id = project.id.clone();
    let name = project.name.clone();
    // Read after the name, as T3's screen-reader-only suffix is.
    let suffix = match head.dot {
        Some(Dot::Attention) => t!(
            ", needs you",
            context = "project folder status, read after its name"
        ),
        Some(Dot::Failed) => t!(
            ", failed",
            context = "project folder status, read after its name"
        ),
        Some(Dot::Unread) => t!(
            ", done",
            context = "project folder status, read after its name"
        ),
        Some(Dot::Working) => t!(
            ", working",
            context = "project folder status, read after its name"
        ),
        None => String::new(),
    };
    let dot = head.dot.map(|dot| {
        let color = match dot {
            Dot::Attention => kit.c.warning.icon,
            Dot::Failed => kit.c.danger.icon,
            Dot::Unread => kit.c.success.icon,
            Dot::Working => kit.c.info.icon,
        };
        el().size(6.0, 6.0).radius(3.0).fill(color)
    });
    let pinned_scope = !project.archived_at.is_some();
    let menu = {
        use rune::PopupItem;
        let menu = rune::PopupMenu::new()
            .item(PopupItem::new("new-thread", t!("New thread")))
            .item(PopupItem::new("copy-path", t!("Copy path")));
        let menu = if !pinned_scope {
            menu
        } else if project.pinned_at.is_some() {
            menu.item(PopupItem::new("unpin", t!("Unpin project")))
        } else {
            menu.item(PopupItem::new("pin", t!("Pin project")))
        };
        menu.item(PopupItem::new("project-settings", t!("Project settings")))
    };
    let root = project.root.clone();
    let key = format!("folder-{id}");
    let mut header = row()
        .key(key.clone())
        .role("button")
        .label(format!("{name}{suffix}"))
        .expanded(!head.collapsed)
        .focusable(true)
        .w_full()
        .h(tap(FOLDER_HEIGHT))
        .px(ROW_INSET)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.lg)
        .hover(side.row_hover)
        .on_press_tx({
            let id = id.clone();
            let key = key.clone();
            move |state: &mut AppState, tx: &mut Tx| {
                state.toggle_folder(&id);
                // The header stays under the pointer while the list moves.
                tx.keep_on_screen(key.clone());
            }
        })
        .on_secondary_press({
            let id = id.clone();
            move |state: &mut AppState, press: rune::PointerPress, tx: &mut Tx| {
                let (id, root) = (id.clone(), root.clone());
                state.show_menu(
                    tx,
                    menu.clone(),
                    press,
                    move |state: &mut AppState, picked, tx| match picked {
                        Some("new-thread") => state.new_thread(id.clone()),
                        Some("copy-path") => tx.copy(root.clone()),
                        Some("pin" | "unpin") => state.toggle_project_pin(id.clone()),
                        Some("project-settings") => state.open_project_settings(id.clone()),
                        _ => {}
                    },
                );
            }
        })
        .child(crate::view::project_chip(state, kit, project, 16.0))
        .child(
            text(name.clone())
                .font(kit.ty.ui_medium)
                .color(side.fg.alpha(0.9 * side.fg.a))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(dot)
        // The count gives way to the new-thread button while the header is hovered.
        .children((head.collapsed && head.hidden > 0).then(|| {
            text(head.hidden.to_string())
                .font(kit.ty.small)
                .color(side.muted)
                .group_opacity(1.0, 0.0)
        }))
        .child(glyph(
            if head.collapsed {
                &icons::CHEVRON_RIGHT
            } else {
                &icons::CHEVRON_DOWN
            },
            12.0,
            side.muted,
        ));
    if lit {
        header = header
            .fill(side.row_hover)
            .border(1.0, kit.c.text_accent.alpha(0.7));
    }
    let top = if head.first { 0.0 } else { FOLDER_GAP };
    let new_thread = t!("New thread in {project}", project = name);
    col()
        .w_full()
        .pt(top)
        .hover_group()
        .child(header)
        // Over the count, left of the chevron.
        .child(
            row()
                .pin(None, Some(top), Some(24.0), Some(0.0))
                .center_y()
                .child(
                    el().key(format!("folder-new-{id}"))
                        .role("button")
                        .label(new_thread.clone())
                        .help(new_thread)
                        .size(tap(24.0), tap(24.0))
                        .center()
                        .radius(6.0)
                        .focusable(true)
                        .hover(side.row_hover)
                        .group_opacity(crate::layout::at_rest(), 1.0)
                        .on_press(move |state: &mut AppState| state.new_thread(id.clone()))
                        .child(glyph(&icons::PLUS, 14.0, side.muted)),
                ),
        )
}

/// T3's "Show N more" and "Show less" under a folder's threads.
fn more_row(project: &ProjectId, hidden: usize, look: &Look) -> El {
    let kit = &look.kit;
    let side = &look.side;
    let id = project.clone();
    let label = if hidden > 0 {
        t!(
            "{count, plural, one {Show {count} more} other {Show {count} more}}",
            count = hidden
        )
    } else {
        t!("Show less")
    };
    row()
        .key(format!("folder-more-{project}"))
        .role("button")
        .label(label.clone())
        .focusable(true)
        .w_full()
        .h(tap(FOLDER_ROW_HEIGHT))
        .px(ROW_INSET)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.md)
        .hover_group()
        .hover(side.row_hover)
        .on_press(move |state: &mut AppState| state.toggle_folder_show_all(&id))
        .child(glyph(
            if hidden > 0 {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_UP
            },
            16.0,
            side.muted,
        ))
        .child(
            text(label)
                .font(kit.ty.ui)
                .color(side.muted)
                .group_color(side.fg),
        )
}

impl AppState {
    /// T3's `SidebarFolderDrop`: dropped folders become projects, files are turned away.
    /// Files dropped on a thread's or draft's row open it and wait in its composer (T3's
    /// `handleFileDrop`); folders become projects wherever they land.
    fn drop_on_row(
        &mut self,
        paths: &[std::path::PathBuf],
        tx: &mut Tx,
        open: impl FnOnce(&mut AppState, &mut Tx),
    ) {
        self.sidebar_drop = false;
        self.platform.user_chose(paths);
        let (folders, files): (Vec<_>, Vec<_>) =
            paths.iter().cloned().partition(|p| self.platform.is_dir(p));
        if !folders.is_empty() {
            self.drop_on_sidebar(&folders);
        }
        if !files.is_empty() {
            open(self, tx);
            self.attach_paths(files);
        }
    }

    pub(crate) fn drop_on_sidebar(&mut self, paths: &[std::path::PathBuf]) {
        self.platform.user_chose(paths);
        #[cfg(not(target_arch = "wasm32"))]
        let paths = &self.without_folders_from_here(paths.to_vec());
        let (folders, files): (Vec<_>, Vec<_>) =
            paths.iter().partition(|p| self.platform.is_dir(p));
        for folder in folders {
            self.add_project_at(folder.clone());
        }
        if !files.is_empty() {
            self.toast(
                t!("Only folders can be added as projects"),
                Some(t!("Drop files on a thread to attach them.")),
                false,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    /// T3's "Discard draft": the project's unsent prompt is forgotten.
    pub(crate) fn discard_draft(&mut self, key: &str) {
        self.memory.set_draft(key, "");
        self.hovered_draft = None;
        if self.selected.is_none() && self.draft_key().as_deref() == Some(key) {
            self.cs_mut().fill("");
        }
    }

    fn repeat_search(&mut self, query: &str) {
        self.recent_hover = false;
        self.search.replace_text(query);
        self.recent_search = None;
        self.search_sidebar_messages();
    }

    /// The sidebar search's keys (T3's `handleThreadSearchKeyDown`): Up and Down walk the recent
    /// searches, Enter takes one or opens the first thread found, Escape clears the field.
    fn sidebar_search_key(&mut self, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
        let empty = self.search.text.trim().is_empty();
        let recent = self.memory.searches().len();
        match event.key {
            Key::Up | Key::Down if empty && recent > 0 => {
                let down = event.key == Key::Down;
                self.recent_search = Some(match self.recent_search {
                    None if down => 0,
                    None => recent - 1,
                    Some(i) if down => (i + 1) % recent,
                    Some(i) => (i + recent - 1) % recent,
                });
                true
            }
            Key::Enter => {
                if empty {
                    if let Some(query) = self
                        .recent_search
                        .and_then(|i| self.memory.searches().get(i).cloned())
                    {
                        self.repeat_search(&query);
                    }
                    return true;
                }
                self.remember_search();
                let first = self
                    .sidebar_hits
                    .borrow()
                    .iter()
                    .find_map(|(key, ..)| key.strip_prefix("thread-").map(ThreadId::from));
                if let Some(id) = first {
                    self.select_thread(id, tx);
                }
                true
            }
            Key::Escape if !empty => {
                self.remember_search();
                self.search.replace_text("");
                self.search_sidebar_messages();
                true
            }
            _ => false,
        }
    }

    fn remember_search(&mut self) {
        let query = self.search.text.trim().to_owned();
        self.memory.remember_search(&query);
    }

    /// Looks through messages for the words in the sidebar's search.
    pub(crate) fn search_sidebar_messages(&mut self) {
        let query = self.search.text.clone();
        let scope = self.scope();
        self.find_messages(&query, &scope);
    }

    /// Opens or closes a boring-sidebar folder; the choice is kept (T3's `projectExpandedById`).
    pub(crate) fn toggle_folder(&mut self, project: &ProjectId) {
        let key = project.to_string();
        if !self.settings.boring_sidebar_closed.remove(&key) {
            self.settings.boring_sidebar_closed.insert(key);
        }
        self.save_settings();
    }

    /// "Show more" and "Show less" on a folder.
    pub(crate) fn toggle_folder_show_all(&mut self, project: &ProjectId) {
        let key = project.to_string();
        if !self.folder_show_all.remove(&key) {
            self.folder_show_all.insert(key);
        }
    }

    /// "Project settings" on a folder: Settings → Projects scoped to the project.
    pub(crate) fn open_project_settings(&mut self, project: ProjectId) {
        self.open_settings();
        if let Some(index) = crate::settings_view::PAGES
            .iter()
            .position(|page| *page == "Projects")
        {
            self.settings_page = index;
        }
        self.set_settings_project(Some(project));
    }
}

#[cfg(test)]
#[path = "sidebar_list_tests.rs"]
mod list_tests;
#[cfg(test)]
#[path = "sidebar_row_tests.rs"]
mod row_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn at(heading: bool, last: bool) -> GroupHit {
        GroupHit {
            id: "g".into(),
            heading,
            last,
            span: (2, 5),
        }
    }

    #[test]
    fn a_drop_joins_stays_in_or_leaves_a_group_by_where_it_falls() {
        let land = |row: Option<&GroupHit>, upper, own| {
            resolve(&Hit::Active, row, upper, own, false)
                .expect("lands")
                .group
        };
        let (head, middle, last) = (at(true, false), at(false, false), at(false, true));
        let join = || GroupSlot::Join("g".into());
        // On the heading, or between two of its threads.
        assert_eq!(land(Some(&head), true, None), join());
        assert_eq!(land(Some(&head), false, Some("other")), join());
        assert_eq!(land(Some(&middle), false, None), join());
        assert_eq!(land(Some(&last), true, None), join());
        // Under its last thread is outside it, but a member stays in.
        assert_eq!(land(Some(&last), false, None), GroupSlot::Keep);
        assert_eq!(land(Some(&last), false, Some("other")), GroupSlot::Leave);
        assert_eq!(land(Some(&last), false, Some("g")), GroupSlot::Keep);
        assert_eq!(land(None, true, Some("g")), GroupSlot::Leave);
        assert_eq!(land(None, true, None), GroupSlot::Keep);
        // Settling keeps the group.
        let settled = resolve(&Hit::Settled, None, true, Some("g"), false).expect("lands");
        assert_eq!(settled.group, GroupSlot::Keep);
    }

    #[test]
    fn a_dragged_heading_lands_around_groups_and_only_in_pinned() {
        let place = |hit: Hit, row: Option<&GroupHit>, upper| {
            resolve(&hit, row, upper, Some("mine"), true).map(|l| l.drop)
        };
        let row = at(false, false);
        assert_eq!(
            place(Hit::PinnedRow(Some(3)), Some(&row), true),
            Some(Drop::Pinned(2))
        );
        assert_eq!(
            place(Hit::PinnedRow(Some(3)), Some(&row), false),
            Some(Drop::Pinned(5))
        );
        assert_eq!(
            place(Hit::PinnedRow(Some(6)), None, false),
            Some(Drop::Pinned(7))
        );
        assert_eq!(place(Hit::Active, None, true), None);
        assert_eq!(place(Hit::Settled, None, true), None);
        let own = GroupHit {
            id: "mine".into(),
            ..row
        };
        assert_eq!(place(Hit::PinnedRow(Some(2)), Some(&own), true), None);
    }

    #[test]
    fn a_thread_dropped_on_an_unpinned_member_pins_after_the_group() {
        let landing = resolve(
            &Hit::PinnedRow(None),
            Some(&at(false, false)),
            true,
            None,
            false,
        );
        assert_eq!(landing.expect("lands").drop, Drop::Pinned(5));
    }
}
