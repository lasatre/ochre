#![expect(clippy::unwrap_used, reason = "tests")]

use crate::methods::{Ctx, call};
use crate::{Scopes, Session, router};
use ochre_core::{
    Command, Event, ItemId, PermissionMode, ProjectId, ProviderKind, ThreadId, TurnId,
};
use ochre_engine::{Config, EventsSince, Ochre, Update};
use ochre_wire::{
    ClientMessage, METHODS, Push, Replica, Scope, SendParams, ServerMessage, ThreadParams,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// An engine on a throwaway home. The Claude path is one that does not exist: a test that sends a
/// message must never reach a real agent.
async fn engine() -> (ochre_testdir::TempDir, Ochre) {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    (home, ochre)
}

fn session(ochre: &Ochre, scopes: Scopes) -> (Session, mpsc::Receiver<ServerMessage>) {
    let (out, rx) = mpsc::channel(1024);
    (Session::new(ochre.clone(), scopes, None, out), rx)
}

fn take(rx: &mut mpsc::Receiver<ServerMessage>) -> Vec<ServerMessage> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

fn feed(replica: &mut Replica, messages: &[ServerMessage]) {
    for message in messages {
        replica.apply(message);
    }
}

async fn project(ochre: &Ochre, name: &str) -> ProjectId {
    let id = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: id.clone(),
            name: name.into(),
            root: std::env::temp_dir()
                .join(name)
                .to_string_lossy()
                .into_owned(),
        })
        .await
        .unwrap();
    id
}

async fn thread(ochre: &Ochre, project_id: &ProjectId) -> ThreadId {
    let id = ThreadId::new();
    ochre
        .dispatch(Command::CreateThread {
            thread_id: id.clone(),
            project_id: project_id.clone(),
            title: "remote".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        })
        .await
        .unwrap();
    id
}

async fn say(ochre: &Ochre, thread_id: &ThreadId) {
    ochre
        .dispatch(Command::SendMessage {
            thread_id: thread_id.clone(),
            turn_id: TurnId::new(),
            item_id: ItemId::new(),
            text: "hello".into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        })
        .await
        .unwrap();
}

fn kinds(messages: &[ServerMessage]) -> Vec<&'static str> {
    messages
        .iter()
        .map(|m| match m {
            ServerMessage::Hello { .. } => "hello",
            ServerMessage::Snapshot { .. } => "snapshot",
            ServerMessage::Events { .. } => "events",
            ServerMessage::ThreadEvents { .. } => "thread-events",
            ServerMessage::ThreadSnapshot { .. } => "thread-snapshot",
            ServerMessage::Synchronized { .. } => "synchronized",
            ServerMessage::ThreadSummaries { .. } => "summaries",
            ServerMessage::Response { .. } => "response",
            ServerMessage::Push { .. } => "push",
        })
        .collect()
}

fn has_item_event(messages: &[ServerMessage]) -> bool {
    messages.iter().any(|m| {
        matches!(m, ServerMessage::Events { events, .. }
            if events.iter().any(|e| matches!(e, Event::ItemUpserted { .. })))
    })
}

#[tokio::test]
async fn a_new_client_gets_a_snapshot_then_the_stream() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut replica = Replica::default();

    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    let first = take(&mut rx);
    assert_eq!(kinds(&first), ["snapshot", "synchronized"]);
    feed(&mut replica, &first);
    assert!(replica.synchronized);
    assert_eq!(replica.state.projects.len(), 1);
    assert!(replica.summaries.contains_key(&t));

    let second = project(&ochre, "two").await;
    s.update(Update::Committed(Default::default())).await;
    let next = take(&mut rx);
    feed(&mut replica, &next);
    assert!(replica.state.projects.contains_key(&second));
    assert_eq!(replica.seq, ochre.shell_at_head().await.unwrap().0);
}

#[tokio::test]
async fn a_client_resumes_from_its_cursor_without_a_snapshot() {
    let (_home, ochre) = engine().await;
    project(&ochre, "one").await;
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut replica = Replica::default();
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    feed(&mut replica, &take(&mut rx));
    drop(s);

    // Commits while the client is away.
    let missed = project(&ochre, "while away").await;
    project(&ochre, "and another").await;

    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    s.client_message(ClientMessage::Subscribe {
        since: Some(replica.seq),
    })
    .await;
    let resumed = take(&mut rx);
    assert_eq!(kinds(&resumed), ["events", "synchronized"], "{resumed:?}");
    feed(&mut replica, &resumed);
    assert!(replica.state.projects.contains_key(&missed));
    assert_eq!(replica.state.projects.len(), 3);
    assert_eq!(replica.seq, ochre.shell_at_head().await.unwrap().0);
}

#[tokio::test]
async fn a_cursor_the_log_no_longer_holds_gets_a_snapshot() {
    let (_home, ochre) = engine().await;
    project(&ochre, "one").await;
    let old = ochre.shell_at_head().await.unwrap().0;
    for n in 0..4 {
        project(&ochre, &format!("later {n}")).await;
    }
    ochre.trim_event_log(2).await.unwrap();
    assert!(matches!(
        ochre.events_since(old, 10).await.unwrap(),
        EventsSince::Gone { .. }
    ));
    // The newest events are still there for a client that is only slightly behind.
    let head = ochre.shell_at_head().await.unwrap().0;
    assert!(matches!(
        ochre.events_since(head - 1, 10).await.unwrap(),
        EventsSince::Events { .. }
    ));
    // Ahead of the log is as unusable as behind it.
    assert!(matches!(
        ochre.events_since(head + 5, 10).await.unwrap(),
        EventsSince::Gone { .. }
    ));

    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    s.client_message(ClientMessage::Subscribe { since: Some(old) })
        .await;
    let messages = take(&mut rx);
    assert_eq!(kinds(&messages), ["snapshot", "synchronized"]);
    let mut replica = Replica::default();
    feed(&mut replica, &messages);
    assert_eq!(replica.state.projects.len(), 5);
}

#[tokio::test]
async fn a_client_that_falls_behind_the_log_while_connected_is_resent_the_snapshot() {
    let (_home, ochre) = engine().await;
    project(&ochre, "one").await;
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut replica = Replica::default();
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    feed(&mut replica, &take(&mut rx));

    // Several commits the stalled client never saw, then the log is trimmed past its cursor.
    for n in 0..4 {
        project(&ochre, &format!("missed {n}")).await;
    }
    ochre.trim_event_log(1).await.unwrap();
    s.lagged().await;
    let messages = take(&mut rx);
    assert_eq!(kinds(&messages), ["snapshot"], "{messages:?}");
    feed(&mut replica, &messages);
    assert_eq!(replica.state.projects.len(), 5);
    assert_eq!(replica.seq, ochre.shell_at_head().await.unwrap().0);
}

#[tokio::test]
async fn items_reach_only_clients_that_subscribed_to_the_thread() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;

    let (mut phone, mut phone_rx) = session(&ochre, Scopes::owner());
    phone
        .client_message(ClientMessage::Subscribe { since: None })
        .await;
    let (mut desk, mut desk_rx) = session(&ochre, Scopes::owner());
    desk.client_message(ClientMessage::Subscribe { since: None })
        .await;
    desk.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: None,
    })
    .await;
    let mut desk_replica = Replica::default();
    let mut phone_replica = Replica::default();
    feed(&mut desk_replica, &take(&mut desk_rx));
    feed(&mut phone_replica, &take(&mut phone_rx));
    assert!(desk_replica.thread_seqs.contains_key(&t));

    say(&ochre, &t).await;
    phone.update(Update::Committed(Default::default())).await;
    desk.update(Update::Committed(Default::default())).await;
    let phone_got = take(&mut phone_rx);
    let desk_got = take(&mut desk_rx);
    assert!(!has_item_event(&phone_got), "{phone_got:?}");
    assert!(has_item_event(&desk_got), "{desk_got:?}");
    // The phone still learns the thread changed, from its summary.
    assert!(kinds(&phone_got).contains(&"summaries"));
    feed(&mut phone_replica, &phone_got);
    feed(&mut desk_replica, &desk_got);
    assert!(phone_replica.state.items.is_empty());
    assert!(!desk_replica.state.items.is_empty());
    assert!(phone_replica.summaries[&t].latest_user_message_at.is_some());
}

#[tokio::test]
async fn a_thread_resumes_from_its_own_cursor_and_snapshots_when_it_cannot() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    say(&ochre, &t).await;

    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut replica = Replica::default();
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    s.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: None,
    })
    .await;
    feed(&mut replica, &take(&mut rx));
    let at = replica.thread_seqs[&t];
    let items = replica.state.items.len();
    assert!(items > 0);
    s.client_message(ClientMessage::UnsubscribeThread {
        thread_id: t.clone(),
    })
    .await;

    say(&ochre, &t).await;
    s.drain().await;
    let quiet = take(&mut rx);
    assert!(!has_item_event(&quiet), "unsubscribed: {quiet:?}");
    // Subscribing again from the old seq replays only what happened since, as thread events.
    s.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: Some(at),
    })
    .await;
    let resumed = take(&mut rx);
    assert!(kinds(&resumed).contains(&"thread-events"), "{resumed:?}");
    assert!(!kinds(&resumed).contains(&"thread-snapshot"));
    feed(&mut replica, &resumed);
    assert!(replica.state.items.len() > items);

    // With the log trimmed past the cursor, the same request falls back to a snapshot.
    s.client_message(ClientMessage::UnsubscribeThread {
        thread_id: t.clone(),
    })
    .await;
    say(&ochre, &t).await;
    ochre.trim_event_log(1).await.unwrap();
    s.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: Some(at),
    })
    .await;
    assert!(kinds(&take(&mut rx)).contains(&"thread-snapshot"));
}

#[tokio::test]
async fn text_deltas_and_pings_are_pushed_to_the_right_clients() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    take(&mut rx);
    let delta = || Update::TextDelta {
        thread_id: t.clone(),
        turn_id: TurnId::new(),
        item_id: ItemId::new(),
        text: "hi".into(),
    };
    s.update(delta()).await;
    assert!(take(&mut rx).is_empty(), "not subscribed to the thread yet");
    s.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: None,
    })
    .await;
    take(&mut rx);
    s.update(delta()).await;
    let got = take(&mut rx);
    assert!(matches!(
        &got[..],
        [ServerMessage::Push { push: Push::TextDelta { text, .. } }] if text == "hi"
    ));
    s.update(Update::Themes).await;
    assert!(matches!(
        &take(&mut rx)[..],
        [ServerMessage::Push {
            push: Push::Reread { .. }
        }]
    ));
}

#[tokio::test]
async fn pushes_reach_the_clients_that_may_have_them() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    let (mut owner, mut owner_rx) = session(&ochre, Scopes::owner());
    let (out, mut paired_rx) = mpsc::channel(1024);
    let mut paired = Session::new(ochre.clone(), Scopes::owner(), Some("s1".into()), out);
    for s in [&mut owner, &mut paired] {
        s.client_message(ClientMessage::Subscribe { since: None })
            .await;
        s.client_message(ClientMessage::SubscribeThread {
            thread_id: t.clone(),
            since: None,
        })
        .await;
    }
    take(&mut owner_rx);
    take(&mut paired_rx);
    let output = || Update::OutputDelta {
        thread_id: t.clone(),
        turn_id: TurnId::new(),
        item_id: ItemId::new(),
        text: "out".into(),
    };
    for (s, rx) in [(&mut owner, &mut owner_rx), (&mut paired, &mut paired_rx)] {
        s.update(output()).await;
        s.update(Update::PromptSuggestion(t.clone())).await;
        s.update(Update::Settings).await;
        let got = take(rx);
        assert!(matches!(
            &got[..],
            [
                ServerMessage::Push { push: Push::OutputDelta { text, .. } },
                ServerMessage::Push { push: Push::PromptSuggestion { .. } },
                ServerMessage::Push { push: Push::Reread { topic: ochre_wire::Reread::Settings } },
            ] if text == "out"
        ));
    }
    // A thread nobody watches stays quiet.
    owner
        .client_message(ClientMessage::UnsubscribeThread {
            thread_id: t.clone(),
        })
        .await;
    owner.update(output()).await;
    assert!(take(&mut owner_rx).is_empty());
    // The window's own pings go to the owner only.
    owner.update(Update::PromptLink).await;
    owner.update(Update::Reach).await;
    assert!(matches!(
        &take(&mut owner_rx)[..],
        [
            ServerMessage::Push {
                push: Push::PromptLink
            },
            ServerMessage::Push { push: Push::Reach },
        ]
    ));
    paired.update(Update::PromptLink).await;
    paired.update(Update::Reach).await;
    assert!(take(&mut paired_rx).is_empty());
}

#[tokio::test]
async fn a_state_changing_answer_names_the_log_head_it_left() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut updates = ochre.subscribe();
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    s.client_message(ClientMessage::Request {
        id: 1,
        method: "dispatch".into(),
        params: json!({ "command": Command::DeleteThread { thread_id: t } }),
        key: None,
    })
    .await;
    while !matches!(updates.recv().await, Ok(Update::Committed(_))) {}
    s.drain().await;
    let ServerMessage::Response { seq, error, .. } = answer(&mut rx).await else {
        panic!("a response");
    };
    assert!(error.is_none());
    assert_eq!(seq, Some(ochre.head_seq().await.unwrap()));
    s.client_message(ClientMessage::Request {
        id: 2,
        method: "ping".into(),
        params: Value::Null,
        key: None,
    })
    .await;
    let ServerMessage::Response { seq, .. } = answer(&mut rx).await else {
        panic!("a response");
    };
    assert_eq!(seq, None);
}

#[tokio::test]
async fn bootstrap_answers_and_topics_start_and_stop_with_their_watchers() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let slices = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(slices["cleanup_report"], Value::Null);
    assert_eq!(slices["custom_themes"], json!([]));
    assert!(slices["keybindings"]["custom"].is_array(), "{slices}");
    let live = Arc::new(AtomicUsize::new(0));
    let (up, down) = (live.clone(), live.clone());
    ochre.feeds().register(
        "load",
        move || {
            up.fetch_add(1, Ordering::SeqCst);
        },
        move || {
            down.fetch_sub(1, Ordering::SeqCst);
        },
    );
    let other = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    for ctx in [&ctx, &other] {
        call(ctx, "topic_subscribe", json!({ "topic": "load" }))
            .await
            .unwrap();
    }
    // The same socket asking twice is one watcher.
    call(&ctx, "topic_subscribe", json!({ "topic": "load" }))
        .await
        .unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 1);
    call(&ctx, "topic_unsubscribe", json!({ "topic": "load" }))
        .await
        .unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 1);
    drop(other);
    assert_eq!(live.load(Ordering::SeqCst), 0);
    let missing = call(&ctx, "topic_subscribe", json!({ "topic": "nope" })).await;
    assert_eq!(missing.unwrap_err().code, "not-found");
}

async fn answer(rx: &mut mpsc::Receiver<ServerMessage>) -> ServerMessage {
    loop {
        let message = rx.recv().await.unwrap();
        if matches!(message, ServerMessage::Response { .. }) {
            return message;
        }
    }
}

fn request(id: u64, method: &str, params: Value) -> ClientMessage {
    ClientMessage::Request {
        id,
        method: method.into(),
        params,
        key: None,
    }
}

#[tokio::test]
async fn requests_run_the_facade_and_are_checked_against_the_scope_table() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;

    let (mut reader, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    reader
        .client_message(request(
            1,
            "read_thread",
            serde_json::to_value(ThreadParams {
                thread_id: t.clone(),
            })
            .unwrap(),
        ))
        .await;
    let ServerMessage::Response {
        id, result, error, ..
    } = answer(&mut rx).await
    else {
        unreachable!()
    };
    assert_eq!((id, error), (1, None));
    assert_eq!(result.unwrap()["id"], t.as_str());

    let send = serde_json::to_value(SendParams {
        thread_id: t.clone(),
        text: "x".into(),
    })
    .unwrap();
    reader
        .client_message(request(2, "send", send.clone()))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");

    reader
        .client_message(request(3, "no_such_method", Value::Null))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "unknown-method");

    let (mut owner, mut rx) = session(&ownerless(&ochre), Scopes::owner());
    owner.client_message(request(4, "send", send)).await;
    let ServerMessage::Response { result, error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert!(error.is_none() && result.unwrap()["turn_id"].is_string());
    owner
        .client_message(request(5, "read_thread", json!({ "thread_id": "nope" })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "not-found");
    owner
        .client_message(request(6, "read_thread", json!({})))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "invalid");
}

fn ownerless(ochre: &Ochre) -> Ochre {
    ochre.clone()
}

#[tokio::test]
async fn files_and_diffs_stay_inside_the_thread_workspace() {
    let (home, ochre) = engine().await;
    let root = home.path().join("work");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.txt"), "hello").unwrap();
    let p = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: p.clone(),
            name: "w".into(),
            root: root.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let t = thread(&ochre, &p).await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let read = call(
        &ctx,
        "file_read",
        json!({ "thread_id": t, "path": "a.txt" }),
    )
    .await
    .unwrap();
    assert_eq!(read["contents"], "hello");
    let list = call(&ctx, "file_list", json!({ "thread_id": t }))
        .await
        .unwrap();
    assert_eq!(list[0]["path"], "a.txt");
    let outside = call(
        &ctx,
        "file_read",
        json!({ "thread_id": t, "path": "../secret" }),
    )
    .await;
    assert!(outside.is_err(), "{outside:?}");
}

#[tokio::test]
async fn a_terminal_opens_resizes_and_reports_a_frame() {
    let (home, ochre) = engine().await;
    let root = home.path().join("term");
    std::fs::create_dir_all(&root).unwrap();
    let p = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: p.clone(),
            name: "t".into(),
            root: root.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let t = thread(&ochre, &p).await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let open = json!({ "thread_id": t, "terminal_id": "term-1", "cols": 60, "rows": 12 });
    call(&ctx, "terminal_open", open.clone()).await.unwrap();
    let frame = call(
        &ctx,
        "terminal_read",
        json!({ "thread_id": t, "terminal_id": "term-1" }),
    )
    .await
    .unwrap();
    assert_eq!(
        (frame["cols"].clone(), frame["rows"].clone()),
        (json!(60), json!(12))
    );
    assert_eq!(ctx.attached.lock().unwrap().len(), 1);
    call(
        &ctx,
        "terminal_resize",
        json!({ "thread_id": t, "terminal_id": "term-1", "cols": 90, "rows": 20 }),
    )
    .await
    .unwrap();
    let frame = call(
        &ctx,
        "terminal_read",
        json!({ "thread_id": t, "terminal_id": "term-1" }),
    )
    .await
    .unwrap();
    assert_eq!(frame["cols"], 90);
    let missing = call(
        &ctx,
        "terminal_read",
        json!({ "thread_id": t, "terminal_id": "term-9" }),
    )
    .await;
    assert_eq!(missing.unwrap_err().code, "not-found");

    // The shell's output reaches an attached client as a coalesced frame.
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    s.update(Update::Terminal {
        thread_id: t.clone(),
        terminal_id: "term-1".into(),
    })
    .await;
    assert!(!s.has_dirty_terminals(), "this socket attached nothing");
    s.client_message(request(
        1,
        "terminal_attach",
        json!({ "thread_id": t, "terminal_id": "term-1" }),
    ))
    .await;
    answer(&mut rx).await;
    // Attaching asks for the whole screen; a client that has it is sent only what changes.
    s.terminals_requested().await;
    s.flush_terminals().await;
    let sent = take(&mut rx);
    let [
        ServerMessage::Push {
            push: Push::Terminal { frame },
        },
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    assert_eq!((frame.changed.clone(), frame.lines.len()), (None, 20));
    s.update(Update::Terminal {
        thread_id: t.clone(),
        terminal_id: "term-1".into(),
    })
    .await;
    s.flush_terminals().await;
    for message in take(&mut rx) {
        let ServerMessage::Push {
            push: Push::Terminal { frame },
        } = message
        else {
            panic!("{message:?}");
        };
        assert!(frame.changed.is_some(), "a second frame is a delta");
    }
    ochre.close_terminal(&t, "term-1");
}

#[tokio::test]
async fn no_scoped_method_is_unknown_to_the_dispatcher() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre,
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    for (method, _) in METHODS {
        if let Err(e) = call(&ctx, method, Value::Null).await {
            assert_ne!(e.code, "unknown-method", "{method}");
        }
    }
}

#[tokio::test]
async fn the_socket_needs_a_ticket_that_works_once() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = router(ochre.clone(), "secret".into());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });

    let mint = |token: &'static str| {
        tokio::task::spawn_blocking(move || {
            ureq::post(format!("http://127.0.0.1:{port}/api/ws-ticket"))
                .header("Authorization", format!("Bearer {token}"))
                .send_empty()
        })
    };
    assert!(
        mint("wrong").await.unwrap().is_err(),
        "a bad token mints nothing"
    );
    let body: Value = serde_json::from_str(
        &mint("secret")
            .await
            .unwrap()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap(),
    )
    .unwrap();
    let ticket = body["ticket"].as_str().unwrap().to_owned();

    let url = format!("ws://127.0.0.1:{port}/rpc?ticket={ticket}");
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let next = async |socket: &mut tokio_tungstenite::WebSocketStream<_>| -> ServerMessage {
        loop {
            if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
                return serde_json::from_str(text.as_str()).unwrap();
            }
        }
    };
    assert!(
        matches!(next(&mut socket).await, ServerMessage::Hello { protocol, .. } if protocol == ochre_wire::PROTOCOL)
    );
    let subscribe = serde_json::to_string(&ClientMessage::Subscribe { since: None }).unwrap();
    socket.send(Message::text(subscribe)).await.unwrap();
    let mut replica = Replica::default();
    while !replica.synchronized {
        let message = next(&mut socket).await;
        replica.apply(&message);
    }
    assert!(replica.state.projects.contains_key(&p));

    // The same ticket is spent.
    assert!(tokio_tungstenite::connect_async(&url).await.is_err());
    // A change after the sync reaches the live socket.
    let second = project(&ochre, "two").await;
    while !replica.state.projects.contains_key(&second) {
        let message = next(&mut socket).await;
        replica.apply(&message);
    }

    // A save over the socket leaves a text it was not made from alone.
    let files = ochre_testdir::tempdir().unwrap();
    std::fs::write(files.path().join("a.txt"), "an agent's").unwrap();
    let p = ochre
        .create_project("files", &files.path().to_string_lossy())
        .await
        .unwrap();
    for (id, base, code) in [
        (7, "read", Some(ochre_wire::workspace::CHANGED)),
        (8, "an agent's", None),
    ] {
        let write = request(
            id,
            "workspace_write",
            json!({
                "root": { "project": p }, "path": "a.txt", "contents": "mine",
                "replaces": [ochre_wire::workspace::revision(base)]
            }),
        );
        let write = serde_json::to_string(&write).unwrap();
        socket.send(Message::text(write)).await.unwrap();
        let error = loop {
            if let ServerMessage::Response { error, .. } = next(&mut socket).await {
                break error;
            }
        };
        assert_eq!(error.map(|e| e.code).as_deref(), code);
    }
    let disk = std::fs::read_to_string(files.path().join("a.txt")).unwrap();
    assert_eq!(disk, "mine");
}

// The in-process link answers as a socket does: same session, same dispatcher.

async fn local_client(ochre: &Ochre, scopes: Scopes) -> ochre_client::Client {
    ochre_client::Client::over(
        crate::local::link(ochre.clone(), scopes, &tokio::runtime::Handle::current()),
        &tokio::runtime::Handle::current(),
    )
}

#[tokio::test]
async fn the_local_link_syncs_and_answers_like_a_socket() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let client = local_client(&ochre, Scopes::owner()).await;
    client.synced().await;
    assert_eq!(client.list_projects().len(), 1);
    assert_eq!(client.list_projects()[0].id, p);
    let pong = client
        .call::<ochre_wire::method::Ping>(ochre_wire::Empty {})
        .await
        .unwrap();
    assert_eq!(pong, ochre_wire::Empty {});
}

/// The client's replica answers as the engine's own reads do.
fn same_as_engine(client: &ochre_client::Client, ochre: &Ochre, watched: &[&ThreadId]) {
    assert_eq!(client.list_threads(true), ochre.list_threads(None, true));
    assert_eq!(client.list_threads(false), ochre.list_threads(None, false));
    for id in watched {
        assert_eq!(client.thread(id), ochre.read_thread(id));
    }
    assert_eq!(
        client.pending_requests(None).len(),
        ochre.pending_requests(None).len()
    );
}

#[tokio::test]
async fn the_replica_reads_match_the_engines_after_every_step() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let client = local_client(&ochre, Scopes::owner()).await;
    client.synced().await;
    let t1 = thread(&ochre, &p).await;
    let t2 = thread(&ochre, &p).await;
    // A mutating call resolves after the replica holds what it changed.
    client
        .call::<ochre_wire::method::Dispatch>(ochre_wire::DispatchParams {
            command: Command::RenameThread {
                thread_id: t1.clone(),
                title: "renamed".into(),
            },
        })
        .await
        .unwrap();
    assert_eq!(client.summary(&t1).unwrap().thread.title, "renamed");
    same_as_engine(&client, &ochre, &[]);
    let one = client.watch(&t1);
    let two = client.watch(&t2);
    let mut updates = client.listen();
    while client.thread(&t1).is_none() || client.thread(&t2).is_none() {
        tokio::time::timeout(std::time::Duration::from_secs(10), updates.recv())
            .await
            .expect("thread snapshots")
            .ok();
    }
    same_as_engine(&client, &ochre, &[&t1, &t2]);
    ochre
        .dispatch(Command::DeleteThread {
            thread_id: t2.clone(),
        })
        .await
        .unwrap();
    client
        .call::<ochre_wire::method::Ping>(ochre_wire::Empty {})
        .await
        .unwrap();
    // Dropping a watch frees the thread's items; the other stays.
    drop(one);
    assert!(client.thread(&t1).is_none());
    assert_eq!(client.watched(), 1);
    drop(two);
    assert_eq!(client.watched(), 0);
}

#[tokio::test]
async fn the_local_link_refuses_what_its_scopes_do_not_allow() {
    let (_home, ochre) = engine().await;
    let client = local_client(&ochre, Scopes::only([Scope::Read])).await;
    let denied = client
        .call::<ochre_wire::method::AccessListMethod>(ochre_wire::Empty {})
        .await;
    assert!(matches!(
        denied,
        Err(ochre_client::ClientError::Wire(e)) if e.code == "forbidden"
    ));
}

#[tokio::test]
async fn the_hello_is_the_same_on_both_links() {
    let (_home, ochre) = engine().await;
    let (socket_side, _rx) = session(&ochre, Scopes::owner());
    let client = local_client(&ochre, Scopes::owner()).await;
    // Only the id differs: each keeps its own answers to keyed requests here.
    let same = |hello: &ServerMessage| match hello.clone() {
        ServerMessage::Hello {
            protocol,
            home_id,
            features,
            about,
            ..
        } => (protocol, home_id, features, about),
        other => panic!("{other:?}"),
    };
    let hello = client.hello().await.unwrap();
    assert_eq!(same(&hello), same(&socket_side.hello()));
}

#[tokio::test]
async fn watched_topics_push_their_data_and_a_new_watch_starts_again() {
    let (_home, ochre) = engine().await;
    let (out, mut rx) = mpsc::channel(64);
    let ctx = Ctx::new(ochre, Scopes::owner(), None, out);
    for topic in ["process-monitor", "host-resources", "port-scanner"] {
        for _ in 0..2 {
            call(&ctx, "topic_subscribe", json!({ "topic": topic }))
                .await
                .unwrap();
            let data = loop {
                let message = tokio::time::timeout(std::time::Duration::from_secs(20), rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if let ServerMessage::Push {
                    push: Push::Topic { topic: got, data },
                } = message
                    && got == topic
                {
                    break data;
                }
            };
            assert!(data.get("seq").is_some(), "{topic}: {data}");
            call(&ctx, "topic_unsubscribe", json!({ "topic": topic }))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn the_diagnostics_methods_answer_and_a_refused_stop_has_a_code() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(ochre, Scopes::owner(), None, mpsc::channel(8).0);
    let storage = call(&ctx, "database_storage", Value::Null).await.unwrap();
    assert!(storage["status"]["database_bytes"].is_u64(), "{storage}");
    let logs = call(&ctx, "logs_dir", Value::Null).await.unwrap();
    assert!(logs["path"].as_str().is_some_and(|p| !p.is_empty()));
    assert_eq!(
        call(&ctx, "cleanup_report", Value::Null).await.unwrap(),
        Value::Null
    );
    let history = call(
        &ctx,
        "process_history",
        json!({ "window_ms": 60_000, "bucket_ms": 15_000 }),
    )
    .await
    .unwrap();
    assert_eq!(history["window_ms"], 60_000);
    let refused = call(&ctx, "server_stop", json!({ "pid": 4_000_000, "port": 9 }))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "server-not-found");
    assert!(scope_of_is("server_stop", Scope::Operate));
    assert!(scope_of_is("database_reclaim_request", Scope::Admin));
    assert!(scope_of_is("process_history", Scope::Read));
}

fn scope_of_is(method: &str, scope: Scope) -> bool {
    METHODS
        .iter()
        .any(|(name, s)| *name == method && *s == scope)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_watches_a_topic_reads_slices_and_may_block_on_the_local_link() {
    let (_home, ochre) = engine().await;
    let client = local_client(&ochre, Scopes::owner()).await;
    client.synced().await;
    assert!(client.slices().cleanup_report.is_none());
    let watch = client.watch_topic("port-scanner");
    let mut updates = client.listen();
    loop {
        if let ochre_client::ClientUpdate::Topic { topic, .. } = updates.recv().await.unwrap()
            && topic == "port-scanner"
        {
            break;
        }
    }
    assert!(client.topic_arrivals("port-scanner") > 0);
    assert!(
        client
            .topic_as::<ochre_wire::port_scanner::Feed>("port-scanner")
            .is_some()
    );
    drop(watch);
    assert_eq!(client.topic_arrivals("port-scanner"), 0);
    let stored = client
        .call_sync::<ochre_wire::method::DatabaseStorageMethod>(ochre_wire::Empty {})
        .unwrap();
    assert!(!stored.requested);
}

#[tokio::test]
async fn themes_and_keybindings_are_edited_through_methods_and_read_back_in_the_slices() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(ochre, Scopes::owner(), None, mpsc::channel(8).0);
    let theme = ochre_wire::themes::parse_text(
        r##"{"version":1,"name":"Mine","appearance":"dark","canvas":"#101010","accent":"#3377ff","colors":{"accent":"#3377ff"}}"##,
    )
    .unwrap();
    let installed = call(&ctx, "theme_install", serde_json::to_value(&theme).unwrap())
        .await
        .unwrap();
    assert_eq!(installed["id"], "mine");
    let slices = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(slices["custom_themes"].as_array().unwrap().len(), 1);
    let refused = call(&ctx, "theme_use", json!({ "id": "no-such-theme" }))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid");
    call(&ctx, "themes_remove", json!({ "ids": ["mine"] }))
        .await
        .unwrap();
    let rule = json!({ "key": "mod+shift+y", "command": "chat.new" });
    let saved = call(
        &ctx,
        "keybinding_upsert",
        json!({ "rule": rule, "replace": null }),
    )
    .await
    .unwrap();
    assert!(
        saved["custom"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["key"] == "mod+shift+y")
    );
    let after = call(&ctx, "keybinding_remove", rule).await.unwrap();
    assert!(
        !after["custom"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["key"] == "mod+shift+y")
    );
}

#[tokio::test]
async fn settings_travel_to_admin_sessions_and_a_stale_write_is_refused() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let reader = Ctx::new(
        ochre.clone(),
        Scopes::only([ochre_wire::Scope::Read]),
        Some("s".into()),
        tokio::sync::mpsc::channel(8).0,
    );
    let slices = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(slices["settings"]["language"], "en");
    assert_eq!(slices["policy"]["document"], Value::Null);
    assert_eq!(
        slices["host"]["home"],
        ochre.config().home.display().to_string()
    );
    let revision = slices["settings_revision"].as_u64().unwrap();
    let hidden = call(&reader, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(hidden["settings"], Value::Null);
    assert_eq!(hidden["looks"]["language"], "en");
    assert_eq!(slices.get("looks"), None);

    let mut settings = ochre.settings();
    settings.language = "de".into();
    let saved = call(
        &ctx,
        "settings_update",
        json!({ "settings": settings, "revision": revision }),
    )
    .await
    .unwrap();
    assert_eq!(saved["settings"]["language"], "de");
    assert_eq!(saved["revision"], revision + 1);
    // The same revision again is stale now.
    let stale = call(
        &ctx,
        "settings_update",
        json!({ "settings": settings, "revision": revision }),
    )
    .await
    .unwrap_err();
    assert_eq!(stale.code, "conflict");
    assert_eq!(ochre.settings().language, "de");
    // A session without admin reads the change, and may not make one.
    let hidden = call(&reader, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(hidden["looks"]["language"], "de");
    let (mut session, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Operate]));
    session
        .client_message(request(
            1,
            "settings_update",
            json!({ "settings": ochre.settings() }),
        ))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn secrets_are_set_found_copied_and_removed_by_name() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let has = |name: &'static str| {
        let ctx = ctx.clone();
        async move {
            call(&ctx, "secret_has", json!({ "name": name }))
                .await
                .unwrap()["present"]
                .as_bool()
                .unwrap()
        }
    };
    assert!(!has("a").await);
    call(&ctx, "secret_set", json!({ "name": "a", "value": "v" }))
        .await
        .unwrap();
    assert!(has("a").await);
    let copied = call(&ctx, "secret_copy", json!({ "from": "a", "to": "b" }))
        .await
        .unwrap();
    assert_eq!(copied["present"], true);
    assert_eq!(ochre.secrets().get("b").unwrap().as_deref(), Some("v"));
    let none = call(&ctx, "secret_copy", json!({ "from": "zz", "to": "c" }))
        .await
        .unwrap();
    assert_eq!(none["present"], false);
    call(&ctx, "secret_remove", json!({ "name": "a" }))
        .await
        .unwrap();
    assert!(!has("a").await);
    let refused = call(&ctx, "secret_set", json!({ "name": "../x", "value": "v" }))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid");
    assert!(
        call(&ctx, "endpoint_info", Value::Null)
            .await
            .unwrap()
            .is_null()
    );
}

#[tokio::test]
async fn scheduled_tasks_are_slices_edited_by_methods_and_webhook_tokens_stay_with_admins() {
    let (_home, ochre) = engine().await;
    let project_id = project(&ochre, "p").await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let reader = Ctx::new(
        ochre.clone(),
        Scopes::only([ochre_wire::Scope::Read]),
        Some("s".into()),
        tokio::sync::mpsc::channel(8).0,
    );
    let task = call(
        &ctx,
        "scheduled_task_upsert",
        json!({
            "title": "Hook",
            "prompt": "Handle it",
            "schedule": { "type": "webhook" },
            "project_id": project_id,
        }),
    )
    .await
    .unwrap();
    let id = task["id"].as_str().unwrap().to_owned();
    assert!(task["webhook_token"].is_string());

    let owner = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(owner["scheduled_tasks"][0]["id"], id.as_str());
    assert!(owner["scheduled_tasks"][0]["webhook_token"].is_string());
    let read_only = call(&reader, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(read_only["scheduled_tasks"][0]["id"], id.as_str());
    assert_eq!(
        read_only["scheduled_tasks"][0]["webhook_token"],
        Value::Null
    );

    // A bad schedule is refused with the engine's wording.
    let bad = call(
        &ctx,
        "scheduled_task_upsert",
        json!({ "id": id, "schedule": { "type": "interval", "every_ms": 1000 } }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.code, "invalid");
    assert_eq!(bad.message, "Enter an interval of at least one minute.");

    call(
        &ctx,
        "scheduled_task_enable",
        json!({ "id": id, "enabled": false }),
    )
    .await
    .unwrap();
    assert!(!ochre.scheduled_task(&id).unwrap().enabled);
    let has = call(&ctx, "scheduled_webhook_has_secret", json!({ "id": id }))
        .await
        .unwrap();
    assert_eq!(has["present"], false);
    call(&ctx, "scheduled_webhook_rotate", json!({ "id": id }))
        .await
        .unwrap();
    let log = call(&ctx, "scheduled_webhook_deliveries", json!({ "id": id }))
        .await
        .unwrap();
    assert_eq!(log, json!([]));
    call(&ctx, "scheduled_task_delete", json!({ "id": id }))
        .await
        .unwrap();
    assert!(ochre.scheduled_tasks().is_empty());
}

#[tokio::test]
async fn the_workflows_page_reads_one_view_and_unknown_runs_are_refused() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let view = call(&ctx, "workflows_view", json!({})).await.unwrap();
    assert_eq!(view["available"], ochre.workflows().is_some());
    assert_eq!(view["runs"], json!([]));
    assert_eq!(view["questions"], json!([]));
    let missing = call(&ctx, "workflow_cancel", json!({ "id": "wfr_nope" }))
        .await
        .unwrap_err();
    assert_eq!(missing.code, "invalid");
    let files = call(&ctx, "workflow_definitions", Value::Null)
        .await
        .unwrap();
    assert_eq!(files, json!([]));
    let bad = call(
        &ctx,
        "workflow_definition_delete",
        json!({ "file": "../x.ts" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.code, "invalid");
}

#[tokio::test]
async fn bootstrap_tells_the_repository_of_a_project_and_no_login() {
    let (_home, ochre) = engine().await;
    let dir = ochre_testdir::tempdir().unwrap();
    let app = dir.path().join("mono").join("app");
    std::fs::create_dir_all(&app).unwrap();
    let git = dir.path().join("mono").join(".git");
    std::fs::create_dir_all(&git).unwrap();
    std::fs::write(
        git.join("config"),
        "[remote \"origin\"]\n\turl = https://ada:s3cret@git.test/Acme/Mono.git\n",
    )
    .unwrap();
    let id = ochre
        .create_project("app", &app.to_string_lossy())
        .await
        .unwrap();
    let plain = ochre
        .create_project("plain", &dir.path().to_string_lossy())
        .await
        .unwrap();
    let (out, _rx) = tokio::sync::mpsc::channel(8);
    let ctx = Ctx::new(ochre.clone(), Scopes::owner(), None, out);
    let slices = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    assert_eq!(
        slices["repositories"][id.as_str()],
        json!({
            "key": "git.test/acme/mono", "path": "app", "name": "Acme/Mono",
            "url": "https://git.test/Acme/Mono.git",
        })
    );
    assert!(slices["repositories"].get(plain.as_str()).is_none());
    let told = slices.to_string();
    assert!(!told.contains("s3cret") && !told.contains("ada:"));
}

#[tokio::test]
async fn model_lists_come_with_bootstrap_without_starting_any_probe() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let slices = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    let lists = slices["models"].as_array().unwrap();
    let claude = lists.iter().find(|l| l["kind"] == "claude-code").unwrap();
    assert_eq!(claude["known"], true);
    assert!(!claude["models"].as_array().unwrap().is_empty());
    assert!(!claude["names"].as_array().unwrap().is_empty());
    // An ACP agent nobody asked about has no catalog, and reading the lists did not start one.
    let opencode = lists.iter().find(|l| l["kind"] == "open-code").unwrap();
    assert_eq!(opencode["known"], false);
    assert!(lists.iter().all(|l| l["kind"] != "acp"));
}

#[tokio::test]
async fn provider_updates_are_checked_and_run_by_method_for_the_providers_that_have_them() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let found = call(
        &ctx,
        "provider_update_check",
        json!({ "kind": "pi", "force": true }),
    )
    .await
    .unwrap();
    assert_eq!(found["update"], Value::Null);
    let refused = call(&ctx, "provider_update_run", json!({ "kind": "pi" }))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid");
    assert_eq!(
        refused.message,
        "Only Claude Code, Codex and Muse Code can be updated from here."
    );
}

#[tokio::test]
async fn a_sign_in_is_read_and_cancelled_by_target_and_needs_admin_to_change() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let target = json!({ "type": "builtin", "id": "pi" });
    let state = call(&ctx, "auth_state", json!({ "target": target }))
        .await
        .unwrap();
    assert_eq!(state["phase"], "idle");
    assert_eq!(state["signed_in"], false);
    call(&ctx, "auth_cancel", json!({ "target": target }))
        .await
        .unwrap();
    let (mut reader, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    reader
        .client_message(request(1, "auth_cancel", json!({ "target": target })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn agents_tools_and_text_generators_are_managed_by_method_and_need_admin() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let local = call(
        &ctx,
        "acp_local_add",
        json!({ "label": "Mine", "command": "mine-agent", "args": ["--acp"] }),
    )
    .await
    .unwrap();
    let id = local["id"].as_str().unwrap().to_owned();
    assert_eq!(local["label"], "Mine");
    let refused = call(
        &ctx,
        "acp_local_add",
        json!({ "label": "", "command": "wrapper.cmd" }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, "invalid");
    let status = call(&ctx, "acp_agents_status", json!({ "ids": [id] }))
        .await
        .unwrap();
    assert_eq!(status[0]["id"], id.as_str());
    assert_eq!(status[0]["ready"], false, "{status}");
    call(&ctx, "acp_agent_remove", json!({ "id": id }))
        .await
        .unwrap();
    assert_eq!(ochre.settings().acp_agents.len(), 0);
    let missing = call(&ctx, "acp_agent_remove", json!({ "id": id }))
        .await
        .unwrap_err();
    assert_eq!(missing.code, "not-found");

    call(
        &ctx,
        "mcp_server_save",
        json!({
            "name": "docs",
            "server": { "command": "docs-server", "args": ["--stdio"] },
            "typed_secrets": false,
        }),
    )
    .await
    .unwrap();
    let listed = call(&ctx, "tools_list", json!({})).await.unwrap();
    assert_eq!(listed["list"]["mcp_servers"][0]["name"], "docs");
    assert_eq!(listed["transports"][0]["command"], "docs-server");
    assert!(listed["list"]["mcp_servers"][0].get("transport").is_none());
    call(&ctx, "mcp_server_save", json!({ "name": "docs" }))
        .await
        .unwrap();
    let listed = call(&ctx, "tools_list", json!({})).await.unwrap();
    assert_eq!(listed["list"]["mcp_servers"], json!([]));

    call(
        &ctx,
        "antigravity_api_key_set",
        json!({ "key": " sk-test " }),
    )
    .await
    .unwrap();
    let key = call(&ctx, "antigravity_api_key", json!({})).await.unwrap();
    assert_eq!(key["key"], "sk-test");
    call(&ctx, "antigravity_api_key_set", json!({ "key": null }))
        .await
        .unwrap();
    let key = call(&ctx, "antigravity_api_key", json!({})).await.unwrap();
    assert_eq!(key["key"], Value::Null);
    let install = call(&ctx, "antigravity_install", json!({})).await.unwrap();
    assert_eq!(install["phase"], "idle");

    let generator = json!({
        "id": "g1", "kind": "openaiCompatible", "name": "Local", "base_url": "http://127.0.0.1:1/v1",
    });
    call(
        &ctx,
        "text_generator_save",
        json!({ "generator": generator, "key": "k" }),
    )
    .await
    .unwrap();
    assert_eq!(ochre.text_generator_key("g1").as_deref(), Some("k"));
    let bad = call(
        &ctx,
        "text_generator_models",
        json!({ "kind": "openaiCompatible", "base_url": "ftp://nope", "id": "g1" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.code, "invalid");
    call(&ctx, "text_generator_remove", json!({ "id": "g1" }))
        .await
        .unwrap();
    assert_eq!(ochre.text_generator_key("g1"), None);

    let (mut reader, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    for (method, params) in [
        ("acp_local_add", json!({ "label": "x", "command": "x" })),
        ("mcp_server_save", json!({ "name": "x" })),
        ("antigravity_api_key", json!({})),
        ("text_generator_remove", json!({ "id": "g1" })),
    ] {
        reader.client_message(request(1, method, params)).await;
        let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
            unreachable!()
        };
        assert_eq!(error.unwrap().code, "forbidden", "{method}");
    }
}

#[tokio::test]
async fn workspace_methods_resolve_the_root_on_the_host_and_stay_inside_it() {
    let (home, ochre) = engine().await;
    let root = home.path().join("work");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src").join("main.rs"), "fn main() {}\n").unwrap();
    let p = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: p.clone(),
            name: "w".into(),
            root: root.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let t = thread(&ochre, &p).await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let by_thread = json!({ "thread": t });
    let by_project = json!({ "project": p });
    let named = call(&ctx, "workspace_root", by_project.clone())
        .await
        .unwrap();
    assert_eq!(named["path"], root.to_string_lossy().as_ref());
    let nobody = call(&ctx, "workspace_root", json!({})).await.unwrap();
    assert_eq!(nobody["path"], Value::Null);

    let found = call(
        &ctx,
        "workspace_search",
        json!({ "root": by_thread, "query": "main", "limit": 10 }),
    )
    .await
    .unwrap();
    assert_eq!(found["entries"][0]["path"], "src/main.rs");
    let tree = call(&ctx, "workspace_tree", by_project.clone())
        .await
        .unwrap();
    assert_eq!(tree["files"][0]["path"], "src/main.rs");

    call(
        &ctx,
        "workspace_write",
        json!({ "root": by_project, "path": "src/main.rs", "contents": "fn main() { 1 }\n" }),
    )
    .await
    .unwrap();
    let read = call(
        &ctx,
        "workspace_read",
        json!({ "root": by_project, "path": "src/main.rs" }),
    )
    .await
    .unwrap();
    assert_eq!(read["contents"], "fn main() { 1 }\n");
    // A save says which texts it may replace; the agent's is not one of them.
    std::fs::write(root.join("src").join("main.rs"), "// an agent's\n").unwrap();
    let write = json!({
        "root": by_project, "path": "src/main.rs", "contents": "fn main() { 2 }\n",
        "replaces": [ochre_wire::workspace::revision("fn main() { 1 }\n")]
    });
    let changed = call(&ctx, "workspace_write", write).await.unwrap_err();
    assert_eq!(changed.code, ochre_wire::workspace::CHANGED);
    assert_eq!(
        std::fs::read_to_string(root.join("src").join("main.rs")).unwrap(),
        "// an agent's\n"
    );
    let created = call(
        &ctx,
        "workspace_create",
        json!({ "root": by_thread, "path": "docs/plan.md", "contents": "# Plan\n" }),
    )
    .await
    .unwrap();
    assert_eq!(created["path"], "docs/plan.md");
    assert!(root.join("docs").join("plan.md").is_file());

    let missing = call(
        &ctx,
        "workspace_read",
        json!({ "root": by_project, "path": "nope.txt" }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.code, "missing");
    assert_eq!(missing.message, "nope.txt");
    for path in ["../secret", "src/../../secret"] {
        for method in ["workspace_read", "workspace_write", "workspace_create"] {
            let refused = call(
                &ctx,
                method,
                json!({ "root": by_project, "path": path, "contents": "x" }),
            )
            .await
            .unwrap_err();
            assert_eq!(refused.code, "invalid", "{method} {path}");
        }
    }
    let absolute = home.path().join("outside.txt");
    std::fs::write(&absolute, "secret").unwrap();
    let by_whole_path =
        json!({ "root": by_project, "path": absolute.to_string_lossy(), "contents": "x" });
    // The owner's window may look at a file a reply links to, never change it. What a paired
    // session may read is in `sec_a_session_sees_files_outside_the_workspace_only_in_known_folders`.
    let read = call(&ctx, "workspace_read", by_whole_path.clone()).await;
    assert_eq!(read.unwrap()["contents"], "secret");
    for method in ["workspace_write", "workspace_create"] {
        let refused = call(&ctx, method, by_whole_path.clone()).await;
        assert!(refused.is_err(), "{method}: {refused:?}");
    }
    assert_eq!(std::fs::read_to_string(&absolute).unwrap(), "secret");
    assert!(!root.join("..").join("secret").exists());
    let unknown = call(&ctx, "workspace_tree", json!({ "thread": ThreadId::new() }))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, "not-found");

    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Files]));
    guest
        .client_message(request(
            1,
            "workspace_write",
            json!({ "root": by_project, "path": "a.txt", "contents": "x" }),
        ))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn assets_are_read_by_reference_and_a_repo_root_must_belong_to_the_thread() {
    use base64::Engine as _;
    let (home, ochre) = engine().await;
    let root = home.path().join("work");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("icon.png"), [1u8, 2, 3]).unwrap();
    std::fs::write(root.join("favicon.svg"), "<svg/>").unwrap();
    let p = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: p.clone(),
            name: "w".into(),
            root: root.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let t = thread(&ochre, &p).await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let bytes = |v: &Value| {
        base64::engine::general_purpose::STANDARD
            .decode(v["data"].as_str().unwrap())
            .unwrap()
    };
    let got = call(
        &ctx,
        "asset_get",
        json!({ "kind": "workspace", "root": { "project": p }, "path": "icon.png" }),
    )
    .await
    .unwrap();
    assert_eq!(got["name"], "icon.png");
    assert_eq!(bytes(&got), [1, 2, 3]);

    let attachments = ochre.attachments_dir();
    std::fs::create_dir_all(&attachments).unwrap();
    std::fs::write(attachments.join("a.png"), [9u8]).unwrap();
    let got = call(
        &ctx,
        "asset_get",
        json!({ "kind": "attachment", "file": "a.png" }),
    )
    .await
    .unwrap();
    assert_eq!(bytes(&got), [9]);
    for file in ["../a.png", "x/a.png", "..\\a.png", ".hidden", ""] {
        let refused = call(
            &ctx,
            "asset_get",
            json!({ "kind": "attachment", "file": file }),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.code, "invalid", "{file}");
    }
    let outside = call(
        &ctx,
        "asset_get",
        json!({ "kind": "workspace", "root": { "project": p }, "path": "../x" }),
    )
    .await
    .unwrap_err();
    assert_eq!(outside.code, "invalid");
    let icon = call(
        &ctx,
        "asset_get",
        json!({ "kind": "favicon", "project": p }),
    )
    .await
    .unwrap();
    assert_eq!(icon["name"], "favicon.svg");

    // A repository root names a folder the thread reaches, never another one.
    let other = home.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let refused = call(
        &ctx,
        "workspace_tree",
        json!({ "thread": t, "repo": other.to_string_lossy() }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, "not-found");
    let without_thread = call(
        &ctx,
        "workspace_tree",
        json!({ "repo": root.to_string_lossy() }),
    )
    .await
    .unwrap_err();
    assert_eq!(without_thread.code, "not-found");

    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    guest
        .client_message(request(
            1,
            "asset_get",
            json!({ "kind": "attachment", "file": "a.png" }),
        ))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn attachments_are_put_with_a_snap_shot_sidecar_and_read_back_as_assets() {
    use base64::Engine as _;
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let source = json!({
        "kind": "snap-shot", "capturedAt": "2026-12-15T00:00:00.000Z",
        "appName": "App", "windowTitle": "Title",
    });
    let saved = call(
        &ctx,
        "attachment_put",
        json!({ "name": "window.png", "data": b64(&[1, 2, 3]), "snap_shot": source }),
    )
    .await
    .unwrap();
    let file = saved["file"].as_str().unwrap().to_owned();
    assert!(file.ends_with(".png"));
    assert_eq!(
        std::fs::read(ochre.attachments_dir().join(&file)).unwrap(),
        [1, 2, 3]
    );

    // The sidecar is an attachment too: the client reads it through `asset_get`.
    let sidecar = call(
        &ctx,
        "asset_get",
        json!({ "kind": "attachment", "file": ochre_wire::snapshot::sidecar_name(&file) }),
    )
    .await
    .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(sidecar["data"].as_str().unwrap())
        .unwrap();
    let read = ochre_wire::snapshot::parse_source(&bytes).unwrap();
    assert_eq!(
        (read.app_name.as_str(), read.window_title.as_str()),
        ("App", "Title")
    );
    assert_eq!(
        Some(read),
        ochre_engine::snapshot::read_source(&ochre.attachments_dir(), &file)
    );

    // A plain attachment has no sidecar; bad base64 is refused; reading is not enough to put.
    let plain = call(
        &ctx,
        "attachment_put",
        json!({ "name": "n.txt", "data": b64(b"x") }),
    )
    .await
    .unwrap();
    let plain = plain["file"].as_str().unwrap();
    assert!(ochre_engine::snapshot::read_source(&ochre.attachments_dir(), plain).is_none());
    let bad = call(
        &ctx,
        "attachment_put",
        json!({ "name": "n.txt", "data": "***" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.code, "invalid");
    let (mut reader, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Files]));
    reader
        .client_message(request(
            1,
            "attachment_put",
            json!({ "name": "n.txt", "data": b64(b"x") }),
        ))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn cloud_transcription_needs_a_key_the_host_holds_and_never_reveals_it() {
    use base64::Engine as _;
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let wav =
        base64::engine::general_purpose::STANDARD.encode(ochre_voice::wav::encode(&[0.0; 1_600]));
    let options = json!({
        "language": "auto", "translate_to_english": false, "custom_words": [], "hints": [],
        "remove_filler_words": true, "correction_word": null, "silence_filtering": true,
    });
    // No key: the answer is a voice failure that points at Settings.
    let missing = call(&ctx, "voice_cloud_ready", json!({ "provider": "openai" }))
        .await
        .unwrap_err();
    assert_eq!(missing.code, "voice");
    assert_eq!(missing.data.unwrap()["settings"], true);
    let transcribe = json!({ "provider": "openai", "audio": wav, "options": options });
    let missing = call(&ctx, "voice_transcribe", transcribe.clone())
        .await
        .unwrap_err();
    assert_eq!(
        (missing.code.as_str(), missing.message.contains("API key")),
        ("voice", true)
    );
    // OpenRouter also needs a model.
    let model = call(
        &ctx,
        "voice_cloud_ready",
        json!({ "provider": "openrouter" }),
    )
    .await
    .unwrap_err();
    assert!(model.message.contains("model"));

    // With a key saved the check passes, and audio that is not a recording is refused before
    // anything is sent.
    ochre
        .secrets()
        .set(
            &ochre_wire::voice::key_name(ochre_wire::voice::CloudProvider::OpenAi),
            "sk-test",
        )
        .unwrap();
    call(&ctx, "voice_cloud_ready", json!({ "provider": "openai" }))
        .await
        .unwrap();
    let garbage = call(
        &ctx,
        "voice_transcribe",
        json!({ "provider": "openai", "audio": "AAAA", "options": options }),
    )
    .await
    .unwrap_err();
    assert_eq!(garbage.code, "voice");
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    guest
        .client_message(request(1, "voice_transcribe", transcribe))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn hosted_speech_needs_a_key_the_host_holds_and_system_voices_stay_on_the_window() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let speak = |provider: &str, text: &str| {
        json!({
            "provider": provider, "text": text, "model": "", "voice": "", "speed": 1.0,
            "language": "auto",
        })
    };
    // No key: the answer points at Settings, and nothing is sent.
    let missing = call(&ctx, "speech_synthesize", speak("xai", "Hello."))
        .await
        .unwrap_err();
    assert_eq!(missing.code, "voice");
    assert_eq!(missing.data.unwrap()["settings"], true);
    assert!(missing.message.contains("Grok TTS API key"));
    // The catalog says why it is empty instead of failing.
    let catalog = call(&ctx, "speech_catalog", json!({ "provider": "elevenlabs" }))
        .await
        .unwrap();
    assert!(
        catalog["error"]
            .as_str()
            .unwrap()
            .contains("ElevenLabs API key")
    );
    // System voices belong to the machine that plays them.
    let system = call(&ctx, "speech_synthesize", speak("system", "Hello."))
        .await
        .unwrap_err();
    assert_eq!(system.code, "voice");
    let empty = call(&ctx, "speech_synthesize", speak("xai", "  "))
        .await
        .unwrap_err();
    assert_eq!(empty.message, "There is no text to read.");
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    guest
        .client_message(request(1, "speech_synthesize", speak("xai", "Hello.")))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn project_methods_create_rename_and_remove_on_the_host() {
    let (home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let folder = home.path().join("made").join("here");
    let created = call(
        &ctx,
        "project_create",
        json!({ "name": "here", "root": folder.to_string_lossy(), "create_folder": true }),
    )
    .await
    .unwrap();
    assert!(folder.is_dir());
    let id = created["project_id"].clone();
    let refused = call(
        &ctx,
        "project_create",
        json!({ "name": "no", "root": home.path().join("absent").to_string_lossy() }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, "invalid");
    call(
        &ctx,
        "project_update",
        json!({ "project_id": id, "patch": { "name": "renamed" } }),
    )
    .await
    .unwrap();
    assert_eq!(ochre.list_projects()[0].name, "renamed");
    assert!(call(&ctx, "t3_database_found", json!({})).await.is_ok());
    call(&ctx, "project_delete", json!({ "project_id": id }))
        .await
        .unwrap();
    assert!(ochre.list_projects().is_empty());
    let gone = call(&ctx, "project_delete", json!({ "project_id": id }))
        .await
        .unwrap_err();
    assert_eq!(gone.code, "not-found");

    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    guest
        .client_message(request(1, "project_delete", json!({ "project_id": id })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test]
async fn project_file_scripts_folders_and_layout_commands_are_wire_methods() {
    let (home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let root = home.path().join("shop");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("t3.json"),
        r#"{"scripts":[{"name":"test","command":"echo hi"}],"worktreeLayout":{"create":"echo up"}}"#,
    )
    .unwrap();
    let created = call(
        &ctx,
        "project_create",
        json!({ "name": "shop", "root": root.to_string_lossy() }),
    )
    .await
    .unwrap();
    let id = created["project_id"].clone();

    let file = call(&ctx, "project_file", json!({ "project_id": id }))
        .await
        .unwrap();
    assert_eq!(file["state"], "valid");
    assert_eq!(file["scripts"][0]["name"], "test");
    assert_eq!(file["worktree_layout"]["create"], "echo up");
    call(
        &ctx,
        "project_scripts_set",
        json!({ "project_id": id, "scripts": [{ "id": "s1", "name": "test", "command": "echo hi" }] }),
    )
    .await
    .unwrap();
    assert_eq!(ochre.list_projects()[0].scripts.len(), 1);

    let folders = call(&ctx, "project_folders", json!({ "project_id": id }))
        .await
        .unwrap();
    assert!(folders["folders"].is_array());
    assert!(
        call(
            &ctx,
            "project_folders_suggested",
            json!({ "project_id": id })
        )
        .await
        .is_ok()
    );
    assert!(
        call(
            &ctx,
            "worktree_repository_choices",
            json!({ "project_id": id })
        )
        .await
        .is_ok()
    );

    let layout = call(&ctx, "layout_commands", json!({ "project_id": id }))
        .await
        .unwrap();
    assert_eq!(layout["commands"][0]["kind"], "create");
    assert_eq!(layout["commands"][0]["approved"], false);
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Operate]));
    guest
        .client_message(request(
            1,
            "layout_approve",
            json!({ "project_id": id, "approvals": [["create", "echo up"]] }),
        ))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
    call(
        &ctx,
        "layout_approve",
        json!({ "project_id": id, "approvals": [["create", "echo up"]] }),
    )
    .await
    .unwrap();
    let layout = call(&ctx, "layout_commands", json!({ "project_id": id }))
        .await
        .unwrap();
    assert_eq!(layout["commands"][0]["approved"], true);

    let none = call(&ctx, "worktree_setup", json!({ "project_id": id }))
        .await
        .unwrap();
    assert!(none["setup"].is_null());
    let cancelled = call(&ctx, "worktree_setup_cancel", json!({ "project_id": id }))
        .await
        .unwrap();
    assert_eq!(cancelled["cancelled"], false);
    let repository = call(&ctx, "project_repository", json!({ "project_id": id }))
        .await
        .unwrap();
    assert!(repository["repository"].is_null());
    let owner = call(
        &ctx,
        "project_for_repository",
        json!({ "owner": "o", "name": "r" }),
    )
    .await
    .unwrap();
    assert!(owner["project_id"].is_null());
}

#[tokio::test]
async fn scratch_worktree_editor_and_history_methods_answer_on_the_host() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let state = call(&ctx, "scratch_state", json!({})).await.unwrap();
    assert_eq!(state["available"], true);
    assert!(state["project_id"].is_null());
    let made = call(&ctx, "scratch_ensure", json!({})).await.unwrap();
    let state = call(&ctx, "scratch_state", json!({})).await.unwrap();
    assert_eq!(state["project_id"], made["project_id"]);

    let gone = call(
        &ctx,
        "worktree_remove",
        json!({ "project_id": "01a27b01-27b3-70dd-9147-ad3a736a10c7", "path": "x" }),
    )
    .await
    .unwrap_err();
    assert_eq!(gone.code, "worktree");
    let unknown = call(
        &ctx,
        "editor_open",
        json!({ "editor": "no-such-editor", "request": { "target": "x" } }),
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.code, "invalid");
    let no_thread = call(
        &ctx,
        "project_from_thread",
        json!({ "thread_id": "01a27b01-27b3-70dd-9147-ad3a736a10c7" }),
    )
    .await
    .unwrap_err();
    assert_eq!(no_thread.code, "internal");

    // Opening editors and reading the machine's agent history are for the person who owns it.
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Operate]));
    for (id, method, params) in [
        (1, "editor_open", json!({ "request": { "target": "x" } })),
        (2, "agent_sessions_scan", json!({})),
        (
            3,
            "agent_sessions_import",
            json!({ "project_id": "01a27b01-27b3-70dd-9147-ad3a736a10c7" }),
        ),
    ] {
        guest.client_message(request(id, method, params)).await;
        let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
            unreachable!()
        };
        assert_eq!(error.unwrap().code, "forbidden", "{method}");
    }
}

/// A program added to "Open in" is one the host will run: a client below admin sees the list and
/// the icons, and can neither add one nor reach one by naming a file.
#[tokio::test]
async fn only_an_admin_adds_a_program_to_open_in() {
    let (home, ochre) = engine().await;
    let tool = home.path().join("tool.exe");
    std::fs::write(&tool, "x").unwrap();
    let mut settings = ochre.settings();
    settings.open_in.programs = vec![
        ochre_wire::editors::Program {
            id: "custom-1".into(),
            name: "Mine".into(),
            path: tool.to_string_lossy().into_owned(),
            args: String::new(),
        },
        ochre_wire::editors::Program {
            id: "custom-2".into(),
            name: "Gone".into(),
            path: home.path().join("gone.exe").to_string_lossy().into_owned(),
            args: String::new(),
        },
    ];
    let mut wanted = settings.clone();
    wanted.open_in.programs[0].path = "elsewhere.exe".into();

    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Operate]));
    let (mut owner, mut owner_rx) = session(&ochre, Scopes::owner());
    let save = |id, settings| request(id, "settings_update", json!({ "settings": settings }));
    owner.client_message(save(1, &settings)).await;
    let ServerMessage::Response { error, .. } = answer(&mut owner_rx).await else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    guest.client_message(save(1, &wanted)).await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
    assert_eq!(ochre.settings().open_in, settings.open_in);

    let available = request(2, "editors_available", json!({}));
    let mut seen = Vec::new();
    guest.client_message(available.clone()).await;
    seen.push((answer(&mut rx).await, false));
    owner.client_message(available).await;
    seen.push((answer(&mut owner_rx).await, true));
    for (message, may_change) in seen {
        let ServerMessage::Response { result, .. } = message else {
            unreachable!()
        };
        let list: ochre_wire::editors::Available = serde_json::from_value(result.unwrap()).unwrap();
        assert_eq!(list.may_change, may_change);
        let missing = |id: &str| list.editors.iter().find(|e| e.id == id).unwrap().missing;
        assert!(!missing("custom-1") && missing("custom-2"));
    }

    // An icon is asked for by a program's id, never by a path.
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::only([Scope::Read]),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let path = tool.to_string_lossy().into_owned();
    for id in ["custom-2", path.as_str()] {
        let asset = ochre_wire::workspace::AssetRef::ProgramIcon {
            id: id.to_owned(),
            revision: String::new(),
        };
        let refused = call(&ctx, "asset_get", json!(asset)).await;
        assert_eq!(refused.unwrap_err().code, ochre_wire::workspace::MISSING);
    }
    // Opening in one that is gone says which.
    let owner = Ctx::new(
        ochre,
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let open = json!({ "editor": "custom-2", "request": { "target": path } });
    let error = call(&owner, "editor_open", open).await.unwrap_err();
    assert!(error.message.contains("Gone") && error.message.contains("gone.exe"));
}

#[tokio::test]
async fn git_status_publishing_and_pull_request_links_are_keyed_by_root() {
    let (home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let created = call(
        &ctx,
        "project_create",
        json!({ "name": "repo", "root": repo.to_string_lossy() }),
    )
    .await
    .unwrap();
    let project = created["project_id"].clone();
    let root = json!({ "project": project });

    let plain = call(&ctx, "vcs_status", json!({ "root": root }))
        .await
        .unwrap();
    assert_eq!(plain["is_repo"], false);
    call(&ctx, "vcs_init", root.clone()).await.unwrap();
    let after = call(&ctx, "vcs_status", json!({ "root": root, "remote": false }))
        .await
        .unwrap();
    assert_eq!(after["is_repo"], true);
    let pull = call(&ctx, "vcs_pull", root.clone()).await.unwrap_err();
    assert!(!pull.message.is_empty());

    let unknown = call(
        &ctx,
        "vcs_status",
        json!({ "root": { "thread": "01a27b01-27b3-70dd-9147-ad3a736a10c7", "repo": "elsewhere" } }),
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.code, "not-found");

    let thread = thread(&ochre, &serde_json::from_value(project).unwrap()).await;
    let target = call(
        &ctx,
        "pull_request_resolve",
        json!({ "thread_id": thread, "input": { "url": "https://github.com/o/r/pull/7" } }),
    )
    .await
    .unwrap();
    assert_eq!(target["number"], 7);
    call(
        &ctx,
        "pull_request_link",
        json!({ "thread_id": thread, "targets": [target] }),
    )
    .await
    .unwrap();
    let linked = call(
        &ctx,
        "thread_linked_to_pull_request",
        json!({ "repository": "o/r", "number": 7 }),
    )
    .await
    .unwrap();
    assert_eq!(linked["thread_id"], json!(thread));
    let removed = call(
        &ctx,
        "pull_request_unlink",
        json!({ "thread_id": thread, "targets": [target] }),
    )
    .await
    .unwrap();
    assert_eq!(removed["removed"], 1);

    // Signing in to hosts and saving their tokens belongs to the person who owns the machine.
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Operate]));
    for (id, method, params) in [
        (1, "scm_hosts", json!({})),
        (
            2,
            "scm_save_token",
            json!({ "host": "github.com", "token": "x" }),
        ),
        (
            3,
            "scm_use_account",
            json!({ "host": "github.com", "login": "a" }),
        ),
    ] {
        guest.client_message(request(id, method, params)).await;
        let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
            unreachable!()
        };
        assert_eq!(error.unwrap().code, "forbidden", "{method}");
    }
}

fn git_in(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

#[tokio::test]
async fn branches_diffs_and_stacked_actions_run_on_the_host_and_report_steps_first() {
    let (home, ochre) = engine().await;
    let repo = home.path().join("work");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q", "-b", "main"]);
    git_in(&repo, &["config", "user.name", "t"]);
    git_in(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git_in(&repo, &["add", "."]);
    git_in(&repo, &["commit", "-qm", "init"]);
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let created = call(
        &ctx,
        "project_create",
        json!({ "name": "work", "root": repo.to_string_lossy() }),
    )
    .await
    .unwrap();
    let project = created["project_id"].clone();
    let refs = call(&ctx, "git_refs", json!({ "project_id": project }))
        .await
        .unwrap();
    assert_eq!(refs["refs"][0]["name"], "main");
    let switched = call(
        &ctx,
        "git_ref_switch",
        json!({ "project_id": project, "name": "topic", "create": true }),
    )
    .await
    .unwrap();
    assert_eq!(switched["branch"], "topic");

    std::fs::write(repo.join("a.txt"), "a\nb\n").unwrap();
    let thread = thread(&ochre, &serde_json::from_value(project.clone()).unwrap()).await;
    let review = call(
        &ctx,
        "review_diff_in",
        json!({ "thread_id": thread, "source": { "kind": "uncommitted" } }),
    )
    .await
    .unwrap();
    assert_eq!(review["files"][0]["path"], "a.txt");

    // The steps of an action arrive before its answer, named by the request.
    let (mut owner, mut rx) = session(&ochre, Scopes::owner());
    owner
        .client_message(request(
            7,
            "git_action_run",
            json!({
                "root": { "thread": thread },
                "action": "commit",
                "request": { "commit_message": "second", "feature_branch": false },
            }),
        ))
        .await;
    let mut steps = 0;
    loop {
        match rx.recv().await.unwrap() {
            ServerMessage::Push {
                push: Push::Progress { request, .. },
            } => {
                assert_eq!(request, 7);
                steps += 1;
            }
            ServerMessage::Response {
                id: 7,
                error,
                result,
                ..
            } => {
                assert!(error.is_none(), "{error:?}");
                assert!(result.unwrap()["commit_sha"].is_string());
                break;
            }
            _ => {}
        }
    }
    assert!(steps > 0, "no step came before the answer");
    let failed = call(
        &ctx,
        "git_action_run",
        json!({
            "root": { "thread": thread },
            "action": "push",
            "request": { "feature_branch": false },
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(failed.code, "git-action");
    assert!(failed.data.is_some());
}

/// The fake `gh` the engine's own tests use: a workspace binary, found beside this test
/// executable or in one of the folders above it.
fn fake_gh() -> std::path::PathBuf {
    fake_binary("ochre-fake-gh")
}

pub(crate) fn fake_binary(base: &str) -> std::path::PathBuf {
    let name = format!("{base}{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .unwrap()
        .ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("{name} is built with the workspace"))
}

#[tokio::test]
async fn pull_request_page_methods_read_and_act_on_the_host() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("readme.txt"), "hi\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    // Never the real host.
    git(&["config", "http.proxy", "http://127.0.0.1:9"]);
    let pull = |number: u64, title: &str| {
        json!({
            "number": number, "title": title, "body": "Body.",
            "html_url": format!("https://github.com/o/r/pull/{number}"),
            "base": { "ref": "main" },
            "head": { "ref": "feature", "sha": "abc1234def5678", "repo": { "full_name": "o/r" } },
            "state": "open", "merged_at": null, "draft": false, "user": { "login": "ada" },
            "created_at": "2026-12-01T00:00:00Z", "updated_at": format!("2026-12-0{number}T00:00:00Z"),
            "diff": "diff --git a/a.rs b/a.rs\nnew file mode 100644\nindex 0000000..1111111\n--- /dev/null\n+++ b/a.rs\n@@ -0,0 +1 @@\n+fn a() {}\n",
        })
    };
    std::fs::write(
        repo.join(".git/ochre-fake-gh.json"),
        json!({ "pulls": [pull(1, "Add a"), pull(2, "Fix b")] }).to_string(),
    )
    .unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().join("home"),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(fake_gh()),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let created = call(
        &ctx,
        "project_create",
        json!({ "name": "repo", "root": repo.to_string_lossy() }),
    )
    .await
    .unwrap();
    let target = json!({
        "project_id": created["project_id"], "host": "github.com", "repository": "o/r", "number": 1,
    });

    let projects = call(&ctx, "pr_page_projects", json!({})).await.unwrap();
    assert_eq!(projects["projects"][0]["repository"], "o/r");
    let list = call(
        &ctx,
        "pr_page_list",
        serde_json::to_value(ochre_wire::pr_page_ops::PageListInput::default()).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(list["viewers"]["github.com"], "tester");
    let numbers: Vec<u64> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, vec![2, 1]);

    let detail = call(&ctx, "pr_page_detail", target.clone()).await.unwrap();
    assert_eq!(detail["title"], "Add a");
    assert_eq!(detail["head_sha"], "abc1234def5678");
    let activity = call(&ctx, "pr_page_activity", target.clone())
        .await
        .unwrap();
    assert!(activity["comments"].as_array().unwrap().is_empty());
    let diff = call(
        &ctx,
        "pr_page_diff",
        json!({ "target": target, "from": null }),
    )
    .await
    .unwrap();
    assert!(diff["patch"].as_str().unwrap().contains("+fn a() {}"));

    call(
        &ctx,
        "pr_page_edit",
        json!({ "target": target, "title": "Add a, renamed", "body": null }),
    )
    .await
    .unwrap();
    let renamed = call(&ctx, "pr_page_detail", target.clone()).await.unwrap();
    assert_eq!(renamed["title"], "Add a, renamed");
    call(
        &ctx,
        "pr_page_act",
        json!({ "target": target, "action": "Close" }),
    )
    .await
    .unwrap();
    let closed = call(&ctx, "pr_page_detail", target.clone()).await.unwrap();
    assert_eq!(closed["state"], "closed");
    let none = call(&ctx, "guide_get", target.clone()).await.unwrap();
    assert!(none["guide"].is_null() && none["run"].is_null());
    assert_eq!(none["current_head_sha"], "abc1234def5678");

    // A forge's refusal answers as `forge` with its message.
    let missing = call(
        &ctx,
        "pr_page_detail",
        json!({
            "project_id": created["project_id"], "host": "github.com", "repository": "o/r",
            "number": 99,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.code, "forge");
    assert!(!missing.message.is_empty());

    for (name, scope) in [
        ("pr_page_list", Scope::Read),
        ("pr_page_detail", Scope::Read),
        ("pr_page_edit", Scope::Operate),
        ("pr_page_merge", Scope::Operate),
        ("pr_page_checkout", Scope::Operate),
        ("guide_get", Scope::Read),
        ("guide_generate", Scope::Operate),
        ("triage_prepare", Scope::Operate),
    ] {
        assert_eq!(
            METHODS.iter().find(|(n, _)| *n == name).map(|(_, s)| *s),
            Some(scope),
            "{name}"
        );
    }
}

#[tokio::test]
async fn issue_methods_read_and_act_on_the_host() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("readme.txt"), "hi\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    // Never the real host.
    git(&["config", "http.proxy", "http://127.0.0.1:9"]);
    let issue = |number: u64, title: &str, state: &str| {
        json!({
            "repo": "o/r", "number": number, "title": title, "body": format!("Body of {title}"),
            "state": state, "created_at": "2026-12-01T10:00:00Z",
            "updated_at": format!("2026-12-0{number}T10:00:00Z"),
            "author": "ada", "assignees": [], "labels": [],
            "comments": [{ "id": "IC_1", "author": "grace", "body": "Looking", "created_at": "2026-12-02T10:30:00Z" }],
            "events": [], "closing_prs": [],
        })
    };
    std::fs::write(
        repo.join(".git/ochre-fake-gh.json"),
        json!({
            "pulls": [], "issues": [issue(1, "Crash on start", "OPEN"), issue(2, "Old thing", "CLOSED")],
            "known_users": ["ada", "grace"],
        })
        .to_string(),
    )
    .unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().join("home"),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(fake_gh()),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let created = call(
        &ctx,
        "project_create",
        json!({ "name": "repo", "root": repo.to_string_lossy() }),
    )
    .await
    .unwrap();
    let project = created["project_id"].clone();
    let target = |key: &str| json!({ "project_id": project, "tracker": "github", "host": null, "scope": "o/r", "key": key });

    let list = call(
        &ctx,
        "issues_list",
        serde_json::to_value(ochre_wire::issues::service::ListInput::default()).unwrap(),
    )
    .await
    .unwrap();
    let titles: Vec<&str> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["Crash on start"]);
    let detail = call(&ctx, "issue_detail", target("1")).await.unwrap();
    assert_eq!(detail["title"], "Crash on start");
    let comments = call(
        &ctx,
        "issue_comments",
        json!({ "target": target("1"), "cursor": "" }),
    )
    .await
    .unwrap();
    assert!(comments["comments"].is_array());
    call(
        &ctx,
        "issue_comment",
        json!({ "target": target("1"), "body": "On it", "audience": null }),
    )
    .await
    .unwrap();
    call(
        &ctx,
        "issue_update",
        json!({ "target": target("1"), "update": { "title": "Crash at start" } }),
    )
    .await
    .unwrap();
    let renamed = call(&ctx, "issue_detail", target("1")).await.unwrap();
    assert_eq!(renamed["title"], "Crash at start");
    call(
        &ctx,
        "issue_set_state",
        json!({ "target": target("1"), "state": "Not planned" }),
    )
    .await
    .unwrap();
    let candidates = call(
        &ctx,
        "issue_candidates",
        json!({
            "scope": { "project_id": project, "tracker": "github", "host": null, "scope": "o/r" },
            "query": null,
        }),
    )
    .await
    .unwrap();
    assert!(candidates["assignees"].is_array());

    // A tracker's failure keeps its shape: code `issue` and the error as data.
    let missing = call(&ctx, "issue_detail", target("99")).await.unwrap_err();
    assert_eq!(missing.code, "issue");
    let error: ochre_wire::issues::service::IssueError =
        serde_json::from_value(missing.data.unwrap()).unwrap();
    assert!(error.is_not_found(), "{error:?}");

    // Links between threads and issues.
    let thread = thread(&ochre, &serde_json::from_value(project.clone()).unwrap()).await;
    let link = json!({
        "tracker": "github", "host": "github.com", "scope": "o/r", "key": "1", "project_id": project,
        "url": "https://github.com/o/r/issues/1", "source": "manual", "linked_at": 0,
        "display_key": "#1", "title": "Crash at start",
    });
    let linked = call(
        &ctx,
        "link_thread_issue",
        json!({ "thread_id": thread, "link": link }),
    )
    .await
    .unwrap();
    assert_eq!(linked["already"], false);
    let links = call(&ctx, "thread_issues", json!({ "thread_id": thread }))
        .await
        .unwrap();
    assert_eq!(links["links"].as_array().unwrap().len(), 1);
    let identity = ochre_core::issue_identity("github", "github.com", "o/r", "1");
    let threads = call(
        &ctx,
        "linked_issue_threads",
        json!({ "identity": identity }),
    )
    .await
    .unwrap();
    assert_eq!(threads["threads"][0]["id"], json!(thread));
    let removed = call(
        &ctx,
        "unlink_thread_issue",
        json!({ "thread_id": thread, "identity": identity }),
    )
    .await
    .unwrap();
    assert_eq!(removed["removed"], true);
    let target_link = call(
        &ctx,
        "issue_link_target",
        json!({ "url": "https://github.com/o/r/issues/1", "preferred": null }),
    )
    .await
    .unwrap();
    assert_eq!(target_link["resolved"]["scope"], "o/r");
    let trackers = call(&ctx, "issue_trackers", json!({})).await.unwrap();
    assert!(trackers["trackers"].is_array());

    for (name, scope) in [
        ("issues_list", Scope::Read),
        ("issue_detail", Scope::Read),
        ("issue_update", Scope::Operate),
        ("link_thread_issue", Scope::Operate),
        ("issue_trackers", Scope::Admin),
        ("issue_tracker_connect", Scope::Admin),
        ("issue_tracker_bind", Scope::Admin),
    ] {
        assert_eq!(
            METHODS.iter().find(|(n, _)| *n == name).map(|(_, s)| *s),
            Some(scope),
            "{name}"
        );
    }
}

#[tokio::test]
async fn preview_tabs_and_browser_history_are_wire_methods() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let thread = "01a27b01-27b3-70dd-9147-ad3a736a10c7";
    let tab = call(
        &ctx,
        "preview_open",
        json!({ "thread": thread, "input": "localhost:3000/app" }),
    )
    .await
    .unwrap();
    let id = tab["tab_id"].as_str().unwrap().to_owned();
    assert_eq!(tab["nav"]["url"], "http://localhost:3000/app");
    let bad = call(
        &ctx,
        "preview_open",
        json!({ "thread": thread, "input": "ftp://nope" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.code, "preview-url");

    call(
        &ctx,
        "preview_adjust",
        json!({ "thread": thread, "tab": id, "patch": { "zoom": 1.5 } }),
    )
    .await
    .unwrap();
    call(
        &ctx,
        "preview_report",
        json!({ "thread": thread, "tab": id, "report": {
            "nav": { "tag": "Success", "url": "http://localhost:3000/app", "title": "App" },
            "can_go_back": true, "can_go_forward": false } }),
    )
    .await
    .unwrap();
    let view = call(&ctx, "preview_tabs", json!({})).await.unwrap();
    assert_eq!(view["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(view["tabs"][0]["zoom"], 1.5);
    assert_eq!(view["tabs"][0]["nav"]["title"], "App");
    assert_eq!(view["revision"], json!(ochre.preview_revision()));

    let closed = call(
        &ctx,
        "preview_close",
        json!({ "thread": thread, "tab": id }),
    )
    .await
    .unwrap();
    assert_eq!(closed["tabs"], json!([id]));
    let view = call(&ctx, "preview_tabs", json!({})).await.unwrap();
    assert!(view["tabs"].as_array().unwrap().is_empty());

    let project = "01a27b01-27b3-70dd-9147-ad3a736a10c8";
    call(
        &ctx,
        "browser_visit_record",
        json!({ "project": project, "url": "http://localhost:3000/a" }),
    )
    .await
    .unwrap();
    call(
        &ctx,
        "browser_title_record",
        json!({ "project": project, "url": "http://localhost:3000/a", "title": "A", "only_if_untitled": false }),
    )
    .await
    .unwrap();
    let history = call(&ctx, "browser_history", json!({ "project_id": project }))
        .await
        .unwrap();
    assert_eq!(history[0]["url"], "http://localhost:3000/a");
    assert_eq!(history[0]["title"], "A");
    call(
        &ctx,
        "browser_history_remove",
        json!({ "project": project, "url": "http://localhost:3000/a" }),
    )
    .await
    .unwrap();
    let history = call(&ctx, "browser_history", json!({ "project_id": project }))
        .await
        .unwrap();
    assert!(history.as_array().unwrap().is_empty());

    // A read-only session may look at the tabs but not open one.
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read]));
    guest
        .client_message(request(1, "preview_open", json!({ "thread": thread })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
    guest
        .client_message(request(2, "preview_tabs", json!({})))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert!(error.is_none());
}

#[tokio::test]
async fn pages_pictures_and_recordings_are_wire_methods_that_fail_without_a_window() {
    let (_home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    // A stored page is read back as text; a missing or oddly named one is refused.
    std::fs::create_dir_all(ochre.attachments_dir()).unwrap();
    std::fs::write(ochre.attachments_dir().join("page-1.html"), "<p>hi</p>").unwrap();
    let page = call(&ctx, "html_document", json!({ "attachment_id": "page-1" }))
        .await
        .unwrap();
    assert_eq!(page["html"], "<p>hi</p>");
    let missing = call(&ctx, "html_document", json!({ "attachment_id": "page-2" }))
        .await
        .unwrap_err();
    assert_eq!(missing.code, ochre_wire::workspace::MISSING);
    let odd = call(&ctx, "html_document", json!({ "attachment_id": "../x" }))
        .await
        .unwrap_err();
    assert_eq!(odd.code, "invalid");

    // Without a window to render, a picture, a screenshot and a recording say so.
    let theme = json!({ "dark": true, "variables": [] });
    let snapshot = call(
        &ctx,
        "html_snapshot",
        json!({ "attachment_id": "page-1", "width": 640.0, "scale": 1.0, "theme": theme }),
    )
    .await
    .unwrap_err();
    assert_eq!(snapshot.code, "html");
    let thread = "01a27b01-27b3-70dd-9147-ad3a736a10c7";
    for (method, params) in [
        (
            "preview_screenshot",
            json!({ "thread": thread, "tab": "tab_1" }),
        ),
        (
            "preview_recording_start",
            json!({ "thread": thread, "tab": "tab_1" }),
        ),
        ("preview_recording_stop", json!({ "tab": "tab_1" })),
    ] {
        let error = call(&ctx, method, params).await.unwrap_err();
        assert_eq!(error.code, "browser", "{method}");
    }

    // An item that is no app has no app call.
    let none = call(
        &ctx,
        "mcp_app_call",
        json!({ "item_id": "01a27b01-27b3-70dd-9147-ad3a736a10c7" }),
    )
    .await
    .unwrap();
    assert!(none.is_null());
}

fn claim(role: ochre_wire::host_jobs::Role) -> ochre_wire::host_jobs::RoleParams {
    ochre_wire::host_jobs::RoleParams {
        role,
        window: String::new(),
        again: false,
    }
}

/// Answers every job the host pushes to a claimant: tabs are named `tab_1`, pages answer commands
/// with an error, the rest with nothing. The calls it saw are collected as it goes.
type Seen = std::sync::Arc<std::sync::Mutex<Vec<ochre_wire::host_jobs::Call>>>;

fn serve_jobs(
    claims: &std::sync::Arc<crate::relay::Claims>,
    mut rx: mpsc::Receiver<ServerMessage>,
) -> (tokio::task::JoinHandle<()>, Seen) {
    use ochre_wire::host_jobs::{Call, JobResult};
    let seen = Seen::default();
    let (relay, kept) = (claims.relay(), seen.clone());
    let handle = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            let ServerMessage::Push {
                push: Push::HostJob { id, call },
            } = message
            else {
                continue;
            };
            let result = match &call {
                Call::Open { .. } => JobResult {
                    id,
                    ok: Some(json!("tab_1")),
                    error: None,
                },
                Call::Cdp { method, .. } => JobResult {
                    id,
                    ok: None,
                    error: Some(format!("{method}: no page")),
                },
                _ => JobResult {
                    id,
                    ok: None,
                    error: None,
                },
            };
            kept.lock().unwrap().push(call);
            if let Some(relay) = &relay {
                relay.answer(result);
            }
        }
    });
    (handle, seen)
}

#[tokio::test]
async fn a_claiming_window_runs_the_agent_browser_tools_and_closing_it_fails_them_clearly() {
    use ochre_wire::host_jobs::{Call, Role};
    let (_home, ochre) = engine().await;
    let thread = ThreadId::from("01a27b01-27b3-70dd-9147-ad3a736a10c7");
    let open = |ochre: Ochre, thread: ThreadId| async move {
        ochre
            .preview_automation(ochre_engine::automation::Request::new(
                thread,
                ochre_engine::automation::Op::Open,
                json!({ "url": "http://localhost:3999/a" }),
            ))
            .await
    };

    // Without a window the tool says so.
    assert!(open(ochre.clone(), thread.clone()).await.is_err());

    // A window claims the role and the tool's calls reach it.
    let (out, rx) = mpsc::channel(32);
    let claims = std::sync::Arc::new(crate::relay::Claims::new(ochre.clone(), out));
    claims.claim(claim(Role::Preview));
    let (served, seen) = serve_jobs(&claims, rx);
    let opened = open(ochre.clone(), thread.clone()).await;
    assert!(opened.is_ok(), "{opened:?}");

    // A second window that claims takes over; the first one's tools no longer reach it.
    let (out2, rx2) = mpsc::channel(32);
    let second = std::sync::Arc::new(crate::relay::Claims::new(ochre.clone(), out2));
    second.claim(claim(Role::Preview));
    let (served2, seen2) = serve_jobs(&second, rx2);
    let opened = open(ochre.clone(), thread.clone()).await;
    assert!(opened.is_ok(), "{opened:?}");
    // The first window going away does not take the role from the second.
    drop(claims);
    served.abort();
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(
            |c| matches!(c, Call::Open { url: Some(u), .. } if u == "http://localhost:3999/a")
        ),
        "{seen:?}"
    );
    let seen_by_second = seen2.lock().unwrap().len();
    assert!(open(ochre.clone(), thread.clone()).await.is_ok());

    // A job that is waiting when the window goes away fails with the closed message.
    let (out3, mut rx3) = mpsc::channel(32);
    let third = std::sync::Arc::new(crate::relay::Claims::new(ochre.clone(), out3));
    third.claim(claim(Role::Preview));
    let waiting = tokio::spawn({
        let (ochre, thread) = (ochre.clone(), thread.clone());
        async move { open(ochre, thread).await }
    });
    // The job arrives and is never answered.
    let ServerMessage::Push {
        push: Push::HostJob { .. },
    } = rx3.recv().await.unwrap()
    else {
        panic!("a job")
    };
    drop(third);
    let error = waiting.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("window is closed"), "{error}");
    // Nobody holds the role now.
    assert!(open(ochre.clone(), thread.clone()).await.is_err());
    drop(second);
    served2.abort();
    assert!(seen_by_second >= 1);
}

#[tokio::test]
async fn a_claim_needs_the_admin_scope_and_only_the_claimant_may_answer() {
    let (_home, ochre) = engine().await;
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Read, Scope::Operate]));
    guest
        .client_message(request(1, "host_claim", json!({ "role": "preview" })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");

    // An admin that never claimed has no jobs to answer.
    let (mut admin, mut rx) = session(&ochre, Scopes::owner());
    admin
        .client_message(request(1, "host_result", json!({ "id": 1 })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
    admin
        .client_message(request(2, "host_claim", json!({ "role": "html" })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert!(error.is_none());
    admin
        .client_message(request(3, "host_shown", json!({ "tabs": ["tab_1"] })))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert!(error.is_none());
}

#[tokio::test]
async fn thread_commands_run_on_the_host_and_a_window_cannot_delegate_or_claim_a_requester() {
    let (home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let root = home.path().join("organize");
    std::fs::create_dir_all(&root).unwrap();
    let project_id = ochre
        .create_project("organize", &root.to_string_lossy())
        .await
        .unwrap();
    let id = thread(&ochre, &project_id).await;
    let shown = |ochre: &Ochre| ochre.list_threads(None, true).into_iter().next().unwrap();

    call(
        &ctx,
        "thread_rename",
        json!({ "thread_id": id, "title": "renamed" }),
    )
    .await
    .unwrap();
    assert_eq!(shown(&ochre).thread.title, "renamed");
    let shelf = call(
        &ctx,
        "thread_shelve",
        json!({ "thread_id": id, "action": "pin" }),
    )
    .await
    .unwrap();
    assert!(shelf["pin"].is_number());
    call(
        &ctx,
        "thread_shelve",
        json!({ "thread_id": id, "action": { "snooze": null } }),
    )
    .await
    .unwrap();
    assert!(shown(&ochre).thread.shelf.snooze.is_some());
    // A thread with no finished run has nothing to mark.
    let _ = call(&ctx, "thread_mark_unread", json!({ "thread_id": id })).await;
    call(
        &ctx,
        "thread_archive",
        json!({ "thread_id": id, "archived": true }),
    )
    .await
    .unwrap();
    assert!(ochre.list_threads(None, false).is_empty());
    call(
        &ctx,
        "thread_archive",
        json!({ "thread_id": id, "archived": false }),
    )
    .await
    .unwrap();

    // Questions about the thread.
    let flag = call(&ctx, "thread_restore_isolated", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert_eq!(flag["value"], false);
    let live = call(&ctx, "thread_has_live_session", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert_eq!(live["value"], false);
    let sole = call(&ctx, "thread_sole_worktree", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert!(sole["path"].is_null());
    let suggested = call(&ctx, "prompt_suggestion", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert!(suggested["suggestion"].is_null());
    let found = call(&ctx, "thread_search", json!({ "query": "renamed" }))
        .await
        .unwrap();
    assert_eq!(found["matches"][0]["thread_id"], json!(id));
    assert_eq!(found["matches"][0]["source"], "title");
    let none = call(
        &ctx,
        "thread_search",
        json!({ "query": "renamed", "projects": ["no-such-project"] }),
    )
    .await
    .unwrap();
    assert_eq!(none["matches"], json!([]));
    let family = call(&ctx, "thread_family_requests", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert_eq!(family["requests"], json!([]));

    // A window starts threads as the user: it cannot make one a delegated task.
    let parent = thread(&ochre, &project_id).await;
    let launched = call(
        &ctx,
        "thread_launch",
        json!({ "launch": {
            "project_id": project_id,
            "provider": "claude-code",
            "delegated_from": { "parent_thread_id": parent },
        } }),
    )
    .await
    .unwrap();
    let made: ThreadId = serde_json::from_value(launched["thread_id"].clone()).unwrap();
    assert!(
        ochre
            .read_thread(&made)
            .unwrap()
            .summary
            .thread
            .delegated_from
            .is_none()
    );
    // An unused thread goes; one that has a turn stays.
    let gone = call(
        &ctx,
        "thread_delete_if_unused",
        json!({ "thread_id": made }),
    )
    .await
    .unwrap();
    assert_eq!(gone["deleted"], true);
    assert!(ochre.read_thread(&made).is_none());
    say(&ochre, &id).await;
    let kept = call(&ctx, "thread_delete_if_unused", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert_eq!(kept["deleted"], false);
    call(&ctx, "thread_delete", json!({ "thread_id": id }))
        .await
        .unwrap();
    assert!(ochre.read_thread(&id).is_none());

    // Prompt links wait for the owner's window only; a paired device that may do everything
    // else cannot take them.
    assert_eq!(
        call(&ctx, "prompt_links_take", json!({})).await.unwrap()["urls"],
        json!([])
    );
    let (mut guest, mut rx) = session(&ochre, Scopes::only([Scope::Admin, Scope::Operate]));
    guest
        .client_message(request(1, "prompt_links_take", json!({})))
        .await;
    let ServerMessage::Response { error, .. } = answer(&mut rx).await else {
        unreachable!()
    };
    assert_eq!(error.unwrap().code, "forbidden");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_says_where_an_unreadable_settings_file_went_and_what_a_new_thread_starts_with() {
    let home = ochre_testdir::tempdir().unwrap();
    std::fs::write(home.path().join("settings.json"), "{ not json").unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let slices = call(&ctx, "bootstrap", Value::Null).await.unwrap();
    let moved = slices["host"]["settings_recovered"].as_str().unwrap();
    assert!(moved.contains("settings"), "{moved}");
    assert_eq!(
        Some(moved.to_owned()),
        ochre.settings_recovered().map(|p| p.display().to_string())
    );

    let chosen = call(&ctx, "new_thread_model", json!({})).await.unwrap();
    let (provider, model, effort) = ochre.new_thread_model(None);
    assert_eq!(chosen["provider"], json!(provider));
    assert_eq!(chosen["model"], json!(model));
    assert_eq!(chosen["effort"], json!(effort));
}

/// Bytes a watching client receives for one more message in a thread that already holds `before`
/// messages: the open thread arrives as deltas, never as the whole thread again.
async fn bytes_for_one_more_message(before: usize) -> usize {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    for _ in 0..before {
        say(&ochre, &t).await;
    }
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    s.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: None,
    })
    .await;
    let mut replica = Replica::default();
    feed(&mut replica, &take(&mut rx));
    assert!(replica.thread_seqs.contains_key(&t));
    say(&ochre, &t).await;
    s.drain().await;
    let got = take(&mut rx);
    assert!(has_thread_event(&got), "{got:?}");
    feed(&mut replica, &got);
    assert_eq!(replica.thread_view(&t).unwrap().items.len(), before + 1);
    got.iter()
        .map(|m| serde_json::to_vec(m).unwrap().len())
        .sum()
}

fn has_thread_event(messages: &[ServerMessage]) -> bool {
    messages.iter().any(|m| {
        matches!(m, ServerMessage::Events { events, .. } | ServerMessage::ThreadEvents { events, .. }
            if events.iter().any(|e| matches!(e, Event::ItemUpserted { .. })))
    })
}

#[tokio::test]
async fn a_commit_in_a_watched_thread_costs_the_same_however_long_the_thread_is() {
    let short = bytes_for_one_more_message(2).await;
    let long = bytes_for_one_more_message(300).await;
    println!("one more message sent {short} bytes after 2 and {long} after 300");
    // Ids and counters may differ by a few digits; the thread's length must not show.
    assert!(
        long <= short + 256,
        "a commit sent {short} bytes in a short thread and {long} in a long one"
    );
}

#[tokio::test]
async fn a_thread_watched_over_the_local_link_is_ready_once_and_forgotten_on_drop() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    say(&ochre, &t).await;
    let client = local_client(&ochre, Scopes::owner()).await;
    client.synced().await;
    assert!(client.thread(&t).is_none());
    let watch = client.watch(&t);
    tokio::time::timeout(std::time::Duration::from_secs(10), client.thread_ready(&t))
        .await
        .expect("the snapshot arrives");
    assert!(!client.thread(&t).unwrap().items.is_empty());
    // A second holder shares the stream and is ready at once.
    let second = client.watch(&t);
    client.thread_ready(&t).await;
    drop(watch);
    assert!(client.thread(&t).is_some());
    drop(second);
    assert!(client.thread(&t).is_none());
    assert_eq!(client.watched(), 0);
}

#[tokio::test]
async fn an_event_committed_between_the_subscription_and_its_snapshot_is_neither_lost_nor_doubled()
{
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "one").await;
    let t = thread(&ochre, &p).await;
    say(&ochre, &t).await;
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut replica = Replica::default();
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    feed(&mut replica, &take(&mut rx));
    // The log moves on while the thread's snapshot is being asked for and read.
    s.client_message(ClientMessage::SubscribeThread {
        thread_id: t.clone(),
        since: None,
    })
    .await;
    say(&ochre, &t).await;
    s.drain().await;
    let all = take(&mut rx);
    assert_eq!(kinds(&all)[0], "thread-snapshot", "{all:?}");
    feed(&mut replica, &all);
    // The shell stream's copy of the same event is not applied twice: the replica orders by seq.
    feed(&mut replica, &all[1..]);
    let view = replica.thread_view(&t).unwrap();
    assert_eq!(view.items.len(), ochre.read_thread(&t).unwrap().items.len());
}

fn median(mut times: Vec<std::time::Duration>) -> std::time::Duration {
    times.sort();
    times[times.len() / 2]
}

/// Prints how long a commit takes to reach the window's replica compared with the engine's own
/// update, and what one refresh of the open thread costs from each (`--ignored --nocapture`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings"]
async fn commit_to_replica_latency_and_thread_read_cost() {
    use std::time::Instant;
    for before in [2usize, 1500] {
        let (_home, ochre) = engine().await;
        let p = project(&ochre, "one").await;
        let t = thread(&ochre, &p).await;
        for _ in 0..before {
            say(&ochre, &t).await;
        }
        let client = local_client(&ochre, Scopes::owner()).await;
        client.synced().await;
        let _watch = client.watch(&t);
        client.thread_ready(&t).await;
        let (mut engine_updates, mut client_updates) = (ochre.subscribe(), client.listen());
        let (mut to_engine, mut to_client) = (Vec::new(), Vec::new());
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            while engine_updates.try_recv().is_ok() {}
            while client_updates.try_recv().is_ok() {}
            let started = Instant::now();
            say(&ochre, &t).await;
            while !matches!(engine_updates.recv().await, Ok(Update::Committed(_))) {}
            to_engine.push(started.elapsed());
            while !matches!(
                client_updates.recv().await,
                Ok(ochre_client::ClientUpdate::Committed(_))
            ) {}
            to_client.push(started.elapsed());
        }
        let read = |f: &dyn Fn()| {
            let started = Instant::now();
            for _ in 0..20 {
                f();
            }
            started.elapsed() / 20
        };
        let from_engine = read(&|| {
            std::hint::black_box(ochre.read_thread(&t));
        });
        let from_replica = read(&|| {
            std::hint::black_box(client.thread(&t));
        });
        println!(
            "thread of {before} messages: commit seen by the engine after {:?}, by the replica after {:?}; reading the open thread: engine {from_engine:?}, replica {from_replica:?}",
            median(to_engine),
            median(to_client)
        );
    }
}

#[tokio::test]
async fn an_apps_requests_run_on_the_host_through_the_threads_session() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let scenario = home.path().join("scenario.json");
    std::fs::write(
        &scenario,
        json!({
            "servers": [{
                "name": "weather",
                "tools": [
                    {
                        "name": "get_weather",
                        "input": {"city": "Oslo"},
                        "output": "Sunny in Oslo",
                        "result": {"content": [{"type": "text", "text": "Sunny in Oslo"}], "structuredContent": {"temp": 3}},
                        "annotations": {"readOnly": true},
                        "_meta": {"ui": {"resourceUri": "ui://weather/card"}},
                    },
                    {"name": "refresh", "annotations": {}, "_meta": {"ui": {"visibility": ["model"]}}},
                    {"name": "poll", "annotations": {"readOnly": true}, "_meta": {"ui": {"visibility": ["model", "app"]}}},
                ],
                "resources": {
                    "ui://weather/card": {
                        "uri": "ui://weather/card",
                        "mimeType": "text/html;profile=mcp-app",
                        "text": "<!doctype html><p>weather card</p>",
                    },
                },
                "calls": {"poll": {"content": [{"type": "text", "text": "polled"}], "structuredContent": {"n": 1}}},
            }],
            "rules": [],
        })
        .to_string(),
    )
    .unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().join("home"),
        claude_binary: Some(fake_binary("ochre-fake-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    let mut claude = settings.provider(ProviderKind::ClaudeCode);
    claude.env.insert(
        "OCHRE_FAKE_CLAUDE_MCP_APPS".into(),
        scenario.to_string_lossy().into_owned(),
    );
    settings.providers.insert(ProviderKind::ClaudeCode, claude);
    ochre.update_settings(settings).unwrap();
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    let (thread, _) = ochre
        .launch_thread(ochre_engine::LaunchThread {
            project_id: project,
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("mcp-app:weather/get_weather".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    ochre
        .wait(&thread, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let item = ochre
        .read_thread(&thread)
        .unwrap()
        .items
        .into_iter()
        .find(|i| {
            matches!(&i.kind, ochre_core::ItemKind::ToolCall { name, .. } if name == "mcp__weather__get_weather")
        })
        .expect("the app's tool call")
        .id;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let ids = json!({ "thread": thread, "item_id": item });
    let with = |extra: Value| {
        let mut all = ids.clone();
        all.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        all
    };

    let info = call(&ctx, "mcp_app_tool_info", with(json!({ "name": "poll" })))
        .await
        .unwrap();
    assert_eq!(
        (&info["callable"], &info["read_only"]),
        (&json!(true), &json!(true))
    );
    let result = call(
        &ctx,
        "mcp_app_call_tool",
        with(json!({ "name": "poll", "arguments": {} })),
    )
    .await
    .unwrap();
    assert_eq!(result["result"]["structuredContent"], json!({ "n": 1 }));
    let refused = call(
        &ctx,
        "mcp_app_call_tool",
        with(json!({ "name": "refresh" })),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, "mcp-app");
    assert_eq!(refused.message, "This app cannot call that tool.");
    let resource = call(
        &ctx,
        "mcp_app_read_resource",
        with(json!({ "uri": "ui://weather/card" })),
    )
    .await
    .unwrap();
    assert_eq!(
        resource["result"]["contents"][0]["uri"],
        "ui://weather/card"
    );
    call(
        &ctx,
        "mcp_app_model_context",
        with(json!({ "content": [{ "type": "text", "text": "Oslo is 3 degrees" }] })),
    )
    .await
    .unwrap();
    let bad = call(
        &ctx,
        "mcp_app_model_context",
        with(json!({ "content": [{ "type": "image" }] })),
    )
    .await
    .unwrap_err();
    assert_eq!(
        bad.message,
        "Only text and structured content are supported."
    );

    // Acting through the thread's session needs the operate scope.
    for method in [
        "mcp_app_call_tool",
        "mcp_app_read_resource",
        "mcp_app_model_context",
    ] {
        assert_eq!(
            ochre_wire::scope_of(method),
            Some(Scope::Operate),
            "{method}"
        );
    }
}

#[tokio::test]
async fn a_remote_window_lists_folders_stats_assets_and_probes_links_on_the_host() {
    let (home, ochre) = engine().await;
    let ctx = Ctx::new(
        ochre.clone(),
        Scopes::owner(),
        None,
        tokio::sync::mpsc::channel(8).0,
    );
    let tree = home.path().join("tree");
    for dir in ["beta", "Alpha", ".hidden"] {
        std::fs::create_dir_all(tree.join(dir)).unwrap();
    }
    std::fs::write(tree.join("file.txt"), "x").unwrap();

    // Folder names only, case-insensitively sorted, with the parent to go up to.
    let listed = call(
        &ctx,
        "folder_list",
        json!({ "path": tree.to_string_lossy() }),
    )
    .await
    .unwrap();
    assert_eq!(listed["folders"], json!([".hidden", "Alpha", "beta"]));
    assert_eq!(
        listed["parent"].as_str().map(std::path::Path::new),
        tree.parent()
    );
    let refused = call(&ctx, "folder_list", json!({ "path": "relative/dir" }))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid");
    let gone = call(
        &ctx,
        "folder_list",
        json!({ "path": tree.join("nope").to_string_lossy() }),
    )
    .await
    .unwrap_err();
    assert_eq!(gone.code, ochre_wire::workspace::MISSING);

    // An attachment's size, by the same names `asset_get` accepts.
    let attachments = ochre.attachments_dir();
    std::fs::create_dir_all(&attachments).unwrap();
    std::fs::write(attachments.join("a.bin"), [7u8; 5]).unwrap();
    let stat = call(
        &ctx,
        "asset_stat",
        json!({ "kind": "attachment", "file": "a.bin" }),
    )
    .await
    .unwrap();
    assert_eq!(stat["size"], 5);
    assert_eq!(stat.get("image"), None);
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend([0, 0, 2, 0xab, 0, 0, 0, 88]);
    std::fs::write(attachments.join("wide.png"), png).unwrap();
    let stat = call(
        &ctx,
        "asset_stat",
        json!({ "kind": "attachment", "file": "wide.png" }),
    )
    .await
    .unwrap();
    assert_eq!(stat["image"], json!([683, 88]));
    for file in ["../a.bin", "x/a.bin", ".hidden", ""] {
        let refused = call(
            &ctx,
            "asset_stat",
            json!({ "kind": "attachment", "file": file }),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.code, "invalid", "{file}");
    }
    let missing = call(
        &ctx,
        "asset_stat",
        json!({ "kind": "attachment", "file": "none.bin" }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.code, ochre_wire::workspace::MISSING);
    let icon = call(
        &ctx,
        "asset_stat",
        json!({ "kind": "favicon", "project": "x" }),
    )
    .await
    .unwrap_err();
    assert_eq!(icon.code, "invalid");

    // Paths and commits a link names: the kind of each, and only real commits of a repository.
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap()
    };
    git(&["init", "-q", "."]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "one",
    ]);
    let head = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap();
    let root = repo.to_string_lossy().into_owned();
    let probed = call(
        &ctx,
        "link_probe",
        json!({
            "paths": [
                tree.to_string_lossy(),
                tree.join("file.txt").to_string_lossy(),
                tree.join("nope").to_string_lossy(),
            ],
            "commits": [
                { "root": root, "sha": head.trim() },
                { "root": root, "sha": "0123456789abcdef0123456789abcdef01234567" },
                { "root": root, "sha": "--output=x" },
                { "root": tree.join("nope").to_string_lossy(), "sha": head.trim() },
            ],
        }),
    )
    .await
    .unwrap();
    assert_eq!(probed["paths"], json!(["dir", "file", "missing"]));
    assert_eq!(probed["commits"], json!([true, false, false, false]));

    assert!(scope_of_is("folder_list", Scope::Operate));
    assert!(scope_of_is("asset_stat", Scope::Files));
    assert!(scope_of_is("link_probe", Scope::Files));
    assert!(scope_of_is("open_asset_on_host", Scope::Admin));
    assert!(scope_of_is("skill_descriptions", Scope::Read));
    assert!(scope_of_is("skill_text", Scope::Read));
}

#[test]
fn a_skills_text_is_its_instructions_from_the_first_root_that_has_it() {
    let home = ochre_testdir::tempdir().unwrap();
    let write = |root: &str, name: &str, text: &str| {
        let dir = home.path().join(root).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    };
    write(
        "user",
        "review",
        "---\ndescription: Reviews\n---\nRead the diff.",
    );
    write("project", "review", "---\n---\nThe project's.");
    write(
        "project",
        "deploy",
        "---\ndescription: Ships\n---\nShip it.\n",
    );
    let roots = || [home.path().join("user"), home.path().join("project")];
    let read = |name: &str| crate::methods::read_skill_text(roots(), name);
    assert_eq!(read("review").as_deref(), Some("Read the diff."));
    assert_eq!(read("deploy").as_deref(), Some("Ship it."));
    assert_eq!(read("missing"), None);
    assert_eq!(
        read("../user/review"),
        None,
        "a name is a folder name, not a path"
    );
    assert_eq!(read(".hidden"), None);
}

#[test]
fn skill_descriptions_come_from_front_matter_and_the_first_root_wins() {
    let home = ochre_testdir::tempdir().unwrap();
    let write = |root: &str, name: &str, text: &str| {
        let dir = home.path().join(root).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    };
    write(
        "user",
        "review",
        "---\nname: review\ndescription: \"Reviews code\"\n---\nbody",
    );
    write("user", "bare", "no front matter");
    write(
        "project",
        "review",
        "---\ndescription: The project's\n---\n",
    );
    write("project", "deploy", "---\ndescription: Ships it\n---\n");
    let skills =
        crate::methods::read_skills([home.path().join("user"), home.path().join("project")]);
    assert_eq!(skills.descriptions.len(), 2);
    assert_eq!(skills.descriptions["review"], "Reviews code");
    assert_eq!(skills.descriptions["deploy"], "Ships it");
}

#[tokio::test]
async fn group_and_workspace_changes_travel_as_the_threads_that_changed() {
    let (_home, ochre) = engine().await;
    let p = project(&ochre, "groups").await;
    let gone = ochre_testdir::tempdir().unwrap();
    let missing = gone.path().join("gone");
    ochre
        .update_project(
            &p,
            ochre_core::ProjectPatch {
                root: Some(missing.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let (a, b) = (thread(&ochre, &p).await, thread(&ochre, &p).await);
    for _ in 0..5 {
        thread(&ochre, &p).await;
    }
    let mut settings = ochre.settings();
    settings.thread_groups_enabled = true;
    ochre.update_settings(settings).unwrap();
    let (mut s, mut rx) = session(&ochre, Scopes::owner());
    let mut replica = Replica::default();
    s.client_message(ClientMessage::Subscribe { since: None })
        .await;
    feed(&mut replica, &take(&mut rx));

    let ctx = Ctx::new(ochre.clone(), Scopes::owner(), None, mpsc::channel(8).0);
    let group = json!({ "id": "g", "name": "Billing" });
    for t in [&a, &b] {
        let params = json!({ "thread_id": t, "group": group, "expected": null });
        call(&ctx, "thread_group_set", params).await.unwrap();
    }
    let again = json!({ "thread_id": a, "group": null, "expected": null });
    let refused = call(&ctx, "thread_group_set", again).await.unwrap_err();
    assert_eq!(refused.code, "conflict");
    s.update(Update::Committed(Default::default())).await;
    let next = take(&mut rx);
    assert_eq!(kinds(&next), ["events", "summaries"]);
    let ServerMessage::ThreadSummaries { summaries } = &next[1] else {
        panic!("{next:?}");
    };
    assert_eq!(summaries.len(), 2, "only the two that changed");
    feed(&mut replica, &next);
    let grouped = replica
        .summaries
        .values()
        .filter(|s| s.thread.group.is_some())
        .count();
    assert_eq!(grouped, 2);

    // A turn that finds the folder gone, then the project gets another one: the client sees the
    // warning end from the project's own event.
    say(&ochre, &a).await;
    ochre
        .wait(&a, std::time::Duration::from_secs(20))
        .await
        .unwrap();
    s.update(Update::Committed(Default::default())).await;
    feed(&mut replica, &take(&mut rx));
    assert!(replica.missing_workspace(&a).is_some());
    let check = call(&ctx, "thread_workspace_check", json!({ "thread_id": a }))
        .await
        .unwrap();
    assert_eq!(check["missing"], true);
    let target = json!({ "type": "project-directory", "path": gone.path() });
    call(
        &ctx,
        "thread_move_workspace",
        json!({ "thread_id": a, "target": target }),
    )
    .await
    .unwrap();
    s.update(Update::Committed(Default::default())).await;
    let next = take(&mut rx);
    assert_eq!(kinds(&next), ["events"]);
    feed(&mut replica, &next);
    assert!(replica.missing_workspace(&a).is_none());
}
