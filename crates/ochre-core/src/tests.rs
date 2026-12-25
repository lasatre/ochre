#![expect(clippy::unwrap_used, reason = "tests")]

use crate::*;

fn run(state: &mut State, cmd: Command) -> Decision {
    let d = decide(state, &cmd, 1).unwrap();
    for e in &d.events {
        state.apply(e);
    }
    d
}

fn setup() -> (State, ThreadId) {
    let mut s = State::default();
    let p = ProjectId::new();
    run(
        &mut s,
        Command::CreateProject {
            project_id: p.clone(),
            name: "".into(),
            root: "C:\\code\\app\\".into(),
        },
    );
    let t = ThreadId::new();
    run(
        &mut s,
        Command::CreateThread {
            thread_id: t.clone(),
            project_id: p,
            title: "".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: Some("Default".into()),
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        },
    );
    (s, t)
}

fn send(s: &mut State, t: &ThreadId) -> (TurnId, Decision) {
    let turn = TurnId::new();
    let d = run(
        s,
        Command::SendMessage {
            thread_id: t.clone(),
            turn_id: turn.clone(),
            item_id: ItemId::new(),
            text: "hi".into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        },
    );
    (turn, d)
}

#[test]
fn project_name_defaults_to_folder_and_paths_conflict() {
    let (s, t) = setup();
    assert_eq!(s.projects.values().next().unwrap().name, "app");
    assert_eq!(s.threads[&t].title, "New thread");
    assert_eq!(s.threads[&t].model, None, "Default is a sentinel");
    let dup = decide(
        &s,
        &Command::CreateProject {
            project_id: ProjectId::new(),
            name: "x".into(),
            root: "C:\\code\\app".into(),
        },
        1,
    );
    assert!(matches!(dup, Err(CommandError::Conflict(_))));
}

#[test]
fn send_queues_turn_and_emits_start() {
    let (mut s, t) = setup();
    let (turn, d) = send(&mut s, &t);
    assert_eq!(s.turns[&turn].status, TurnStatus::Queued);
    assert!(matches!(&d.effects[..], [Effect::StartTurn { .. }]));
    assert_eq!(s.activity(&t), ThreadActivity::Running);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    assert_eq!(s.turns[&turn].status, TurnStatus::Running);
}

#[test]
fn interrupt_before_start_never_starts() {
    let (mut s, t) = setup();
    let (turn, _) = send(&mut s, &t);
    let d = run(
        &mut s,
        Command::Interrupt {
            thread_id: t.clone(),
        },
    );
    assert!(
        matches!(&d.effects[..], [Effect::InterruptTurn { .. }]),
        "the session drops the turn it was handed"
    );
    assert_eq!(s.turns[&turn].status, TurnStatus::Interrupted);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    assert_eq!(s.turns[&turn].status, TurnStatus::Interrupted);
}

#[test]
fn a_provider_retry_still_running_when_its_turn_ends_is_settled_by_how_it_ended() {
    let retry_of = |s: &State, turn: &TurnId| {
        s.items
            .values()
            .find_map(|i| match (&i.kind, &i.turn_id == turn) {
                (ItemKind::ProviderRetry { status, .. }, true) => Some(*status),
                _ => None,
            })
    };
    for (stop, expected) in [(true, RetryStatus::Stopped), (false, RetryStatus::Failed)] {
        let (mut s, t) = setup();
        let (turn, _) = send(&mut s, &t);
        run(
            &mut s,
            Command::MarkTurnStarted {
                turn_id: turn.clone(),
            },
        );
        run(
            &mut s,
            Command::RecordItem {
                item: Item {
                    id: ItemId::new(),
                    thread_id: t.clone(),
                    turn_id: turn.clone(),
                    kind: ItemKind::ProviderRetry {
                        attempt: 2,
                        max_attempts: Some(5),
                        delay_ms: Some(600),
                        status: RetryStatus::Running,
                        message: "Claude API server error.".into(),
                    },
                    created_at: 1,
                },
            },
        );
        assert_eq!(retry_of(&s, &turn), Some(RetryStatus::Running));
        if stop {
            run(
                &mut s,
                Command::Interrupt {
                    thread_id: t.clone(),
                },
            );
        } else {
            run(
                &mut s,
                Command::FinishTurn {
                    turn_id: turn.clone(),
                    status: TurnStatus::Failed {
                        message: "The provider kept failing.".into(),
                    },
                },
            );
        }
        assert_eq!(retry_of(&s, &turn), Some(expected));
    }
}

/// A thread with a running turn and three messages queued behind it.
fn queued_three() -> (State, ThreadId, TurnId, [TurnId; 3]) {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: first.clone(),
        },
    );
    let a = send(&mut s, &t).0;
    let b = send(&mut s, &t).0;
    let c = send(&mut s, &t).0;
    assert!([&a, &b, &c].iter().all(|id| s.turns[*id].waiting));
    (s, t, first, [a, b, c])
}

#[test]
fn a_queued_message_is_edited_and_moved() {
    let (mut s, t, _, [a, b, c]) = queued_three();
    run(
        &mut s,
        Command::EditQueuedTurn {
            turn_id: b.clone(),
            text: "better".into(),
        },
    );
    let text = s.items.values().find_map(|i| match &i.kind {
        ItemKind::UserMessage { text } if i.turn_id == b => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text.as_deref(), Some("better"));
    assert!(
        decide(
            &s,
            &Command::EditQueuedTurn {
                turn_id: b.clone(),
                text: " ".into()
            },
            1
        )
        .is_err()
    );
    // c goes before a; b to the end.
    run(
        &mut s,
        Command::ReorderQueuedTurn {
            turn_id: c.clone(),
            before: Some(a.clone()),
        },
    );
    run(
        &mut s,
        Command::ReorderQueuedTurn {
            turn_id: b.clone(),
            before: None,
        },
    );
    let mut order: Vec<_> = s
        .turns_of(&t)
        .filter(|t| t.waiting)
        .map(|t| (t.queue_order, t.id.clone()))
        .collect();
    order.sort();
    assert_eq!(
        order.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
        vec![c, a, b]
    );
}

#[test]
fn interrupting_a_run_lets_the_queue_go_on_but_stop_holds_it() {
    let (mut s, t, first, [a, _, _]) = queued_three();
    let d = run(
        &mut s,
        Command::InterruptRun {
            thread_id: t.clone(),
            turn_id: Some(first.clone()),
            reason: Some("wrong plan".into()),
        },
    );
    assert_eq!(s.turns[&first].status, TurnStatus::Interrupted);
    assert!(
        d.effects
            .iter()
            .any(|e| matches!(e, Effect::InterruptTurn { .. }))
    );
    assert!(s.items.values().any(|i| matches!(&i.kind, ItemKind::Interrupt { message } if message == "Stopped by an agent: wrong plan")));
    // The first queued message started.
    assert!(!s.turns[&a].waiting);
    // Stop with a reason holds what is left.
    run(
        &mut s,
        Command::Stop {
            thread_id: t.clone(),
            reason: None,
        },
    );
    assert_eq!(s.turns[&a].status, TurnStatus::Interrupted);
    assert!(s.turns_of(&t).filter(|t| t.waiting).all(|t| t.held));
    // Nothing runs: the call changes nothing.
    let d = decide(
        &s,
        &Command::InterruptRun {
            thread_id: t,
            turn_id: None,
            reason: None,
        },
        1,
    )
    .unwrap();
    assert!(d.events.is_empty() && d.effects.is_empty());
}

#[test]
fn finishing_settles_requests_and_tool_calls() {
    let (mut s, t) = setup();
    let (turn, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    let req = RequestId::new();
    run(
        &mut s,
        Command::OpenRequest {
            request: Request {
                id: req.clone(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                native_id: "n1".into(),
                kind: RequestKind::ToolApproval {
                    tool_name: "Write".into(),
                    input: serde_json::json!({}),
                    session_grant: true,
                },
                decision: None,
                created_at: 1,
            },
        },
    );
    let call = ItemId::new();
    run(
        &mut s,
        Command::RecordItem {
            item: Item {
                id: call.clone(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                kind: ItemKind::ToolCall {
                    call_id: "c".into(),
                    name: "Write".into(),
                    input: serde_json::json!({}),
                    output: None,
                    is_error: false,
                },
                created_at: 1,
            },
        },
    );
    assert_eq!(s.activity(&t), ThreadActivity::WaitingOnRequest);
    run(
        &mut s,
        Command::FinishTurn {
            turn_id: turn.clone(),
            status: TurnStatus::Completed,
        },
    );
    assert_eq!(s.activity(&t), ThreadActivity::Idle);
    assert!(matches!(
        s.requests[&req].decision,
        Some(RequestDecision::Deny { .. })
    ));
    assert!(matches!(
        s.items[&call].kind,
        ItemKind::ToolCall { is_error: true, .. }
    ));
    let again = decide(
        &s,
        &Command::RespondRequest {
            request_id: req,
            decision: RequestDecision::Allow,
        },
        2,
    );
    assert!(matches!(again, Err(CommandError::Conflict(_))));
}

#[test]
fn a_turn_blocked_on_a_request_is_not_busy() {
    let (mut s, t) = setup();
    assert!(!s.agents_busy());
    let (turn, _) = send(&mut s, &t);
    assert!(s.agents_busy(), "queued for the provider");
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    assert!(s.agents_busy());
    let req = RequestId::new();
    run(
        &mut s,
        Command::OpenRequest {
            request: Request {
                id: req.clone(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                native_id: "n1".into(),
                kind: RequestKind::ToolApproval {
                    tool_name: "Write".into(),
                    input: serde_json::json!({}),
                    session_grant: true,
                },
                decision: None,
                created_at: 1,
            },
        },
    );
    assert!(!s.agents_busy(), "waiting on the user");
    run(
        &mut s,
        Command::RespondRequest {
            request_id: req,
            decision: RequestDecision::Allow,
        },
    );
    assert!(s.agents_busy(), "answered, the agent works again");
}

#[test]
fn delete_thread_removes_children() {
    let (mut s, t) = setup();
    send(&mut s, &t);
    run(
        &mut s,
        Command::DeleteThread {
            thread_id: t.clone(),
        },
    );
    assert!(s.threads.is_empty() && s.turns.is_empty() && s.items.is_empty());
}

fn complete(s: &mut State, turn: &TurnId, cursor: Option<&str>) {
    run(
        s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    if let Some(c) = cursor {
        run(
            s,
            Command::RecordTurnCursor {
                turn_id: turn.clone(),
                cursor: c.into(),
            },
        );
    }
    run(
        s,
        Command::FinishTurn {
            turn_id: turn.clone(),
            status: TurnStatus::Completed,
        },
    );
}

#[test]
fn rollback_rewinds_to_previous_turn_cursor() {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let (first, _) = send(&mut s, &t);
    complete(&mut s, &first, Some("cursor-1"));
    let (second, _) = send(&mut s, &t);
    complete(&mut s, &second, Some("cursor-2"));
    let (third, _) = send(&mut s, &t);
    complete(&mut s, &third, Some("cursor-3"));

    let d = run(
        &mut s,
        Command::RollbackThread {
            thread_id: t.clone(),
            turn_id: second.clone(),
        },
    );
    assert!(matches!(&d.effects[..], [Effect::StopSession { .. }]));
    assert_eq!(
        s.threads[&t].provider_resume_at.as_deref(),
        Some("cursor-1")
    );
    assert_eq!(s.threads[&t].provider_session_id.as_deref(), Some("sess"));
    assert_eq!(
        s.turns_of(&t).map(|x| x.id.clone()).collect::<Vec<_>>(),
        vec![first]
    );
    assert_eq!(
        s.items_of(&t).count(),
        1,
        "only the first user message is left"
    );

    let (next, _) = send(&mut s, &t);
    run(&mut s, Command::MarkTurnStarted { turn_id: next });
    assert_eq!(
        s.threads[&t].provider_resume_at, None,
        "the rewind applies once"
    );
}

#[test]
fn rollback_of_first_turn_starts_a_fresh_conversation() {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let (first, _) = send(&mut s, &t);
    complete(&mut s, &first, None);
    run(
        &mut s,
        Command::RollbackThread {
            thread_id: t.clone(),
            turn_id: first,
        },
    );
    assert_eq!(s.threads[&t].provider_session_id, None);
    assert_eq!(s.turns_of(&t).count(), 0);
}

#[test]
fn rollback_is_refused_without_cursor_or_while_running() {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    complete(&mut s, &first, None);
    let (second, _) = send(&mut s, &t);
    let running = decide(
        &s,
        &Command::RollbackThread {
            thread_id: t.clone(),
            turn_id: first.clone(),
        },
        1,
    );
    assert!(matches!(running, Err(CommandError::Conflict(_))));
    complete(&mut s, &second, Some("c2"));
    let no_cursor = decide(
        &s,
        &Command::RollbackThread {
            thread_id: t.clone(),
            turn_id: second,
        },
        1,
    );
    assert!(
        matches!(no_cursor, Err(CommandError::Invalid(_))),
        "turn 1 has no cursor to resume at"
    );
}

#[test]
fn fork_copies_history_and_branches_the_conversation_once() {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let (first, _) = send(&mut s, &t);
    complete(&mut s, &first, Some("c1"));
    let (second, _) = send(&mut s, &t);
    complete(&mut s, &second, Some("c2"));

    let fork = ThreadId::new();
    let cmd = |up_to: &TurnId| Command::ForkThread {
        source: t.clone(),
        up_to: up_to.clone(),
        new_thread_id: fork.clone(),
        title: String::new(),
        grouped: false,
    };
    run(&mut s, cmd(&first));
    let f = &s.threads[&fork];
    assert_eq!(f.title, "New thread (fork)");
    assert_eq!(
        (
            f.provider_session_id.as_deref(),
            f.provider_resume_at.as_deref(),
            f.provider_fork
        ),
        (Some("sess"), Some("c1"), true)
    );
    assert_eq!(s.turns_of(&fork).count(), 1);
    assert_eq!(s.items_of(&fork).count(), 1);
    assert_eq!(s.turns_of(&t).count(), 2, "the source is untouched");

    let (next, _) = send(&mut s, &fork);
    run(&mut s, Command::MarkTurnStarted { turn_id: next });
    assert!(!s.threads[&fork].provider_fork && s.threads[&fork].provider_resume_at.is_none());
    assert!(
        matches!(decide(&s, &cmd(&first), 1), Err(CommandError::Conflict(_))),
        "id already used"
    );
}

#[test]
fn import_merges_known_roots_keeps_timestamps_and_is_idempotent() {
    let (mut s, _) = setup();
    let existing = s.projects.keys().next().unwrap().clone();
    let (known, fresh) = (ProjectId::new(), ProjectId::new());
    let project = |id: &ProjectId, root: &str| Project {
        id: id.clone(),
        name: "p".into(),
        root: root.into(),
        created_at: 5,
        scripts: Vec::new(),
        pinned_at: None,
        archived_at: None,
        icon: None,
        favicon_path: None,
        tracked_folders: Default::default(),
    };
    let thread = ThreadId::new();
    let turn = TurnId::new();
    let cmd = Command::ImportHistory {
        projects: vec![
            project(&known, "C:/code/app"),
            project(&fresh, "C:/code/other"),
        ],
        threads: vec![Thread {
            id: thread.clone(),
            project_id: known.clone(),
            title: "old work".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            provider_session_id: Some("s".into()),
            provider_resume_at: None,
            provider_fork: false,
            parked_sessions: Vec::new(),
            set_aside: None,
            context_boundary: None,
            recover_context: false,
            pending_context: None,
            forked_from: None,
            track: Default::default(),
            worktree: None,
            context: None,
            usage_limit: None,
            goal: None,
            shelf: Default::default(),
            tool_overrides: Default::default(),
            delegated_from: None,
            provider_subagent: None,
            side_chat: None,
            workflow: None,
            pull_requests: Vec::new(),
            issues: Vec::new(),
            group: None,
            archived: false,
            created_at: 7,
            updated_at: 9,
        }],
        turns: vec![Turn {
            id: turn.clone(),
            thread_id: thread.clone(),
            status: TurnStatus::Completed,
            created_at: 7,
            started_at: Some(7),
            ended_at: Some(8),
            checkpoint_before: None,
            checkpoint_after: None,
            cancelled_steers: Vec::new(),
            provider_cursor: None,
            output: Default::default(),
            continuation: false,
            waiting: false,
            held: false,
            queue_order: None,
            idle_compaction: None,
            scheduled_task_id: None,
            notification: None,
            provider: None,
            provider_instance: None,
            selection: None,
            folder_checkpoints: Default::default(),
            checkpoint_root: None,
            own_session: false,
        }],
        items: vec![Item {
            id: ItemId::new(),
            thread_id: thread.clone(),
            turn_id: turn.clone(),
            kind: ItemKind::UserMessage { text: "hi".into() },
            created_at: 7,
        }],
    };
    run(&mut s, cmd.clone());
    assert_eq!(
        s.projects.len(),
        2,
        "C:/code/app merged into the existing project"
    );
    assert_eq!(s.threads[&thread].project_id, existing);
    assert_eq!(s.turns[&turn].ended_at, Some(8), "timestamps are kept");
    assert!(
        decide(&s, &cmd, 2).unwrap().events.is_empty(),
        "a second import adds nothing"
    );

    // An import from before folders came along is put right, unless the thread went on since.
    let mut better = cmd.clone();
    let Command::ImportHistory { threads, .. } = &mut better else {
        unreachable!()
    };
    threads[0].worktree = Some(WorktreeRef {
        path: "C:/t3/scratch/one".into(),
        branch: String::new(),
        base_ref: String::new(),
        task_folder: None,
    });
    let mut later = s.clone();
    run(&mut s, better.clone());
    assert_eq!(s.thread_cwd(&thread).as_deref(), Some("C:/t3/scratch/one"));
    assert!(decide(&s, &better, 2).unwrap().events.is_empty());
    send(&mut later, &thread);
    run(&mut later, better);
    assert!(later.threads[&thread].worktree.is_none());
}

#[test]
fn recovery_requeues_unstarted_turns_and_continues_running_ones_with_a_loop_guard() {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let (queued, _) = send(&mut s, &t);
    let plan = recovery(&s, 10);
    assert!(matches!(&plan[..], [Command::RequeueTurn { turn_id }] if turn_id == &queued));
    let d = decide(&s, &plan[0], 10).unwrap();
    assert!(matches!(&d.effects[..], [Effect::StartTurn { text, .. }] if text == "hi"));

    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: queued.clone(),
        },
    );
    let plan = recovery(&s, 10);
    assert!(matches!(
        &plan[..],
        [
            Command::FinishTurn { .. },
            Command::ContinueAfterRestart { .. }
        ]
    ));
    for c in plan {
        run(&mut s, c);
    }
    assert!(s.turns_of(&t).last().unwrap().continuation);

    // Two more crashes in a row reach the limit of three continuations.
    for _ in 0..2 {
        let open = s.open_turn(&t).unwrap().id.clone();
        run(&mut s, Command::MarkTurnStarted { turn_id: open });
        let plan = recovery(&s, 10);
        assert!(
            plan.iter()
                .any(|c| matches!(c, Command::ContinueAfterRestart { .. }))
        );
        for c in plan {
            run(&mut s, c);
        }
    }
    let open = s.open_turn(&t).unwrap().id.clone();
    run(&mut s, Command::MarkTurnStarted { turn_id: open });
    let plan = recovery(&s, 10);
    assert!(
        matches!(&plan[..], [Command::FinishTurn { .. }]),
        "loop guard stops a fourth: {plan:?}"
    );
}

#[test]
fn recovery_does_not_continue_a_settled_or_snoozed_thread() {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let (turn, _) = send(&mut s, &t);
    run(&mut s, Command::MarkTurnStarted { turn_id: turn });
    let shelf = s.threads[&t].shelf.clone();
    s.threads.get_mut(&t).expect("thread").shelf = shelf.snoozed(None, 0);
    assert!(matches!(&recovery(&s, 1)[..], [Command::FinishTurn { .. }]));
    s.threads.get_mut(&t).expect("thread").shelf = shelf.snoozed(Some(0), 0).woken();
    assert_eq!(recovery(&s, 1).len(), 2, "a woken thread continues");
}

#[test]
fn recovery_does_not_continue_a_conversation_that_never_started() {
    let (mut s, t) = setup();
    let (turn, _) = send(&mut s, &t);
    run(&mut s, Command::MarkTurnStarted { turn_id: turn });
    assert!(
        matches!(&recovery(&s, 1)[..], [Command::FinishTurn { .. }]),
        "no session id to resume"
    );
}

#[test]
fn follow_ups_queue_behind_the_running_turn_and_start_in_order() {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: first.clone(),
        },
    );
    let (second, d) = send(&mut s, &t);
    assert!(d.effects.is_empty(), "a follow-up waits");
    assert!(s.turns[&second].waiting);
    let (third, _) = send(&mut s, &t);
    let d = run(
        &mut s,
        Command::FinishTurn {
            turn_id: first,
            status: TurnStatus::Completed,
        },
    );
    assert!(
        matches!(&d.effects[..], [Effect::StartTurn { turn_id, .. }] if turn_id == &second),
        "the next queued message starts: {:?}",
        d.effects
    );
    assert!(!s.turns[&second].waiting);
    assert!(s.turns[&third].waiting);
}

#[test]
fn stop_holds_the_queue_until_resumed() {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: first.clone(),
        },
    );
    let (queued, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::Interrupt {
            thread_id: t.clone(),
        },
    );
    run(
        &mut s,
        Command::FinishTurn {
            turn_id: first.clone(),
            status: TurnStatus::Interrupted,
        },
    );
    assert_eq!(s.turns[&first].status, TurnStatus::Interrupted);
    assert!(s.turns[&queued].held, "the queue is held, not dropped");
    assert_eq!(s.turns[&queued].status, TurnStatus::Queued);
    let (later, d) = send(&mut s, &t);
    assert!(
        d.effects.is_empty() && s.turns[&later].held,
        "it joins the held queue"
    );
    let d = run(
        &mut s,
        Command::ResumeQueue {
            thread_id: t.clone(),
        },
    );
    assert!(matches!(&d.effects[..], [Effect::StartTurn { turn_id, .. }] if turn_id == &queued));
    assert!(!s.turns[&later].held && s.turns[&later].waiting);
}

#[test]
fn queued_messages_steer_start_or_cancel() {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: first.clone(),
        },
    );
    let (queued, _) = send(&mut s, &t);
    let d = run(
        &mut s,
        Command::SteerQueuedTurn {
            turn_id: queued.clone(),
        },
    );
    assert!(matches!(&d.effects[..], [Effect::SteerTurn { turn_id, .. }] if turn_id == &first));
    assert!(!s.turns.contains_key(&queued));
    assert_eq!(
        s.items.values().filter(|i| i.turn_id == first).count(),
        2,
        "the message joined the running turn"
    );
    let (other, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::CancelQueuedTurn {
            turn_id: other.clone(),
        },
    );
    assert!(!s.turns.contains_key(&other));
    let d = run(
        &mut s,
        Command::SteerMessage {
            thread_id: t.clone(),
            item_id: ItemId::new(),
            text: "also".into(),
            by_user: true,
            notification: None,
        },
    );
    assert!(matches!(&d.effects[..], [Effect::SteerTurn { .. }]));
    run(
        &mut s,
        Command::FinishTurn {
            turn_id: first,
            status: TurnStatus::Completed,
        },
    );
    assert!(
        decide(
            &s,
            &Command::SteerMessage {
                thread_id: t.clone(),
                item_id: ItemId::new(),
                text: "late".into(),
                by_user: true,
                notification: None,
            },
            0
        )
        .is_err()
    );
}

#[test]
fn shelves_follow_t3_and_a_new_message_brings_a_thread_back() {
    let (mut s, t) = setup();
    let shelf = |s: &State| s.threads[&t].shelf.clone();
    let pinned = shelf(&s).pinned(0);
    run(
        &mut s,
        Command::SetThreadShelf {
            thread_id: t.clone(),
            shelf: pinned,
        },
    );
    assert_eq!(shelf(&s).pin, Some(0));
    let settled = shelf(&s).settled(5);
    assert_eq!(settled.pin, None, "settling unpins");
    run(
        &mut s,
        Command::SetThreadShelf {
            thread_id: t.clone(),
            shelf: settled,
        },
    );
    let snoozed = shelf(&s).snoozed(Some(100), 0);
    assert_eq!(snoozed.settled_at, None, "snoozing unsettles");
    assert!(snoozed.sleeping(99) && !snoozed.sleeping(100));
    assert!(shelf(&s).snoozed(None, 0).sleeping(i64::MAX));
    run(
        &mut s,
        Command::SetThreadShelf {
            thread_id: t.clone(),
            shelf: snoozed.pinned(-1),
        },
    );
    let before = s.threads[&t].updated_at;
    send(&mut s, &t);
    assert_eq!(
        shelf(&s),
        Shelf {
            pin: Some(-1),
            ..Shelf::default()
        }
    );
    assert!(s.threads[&t].updated_at >= before);
}

#[test]
fn worktree_branch_follows_renames_and_needs_a_worktree() {
    let (mut s, local) = setup();
    let set = |t: &ThreadId, b: &str| Command::SetWorktreeBranch {
        thread_id: t.clone(),
        branch: b.into(),
    };
    assert!(matches!(
        decide(&s, &set(&local, "x"), 1),
        Err(CommandError::Invalid(_))
    ));
    let t = ThreadId::new();
    let project_id = s.threads[&local].project_id.clone();
    run(
        &mut s,
        Command::CreateThread {
            thread_id: t.clone(),
            project_id,
            title: "".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: Some(WorktreeRef {
                path: "C:/wt/a".into(),
                branch: "ochre/1a2b3c4d".into(),
                base_ref: "main".into(),
                task_folder: Default::default(),
            }),
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        },
    );
    let d = run(&mut s, set(&t, "ochre/fix-login"));
    assert_eq!(d.events.len(), 1);
    let w = s.threads[&t].worktree.as_ref().unwrap();
    assert_eq!(
        (w.branch.as_str(), w.base_ref.as_str()),
        ("ochre/fix-login", "main")
    );
    assert!(
        run(&mut s, set(&t, "ochre/fix-login")).events.is_empty(),
        "no-op"
    );
}

#[test]
fn a_thread_moves_between_worktrees_only_when_idle() {
    let (mut s, t) = setup();
    let wt = WorktreeRef {
        path: "C:/wt/fix".into(),
        branch: "fix".into(),
        base_ref: "main".into(),
        task_folder: Default::default(),
    };
    let set = |w: Option<WorktreeRef>| Command::SetThreadWorktree {
        thread_id: t.clone(),
        worktree: w,
    };
    let d = run(&mut s, set(Some(wt.clone())));
    assert!(matches!(&d.effects[..], [Effect::StopSession { .. }]));
    assert_eq!(s.thread_cwd(&t).as_deref(), Some("C:/wt/fix"));
    assert!(run(&mut s, set(Some(wt))).events.is_empty(), "no-op");
    send(&mut s, &t);
    assert!(matches!(
        decide(&s, &set(None), 1),
        Err(CommandError::Conflict(_))
    ));
}

#[test]
fn adopting_a_folder_moves_the_thread_without_changing_its_cwd() {
    let (mut s, t) = setup();
    let scratch = s.threads[&t].project_id.clone();
    let folder = "C:/scratch/2026-12-03-fix-abcd1234";
    run(
        &mut s,
        Command::SetThreadWorktree {
            thread_id: t.clone(),
            worktree: Some(WorktreeRef {
                path: folder.into(),
                branch: String::new(),
                base_ref: String::new(),
                task_folder: Default::default(),
            }),
        },
    );
    let adopt = |project_id: &ProjectId| Command::AdoptThreadFolder {
        thread_id: t.clone(),
        project_id: project_id.clone(),
    };
    let target = ProjectId::new();
    assert!(
        matches!(decide(&s, &adopt(&target), 1), Err(CommandError::Conflict(m)) if m.contains("cannot move to missing project"))
    );
    run(
        &mut s,
        Command::CreateProject {
            project_id: target.clone(),
            name: "Fix".into(),
            root: "C:/elsewhere".into(),
        },
    );
    assert!(
        matches!(decide(&s, &adopt(&target), 1), Err(CommandError::Conflict(m)) if m.ends_with("does not work in C:/elsewhere."))
    );
    let own = ProjectId::new();
    run(
        &mut s,
        Command::CreateProject {
            project_id: own.clone(),
            name: "Fix".into(),
            root: folder.into(),
        },
    );
    send(&mut s, &t);
    assert!(
        matches!(decide(&s, &adopt(&own), 1), Err(CommandError::Conflict(m)) if m.ends_with("still has work in progress. Finish or stop it first."))
    );
    s.turns.clear();
    run(&mut s, adopt(&own));
    assert_eq!(s.threads[&t].project_id, own);
    assert_eq!(s.threads[&t].worktree, None);
    assert_eq!(s.thread_cwd(&t).as_deref(), Some(folder));
    assert!(run(&mut s, adopt(&own)).events.is_empty(), "idempotent");
    assert_ne!(scratch, own);
}

#[test]
fn project_scripts_get_t3_ids_and_one_setup_role() {
    let (mut s, _) = setup();
    let project_id = s.projects.keys().next().unwrap().clone();
    let script = |id: &str, name: &str, setup: bool| ProjectScript {
        id: id.into(),
        name: name.into(),
        command: " bun test ".into(),
        icon: ScriptIcon::Test,
        run_on_worktree_create: setup,
        keybinding: Some("".into()),
        ..Default::default()
    };
    run(
        &mut s,
        Command::SetProjectScripts {
            project_id: project_id.clone(),
            scripts: vec![
                script("", "Run Tests!", true),
                script("run-tests", "Run tests", true),
                script("Bad Id", "Lint", false),
            ],
        },
    );
    let scripts = &s.projects[&project_id].scripts;
    let ids: Vec<&str> = scripts.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["run-tests", "run-tests-2", "lint"]);
    assert_eq!(scripts[0].command, "bun test");
    assert!(scripts[0].run_on_worktree_create);
    assert!(!scripts[1].run_on_worktree_create);
    assert_eq!(scripts[0].keybinding, None);

    let empty = ProjectScript {
        command: " ".into(),
        ..script("x", "x", false)
    };
    let err = decide(
        &s,
        &Command::SetProjectScripts {
            project_id,
            scripts: vec![empty],
        },
        1,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        CommandError::Invalid("Command is required.".into()).to_string()
    );
}

#[test]
fn script_ids_follow_t3() {
    assert_eq!(normalize_script_id("  Dev Server  "), "dev-server");
    assert_eq!(normalize_script_id("!!!"), "script");
    assert_eq!(
        normalize_script_id("a very long name for a script indeed"),
        "a-very-long-name-for-a-s"
    );
    assert_eq!(next_script_id("Test", ["test", "test-2"]), "test-3");
}

#[test]
fn answering_questions_and_pinning_wake_a_snoozed_thread() {
    let (mut s, t) = setup();
    let (turn, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    s.threads.get_mut(&t).expect("thread").shelf = Shelf::default().snoozed(Some(i64::MAX), 5);
    let req = RequestId::new();
    let question = Question {
        question: "Which?".into(),
        header: String::new(),
        options: vec![],
        multi_select: false,
        initial_answer: None,
        min_selections: None,
    };
    run(
        &mut s,
        Command::OpenRequest {
            request: Request {
                id: req.clone(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                native_id: "n1".into(),
                kind: RequestKind::Questions {
                    questions: vec![question],
                },
                decision: None,
                created_at: 9,
            },
        },
    );
    run(
        &mut s,
        Command::RespondRequest {
            request_id: req,
            decision: RequestDecision::Answer {
                answers: [("Which?".to_owned(), "This".to_owned())].into(),
            },
        },
    );
    assert_eq!(s.threads[&t].shelf.snooze, None);
    let shelf = Shelf::default().snoozed(None, 5).pinned(0);
    assert_eq!(shelf.snooze, None, "pinning wakes it");
}

#[test]
fn a_question_that_needs_two_options_refuses_one() {
    let (mut s, t) = setup();
    let (turn, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    let req = RequestId::new();
    let option = |label: &str| QuestionOption {
        label: label.into(),
        description: String::new(),
    };
    let question = Question {
        question: "Which?".into(),
        options: vec![option("Web"), option("Web, old"), option("Mobile")],
        multi_select: true,
        min_selections: Some(2),
        ..Default::default()
    };
    run(
        &mut s,
        Command::OpenRequest {
            request: Request {
                id: req.clone(),
                thread_id: t.clone(),
                turn_id: turn,
                native_id: "n1".into(),
                kind: RequestKind::Questions {
                    questions: vec![question],
                },
                decision: None,
                created_at: 9,
            },
        },
    );
    let answer = |text: &str| Command::RespondRequest {
        request_id: req.clone(),
        decision: RequestDecision::Answer {
            answers: [("Which?".to_owned(), text.to_owned())].into(),
        },
    };
    for few in ["Web", "something else, and more"] {
        let error = decide(&s, &answer(few), 1).unwrap_err().to_string();
        assert!(error.contains("pick at least 2"), "{few}: {error}");
    }
    assert!(decide(&s, &answer("Web, Mobile"), 1).is_ok());
}

#[test]
fn a_restart_ends_the_background_tasks_of_the_process_that_is_gone() {
    let (mut s, t) = setup();
    let before = s.threads[&t].updated_at;
    let work = BackgroundWork {
        tasks: vec![BackgroundTask {
            id: "b1".into(),
            kind: BackgroundKind::Command,
            label: Some("Run the tests".into()),
            command: None,
            call_id: None,
            turn_id: None,
            started_at: 5,
            awaited: false,
            needs_user: false,
        }],
        turn_over: false,
    };
    let record = |work| Command::RecordBackgroundWork {
        thread_id: t.clone(),
        work,
    };
    run(&mut s, record(work.clone()));
    assert_eq!(s.threads[&t].track.background, work);
    // Neither news for the user nor a reason to move the thread up.
    assert_eq!(s.threads[&t].updated_at, before);
    assert!(decide(&s, &record(work), 9).unwrap().events.is_empty());
    let plan = recovery(&s, 10);
    assert_eq!(plan, [record(BackgroundWork::default())]);
}

#[test]
fn a_restart_names_the_background_work_it_cancelled() {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let (turn, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    run(
        &mut s,
        Command::RecordItem {
            item: Item {
                id: ItemId::new(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                kind: ItemKind::ToolCall {
                    call_id: "c1".into(),
                    name: "Bash".into(),
                    input: serde_json::json!({ "command": "npm   run dev", "run_in_background": true }),
                    output: Some("Command running in background".into()),
                    is_error: false,
                },
                created_at: 2,
            },
        },
    );
    let plan = recovery(&s, 10);
    let note = plan
        .iter()
        .find_map(|c| match c {
            Command::ContinueAfterRestart { note, .. } => Some(note.clone()),
            _ => None,
        })
        .unwrap();
    assert!(note.starts_with("Note: Ochre restarted, and this background work was cancelled"));
    assert!(note.ends_with("\n- shell: npm run dev"), "{note}");
}

// ---- Side chats (T3's `thread.fork` with `sideChat`) ----

fn say(s: &mut State, t: &ThreadId, text: &str) -> TurnId {
    let turn = TurnId::new();
    run(
        s,
        Command::SendMessage {
            thread_id: t.clone(),
            turn_id: turn.clone(),
            item_id: ItemId::new(),
            text: text.into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        },
    );
    turn
}

fn item(s: &mut State, t: &ThreadId, turn: &TurnId, kind: ItemKind) {
    run(
        s,
        Command::RecordItem {
            item: Item {
                id: ItemId::new(),
                thread_id: t.clone(),
                turn_id: turn.clone(),
                kind,
                created_at: 2,
            },
        },
    );
}

fn side_chat_of(s: &mut State, parent: &ThreadId, can_fork: bool) -> ThreadId {
    let id = ThreadId::new();
    run(
        s,
        Command::StartSideChat {
            source: parent.clone(),
            new_thread_id: id.clone(),
            title: "Side chat".into(),
            model: None,
            can_fork,
        },
    );
    id
}

/// A parent with a session and one finished turn (cursor `c1`).
fn parent_with_a_turn() -> (State, ThreadId) {
    let (mut s, t) = setup();
    run(
        &mut s,
        Command::RecordProviderSession {
            thread_id: t.clone(),
            session_id: "sess".into(),
        },
    );
    let first = say(&mut s, &t, "first question");
    complete(&mut s, &first, Some("c1"));
    (s, t)
}

#[test]
fn a_side_chat_cannot_start_another_and_a_subagent_cannot_start_one() {
    let (mut s, t) = parent_with_a_turn();
    let side = side_chat_of(&mut s, &t, true);
    let again = decide(
        &s,
        &Command::StartSideChat {
            source: side.clone(),
            new_thread_id: ThreadId::new(),
            title: String::new(),
            model: None,
            can_fork: true,
        },
        1,
    );
    assert_eq!(
        again.unwrap_err().to_string(),
        "invalid: A side chat cannot start another side chat."
    );
    s.threads.get_mut(&t).unwrap().provider_subagent = Some(ProviderSubagent {
        parent_thread_id: ThreadId::new(),
        tool_use_id: "tu".into(),
        native_id: None,
    });
    let child = decide(
        &s,
        &Command::StartSideChat {
            source: t.clone(),
            new_thread_id: ThreadId::new(),
            title: String::new(),
            model: None,
            can_fork: true,
        },
        1,
    );
    assert_eq!(
        child.unwrap_err().to_string(),
        "invalid: A subagent cannot start a side chat."
    );
    assert!(matches!(
        decide(
            &s,
            &Command::StartSideChat {
                source: ThreadId::new(),
                new_thread_id: ThreadId::new(),
                title: String::new(),
                model: None,
                can_fork: true,
            },
            1
        ),
        Err(CommandError::NotFound(_))
    ));
}

#[test]
fn a_side_chat_branches_the_conversation_natively_when_it_can_else_leans_on_the_digest() {
    let (mut s, t) = parent_with_a_turn();
    s.threads.get_mut(&t).unwrap().model = Some("opus".into());
    let side = side_chat_of(&mut s, &t, true);
    let c = &s.threads[&side];
    assert_eq!(c.title, "Side chat");
    assert_eq!(c.project_id, s.threads[&t].project_id);
    assert_eq!(c.model.as_deref(), Some("opus"));
    assert_eq!(
        (
            c.provider_session_id.as_deref(),
            c.provider_resume_at.as_deref(),
            c.provider_fork
        ),
        (Some("sess"), Some("c1"), true)
    );
    let lineage = c.side_chat.as_ref().unwrap();
    assert_eq!(lineage.parent_thread_id, t);
    assert_eq!(lineage.root_thread_id, t);
    assert!(lineage.source_turn_id.is_some() && lineage.context_pending);
    assert_eq!(
        s.turns_of(&side).count(),
        0,
        "it shows none of the parent's history"
    );
    assert!(!c.is_listed() && s.threads[&t].is_listed());

    // The provider cannot rewind: no session shared. A fresh session is handed the parent's
    // history through its latest stable turn (a portable fork), then the digest after it.
    let portable = side_chat_of(&mut s, &t, false);
    let c = &s.threads[&portable];
    assert_eq!(
        (
            c.provider_session_id.clone(),
            c.provider_resume_at.clone(),
            c.provider_fork
        ),
        (None, None, false)
    );
    assert_eq!(c.pending_context, Some(PendingContext::Fork));
    assert!(c.side_chat.as_ref().unwrap().source_turn_id.is_some());

    // A parent without a stable turn (still on its first) has only the digest.
    let (mut fresh, p) = setup();
    say(&mut fresh, &p, "going");
    let early = side_chat_of(&mut fresh, &p, true);
    let c = &fresh.threads[&early];
    assert!(c.provider_session_id.is_none() && !c.provider_fork);
    assert_eq!(c.side_chat.as_ref().unwrap().source_turn_id, None);

    // A latest turn with no cursor cannot be branched at either.
    let (mut nocursor, p) = setup();
    run(
        &mut nocursor,
        Command::RecordProviderSession {
            thread_id: p.clone(),
            session_id: "sess".into(),
        },
    );
    let turn = say(&mut nocursor, &p, "hi");
    complete(&mut nocursor, &turn, None);
    let side = side_chat_of(&mut nocursor, &p, true);
    assert!(!nocursor.threads[&side].provider_fork);
}

#[test]
fn the_digest_is_the_parents_activity_since_the_branch_point_and_goes_out_once() {
    let (mut s, t) = parent_with_a_turn();
    let side = side_chat_of(&mut s, &t, true);
    // The parent keeps going after the side chat opened.
    let second = say(&mut s, &t, "second\n   request");
    item(
        &mut s,
        &t,
        &second,
        ItemKind::AssistantText {
            text: "on it".into(),
        },
    );
    item(
        &mut s,
        &t,
        &second,
        ItemKind::ToolCall {
            call_id: "c".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo  test" }),
            output: None,
            is_error: false,
        },
    );
    item(
        &mut s,
        &t,
        &second,
        ItemKind::ToolCall {
            call_id: "d".into(),
            name: "Edit".into(),
            input: serde_json::json!({ "file_path": "src/lib.rs" }),
            output: None,
            is_error: false,
        },
    );
    item(
        &mut s,
        &t,
        &second,
        ItemKind::ToolCall {
            call_id: "e".into(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": "src/lib.rs" }),
            output: None,
            is_error: false,
        },
    );
    let text = side_chat::prompt_with_context(&s, &s.threads[&side], "what is it doing?").unwrap();
    assert_eq!(
        text,
        format!(
            "You are in a side chat beside the main thread. The main thread may still be running in the same worktree. Answer the user's questions; do not continue or redo the main thread's task.\n\n\
             Main thread activity since this side chat's starting point:\n\
             - User: second request\n\
             - Assistant: on it\n\
             - Command: cargo test\n\
             - File change: src/lib.rs\n\n\
             Use thread_read on thread {t} to see the main thread's live state.\n\n\
             User message:\nwhat is it doing?"
        )
    );

    // Slash commands wait for a message that sends a prompt.
    assert_eq!(
        side_chat::prompt_with_context(&s, &s.threads[&side], "/compact"),
        None
    );
    let slash = say(&mut s, &side, "/compact");
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: slash.clone(),
        },
    );
    assert!(s.threads[&side].side_chat.as_ref().unwrap().context_pending);
    complete(&mut s, &slash, None);

    // The first prompted message carries it; once started, it is not sent again.
    let ask = say(&mut s, &side, "hello");
    assert!(side_chat::prompt_with_context(&s, &s.threads[&side], "hello").is_some());
    run(&mut s, Command::MarkTurnStarted { turn_id: ask });
    let after = &s.threads[&side];
    assert!(!after.side_chat.as_ref().unwrap().context_pending && !after.provider_fork);
    assert_eq!(side_chat::prompt_with_context(&s, after, "again"), None);
}

#[test]
fn an_empty_parent_still_gets_the_framing_note_and_a_reset_retires_the_context() {
    let (mut s, t) = setup();
    let side = side_chat_of(&mut s, &t, true);
    let text = side_chat::prompt_with_context(&s, &s.threads[&side], "q").unwrap();
    assert!(!text.contains("Main thread activity"));
    assert!(text.starts_with("You are in a side chat beside the main thread."));
    assert!(text.ends_with(&format!(
        "Use thread_read on thread {t} to see the main thread's live state.\n\nUser message:\nq"
    )));
    run(
        &mut s,
        Command::ResetProviderSession {
            thread_id: side.clone(),
            clear: true,
        },
    );
    assert_eq!(
        side_chat::prompt_with_context(&s, &s.threads[&side], "q"),
        None
    );
}

#[test]
fn the_digest_keeps_the_newest_lines_within_8000_characters() {
    let parent = ThreadId::new();
    let lines: Vec<String> = (0..200)
        .map(|n| format!("- User: {n:03} {}", "x".repeat(100)))
        .collect();
    let text = side_chat::context_text(&parent, &lines);
    assert!(text.encode_utf16().count() <= 8_000, "{}", text.len());
    assert!(text.contains("- Earlier items truncated."));
    assert!(text.contains("199 xxx") && !text.contains("- User: 000 "));
    let kept: Vec<&str> = text.lines().filter(|l| l.starts_with("- User: ")).collect();
    assert!(kept.windows(2).all(|w| w[0] < w[1]), "oldest first");
    assert_eq!(kept.last().unwrap(), lines.last().unwrap());
    // Short digests are whole, with no truncation line.
    let short = side_chat::context_text(&parent, &lines[..2]);
    assert!(!short.contains("truncated") && short.contains(&lines[0]) && short.contains(&lines[1]));
    // A long message is cut at 240 characters with "...".
    let long = Item {
        id: ItemId::new(),
        thread_id: parent.clone(),
        turn_id: TurnId::new(),
        kind: ItemKind::AssistantText {
            text: "y".repeat(500),
        },
        created_at: 1,
    };
    let line = side_chat::summarize_item(&long).unwrap();
    assert_eq!(line, format!("- Assistant: {}...", "y".repeat(237)));
}

#[test]
fn only_the_first_message_replaces_the_title_and_a_rename_keeps_it() {
    let (mut s, t) = setup();
    let side = side_chat_of(&mut s, &t, true);
    assert!(
        s.threads[&side]
            .side_chat
            .as_ref()
            .unwrap()
            .title_from_first_message
    );
    run(
        &mut s,
        Command::RenameThread {
            thread_id: side.clone(),
            title: "Kept".into(),
        },
    );
    assert!(
        !s.threads[&side]
            .side_chat
            .as_ref()
            .unwrap()
            .title_from_first_message
    );
}

#[test]
fn deleting_the_parent_takes_its_side_chats_and_their_nested_subagents() {
    let (mut s, t) = parent_with_a_turn();
    let a = side_chat_of(&mut s, &t, true);
    let b = side_chat_of(&mut s, &t, true);
    let turn = say(&mut s, &a, "work");
    complete(&mut s, &turn, None);
    // A subagent of the first side chat, and an unrelated thread that stays.
    let project = s.threads[&t].project_id.clone();
    let nested = ThreadId::new();
    run(
        &mut s,
        Command::CreateThread {
            thread_id: nested.clone(),
            project_id: project.clone(),
            title: "sub".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: Some(Delegation {
                parent_thread_id: a.clone(),
                wake: true,
                delivered: false,
            }),
            group: None,
        },
    );
    let other = ThreadId::new();
    run(
        &mut s,
        Command::CreateThread {
            thread_id: other.clone(),
            project_id: project,
            title: "other".into(),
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
    let d = run(
        &mut s,
        Command::DeleteThread {
            thread_id: t.clone(),
        },
    );
    let deleted: Vec<_> = d
        .events
        .iter()
        .filter_map(|e| match e {
            Event::ThreadDeleted { thread_id } => Some(thread_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(deleted[0], t, "the parent first");
    for id in [&a, &b, &nested] {
        assert!(deleted.contains(id), "{id}");
        assert!(!s.threads.contains_key(id));
    }
    assert!(s.threads.contains_key(&other) && s.turns_of(&a).next().is_none());
    // Deleting a side chat alone leaves its parent.
    let (mut s, t) = setup();
    let side = side_chat_of(&mut s, &t, true);
    run(
        &mut s,
        Command::DeleteThread {
            thread_id: side.clone(),
        },
    );
    assert!(s.threads.contains_key(&t) && !s.threads.contains_key(&side));
}

#[test]
fn archiving_the_parent_archives_idle_side_chats_and_unarchive_restores_only_those() {
    let (mut s, t) = setup();
    let taken = side_chat_of(&mut s, &t, true);
    let before = side_chat_of(&mut s, &t, true);
    let busy = side_chat_of(&mut s, &t, true);
    // One archived on its own earlier, one still working.
    run(
        &mut s,
        Command::SetThreadArchived {
            thread_id: before.clone(),
            archived: true,
        },
    );
    say(&mut s, &busy, "running");
    run(
        &mut s,
        Command::SetThreadArchived {
            thread_id: t.clone(),
            archived: true,
        },
    );
    assert!(s.threads[&t].archived && s.threads[&taken].archived);
    assert!(
        !s.threads[&busy].archived,
        "a working side chat stays active"
    );
    assert!(
        s.threads[&taken]
            .side_chat
            .as_ref()
            .unwrap()
            .archived_with_parent
    );
    assert!(
        !s.threads[&before]
            .side_chat
            .as_ref()
            .unwrap()
            .archived_with_parent
    );
    run(
        &mut s,
        Command::SetThreadArchived {
            thread_id: t.clone(),
            archived: false,
        },
    );
    assert!(!s.threads[&t].archived && !s.threads[&taken].archived);
    assert!(
        s.threads[&before].archived,
        "archived before the parent: stays archived"
    );
    assert!(
        !s.threads[&taken]
            .side_chat
            .as_ref()
            .unwrap()
            .archived_with_parent
    );
}

#[test]
fn delete_if_unused_keeps_a_thread_with_any_message() {
    let (mut s, t) = setup();
    let empty = side_chat_of(&mut s, &t, true);
    let used = side_chat_of(&mut s, &t, true);
    say(&mut s, &used, "hello");
    let d = run(
        &mut s,
        Command::DeleteThreadIfUnused {
            thread_id: used.clone(),
        },
    );
    assert!(d.events.is_empty() && d.effects.is_empty() && s.threads.contains_key(&used));
    run(
        &mut s,
        Command::DeleteThreadIfUnused {
            thread_id: empty.clone(),
        },
    );
    assert!(!s.threads.contains_key(&empty));
    let missing = run(&mut s, Command::DeleteThreadIfUnused { thread_id: empty });
    assert!(missing.events.is_empty(), "already gone: nothing to do");
}

#[test]
fn an_idle_side_chat_that_only_answered_questions_leaves_the_folder_alone() {
    let (mut s, t) = parent_with_a_turn();
    let side = side_chat_of(&mut s, &t, true);
    assert!(side_chat::only_answered_questions(&s, &s.threads[&side]));
    let turn = say(&mut s, &side, "what is this?");
    assert!(
        !side_chat::only_answered_questions(&s, &s.threads[&side]),
        "still running"
    );
    item(
        &mut s,
        &side,
        &turn,
        ItemKind::ToolCall {
            call_id: "r".into(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": "a" }),
            output: Some("x".into()),
            is_error: false,
        },
    );
    complete(&mut s, &turn, None);
    assert!(side_chat::only_answered_questions(&s, &s.threads[&side]));
    let again = say(&mut s, &side, "fix it");
    item(
        &mut s,
        &side,
        &again,
        ItemKind::ToolCall {
            call_id: "w".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "rm -rf x" }),
            output: None,
            is_error: false,
        },
    );
    complete(&mut s, &again, None);
    assert!(
        !side_chat::only_answered_questions(&s, &s.threads[&side]),
        "it ran a command"
    );
    assert!(
        !side_chat::only_answered_questions(&s, &s.threads[&t]),
        "not a side chat"
    );
}

#[test]
fn event_logs_without_side_chats_replay_and_the_lineage_roundtrips() {
    let (mut s, t) = parent_with_a_turn();
    // A thread as an older Ochre wrote it: no `side_chat` key.
    let mut json = serde_json::to_value(&s.threads[&t]).unwrap();
    assert!(json.get("side_chat").is_none(), "absent when unset");
    json.as_object_mut().unwrap().remove("side_chat");
    let old: Thread = serde_json::from_value(json).unwrap();
    assert_eq!(old.side_chat, None);
    assert!(old.is_listed());
    let side = side_chat_of(&mut s, &t, true);
    let json = serde_json::to_string(&s.threads[&side]).unwrap();
    let back: Thread = serde_json::from_str(&json).unwrap();
    assert_eq!(back, s.threads[&side]);
    // A lineage written before a later field existed still reads.
    let minimal = serde_json::json!({
        "parent_thread_id": t, "root_thread_id": t,
    });
    let lineage: SideChat = serde_json::from_value(minimal).unwrap();
    assert!(!lineage.context_pending && lineage.source_turn_id.is_none());
}

#[test]
fn a_paths_shape_says_whether_case_and_slashes_count() {
    use crate::decide::same_path;
    assert!(same_path("C:\\Code\\App", "c:/code/app/"));
    assert!(same_path(
        "\\\\wsl.localhost\\u\\App",
        "\\\\WSL.localhost\\u\\app"
    ));
    assert!(same_path("/code/app/", "/code/app"));
    if !cfg!(windows) {
        assert!(!same_path("/code/App", "/code/app"));
        assert!(!same_path("/code/a\\b", "/code/a/b"));
    }
}

#[test]
fn a_project_tracks_added_folders_up_to_a_limit_and_never_its_own_folder() {
    let (mut s, t) = setup();
    let project = s.threads[&t].project_id.clone();
    let track = |folders: Vec<TrackedFolder>, untrack: Vec<String>| Command::UpdateProject {
        project_id: project.clone(),
        patch: ProjectPatch {
            track_folders: folders,
            untrack_folders: untrack,
            ..Default::default()
        },
    };
    let folder = |path: &str, name: &str| TrackedFolder {
        path: path.into(),
        name: name.into(),
    };
    run(&mut s, track(vec![folder("C:\\other\\lib", "")], vec![]));
    assert_eq!(s.projects[&project].tracked_folders[0].name, "lib");
    // One already tracked keeps its place, whatever the case of its path.
    run(
        &mut s,
        track(vec![folder("c:/other/lib/", "renamed")], vec![]),
    );
    assert_eq!(s.projects[&project].tracked_folders.len(), 1);
    assert_eq!(s.projects[&project].tracked_folders[0].name, "lib");
    assert!(decide(&s, &track(vec![folder("C:\\code\\app", "")], vec![]), 1).is_err());
    let many: Vec<_> = (0..PROJECT_TRACKED_FOLDERS_MAX)
        .map(|i| folder(&format!("C:\\more\\f{i}"), ""))
        .collect();
    assert!(decide(&s, &track(many, vec![]), 1).is_err(), "129 folders");
    run(&mut s, track(vec![], vec!["C:/other/lib".into()]));
    assert!(s.projects[&project].tracked_folders.is_empty());
}

#[test]
fn a_task_folder_grows_while_a_turn_runs_and_each_repository_keeps_its_own_snapshots() {
    let (mut s, t) = setup();
    let folder = |names: &[&str]| TaskFolder {
        root: "C:/wt/root".into(),
        project_root: "C:/code/app".into(),
        anchor: "C:/code".into(),
        project_is_worktree: false,
        repositories: names
            .iter()
            .map(|n| TaskFolderRepository {
                repository_path: format!("C:/code/{n}"),
                worktree_path: format!("C:/wt/root/{n}"),
                name: (*n).into(),
            })
            .collect(),
    };
    let wt = WorktreeRef {
        path: "C:/wt/root/app".into(),
        branch: "fix".into(),
        base_ref: "HEAD".into(),
        task_folder: Some(folder(&["api"])),
    };
    run(
        &mut s,
        Command::SetThreadWorktree {
            thread_id: t.clone(),
            worktree: Some(wt),
        },
    );
    let (turn, _) = send(&mut s, &t);
    // Adding a repository is allowed while the turn runs, unlike moving to another worktree.
    run(
        &mut s,
        Command::SetTaskFolder {
            thread_id: t.clone(),
            task_folder: folder(&["api", "web"]),
        },
    );
    let worktree = s.threads[&t].worktree.clone().unwrap();
    assert_eq!(worktree.task_folder.unwrap().repositories.len(), 2);
    let checkpoint = |name: &str| CheckpointRef {
        ref_name: name.into(),
        commit: "c".into(),
        tree: "t".into(),
    };
    for (phase, name) in [
        (CheckpointPhase::Before, "b"),
        (CheckpointPhase::After, "a"),
    ] {
        for folder in ["C:/wt/root/api", "C:/wt/root/web"] {
            run(
                &mut s,
                Command::RecordFolderCheckpoint {
                    turn_id: turn.clone(),
                    phase,
                    folder: folder.into(),
                    checkpoint: checkpoint(&format!("{name}-{folder}")),
                },
            );
        }
    }
    let recorded = &s.turns[&turn].folder_checkpoints;
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded
            .iter()
            .all(|c| c.before.is_some() && c.after.is_some())
    );
    assert!(
        s.turns[&turn].checkpoint_before.is_none(),
        "the folder has none of its own"
    );
    // A thread without a worktree has no task folder to grow.
    let (mut plain, pt) = setup();
    assert!(
        decide(
            &plain,
            &Command::SetTaskFolder {
                thread_id: pt.clone(),
                task_folder: folder(&["api"])
            },
            1
        )
        .is_err()
    );
    let _ = &mut plain;
}

#[test]
fn a_session_grant_is_refused_where_the_provider_cannot_remember_it() {
    let (mut s, t) = setup();
    let (turn, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    let open = |s: &mut State, session_grant: bool| {
        let id = RequestId::new();
        run(
            s,
            Command::OpenRequest {
                request: Request {
                    id: id.clone(),
                    thread_id: t.clone(),
                    turn_id: turn.clone(),
                    native_id: id.to_string(),
                    kind: RequestKind::ToolApproval {
                        tool_name: "Bash".into(),
                        input: serde_json::json!({}),
                        session_grant,
                    },
                    decision: None,
                    created_at: 1,
                },
            },
        );
        id
    };
    let plain = open(&mut s, false);
    let refused = decide(
        &s,
        &Command::RespondRequest {
            request_id: plain.clone(),
            decision: RequestDecision::AllowSession,
        },
        2,
    );
    assert!(matches!(refused, Err(CommandError::Invalid(_))));
    run(
        &mut s,
        Command::RespondRequest {
            request_id: plain,
            decision: RequestDecision::Allow,
        },
    );
    let grantable = open(&mut s, true);
    let d = run(
        &mut s,
        Command::RespondRequest {
            request_id: grantable.clone(),
            decision: RequestDecision::AllowSession,
        },
    );
    assert!(d.effects.iter().any(|e| matches!(
        e,
        Effect::AnswerRequest {
            decision: RequestDecision::AllowSession,
            ..
        }
    )));
    assert_eq!(
        s.requests[&grantable].decision,
        Some(RequestDecision::AllowSession)
    );
}

#[test]
fn a_queued_message_records_the_selection_it_is_delivered_with() {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: first.clone(),
        },
    );
    let (second, _) = send(&mut s, &t);
    assert_eq!(
        s.turns[&second].selection.as_ref().unwrap().model,
        s.threads[&t].model,
        "queued with what the thread ran on"
    );
    // The thread's model changes while the message waits.
    s.threads.get_mut(&t).unwrap().model = Some("other".into());
    run(
        &mut s,
        Command::FinishTurn {
            turn_id: first,
            status: TurnStatus::Completed,
        },
    );
    assert!(!s.turns[&second].waiting);
    assert_eq!(
        s.turns[&second]
            .selection
            .as_ref()
            .unwrap()
            .model
            .as_deref(),
        Some("other")
    );
}

#[test]
fn a_threads_rows_come_from_the_index_and_match_a_scan() {
    let (mut s, t) = setup();
    let (first, _) = send(&mut s, &t);
    let (second, _) = send(&mut s, &t);
    let scanned = |s: &State, t: &ThreadId| -> Vec<TurnId> {
        s.turns
            .values()
            .filter(|turn| &turn.thread_id == t)
            .map(|turn| turn.id.clone())
            .collect()
    };
    let indexed = |s: &State, t: &ThreadId| -> Vec<TurnId> {
        s.turns_of(t).map(|turn| turn.id.clone()).collect()
    };
    assert_eq!(indexed(&s, &t), scanned(&s, &t));
    assert_eq!(s.items_of(&t).count(), 2);
    // Rows put into the maps directly are still found (the index no longer covers them) and a
    // rebuilt index agrees.
    let mut loaded = s.clone();
    let mut extra = loaded.turns[&first].clone();
    extra.id = TurnId::new();
    loaded.turns.insert(extra.id.clone(), extra);
    assert_eq!(loaded.turns_of(&t).count(), 3);
    loaded.reindex();
    assert_eq!(loaded.turns_of(&t).count(), 3);
    // Removing turns and deleting the thread keep the index current.
    s.apply(&Event::TurnsRemoved {
        thread_id: t.clone(),
        turn_ids: vec![first],
    });
    assert_eq!(indexed(&s, &t), vec![second]);
    assert_eq!(s.items_of(&t).count(), 1);
    s.apply(&Event::ThreadDeleted {
        thread_id: t.clone(),
    });
    assert_eq!(s.turns_of(&t).count(), 0);
    assert!(s.turns.is_empty() && s.items.is_empty());
}

#[test]
fn a_providers_own_model_change_leaves_a_newer_pick() {
    let (mut s, t) = setup();
    let pick = |s: &mut State, model: &str| {
        run(
            s,
            Command::SetThreadSettings {
                thread_id: t.clone(),
                model: Some(model.into()),
                permission_mode: PermissionMode::Supervised,
                model_options: Default::default(),
            },
        );
    };
    let changed = |s: &mut State| {
        run(
            s,
            Command::RecordModelChange {
                thread_id: t.clone(),
                from: Some("a".into()),
                to: "b".into(),
            },
        )
    };
    pick(&mut s, "a");
    let d = changed(&mut s);
    assert_eq!(s.threads[&t].model.as_deref(), Some("b"));
    assert!(d.effects.is_empty(), "the session goes on");
    pick(&mut s, "c");
    changed(&mut s);
    assert_eq!(s.threads[&t].model.as_deref(), Some("c"));
}

#[test]
fn an_issue_key_in_another_case_is_the_same_issue() {
    let id = |key| issue_identity("linear", "linear.app", "eng", key);
    assert_eq!(id("ENG-7"), id(" eng-7 "));
    assert_ne!(id("ENG-7"), id("ENG-8"));
}
