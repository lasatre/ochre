//! A delegated task's result or question in its parent's chat (T3's `SubagentNotificationLink`):
//! news for the agent, so a row that opens the child, with the agent's text folded under it.

use std::borrow::Cow;

use ochre_core::{Item, ItemKind, Notification, NotifiedTask, ThreadId, task_news};
use ochre_i18n::t;
use ochre_wire::ThreadView;
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::output_box::output_box;
use crate::side_chat_ui::{Need, intent_of, need_of};
use crate::view::{glyph, subagent_title};

/// As much of a result as a line can show.
const DETAIL: usize = 300;

/// Whether this message started its turn. The later ones are the user's, sent into it while it
/// ran, whatever started the turn.
pub(crate) fn opens_turn(thread: &ThreadView, item: &Item) -> bool {
    thread
        .items
        .iter()
        .find(|i| i.turn_id == item.turn_id && matches!(i.kind, ItemKind::UserMessage { .. }))
        .is_none_or(|first| first.id == item.id)
}

/// What Ochre itself told the agent with this message, if nobody wrote it.
pub(crate) fn notice<'a>(thread: &'a ThreadView, item: &'a Item) -> Option<Cow<'a, Notification>> {
    match &item.kind {
        ItemKind::NoticeMessage { notification, .. } => Some(Cow::Borrowed(notification)),
        ItemKind::UserMessage { text } => thread
            .turns
            .iter()
            .find(|turn| turn.id == item.turn_id)
            .and_then(|turn| turn.notification.as_ref())
            .filter(|_| opens_turn(thread, item))
            .map(Cow::Borrowed)
            .or_else(|| task_news::recognise(text).map(Cow::Owned)),
        _ => None,
    }
}

fn outcome_label(state: &AppState, child: &ThreadId, outcome: &str) -> String {
    match outcome {
        "failed" => t!("Failed", context = "subagent task outcome"),
        "cancelled" | "interrupted" => t!("Stopped", context = "subagent task outcome"),
        task_news::QUESTION => match state.summary_of(child).and_then(need_of) {
            Some(Need::Input) => t!("Needs input"),
            Some(Need::Approval) => t!("Needs approval"),
            None => t!("Updated", context = "subagent task outcome"),
        },
        _ => t!("Finished", context = "subagent task outcome"),
    }
}

/// The start of the result on one line.
fn detail(message: &str) -> Option<String> {
    let start: String = task_news::result_of(message)?
        .chars()
        .filter(|c| !matches!(c, '`' | '*'))
        .take(DETAIL)
        .collect();
    let line = start.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

/// T3's row for a delegated task, or its monitor row for a pull request watch.
pub(crate) fn notice_row(
    item: &Item,
    message: &str,
    n: &Notification,
    state: &AppState,
    kit: &Kit,
) -> El {
    match &n.task {
        Some(task) => task_row(item, message, n, task, state, kit),
        None => crate::pr_watch_ui::notification_row(item.id.as_str(), message, n, state, kit),
    }
}

fn task_row(
    item: &Item,
    message: &str,
    n: &Notification,
    task: &NotifiedTask,
    state: &AppState,
    kit: &Kit,
) -> El {
    let child = &task.thread_id;
    let known = state.summary_of(child);
    let title = known.map_or(task.title.as_str(), |s| s.thread.title.as_str());
    let title = match subagent_title(title) {
        title if title.is_empty() => t!("Subagent"),
        title => title,
    };
    let failed = n.outcome == "failed";
    let dot = match n.outcome.as_str() {
        "failed" => kit.c.danger.icon,
        "completed" => kit.c.success.icon,
        task_news::QUESTION => kit.c.info.icon,
        _ => kit.c.icon_faint,
    };
    let key = format!("task-news-{}", item.id);
    let open = state.expanded.contains(&key);
    let toggle = key.clone();
    let target = known.map(|_| child.clone());
    let on_row = key.clone();
    let link = row()
        .key(format!("{key}-open"))
        .role("button")
        .label(t!("Open {title}", title = title.as_str()))
        .focusable(true)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .px(4.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.text_base.alpha(0.04))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| match &target {
            Some(child) => {
                let intent = intent_of(tx.mods().cmd, false);
                state.open_side_chat(child.clone(), intent, tx);
            }
            // A deleted child has only its words left.
            None => state.toggle_expanded(on_row.clone()),
        })
        .child(
            row()
                .gap(2.0)
                .center_y()
                .child(glyph(&icons::SUBAGENT, 18.0, kit.c.icon_muted))
                .child(el().w(6.0).h(6.0).radius(3.0).fill(dot)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(title)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .children(detail(message).map(|detail| {
                    text(detail)
                        .font(kit.ty.small)
                        .color(if failed {
                            kit.c.danger.fg
                        } else {
                            kit.c.text_muted
                        })
                        .truncate()
                })),
        )
        .child(
            text(outcome_label(state, child, &n.outcome))
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .key(format!("{key}-outcome")),
        )
        .child(crate::usage::message_time(item.created_at, kit).key(format!("{key}-time")));
    let (chevron, help) = if open {
        (&icons::CHEVRON_DOWN, t!("Show less"))
    } else {
        (&icons::CHEVRON_RIGHT, t!("Show full message"))
    };
    col()
        .key(item.id.to_string())
        .w_full()
        .gap(6.0)
        .child(
            row().w_full().gap(2.0).center_y().child(link).child(
                el().key(format!("{key}-toggle"))
                    .role("button")
                    .label(help.clone())
                    .help(help)
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(kit.radius.sm)
                    .hover(kit.c.hover)
                    .on_press(move |state: &mut AppState| state.toggle_expanded(toggle.clone()))
                    .child(glyph(chevron, 12.0, kit.c.icon_faint)),
            ),
        )
        .children(open.then(|| output_box(&key, message, 256.0, false, kit)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::tests::{item, turn};
    use ochre_core::{Turn, TurnStatus};
    use rune::Runtime;

    const CHILD: &str = "01a2a9e4-89c6-709e-8be3-05716bb3b971";

    fn news_turn(notification: Option<Notification>) -> Turn {
        Turn {
            notification,
            ..turn(TurnStatus::Completed)
        }
    }

    /// The open thread "t1" with one message, and a child it delegated to.
    fn window(turn: Turn, kind: ItemKind) -> Runtime<AppState> {
        let mut state = crate::palette::tests::state_with_threads();
        state.threads[1].thread.id = CHILD.into();
        state.threads[1].thread.title = "Fix the login".into();
        let summary = state.threads[0].clone();
        state.selected = Some(summary.thread.id.clone());
        state.thread = Some(ThreadView {
            summary,
            turns: vec![turn],
            items: vec![item("news", 2, kind)],
            requests: Vec::new(),
        });
        let mut ui = Runtime::new(
            state,
            crate::view::view,
            (1100.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        settle(&mut ui);
        ui
    }

    fn settle(ui: &mut Runtime<AppState>) {
        for _ in 0..30 {
            ui.frame(1.0 / 60.0);
        }
    }

    fn press(ui: &mut Runtime<AppState>, key: &str) {
        let ([x, y, w, h], _) = ui.presented(key).unwrap_or_else(|| panic!("{key}"));
        ui.pointer_down(x + w / 2.0, y + h / 2.0);
        ui.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(ui);
    }

    fn message(status: &str, result: &str) -> ItemKind {
        ItemKind::UserMessage {
            text: task_news::result_text(&CHILD.into(), "Fix the login", status, result),
        }
    }

    fn labelled(ui: &Runtime<AppState>, label: &str) -> bool {
        ui.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some(label))
    }

    fn is_a_row(ui: &mut Runtime<AppState>) {
        for key in ["open", "outcome", "time", "toggle"] {
            let key = format!("task-news-news-{key}");
            assert!(ui.presented(&key).is_some(), "{key}");
        }
        assert!(labelled(ui, "Open Fix the login"));
        assert!(!labelled(ui, "Copy message"), "the bubble's own action");
        ui.update(|state, _| {
            let thread = state.thread.as_ref().expect("open");
            assert_eq!(crate::view::last_user_row(thread), None);
            assert!(!state.history_key(true), "\u{2191} recalls only prompts");
        });
    }

    #[test]
    fn a_result_is_a_row_that_opens_the_child() {
        let news = task_news::notification(&CHILD.into(), "Fix the login", "completed");
        let mut ui = window(news_turn(Some(news)), message("completed", "Done."));
        is_a_row(&mut ui);
        assert!(ui.presented("task-news-news-output").is_none());
        press(&mut ui, "task-news-news-toggle");
        assert!(ui.presented("task-news-news-output").is_some());
        press(&mut ui, "task-news-news-toggle");
        press(&mut ui, "task-news-news-open");
        ui.update(|state, _| {
            let child = ThreadId::from(CHILD);
            assert!(
                state.selected.as_ref() == Some(&child)
                    || state.side_chats.panes.contains_key(&child)
            );
        });
    }

    #[test]
    fn a_message_sent_into_a_turn_that_something_else_started_is_a_bubble() {
        let news = task_news::notification(&CHILD.into(), "Fix the login", "completed");
        let resumed = Turn {
            continuation: true,
            ..news_turn(None)
        };
        let scheduled = Turn {
            scheduled_task_id: Some("s1".into()),
            ..news_turn(None)
        };
        for turn in [news_turn(Some(news)), resumed, scheduled] {
            let mut ui = window(turn, message("completed", "Done."));
            let text = "which folders can go?".to_owned();
            ui.update(move |state, _| {
                let thread = state.thread.as_mut().expect("open");
                let steer = item("steer", 3, ItemKind::UserMessage { text });
                thread.items.push(steer);
            });
            settle(&mut ui);
            assert!(labelled(&ui, "Copy message"));
            assert!(ui.presented("task-news-steer-open").is_none());
            ui.update(|state, _| {
                let thread = state.thread.as_ref().expect("open");
                assert_eq!(crate::view::last_user_row(thread), Some("steer".into()));
            });
        }
    }

    #[test]
    fn a_users_message_stays_a_bubble() {
        let text = "Delegated task results look wrong".to_owned();
        let ui = window(news_turn(None), ItemKind::UserMessage { text });
        assert!(labelled(&ui, "Copy message"));
        assert!(ui.presented("task-news-news-open").is_none());
    }

    #[test]
    fn a_result_stored_before_turns_said_so_is_the_same_row() {
        let mut ui = window(news_turn(None), message("completed", "Done."));
        is_a_row(&mut ui);
        // A deleted child has only its words left.
        ui.update(|state, _| {
            state.threads.remove(1);
        });
        settle(&mut ui);
        assert!(labelled(&ui, "Open Fix the login"));
        press(&mut ui, "task-news-news-open");
        assert!(ui.presented("task-news-news-output").is_some());
    }

    #[test]
    fn news_written_into_a_running_turn_is_the_same_row() {
        let ItemKind::UserMessage { text } = message("failed", "No login.") else {
            return;
        };
        let notification = task_news::notification(&CHILD.into(), "Fix the login", "failed");
        let mut ui = window(
            news_turn(None),
            ItemKind::NoticeMessage { text, notification },
        );
        is_a_row(&mut ui);
    }

    #[test]
    fn the_row_says_how_the_task_ended() {
        let mut state = crate::palette::tests::state_with_threads();
        state.threads[1].thread.id = CHILD.into();
        let child = ThreadId::from(CHILD);
        for (outcome, label) in [
            ("completed", "Finished"),
            ("failed", "Failed"),
            ("cancelled", "Stopped"),
            ("interrupted", "Stopped"),
            (task_news::QUESTION, "Updated"),
        ] {
            assert_eq!(outcome_label(&state, &child, outcome), label);
        }
        state.threads[1].pending_questions = 1;
        assert_eq!(
            outcome_label(&state, &child, task_news::QUESTION),
            "Needs input"
        );
        assert_eq!(
            detail("Delegated task a (b) in child thread a [failed]:\n**No** login\nfound"),
            Some("No login found".into())
        );
    }

    #[test]
    fn news_that_waits_is_not_in_the_queue() {
        for notification in [
            None,
            Some(task_news::notification(
                &CHILD.into(),
                "Fix the login",
                "completed",
            )),
        ] {
            let turn = Turn {
                waiting: true,
                status: TurnStatus::Queued,
                ..news_turn(notification)
            };
            let mut ui = window(turn, message("completed", "Done."));
            ui.update(|state, _| assert!(state.queued().is_empty()));
        }
    }
}
