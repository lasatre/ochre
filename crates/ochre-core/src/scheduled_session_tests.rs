//! A scheduled run in a session of its own, and the conversation it interrupts.
#![expect(clippy::unwrap_used, reason = "tests")]

use crate::turn_tests::*;
use crate::*;

/// The task's run in a session of its own, sent.
fn fresh_run(s: &mut State, t: &ThreadId, text: &str) -> TurnId {
    let id = TurnId::new();
    run(
        s,
        Command::QueueFreshRun {
            thread_id: t.clone(),
            turn_id: id.clone(),
            item_id: ItemId::new(),
            marker_id: ItemId::new(),
            text: text.into(),
            scheduled_task_id: "task".into(),
        },
    );
    id
}

fn opened(s: &mut State, t: &ThreadId, session: &str) {
    run(
        s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: session.into(),
        },
    );
}

/// What the provider says in a turn, and its end.
fn answer(s: &mut State, t: &ThreadId, turn: &TurnId, session: &str, text: &str) {
    start(s, turn);
    opened(s, t, session);
    record(s, t, turn, ItemKind::AssistantText { text: text.into() });
    run(
        s,
        Command::RecordTurnCursor {
            turn_id: turn.clone(),
            cursor: format!("{session}/{text}"),
        },
    );
    end(s, turn, TurnStatus::Completed);
}

/// A whole run of the task.
fn checked(s: &mut State, t: &ThreadId, session: &str) -> TurnId {
    let id = fresh_run(s, t, "check");
    answer(s, t, &id, session, &format!("report of {session}"));
    id
}

fn session(s: &State, t: &ThreadId) -> Option<String> {
    s.threads[t].provider_session_id.clone()
}

fn no_handoff(s: &State, turn: &TurnId) -> bool {
    !s.items
        .values()
        .any(|i| &i.turn_id == turn && matches!(i.kind, ItemKind::Handoff { .. }))
}

/// The state as Ochre reads it back after a restart.
fn reopened(s: &State) -> State {
    let mut s: State = serde_json::from_str(&serde_json::to_string(s).unwrap()).unwrap();
    s.reindex();
    s
}

fn clear(s: &mut State, t: &ThreadId) {
    run(
        s,
        Command::ResetProviderSession {
            thread_id: t.clone(),
            clear: true,
        },
    );
}

fn fork(s: &mut State, t: &ThreadId, up_to: &TurnId) -> ThreadId {
    let id = ThreadId::new();
    run(
        s,
        Command::ForkThread {
            source: t.clone(),
            up_to: up_to.clone(),
            new_thread_id: id.clone(),
            title: String::new(),
            grouped: false,
        },
    );
    id
}

/// What versions before conversations were set aside did for a fresh run.
fn old_fresh_run(s: &mut State, t: &ThreadId, session: &str) -> TurnId {
    clear(s, t);
    let (id, _) = send_as(s, t, "check", Some("task"), None);
    record(s, t, &id, ItemKind::NewSession);
    answer(s, t, &id, session, "old report");
    id
}

#[test]
fn a_message_after_a_fresh_scheduled_run_goes_on_in_the_threads_conversation() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    let check = fresh_run(&mut s, &t, "check");
    assert_eq!(
        s.threads[&t].provider_session_id, None,
        "a session of its own"
    );
    start(&mut s, &check);
    end(&mut s, &check, TurnStatus::Completed);
    let (_, d) = send_as(&mut s, &t, "two", None, None);
    assert_eq!(s.threads[&t].provider_session_id.as_deref(), Some("talk"));
    let at = |f: fn(&Effect) -> bool| d.effects.iter().position(f).unwrap();
    assert!(
        at(|e| matches!(e, Effect::StopSession { .. }))
            < at(|e| matches!(e, Effect::StartTurn { .. })),
        "the run's process does not take the message"
    );
}

#[test]
fn several_runs_in_a_row_a_failed_one_and_a_restart_leave_the_conversation_alone() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    checked(&mut s, &t, "run-1");
    checked(&mut s, &t, "run-2");
    let third = fresh_run(&mut s, &t, "check");
    assert_eq!(session(&s, &t), None, "not in the run before it either");
    start(&mut s, &third);
    opened(&mut s, &t, "run-3");
    end(&mut s, &third, failed());
    let mut s = reopened(&s);
    let (next, _) = send_as(&mut s, &t, "two", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
    assert!(no_handoff(&s, &next), "the conversation has it all");
    // And again, after the conversation went on.
    answer(&mut s, &t, &next, "talk", "did two");
    checked(&mut s, &t, "run-4");
    send_as(&mut s, &t, "three", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
}

#[test]
fn a_message_queued_behind_a_run_goes_on_in_the_conversation() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    let check = fresh_run(&mut s, &t, "check");
    start(&mut s, &check);
    opened(&mut s, &t, "run-1");
    let (typed, _) = send_as(&mut s, &t, "two", None, None);
    let again = fresh_run(&mut s, &t, "check");
    assert_eq!(session(&s, &t).as_deref(), Some("run-1"), "still going");
    let d = end(&mut s, &check, TurnStatus::Completed);
    assert!(!s.turns[&typed].waiting);
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
    let at = |f: fn(&Effect) -> bool| d.effects.iter().position(f).unwrap();
    assert!(
        at(|e| matches!(e, Effect::StopSession { .. }))
            < at(|e| matches!(e, Effect::StartTurn { .. }))
    );
    // The run queued behind the message sets the conversation aside once more.
    answer(&mut s, &t, &typed, "talk", "did two");
    assert_eq!(session(&s, &t), None);
    answer(&mut s, &t, &again, "run-2", "all fine");
    send_as(&mut s, &t, "three", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
}

#[test]
fn a_run_is_shown_nothing_of_the_thread() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    run(
        &mut s,
        Command::SwitchProvider {
            thread_id: t.clone(),
            selection: ProviderSelection {
                provider: ProviderKind::OpenCode,
                instance: None,
                model: None,
                model_options: Default::default(),
            },
        },
    );
    let check = fresh_run(&mut s, &t, "check");
    assert!(no_handoff(&s, &check));
    // T3 #63064: the first message after it, on the provider the run also used.
    answer(&mut s, &t, &check, "run-1", "all fine");
    let (next, _) = send_as(&mut s, &t, "two", None, None);
    assert_eq!(session(&s, &t), None, "OpenCode never had the conversation");
    let context = context_of(&s, &next, "two");
    assert!(context.contains("did one"), "{context}");
}

#[test]
fn a_run_on_a_provider_that_comes_back_does_not_hide_what_it_missed() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "claude-talk");
    let (two, _) = send_as(&mut s, &t, "two", None, Some(ProviderKind::OpenCode));
    answer(&mut s, &t, &two, "oc-talk", "did two");
    run(
        &mut s,
        Command::SwitchProvider {
            thread_id: t.clone(),
            selection: ProviderSelection {
                provider: ProviderKind::ClaudeCode,
                instance: None,
                model: None,
                model_options: Default::default(),
            },
        },
    );
    checked(&mut s, &t, "run-1");
    let (next, _) = send_as(&mut s, &t, "three", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("claude-talk"));
    let context = context_of(&s, &next, "three");
    assert!(
        context.contains("did two") && !context.contains("did one"),
        "{context}"
    );
}

#[test]
fn switching_provider_after_a_run_takes_the_conversation_along() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    let check = fresh_run(&mut s, &t, "check");
    start(&mut s, &check);
    record(&mut s, &t, &check, compaction());
    end(&mut s, &check, TurnStatus::Completed);
    let (two, _) = send_as(&mut s, &t, "two", None, Some(ProviderKind::OpenCode));
    assert!(context_of(&s, &two, "two").contains("did one"));
    answer(&mut s, &t, &two, "oc-talk", "did two");
    // Back: the conversation's session, not the run's, whose compaction was its own (#58695).
    checked(&mut s, &t, "oc-run");
    let (three, _) = send_as(&mut s, &t, "three", None, Some(ProviderKind::ClaudeCode));
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
    assert!(context_of(&s, &three, "three").contains("did two"));
}

#[test]
fn clear_keeps_clearing_for_good() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "secret", "talk");
    checked(&mut s, &t, "run-1");
    clear(&mut s, &t);
    let (fresh, _) = send_as(&mut s, &t, "new topic", None, None);
    record(&mut s, &t, &fresh, ItemKind::NewSession);
    assert_eq!(session(&s, &t), None);
    assert!(no_handoff(&s, &fresh));
    answer(&mut s, &t, &fresh, "talk-2", "did new topic");
    checked(&mut s, &t, "run-2");
    let (next, _) = send_as(&mut s, &t, "go on", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("talk-2"));
    assert!(no_handoff(&s, &next));
    answer(&mut s, &t, &next, "talk-2", "went on");
    checked(&mut s, &t, "run-3");
    let (other, _) = send_as(&mut s, &t, "elsewhere", None, Some(ProviderKind::OpenCode));
    let context = context_of(&s, &other, "elsewhere");
    assert!(context.contains("did new topic") && !context.contains("secret"));
}

#[test]
fn a_thread_only_its_schedule_used_goes_on_in_the_latest_run() {
    let (mut s, t) = setup();
    // The task's first run opened the thread, as an ordinary message.
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    answer(&mut s, &t, &first, "run-1", "report 1");
    checked(&mut s, &t, "run-2");
    let (reply, _) = send_as(&mut s, &t, "what about it?", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("run-2"));
    assert!(no_handoff(&s, &reply));
    answer(&mut s, &t, &reply, "run-2", "this");
    checked(&mut s, &t, "run-3");
    send_as(&mut s, &t, "and this one?", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("run-3"));
    // Once somebody replied to the first run, that session is the thread's conversation.
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    answer(&mut s, &t, &first, "run-1", "report 1");
    exchange(&mut s, &t, "thanks", "run-1");
    checked(&mut s, &t, "run-2");
    send_as(&mut s, &t, "go on", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("run-1"));
}

#[test]
fn news_goes_to_the_session_that_waits_for_it() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    checked(&mut s, &t, "run-1");
    let news = |s: &mut State, pull_requests: Vec<NotifiedPullRequest>| {
        let id = TurnId::new();
        run(
            s,
            Command::SendMessage {
                thread_id: t.clone(),
                turn_id: id.clone(),
                item_id: ItemId::new(),
                text: "news".into(),
                scheduled_task_id: None,
                notification: Some(Notification {
                    outcome: "completed".into(),
                    summary: "news".into(),
                    pull_requests,
                    task: None,
                }),
                selection: None,
                output_schema: None,
            },
        );
        id
    };
    // The run's own background work.
    let own = news(&mut s, vec![]);
    assert_eq!(session(&s, &t).as_deref(), Some("run-1"));
    answer(&mut s, &t, &own, "run-1", "seen");
    // A pull request the conversation watches since before the run.
    let link: PullRequestLink = serde_json::from_value(serde_json::json!({
        "url": "https://example.com/o/r/pull/1", "host": "example.com", "repository": "o/r",
        "number": 1, "linked_at": 0, "watch": { "started_at": 0 },
    }))
    .unwrap();
    s.threads.get_mut(&t).unwrap().pull_requests = vec![link];
    news(
        &mut s,
        vec![NotifiedPullRequest {
            host: "example.com".into(),
            repository: "o/r".into(),
            number: 1,
            watch_ended: false,
        }],
    );
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
}

#[test]
fn a_revert_after_a_run_works_on_the_conversation() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    let two = exchange(&mut s, &t, "two", "talk");
    let check = checked(&mut s, &t, "run-1");
    let before = s.clone();
    // The run alone: the conversation never saw it and stays as it is.
    rollback(&mut s, &t, &check);
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
    assert_eq!(s.threads[&t].provider_resume_at, None);
    // The conversation's last message, and the run with it.
    let mut s = before.clone();
    rollback(&mut s, &t, &two);
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
    assert_eq!(
        s.threads[&t].provider_resume_at.as_deref(),
        Some("talk/one")
    );
    // A later message: the run in between has no place in the conversation to go back to.
    let mut s = before;
    let three = exchange(&mut s, &t, "three", "talk");
    rollback(&mut s, &t, &three);
    assert_eq!(
        s.threads[&t].provider_resume_at.as_deref(),
        Some("talk/two")
    );
}

#[test]
fn a_revert_in_a_runs_own_session_stays_there() {
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    answer(&mut s, &t, &first, "run-1", "report 1");
    checked(&mut s, &t, "run-2");
    let reply = exchange(&mut s, &t, "why?", "run-2");
    rollback(&mut s, &t, &reply);
    let thread = &s.threads[&t];
    assert_eq!(thread.provider_session_id.as_deref(), Some("run-2"));
    assert_eq!(
        thread.provider_resume_at.as_deref(),
        Some("run-2/report of run-2")
    );
}

#[test]
fn reverting_a_clear_brings_back_what_it_cleared() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    clear(&mut s, &t);
    let fresh = exchange(&mut s, &t, "new topic", "talk-2");
    record(&mut s, &t, &fresh, ItemKind::NewSession);
    rollback(&mut s, &t, &fresh);
    assert_eq!(
        s.threads[&t].provider_resume_at, None,
        "a place in another conversation"
    );
    let (next, _) = send_as(&mut s, &t, "two", None, None);
    assert!(context_of(&s, &next, "two").contains("did one"));
}

#[test]
fn a_fork_branches_the_session_its_last_turn_ran_in() {
    let (mut s, t) = setup();
    let one = exchange(&mut s, &t, "one", "talk");
    let old = checked(&mut s, &t, "run-1");
    let check = checked(&mut s, &t, "run-2");
    let f = fork(&mut s, &t, &one);
    assert_eq!(session(&s, &f).as_deref(), Some("talk"));
    assert!(s.threads[&f].provider_fork);
    // The latest run's session is still there to branch, and is the fork's conversation.
    let f = fork(&mut s, &t, &check);
    assert_eq!(session(&s, &f).as_deref(), Some("run-2"));
    let (next, _) = send_as(&mut s, &f, "go on", None, None);
    assert_eq!(session(&s, &f).as_deref(), Some("run-2"));
    assert!(no_handoff(&s, &next));
    answer(&mut s, &f, &next, "run-2b", "went on");
    checked(&mut s, &f, "fork-run");
    send_as(&mut s, &f, "and on", None, None);
    assert_eq!(session(&s, &f).as_deref(), Some("run-2b"));
    // An earlier run's is not: the fork is handed the thread instead.
    let f = fork(&mut s, &t, &old);
    assert_eq!(session(&s, &f), None);
    let (next, _) = send_as(&mut s, &f, "go on", None, None);
    let context = context_of(&s, &next, "go on");
    assert!(
        context.contains("did one") && context.contains("report of run-1"),
        "{context}"
    );
    assert_eq!(session(&s, &t).as_deref(), Some("run-2"), "source unmoved");
}

#[test]
fn a_run_in_a_fork_that_has_not_branched_yet_leaves_the_branch_waiting() {
    let (mut s, t) = setup();
    let one = exchange(&mut s, &t, "one", "talk");
    let f = fork(&mut s, &t, &one);
    checked(&mut s, &f, "run-1");
    send_as(&mut s, &f, "go on", None, None);
    let thread = &s.threads[&f];
    assert_eq!(thread.provider_session_id.as_deref(), Some("talk"));
    assert_eq!(thread.provider_resume_at.as_deref(), Some("talk/one"));
    assert!(thread.provider_fork);
}

#[test]
fn a_side_chat_branches_from_the_conversation_and_hears_of_the_run() {
    let (mut s, t) = setup();
    let one = exchange(&mut s, &t, "one", "talk");
    checked(&mut s, &t, "run-1");
    let side = ThreadId::new();
    run(
        &mut s,
        Command::StartSideChat {
            source: t.clone(),
            new_thread_id: side.clone(),
            title: String::new(),
            model: None,
            can_fork: true,
        },
    );
    assert_eq!(session(&s, &side).as_deref(), Some("talk"));
    let chat = s.threads[&side].side_chat.clone().unwrap();
    assert_eq!(chat.source_turn_id, Some(one));
    assert!(
        side_chat::digest_lines(&s, &chat)
            .iter()
            .any(|l| l.contains("report of run-1"))
    );
}

#[test]
fn a_thread_a_run_took_over_in_an_older_version_is_handed_its_conversation() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    old_fresh_run(&mut s, &t, "run-1");
    old_fresh_run(&mut s, &t, "run-2");
    let bad = reopened(&s);
    let mut s = bad.clone();
    let (next, _) = send_as(&mut s, &t, "two", None, None);
    assert_eq!(session(&s, &t), None);
    let context = context_of(&s, &next, "two");
    assert!(context.contains("did one"), "{context}");
    answer(&mut s, &t, &next, "talk-2", "did two");
    let (more, _) = send_as(&mut s, &t, "three", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("talk-2"));
    assert!(no_handoff(&s, &more));
    // Also when another run comes first.
    let mut s = bad.clone();
    checked(&mut s, &t, "run-3");
    let (next, _) = send_as(&mut s, &t, "two", None, None);
    assert!(context_of(&s, &next, "two").contains("did one"));
    // Somebody already talked in the run's session: that is the conversation now.
    let mut s = bad;
    exchange(&mut s, &t, "two", "talk-2");
    let mut old = s.clone();
    old.threads.get_mut(&t).unwrap().context_boundary = s.turns_of(&t).nth(1).map(|x| x.id.clone());
    let (next, _) = send_as(&mut old, &t, "three", None, None);
    assert_eq!(session(&old, &t).as_deref(), Some("talk-2"));
    assert!(no_handoff(&old, &next));
}

#[test]
fn an_older_thread_keeps_what_was_cleared_and_its_schedules_own_thread() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "secret", "talk");
    clear(&mut s, &t);
    let topic = exchange(&mut s, &t, "topic", "talk-2");
    record(&mut s, &t, &topic, ItemKind::NewSession);
    old_fresh_run(&mut s, &t, "run-1");
    let (next, _) = send_as(&mut s, &t, "two", None, None);
    let context = context_of(&s, &next, "two");
    assert!(context.contains("did topic") && !context.contains("secret"));
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    answer(&mut s, &t, &first, "run-1", "report 1");
    old_fresh_run(&mut s, &t, "run-2");
    send_as(&mut s, &t, "why?", None, None);
    assert_eq!(session(&s, &t).as_deref(), Some("run-2"));
}

#[test]
fn a_tasks_result_goes_to_the_session_that_delegated_it() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "talk");
    let child = ThreadId::new();
    let project_id = s.threads[&t].project_id.clone();
    run(
        &mut s,
        Command::CreateThread {
            thread_id: child.clone(),
            project_id,
            title: "Fix it".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: Some(Delegation {
                parent_thread_id: t.clone(),
                wake: true,
                delivered: false,
            }),
            group: None,
        },
    );
    checked(&mut s, &t, "run-1");
    // The run began after the task did.
    s.threads.get_mut(&child).unwrap().created_at -= 1;
    let id = TurnId::new();
    run(
        &mut s,
        Command::WakeParent {
            steer: false,
            thread_id: child.clone(),
            turn_id: id.clone(),
            item_id: ItemId::new(),
            text: task_news::result_text(&child, "Fix it", "completed", "Done."),
            notification: task_news::notification(&child, "Fix it", "completed"),
        },
    );
    assert_eq!(session(&s, &t).as_deref(), Some("talk"));
    let news = s.turns[&id].notification.clone().unwrap();
    assert_eq!(news.task.unwrap().thread_id, child);
}
