//! Turns, their queue and the provider session under them, where T3 fixed what Ochre shared.
#![expect(clippy::unwrap_used, reason = "tests")]

use crate::handoff::{self, Delivery};
use crate::*;

pub(crate) fn run(state: &mut State, cmd: Command) -> Decision {
    let d = decide(state, &cmd, 1).unwrap();
    for e in &d.events {
        state.apply(e);
    }
    d
}

pub(crate) fn setup() -> (State, ThreadId) {
    let mut s = State::default();
    let (p, t) = (ProjectId::new(), ThreadId::new());
    run(
        &mut s,
        Command::CreateProject {
            project_id: p.clone(),
            name: String::new(),
            root: "C:\\code\\app".into(),
        },
    );
    run(
        &mut s,
        Command::CreateThread {
            thread_id: t.clone(),
            project_id: p,
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        },
    );
    (s, t)
}

pub(crate) fn send_as(
    s: &mut State,
    t: &ThreadId,
    text: &str,
    task: Option<&str>,
    provider: Option<ProviderKind>,
) -> (TurnId, Decision) {
    let id = TurnId::new();
    let d = run(
        s,
        Command::SendMessage {
            thread_id: t.clone(),
            turn_id: id.clone(),
            item_id: ItemId::new(),
            text: text.into(),
            scheduled_task_id: task.map(str::to_owned),
            notification: None,
            selection: provider.map(|provider| ProviderSelection {
                provider,
                instance: None,
                model: None,
                model_options: Default::default(),
            }),
            output_schema: None,
        },
    );
    (id, d)
}

pub(crate) fn record(s: &mut State, t: &ThreadId, turn: &TurnId, kind: ItemKind) {
    run(
        s,
        Command::RecordItem {
            item: Item {
                id: ItemId::new(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                kind,
                created_at: 1,
            },
        },
    );
}

pub(crate) fn start(s: &mut State, turn: &TurnId) {
    run(
        s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
}

pub(crate) fn end(s: &mut State, turn: &TurnId, status: TurnStatus) -> Decision {
    run(
        s,
        Command::FinishTurn {
            turn_id: turn.clone(),
            status,
        },
    )
}

pub(crate) fn failed() -> TurnStatus {
    TurnStatus::Failed {
        message: "API Error: 529 Overloaded".into(),
    }
}

/// A whole turn: the message, its reply, the provider's session and where the turn ended in it.
pub(crate) fn exchange(s: &mut State, t: &ThreadId, text: &str, session: &str) -> TurnId {
    let (id, _) = send_as(s, t, text, None, None);
    start(s, &id);
    run(
        s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: session.into(),
        },
    );
    record(
        s,
        t,
        &id,
        ItemKind::AssistantText {
            text: format!("did {text}"),
        },
    );
    run(
        s,
        Command::RecordTurnCursor {
            turn_id: id.clone(),
            cursor: format!("{session}/{text}"),
        },
    );
    end(s, &id, TurnStatus::Completed);
    id
}

pub(crate) fn compaction() -> ItemKind {
    ItemKind::Compaction {
        before: Some(180_000),
        after: Some(20_000),
        running: false,
        failed: None,
        stopped: false,
    }
}

/// What leads the prompt of `turn`.
pub(crate) fn context_of(s: &State, turn: &TurnId, text: &str) -> String {
    let turn = &s.turns[turn];
    match handoff::deliver_for_turn(s, &s.threads[&turn.thread_id], turn, text) {
        Delivery::Context { context, .. } => context,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_failed_fresh_scheduled_run_does_not_hold_the_next_one() {
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    start(&mut s, &first);
    let (second, _) = send_as(&mut s, &t, "check", Some("task"), None);
    record(&mut s, &t, &second, ItemKind::NewSession);
    let (typed, _) = send_as(&mut s, &t, "and this", None, None);
    let d = end(&mut s, &first, failed());
    assert!(!s.turns[&second].waiting, "the next occurrence runs");
    assert!(
        d.effects
            .iter()
            .any(|e| matches!(e, Effect::StartTurn { turn_id, .. } if *turn_id == second))
    );
    assert!(s.turns[&typed].held, "the user's message waits, as before");
}

#[test]
fn other_failures_and_ordinary_runs_still_hold_the_queue() {
    // Not a fresh session: the next run would go on in the conversation that failed.
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    start(&mut s, &first);
    let (second, _) = send_as(&mut s, &t, "check", Some("task"), None);
    end(&mut s, &first, failed());
    assert!(s.turns[&second].held);
    // A usage limit fails every run until it resets.
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    start(&mut s, &first);
    let (second, _) = send_as(&mut s, &t, "check", Some("task"), None);
    record(&mut s, &t, &second, ItemKind::NewSession);
    run(
        &mut s,
        Command::RecordUsageLimit {
            thread_id: t.clone(),
            reset_at: Some(99),
            label: String::new(),
        },
    );
    end(&mut s, &first, failed());
    assert!(s.turns[&second].held);
    // Stop holds it too.
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    start(&mut s, &first);
    let (second, _) = send_as(&mut s, &t, "check", Some("task"), None);
    record(&mut s, &t, &second, ItemKind::NewSession);
    run(
        &mut s,
        Command::Interrupt {
            thread_id: t.clone(),
        },
    );
    assert!(s.turns[&second].held);
}

#[test]
fn a_queued_fresh_run_starts_without_the_conversation_before_it() {
    let (mut s, t) = setup();
    let first = exchange(&mut s, &t, "one", "sess");
    let (running, _) = send_as(&mut s, &t, "two", None, None);
    start(&mut s, &running);
    let (fresh, _) = send_as(&mut s, &t, "check", Some("task"), None);
    record(&mut s, &t, &fresh, ItemKind::NewSession);
    let d = end(&mut s, &running, TurnStatus::Completed);
    let thread = &s.threads[&t];
    assert_eq!(thread.provider_session_id, None);
    assert_eq!(thread.context_boundary, Some(running));
    let stop = d
        .effects
        .iter()
        .position(|e| matches!(e, Effect::StopSession { .. }))
        .unwrap();
    let begin = d
        .effects
        .iter()
        .position(|e| matches!(e, Effect::StartTurn { .. }))
        .unwrap();
    assert!(stop < begin);
    assert!(s.turns.contains_key(&first));
}

#[test]
fn a_session_another_provider_compacted_past_is_not_resumed() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "claude-sess");
    let (other, _) = send_as(&mut s, &t, "two", None, Some(ProviderKind::OpenCode));
    start(&mut s, &other);
    record(&mut s, &t, &other, compaction());
    end(&mut s, &other, TurnStatus::Completed);
    let (back, _) = send_as(&mut s, &t, "three", None, Some(ProviderKind::ClaudeCode));
    assert_eq!(s.threads[&t].provider_session_id, None);
    let context = context_of(&s, &back, "three");
    assert!(
        context.contains("did one") && context.contains("two"),
        "{context}"
    );
}

#[test]
fn a_parked_session_that_ran_after_the_compaction_is_resumed() {
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "one", None, None);
    start(&mut s, &first);
    record(&mut s, &t, &first, compaction());
    end(&mut s, &first, TurnStatus::Completed);
    let (other, _) = send_as(&mut s, &t, "two", None, Some(ProviderKind::OpenCode));
    start(&mut s, &other);
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "open-sess".into(),
        },
    );
    end(&mut s, &other, TurnStatus::Completed);
    exchange_on(&mut s, &t, ProviderKind::ClaudeCode, "claude-sess");
    send_as(&mut s, &t, "four", None, Some(ProviderKind::OpenCode));
    assert_eq!(
        s.threads[&t].provider_session_id.as_deref(),
        Some("open-sess")
    );
}

fn exchange_on(s: &mut State, t: &ThreadId, provider: ProviderKind, session: &str) {
    let (id, _) = send_as(s, t, "three", None, Some(provider));
    start(s, &id);
    run(
        s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: session.into(),
        },
    );
    end(s, &id, TurnStatus::Completed);
}

pub(crate) fn rollback(s: &mut State, t: &ThreadId, turn: &TurnId) {
    run(
        s,
        Command::RollbackThread {
            thread_id: t.clone(),
            turn_id: turn.clone(),
        },
    );
}

#[test]
fn a_portable_fork_rewound_to_its_first_message_keeps_what_it_inherited() {
    let (mut s, t) = setup();
    let first = exchange(&mut s, &t, "one", "old");
    // The source goes on in a new conversation, so the fork cannot branch the old one.
    let (other, _) = send_as(&mut s, &t, "two", None, Some(ProviderKind::OpenCode));
    end(&mut s, &other, TurnStatus::Completed);
    let fork = ThreadId::new();
    run(
        &mut s,
        Command::ForkThread {
            source: t.clone(),
            up_to: first,
            new_thread_id: fork.clone(),
            title: String::new(),
            grouped: false,
        },
    );
    run(
        &mut s,
        Command::SwitchProvider {
            thread_id: fork.clone(),
            selection: ProviderSelection {
                provider: ProviderKind::ClaudeCode,
                instance: None,
                model: None,
                model_options: Default::default(),
            },
        },
    );
    let own = exchange(&mut s, &fork, "mine", "fork-sess");
    rollback(&mut s, &fork, &own);
    let thread = &s.threads[&fork];
    assert_eq!(
        (&thread.provider_session_id, &thread.provider_resume_at),
        (&None, &None),
        "the copied turn's cursor is not in the fork's own conversation"
    );
    let (again, _) = send_as(&mut s, &fork, "mine, better", None, None);
    assert!(context_of(&s, &again, "mine, better").contains("did one"));
}

#[test]
fn a_side_chat_rewound_to_its_first_message_still_knows_the_parent() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "sess");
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
    let own = exchange(&mut s, &side, "why?", "side-sess");
    rollback(&mut s, &side, &own);
    let (again, _) = send_as(&mut s, &side, "why, exactly?", None, None);
    assert!(context_of(&s, &again, "why, exactly?").contains("did one"));
}

#[test]
fn a_rewind_past_a_new_conversation_starts_over_with_the_kept_turns() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "lost");
    run(
        &mut s,
        Command::ResetProviderSession {
            thread_id: t.clone(),
            clear: false,
        },
    );
    let second = exchange(&mut s, &t, "two", "new");
    rollback(&mut s, &t, &second);
    let thread = &s.threads[&t];
    assert_eq!(thread.provider_resume_at, None);
    assert_eq!(thread.provider_session_id, None);
    let (again, _) = send_as(&mut s, &t, "two, better", None, None);
    assert!(context_of(&s, &again, "two, better").contains("did one"));
}

#[test]
fn a_rewind_forgets_the_context_the_removed_turns_filled() {
    let (mut s, t) = setup();
    exchange(&mut s, &t, "one", "sess");
    let second = exchange(&mut s, &t, "two", "sess");
    run(
        &mut s,
        Command::RecordContextUsage {
            thread_id: t.clone(),
            used: 150_000,
            window: Some(200_000),
        },
    );
    rollback(&mut s, &t, &second);
    assert_eq!(
        s.threads[&t].provider_resume_at.as_deref(),
        Some("sess/one")
    );
    assert_eq!(s.threads[&t].context, None);
}

#[test]
fn a_handoff_names_the_tools_and_searches_of_the_provider_before() {
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "look around", None, None);
    start(&mut s, &first);
    for (name, input) in [
        ("Read", serde_json::json!({ "file_path": "secret.txt" })),
        (
            "WebSearch",
            serde_json::json!({ "query": "rust async traits" }),
        ),
        ("mcp__linear__get_issue", serde_json::json!({ "id": "X-1" })),
    ] {
        record(
            &mut s,
            &t,
            &first,
            ItemKind::ToolCall {
                call_id: name.into(),
                name: name.into(),
                input,
                output: Some("a very long result".into()),
                is_error: false,
            },
        );
    }
    end(&mut s, &first, TurnStatus::Completed);
    let (next, _) = send_as(&mut s, &t, "go on", None, Some(ProviderKind::OpenCode));
    let context = context_of(&s, &next, "go on");
    for line in [
        "Tool call: Read (arguments and result not included)",
        "Web search: rust async traits (results not included)",
        "Tool call: mcp__linear__get_issue (arguments and result not included)",
    ] {
        assert!(context.contains(line), "{line}\n{context}");
    }
    assert!(!context.contains("a very long result"));
}

fn history(kind: &str, role: handoff::MessageRole, text: &str) -> handoff::HistoricalMessage {
    handoff::HistoricalMessage {
        role,
        text: text.into(),
        thread_id: ThreadId("t".into()),
        turn_id: TurnId("r".into()),
        item_id: format!("{kind}-{}", text.len()),
        status: "completed".into(),
        kind: kind.into(),
        run_status: None,
    }
}

#[test]
fn a_compact_or_an_automatic_resume_is_not_the_latest_instruction() {
    use handoff::MessageRole::{Assistant, User};
    let real = format!("fix the parser {}", "x".repeat(400));
    for automatic in ["/compact", " /Compact ", handoff::AUTO_RESUME_PROMPT] {
        let messages = [
            history("user_message", User, "start"),
            history("assistant_message", Assistant, &"a".repeat(3_000)),
            history("user_message", User, &real),
            history("assistant_message", Assistant, "ok"),
            history("user_message", User, automatic),
            history("command_execution", Assistant, &"c".repeat(1_400)),
        ];
        let picked = handoff::select_history(&messages, "c", 0, &[], 3_200).messages;
        assert!(
            picked.iter().any(|m| m.text == real),
            "{automatic}: {:?}",
            picked.iter().map(|m| m.text.len()).collect::<Vec<_>>()
        );
    }
}

fn secret_card(s: &mut State, t: &ThreadId, turn: &TurnId) -> ItemId {
    let id = ItemId::new();
    run(
        s,
        Command::OpenSecretRequest {
            item: Item {
                id: id.clone(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                kind: ItemKind::SecretRequest {
                    label: "Key".into(),
                    reason: "r".into(),
                    url: None,
                    placeholder: None,
                    file: false,
                    fields: vec![],
                    status: SecretStatus::Pending,
                },
                created_at: 1,
            },
        },
    );
    id
}

fn card_status(s: &State, id: &ItemId) -> SecretStatus {
    match &s.items[id].kind {
        ItemKind::SecretRequest { status, .. } => *status,
        other => panic!("{other:?}"),
    }
}

#[test]
fn sending_a_queued_message_now_closes_the_secret_card_it_would_wait_behind() {
    let (mut s, t) = setup();
    let (running, _) = send_as(&mut s, &t, "deploy", None, None);
    start(&mut s, &running);
    let card = secret_card(&mut s, &t, &running);
    let (queued, _) = send_as(&mut s, &t, "use the staging key", None, None);
    run(&mut s, Command::SteerQueuedTurn { turn_id: queued });
    assert_eq!(card_status(&s, &card), SecretStatus::Cancelled);
    // A scheduled run that joins the turn is nobody answering the card.
    let card = secret_card(&mut s, &t, &running);
    let (queued, _) = send_as(&mut s, &t, "check", Some("task"), None);
    run(&mut s, Command::SteerQueuedTurn { turn_id: queued });
    assert_eq!(card_status(&s, &card), SecretStatus::Pending);
}

fn steer(s: &mut State, t: &ThreadId, text: &str) -> ItemId {
    let id = ItemId::new();
    run(
        s,
        Command::SteerMessage {
            thread_id: t.clone(),
            item_id: id.clone(),
            text: text.into(),
            by_user: true,
            notification: None,
        },
    );
    id
}

fn requeue(s: &mut State, item: &ItemId, held: bool) -> (TurnId, Decision) {
    let id = TurnId::new();
    let d = run(
        s,
        Command::RequeueSteer {
            item_id: item.clone(),
            turn_id: id.clone(),
            notification: None,
            held,
        },
    );
    (id, d)
}

fn messages(s: &State, t: &ThreadId, text: &str) -> usize {
    s.items_of(t)
        .filter(|i| matches!(&i.kind, ItemKind::UserMessage { text: x } if x == text))
        .count()
}

#[test]
fn an_unread_steer_goes_ahead_of_the_queue_as_one_message() {
    let (mut s, t) = setup();
    let (running, _) = send_as(&mut s, &t, "go", None, None);
    start(&mut s, &running);
    let (queued, _) = send_as(&mut s, &t, "later", None, None);
    let item = steer(&mut s, &t, "and the tests");
    let (again, _) = requeue(&mut s, &item, false);
    assert_eq!(s.items[&item].turn_id, again);
    let d = end(&mut s, &running, TurnStatus::Completed);
    assert!(
        d.effects
            .iter()
            .any(|e| matches!(e, Effect::StartTurn { turn_id, text, .. }
            if *turn_id == again && text == "and the tests"))
    );
    assert!(s.turns[&queued].waiting);
    assert_eq!(messages(&s, &t, "and the tests"), 1);

    // With nothing running it starts at once; held, it waits for the user.
    let (mut s, t) = setup();
    let (running, _) = send_as(&mut s, &t, "go", None, None);
    start(&mut s, &running);
    let (a, b) = (steer(&mut s, &t, "a"), steer(&mut s, &t, "b"));
    end(&mut s, &running, TurnStatus::Completed);
    let (first, d) = requeue(&mut s, &a, true);
    assert!(d.effects.is_empty() && s.turns[&first].held);
    let (mut s2, t2) = (s.clone(), t.clone());
    let (second, d) = requeue(&mut s2, &b, false);
    assert!(s2.turns[&second].held && d.effects.is_empty(), "{t2}");
    run(
        &mut s,
        Command::CancelQueuedTurn {
            turn_id: first.clone(),
        },
    );
    let (_, d) = requeue(&mut s, &b, false);
    assert!(
        d.effects
            .iter()
            .any(|e| matches!(e, Effect::StartTurn { .. }))
    );
}

#[test]
fn a_schedules_next_fresh_run_does_not_join_the_hold_of_another_message() {
    let (mut s, t) = setup();
    let (first, _) = send_as(&mut s, &t, "check", Some("task"), None);
    start(&mut s, &first);
    let fresh = |s: &mut State| {
        let id = TurnId::new();
        run(
            s,
            Command::QueueFreshRun {
                thread_id: t.clone(),
                turn_id: id.clone(),
                item_id: ItemId::new(),
                marker_id: ItemId::new(),
                text: "check".into(),
                scheduled_task_id: "task".into(),
            },
        );
        id
    };
    let second = fresh(&mut s);
    let (typed, _) = send_as(&mut s, &t, "and this", None, None);
    end(&mut s, &first, failed());
    assert!(s.turns[&typed].held);
    start(&mut s, &second);
    let third = fresh(&mut s);
    assert!(!s.turns[&third].held);
    end(&mut s, &second, failed());
    assert!(
        !s.turns[&third].waiting,
        "failure after failure, it goes on"
    );
    assert!(s.turns[&typed].held);
}

#[test]
fn an_idle_compaction_leaves_a_thread_that_was_put_away_alone() {
    let (mut s, t) = setup();
    // Sent without a model: Claude Code says which one it runs, and the cache is that one's.
    let (first, _) = send_as(&mut s, &t, "one", None, None);
    start(&mut s, &first);
    run(
        &mut s,
        Command::RecordModelChange {
            thread_id: t.clone(),
            from: None,
            to: "opus".into(),
        },
    );
    end(&mut s, &first, TurnStatus::Completed);
    run(
        &mut s,
        Command::RecordContextUsage {
            thread_id: t.clone(),
            used: 250_000,
            window: None,
        },
    );
    run(
        &mut s,
        Command::RecordCacheTtl {
            thread_id: t.clone(),
            ttl_ms: 60_000,
        },
    );
    let compact = |s: &State| {
        decide(
            s,
            &Command::CompactIdle {
                thread_id: t.clone(),
                turn_id: TurnId::new(),
                item_id: ItemId::new(),
                kind: IdleCompaction::BeforeCacheExpires,
                measured_at: Some(1),
            },
            2,
        )
    };
    let sent = compact(&s).unwrap();
    assert!(
        sent.events
            .iter()
            .any(|e| matches!(e, Event::TurnUpserted { turn }
        if turn.idle_compaction == Some(IdleCompaction::BeforeCacheExpires)))
    );
    let shelf = s.threads[&t].shelf.clone();
    for put_away in [shelf.snoozed(Some(1_000), 1), shelf.settled(1)] {
        let mut s = s.clone();
        run(
            &mut s,
            Command::SetThreadShelf {
                thread_id: t.clone(),
                shelf: put_away,
            },
        );
        assert!(compact(&s).is_err());
    }
    // Another model has no warm cache.
    run(
        &mut s,
        Command::SetThreadSettings {
            thread_id: t.clone(),
            model: Some("haiku".into()),
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
        },
    );
    assert!(compact(&s).is_err());
}

#[test]
fn an_agents_steer_does_not_reach_past_a_question() {
    let (mut s, t) = setup();
    let (running, _) = send_as(&mut s, &t, "go", None, None);
    start(&mut s, &running);
    let request = RequestId::new();
    run(
        &mut s,
        Command::OpenRequest {
            request: Request {
                id: request.clone(),
                thread_id: t.clone(),
                turn_id: running,
                native_id: "n".into(),
                kind: RequestKind::Questions { questions: vec![] },
                decision: None,
                created_at: 1,
            },
        },
    );
    let refused = decide(
        &s,
        &Command::SteerMessage {
            thread_id: t.clone(),
            item_id: ItemId::new(),
            text: "Red".into(),
            by_user: false,
            notification: None,
        },
        1,
    )
    .unwrap_err()
    .to_string();
    assert!(refused.contains("Nothing was sent") && refused.contains(request.as_str()));
    steer(&mut s, &t, "a person may");
}

#[test]
fn news_of_a_task_waits_its_turn_and_only_a_removal_changes_that() {
    let (mut s, t) = setup();
    let (running, _) = send_as(&mut s, &t, "work", None, None);
    start(&mut s, &running);
    let news = TurnId::new();
    let child = ThreadId::new();
    run(
        &mut s,
        Command::SendMessage {
            thread_id: t.clone(),
            turn_id: news.clone(),
            item_id: ItemId::new(),
            text: "news".into(),
            scheduled_task_id: None,
            notification: Some(task_news::notification(
                &child,
                "Fix it",
                task_news::QUESTION,
            )),
            selection: None,
            output_schema: None,
        },
    );
    assert!(s.turns[&news].waiting);
    for refused in [
        Command::SteerQueuedTurn {
            turn_id: news.clone(),
        },
        Command::EditQueuedTurn {
            turn_id: news.clone(),
            text: "mine".into(),
        },
        Command::ReorderQueuedTurn {
            turn_id: news.clone(),
            before: None,
        },
    ] {
        assert!(matches!(
            decide(&s, &refused, 9),
            Err(CommandError::Invalid(_))
        ));
    }
    run(&mut s, Command::CancelQueuedTurn { turn_id: news });
}
