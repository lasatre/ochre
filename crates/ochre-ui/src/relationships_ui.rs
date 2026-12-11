//! T3's "Lineage and side chats" block of the thread details card
//! (`ThreadRelationshipsControl.tsx`): the thread's parent, forks and subagents, and its side
//! chats, each a row that opens the thread.

use ochre_core::{Thread, ThreadActivity, ThreadId};
use ochre_engine::ThreadSummary;
use ochre_engine::settings::SideThreadOpenTarget;
use ochre_i18n::t;
use rune::{El, PointerPress, PopupItem, PopupMenu, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::side_chat_ui::{OpenIntent, intent_of, lineage_heading, side_chats_heading};
use crate::view::glyph;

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
    let relations = relations(thread, state.threads.iter().chain(&state.archived));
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
            section = section.child(relation_row(r, kit));
        }
        for r in &relations.active[..active] {
            section = section.child(relation_row(r, kit));
        }
        let hidden = (relations.related.len() - related) + (relations.active.len() - active);
        if hidden > 0 {
            section = section.child(show_more(hidden, key, kit));
        }
        if !relations.previous.is_empty() {
            section = section.child(previous_agents(state, thread, &relations.previous, kit));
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
        );
        let key = format!("side-chats-more:{}", thread.id);
        let all = state.expanded.contains(&key);
        let count = if all {
            relations.side_chats.len()
        } else {
            INITIAL_ROWS.min(relations.side_chats.len())
        };
        for r in &relations.side_chats[..count] {
            section = section.child(relation_row(r, kit));
        }
        if relations.side_chats.len() > count {
            section = section.child(show_more(relations.side_chats.len() - count, key, kit));
        }
        out = out.child(section);
    }
    Some(out)
}

pub(crate) fn section(kit: &Kit, key: &'static str, heading: String) -> El {
    col().key(key).w_full().px(2.0).pt(4.0).pb(2.0).child(
        row().w_full().h(28.0).px(10.0).center_y().child(
            text(heading)
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .truncate(),
        ),
    )
}

fn show_more(hidden: usize, key: String, kit: &Kit) -> El {
    row()
        .role("button")
        .label(t!("Show {count} more", count = hidden.min(12)))
        .focusable(true)
        .w_full()
        .h(32.0)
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
fn previous_agents(state: &AppState, thread: &Thread, previous: &[Related], kit: &Kit) -> El {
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
            .h(32.0)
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
            group = group.child(relation_row(r, kit));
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
fn relation_row(r: &Related, kit: &Kit) -> El {
    let dot = match r.activity {
        ThreadActivity::Running | ThreadActivity::WaitingOnRequest => kit.c.info.icon,
        ThreadActivity::Idle => kit.c.text_muted.alpha(0.45),
    };
    let status = status_label(r.activity);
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
    let side = r.kind == Kind::SideChat;
    let base = row()
        .key(format!("relation-{}", r.id))
        .role("button")
        .label(format!("{} {status}", r.title))
        .help(format!("{}\n{}", r.title, r.hint()))
        .focusable(true)
        .hover_group()
        .w_full()
        .h(32.0)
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
                .group_opacity(0.0, 1.0)
                .a11y_hidden(),
        )
        .child(text(status).font(kit.ty.small).color(kit.c.text_muted));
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
    .on_secondary_press(move |_: &mut AppState, press: PointerPress, tx: &mut Tx| {
        side_menu(menu_id.clone(), press, tx);
    })
}

/// T3's side thread menu: where to open it, outright.
fn side_menu(id: ThreadId, press: PointerPress, tx: &mut Tx) {
    let menu = PopupMenu::new()
        .item(PopupItem::new("panel", t!("Open in side panel")))
        .item(PopupItem::new("main", t!("Open in main view")));
    tx.popup_menu(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_chat_ui::tests::fixture;

    fn summary(thread: Thread, activity: ThreadActivity) -> ThreadSummary {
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
        }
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
