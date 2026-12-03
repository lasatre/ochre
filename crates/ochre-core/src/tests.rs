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
            forked_from: None,
            worktree: None,
            context: None,
            usage_limit: None,
            shelf: Default::default(),
            tool_overrides: Default::default(),
            delegated_from: None,
            provider_subagent: None,
            pull_requests: Vec::new(),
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
            provider_cursor: None,
            continuation: false,
            waiting: false,
            held: false,
            idle_compaction: None,
            scheduled_task_id: None,
            notification: None,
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
                text: "late".into()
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
            }),
            model_options: Default::default(),
            delegated_from: None,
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
