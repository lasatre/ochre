//! T3's "Lineage and side chats" block of the thread details card
//! (`ThreadRelationshipsControl.tsx`): the thread's parent, forks and subagents, and its side
//! chats, each a row that opens the thread.

use ochre_core::{Millis, Thread, ThreadActivity, ThreadId};
use ochre_i18n::{jsx, t};
use ochre_wire::ThreadSummary;
use ochre_wire::settings::SideThreadOpenTarget;
use rune::{El, PointerPress, PopupItem, PopupMenu, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::side_chat_ui::{OpenIntent, intent_of, lineage_heading, side_chats_heading};
use crate::view::glyph;

/// The tool approvals the open thread's tasks, subagents and side chats wait on. The host
/// holds them; the window asks while one of those threads has a pending request.
#[derive(Default)]
pub(crate) struct Family {
    thread: Option<ThreadId>,
    requests: Vec<(String, ochre_core::Request)>,
    /// The newest question asked; an older answer arriving late is dropped.
    asked: u64,
}

impl AppState {
    /// What the tasks, subagents and side chats under `thread` wait on, each with the title of
    /// the thread that asks.
    pub(crate) fn family_approvals(&self, thread: &ThreadId) -> &[(String, ochre_core::Request)] {
        match &self.family.thread {
            Some(asked) if asked == thread => &self.family.requests,
            _ => &[],
        }
    }

    /// Follows the open thread's family: asks the host while any thread under it has a request
    /// pending, and forgets the answer once none has.
    pub(crate) fn sync_family(&mut self) {
        let waiting = self.selected.clone().filter(|me| {
            let threads = self.threads.iter().chain(&self.archived);
            ochre_core::side_chat::descendants(threads.map(|s| &s.thread), me)
                .iter()
                .any(|t| {
                    self.summary_of(&t.id)
                        .is_some_and(|s| s.pending_requests > s.pending_questions)
                })
        });
        self.family.asked += 1;
        let Some(thread) = waiting else {
            self.family.thread = None;
            self.family.requests.clear();
            return;
        };
        let (client, asked) = (self.client.clone(), self.family.asked);
        self.spawn_message(async move {
            let requests = client.family_requests(&thread).await.unwrap_or_default();
            crate::app::Incoming::Family {
                thread,
                asked,
                requests,
            }
        });
    }

    pub(crate) fn family_arrived(
        &mut self,
        thread: ThreadId,
        asked: u64,
        requests: Vec<(String, ochre_core::Request)>,
    ) {
        if asked == self.family.asked {
            self.family.thread = Some(thread);
            self.family.requests = requests;
        }
    }
}

/// T3's `THREAD_LINEAGE_INITIAL_COUNT`.
const INITIAL_ROWS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The thread this one was forked, delegated or side-chatted from.
    Parent,
    Fork,
    Subagent,
    SideChat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Related {
    pub(crate) id: ThreadId,
    pub(crate) title: String,
    pub(crate) kind: Kind,
    pub(crate) activity: ThreadActivity,
    /// Whether the parent row is a subagent's.
    pub(crate) of_agent: bool,
    created_at: i64,
    /// When the agent worked, for a subagent row's elapsed label (filled from the turns).
    pub(crate) timing: Option<Timing>,
    /// The agent's last turn failed.
    pub(crate) failed: bool,
    /// A task the open thread delegated (it can be stopped from here).
    pub(crate) delegated: bool,
    /// On the parent row of a fork: whether the fork can merge back now (it has a finished turn).
    pub(crate) merge: Option<bool>,
}

/// When a child thread's work began and, once it stopped, ended (T3's `deriveSubagentElapsedMs`
/// inputs): an `end` of `None` is a child still working.
pub(crate) use ochre_wire::Timing;

/// The time `child`'s turns span: from the first start, to the last end unless a turn is open.
pub(crate) fn child_timing(state: &AppState, child: &ThreadId) -> Option<Timing> {
    state.summary_of(child)?.timing
}

/// Whether `child`'s last turn failed.
pub(crate) fn child_failed(state: &AppState, child: &ThreadId) -> bool {
    state.summary_of(child).is_some_and(|s| s.last_failed)
}

/// T3's `AgentElapsed` text: "12s", "2m 05s", "1h 05m"; `compact` is the lineage row's "12s",
/// "2m", "1.5h".
pub(crate) fn format_elapsed(millis: Millis, compact: bool) -> String {
    let seconds = (millis.max(0) / 1_000) as u64;
    let minutes = seconds / 60;
    if compact {
        return if seconds < 60 {
            t!(
                "{seconds}s",
                context = "elapsed time, seconds",
                seconds = seconds
            )
        } else if minutes < 60 {
            t!(
                "{minutes}m",
                context = "elapsed time, minutes",
                minutes = minutes
            )
        } else {
            let hours = if minutes >= 600 {
                (minutes / 60).to_string()
            } else {
                let tenths = minutes / 6;
                if tenths.is_multiple_of(10) {
                    (tenths / 10).to_string()
                } else {
                    format!("{}.{}", tenths / 10, tenths % 10)
                }
            };
            t!("{hours}h", context = "elapsed time, hours", hours = hours)
        };
    }
    if minutes == 0 {
        return t!(
            "{seconds}s",
            context = "elapsed time, seconds",
            seconds = seconds
        );
    }
    if minutes < 60 {
        return t!(
            "{minutes}m {seconds}s",
            context = "elapsed time, minutes and seconds",
            minutes = minutes,
            seconds = format!("{:02}", seconds % 60)
        );
    }
    t!(
        "{hours}h {minutes}m",
        context = "elapsed time, hours and minutes",
        hours = minutes / 60,
        minutes = format!("{:02}", minutes % 60)
    )
}

impl Related {
    /// What a click does, as T3's tooltip says.
    pub(crate) fn hint(&self) -> String {
        match (self.kind, self.of_agent) {
            (Kind::SideChat, _) => t!("Open side chat"),
            (Kind::Subagent, _) => t!("Open subagent"),
            (Kind::Fork, _) => t!("Open fork in this chat"),
            (Kind::Parent, true) => t!("Open parent agent in this chat"),
            (Kind::Parent, false) => t!("Open parent thread in this chat"),
        }
    }

    /// A finished subagent sits under "Previous agents".
    fn finished_agent(&self) -> bool {
        self.kind == Kind::Subagent && self.activity == ThreadActivity::Idle
    }
}

/// T3's `threadRelationshipStatusLabel`, for the states a thread of Ochre has.
pub(crate) fn status_label(activity: ThreadActivity) -> String {
    match activity {
        ThreadActivity::Running => t!("Running"),
        ThreadActivity::WaitingOnRequest => t!("Waiting"),
        ThreadActivity::Idle => t!("Idle"),
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Relations {
    /// The parent first, then forks, newest first.
    pub(crate) related: Vec<Related>,
    /// Subagents still working or waiting, newest first.
    pub(crate) active: Vec<Related>,
    /// Subagents that finished, newest first.
    pub(crate) previous: Vec<Related>,
    pub(crate) side_chats: Vec<Related>,
}

impl Relations {
    /// Subagents working now: the lineage heading's count.
    pub(crate) fn running_agents(&self) -> usize {
        self.active
            .iter()
            .filter(|r| r.activity == ThreadActivity::Running)
            .count()
    }

    pub(crate) fn running_side_chats(&self) -> usize {
        self.side_chats
            .iter()
            .filter(|r| r.activity == ThreadActivity::Running)
            .count()
    }

    pub(crate) fn lineage_shown(&self) -> bool {
        !(self.related.is_empty() && self.active.is_empty() && self.previous.is_empty())
    }
}

/// `thread`'s immediate relatives among `all` (T3's `immediateThreadRelationships`), without
/// archived children.
pub(crate) fn relations<'a>(
    thread: &Thread,
    all: impl IntoIterator<Item = &'a ThreadSummary>,
) -> Relations {
    let all: Vec<&ThreadSummary> = all.into_iter().collect();
    let mut out = Relations::default();
    let parent = thread
        .side_chat
        .as_ref()
        .map(|side| (side.parent_thread_id.clone(), false))
        .or_else(|| {
            thread
                .delegated_from
                .as_ref()
                .map(|d| (d.parent_thread_id.clone(), true))
        })
        .or_else(|| {
            thread
                .provider_subagent
                .as_ref()
                .map(|p| (p.parent_thread_id.clone(), true))
        })
        .or_else(|| thread.forked_from.clone().map(|id| (id, false)));
    if let Some((id, of_agent)) = parent
        && let Some(summary) = all.iter().find(|s| s.thread.id == id)
    {
        out.related.push(Related {
            id,
            title: summary.thread.title.clone(),
            kind: Kind::Parent,
            activity: summary.activity,
            of_agent,
            created_at: summary.thread.created_at,
            timing: None,
            failed: false,
            delegated: false,
            merge: None,
        });
    }
    let mut forks = Vec::new();
    for summary in all.iter().filter(|s| !s.thread.archived) {
        let child = &summary.thread;
        let kind = if child
            .side_chat
            .as_ref()
            .is_some_and(|s| s.parent_thread_id == thread.id)
        {
            Kind::SideChat
        } else if child.side_chat.is_some() {
            continue;
        } else if child
            .delegated_from
            .as_ref()
            .is_some_and(|d| d.parent_thread_id == thread.id)
            || child
                .provider_subagent
                .as_ref()
                .is_some_and(|p| p.parent_thread_id == thread.id)
        {
            Kind::Subagent
        } else if child.forked_from.as_ref() == Some(&thread.id)
            && child.delegated_from.is_none()
            && child.provider_subagent.is_none()
        {
            Kind::Fork
        } else {
            continue;
        };
        let related = Related {
            id: child.id.clone(),
            title: child.title.clone(),
            kind,
            activity: summary.activity,
            of_agent: false,
            created_at: child.created_at,
            timing: None,
            failed: false,
            delegated: child.delegated_from.is_some(),
            merge: None,
        };
        match kind {
            Kind::SideChat => out.side_chats.push(related),
            Kind::Fork => forks.push(related),
            _ if related.finished_agent() => out.previous.push(related),
            _ => out.active.push(related),
        }
    }
    let newest_first =
        |list: &mut Vec<Related>| list.sort_by_key(|r| std::cmp::Reverse(r.created_at));
    newest_first(&mut forks);
    newest_first(&mut out.active);
    newest_first(&mut out.previous);
    newest_first(&mut out.side_chats);
    out.related.extend(forks);
    out
}

/// The block: the Lineage section and the Side chats section, each as its item is shown;
/// `None` when neither has a row.
pub(crate) fn block(state: &AppState, thread: &Thread, kit: &Kit) -> Option<El> {
    let a = &state.settings.appearance;
    let mut relations = relations(thread, state.threads.iter().chain(&state.archived));
    for r in relations.active.iter_mut().chain(&mut relations.previous) {
        r.timing = child_timing(state, &r.id);
        r.failed = child_failed(state, &r.id);
    }
    let fork_parent = thread
        .forked_from
        .as_ref()
        .filter(|_| {
            thread.side_chat.is_none()
                && thread.delegated_from.is_none()
                && thread.provider_subagent.is_none()
        })
        .cloned();
    if let Some(parent) = &fork_parent
        && let Some(first) = relations.related.first_mut()
        && first.kind == Kind::Parent
        && &first.id == parent
    {
        first.merge = Some(
            state
                .summary_of(&thread.id)
                .is_some_and(|s| s.has_completed_turn),
        );
    }
    let now = crate::view::now_millis();
    let lineage = crate::details_items::visible(a, "lineage") && relations.lineage_shown();
    let side = crate::details_items::visible(a, "sideChats") && !relations.side_chats.is_empty();
    if !lineage && !side {
        return None;
    }
    let mut out = col().key("thread-details-relationships").w_full();
    if lineage {
        let mut section = section(
            kit,
            "thread-details-lineage",
            lineage_heading(relations.running_agents()),
            lineage_actions(
                state,
                thread,
                !(relations.active.is_empty() && relations.previous.is_empty()),
                kit,
            ),
        );
        let key = format!("lineage-more:{}", thread.id);
        let all = state.expanded.contains(&key);
        let shown = |list: &[Related]| {
            if all {
                list.len()
            } else {
                INITIAL_ROWS.min(list.len())
            }
        };
        let (related, active) = (shown(&relations.related), shown(&relations.active));
        for r in &relations.related[..related] {
            section = section.child(relation_row(r, now, kit));
        }
        for r in &relations.active[..active] {
            section = section.child(relation_row(r, now, kit));
        }
        let hidden = (relations.related.len() - related) + (relations.active.len() - active);
        if hidden > 0 {
            section = section.child(show_more(hidden, key, kit));
        }
        if !relations.previous.is_empty() {
            section = section.child(previous_agents(
                state,
                thread,
                &relations.previous,
                now,
                kit,
            ));
        }
        out = out.child(section);
    }
    if side {
        if lineage {
            out = out.child(el().w_full().h(1.0).my(4.0).fill(kit.c.border_muted));
        }
        let mut section = section(
            kit,
            "thread-details-side-chats",
            side_chats_heading(relations.running_side_chats()),
            None,
        );
        let key = format!("side-chats-more:{}", thread.id);
        let all = state.expanded.contains(&key);
        let count = if all {
            relations.side_chats.len()
        } else {
            INITIAL_ROWS.min(relations.side_chats.len())
        };
        for r in &relations.side_chats[..count] {
            section = section.child(relation_row(r, now, kit));
        }
        if relations.side_chats.len() > count {
            section = section.child(show_more(relations.side_chats.len() - count, key, kit));
        }
        out = out.child(section);
    }
    Some(out)
}

/// The open thread's subagents for the panel's Subagents tab, working ones first, each with
/// its timing and outcome filled in.
fn subagent_rows(state: &AppState) -> Vec<Related> {
    let Some(view) = &state.thread else {
        return Vec::new();
    };
    let relations = relations(
        &view.summary.thread,
        state.threads.iter().chain(&state.archived),
    );
    let mut rows: Vec<Related> = relations
        .active
        .into_iter()
        .chain(relations.previous)
        .collect();
    for r in &mut rows {
        r.timing = child_timing(state, &r.id);
        r.failed = child_failed(state, &r.id);
    }
    rows
}

impl AppState {
    /// Whether the open thread has subagents, which the Subagents surface lists.
    pub(crate) fn has_subagents(&self) -> bool {
        self.thread.as_ref().is_some_and(|view| {
            let relations = relations(
                &view.summary.thread,
                self.threads.iter().chain(&self.archived),
            );
            !(relations.active.is_empty() && relations.previous.is_empty())
        })
    }
}

/// T3's Subagents right-panel tab (`ThreadSubagentsPanel`): the thread's subagents, each a row
/// that opens it, and how many there are.
pub(crate) fn subagents_surface(state: &AppState, kit: &Kit) -> El {
    let rows = subagent_rows(state);
    if rows.is_empty() {
        return col()
            .key("subagents-panel")
            .w_full()
            .grow(1.0)
            .center()
            .gap(8.0)
            .padding(24.0)
            .child(glyph(&icons::SUBAGENT, 24.0, kit.c.icon_faint))
            .child(
                text(t!("No subagents yet"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            );
    }
    let now = crate::view::now_millis();
    let count = rows.len();
    col()
        .key("subagents-panel")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .padding(6.0)
                .gap(2.0)
                .scroll(rune::ScrollSpec::default())
                .children(rows.iter().map(|r| relation_row(r, now, kit))),
        )
        .child(
            row()
                .w_full()
                .px(10.0)
                .py(6.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted.alpha(0.6))
                .child(
                    text(t!(
                        "{count, plural, one {{count} subagent} other {{count} subagents}}",
                        count = count
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
        )
}

pub(crate) fn section(kit: &Kit, key: &'static str, heading: String, action: Option<El>) -> El {
    col().key(key).w_full().px(2.0).pt(4.0).pb(2.0).child(
        row()
            .w_full()
            .h(28.0)
            .px(10.0)
            .center_y()
            .child(
                text(heading)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .truncate(),
            )
            .children(action),
    )
}

/// What the Lineage heading offers: T3's button that shows the subagents in the right panel (or
/// closes it again) once there are subagents, and the "More thread actions" menu.
fn lineage_actions(state: &AppState, thread: &Thread, subagents: bool, kit: &Kit) -> Option<El> {
    let open =
        state.right_panel_open() && state.active_tab() == Some(&crate::files::Tab::Subagents);
    let label = if open {
        t!("Close right panel")
    } else {
        t!("Open subagents in panel")
    };
    let panel = subagents.then(|| {
        el().key("lineage-subagents")
            .role("button")
            .label(label.clone())
            .help(label)
            .expanded(open)
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                if open {
                    state.hide_right_panel();
                } else {
                    state.show_tab(crate::files::Tab::Subagents);
                }
            })
            .child(glyph(&icons::PANEL, 14.0, kit.c.icon_muted))
    });
    let more = state
        .has_live_session(&thread.id)
        .then(|| disconnect_menu(thread.id.clone(), kit));
    if panel.is_none() && more.is_none() {
        return None;
    }
    Some(row().gap(2.0).center_y().children(panel).children(more))
}

/// T3's "More thread actions" menu on the Lineage heading: Disconnect agent session.
fn disconnect_menu(id: ThreadId, kit: &Kit) -> El {
    let anchor = "lineage-more-actions";
    el().key(anchor)
        .role("button")
        .label(t!("More thread actions"))
        .help(t!("More thread actions"))
        .focusable(true)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let id = id.clone();
            state.show_menu(
                tx,
                PopupMenu::new().item(PopupItem::new(
                    "disconnect",
                    jsx!("Disconnect agent session"),
                )),
                anchor,
                move |state: &mut AppState, picked, _: &mut Tx| {
                    if picked == Some("disconnect") {
                        state.disconnect_session(id.clone());
                    }
                },
            );
        })
        .child(glyph(&icons::ELLIPSIS, 14.0, kit.c.icon_muted))
}

fn show_more(hidden: usize, key: String, kit: &Kit) -> El {
    row()
        .role("button")
        .label(t!("Show {count} more", count = hidden.min(12)))
        .focusable(true)
        .w_full()
        .h(tap(32.0))
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press(move |state: &mut AppState| {
            state.expanded.insert(key.clone());
        })
        .child(glyph(&icons::PLUS, 16.0, kit.c.text_muted))
        .child(
            text(t!("Show {count} more", count = hidden.min(12)))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
}

/// The collapsed "Previous agents" group.
fn previous_agents(
    state: &AppState,
    thread: &Thread,
    previous: &[Related],
    now: Millis,
    kit: &Kit,
) -> El {
    let key = format!("lineage-previous:{}", thread.id);
    let open = state.expanded.contains(&key);
    let toggle = key.clone();
    let mut group = col().w_full().child(
        row()
            .key(key)
            .role("button")
            .label(t!("Previous agents"))
            .expanded(open)
            .focusable(true)
            .w_full()
            .h(tap(32.0))
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .hover(kit.c.text_base.alpha(0.08))
            .on_press(move |state: &mut AppState| state.toggle_expanded(toggle.clone()))
            .child(glyph(&icons::SUBAGENT, 16.0, kit.c.text_muted))
            .child(
                text(t!("Previous agents"))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .truncate(),
            )
            .children((!open).then(|| {
                text(previous.len().to_string())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
            }))
            .child(glyph(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
                kit.c.text_muted,
            )),
    );
    if open {
        for r in previous {
            group = group.child(relation_row(r, now, kit));
        }
    }
    group
}

fn relation_icon(kind: Kind) -> &'static rune::Icon {
    match kind {
        Kind::Parent => &icons::CORNER_LEFT_UP,
        Kind::Fork => &icons::GIT_FORK,
        Kind::Subagent => &icons::SUBAGENT,
        Kind::SideChat => &icons::MESSAGES_SQUARE,
    }
}

/// One related thread: its mark with a status dot, the title, a hover arrow and the status.
fn relation_row(r: &Related, now: Millis, kit: &Kit) -> El {
    let dot = match r.activity {
        ThreadActivity::Running | ThreadActivity::WaitingOnRequest => kit.c.info.icon,
        ThreadActivity::Idle => kit.c.text_muted.alpha(0.45),
    };
    // T3 shows a subagent's elapsed time where the status would be, unless it failed.
    let elapsed = (r.kind == Kind::Subagent && !r.failed)
        .then(|| r.timing.map(|t| format_elapsed(t.elapsed(now), true)))
        .flatten();
    let status = if r.failed {
        t!("Failed")
    } else {
        status_label(r.activity)
    };
    let trailing = match elapsed {
        Some(elapsed) => text(elapsed)
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .key(format!("relation-elapsed-{}", r.id)),
        None => text(status.clone()).font(kit.ty.small).color(if r.failed {
            kit.c.danger.icon
        } else {
            kit.c.text_muted
        }),
    };
    let mark = el()
        .size(16.0, 16.0)
        .child(glyph(relation_icon(r.kind), 16.0, kit.c.text_muted))
        .child(
            el().absolute(12.0, 12.0)
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(dot)
                .border(2.0, kit.c.surface_float)
                .a11y_hidden(),
        );
    let (open, press_id, middle_id, menu_id) =
        (r.id.clone(), r.id.clone(), r.id.clone(), r.id.clone());
    // Side chats and subagents open beside the thread or in its place, as the click asks.
    let side = matches!(r.kind, Kind::SideChat | Kind::Subagent);
    let base = row()
        .key(format!("relation-{}", r.id))
        .role("button")
        .label(format!("{} {status}", r.title))
        .help(format!("{}\n{}", r.title, r.hint()))
        .focusable(true)
        .hover_group()
        .w_full()
        .h(tap(32.0))
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .child(mark)
        .child(
            text(r.title.clone())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base.alpha(0.85))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(
            glyph(&icons::ARROW_RIGHT, 12.0, kit.c.text_muted)
                .group_opacity(crate::layout::at_rest(), 1.0)
                .a11y_hidden(),
        )
        .child(trailing)
        .children(r.merge.map(|enabled| merge_button(r, enabled, kit)))
        .children(
            (r.kind == Kind::Subagent && r.delegated && r.activity != ThreadActivity::Idle)
                .then(|| stop_button(r, kit)),
        );
    if !side {
        return base.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.select_thread(open.clone(), tx)
        });
    }
    base.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
        let intent = intent_of(tx.mods().cmd, false);
        state.open_side_chat(press_id.clone(), intent, tx);
    })
    .on_middle_press(move |state: &mut AppState, tx: &mut Tx| {
        state.open_side_chat(middle_id.clone(), OpenIntent::Alternate, tx);
    })
    .on_secondary_press(
        move |state: &mut AppState, press: PointerPress, tx: &mut Tx| {
            side_menu(state, menu_id.clone(), press, tx);
        },
    )
}

/// T3's `ThreadChipHoverCard`: the title, project, branch and model of the thread a chip in a
/// sent message points at, under the chip while the pointer rests on it.
pub(crate) fn chip_card(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some((id, rect)) = &state.chip_hover else {
        return;
    };
    let Some(summary) = state
        .threads
        .iter()
        .chain(&state.archived)
        .find(|s| &s.thread.id == id)
    else {
        return;
    };
    let thread = &summary.thread;
    let project = state
        .projects
        .iter()
        .find(|p| p.id == thread.project_id)
        .map(|p| p.name.clone());
    let branch = thread
        .worktree
        .as_ref()
        .map(|w| w.branch.clone())
        .filter(|b| !b.is_empty());
    let model = thread
        .model
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| thread.provider.label().to_owned());
    let line = |icon: &'static rune::Icon, value: String| {
        row()
            .gap(8.0)
            .center_y()
            .child(glyph(icon, 12.0, kit.c.icon_muted))
            .child(
                text(value)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
    };
    overlays.push(
        col()
            .key("thread-chip-card")
            .absolute(rect[0], rect[1] + rect[3] + 6.0)
            .w(260.0)
            .padding(10.0)
            .gap(6.0)
            .radius(kit.radius.lg)
            .fill(kit.c.surface_float)
            .border(1.0, kit.c.border_muted)
            .child(
                text(crate::view::non_empty_title(summary))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            )
            .children(project.map(|p| line(&icons::FOLDER, p)))
            .children(branch.map(|b| line(&icons::GIT_BRANCH, b)))
            .child(line(&icons::SUBAGENT, model))
            .a11y_hidden(),
    );
}

/// T3's merge-back half of the parent row of a fork.
fn merge_button(r: &Related, enabled: bool, kit: &Kit) -> El {
    let (source_parent, label) = (
        r.id.clone(),
        t!(
            "Merge back to {parentTitle}",
            parentTitle = r.title.as_str()
        ),
    );
    let help = if enabled {
        t!(
            "Merge this conversation back into {parentTitle}",
            parentTitle = r.title.as_str()
        )
    } else {
        t!("Complete a run in this fork before merging it back")
    };
    el().key(format!("relation-merge-{}", r.id))
        .role("button")
        .label(label)
        .help(help)
        .focusable(true)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.md)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| {
            if enabled {
                state.merge_back_here(source_parent.clone());
            }
        })
        .child(glyph(&icons::GIT_MERGE, 14.0, kit.c.icon_muted))
}

/// T3's hover "Stop subagent" square on a working subagent's row.
fn stop_button(r: &Related, kit: &Kit) -> El {
    let (child, label) = (
        r.id.clone(),
        t!(
            "Stop subagent {threadTitle}",
            threadTitle = r.title.as_str()
        ),
    );
    el().key(format!("relation-stop-{}", r.id))
        .role("button")
        .label(label)
        .help(jsx!("Stop subagent"))
        .focusable(true)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| state.stop_subagent(child.clone()))
        .child(glyph(&icons::SQUARE, 12.0, kit.c.danger.icon))
}

/// T3's side thread menu: where to open it, outright.
fn side_menu(state: &mut AppState, id: ThreadId, press: PointerPress, tx: &mut Tx) {
    let menu = PopupMenu::new()
        .item(PopupItem::new("panel", t!("Open in side panel")))
        .item(PopupItem::new("main", t!("Open in main view")));
    state.show_menu(
        tx,
        menu,
        press,
        move |state: &mut AppState, picked, tx: &mut Tx| {
            let place = match picked {
                Some("panel") => SideThreadOpenTarget::Panel,
                Some("main") => SideThreadOpenTarget::Main,
                _ => return,
            };
            state.open_side_chat(id.clone(), OpenIntent::Place(place), tx);
        },
    );
}

impl AppState {
    /// "Merge back to ...": the open fork's work goes with its source thread's next message,
    /// then the source opens (T3's `mergeBack`).
    pub(crate) fn merge_back_here(&mut self, target: ThreadId) {
        let Some(source) = self.selected.clone() else {
            return;
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            match client.merge_back(&source, &target, None).await {
                Ok(()) => crate::app::Incoming::OpenThread(target),
                Err(error) => crate::app::Incoming::Toast {
                    title: t!("Could not merge back"),
                    description: Some(crate::client_calls::engine_text(&error)),
                },
            }
        });
    }

    /// The square on a working delegated task's row.
    pub(crate) fn stop_subagent(&mut self, child: ThreadId) {
        let Some(parent) = self.selected.clone() else {
            return;
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            match client.task_cancel(&parent, &child).await {
                Ok(_) => crate::app::Incoming::Done,
                Err(error) => crate::app::Incoming::Toast {
                    title: t!("Could not stop subagent"),
                    description: Some(crate::client_calls::engine_text(&error)),
                },
            }
        });
    }

    /// "Disconnect agent session".
    pub(crate) fn disconnect_session(&mut self, id: ThreadId) {
        self.session_let_go(&id);
        let client = self.client.clone();
        self.spawn_message(async move {
            match client.disconnect_session(&id).await {
                Ok(()) => crate::app::Incoming::Done,
                Err(error) => crate::app::Incoming::Toast {
                    title: t!("Could not disconnect agent session"),
                    description: Some(crate::client_calls::engine_text(&error)),
                },
            }
        });
    }

    /// Redraws once a second while a subagent of the open thread works, so its elapsed label
    /// counts (T3 ticks the text in place).
    pub(crate) fn subagent_elapsed_tick(&mut self, tx: &mut Tx) -> bool {
        let Some(open) = self.selected.clone() else {
            return false;
        };
        let working = self.threads.iter().any(|s| {
            s.activity != ThreadActivity::Idle
                && (crate::sidebar::parent_of(&s.thread).as_ref() == Some(&open)
                    || s.thread
                        .side_chat
                        .as_ref()
                        .is_some_and(|side| side.parent_thread_id == open))
        });
        if !working {
            return false;
        }
        let due = self.clock >= self.subagent_tick_at;
        crate::app::wake_every(self.clock, &mut self.subagent_tick_at, 1.0, tx);
        due
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::side_chat_ui::tests::fixture;

    pub(crate) fn summary(thread: Thread, activity: ThreadActivity) -> ThreadSummary {
        ThreadSummary {
            thread,
            activity,
            pending_requests: 0,
            pending_questions: 0,
            plan_ready: false,
            woke_at: None,
            unread: false,
            failed: false,
            latest_user_message_at: None,
            notice: Default::default(),
            timing: None,
            last_failed: false,
            has_completed_turn: false,
            has_user_message: false,
            child_status: None,
            fork_turn: None,
            diff_turn: None,
            last_reply: None,
            workspace_missing: None,
        }
    }

    #[test]
    fn elapsed_labels_read_as_t3s_agent_elapsed() {
        assert_eq!(format_elapsed(12_900, false), "12s");
        assert_eq!(format_elapsed(125_000, false), "2m 05s");
        assert_eq!(format_elapsed(3_900_000, false), "1h 05m");
        assert_eq!(format_elapsed(12_900, true), "12s");
        assert_eq!(format_elapsed(125_000, true), "2m");
        assert_eq!(format_elapsed(5_400_000, true), "1.5h");
        assert_eq!(format_elapsed(7_200_000, true), "2h");
        assert_eq!(format_elapsed(36_000_000, true), "10h");
        let working = Timing {
            start: 1_000,
            end: None,
        };
        assert_eq!(working.elapsed(13_000), 12_000);
        let done = Timing {
            start: 1_000,
            end: Some(4_000),
        };
        assert_eq!(done.elapsed(99_000), 3_000);
    }

    #[test]
    fn a_threads_relatives_are_grouped_as_t3_lists_them() {
        let mut parent = fixture("parent");
        parent.title = "Main work".into();
        let mut side_a = fixture("side-a");
        side_a.title = "Older".into();
        side_a.created_at = 10;
        side_a.side_chat = Some(crate::side_chat_ui::tests::side_of("parent"));
        let mut side_b = fixture("side-b");
        side_b.title = "Newer".into();
        side_b.created_at = 20;
        side_b.side_chat = Some(crate::side_chat_ui::tests::side_of("parent"));
        let mut other = fixture("other-side");
        other.side_chat = Some(crate::side_chat_ui::tests::side_of("elsewhere"));
        let mut fork = fixture("fork");
        fork.forked_from = Some(parent.id.clone());
        let mut working = fixture("working");
        working.delegated_from = Some(ochre_core::Delegation {
            parent_thread_id: parent.id.clone(),
            wake: true,
            delivered: false,
        });
        let mut done = fixture("done");
        done.provider_subagent = Some(ochre_core::ProviderSubagent {
            parent_thread_id: parent.id.clone(),
            tool_use_id: "t".into(),
            native_id: None,
        });
        let all = [
            summary(parent.clone(), ThreadActivity::Idle),
            summary(side_a, ThreadActivity::Idle),
            summary(side_b, ThreadActivity::Running),
            summary(other, ThreadActivity::Idle),
            summary(fork, ThreadActivity::Idle),
            summary(working, ThreadActivity::Running),
            summary(done, ThreadActivity::Idle),
        ];
        let found = relations(&parent, &all);
        let ids =
            |list: &[Related]| -> Vec<String> { list.iter().map(|r| r.id.to_string()).collect() };
        assert_eq!(ids(&found.side_chats), ["side-b", "side-a"]);
        assert_eq!(ids(&found.related), ["fork"]);
        assert_eq!(ids(&found.active), ["working"]);
        assert_eq!(ids(&found.previous), ["done"]);
        assert_eq!(found.running_side_chats(), 1);
        assert_eq!(found.running_agents(), 1);
        assert!(found.lineage_shown());
    }

    #[test]
    fn a_side_chat_lists_its_parent_and_hides_when_alone() {
        let parent = fixture("parent");
        let mut side = fixture("side");
        side.side_chat = Some(crate::side_chat_ui::tests::side_of("parent"));
        let all = [
            summary(parent, ThreadActivity::Idle),
            summary(side.clone(), ThreadActivity::Idle),
        ];
        let found = relations(&side, &all);
        assert_eq!(found.related.len(), 1);
        assert_eq!(found.related[0].kind, Kind::Parent);
        assert_eq!(found.related[0].hint(), "Open parent thread in this chat");
        assert!(found.side_chats.is_empty());
        let lone = fixture("lone");
        let found = relations(&lone, &[summary(lone.clone(), ThreadActivity::Idle)]);
        assert!(!found.lineage_shown() && found.side_chats.is_empty());
    }

    #[test]
    fn archived_children_are_left_out() {
        let parent = fixture("parent");
        let mut side = fixture("side");
        side.side_chat = Some(crate::side_chat_ui::tests::side_of("parent"));
        side.archived = true;
        let found = relations(
            &parent,
            &[
                summary(parent.clone(), ThreadActivity::Idle),
                summary(side, ThreadActivity::Idle),
            ],
        );
        assert!(found.side_chats.is_empty());
    }
}
