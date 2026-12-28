//! What the sidebar lists, top to bottom: the rows of each machine, merged into one list in T3's
//! order. A machine's part comes from its own state alone, so its groups, folders and pins never
//! mix with another's; parts are merged by the sort each section has anyway.
//!
//! With a paired machine the list is kept until something in it changes. A window with this
//! computer alone makes it for every frame, as it always has.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use ochre_core::{Millis, Project, ProjectId, ThreadId};
use ochre_i18n::t;
use ochre_wire::ThreadSummary;
use ochre_wire::search_fold::fold_search;
use ochre_wire::settings::ProjectSortOrder;
use ochre_wire::thread_groups::{Row, Section};

use crate::app::AppState;
use crate::groups_ui::Lists;
use crate::machines::Place;
use crate::owner::tag;
use crate::sidebar::{
    Found, GroupHead, InGroup, Marker, RowHit, SECTIONS, SectionKind, SidebarRow, draft_rows,
    folder_rows, hits, listed, listed_ancestor, order, parents_of_work, rests, sections,
};
use crate::view::now_millis;

/// A row and the machine it is of. Section headers and drag marks are of none, which reads as
/// this computer.
pub(crate) struct Placed {
    pub(crate) place: Place,
    pub(crate) key: String,
    pub(crate) row: Rc<SidebarRow>,
}

impl Placed {
    fn new(place: &Place, row: Rc<SidebarRow>) -> Self {
        Self {
            place: place.clone(),
            key: format!("{}{}", row.key(), tag(place)),
            row,
        }
    }
}

/// The whole list.
pub(crate) struct Merged {
    pub(crate) rows: Vec<Placed>,
    /// Where the shelves start that stand at the bottom of a short list.
    pub(crate) first_shelf: usize,
    pub(crate) hits: Rc<Vec<RowHit>>,
}

/// Where rows stand among another machine's of the same section: smaller comes first.
type Rank = (u8, u8, i64);

/// Rows that stay together: a thread, or a group's heading with its threads.
struct Run {
    rank: Rank,
    rows: Vec<Rc<SidebarRow>>,
}

/// One machine's rows.
#[derive(Default)]
pub(crate) struct Part {
    place: Place,
    drafts: Vec<Rc<SidebarRow>>,
    /// As [`SECTIONS`]; a closed one only has its count.
    shelves: [Vec<Run>; 5],
    counts: [usize; 5],
    /// The active threads of the boring sidebar.
    folders: Vec<Rc<SidebarRow>>,
    /// What a search found.
    found: Vec<Run>,
    archived: Vec<Run>,
    archived_count: usize,
}

/// All that decides a [`Part`]. What rows read as they are drawn is not in it.
#[derive(PartialEq)]
struct PartKey {
    lists: u64,
    drafts: u64,
    finds: u64,
    scope: Vec<ProjectId>,
    scoped: bool,
    query: String,
    /// The open thread, or the draft that is open.
    open: Option<ThreadId>,
    draft: Option<String>,
    groups: bool,
    boring: Option<bool>,
    working_shelf: bool,
    sort: ProjectSortOrder,
    closed: BTreeSet<String>,
    toggled: Vec<String>,
    show_all: BTreeSet<String>,
    expanded: [bool; 4],
    name: Option<String>,
}

struct MergeKey {
    parts: Vec<Rc<Part>>,
    dragging: bool,
    working_on_top: bool,
}

impl PartialEq for MergeKey {
    /// A part that changed is another one.
    fn eq(&self, other: &Self) -> bool {
        self.parts.len() == other.parts.len()
            && self
                .parts
                .iter()
                .zip(&other.parts)
                .all(|(a, b)| Rc::ptr_eq(a, b))
            && (self.dragging, self.working_on_top) == (other.dragging, other.working_on_top)
    }
}

struct KeptPart {
    key: PartKey,
    /// A snooze in it ends then, which moves the row.
    until: Millis,
    part: Rc<Part>,
}

/// The list as it was last made.
#[derive(Default)]
pub(crate) struct Kept {
    parts: HashMap<Place, KeptPart>,
    merged: Option<(MergeKey, Rc<Merged>)>,
    /// How often a part and the list were made, for the tests.
    pub(crate) made: (usize, usize),
}

const SHELF_KEYS: [&str; 4] = [
    "sidebar-working",
    "sidebar-snoozed",
    "sidebar-settled",
    "sidebar-archived",
];

/// The open thread as the list shows it: a subagent's or side chat's is the one it belongs to.
/// Only the machine in front has one.
pub(crate) fn open_thread(state: &AppState) -> Option<ThreadId> {
    let open = state.selected.clone().filter(|_| state.front)?;
    Some(listed_ancestor(state, open))
}

/// The states whose threads are listed: not those the filter hides, nor one with nothing to show.
pub(crate) fn shown(win: &AppState) -> Vec<&AppState> {
    win.places()
        .iter()
        .filter(|place| !win.place_hidden(place))
        .filter_map(|place| win.at(place))
        .filter(|state| !state.machine_blank())
        .collect()
}

/// The states that list something and the projects each is limited to, none for all of them.
/// Once any machine is limited to projects, the others list nothing.
pub(crate) fn listed_scopes(win: &AppState) -> Vec<(&AppState, Vec<ProjectId>)> {
    let scopes: Vec<_> = shown(win).into_iter().map(|s| (s, s.scope())).collect();
    let scoped = scopes.iter().any(|(_, scope)| !scope.is_empty());
    let mut scopes = scopes;
    scopes.retain(|(_, scope)| !scoped || !scope.is_empty());
    scopes
}

/// The list for `query` (folded; empty for none).
pub(crate) fn list(win: &AppState, query: &str) -> Rc<Merged> {
    let states = shown(win);
    let scoped = states.iter().any(|s| !s.scope().is_empty());
    let boring = win.settings.boring_sidebar;
    let dragging = win.drag.as_ref().is_some_and(|d| d.group.is_none()) && !boring;
    let Some(kept) = win.kept_list() else {
        let parts: Vec<Rc<Part>> = states
            .iter()
            .map(|state| Rc::new(part(state, win, query, scoped, false)))
            .collect();
        return Rc::new(merge(&parts, win, !query.is_empty(), dragging));
    };
    let now = now_millis();
    let mut kept = kept.borrow_mut();
    let mut parts = Vec::with_capacity(states.len());
    for state in states {
        let key = part_key(state, win, query, scoped);
        let same = kept
            .parts
            .get(&state.place)
            .filter(|k| now < k.until && k.key == key);
        let part = match same {
            Some(k) => k.part.clone(),
            None => {
                kept.made.0 += 1;
                let made = Rc::new(part(state, win, query, scoped, true));
                let until = state.next_snooze(now).unwrap_or(Millis::MAX);
                kept.parts.insert(
                    state.place.clone(),
                    KeptPart {
                        key,
                        until,
                        part: made.clone(),
                    },
                );
                made
            }
        };
        parts.push(part);
    }
    let key = MergeKey {
        parts,
        dragging,
        working_on_top: win.settings.working_on_top,
    };
    if let Some((old, merged)) = &kept.merged
        && *old == key
    {
        return merged.clone();
    }
    kept.made.1 += 1;
    kept.parts.retain(|place, _| win.at(place).is_some());
    let merged = Rc::new(merge(&key.parts, win, !query.is_empty(), dragging));
    kept.merged = Some((key, merged.clone()));
    merged
}

fn part_key(state: &AppState, win: &AppState, query: &str, scoped: bool) -> PartKey {
    let settings = &state.settings;
    PartKey {
        lists: state.lists_seq,
        drafts: state.memory.drafts_seq,
        finds: if query.is_empty() {
            0
        } else {
            state.finds_seq()
        },
        scope: state.scope(),
        scoped,
        query: query.to_owned(),
        open: open_thread(state),
        draft: open_draft(state),
        groups: state.client.thread_groups_enabled(),
        boring: settings
            .boring_sidebar
            .then_some(settings.boring_sidebar_multiline),
        working_shelf: settings.working_shelf,
        sort: settings.project_sort_order,
        closed: settings.boring_sidebar_closed.iter().cloned().collect(),
        toggled: settings.thread_groups_toggled.clone(),
        show_all: state.folder_show_all.clone(),
        expanded: SHELF_KEYS.map(|key| win.expanded.contains(key)),
        name: state.machine_name.clone(),
    }
}

/// The draft on screen, by the key its text is kept under.
pub(crate) fn open_draft(state: &AppState) -> Option<String> {
    (state.front && state.selected.is_none())
        .then(|| state.draft_key())
        .flatten()
}

fn part(state: &AppState, win: &AppState, query: &str, scoped: bool, kept: bool) -> Part {
    let now = now_millis();
    let mut out = Part {
        place: state.place.clone(),
        ..Part::default()
    };
    // An archived project's saved scope reads as every project.
    let scope = state.scope();
    let scope = scope.as_slice();
    if scoped && scope.is_empty() {
        return out;
    }
    let in_scope = |summary: &ThreadSummary| {
        (scope.is_empty() || scope.contains(&summary.thread.project_id)) && listed(summary)
    };
    let projects: HashMap<&ProjectId, &Project> =
        state.projects.iter().map(|p| (&p.id, p)).collect();
    let known = |s: &ThreadSummary| projects.get(&s.thread.project_id).map(|p| (*p).clone());
    let threads = state.threads.iter().filter(|s| in_scope(s));
    if query.is_empty() {
        let groups = Lists::new(state);
        let boring = state.settings.boring_sidebar;
        let open = open_thread(state);
        let visible = threads.filter(|s| projects.contains_key(&s.thread.project_id));
        let shelves = sections(state, &groups, visible, now);
        // Pinned rows count in the order of every pinned thread, also of those the project
        // filter hides.
        let pins: HashMap<ThreadId, usize> = state
            .pinned_shown()
            .into_iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        for (at, list) in shelves.iter().enumerate() {
            out.counts[at] = list.len();
            let section = SECTIONS[at];
            if section == Section::Active && boring {
                let active = list.iter().map(|s| (*s).clone()).collect();
                out.folders = shared(folder_rows(state, active, scope));
            } else if kind_of(section).is_none_or(|kind| win.expanded.contains(shelf_key(kind))) {
                out.shelves[at] = runs(&groups, section, list, open.as_ref(), &pins, &known);
            }
        }
        out.drafts = shared(draft_rows(state, scope));
    } else {
        out.found = found(state, win.search.text.trim(), query, scope, threads, &known);
    }
    let archived: Vec<Run> = state
        .archived
        .iter()
        .filter(|s| in_scope(s))
        .filter_map(|summary| {
            let project = known(summary)?;
            let hit = query.is_empty()
                || fold_search(&summary.thread.title).contains(query)
                || fold_search(&project.name).contains(query)
                || in_machine(state, query);
            hit.then(|| Run {
                rank: (0, 0, -summary.thread.updated_at),
                rows: vec![Rc::new(SidebarRow::slim(summary.clone(), project))],
            })
        })
        .collect();
    out.archived_count = archived.len();
    if win.expanded.contains(shelf_key(SectionKind::Archived)) {
        out.archived = archived;
    }
    finish(&mut out, state, kept);
    out
}

/// T3 finds a thread by its environment's name too.
fn in_machine(state: &AppState, query: &str) -> bool {
    let name = state.machine_name.as_deref().unwrap_or_default();
    fold_search(name).contains(query)
}

fn found<'a>(
    state: &AppState,
    typed: &str,
    query: &str,
    scope: &[ProjectId],
    threads: impl Iterator<Item = &'a ThreadSummary>,
    known: &impl Fn(&ThreadSummary) -> Option<Project>,
) -> Vec<Run> {
    let mut out = Vec::new();
    let mut listed_ids = BTreeSet::new();
    let run = |rank, summary: &ThreadSummary, project, found| {
        let mut row = SidebarRow::card(summary.clone(), project);
        if let SidebarRow::Thread(thread) = &mut row {
            thread.found = found;
        }
        Run {
            rank,
            rows: vec![Rc::new(row)],
        }
    };
    for summary in threads {
        let Some(project) = known(summary) else {
            continue;
        };
        let branch = summary.thread.worktree.as_ref().map(|w| w.branch.as_str());
        let in_title = fold_search(&summary.thread.title).contains(query);
        let in_branch = branch.is_some_and(|b| fold_search(b).contains(query));
        let in_project = fold_search(&project.name).contains(query);
        if !in_title && !in_branch && !in_project && !in_machine(state, query) {
            continue;
        }
        // A row whose title shows no match says why (T3's `SearchMatchHintLine`).
        let hint = (!in_title).then(|| match (branch, &state.machine_name) {
            (Some(branch), _) if in_branch => Found::Hint(t!("Branch"), branch.to_owned()),
            (_, Some(name)) if !in_project => Found::Hint(t!("Environment"), name.clone()),
            _ => Found::Hint(t!("Project"), project.name.clone()),
        });
        listed_ids.insert(summary.thread.id.clone());
        let rank = (0, 0, -summary.thread.updated_at);
        out.push(run(rank, summary, project, hint));
    }
    // Then the threads whose messages hold the words (T3's `threadContentResults`).
    let hits = state.message_hits(typed, scope).unwrap_or_default();
    for (index, hit) in hits.iter().enumerate() {
        let Some(snippet) = hit.snippet.clone() else {
            continue;
        };
        if listed_ids.contains(&hit.thread_id) {
            continue;
        }
        let summary = state.threads.iter().find(|s| {
            s.thread.id == hit.thread_id
                && listed(s)
                && (scope.is_empty() || scope.contains(&s.thread.project_id))
        });
        let Some((summary, project)) = summary.and_then(|s| Some((s, known(s)?))) else {
            continue;
        };
        let found = Some(Found::Message(hit.source, snippet));
        out.push(run((1, 0, index as i64), summary, project, found));
    }
    out
}

fn shared(rows: Vec<SidebarRow>) -> Vec<Rc<SidebarRow>> {
    rows.into_iter().map(Rc::new).collect()
}

/// A section's rows of one machine, in list order.
fn runs(
    groups: &Lists,
    section: Section,
    list: &[&ThreadSummary],
    open: Option<&ThreadId>,
    pins: &HashMap<ThreadId, usize>,
    known: &impl Fn(&ThreadSummary) -> Option<Project>,
) -> Vec<Run> {
    let slim = matches!(section, Section::Snoozed | Section::Settled);
    let groups_first = !matches!(section, Section::Pinned | Section::Settled);
    // Read for the headings only: a closed group's threads have no rows to rank it by.
    let mut heads: HashMap<&str, &ThreadSummary> = HashMap::new();
    for summary in list {
        if let Some(group) = &summary.thread.group {
            heads.entry(&group.id).or_insert(summary);
        }
    }
    let mut out: Vec<Run> = Vec::new();
    let mut under: Option<InGroup> = None;
    for row in groups.rows(section, list, open) {
        match row {
            Row::Heading(heading) => {
                under = Some(InGroup {
                    group: heading.group.clone(),
                    last: false,
                    active: heading.active,
                });
                let mut span = heading.threads.iter().filter_map(|id| pins.get(id));
                let first = span.next().copied().unwrap_or(0);
                let end = span.next_back().copied().unwrap_or(first) + 1;
                let head = heads.get(heading.group.id.as_str());
                let (_, second, third) = head.map_or((0, 0, 0), |s| rank(section, s));
                out.push(Run {
                    rank: (0, second, third),
                    rows: vec![Rc::new(SidebarRow::Group(Box::new(GroupHead {
                        heading: *heading,
                        span: (first, end),
                    })))],
                });
            }
            Row::Thread { summary, grouped } => {
                let Some(project) = known(summary) else {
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
                match out.last_mut().filter(|_| grouped) {
                    Some(run) => run.rows.push(Rc::new(row)),
                    None => {
                        let (_, second, third) = rank(section, summary);
                        out.push(Run {
                            rank: (u8::from(groups_first), second, third),
                            rows: vec![Rc::new(row)],
                        });
                    }
                }
            }
        }
    }
    // The last thread of a group ends its connector.
    for run in &mut out {
        if let Some(SidebarRow::Thread(thread)) = run.rows.last_mut().and_then(Rc::get_mut)
            && let Some(group) = &mut thread.group
        {
            group.last = true;
        }
    }
    out
}

/// The order [`crate::shelf::sort`] gives a section. The active and working threads keep the
/// host's, which is the last one used first.
fn rank(section: Section, summary: &ThreadSummary) -> Rank {
    let thread = &summary.thread;
    let shelf = &thread.shelf;
    match section {
        Section::Pinned => (0, u8::from(shelf.pin.is_none()), shelf.pin.unwrap_or(0)),
        Section::Active | Section::Working => (0, 0, -thread.updated_at),
        Section::Snoozed => {
            let until = shelf.snooze.as_ref().and_then(|s| s.until);
            (0, u8::from(until.is_none()), until.unwrap_or(0))
        }
        Section::Settled => (0, 0, -shelf.settled_at.unwrap_or(thread.updated_at)),
    }
}

/// What the rows say besides their thread.
fn finish(part: &mut Part, state: &AppState, kept: bool) {
    let working = parents_of_work(state);
    let runs = part
        .shelves
        .iter_mut()
        .chain([&mut part.found, &mut part.archived])
        .flatten()
        .flat_map(|run| &mut run.rows);
    for row in runs.chain(&mut part.folders) {
        let Some(SidebarRow::Thread(thread)) = Rc::get_mut(row) else {
            continue;
        };
        let summary = &thread.summary;
        thread.waits = rests(summary)
            || summary.activity == ochre_core::ThreadActivity::Idle
                && working.contains(&summary.thread.id);
        if !thread.slim && thread.folder != Some(false) {
            // A row kept over several frames looks for its changes as it is drawn.
            thread.meta = kept || state.latest_diff(&summary.thread.id).is_some();
        }
    }
}

fn kind_of(section: Section) -> Option<SectionKind> {
    match section {
        Section::Pinned | Section::Active => None,
        Section::Working => Some(SectionKind::Working),
        Section::Snoozed => Some(SectionKind::Snoozed),
        Section::Settled => Some(SectionKind::Settled),
    }
}

pub(crate) fn shelf_key(kind: SectionKind) -> &'static str {
    match kind {
        SectionKind::Working => SHELF_KEYS[0],
        SectionKind::Snoozed => SHELF_KEYS[1],
        SectionKind::Settled => SHELF_KEYS[2],
        SectionKind::Archived => SHELF_KEYS[3],
    }
}

/// Puts the runs of every machine in one order. Each machine keeps its own, whatever the ranks
/// say; on a tie the machine listed first goes first.
fn merge_runs<'a>(lists: impl Iterator<Item = (&'a Place, &'a Vec<Run>)>, out: &mut Vec<Placed>) {
    let mut heads: Vec<(&Place, &[Run])> = lists.map(|(place, runs)| (place, &runs[..])).collect();
    loop {
        let next = heads
            .iter_mut()
            .filter(|(_, runs)| !runs.is_empty())
            .min_by_key(|(_, runs)| runs[0].rank);
        let Some((place, runs)) = next else { return };
        out.extend(runs[0].rows.iter().map(|r| Placed::new(place, r.clone())));
        *runs = &runs[1..];
    }
}

fn merge(parts: &[Rc<Part>], win: &AppState, searching: bool, dragging: bool) -> Merged {
    let mut rows: Vec<Placed> = Vec::new();
    let own = |row: SidebarRow| Placed::new(&None, Rc::new(row));
    if searching {
        merge_runs(parts.iter().map(|p| (&p.place, &p.found)), &mut rows);
    } else {
        for at in order(win) {
            let shelf = || parts.iter().map(|p| (&p.place, &p.shelves[at]));
            match kind_of(SECTIONS[at]) {
                None if SECTIONS[at] == Section::Pinned => {
                    for part in parts {
                        let drafts = part.drafts.iter();
                        rows.extend(drafts.map(|r| Placed::new(&part.place, r.clone())));
                    }
                    rows.extend(dragging.then(|| own(SidebarRow::Marker(Marker::Pinned))));
                    merge_runs(shelf(), &mut rows);
                }
                None => {
                    rows.extend(dragging.then(|| own(SidebarRow::Marker(Marker::Active))));
                    let mut first = true;
                    for part in parts {
                        for row in &part.folders {
                            let row = match &**row {
                                // Only the first folder of the list has no room above it.
                                SidebarRow::Folder(head) if head.first && !first => {
                                    Rc::new(SidebarRow::Folder(Box::new(head.after_another())))
                                }
                                _ => row.clone(),
                            };
                            first = false;
                            rows.push(Placed::new(&part.place, row));
                        }
                    }
                    merge_runs(shelf(), &mut rows);
                }
                Some(kind) => {
                    let count = parts.iter().map(|p| p.counts[at]).sum();
                    if count > 0 {
                        rows.push(own(SidebarRow::Section { kind, count }));
                        merge_runs(shelf(), &mut rows);
                    }
                }
            }
        }
    }
    let count = parts.iter().map(|p| p.archived_count).sum();
    if count > 0 {
        let kind = SectionKind::Archived;
        rows.push(own(SidebarRow::Section { kind, count }));
        merge_runs(parts.iter().map(|p| (&p.place, &p.archived)), &mut rows);
    }
    let on_top = win.settings.working_on_top;
    // T3 docks the shelves at the bottom of the sidebar when the list is short.
    let first_shelf = rows
        .iter()
        .position(|r| match &*r.row {
            SidebarRow::Section { kind, .. } => !(on_top && matches!(kind, SectionKind::Working)),
            _ => false,
        })
        .unwrap_or(rows.len());
    let hits = Rc::new(hits(&rows, now_millis()));
    Merged {
        rows,
        first_shelf,
        hits,
    }
}

/// The threads as the sidebar lists them without a search: pinned, active and working, then the
/// Snoozed and Settled sections when open (T3's thread.previous / next and Ctrl+1..9).
pub(crate) fn thread_order(win: &AppState) -> Vec<(Place, ThreadId)> {
    list(win, "")
        .rows
        .iter()
        .filter_map(|placed| match &*placed.row {
            SidebarRow::Thread(t) if !t.summary.thread.archived => {
                Some((placed.place.clone(), t.summary.thread.id.clone()))
            }
            _ => None,
        })
        .collect()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "sidebar_merge_tests.rs"]
mod tests;
