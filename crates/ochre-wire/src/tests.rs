#![expect(clippy::unwrap_used, reason = "tests")]

use crate::*;
use ochre_core::*;
use serde::{Serialize, de::DeserializeOwned};

fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: &T) {
    let text = serde_json::to_string(value).unwrap();
    let back: T = serde_json::from_str(&text).unwrap();
    assert_eq!(&back, value, "{text}");
}

fn sample() -> (State, ThreadId) {
    let mut state = State::default();
    let project = ProjectId::new();
    let thread = ThreadId::new();
    for command in [
        Command::CreateProject {
            project_id: project.clone(),
            name: "app".into(),
            root: "C:\\code\\app".into(),
        },
        Command::CreateThread {
            thread_id: thread.clone(),
            project_id: project,
            title: "t".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        },
    ] {
        for event in decide(&state, &command, 1).unwrap().events {
            state.apply(&event);
        }
    }
    (state, thread)
}

fn summary(state: &State, id: &ThreadId) -> ThreadSummary {
    ThreadSummary {
        thread: state.threads[id].clone(),
        activity: ThreadActivity::Idle,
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
fn the_derived_summary_fields_round_trip_and_stay_off_the_wire_when_empty() {
    let (state, id) = sample();
    let quiet = summary(&state, &id);
    let text = serde_json::to_string(&quiet).unwrap();
    for field in [
        "notice",
        "timing",
        "last_failed",
        "child_status",
        "fork_turn",
        "diff_turn",
        "last_reply",
        "workspace_missing",
        "group",
    ] {
        assert!(!text.contains(field), "{field} in {text}");
    }
    roundtrip(&quiet);
    let busy = ThreadSummary {
        notice: thread_notify::Notice {
            observation: thread_notify::Observation {
                attention: Some("approval:r1".into()),
                request_id: Some("r1".into()),
                ..Default::default()
            },
            need: Some(thread_notify::Need::Approval),
            quiet: true,
        },
        timing: Some(Timing {
            start: 5,
            end: None,
        }),
        last_failed: true,
        has_completed_turn: true,
        has_user_message: true,
        child_status: Some(ChildStatus::Waiting),
        fork_turn: Some("t1".into()),
        diff_turn: Some(DiffTurn {
            id: "t2".into(),
            signature: "a:b".into(),
        }),
        last_reply: Some("done".into()),
        ..quiet
    };
    roundtrip(&busy);
}

fn frame(thread: &ThreadId) -> TerminalFrame {
    TerminalFrame {
        thread_id: thread.clone(),
        terminal_id: "term-1".into(),
        cols: 80,
        rows: 24,
        cursor: Cursor {
            row: 1,
            col: 2,
            shape: CursorShape::Beam,
            visible: true,
        },
        display_offset: 0,
        title: "sh".into(),
        exit_status: None,
        history: 0,
        app_cursor: false,
        changed: None,
        lines: vec![vec![Run {
            text: "$ ".into(),
            fg: [1, 2, 3],
            bg: [0, 0, 0],
            flags: FLAG_BOLD,
        }]],
    }
}

#[test]
fn every_message_round_trips() {
    let (state, thread) = sample();
    let shell = ShellState {
        projects: state.projects.values().cloned().collect(),
        threads: vec![summary(&state, &thread)],
    };
    let event = Event::ThreadUpserted {
        thread: state.threads[&thread].clone(),
    };
    let view = ThreadView {
        summary: summary(&state, &thread),
        turns: vec![],
        items: vec![],
        requests: vec![],
    };
    let servers = [
        ServerMessage::Hello {
            protocol: PROTOCOL,
            host_id: "h".into(),
            home_id: "o".into(),
            features: vec!["terminal".into()],
            about: None,
        },
        ServerMessage::Snapshot { seq: 7, shell },
        ServerMessage::Events {
            seq: 8,
            events: vec![event],
        },
        ServerMessage::ThreadSnapshot {
            seq: 8,
            thread: Box::new(view),
        },
        ServerMessage::Synchronized { seq: 8 },
        ServerMessage::ThreadSummaries {
            summaries: vec![summary(&state, &thread)],
        },
        ServerMessage::ok(1, serde_json::json!({ "a": 1 })),
        ServerMessage::err(2, WireError::new("forbidden", "no")),
        ServerMessage::Push {
            push: Push::TextDelta {
                thread_id: thread.clone(),
                turn_id: TurnId::new(),
                item_id: ItemId::new(),
                text: "hi".into(),
            },
        },
        ServerMessage::Push {
            push: Push::Terminal {
                frame: Box::new(frame(&thread)),
            },
        },
        ServerMessage::Push {
            push: Push::Reread {
                topic: Reread::AcpAuth("claude".into()),
            },
        },
        ServerMessage::Push {
            push: Push::Reread {
                topic: Reread::Themes,
            },
        },
    ];
    for message in &servers {
        roundtrip(message);
    }
    let clients = [
        ClientMessage::Subscribe { since: Some(3) },
        ClientMessage::Subscribe { since: None },
        ClientMessage::SubscribeThread {
            thread_id: thread.clone(),
            since: None,
        },
        ClientMessage::UnsubscribeThread {
            thread_id: thread.clone(),
        },
        ClientMessage::Request {
            id: 4,
            method: "send".into(),
            params: serde_json::to_value(SendParams {
                thread_id: thread,
                text: "go".into(),
            })
            .unwrap(),
            key: Some("k".into()),
        },
    ];
    for message in &clients {
        roundtrip(message);
    }
}

#[test]
fn a_response_carries_a_result_or_an_error_never_both() {
    let ok = serde_json::to_value(ServerMessage::ok(1, serde_json::json!(true))).unwrap();
    assert!(ok.get("error").is_none() && ok["result"] == true);
    let bad = serde_json::to_value(ServerMessage::err(1, WireError::new("invalid", "x"))).unwrap();
    assert!(bad.get("result").is_none() && bad["error"]["code"] == "invalid");
}

#[test]
fn messages_use_t3_style_tags() {
    let text = serde_json::to_string(&ClientMessage::Subscribe { since: None }).unwrap();
    assert!(text.contains(r#""type":"subscribe""#));
    let text = serde_json::to_string(&ServerMessage::Synchronized { seq: 1 }).unwrap();
    assert!(text.contains(r#""type":"synchronized""#));
}

#[test]
fn the_scope_table_has_no_duplicates() {
    let mut names: Vec<_> = METHODS.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len());
    assert_eq!(scope_of("send"), Some(Scope::Operate));
    assert_eq!(scope_of("file_read"), Some(Scope::Files));
    assert_eq!(scope_of("nope"), None);
}

#[test]
fn every_method_struct_agrees_with_the_scope_table() {
    use crate::{Method, method};
    assert_eq!(<method::Send as Method>::NAME, "send");
    assert_eq!(
        scope_of(<method::Send as Method>::NAME),
        Some(<method::Send as Method>::SCOPE)
    );
    assert_eq!(
        scope_of(<method::FileRead as Method>::NAME),
        Some(Scope::Files)
    );
}

#[test]
fn a_response_carries_its_seq_only_when_it_has_one() {
    let plain = serde_json::to_string(&ServerMessage::ok(1, serde_json::json!({}))).unwrap();
    assert!(!plain.contains("seq"));
    let at = ServerMessage::ok(1, serde_json::json!({})).at(42);
    let text = serde_json::to_string(&at).unwrap();
    assert!(text.contains(r#""seq":42"#));
    assert_eq!(serde_json::from_str::<ServerMessage>(&text).unwrap(), at);
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&plain).unwrap(),
        ServerMessage::ok(1, serde_json::json!({}))
    );
}

#[test]
fn the_new_pushes_round_trip() {
    for push in [
        Push::PromptLink,
        Push::Reach,
        Push::PromptSuggestion {
            thread_id: ThreadId::new(),
        },
        Push::Topic {
            topic: "load".into(),
            data: serde_json::json!({ "n": 1 }),
        },
        Push::Reread {
            topic: Reread::Settings,
        },
        Push::Progress {
            request: 4,
            data: serde_json::json!({ "kind": "phase" }),
        },
    ] {
        let message = ServerMessage::Push { push };
        let text = serde_json::to_string(&message).unwrap();
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            message
        );
    }
}

#[test]
fn the_shell_stream_leaves_item_events_to_thread_subscriptions() {
    let (state, thread) = sample();
    let upsert = Event::ThreadUpserted {
        thread: state.threads[&thread].clone(),
    };
    assert!(is_shell_event(&upsert));
    assert_eq!(event_thread(&upsert), Some(&thread));
    let removed = Event::TurnsRemoved {
        thread_id: thread.clone(),
        turn_ids: vec![],
    };
    assert!(!is_shell_event(&removed));
    assert_eq!(event_thread(&removed), Some(&thread));
}

#[test]
fn a_replica_follows_snapshot_then_events_and_ignores_replays() {
    let (state, thread) = sample();
    let mut replica = Replica::default();
    replica.apply(&ServerMessage::Snapshot {
        seq: 5,
        shell: ShellState {
            projects: state.projects.values().cloned().collect(),
            threads: vec![summary(&state, &thread)],
        },
    });
    assert_eq!(replica.seq, 5);
    assert_eq!(replica.state.threads.len(), 1);
    assert!(!replica.synchronized);
    let gone = ServerMessage::Events {
        seq: 6,
        events: vec![Event::ThreadDeleted {
            thread_id: thread.clone(),
        }],
    };
    replica.apply(&gone);
    assert!(replica.state.threads.is_empty() && replica.summaries.is_empty());
    // A batch at or below the cursor is a replay: nothing changes.
    replica.apply(&ServerMessage::Events {
        seq: 6,
        events: vec![Event::ThreadUpserted {
            thread: state.threads[&thread].clone(),
        }],
    });
    assert!(replica.state.threads.is_empty());
    replica.apply(&ServerMessage::Synchronized { seq: 6 });
    assert!(replica.synchronized);
}

#[test]
fn the_diagnostics_data_round_trips_and_a_refused_stop_keeps_its_code() {
    use crate::port_scanner::{DiscoveredLocalServer, Feed, StopError};
    let feed = Feed {
        seq: 3,
        servers: vec![DiscoveredLocalServer {
            host: "localhost".into(),
            port: 3000,
            url: "http://localhost:3000".into(),
            process_name: Some("node".into()),
            pid: Some(7),
            terminal: None,
            agent: None,
        }],
    };
    let back: Feed = serde_json::from_value(serde_json::to_value(&feed).unwrap()).unwrap();
    assert_eq!(back.servers, feed.servers);
    for error in [
        StopError::NotFound,
        StopError::SharedGroup,
        StopError::Unsupported,
        StopError::SignalFailed,
    ] {
        assert_eq!(StopError::from_code(error.code()), Some(error));
    }
    assert_eq!(StopError::from_code("invalid"), None);
    // A pressure kind's name is a string key, so it survives the wire.
    let mut pressure = crate::host_resources::Pressure::default();
    pressure.severe_since.insert("disk".into(), 9);
    let back: crate::host_resources::Pressure =
        serde_json::from_value(serde_json::to_value(&pressure).unwrap()).unwrap();
    assert_eq!(back, pressure);
    roundtrip(&crate::reclaim::Status {
        database_bytes: 1,
        reclaimable_bytes: 2,
        incremental_vacuum_enabled: true,
    });
}

#[test]
fn roots_and_assets_round_trip_and_the_old_thread_form_still_reads() {
    use crate::workspace::{AssetRef, Root};
    let thread = ThreadId::new();
    let old: FilePathParams =
        serde_json::from_value(serde_json::json!({ "thread_id": thread, "path": "a" })).unwrap();
    assert_eq!(old.root, Root::thread(Some(thread.clone()), None));
    let repo = Root {
        repo: Some("C:/r".into()),
        ..Root::thread(Some(thread), None)
    };
    roundtrip(&repo);
    roundtrip(&AssetRef::Workspace {
        root: repo,
        path: "icon.png".into(),
    });
    roundtrip(&AssetRef::Media {
        path: "D:/shots/a.png".into(),
    });
    roundtrip(&AssetRef::Remote {
        thread: None,
        url: "https://example.com/a.png".into(),
    });
    roundtrip(&AssetRef::Attachment {
        file: "a.png".into(),
    });
    roundtrip(&AssetRef::Favicon {
        project: ProjectId::new(),
        chosen: None,
    });
}

fn run(text: &str, flags: u8) -> Run {
    Run {
        text: text.into(),
        fg: [9, 9, 9],
        bg: [0, 0, 0],
        flags,
    }
}

fn two_rows(first: &str, second: &str) -> TerminalFrame {
    TerminalFrame {
        cols: 4,
        rows: 2,
        lines: vec![vec![run(first, 0)], vec![run(second, FLAG_BOLD)]],
        ..frame(&ThreadId::new())
    }
}

#[test]
fn a_terminal_screen_is_rebuilt_cell_for_cell_from_a_full_frame_and_its_deltas() {
    // A wide character keeps its blank spacer cell: one character per cell.
    let mut screen = Screen::from_frame(&two_rows("\u{4e16} ab", "cd  ")).unwrap();
    assert_eq!(screen.rows_cells[0].cells[0].ch, '\u{4e16}');
    assert_eq!(screen.rows_cells[0].cells[1].ch, ' ');
    assert!(screen.rows_cells[1].cells[0].bold);
    assert_eq!(screen.text(), "\u{4e16} ab\ncd");

    // A delta replaces only the rows it names.
    let mut delta = two_rows("", "xy  ");
    delta.changed = Some(vec![1]);
    delta.lines = vec![vec![run("xy  ", 0)]];
    delta.cursor.row = 0;
    assert!(screen.apply(&delta));
    assert_eq!(screen.text(), "\u{4e16} ab\nxy");
    assert_eq!(screen.cursor.row, 0);

    // A delta for another size, or a row that is not there, cannot be taken.
    let mut other_size = delta.clone();
    other_size.cols = 5;
    assert!(!screen.apply(&other_size));
    delta.changed = Some(vec![7]);
    assert!(!screen.apply(&delta));
    assert!(Screen::from_frame(&delta).is_none());
}

#[test]
fn rows_with_other_text_or_style_have_other_fingerprints() {
    let one = row_hash(&[run("ab", 0)]);
    assert_eq!(one, row_hash(&[run("ab", 0)]));
    assert_ne!(one, row_hash(&[run("ac", 0)]));
    assert_ne!(one, row_hash(&[run("ab", FLAG_BOLD)]));
    assert_ne!(one, row_hash(&[run("a", 0), run("b", 0)]));
}

mod groups {
    use super::*;
    use crate::thread_groups::*;
    use ochre_core::{PullRequestLink, ThreadGroup};
    use std::collections::{BTreeSet, HashMap};

    fn member(id: &str, group: Option<&str>) -> ThreadSummary {
        let (state, sample) = sample();
        let mut s = summary(&state, &sample);
        s.thread.id = id.into();
        s.thread.group = group.map(|g| ThreadGroup {
            id: g.into(),
            name: g.to_uppercase(),
            icon: None,
        });
        s
    }

    fn ids(list: &[&ThreadSummary]) -> Vec<String> {
        list.iter().map(|s| s.thread.id.to_string()).collect()
    }

    #[test]
    fn members_list_together_and_a_pin_brings_its_group() {
        let (a, b, c, d) = (
            member("a", Some("g")),
            member("b", None),
            member("c", Some("h")),
            member("d", Some("g")),
        );
        assert_eq!(
            ids(&adjacent(vec![&a, &b, &c, &d], false)),
            ["a", "d", "b", "c"]
        );
        assert_eq!(
            ids(&adjacent(vec![&b, &a, &c, &d], true)),
            ["a", "d", "c", "b"]
        );
        let (mut pinned, mut active) = (vec![&a], vec![&b, &c, &d]);
        place_pinned(&mut pinned, &mut active);
        assert_eq!(ids(&pinned), ["a", "d"]);
        assert_eq!(ids(&active), ["b", "c"]);
    }

    #[test]
    fn a_settled_group_is_not_offered_and_an_icon_is_found_on_any_member() {
        let icon = ochre_core::ProjectIcon::Emoji { emoji: "x".into() };
        let (mut a, mut b, mut c) = (
            member("a", Some("g")),
            member("b", Some("g")),
            member("c", Some("h")),
        );
        a.thread.shelf.settled_at = Some(1);
        b.thread.group.as_mut().unwrap().icon = Some(icon.clone());
        c.thread.shelf.settled_at = Some(1);
        let offered = listed([&a, &b, &c]);
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].icon, Some(icon));
        b.thread.archived = true;
        assert!(listed([&a, &b, &c]).is_empty());
        assert!(icons([&a, &b, &c]).is_empty());
    }

    #[test]
    fn toggles_keep_pinned_and_active_together_and_are_capped() {
        let mut toggled = Vec::new();
        assert!(!is_collapsed(Section::Active, "g", &toggled));
        assert!(is_collapsed(Section::Settled, "g", &toggled));
        toggle_collapsed(Section::Active, "g", &mut toggled);
        assert!(is_collapsed(Section::Pinned, "g", &toggled));
        toggle_collapsed(Section::Settled, "g", &mut toggled);
        assert!(!is_collapsed(Section::Settled, "g", &toggled));
        assert!(is_collapsed(Section::Snoozed, "g", &toggled));
        toggle_collapsed(Section::Pinned, "g", &mut toggled);
        assert_eq!(toggled, ["settled:g"]);
        for n in 0..250 {
            toggle_collapsed(Section::Active, &n.to_string(), &mut toggled);
        }
        assert_eq!(toggled.len(), 200);
    }

    #[test]
    fn a_collapsed_heading_shows_the_most_urgent_status_and_counts_each_pull_request_once() {
        let link = |number| PullRequestLink {
            url: String::new(),
            host: "GitHub.com".into(),
            repository: "o/r".into(),
            number,
            linked_at: 1,
            state: None,
            title: None,
            watch: None,
            ended_watch: None,
        };
        let (mut a, mut b, mut c) = (
            member("a", Some("g")),
            member("b", Some("g")),
            member("c", None),
        );
        a.thread.pull_requests = vec![link(1), link(2)];
        b.thread.pull_requests = vec![link(2)];
        a.unread = true;
        b.activity = ThreadActivity::Running;
        c.failed = true;
        let rows = |toggled: &[String], open: Option<&ThreadId>| {
            let list = [&a, &b, &c];
            let icons = HashMap::new();
            layout(
                Section::Active,
                &list,
                &Context {
                    icons: &icons,
                    toggled,
                    open,
                    partial: &BTreeSet::new(),
                    rolled: |_: &ThreadSummary| Rolled::default(),
                },
            )
            .into_iter()
            .map(|r| match r {
                Row::Heading(h) => (h.key(), h.status, h.pull_requests),
                Row::Thread { summary, .. } => (summary.thread.id.to_string(), None, 0),
            })
            .collect::<Vec<_>>()
        };
        let heading = |status| ("group:active:g".to_owned(), status, 2);
        let row = |id: &str| (id.to_owned(), None, 0);
        assert_eq!(
            rows(&[], None),
            [heading(None), row("a"), row("b"), row("c")]
        );
        let closed = ["g".to_owned()];
        // T3: working and waiting come before unread results.
        let working = Some(GroupStatus::Working);
        assert_eq!(rows(&closed, None), [heading(working), row("c")]);
        assert_eq!(
            rows(&closed, Some(&"a".into())),
            [heading(working), row("a"), row("c")]
        );
    }
}

fn turn_of(thread: &ThreadId) -> Turn {
    serde_json::from_value(serde_json::json!({
        "id": TurnId::new(), "thread_id": thread, "status": { "state": "completed" },
        "created_at": 1, "started_at": 1, "ended_at": 2,
    }))
    .unwrap()
}

fn note(turn: &Turn) -> Item {
    Item {
        id: ItemId::new(),
        turn_id: turn.id.clone(),
        thread_id: turn.thread_id.clone(),
        created_at: 1,
        kind: ItemKind::AssistantText { text: "x".into() },
    }
}

#[test]
fn a_thread_opened_after_another_one_streamed_shows_its_history() {
    // The other thread's live events and this one's snapshot hold equally many turns and items,
    // which once made the replica read this thread from an index that did not know it.
    let (mut state, busy) = sample();
    let mut second = state.threads[&busy].clone();
    second.id = ThreadId::new();
    let opened = second.id.clone();
    state.threads.insert(opened.clone(), second);
    let mut replica = Replica::default();
    replica.apply(&ServerMessage::Snapshot {
        seq: 1,
        shell: ShellState {
            projects: state.projects.values().cloned().collect(),
            threads: vec![summary(&state, &busy), summary(&state, &opened)],
        },
    });
    let snapshot =
        |id: &ThreadId, turns: Vec<Turn>, items: Vec<Item>| ServerMessage::ThreadSnapshot {
            seq: 1,
            thread: Box::new(ThreadView {
                summary: summary(&state, id),
                turns,
                items,
                requests: Vec::new(),
            }),
        };
    replica.apply(&snapshot(&busy, Vec::new(), Vec::new()));
    let live = turn_of(&busy);
    let item = note(&live);
    replica.apply(&ServerMessage::Events {
        seq: 3,
        events: vec![
            Event::TurnUpserted { turn: live },
            Event::ItemUpserted { item },
        ],
    });
    assert_eq!(replica.thread_view(&busy).unwrap().items.len(), 1);

    let turn = turn_of(&opened);
    let item = note(&turn);
    let snapshot = snapshot(&opened, vec![turn], vec![item]);
    // While the other thread is still held, and once it has been left.
    replica.apply(&snapshot);
    assert_eq!(replica.thread_view(&opened).unwrap().turns.len(), 1);
    replica.forget_thread(&busy);
    let view = replica.thread_view(&opened).unwrap();
    assert_eq!((view.turns.len(), view.items.len()), (1, 1));
    // Left and opened again.
    replica.forget_thread(&opened);
    assert!(replica.thread_view(&opened).is_none());
    replica.apply(&snapshot);
    let view = replica.thread_view(&opened).unwrap();
    assert_eq!((view.turns.len(), view.items.len()), (1, 1));
}
