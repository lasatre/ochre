//! What a thread's agent runs beside its turns, above the composer (T3's
//! `backgroundWorkNowItems` and `BackgroundWorkDetails.tsx`): background commands and monitors,
//! the provider's own subagents and delegated tasks, on one line with Details and Stop. Work
//! only the user can finish has a line of its own.

use std::collections::HashSet;

use ochre_core::{
    BackgroundKind, ItemId, ItemKind, Millis, ProviderKind, ThreadActivity, ThreadId,
};
use ochre_i18n::{jsx, t};
use ochre_wire::{ChildStatus, ThreadSummary, ThreadView};
use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, ScrollBar as _};

use crate::app::AppState;
use crate::command_label::command_display_text;
use crate::icons;
use crate::now_rows::inline_button;
use crate::output_box::{APPROVAL, output_box};
use crate::relationships_ui::format_elapsed;
use crate::side_chat_ui::{Need, intent_of, need_of};
use crate::view::{glyph, now_millis};

/// T3's `BACKGROUND_WORK_STOP_RETRY_AFTER_MS`, in seconds.
const STOP_AGAIN: f64 = 10.0;
/// T3's `max-h-96`.
const DETAILS: f32 = 384.0;
/// A label longer than this may be cut off, so Details is offered for it.
const LONG_LABEL: usize = 60;
/// More of a label than any window shows in one line.
const LINE_LABEL: usize = 400;

#[derive(Default)]
pub(crate) struct BackgroundWorkUi {
    /// The lines whose details are open.
    open: HashSet<(ThreadId, bool)>,
    stop: Option<Stopping>,
    tick: f64,
}

/// A Stop that was asked for: pending while any of its work is listed, and not forever.
struct Stopping {
    thread: ThreadId,
    work: Vec<String>,
    until: f64,
}

struct Work<'a> {
    id: String,
    kind: BackgroundKind,
    label: Option<String>,
    command: Option<String>,
    call: Option<String>,
    item: Option<ItemId>,
    child: Option<&'a ThreadSummary>,
    started: Option<Millis>,
    awaited: bool,
    needs_user: bool,
}

impl Work<'_> {
    /// T3's `backgroundWorkHoldsCompletion`: the agent goes on when it ends. A command may as
    /// well be a dev server, so it counts only when the agent said so.
    fn holds(&self) -> bool {
        self.awaited || matches!(self.kind, BackgroundKind::Subagent | BackgroundKind::Task)
    }

    fn name(&self) -> String {
        self.label.clone().unwrap_or_else(|| kind_name(self.kind))
    }

    /// Its label is the command itself.
    fn is_plain_command(&self) -> bool {
        self.command.is_some() && self.command == self.label
    }

    /// The child's latest words.
    fn activity(&self) -> Option<String> {
        let said = self.child?.last_reply.as_deref()?;
        let said = said.replace(['`', '*'], "");
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        (!said.is_empty()).then_some(said)
    }
}

/// A label as one line has it: a script without its line breaks, cut to `most` characters.
fn brief(label: &str, most: usize) -> String {
    let mut words = String::new();
    let mut left = most;
    for word in label.split_whitespace() {
        let length = word.chars().count() + usize::from(!words.is_empty());
        if length > left {
            if words.is_empty() {
                words.extend(word.chars().take(left));
            }
            words.push('\u{2026}');
            break;
        }
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
        left -= length;
    }
    words
}

fn kind_name(kind: BackgroundKind) -> String {
    match kind {
        BackgroundKind::Subagent => t!("subagent", context = "kind of background work"),
        BackgroundKind::Command => t!("command", context = "kind of background work"),
        BackgroundKind::Monitor => t!("monitor", context = "kind of background work"),
        BackgroundKind::Task => t!("background task", context = "kind of background work"),
    }
}

fn counted(kind: BackgroundKind, count: usize) -> String {
    match kind {
        BackgroundKind::Subagent => t!(
            "{count, plural, one {{count} subagent} other {{count} subagents}}",
            count = count
        ),
        BackgroundKind::Command => t!(
            "{count, plural, one {{count} command} other {{count} commands}}",
            count = count
        ),
        BackgroundKind::Monitor => t!(
            "{count, plural, one {{count} monitor} other {{count} monitors}}",
            count = count
        ),
        BackgroundKind::Task => t!(
            "{count, plural, one {{count} background task} other {{count} background tasks}}",
            count = count
        ),
    }
}

fn unnamed_title(kind: BackgroundKind, waiting: bool) -> String {
    match (kind, waiting) {
        (BackgroundKind::Subagent, true) => t!("Waiting on a subagent"),
        (BackgroundKind::Subagent, false) => t!("Running a subagent"),
        (BackgroundKind::Command, true) => t!("Waiting on a command"),
        (BackgroundKind::Command, false) => t!("Running a command"),
        (BackgroundKind::Monitor, true) => t!("Waiting on a monitor"),
        (BackgroundKind::Monitor, false) => t!("Running a monitor"),
        (BackgroundKind::Task, true) => t!("Waiting on a background task"),
        (BackgroundKind::Task, false) => t!("Running a background task"),
    }
}

/// T3's `joinWithAnd`.
fn join_with_and(mut parts: Vec<String>) -> String {
    let last = parts.pop().unwrap_or_default();
    let Some(before) = parts.pop() else {
        return last;
    };
    let items = parts.into_iter().rev().fold(before, |rest, first| {
        t!(
            "{first}, {rest}",
            context = "an item followed by the rest of a list",
            first = first.as_str(),
            rest = rest.as_str()
        )
    });
    t!(
        "{items} and {last}",
        items = items.as_str(),
        last = last.as_str()
    )
}

/// Whether the open turn only waits: the agent has ended it, and goes on when the work does.
pub(crate) fn only_waits(thread: &ThreadView) -> bool {
    crate::sidebar::rests(&thread.summary)
}

fn live_children<'a>(
    state: &'a AppState,
    parent: &'a ThreadId,
) -> impl Iterator<Item = &'a ThreadSummary> {
    state.threads.iter().filter(move |s| {
        let t = &s.thread;
        let delegated = t.delegated_from.as_ref().map(|d| &d.parent_thread_id);
        let native = t.provider_subagent.as_ref().map(|p| &p.parent_thread_id);
        delegated.or(native) == Some(parent)
            && (s.activity != ThreadActivity::Idle
                || s.child_status.is_some_and(ChildStatus::is_live))
    })
}

/// What goes on beside the thread's turns. While a turn runs, what that turn started is its own
/// work and not listed.
fn work_of<'a>(state: &'a AppState, thread: &'a ThreadView) -> Vec<Work<'a>> {
    let me = &thread.summary.thread;
    let busy = thread.summary.activity != ThreadActivity::Idle && !only_waits(thread);
    let open_turn = thread
        .turns
        .iter()
        .find(|t| busy && t.status.is_open() && !t.waiting)
        .map(|t| &t.id);
    // A child whose call is not on the timeline yet is the running turn's.
    let foreground = |child: &ThreadSummary| {
        let Some(turn) = open_turn else {
            return false;
        };
        let native = child.thread.provider_subagent.as_ref();
        thread
            .items
            .iter()
            .rev()
            .find(|i| match (&i.kind, native) {
                (ItemKind::ToolCall { call_id, .. }, Some(p)) => *call_id == p.tool_use_id,
                _ => crate::view::delegated_child(i).as_ref() == Some(&child.thread.id),
            })
            .is_none_or(|i| i.turn_id == *turn)
    };
    let children: Vec<&ThreadSummary> = live_children(state, &me.id).collect();
    let mut taken = HashSet::new();
    let mut all: Vec<Work> = Vec::new();
    for task in &me.track.background.tasks {
        let child = children.iter().copied().find(|c| {
            let native = c.thread.provider_subagent.as_ref();
            native.is_some_and(|p| task.call_id.as_ref() == Some(&p.tool_use_id))
        });
        taken.extend(child.map(|c| &c.thread.id));
        if open_turn.is_some() && task.turn_id.as_ref() == open_turn {
            continue;
        }
        let command = task.command.as_deref().map(command_display_text);
        let label = match (&task.label, task.kind) {
            (Some(label), BackgroundKind::Command | BackgroundKind::Monitor) => {
                Some(command_display_text(label))
            }
            (Some(label), _) => Some(crate::view::subagent_title(label)),
            (None, _) => command.clone(),
        };
        all.push(Work {
            id: task.id.clone(),
            kind: task.kind,
            label,
            command,
            call: task.call_id.clone(),
            item: None,
            child,
            started: Some(task.started_at),
            awaited: task.awaited,
            needs_user: task.needs_user,
        });
    }
    for child in children {
        if taken.contains(&child.thread.id) || foreground(child) {
            continue;
        }
        let title = crate::view::subagent_title(&child.thread.title);
        all.push(Work {
            id: child.thread.id.to_string(),
            kind: BackgroundKind::Subagent,
            label: Some(title).filter(|t| !t.is_empty()),
            command: None,
            call: None,
            item: None,
            child: Some(child),
            started: child.timing.map(|t| t.start),
            awaited: false,
            needs_user: false,
        });
    }
    // Codex says it in the command's own row.
    if me.provider == ProviderKind::Codex {
        for item in thread.items.iter().filter(|i| i.kind.runs_in_background()) {
            let ItemKind::ToolCall { input, .. } = &item.kind else {
                continue;
            };
            let command = input["command"].as_str().map(command_display_text);
            all.push(Work {
                id: item.id.to_string(),
                kind: BackgroundKind::Command,
                label: command.clone(),
                command,
                call: None,
                item: Some(item.id.clone()),
                child: None,
                started: Some(item.created_at),
                awaited: false,
                needs_user: false,
            });
        }
    }
    all.sort_by_key(|w| w.kind);
    all
}

impl AppState {
    /// The seconds beside the work count, and a Stop that got no answer can be pressed again.
    pub(crate) fn background_work_tick(&mut self, tx: &mut Tx) -> bool {
        let clock = self.clock;
        let mut changed = false;
        if let Some(stop) = &self.extra.background_work.stop {
            if clock >= stop.until {
                self.extra.background_work.stop = None;
                changed = true;
            } else {
                tx.wake_at(stop.until);
            }
        }
        let panes = self.side_chats.panes.values();
        let shown = self
            .thread
            .iter()
            .chain(panes.filter_map(|p| p.view.as_ref()));
        let counts = shown.into_iter().any(|view| {
            let me = &view.summary.thread;
            !me.track.background.tasks.is_empty()
                || live_children(self, &me.id).next().is_some()
                || (me.provider == ProviderKind::Codex
                    && view.items.iter().any(|i| i.kind.runs_in_background()))
        });
        if counts {
            let ui = &mut self.extra.background_work;
            changed |= clock >= ui.tick;
            crate::app::wake_every(clock, &mut ui.tick, 1.0, tx);
        }
        changed
    }

    fn stop_background_work(&mut self) {
        let Some(view) = self.view() else {
            return;
        };
        let stop = Stopping {
            thread: view.summary.thread.id.clone(),
            work: work_of(self, view).into_iter().map(|w| w.id).collect(),
            until: self.clock + STOP_AGAIN,
        };
        self.extra.background_work.stop = Some(stop);
        self.interrupt();
    }
}

/// The lines above the composer; the first is the one for the user.
pub(crate) fn banners(state: &AppState, kit: &Kit) -> [Option<El>; 2] {
    let Some(thread) = state.view() else {
        return [None, None];
    };
    let (user, background): (Vec<_>, Vec<_>) = work_of(state, thread)
        .into_iter()
        .partition(|w| w.needs_user);
    // One Stop ends all of it, so it is on one line only.
    let stop_with_user = background.is_empty();
    [
        line(state, thread, &user, true, stop_with_user, kit),
        line(state, thread, &background, false, true, kit),
    ]
}

/// The words before and after the label in `title`, which holds `\u{1}` in its place.
fn around(title: &str) -> (String, String) {
    let (before, after) = title.split_once('\u{1}').unwrap_or((title, ""));
    (before.to_owned(), after.to_owned())
}

fn line(
    state: &AppState,
    thread: &ThreadView,
    work: &[Work],
    for_user: bool,
    stops: bool,
    kit: &Kit,
) -> Option<El> {
    let first = work.first()?;
    let only = (work.len() == 1).then_some(first);
    let waiting = work.iter().any(Work::holds);
    let names = || {
        let names = work.iter().map(|w| brief(&w.name(), LONG_LABEL));
        names.collect::<Vec<_>>().join(", ")
    };
    let small = |s: String| text(s).font(kit.ty.small).color(kit.c.text_muted);
    let open_child = only.and_then(|w| w.child).map(|c| c.thread.id.clone());
    let (said, title) = match only {
        _ if for_user => {
            let title = jsx!("Waiting on you");
            (title.clone(), small(title))
        }
        Some(Work {
            label: Some(label), ..
        }) => {
            let label = &brief(label, LINE_LABEL);
            let title = |label: &str| {
                if waiting {
                    t!("Waiting \u{b7} {label}", label = label)
                } else {
                    t!("Running \u{b7} {label}", label = label)
                }
            };
            if first.is_plain_command() {
                let (before, after) = around(&title("\u{1}"));
                let parts = row()
                    .shrink()
                    .min_w(0.0)
                    .center_y()
                    .child(small(before))
                    .child(
                        text(label.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_muted)
                            .shrink()
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(small(after));
                (title(label), parts)
            } else {
                (title(label), small(title(label)))
            }
        }
        Some(w) => {
            let title = unnamed_title(w.kind, waiting);
            (title.clone(), small(title))
        }
        None => {
            let mut counts: Vec<(BackgroundKind, usize)> = Vec::new();
            for w in work {
                match counts.last_mut() {
                    Some((kind, count)) if *kind == w.kind => *count += 1,
                    _ => counts.push((w.kind, 1)),
                }
            }
            let groups = join_with_and(counts.into_iter().map(|(k, n)| counted(k, n)).collect());
            let title = if waiting {
                t!("Waiting on {groups}", groups = groups.as_str())
            } else {
                t!("Running {groups}", groups = groups.as_str())
            };
            (title.clone(), small(title))
        }
    };
    let newest = work
        .iter()
        .filter_map(|w| Some((w.child?.thread.updated_at, w, w.activity()?)))
        .max_by_key(|(at, ..)| *at);
    let description = match (only, newest) {
        _ if for_user => Some(names()),
        (Some(w), _) => w.activity(),
        (None, Some((_, w, said))) => Some(format!("{}: {said}", brief(&w.name(), LONG_LABEL))),
        (None, None) => Some(names()),
    };
    // The names give way to the counts; a phone has them under Details only.
    let counts = only.is_none() && !for_user;
    let description = description.filter(|_| !(counts && crate::layout::narrow()));
    let counts_fit = counts && description.is_some();
    let icon = if for_user {
        glyph(&icons::USER_EXCLAMATION, 14.0, kit.c.info.icon)
    } else if work.iter().all(|w| w.kind != BackgroundKind::Subagent) {
        glyph(&icons::TERMINAL, 14.0, kit.c.icon_muted)
    } else {
        glyph(&icons::CIRCLE_DASHED, 14.0, kit.c.icon_muted)
    };
    let me = &thread.summary.thread.id;
    let ui = &state.extra.background_work;
    let place = (me.clone(), for_user);
    let open = ui.open.contains(&place);
    let adds = work.len() > 1
        || first.child.is_some()
        || (first.command.is_some() && !first.is_plain_command())
        || first.name().chars().count() > LONG_LABEL
        || live_output(state, thread, first).is_some();
    let stopping = ui
        .stop
        .as_ref()
        .is_some_and(|s| s.thread == *me && work.iter().any(|w| s.work.contains(&w.id)));
    let key = if for_user {
        "user-action"
    } else {
        "background-work"
    };
    let title = if counts_fit {
        title
    } else {
        title.shrink().min_w(0.0)
    };
    let title = match open_child {
        Some(child) => el()
            .key(format!("{key}-open"))
            .role("button")
            .label(t!("Open {title}", title = first.name().as_str()))
            .focusable(true)
            .radius(kit.radius.sm)
            .shrink()
            .min_w(0.0)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_side_chat(child.clone(), intent_of(tx.mods().cmd, false), tx)
            })
            .child(title.truncate()),
        None if counts_fit || (first.is_plain_command() && only.is_some() && !for_user) => title,
        None => title.truncate(),
    };
    let line = row()
        .key(key)
        .role("status")
        .label(said)
        .w_full()
        .min_h(20.0)
        .px(4.0)
        .gap(6.0)
        .center_y()
        .child(icon)
        .child(title)
        .children(description.map(|d| {
            text(d)
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .shrink()
                .min_w(0.0)
                .truncate()
        }))
        .children(only.and_then(|w| w.started).map(|at| {
            small(format_elapsed(now_millis() - at, false))
                .key(format!("{key}-elapsed"))
                .ml(4.0)
        }))
        .children((adds || open).then(|| {
            let label = if open { jsx!("Hide") } else { jsx!("Details") };
            inline_button(
                kit,
                &format!("{key}-details"),
                label,
                false,
                move |state: &mut AppState, _| {
                    let open = &mut state.extra.background_work.open;
                    if !open.remove(&place) {
                        open.insert(place.clone());
                    }
                },
            )
            .expanded(open)
            .ml(4.0)
        }))
        .children(stops.then(|| {
            // Stop ends a running turn first, and the composer has that one.
            let live = thread.summary.activity != ThreadActivity::Idle && !only_waits(thread);
            let label = if stopping {
                jsx!("Stopping...")
            } else {
                jsx!("Stop", context = "verb, stops background work")
            };
            inline_button(
                kit,
                "stop-background-work",
                label,
                stopping || live || state.offline(),
                |state: &mut AppState, _| state.stop_background_work(),
            )
            .ml(4.0)
        }));
    Some(
        col()
            .key(format!("{key}-lines"))
            .w_full()
            .child(line)
            .children(open.then(|| details(state, thread, work, key, kit))),
    )
}

/// What a command has printed so far, where its agent streams it.
fn live_output<'a>(state: &'a AppState, thread: &ThreadView, work: &Work) -> Option<&'a str> {
    if state.live_output.is_empty() {
        return None;
    }
    let item = work.item.clone().or_else(|| {
        let call = work.call.as_ref()?;
        let of = |i: &&ochre_core::Item| matches!(&i.kind, ItemKind::ToolCall { call_id, .. } if call_id == call);
        thread.items.iter().rev().find(of).map(|i| i.id.clone())
    })?;
    let said = state.live_output.get(&item)?.text.as_str();
    (!said.trim().is_empty()).then_some(said)
}

fn details(state: &AppState, thread: &ThreadView, work: &[Work], key: &str, kit: &Kit) -> El {
    let (mut agents, other): (Vec<&Work>, Vec<&Work>) = work
        .iter()
        .partition(|w| w.kind == BackgroundKind::Subagent);
    let need = |w: &Work| w.child.and_then(need_of);
    agents.sort_by_key(|w| need(w).is_none());
    let status = |w: &Work, label: Option<String>| {
        let small = |s: String| text(s).font(kit.ty.small).color(kit.c.text_faint);
        row()
            .gap(8.0)
            .center_y()
            .children(label.map(small))
            .children(
                w.started
                    .map(|at| small(format_elapsed(now_millis() - at, false))),
            )
    };
    let agent_rows = agents.iter().map(|w| {
        let state_of = match need(w) {
            Some(need) => {
                let label = match need {
                    Need::Approval => jsx!("Open approval"),
                    Need::Input => jsx!("Open question"),
                };
                text(label).font(kit.ty.small).color(kit.c.info.fg)
            }
            None => {
                let label = match w.child.and_then(|c| c.child_status) {
                    Some(ChildStatus::Queued) => t!("Queued", context = "subagent status"),
                    Some(ChildStatus::Waiting) => t!("Waiting"),
                    _ => t!("Running"),
                };
                status(w, Some(label))
            }
        };
        let line = row()
            .key(format!("background-agent-{}", w.id))
            .w_full()
            .min_h(24.0)
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.sm)
            .child(
                text(w.name())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(state_of);
        match w.child.map(|c| c.thread.id.clone()) {
            Some(child) => line
                .role("button")
                .label(t!("Open {title}", title = w.name().as_str()))
                .focusable(true)
                .hover(kit.c.text_base.alpha(0.04))
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_side_chat(child.clone(), intent_of(tx.mods().cmd, false), tx)
                }),
            None => line,
        }
    });
    let other_rows = other.iter().map(|w| {
        let title = match (&w.label, &w.command) {
            (Some(label), _) if !w.is_plain_command() => label.clone(),
            (_, Some(_)) => t!("Command", context = "title of a background shell command"),
            _ => kind_name(w.kind),
        };
        let mut source = w.command.clone().unwrap_or_default();
        let output = live_output(state, thread, w);
        if let Some(output) = output {
            if !source.is_empty() {
                source.push_str("\n\n");
            }
            source.push_str(output);
        }
        col()
            .key(format!("background-task-{}", w.id))
            .w_full()
            .px(6.0)
            .py(2.0)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(title)
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_muted)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .wrap()
                            .wrap_anywhere(),
                    )
                    .child(status(
                        w,
                        w.holds()
                            .then(|| t!("Waiting", context = "status of background work")),
                    )),
            )
            .children((!source.is_empty()).then(|| {
                output_box(
                    &format!("background-{}", w.id),
                    &source,
                    APPROVAL,
                    output.is_some(),
                    kit,
                )
            }))
    });
    let headed = !agents.is_empty() && !other.is_empty();
    let rows = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .children(headed.then(|| {
            text(t!("Subagents"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_faint)
                .px(6.0)
        }))
        .children(agent_rows)
        .children(other_rows);
    let viewport = col()
        .key(format!("{key}-panel"))
        .role("region")
        .label(t!("Background work"))
        .w_full()
        .max_h(DETAILS)
        .scroll(ScrollSpec::default())
        .child(rows);
    row()
        .w_full()
        .pl(10.0)
        .pt(2.0)
        .pb(4.0)
        .gap(6.0)
        .child(el().w(1.0).fill(kit.c.border_base))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(crate::timeline_follow::inner(viewport).scroll_bar(kit)),
        )
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::view::tests::{item, turn};
    use ochre_core::*;
    use ochre_wire::{ChildStatus, Timing};
    use rune::Runtime;

    fn task(id: &str, kind: BackgroundKind, label: &str, command: Option<&str>) -> BackgroundTask {
        BackgroundTask {
            id: id.into(),
            kind,
            label: Some(label.into()),
            command: command.map(str::to_owned),
            call_id: None,
            turn_id: Some("turn-1".into()),
            started_at: crate::view::now_millis() - 65_000,
            awaited: false,
            needs_user: false,
        }
    }

    /// The thread "t1" at rest, with `tasks`, and "t2" and "t3" as threads of their own.
    fn window(tasks: Vec<BackgroundTask>, change: impl FnOnce(&mut AppState)) -> Runtime<AppState> {
        let mut state = crate::palette::tests::state_with_threads();
        let mut summary = state.threads[0].clone();
        summary.thread.track.background.tasks = tasks;
        state.selected = Some(summary.thread.id.clone());
        state.thread = Some(ochre_wire::ThreadView {
            summary,
            turns: vec![turn(TurnStatus::Completed)],
            items: vec![item(
                "said",
                2,
                ItemKind::AssistantText {
                    text: "Started them.".into(),
                },
            )],
            requests: Vec::new(),
        });
        change(&mut state);
        let mut ui = Runtime::new(
            state,
            crate::view::view,
            (1100.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        settle(&mut ui);
        ui
    }

    fn press(ui: &mut Runtime<AppState>, key: &str) {
        let ([x, y, w, h], _) = ui.presented(key).unwrap_or_else(|| panic!("{key}"));
        ui.pointer_down(x + w / 2.0, y + h / 2.0);
        ui.pointer_up(x + w / 2.0, y + h / 2.0);
    }

    fn settle(ui: &mut Runtime<AppState>) {
        for _ in 0..30 {
            ui.frame(1.0 / 60.0);
        }
    }

    /// Makes the thread at `at` a task "t1" delegated.
    fn delegated(state: &mut AppState, at: usize, status: ChildStatus) {
        let child = &mut state.threads[at];
        child.thread.delegated_from = Some(Delegation {
            parent_thread_id: "t1".into(),
            wake: true,
            delivered: false,
        });
        child.child_status = Some(status);
        child.activity = match status {
            ChildStatus::Waiting => ThreadActivity::WaitingOnRequest,
            ChildStatus::Queued | ChildStatus::Running => ThreadActivity::Running,
            _ => ThreadActivity::Idle,
        };
        child.timing = Some(Timing {
            start: crate::view::now_millis() - 12_000,
            end: None,
        });
    }

    fn said(ui: &Runtime<AppState>, key: &str) -> Option<String> {
        ui.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label.clone())
    }

    fn rest_open_turn(state: &mut AppState, turn_over: bool) {
        let view = state.thread.as_mut().expect("open");
        view.summary.activity = ThreadActivity::Running;
        view.summary.thread.track.background.turn_over = turn_over;
        view.turns[0].status = TurnStatus::Running;
        view.turns[0].ended_at = None;
    }

    #[test]
    fn a_command_left_running_shows_with_its_time_and_a_stop() {
        let tests = task(
            "b1",
            BackgroundKind::Command,
            "Run the tests",
            Some("cargo test"),
        );
        let ui = window(vec![tests.clone()], |_| {});
        assert_eq!(
            said(&ui, "background-work").as_deref(),
            Some("Running \u{b7} Run the tests")
        );
        for key in [
            "background-work-elapsed",
            "background-work-details",
            "stop-background-work",
        ] {
            assert!(ui.presented(key).is_some(), "{key}");
        }
        // One the agent waits on is waited for, also while its turn is held open for it.
        let awaited = BackgroundTask {
            awaited: true,
            ..tests.clone()
        };
        let ui = window(vec![awaited.clone()], |state| rest_open_turn(state, true));
        assert_eq!(
            said(&ui, "background-work").as_deref(),
            Some("Waiting \u{b7} Run the tests")
        );
        // The work of a turn that still runs is that turn's.
        let ui = window(vec![awaited], |state| rest_open_turn(state, false));
        assert_eq!(said(&ui, "background-work"), None);
        let ui = window(vec![], |_| {});
        assert_eq!(said(&ui, "background-work"), None);
    }

    #[test]
    fn delegated_tasks_show_until_they_end_and_open_from_the_line() {
        let mut ui = window(vec![], |state| delegated(state, 1, ChildStatus::Running));
        assert_eq!(
            said(&ui, "background-work").as_deref(),
            Some("Waiting \u{b7} New thread settings")
        );
        assert!(ui.presented("background-work-elapsed").is_some());
        ui.update(|state, _| delegated(state, 1, ChildStatus::Completed));
        settle(&mut ui);
        assert_eq!(said(&ui, "background-work"), None);
        ui.update(|state, _| delegated(state, 1, ChildStatus::Failed));
        settle(&mut ui);
        assert_eq!(said(&ui, "background-work"), None);

        ui.update(|state, _| delegated(state, 1, ChildStatus::Running));
        settle(&mut ui);
        press(&mut ui, "background-work-open");
        settle(&mut ui);
        ui.update(|state, _| {
            let child = ThreadId::from("t2");
            assert!(
                state.selected.as_ref() == Some(&child)
                    || state.side_chats.panes.contains_key(&child)
            );
        });
    }

    #[test]
    fn tasks_and_children_share_a_line_and_details_say_what_each_does() {
        let mut ui = window(
            vec![
                task(
                    "b1",
                    BackgroundKind::Command,
                    "Run the tests",
                    Some("cargo test"),
                ),
                task(
                    "m1",
                    BackgroundKind::Monitor,
                    "Watch the log",
                    Some("tail -f app.log"),
                ),
            ],
            |state| {
                delegated(state, 1, ChildStatus::Running);
                delegated(state, 2, ChildStatus::Waiting);
                state.threads[2].pending_requests = 1;
            },
        );
        assert_eq!(
            said(&ui, "background-work").as_deref(),
            Some("Waiting on 2 subagents, 1 command and 1 monitor")
        );
        // The one that asks has its own line too.
        assert!(ui.presented("side-chat-waiting").is_some());
        assert!(ui.presented("background-work-panel").is_none());
        press(&mut ui, "background-work-details");
        settle(&mut ui);
        let top = |key: &str| ui.presented(key).unwrap_or_else(|| panic!("{key}")).0[1];
        assert!(top("background-agent-t3") < top("background-agent-t2"));
        assert!(top("background-agent-t2") < top("background-task-b1"));
        assert!(top("background-task-b1") < top("background-task-m1"));
        press(&mut ui, "background-work-details");
        settle(&mut ui);
        assert!(ui.presented("background-work-panel").is_none());
    }

    #[test]
    fn a_script_takes_one_line() {
        let script = "cat > run.sh <<'E'\nset -e\ncargo test --workspace\nE\nbash run.sh && echo it is done, all of it";
        let command = |id: &str| task(id, BackgroundKind::Command, script, Some(script));
        for tasks in [vec![command("b1")], vec![command("b1"), command("b2")]] {
            let ui = window(tasks, |_| {});
            let [_, _, _, height] = ui.presented("background-work").expect("shown").0;
            assert!(height < 32.0, "{height}");
        }
        assert_eq!(
            super::brief(script, super::LONG_LABEL),
            "cat > run.sh <<'E' set -e cargo test --workspace E bash\u{2026}"
        );
        assert_eq!(
            super::brief("Run the\n tests", super::LONG_LABEL),
            "Run the tests"
        );
        assert_eq!(super::brief("abcdef", 3), "abc\u{2026}");
    }

    #[test]
    fn long_names_of_waiting_children_stop_before_the_link() {
        let ui = window(Vec::new(), |state| {
            for at in [1, 2] {
                delegated(state, at, ChildStatus::Waiting);
                state.threads[at].pending_requests = 1;
                state.threads[at].thread.title = "Choose a storage format ".repeat(6);
            }
        });
        let link = ui.presented("side-waiting-open").expect("shown").0;
        for name in ["side-waiting-t2", "side-waiting-t3"] {
            let [x, _, w, _] = ui.presented(name).expect("shown").0;
            assert!(w > 0.0 && x + w <= link[0], "{name}: {x} + {w}, {link:?}");
        }
    }

    #[test]
    fn work_only_the_user_can_finish_has_its_own_line_and_there_is_one_stop() {
        let sign_in = BackgroundTask {
            awaited: true,
            needs_user: true,
            ..task(
                "s1",
                BackgroundKind::Command,
                "Sign in to the registry",
                None,
            )
        };
        let ui = window(vec![sign_in.clone()], |_| {});
        assert_eq!(said(&ui, "user-action").as_deref(), Some("Waiting on you"));
        assert_eq!(said(&ui, "background-work"), None);
        assert!(ui.presented("stop-background-work").is_some());
        let server = task(
            "d1",
            BackgroundKind::Command,
            "npm run dev",
            Some("npm run dev"),
        );
        let ui = window(vec![sign_in, server], |_| {});
        assert!(said(&ui, "user-action").is_some());
        assert_eq!(
            said(&ui, "background-work").as_deref(),
            Some("Running \u{b7} npm run dev")
        );
        let stops = ui.elements();
        let stops = stops
            .iter()
            .filter(|e| e.key.as_deref() == Some("stop-background-work"));
        assert_eq!(stops.count(), 1);
    }
}
