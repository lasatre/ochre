//! What a thread list shows of T3's thread groups (`client-runtime/state/threadGroups.ts`,
//! `threadListLayout.ts` and the web `SidebarThreadGroup.tsx`). A group is only what its members
//! carry, so pin, order, count and status are derived here from the summaries a client already
//! holds; nothing is asked of the host.

use crate::dto::ThreadSummary;
use ochre_core::{Millis, ProjectIcon, ThreadActivity, ThreadGroup, ThreadId};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Pinned,
    Active,
    Working,
    Snoozed,
    Settled,
}

impl Section {
    pub fn name(self) -> &'static str {
        match self {
            Section::Pinned => "pinned",
            Section::Active => "active",
            Section::Working => "working",
            Section::Snoozed => "snoozed",
            Section::Settled => "settled",
        }
    }

    /// Snoozed and Settled hold threads set aside, so their groups start collapsed.
    fn starts_collapsed(self) -> bool {
        matches!(self, Section::Snoozed | Section::Settled)
    }

    /// Pinning brings snoozed and settled threads back, so those headings do not offer it.
    pub fn pinnable(self) -> bool {
        !self.starts_collapsed()
    }
}

fn group_id(s: &ThreadSummary) -> Option<&str> {
    s.thread.group.as_ref().map(|g| g.id.as_str())
}

/// Each group's icon: that of its first unarchived member that has one (a client that does not
/// know icons drops them from the members it writes).
pub fn icons<'a>(
    threads: impl IntoIterator<Item = &'a ThreadSummary>,
) -> HashMap<&'a str, &'a ProjectIcon> {
    let mut icons = HashMap::new();
    for s in threads {
        if let Some(g) = &s.thread.group
            && let Some(icon) = &g.icon
            && !s.thread.archived
        {
            icons.entry(g.id.as_str()).or_insert(icon);
        }
    }
    icons
}

/// Lists the members of each group together, where its first member stands. `groups_first`
/// (every section but Pinned and Settled) lists the groups before the threads in none.
pub fn adjacent<'a>(threads: Vec<&'a ThreadSummary>, groups_first: bool) -> Vec<&'a ThreadSummary> {
    let mut members: HashMap<&str, Vec<&'a ThreadSummary>> = HashMap::new();
    for s in &threads {
        if let Some(id) = group_id(s) {
            members.entry(id).or_default().push(s);
        }
    }
    if members.is_empty() {
        return threads;
    }
    let (mut grouped, mut loose) = (Vec::with_capacity(threads.len()), Vec::new());
    for s in threads {
        match group_id(s) {
            Some(id) => grouped.extend(members.remove(id).into_iter().flatten()),
            None if groups_first => loose.push(s),
            None => grouped.push(s),
        }
    }
    grouped.append(&mut loose);
    grouped
}

/// A pinned member keeps its whole group in Pinned: the group's active threads move there.
/// Snoozed and settled members stay in their sections.
pub fn place_pinned<'a>(pinned: &mut Vec<&'a ThreadSummary>, active: &mut Vec<&'a ThreadSummary>) {
    let groups: HashSet<&str> = pinned.iter().filter_map(|s| group_id(s)).collect();
    if groups.is_empty() {
        return;
    }
    let (join, stay) = std::mem::take(active)
        .into_iter()
        .partition(|s| group_id(s).is_some_and(|id| groups.contains(id)));
    *active = stay;
    pinned.extend::<Vec<_>>(join);
}

/// What a heading's "Unpin group" acts on: every unarchived pinned member, also those the list
/// hides, since any of them would bring the group back to Pinned. ("Pin group" acts on the
/// threads under the heading.)
pub fn unpin_targets<'a>(
    threads: impl IntoIterator<Item = &'a ThreadSummary>,
    group: &str,
) -> Vec<ThreadId> {
    threads
        .into_iter()
        .filter(|s| {
            !s.thread.archived && s.thread.shelf.pin.is_some() && group_id(s) == Some(group)
        })
        .map(|s| s.thread.id.clone())
        .collect()
}

/// The groups a thread can join, by name: one per id among the unarchived threads. A group whose
/// members have all settled is left out until one is reopened.
pub fn listed<'a>(threads: impl IntoIterator<Item = &'a ThreadSummary>) -> Vec<ThreadGroup> {
    let mut found: HashMap<&str, (&ThreadGroup, bool)> = HashMap::new();
    for s in threads {
        let Some(g) = s.thread.group.as_ref().filter(|_| !s.thread.archived) else {
            continue;
        };
        let open = s.thread.shelf.settled_at.is_none();
        found
            .entry(&g.id)
            .and_modify(|(kept, any_open)| {
                if kept.icon.is_none() && g.icon.is_some() {
                    *kept = g;
                }
                *any_open |= open;
            })
            .or_insert((g, open));
    }
    let mut groups: Vec<ThreadGroup> = found
        .into_values()
        .filter(|(_, open)| *open)
        .map(|(g, _)| g.clone())
        .collect();
    groups.sort_by_cached_key(|g| (g.name.to_lowercase(), g.id.clone()));
    groups
}

/// The key a group's toggle is saved under. Pinned and Active never list the same group at once,
/// so they share one and a pin keeps the group's state; the set-aside sections have their own.
fn collapse_key(section: Section, group: &str) -> String {
    if section.starts_collapsed() {
        format!("{}:{group}", section.name())
    } else {
        group.to_owned()
    }
}

/// `toggled` (`Settings::thread_groups_toggled`) holds the groups switched away from how their
/// section starts.
pub fn is_collapsed(section: Section, group: &str, toggled: &[String]) -> bool {
    toggled.contains(&collapse_key(section, group)) != section.starts_collapsed()
}

/// T3's cap on saved toggles; the oldest go first.
const MAX_TOGGLED: usize = 200;

pub fn toggle_collapsed(section: Section, group: &str, toggled: &mut Vec<String>) {
    let key = collapse_key(section, group);
    let before = toggled.len();
    toggled.retain(|k| *k != key);
    if toggled.len() == before {
        toggled.push(key);
        let extra = toggled.len().saturating_sub(MAX_TOGGLED);
        toggled.drain(..extra);
    }
}

/// What a collapsed group's heading shows in place of its count, most urgent first (T3's
/// `HEADING_STATUS_RANK`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroupStatus {
    Input,
    Approval,
    /// A side chat or subagent of the thread asks for something.
    Request,
    Limited,
    Failed,
    Working,
    /// Waiting on child threads or background work.
    Waiting,
    /// A turn finished since the user last looked.
    Done,
}

/// What a client knows of a thread besides its summary.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rolled {
    /// A side chat or subagent under it waits on the user.
    pub request: bool,
    /// Its own turn is over while child threads or background tasks still run.
    pub waiting: bool,
}

/// The status one member gives its group; `None` for a quiet one.
pub fn status_of(s: &ThreadSummary, rolled: Rolled) -> Option<GroupStatus> {
    match s.activity {
        ThreadActivity::WaitingOnRequest if s.pending_questions > 0 => Some(GroupStatus::Input),
        ThreadActivity::WaitingOnRequest => Some(GroupStatus::Approval),
        _ if rolled.request => Some(GroupStatus::Request),
        _ if s.thread.usage_limit.is_some() => Some(GroupStatus::Limited),
        ThreadActivity::Running => Some(GroupStatus::Working),
        ThreadActivity::Idle if s.failed && !s.plan_ready => Some(GroupStatus::Failed),
        ThreadActivity::Idle if rolled.waiting => Some(GroupStatus::Waiting),
        ThreadActivity::Idle if s.unread && !s.plan_ready => Some(GroupStatus::Done),
        ThreadActivity::Idle => None,
    }
}

/// The pull requests linked to any of the threads, each counted once (a fork keeps its
/// source's).
pub fn pull_request_count<'a>(threads: impl IntoIterator<Item = &'a ThreadSummary>) -> usize {
    threads
        .into_iter()
        .flat_map(|s| &s.thread.pull_requests)
        .map(|l| (l.host.to_lowercase(), l.repository.to_lowercase(), l.number))
        .collect::<HashSet<_>>()
        .len()
}

/// A group's heading in one section; a group with threads in two sections has one in each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub group: ThreadGroup,
    pub section: Section,
    /// The threads under it in list order, also while it is collapsed.
    pub threads: Vec<ThreadId>,
    /// The section shows only some of the group's threads, so counts read "3+".
    pub partial: bool,
    pub collapsed: bool,
    /// It holds the open thread.
    pub active: bool,
    /// Only while collapsed.
    pub status: Option<GroupStatus>,
    pub pull_requests: usize,
    /// In Snoozed, when every thread under it wakes at the same time: that time, `Some(None)`
    /// for indefinitely.
    pub shared_wake: Option<Option<Millis>>,
}

impl Heading {
    /// `group:<section>:<group id>`, a key for the row.
    pub fn key(&self) -> String {
        format!("group:{}:{}", self.section.name(), self.group.id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row<'a> {
    Heading(Box<Heading>),
    /// `grouped`: it lists under the heading before it.
    Thread {
        summary: &'a ThreadSummary,
        grouped: bool,
    },
}

/// What [`layout`] reads besides the section's threads.
pub struct Context<'a, F> {
    /// Every loaded thread, for the icons.
    pub icons: &'a HashMap<&'a str, &'a ProjectIcon>,
    /// `Settings::thread_groups_toggled`.
    pub toggled: &'a [String],
    pub open: Option<&'a ThreadId>,
    /// Groups with more threads in this section than `threads` holds (a paged Settled shelf).
    pub partial: &'a BTreeSet<String>,
    /// Asked only for the threads of collapsed groups.
    pub rolled: F,
}

/// One section's rows: `threads` in list order with each group's members together
/// ([`adjacent`]). A collapsed group lists only the open thread.
pub fn layout<'a, F: Fn(&ThreadSummary) -> Rolled>(
    section: Section,
    threads: &[&'a ThreadSummary],
    context: &Context<'_, F>,
) -> Vec<Row<'a>> {
    let mut rows = Vec::with_capacity(threads.len());
    for run in threads.chunk_by(|a, b| group_id(a).is_some() && group_id(a) == group_id(b)) {
        let Some(group) = &run[0].thread.group else {
            rows.extend(run.iter().map(|summary| Row::Thread {
                summary,
                grouped: false,
            }));
            continue;
        };
        let collapsed = is_collapsed(section, &group.id, context.toggled);
        let is_open = |s: &&&ThreadSummary| context.open == Some(&s.thread.id);
        let wake = |s: &ThreadSummary| s.thread.shelf.snooze.as_ref().map(|z| z.until);
        rows.push(Row::Heading(Box::new(Heading {
            group: ThreadGroup {
                icon: context
                    .icons
                    .get(group.id.as_str())
                    .map(|i| (*i).clone())
                    .or_else(|| group.icon.clone()),
                ..group.clone()
            },
            section,
            threads: run.iter().map(|s| s.thread.id.clone()).collect(),
            partial: context.partial.contains(&group.id),
            collapsed,
            active: run.iter().any(|s| is_open(&s)),
            status: collapsed
                .then(|| {
                    run.iter()
                        .filter_map(|s| status_of(s, (context.rolled)(s)))
                        .min()
                })
                .flatten(),
            pull_requests: pull_request_count(run.iter().copied()),
            shared_wake: (section == Section::Snoozed
                && run.iter().all(|s| wake(s) == wake(run[0])))
            .then(|| wake(run[0]))
            .flatten(),
        })));
        rows.extend(
            run.iter()
                .filter(|s| !collapsed || is_open(s))
                .map(|summary| Row::Thread {
                    summary,
                    grouped: true,
                }),
        );
    }
    rows
}
