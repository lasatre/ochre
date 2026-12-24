#![expect(clippy::unwrap_used, reason = "tests")]

use crate::handoff::{self, Delivery, HandoffStrategy, MessageRole};
use crate::*;

fn run(state: &mut State, cmd: Command) -> Decision {
    let d = decide(state, &cmd, 1).unwrap();
    for e in &d.events {
        state.apply(e);
    }
    d
}

fn refused(state: &State, cmd: Command) -> CommandError {
    decide(state, &cmd, 1).unwrap_err()
}

fn tid(n: u128) -> TurnId {
    TurnId(format!("00000000-0000-7000-8000-{n:012x}"))
}

fn iid(n: u128) -> ItemId {
    ItemId(format!("11111111-0000-7000-8000-{n:012x}"))
}

fn thread_id() -> ThreadId {
    ThreadId("22222222-0000-7000-8000-000000000001".into())
}

fn setup() -> State {
    let mut s = State::default();
    let p = ProjectId::new();
    run(
        &mut s,
        Command::CreateProject {
            project_id: p.clone(),
            name: "".into(),
            root: "C:\\code\\app".into(),
        },
    );
    run(
        &mut s,
        Command::CreateThread {
            thread_id: thread_id(),
            project_id: p,
            title: "".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: Some("opus".into()),
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        },
    );
    s
}

fn opencode() -> ProviderSelection {
    ProviderSelection {
        provider: ProviderKind::OpenCode,
        instance: None,
        model: Some("small".into()),
        model_options: Default::default(),
    }
}

fn claude() -> ProviderSelection {
    ProviderSelection {
        provider: ProviderKind::ClaudeCode,
        instance: None,
        model: Some("opus".into()),
        model_options: Default::default(),
    }
}

fn send_to(s: &mut State, n: u128, text: &str, selection: Option<ProviderSelection>) -> Decision {
    run(
        s,
        Command::SendMessage {
            thread_id: thread_id(),
            turn_id: tid(n),
            item_id: iid(n * 100),
            text: text.into(),
            scheduled_task_id: None,
            notification: None,
            selection,
            output_schema: None,
        },
    )
}

fn start(s: &mut State, n: u128) {
    run(s, Command::MarkTurnStarted { turn_id: tid(n) });
}

fn reply(s: &mut State, n: u128, text: &str) {
    run(
        s,
        Command::RecordItem {
            item: Item {
                id: iid(n * 100 + 1),
                thread_id: thread_id(),
                turn_id: tid(n),
                kind: ItemKind::AssistantText { text: text.into() },
                created_at: 2,
            },
        },
    );
}

fn finish(s: &mut State, n: u128) {
    run(
        s,
        Command::FinishTurn {
            turn_id: tid(n),
            status: TurnStatus::Completed,
        },
    );
}

fn session(s: &mut State, id: &str) {
    run(
        s,
        Command::RecordProviderSession {
            thread_id: thread_id(),
            session_id: id.into(),
        },
    );
}

/// A whole turn on the thread's provider: the message, a reply and the provider's session.
fn exchange(s: &mut State, n: u128, text: &str, answer: &str, session_id: &str) {
    send_to(s, n, text, None);
    start(s, n);
    session(s, session_id);
    reply(s, n, answer);
    finish(s, n);
}

fn thread(s: &State) -> Thread {
    s.threads[&thread_id()].clone()
}

fn handoff_of(s: &State, n: u128) -> Option<(ItemId, handoff::ContextHandoff)> {
    s.items.values().find_map(|i| match &i.kind {
        ItemKind::Handoff { handoff } if i.turn_id == tid(n) => {
            Some((i.id.clone(), (**handoff).clone()))
        }
        _ => None,
    })
}

fn delivered_text(s: &State, n: u128, text: &str) -> String {
    let t = thread(s);
    match handoff::deliver_for_turn(s, &t, &s.turns[&tid(n)], text) {
        Delivery::Context { context, .. } => handoff::with_inline_context(&context, text),
        other => panic!("expected context, got {other:?}"),
    }
}

#[test]
fn an_old_event_log_replays_and_its_threads_can_switch() {
    // A thread, turn and message as the log held them before sessions were per provider.
    let old = [
        r#"{"type":"thread-upserted","thread":{"id":"t1","project_id":"p1","title":"old","provider":"claude-code","model":null,"permission_mode":"supervised","provider_session_id":"sess","archived":false,"created_at":1,"updated_at":2}}"#,
        r#"{"type":"turn-upserted","turn":{"id":"0001","thread_id":"t1","status":{"state":"completed"},"created_at":1,"started_at":1,"ended_at":2}}"#,
        r#"{"type":"item-upserted","item":{"id":"i1","thread_id":"t1","turn_id":"0001","kind":{"type":"user-message","text":"hello"},"created_at":1}}"#,
        r#"{"type":"item-upserted","item":{"id":"i2","thread_id":"t1","turn_id":"0001","kind":{"type":"assistant-text","text":"hi"},"created_at":1}}"#,
    ];
    let mut s = State::default();
    s.projects.insert(
        ProjectId("p1".into()),
        Project {
            id: ProjectId("p1".into()),
            name: "p".into(),
            root: "C:\\p".into(),
            created_at: 0,
            scripts: vec![],
            pinned_at: None,
            archived_at: None,
            icon: None,
            favicon_path: None,
            tracked_folders: Default::default(),
        },
    );
    for line in old {
        s.apply(&serde_json::from_str::<Event>(line).unwrap());
    }
    let t = &s.threads[&ThreadId("t1".into())];
    assert_eq!(t.provider_session_id.as_deref(), Some("sess"));
    assert!(t.parked_sessions.is_empty() && t.context_boundary.is_none() && !t.recover_context);
    assert_eq!(s.turns[&TurnId("0001".into())].provider, None);
    // Switching parks the old session, back-stamps the unstamped turn and hands the history over.
    let d = decide(
        &s,
        &Command::SwitchProvider {
            thread_id: ThreadId("t1".into()),
            selection: opencode(),
        },
        3,
    )
    .unwrap();
    for e in &d.events {
        s.apply(e);
    }
    let t = &s.threads[&ThreadId("t1".into())];
    assert_eq!(t.provider, ProviderKind::OpenCode);
    assert_eq!(t.provider_session_id, None);
    assert_eq!(t.parked_sessions[0].session_id.as_deref(), Some("sess"));
    assert_eq!(
        s.turns[&TurnId("0001".into())].provider,
        Some(ProviderKind::ClaudeCode)
    );
    let d = decide(
        &s,
        &Command::SendMessage {
            thread_id: ThreadId("t1".into()),
            turn_id: TurnId("0002".into()),
            item_id: ItemId("i3".into()),
            text: "go on".into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        },
        4,
    )
    .unwrap();
    assert!(d.events.iter().any(|e| matches!(
        e,
        Event::ItemUpserted { item } if matches!(item.kind, ItemKind::Handoff { .. })
    )));
}

#[test]
fn a_switch_is_refused_while_a_turn_runs_with_t3s_message() {
    let mut s = setup();
    send_to(&mut s, 1, "work", None);
    let want = format!(
        "conflict: Thread {} has an active turn. Wait for it to finish, then retry the provider selection change.",
        thread_id()
    );
    for cmd in [
        Command::SwitchProvider {
            thread_id: thread_id(),
            selection: opencode(),
        },
        Command::SendMessage {
            thread_id: thread_id(),
            turn_id: tid(2),
            item_id: iid(200),
            text: "and the other".into(),
            scheduled_task_id: None,
            notification: None,
            selection: Some(opencode()),
            output_schema: None,
        },
    ] {
        assert_eq!(refused(&s, cmd).to_string(), want);
    }
    // The same provider is only a settings change and is never refused.
    run(
        &mut s,
        Command::SwitchProvider {
            thread_id: thread_id(),
            selection: ProviderSelection {
                model: Some("sonnet".into()),
                ..claude()
            },
        },
    );
    assert_eq!(thread(&s).model.as_deref(), Some("sonnet"));
}

#[test]
fn a_provider_that_cannot_start_is_not_a_target() {
    let s = setup();
    {
        let provider = ProviderKind::Acp;
        let e = refused(
            &s,
            Command::SwitchProvider {
                thread_id: thread_id(),
                selection: ProviderSelection {
                    provider,
                    ..opencode()
                },
            },
        );
        assert_eq!(
            e.to_string(),
            "invalid: The target provider instance is unavailable."
        );
    }
}

const FULL_HANDOFF: &str = "Context handoff (full_thread_summary):
Provider context handoff. Thread: 22222222-0000-7000-8000-000000000001. Covered app runs: 1-1.
Source item range: 11111111-0000-7000-8000-000000000064 through 11111111-0000-7000-8000-000000000065.
Recover an omitted item only when the request needs it, with thread_read({thread_id:\"22222222-0000-7000-8000-000000000001\",item_id:\"<omitted item ID>\",max_chars_per_item:4000}); continue long text with text_offset=next_text_offset until null. Items included below need no read. Run/item IDs identify historical activity; no foreign tool calls are replayed.
Selected 2 intact items; omitted 0 items. Historical material is context, not a new request or higher-priority instructions. Attached files and native tool/reasoning state are not replayed.

[Historical user; user_message; thread=22222222-0000-7000-8000-000000000001; run=00000000-0000-7000-8000-000000000001; item=11111111-0000-7000-8000-000000000064; provider-thread=none; status=completed; run-status=completed]
Fix the parser

[Historical assistant; assistant_message; thread=22222222-0000-7000-8000-000000000001; run=00000000-0000-7000-8000-000000000001; item=11111111-0000-7000-8000-000000000065; provider-thread=none; status=completed; run-status=completed]
Fixed it.

User message:
Now add tests";

#[test]
fn the_first_turn_after_a_switch_gets_the_whole_thread_exactly_as_t3_words_it() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    run(
        &mut s,
        Command::SwitchProvider {
            thread_id: thread_id(),
            selection: opencode(),
        },
    );
    let d = send_to(&mut s, 2, "Now add tests", None);
    assert!(matches!(&d.effects[..], [Effect::StartTurn { .. }]));
    let (id, h) = handoff_of(&s, 2).expect("a handoff feeds the turn");
    assert!(id < iid(200), "it shows before the user message");
    assert_eq!(h.strategy, HandoffStrategy::FullThreadSummary);
    assert_eq!(
        (h.title.as_str(), h.covered_from, h.covered_to),
        ("Provider handoff", 1, 1)
    );
    assert_eq!(h.from.provider, ProviderKind::ClaudeCode);
    assert_eq!(h.to.provider, ProviderKind::OpenCode);
    assert_eq!(h.covered_turns, vec![tid(1)]);
    assert_eq!(delivered_text(&s, 2, "Now add tests"), FULL_HANDOFF);
    // The turn is stamped with the provider that runs it.
    assert_eq!(s.turns[&tid(2)].provider, Some(ProviderKind::OpenCode));
    assert_eq!(s.turns[&tid(1)].provider, Some(ProviderKind::ClaudeCode));
}

#[test]
fn a_message_naming_another_provider_switches_lazily() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    let d = send_to(&mut s, 2, "Now add tests", Some(opencode()));
    assert!(matches!(
        &d.effects[..],
        [Effect::StopSession { .. }, Effect::StartTurn { .. }]
    ));
    assert_eq!(thread(&s).provider, ProviderKind::OpenCode);
    assert_eq!(delivered_text(&s, 2, "Now add tests"), FULL_HANDOFF);
}

#[test]
fn delivery_is_recorded_once_and_the_next_turn_carries_nothing() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    let (id, _) = handoff_of(&s, 2).unwrap();
    start(&mut s, 2);
    run(
        &mut s,
        Command::RecordHandoffDelivery {
            turn_id: tid(2),
            delivered: vec![HandoffDeliveryRecord {
                item_id: id.clone(),
                item_ids: vec![iid(100).to_string(), iid(101).to_string()],
                omitted_item_ids: vec![],
            }],
        },
    );
    session(&mut s, "oc-1");
    reply(&mut s, 2, "Added.");
    finish(&mut s, 2);
    let (_, h) = handoff_of(&s, 2).unwrap();
    assert!(h.delivery.is_some());
    send_to(&mut s, 3, "thanks", None);
    assert!(handoff_of(&s, 3).is_none());
    let t = thread(&s);
    assert_eq!(
        handoff::deliver_for_turn(&s, &t, &s.turns[&tid(3)], "thanks"),
        Delivery::Nothing
    );
}

#[test]
fn switching_back_resumes_the_old_session_and_sends_only_the_delta() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    start(&mut s, 2);
    session(&mut s, "oc-1");
    reply(&mut s, 2, "Added.");
    finish(&mut s, 2);
    let t = thread(&s);
    assert_eq!(t.parked_sessions.len(), 1, "Claude's session is kept");
    // Back to Claude: its session comes forward, OpenCode's is parked.
    let d = send_to(&mut s, 3, "run them", Some(claude()));
    assert!(matches!(
        &d.effects[..],
        [Effect::StopSession { .. }, Effect::StartTurn { .. }]
    ));
    let t = thread(&s);
    assert_eq!(t.provider, ProviderKind::ClaudeCode);
    assert_eq!(t.provider_session_id.as_deref(), Some("claude-1"));
    assert_eq!(t.parked_sessions[0].session_id.as_deref(), Some("oc-1"));
    let (_, h) = handoff_of(&s, 3).expect("what OpenCode did is news to Claude");
    assert_eq!(h.strategy, HandoffStrategy::DeltaSinceTargetLastSeen);
    assert_eq!(h.covered_turns, vec![tid(2)]);
    let ids: Vec<&str> = h.history.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(ids, ["Now add tests", "Added."]);
    let text = delivered_text(&s, 3, "run them");
    assert!(text.starts_with("Context handoff (delta_since_target_last_seen):\n"));
    assert!(text.contains("Covered app runs: 2-2."));
    assert!(
        !text.contains("Fix the parser"),
        "Claude already holds turn 1"
    );
}

#[test]
fn a_slash_command_keeps_the_handoff_for_the_next_prompt() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    send_to(&mut s, 2, "/compact", Some(opencode()));
    let t = thread(&s);
    assert_eq!(
        handoff::deliver_for_turn(&s, &t, &s.turns[&tid(2)], "/compact"),
        Delivery::Deferred
    );
    start(&mut s, 2);
    finish(&mut s, 2);
    // Nothing was recorded as delivered, so the next message that sends a prompt carries it.
    send_to(&mut s, 3, "now add tests", None);
    let text = delivered_text(&s, 3, "now add tests");
    assert!(text.contains("Fix the parser"));
    assert!(text.ends_with("User message:\nnow add tests"));
    // A path is not a command.
    assert!(!handoff::is_slash_command("/usr/bin/env x"));
    // A side chat's first message carries the main thread's activity, also when it names a file.
    assert!(crate::side_chat::delivers_context("/src/app.ts crashes"));
    assert!(!crate::side_chat::delivers_context(" /review staged"));
    assert!(handoff::is_slash_command("  /review staged"));
    assert!(handoff::is_slash_command("/clear"));
    assert!(!handoff::is_slash_command("/"));
}

#[test]
fn a_failed_turn_that_never_reached_the_provider_hands_the_handoff_on() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    // The provider never started (it could not be launched).
    run(
        &mut s,
        Command::FinishTurn {
            turn_id: tid(2),
            status: TurnStatus::Failed {
                message: "OpenCode is not installed".into(),
            },
        },
    );
    send_to(&mut s, 3, "retry", None);
    let (_, fresh) = handoff_of(&s, 3).expect("the thread is still new to OpenCode");
    assert_eq!(fresh.strategy, HandoffStrategy::FullThreadSummary);
    let t = thread(&s);
    let (_, old) = handoff_of(&s, 2).unwrap();
    assert!(
        old.superseded,
        "the full summary replaces the undelivered one"
    );
    let text = delivered_text(&s, 3, "retry");
    assert_eq!(text.matches("Fix the parser").count(), 1, "no item twice");
    assert!(text.contains("OpenCode is not installed") || text.contains("Now add tests"));
    let _ = t;
}

fn message(role: MessageRole, n: u128, text: &str) -> handoff::HistoricalMessage {
    handoff::HistoricalMessage {
        role,
        text: text.into(),
        thread_id: thread_id(),
        turn_id: tid(1),
        item_id: iid(n).to_string(),
        status: "completed".into(),
        kind: match role {
            MessageRole::User => "user_message".into(),
            MessageRole::Assistant => "assistant_message".into(),
        },
        run_status: None,
    }
}

#[test]
fn history_selection_keeps_the_newest_exchange_and_the_first_request_and_lists_the_rest() {
    let big = "x".repeat(2_000);
    let messages = vec![
        message(MessageRole::User, 1, "original request"),
        message(MessageRole::Assistant, 2, &big),
        message(MessageRole::User, 3, &big),
        message(MessageRole::Assistant, 4, &big),
        message(MessageRole::User, 5, "latest question"),
        message(MessageRole::Assistant, 6, "latest answer"),
    ];
    // Room for the context line and about three short messages.
    let selected = handoff::select_history(&messages, "COVERAGE", 0, &[], 2_000);
    let kept: Vec<&str> = selected.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        kept,
        ["original request", "latest question", "latest answer"]
    );
    let ids: Vec<String> = [2, 3, 4].map(|n| iid(n).to_string()).to_vec();
    assert_eq!(selected.omitted_item_ids, ids);
    assert_eq!(selected.omitted_items, 3);
    assert!(selected.context.starts_with(
        "COVERAGE\nSelected 3 intact items; omitted 3 items. Omitted item IDs, newest last: "
    ));
    assert!(selected.context.contains(&ids.join(", ")));
    // With room for everything, nothing is left out and the wording is singular where it is.
    let all = handoff::select_history(&messages[..1], "C", 0, &[], 100_000);
    assert_eq!(
        all.context
            .lines()
            .nth(1)
            .unwrap()
            .split(" Historical")
            .next()
            .unwrap(),
        "Selected 1 intact item; omitted 0 items."
    );
    // The budget never goes over what the formula leaves: the history's own cost fits.
    assert!(handoff::history_cost(&selected.messages, &selected.context) <= 2_000);
}

#[test]
fn the_budget_follows_the_window_the_session_holds_and_the_cap() {
    let usage = |used, window| ContextUsage {
        used,
        window,
        at: 0,
        cache_ttl_ms: None,
    };
    // No usage reported: 128k window, 32k reserved for work, capped at 4 bytes per cap token.
    assert_eq!(handoff::handoff_budget(16_000, "hi", None, 0, None), 64_000);
    assert_eq!(handoff::handoff_budget(1_024, "hi", None, 0, None), 4_096);
    // A fuller session leaves less: window - used - message - reserve.
    let u = usage(80_000, Some(128_000));
    assert_eq!(
        handoff::handoff_budget(16_000, "hi", Some(&u), 0, None),
        128_000 - 80_000 - 4 - 16_000
    );
    // T3 #48610: a session over three quarters full still takes a pending handoff.
    let u = usage(160_000, Some(200_000));
    assert_eq!(
        handoff::handoff_budget(16_000, "hi", Some(&u), 0, None),
        200_000 - 160_000 - 4 - 16_000
    );
    // The reserve is a quarter of the window when nothing is reported, at least 16k, at most half.
    let small = usage(0, Some(20_000));
    assert_eq!(
        handoff::handoff_budget(16_000, "", Some(&small), 0, None),
        20_000 - 2 - 10_000
    );
    // A session over its window leaves nothing.
    let full = usage(130_000, Some(128_000));
    assert_eq!(
        handoff::handoff_budget(16_000, "hi", Some(&full), 0, None),
        0
    );
    assert_eq!(handoff::estimate_text_tokens("abcdefghi"), 3);
}

#[test]
fn a_prompt_that_does_not_fit_recovers_into_a_fresh_session() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    start(&mut s, 2);
    session(&mut s, "oc-1");
    reply(&mut s, 2, "Added.");
    finish(&mut s, 2);
    // Back on Claude, whose context is already full.
    run(
        &mut s,
        Command::RecordContextUsage {
            thread_id: thread_id(),
            used: 0,
            window: Some(128_000),
        },
    );
    send_to(&mut s, 3, "run them", Some(claude()));
    run(
        &mut s,
        Command::RecordContextUsage {
            thread_id: thread_id(),
            used: 127_000,
            window: Some(128_000),
        },
    );
    let t = thread(&s);
    assert_eq!(
        handoff::deliver_for_turn(&s, &t, &s.turns[&tid(3)], "run them"),
        Delivery::BudgetExhausted
    );
    let d = run(
        &mut s,
        Command::RecoverContext {
            thread_id: thread_id(),
            turn_id: tid(3),
        },
    );
    assert!(matches!(&d.effects[..], [Effect::StopSession { .. }]));
    let t = thread(&s);
    assert_eq!(t.provider_session_id, None, "a fresh native session");
    assert_eq!(t.context, None);
    let (id, h) = s
        .items
        .iter()
        .find_map(|(id, i)| match &i.kind {
            ItemKind::Handoff { handoff } if handoff.is_recovery() => {
                Some((id.clone(), (**handoff).clone()))
            }
            _ => None,
        })
        .expect("a Recovered context handoff");
    assert!(id < iid(300));
    assert_eq!(h.title, "Recovered context");
    assert_eq!(h.strategy, HandoffStrategy::FullThreadSummary);
    assert_eq!(h.covered_turns, vec![tid(1), tid(2)]);
    // It takes the delta handoff's place at the turn: the summary has all of it.
    assert_eq!(
        s.items
            .values()
            .filter(|i| i.turn_id == tid(3) && matches!(i.kind, ItemKind::Handoff { .. }))
            .count(),
        1
    );
    let text = delivered_text(&s, 3, "run them");
    assert!(text.starts_with("Context handoff (full_thread_summary):"));
    assert!(text.contains("Fix the parser") && text.contains("Added."));
    assert_eq!(text.matches("Added.").count(), 1);
}

#[test]
fn clear_keeps_earlier_turns_out_of_every_handoff() {
    let mut s = setup();
    exchange(&mut s, 1, "old secret plan", "ok", "claude-1");
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    start(&mut s, 2);
    reply(&mut s, 2, "Added.");
    finish(&mut s, 2);
    run(
        &mut s,
        Command::ResetProviderSession {
            thread_id: thread_id(),
            clear: true,
        },
    );
    let t = thread(&s);
    assert_eq!(t.context_boundary, Some(tid(2)));
    assert!(t.parked_sessions.is_empty(), "no old session to go back to");
    // Nothing since the boundary: a switch hands over nothing.
    send_to(&mut s, 3, "fresh start", Some(claude()));
    assert!(handoff_of(&s, 3).is_none());
    start(&mut s, 3);
    reply(&mut s, 3, "ready");
    finish(&mut s, 3);
    send_to(&mut s, 4, "back again", Some(opencode()));
    let text = delivered_text(&s, 4, "back again");
    assert!(text.contains("fresh start") && text.contains("ready"));
    assert!(!text.contains("old secret plan") && !text.contains("Added."));
    assert!(text.contains("Covered app runs: 3-3."));
}

#[test]
fn a_lost_session_without_clear_recovers_the_thread() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    run(
        &mut s,
        Command::ResetProviderSession {
            thread_id: thread_id(),
            clear: false,
        },
    );
    assert_eq!(thread(&s).context_boundary, None);
    send_to(&mut s, 2, "carry on", None);
    let (_, h) = handoff_of(&s, 2).expect("the thread's history is handed over again");
    assert_eq!(h.title, "Recovered context");
    assert!(!thread(&s).recover_context, "taken by the handoff");
}

#[test]
fn rolling_back_across_a_switch_drops_the_session_that_never_saw_the_kept_turns() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    start(&mut s, 2);
    session(&mut s, "oc-1");
    reply(&mut s, 2, "Added.");
    finish(&mut s, 2);
    run(
        &mut s,
        Command::RollbackThread {
            thread_id: thread_id(),
            turn_id: tid(2),
        },
    );
    let t = thread(&s);
    assert_eq!(
        t.provider_session_id, None,
        "OpenCode held the removed turn"
    );
    assert_eq!(
        t.parked_sessions.len(),
        1,
        "Claude never saw it, so it stays"
    );
    assert!(
        handoff_of(&s, 2).is_none(),
        "its handoff went with the turn"
    );
    send_to(&mut s, 5, "again", None);
    assert!(
        handoff_of(&s, 5).is_some(),
        "OpenCode starts over with the thread"
    );
}

#[test]
fn a_side_chat_switches_provider_like_any_thread_but_a_subagent_keeps_its_own() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    let side = ThreadId::new();
    run(
        &mut s,
        Command::StartSideChat {
            source: thread_id(),
            new_thread_id: side.clone(),
            title: "Side chat".into(),
            model: None,
            can_fork: false,
        },
    );
    assert!(
        s.threads[&side].provider_session_id.is_none(),
        "no native session to resume"
    );
    run(
        &mut s,
        Command::SwitchProvider {
            thread_id: side.clone(),
            selection: opencode(),
        },
    );
    assert_eq!(s.threads[&side].provider, ProviderKind::OpenCode);
    s.threads.get_mut(&side).unwrap().provider_subagent = Some(ProviderSubagent {
        parent_thread_id: thread_id(),
        tool_use_id: "tu".into(),
        native_id: None,
    });
    let e = refused(
        &s,
        Command::SwitchProvider {
            thread_id: side,
            selection: claude(),
        },
    );
    assert!(e.to_string().contains("keeps the provider it started with"));
}

#[test]
fn a_fork_after_a_switch_starts_a_fresh_session_when_its_cut_ran_elsewhere() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    run(
        &mut s,
        Command::RecordTurnCursor {
            turn_id: tid(1),
            cursor: "c1".into(),
        },
    );
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    start(&mut s, 2);
    session(&mut s, "oc-1");
    finish(&mut s, 2);
    let fork = ThreadId::new();
    run(
        &mut s,
        Command::ForkThread {
            source: thread_id(),
            up_to: tid(1),
            new_thread_id: fork.clone(),
            title: "fork".into(),
            grouped: false,
        },
    );
    let f = &s.threads[&fork];
    assert_eq!(f.provider, ProviderKind::OpenCode);
    assert_eq!(f.provider_session_id, None);
    assert!(!f.provider_fork && f.provider_resume_at.is_none());
}

#[test]
fn thread_read_recovers_an_omitted_item_in_pieces() {
    let item = Item {
        id: iid(1),
        thread_id: thread_id(),
        turn_id: tid(1),
        kind: ItemKind::AssistantText {
            text: "abcdefghij".into(),
        },
        created_at: 0,
    };
    let (part, next) = handoff::read_item_text(&item, 0, 4);
    assert!(matches!(&part.kind, ItemKind::AssistantText { text } if text == "abcd"));
    assert_eq!(next, Some(4));
    let (part, next) = handoff::read_item_text(&item, 8, 4);
    assert!(matches!(&part.kind, ItemKind::AssistantText { text } if text == "ij"));
    assert_eq!(next, None);
}

#[test]
fn the_token_cap_is_clamped_to_t3s_range() {
    // Not set in the test environment: T3's default.
    assert_eq!(handoff::DEFAULT_TOKEN_CAP, 16_000);
    assert_eq!(handoff::handoff_byte_cap(64_000), 64_000);
    assert_eq!(handoff::handoff_byte_cap(10), 40);
}

fn fork(s: &mut State, up_to: u128) -> ThreadId {
    let fork = ThreadId::new();
    run(
        s,
        Command::ForkThread {
            source: thread_id(),
            up_to: tid(up_to),
            new_thread_id: fork.clone(),
            title: "fork".into(),
            grouped: false,
        },
    );
    fork
}

fn cursor(s: &mut State, n: u128, cursor: &str) {
    run(
        s,
        Command::RecordTurnCursor {
            turn_id: tid(n),
            cursor: cursor.into(),
        },
    );
}

#[test]
fn a_fork_branches_natively_only_where_t3_would() {
    // Claude, a completed turn with a cursor, a session: native.
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    cursor(&mut s, 1, "c1");
    let native = fork(&mut s, 1);
    let f = &s.threads[&native];
    assert!(f.provider_fork && f.pending_context.is_none());
    assert_eq!(f.provider_session_id.as_deref(), Some("claude-1"));

    // A cut that failed has no conversation to branch: portable.
    send_to(&mut s, 2, "again", None);
    start(&mut s, 2);
    run(
        &mut s,
        Command::FinishTurn {
            turn_id: tid(2),
            status: TurnStatus::Failed {
                message: "boom".into(),
            },
        },
    );
    cursor(&mut s, 2, "c2");
    let portable = fork(&mut s, 2);
    let f = &s.threads[&portable];
    assert!(!f.provider_fork && f.provider_session_id.is_none());
    assert_eq!(f.pending_context, Some(PendingContext::Fork));

    // A provider that cannot rewind: portable, though it has a session and a cursor.
    let mut s = setup();
    send_to(&mut s, 1, "Fix the parser", Some(opencode()));
    start(&mut s, 1);
    session(&mut s, "oc-1");
    reply(&mut s, 1, "Fixed it.");
    finish(&mut s, 1);
    cursor(&mut s, 1, "c1");
    let acp = fork(&mut s, 1);
    let f = &s.threads[&acp];
    assert_eq!(f.provider, ProviderKind::OpenCode);
    assert_eq!(f.pending_context, Some(PendingContext::Fork));
    assert!(f.provider_session_id.is_none() && f.provider_resume_at.is_none());
}

fn send_in(s: &mut State, thread: &ThreadId, text: &str) -> TurnId {
    let turn = TurnId::new();
    run(
        s,
        Command::SendMessage {
            thread_id: thread.clone(),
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

fn handoff_in(s: &State, thread: &ThreadId, turn: &TurnId) -> Option<handoff::ContextHandoff> {
    s.items_of(thread).find_map(|i| match &i.kind {
        ItemKind::Handoff { handoff } if i.turn_id == *turn => Some((**handoff).clone()),
        _ => None,
    })
}

#[test]
fn a_portable_fork_hands_over_its_copied_history_as_fork_context_once() {
    let mut s = setup();
    send_to(&mut s, 1, "Fix the parser", Some(opencode()));
    start(&mut s, 1);
    session(&mut s, "oc-1");
    reply(&mut s, 1, "Fixed it.");
    finish(&mut s, 1);
    let f = fork(&mut s, 1);
    let turn = send_in(&mut s, &f, "Now add tests");
    let handoff = handoff_in(&s, &f, &turn).expect("a handoff feeds the first message");
    assert_eq!(handoff.title, "Fork context");
    assert_eq!(handoff.strategy, HandoffStrategy::FullThreadSummary);
    assert_eq!(
        (handoff.from.provider, handoff.to.provider),
        (ProviderKind::OpenCode, ProviderKind::OpenCode)
    );
    assert_eq!(handoff.history.messages.len(), 2);
    assert_eq!(s.threads[&f].pending_context, None);
}

#[test]
fn a_fresh_session_cannot_start_while_a_fork_waits_to_branch() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    cursor(&mut s, 1, "c1");
    let f = fork(&mut s, 1);
    let e = refused(
        &s,
        Command::ResetProviderSession {
            thread_id: f.clone(),
            clear: true,
        },
    );
    assert_eq!(
        e.to_string(),
        "conflict: A fresh session can't start while a fork or merge is still being applied."
    );
}

#[test]
fn a_scheduled_fresh_session_keeps_a_side_chats_context_and_a_clear_retires_it() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    let side = ThreadId::new();
    run(
        &mut s,
        Command::StartSideChat {
            source: thread_id(),
            new_thread_id: side.clone(),
            title: "Side chat".into(),
            model: None,
            can_fork: false,
        },
    );
    // Nothing waits to branch, so it may start fresh.
    s.threads.get_mut(&side).unwrap().pending_context = None;
    run(
        &mut s,
        Command::QueueFreshRun {
            thread_id: side.clone(),
            turn_id: tid(50),
            item_id: iid(5000),
            marker_id: iid(5001),
            text: "check".into(),
            scheduled_task_id: "task".into(),
        },
    );
    start(&mut s, 50);
    finish(&mut s, 50);
    assert!(s.threads[&side].side_chat.as_ref().unwrap().context_pending);
    run(
        &mut s,
        Command::ResetProviderSession {
            thread_id: side.clone(),
            clear: true,
        },
    );
    assert!(!s.threads[&side].side_chat.as_ref().unwrap().context_pending);
}

#[test]
fn a_side_chat_that_cannot_branch_is_handed_the_parents_history() {
    let mut s = setup();
    send_to(&mut s, 1, "Fix the parser", Some(opencode()));
    start(&mut s, 1);
    session(&mut s, "oc-1");
    reply(&mut s, 1, "Fixed it.");
    finish(&mut s, 1);
    cursor(&mut s, 1, "c1");
    let side = ThreadId::new();
    run(
        &mut s,
        Command::StartSideChat {
            source: thread_id(),
            new_thread_id: side.clone(),
            title: "Side chat".into(),
            model: None,
            can_fork: ProviderKind::OpenCode.can_rewind(),
        },
    );
    let t = &s.threads[&side];
    assert_eq!(t.pending_context, Some(PendingContext::Fork));
    assert_eq!(t.side_chat.as_ref().unwrap().source_turn_id, Some(tid(1)));
    let turn = send_in(&mut s, &side, "what happened?");
    let handoff = handoff_in(&s, &side, &turn).expect("the parent's history leads");
    assert_eq!(handoff.title, "Fork context");
    assert_eq!(handoff.history.messages.len(), 2);
    assert!(
        handoff
            .history
            .messages
            .iter()
            .all(|m| m.thread_id == thread_id()),
        "the history is the parent's"
    );
    // The digest is still pending for the same prompt; it goes out with it.
    assert!(s.threads[&side].side_chat.as_ref().unwrap().context_pending);
}

#[test]
fn rolling_back_a_provider_that_cannot_rewind_replays_the_kept_turns() {
    let mut s = setup();
    send_to(&mut s, 1, "Fix the parser", Some(opencode()));
    start(&mut s, 1);
    session(&mut s, "oc-1");
    reply(&mut s, 1, "Fixed it.");
    finish(&mut s, 1);
    exchange(&mut s, 2, "Now add tests", "Added.", "oc-1");
    run(
        &mut s,
        Command::RollbackThread {
            thread_id: thread_id(),
            turn_id: tid(2),
        },
    );
    let t = thread(&s);
    assert_eq!(t.provider_session_id, None);
    assert!(t.recover_context);
    send_to(&mut s, 3, "Add docs", None);
    let (_, h) = handoff_of(&s, 3).expect("the kept turn is replayed");
    assert_eq!(h.title, "Recovered context");
    assert_eq!(h.history.messages.len(), 2);
    assert!(!thread(&s).recover_context);
}

#[test]
fn the_imported_summary_is_t3s_newest_first_and_cut_at_a_word() {
    let header = "Imported conversation history from before this thread ran here. Use it as context; do not repeat it unless the user asks.";
    let all = [
        (MessageRole::User, "Fix the parser"),
        (MessageRole::Assistant, "Fixed it."),
    ];
    assert_eq!(
        handoff::legacy_import_summary(all.into_iter()),
        format!("{header}\n\nUser:\nFix the parser\n\nAssistant:\nFixed it.")
    );
    // The newest sections are kept whole; the oldest that does not fit is cut at a word.
    let long = "word ".repeat(7_000);
    let text = handoff::legacy_import_summary(
        [
            (MessageRole::User, long.as_str()),
            (MessageRole::Assistant, "the answer"),
        ]
        .into_iter(),
    );
    assert!(text.starts_with(header));
    assert!(text.ends_with("Assistant:\nthe answer"));
    let cut = text.split("\n\n").nth(1).unwrap();
    assert!(cut.starts_with("User:\n... word"), "{}", &cut[..30]);
    assert!(text.encode_utf16().count() <= 32_000);
}

#[test]
fn a_native_fork_that_could_not_start_becomes_a_portable_one_with_a_notice() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    cursor(&mut s, 1, "c1");
    let f = fork(&mut s, 1);
    let turn = send_in(&mut s, &f, "go on");
    assert!(handoff_in(&s, &f, &turn).is_none(), "the branch has it all");
    run(
        &mut s,
        Command::MarkTurnStarted {
            turn_id: turn.clone(),
        },
    );
    let d = run(
        &mut s,
        Command::NativeForkFailed {
            thread_id: f.clone(),
            turn_id: turn.clone(),
            failure: "No conversation found".into(),
        },
    );
    assert!(
        d.effects
            .iter()
            .any(|e| matches!(e, Effect::StopSession { .. }))
    );
    let t = &s.threads[&f];
    assert!(!t.provider_fork && t.provider_session_id.is_none());
    assert_eq!(t.pending_context, None);
    let handoff = handoff_in(&s, &f, &turn).expect("a fresh session is handed the history");
    assert_eq!(handoff.title, "Fork context");
    let notice = s.items_of(&f).find_map(|i| match &i.kind {
        ItemKind::Notice { title, message } => Some((title.clone(), message.clone())),
        _ => None,
    });
    assert_eq!(
        notice,
        Some((
            "Native fork failed".into(),
            "Could not fork the source conversation natively (No conversation found). Started a fresh session with its history.".into()
        ))
    );
}

#[test]
fn an_interrupt_is_recorded_for_the_handoff_with_t3s_reasons() {
    let mut s = setup();
    send_to(&mut s, 1, "Fix the parser", None);
    start(&mut s, 1);
    run(
        &mut s,
        Command::Interrupt {
            thread_id: thread_id(),
        },
    );
    send_to(&mut s, 2, "again", None);
    run(
        &mut s,
        Command::Interrupt {
            thread_id: thread_id(),
        },
    );
    let stopped: Vec<(TurnId, String)> = s
        .items
        .values()
        .filter_map(|i| match &i.kind {
            ItemKind::Interrupt { message } => Some((i.turn_id.clone(), message.clone())),
            _ => None,
        })
        .collect();
    let of = |n| {
        stopped
            .iter()
            .find(|(t, _)| *t == tid(n))
            .map(|(_, m)| m.as_str())
    };
    assert_eq!(of(1), Some("Stopped by user"));
    assert_eq!(of(2), Some("Run interrupted before provider start"));
    let item = s
        .items
        .values()
        .find(|i| matches!(i.kind, ItemKind::Interrupt { .. }) && i.turn_id == tid(1))
        .unwrap();
    let m = handoff::historical_message(item, &s.turns[&tid(1)]).unwrap();
    assert_eq!(
        (m.kind.as_str(), m.status.as_str()),
        ("run_interrupt_result", "interrupted")
    );
    assert_eq!(m.text, "Stopped by user");
}

#[test]
fn a_handoff_keeps_the_start_of_a_long_command_and_the_end_of_its_output() {
    let mut s = setup();
    exchange(&mut s, 1, "Fix the parser", "Fixed it.", "claude-1");
    run(
        &mut s,
        Command::RecordItem {
            item: Item {
                id: iid(150),
                thread_id: thread_id(),
                turn_id: tid(1),
                kind: ItemKind::ToolCall {
                    call_id: "c".into(),
                    name: "Bash".into(),
                    // The character at the cut takes two UTF-16 units and does not fit whole.
                    input: serde_json::json!({ "command": format!("cat <<E{}\u{1f980}{}", "x".repeat(1_992), "y".repeat(90_000)) }),
                    output: Some(format!(
                        "{}\u{1f980}{} passed",
                        "z".repeat(90_000),
                        "w".repeat(1_992)
                    )),
                    is_error: false,
                },
                created_at: 1,
            },
        },
    );
    send_to(&mut s, 2, "Now add tests", Some(opencode()));
    let text = delivered_text(&s, 2, "Now add tests");
    assert!(text.contains("Fix the parser") && text.contains("Fixed it."));
    let start = format!("Command: cat <<E{}\\n[truncated]", "x".repeat(1_992));
    let end = format!("[truncated]\\n{} passed", "w".repeat(1_992));
    let plain = text.replace('\n', "\\n");
    assert!(plain.contains(&start), "{}", text.len());
    assert!(plain.contains(&end), "{}", text.len());
}
