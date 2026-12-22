//! T3's thread groups (`threadGroups.ts`, `spawnGroup.ts`, the orchestrator's
//! `thread.group.set`). There is no group row: each member carries a copy of its group, joined
//! by id, so a group spans projects and is gone with its last member. Pin, order and collapse
//! follow from the members and the client's own settings (`ochre_wire::thread_groups`).

use crate::decide::{check_icon, thread};
use crate::event::{CommandError, Decision, Event};
use crate::model::*;
use crate::state::State;
use serde::{Deserialize, Deserializer, Serialize};

/// The longest group name, in UTF-16 units as T3 counts them.
pub const GROUP_NAME_MAX: usize = 80;
const GROUP_ID_MAX: usize = 64;

/// The group a thread is in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadGroup {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
}

/// T3's `threadGroupName`: a typed name as one trimmed line within the limit, or `None` when
/// nothing is left.
pub fn group_name(raw: &str) -> Option<String> {
    let line = raw.replace(char::is_control, " ");
    let mut units = 0;
    let cut: String = line
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= GROUP_NAME_MAX
        })
        .collect();
    let name = cut.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

impl ThreadGroup {
    /// A new group. The id is new each time, so a thread taken out of a group never rejoins the
    /// threads it left there.
    pub fn new(name: &str) -> Self {
        let words = name.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: group_name(&words).unwrap_or_else(|| "Thread group".to_owned()),
            icon: None,
        }
    }

    fn checked(&self) -> Result<Self, CommandError> {
        let invalid = |m: &str| Err(CommandError::Invalid(m.to_owned()));
        if self.id.is_empty()
            || self.id.len() > GROUP_ID_MAX
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return invalid("A group id is 1 to 64 letters, digits, `-` or `_`.");
        }
        let name = self.name.trim();
        if name.is_empty()
            || name.encode_utf16().count() > GROUP_NAME_MAX
            || name.contains(char::is_control)
        {
            return invalid("A group name is one line of 1 to 80 characters.");
        }
        if let Some(icon) = &self.icon {
            if let ProjectIcon::Monogram { text, .. } = icon
                && text.chars().count() > 2
            {
                return invalid("Group monograms must contain at most two characters.");
            }
            check_icon(icon)
                .map_err(|_| CommandError::Invalid("That group icon is not valid.".into()))?;
        }
        Ok(Self {
            name: name.to_owned(),
            ..self.clone()
        })
    }
}

impl Thread {
    /// T3's `canShareGroup`: false for a thread that lists show under another thread or run.
    pub fn can_share_group(&self) -> bool {
        self.is_listed() && self.workflow.is_none()
    }
}

/// Tells `null` (in no group) from an absent field (not checked).
pub(crate) fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// `thread.group.set`: joins `group` or leaves (`None`). Refused when the thread is no longer
/// in `expected`.
pub(crate) fn set(
    state: &State,
    thread_id: &ThreadId,
    group: Option<&ThreadGroup>,
    expected: Option<&Option<ThreadGroup>>,
    now: Millis,
    d: &mut Decision,
) -> Result<(), CommandError> {
    let mut t = thread(state, thread_id)?.clone();
    let key = |g: Option<&ThreadGroup>| g.map(|g| (g.id.clone(), g.name.clone()));
    if let Some(expected) = expected
        && key(expected.as_ref()) != key(t.group.as_ref())
    {
        return Err(CommandError::Conflict(
            "The thread group changed. Review its membership and try again.".into(),
        ));
    }
    let group = group.map(ThreadGroup::checked).transpose()?;
    if t.group == group {
        return Ok(());
    }
    if let Some(group) = &group {
        sleep_with_group(state, &mut t, &group.id, None, now);
    }
    t.group = group;
    d.events.push(Event::ThreadUpserted { thread: t });
    Ok(())
}

/// A new name or icon for every member of a group, or no group at all. T3's client sends one
/// command per member it has loaded; here every member changes in one commit, archived ones too.
pub(crate) fn edit(
    state: &State,
    group_id: &str,
    group: Option<&ThreadGroup>,
    d: &mut Decision,
) -> Result<(), CommandError> {
    let group = group.map(ThreadGroup::checked).transpose()?;
    if group.as_ref().is_some_and(|g| g.id != group_id) {
        return Err(CommandError::Invalid(
            "Editing a group keeps its id.".into(),
        ));
    }
    let mut found = false;
    for t in state.threads.values() {
        if t.group.as_ref().is_none_or(|g| g.id != group_id) {
            continue;
        }
        found = true;
        if t.group != group {
            d.events.push(Event::ThreadUpserted {
                thread: Thread {
                    group: group.clone(),
                    ..t.clone()
                },
            });
        }
    }
    if found {
        Ok(())
    } else {
        Err(CommandError::NotFound(format!("thread group {group_id}")))
    }
}

/// T3's `groupSpawnedThread`: a thread an agent started joins its parent's group; an ungrouped
/// parent takes a new group named after it. T3 guards racing launches and undoes an empty group;
/// here both threads change in one command, so neither can happen.
pub(crate) fn join_spawned(
    state: &State,
    parent: &ThreadId,
    child: &ThreadId,
    now: Millis,
    d: &mut Decision,
) -> Result<(), CommandError> {
    let parent = thread(state, parent)?;
    let mut child = thread(state, child)?.clone();
    if !parent.can_share_group() || !child.can_share_group() || child.group.is_some() {
        return Ok(());
    }
    let group = group_of_or_new(parent, d);
    sleep_with_group(state, &mut child, &group.id, Some(parent), now);
    child.group = Some(group);
    d.events.push(Event::ThreadUpserted { thread: child });
    Ok(())
}

/// The thread's group, or a new one it joins.
pub(crate) fn group_of_or_new(t: &Thread, d: &mut Decision) -> ThreadGroup {
    t.group.clone().unwrap_or_else(|| {
        let group = ThreadGroup::new(&t.title);
        d.events.push(Event::ThreadUpserted {
            thread: Thread {
                group: Some(group.clone()),
                ..t.clone()
            },
        });
        group
    })
}

/// T3: a thread added to a group whose open threads are all snoozed is snoozed with them, until
/// the latest wake time. A thread that needs the user, failed, or has a message about to run
/// stays awake.
fn sleep_with_group(
    state: &State,
    t: &mut Thread,
    group_id: &str,
    also: Option<&Thread>,
    now: Millis,
) {
    let settles = |t: &Thread| t.archived || t.shelf.settled_at.is_some();
    if t.group.as_ref().is_some_and(|g| g.id == group_id)
        || settles(t)
        || t.shelf.pin.is_some()
        || t.shelf.sleeping(now)
    {
        return;
    }
    let mut wakes = Vec::new();
    for member in state
        .threads
        .values()
        .filter(|m| m.group.as_ref().is_some_and(|g| g.id == group_id))
        .chain(also.filter(|a| a.group.is_none()))
        .filter(|m| m.id != t.id && m.is_listed() && !settles(m))
    {
        if !member.shelf.sleeping(now) || crate::merge::raised_hand(state, member).is_some() {
            return;
        }
        wakes.push(member.shelf.snooze.as_ref().and_then(|s| s.until));
    }
    if wakes.is_empty() || needs_user(state, t) {
        return;
    }
    // Indefinitely is the latest wake time of all.
    let until = if wakes.contains(&None) {
        None
    } else {
        wakes.into_iter().flatten().max()
    };
    t.shelf = t.shelf.snoozed(until, now);
}

fn needs_user(state: &State, t: &Thread) -> bool {
    state.pending_requests(Some(&t.id)).next().is_some()
        || state
            .last_run(&t.id)
            .is_some_and(|turn| matches!(turn.status, TurnStatus::Failed { .. }))
        || state.turns_of(&t.id).any(|turn| {
            turn.status == TurnStatus::Queued
                && turn.notification.is_none()
                && turn.scheduled_task_id.is_none()
                && t.usage_limit.is_none()
        })
}
