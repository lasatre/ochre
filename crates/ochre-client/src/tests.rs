#![expect(clippy::unwrap_used, reason = "tests")]

use super::*;
use ochre_wire::{ClientMessage, Empty, ServerMessage, WireError, method};
use std::time::Duration;

/// A client and the host's end, with the shell subscription every client opens with taken off it.
async fn client() -> (Client, crate::LinkEnd) {
    let (link, mut end) = Link::pair();
    let client = Client::over(link, &tokio::runtime::Handle::current());
    assert_eq!(
        end.incoming.recv().await,
        Some(ClientMessage::Subscribe { since: None })
    );
    // Every client reads its slices at connect.
    let Some(ClientMessage::Request { id, method, .. }) = end.incoming.recv().await else {
        panic!("the bootstrap request");
    };
    assert_eq!(method, "bootstrap");
    end.outgoing
        .send(ServerMessage::ok(id, serde_json::json!({})))
        .await
        .unwrap();
    (client, end)
}

#[tokio::test]
async fn an_answer_reaches_the_call_with_its_id() {
    let (client, mut host) = client().await;
    let call = tokio::spawn({
        let client = client.clone();
        async move { client.call::<method::Ping>(Empty {}).await }
    });
    let Some(ClientMessage::Request { id, method, .. }) = host.incoming.recv().await else {
        panic!("a request");
    };
    assert_eq!(method, "ping");
    host.outgoing
        .send(ServerMessage::ok(id, serde_json::json!({})))
        .await
        .unwrap();
    assert_eq!(call.await.unwrap(), Ok(Empty {}));
}

#[tokio::test]
async fn answers_match_their_calls_out_of_order() {
    let (client, mut host) = client().await;
    let first = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("a", serde_json::json!(1)).await }
    });
    let Some(ClientMessage::Request { id: a, .. }) = host.incoming.recv().await else {
        panic!()
    };
    let second = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("b", serde_json::json!(2)).await }
    });
    let Some(ClientMessage::Request { id: b, .. }) = host.incoming.recv().await else {
        panic!()
    };
    assert_ne!(a, b);
    host.outgoing
        .send(ServerMessage::ok(b, "second".into()))
        .await
        .unwrap();
    host.outgoing
        .send(ServerMessage::ok(a, "first".into()))
        .await
        .unwrap();
    assert_eq!(first.await.unwrap(), Ok("first".into()));
    assert_eq!(second.await.unwrap(), Ok("second".into()));
}

#[tokio::test]
async fn a_wire_error_comes_back_as_one() {
    let (client, mut host) = client().await;
    let call = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("x", serde_json::Value::Null).await }
    });
    let Some(ClientMessage::Request { id, .. }) = host.incoming.recv().await else {
        panic!()
    };
    let error = WireError::new("forbidden", "no");
    host.outgoing
        .send(ServerMessage::err(id, error.clone()))
        .await
        .unwrap();
    assert_eq!(call.await.unwrap(), Err(ClientError::Wire(error)));
}

#[tokio::test]
async fn a_wrong_shaped_answer_is_a_decode_error() {
    let (client, mut host) = client().await;
    let call = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .call::<method::ListThreads>(ochre_wire::ListThreadsParams {
                    include_archived: false,
                })
                .await
        }
    });
    let Some(ClientMessage::Request { id, .. }) = host.incoming.recv().await else {
        panic!()
    };
    host.outgoing
        .send(ServerMessage::ok(id, "nope".into()))
        .await
        .unwrap();
    assert!(matches!(call.await.unwrap(), Err(ClientError::Decode(_))));
}

#[tokio::test]
async fn a_call_on_a_closed_link_fails_and_so_does_one_waiting() {
    let (client, host) = client().await;
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("x", serde_json::Value::Null).await }
    });
    tokio::task::yield_now().await;
    drop(host);
    assert_eq!(waiting.await.unwrap(), Err(ClientError::Closed));
    assert_eq!(
        client.call_raw("y", serde_json::Value::Null).await,
        Err(ClientError::Closed)
    );
}

#[tokio::test(start_paused = true)]
async fn a_call_gives_up_after_the_timeout() {
    let (link, _host) = Link::pair();
    let client = Client::over_with(
        link,
        &tokio::runtime::Handle::current(),
        Some(Duration::from_secs(5)),
    );
    let call = tokio::spawn(async move { client.call_raw("slow", serde_json::Value::Null).await });
    assert_eq!(call.await.unwrap(), Err(ClientError::Timeout));
}

#[tokio::test]
async fn a_synchronized_shell_fills_the_replica_and_tells_listeners() {
    let (client, host) = client().await;
    let mut updates = client.listen();
    let project = test_project();
    host.outgoing
        .send(ServerMessage::Snapshot {
            seq: 3,
            shell: ochre_wire::ShellState {
                projects: vec![project.clone()],
                threads: vec![],
            },
        })
        .await
        .unwrap();
    host.outgoing
        .send(ServerMessage::Synchronized { seq: 3 })
        .await
        .unwrap();
    client.synced().await;
    assert_eq!(client.list_projects(), vec![project]);
    assert!(matches!(
        updates.recv().await.unwrap(),
        ClientUpdate::Resync
    ));
}

#[tokio::test]
async fn pushes_become_updates() {
    let (client, host) = client().await;
    let mut updates = client.listen();
    host.outgoing
        .send(ServerMessage::Push {
            push: ochre_wire::Push::Reach,
        })
        .await
        .unwrap();
    host.outgoing
        .send(ServerMessage::Push {
            push: ochre_wire::Push::Reread {
                topic: ochre_wire::Reread::Workflows,
            },
        })
        .await
        .unwrap();
    assert!(matches!(updates.recv().await.unwrap(), ClientUpdate::Reach));
    assert!(matches!(
        updates.recv().await.unwrap(),
        ClientUpdate::Reread(ochre_wire::Reread::Workflows)
    ));
}

#[tokio::test]
async fn watching_a_thread_subscribes_once_and_the_last_drop_unsubscribes() {
    let (client, mut host) = client().await;
    let thread = ochre_core::ThreadId::new();
    let one = client.watch(&thread);
    let two = client.watch(&thread);
    assert_eq!(client.watched(), 1);
    assert_eq!(
        host.incoming.recv().await,
        Some(ClientMessage::SubscribeThread {
            thread_id: thread.clone(),
            since: None
        })
    );
    drop(one);
    assert_eq!(client.watched(), 1);
    drop(two);
    assert_eq!(client.watched(), 0);
    assert_eq!(
        host.incoming.recv().await,
        Some(ClientMessage::UnsubscribeThread { thread_id: thread })
    );
}

#[tokio::test]
async fn the_hello_is_kept_for_late_askers() {
    let (client, host) = client().await;
    let hello = ServerMessage::Hello {
        protocol: 1,
        host_id: "h".into(),
        home_id: "m".into(),
        features: vec![],
        about: None,
    };
    host.outgoing.send(hello.clone()).await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(*client.hello().await.unwrap(), hello);
}

fn test_project() -> ochre_core::Project {
    serde_json::from_value(serde_json::json!({
        "id": ochre_core::ProjectId::new(), "name": "p", "root": "/p", "created_at": 1
    }))
    .unwrap()
}

#[tokio::test]
async fn the_steps_of_a_request_reach_its_listener_before_the_answer() {
    let (client, mut host) = client().await;
    let steps = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
    let call = tokio::spawn({
        let (client, steps) = (client.clone(), steps.clone());
        async move {
            client
                .call_with_progress::<method::Ping, u32>(Empty {}, move |n| {
                    steps.lock().unwrap().push(n);
                })
                .await
        }
    });
    let Some(ClientMessage::Request { id, .. }) = host.incoming.recv().await else {
        panic!("a request");
    };
    for (request, n) in [(id, 1), (id + 99, 9), (id, 2)] {
        host.outgoing
            .send(ServerMessage::Push {
                push: ochre_wire::Push::Progress {
                    request,
                    data: serde_json::json!(n),
                },
            })
            .await
            .unwrap();
    }
    host.outgoing
        .send(ServerMessage::ok(id, serde_json::json!({})))
        .await
        .unwrap();
    assert_eq!(call.await.unwrap(), Ok(Empty {}));
    // Only this request's steps, in order.
    assert_eq!(*steps.lock().unwrap(), vec![1, 2]);
}

fn report(url: &str) -> ochre_wire::preview::TabReport {
    ochre_wire::preview::TabReport {
        nav: ochre_wire::preview::NavStatus::Success {
            url: url.to_owned(),
            title: String::new(),
        },
        can_go_back: false,
        can_go_forward: false,
    }
}

fn tab(id: &str, thread: &ochre_core::ThreadId) -> ochre_wire::preview::PreviewTab {
    ochre_wire::preview::PreviewRegistry::default()
        .open_with(
            thread,
            None,
            1.0,
            "system",
            ochre_wire::preview::Viewport::Fill,
            "default",
        )
        .tap_id(id)
}

trait TapId {
    fn tap_id(self, id: &str) -> Self;
}

impl TapId for ochre_wire::preview::PreviewTab {
    fn tap_id(mut self, id: &str) -> Self {
        self.tab_id = id.to_owned();
        self
    }
}

#[tokio::test]
async fn a_change_to_a_tab_is_seen_at_once_and_reports_coalesce_on_the_way_to_the_host() {
    let (client, mut host) = client().await;
    let thread = ochre_core::ThreadId::from("t");
    // The host's view: one tab.
    client.inner.preview.accept(ochre_wire::preview::TabsView {
        revision: 1,
        tabs: vec![tab("tab_1", &thread)],
        recording: Vec::new(),
    });
    assert_eq!(client.preview_tabs(&thread).len(), 1);
    let before = client.preview_revision();

    // Three reports while nothing is sent yet: the copy follows each, the host gets the newest.
    assert!(client.preview_report(&thread, "tab_1", report("http://a/")));
    assert!(client.preview_report(&thread, "tab_1", report("http://b/")));
    assert!(client.preview_report(&thread, "tab_1", report("http://c/")));
    assert_eq!(client.preview_tabs(&thread)[0].nav.url(), Some("http://c/"));
    assert!(client.preview_revision() > before);

    // A view from the host that is older than our change does not undo it.
    client.inner.preview.accept(ochre_wire::preview::TabsView {
        revision: 1,
        tabs: vec![tab("tab_1", &thread)],
        recording: Vec::new(),
    });
    assert_eq!(client.preview_tabs(&thread)[0].nav.url(), Some("http://c/"));

    let mut sent = Vec::new();
    while let Some(ClientMessage::Request {
        id, method, params, ..
    }) = host.incoming.recv().await
    {
        if method == "preview_tabs" {
            host.outgoing
                .send(ServerMessage::ok(
                    id,
                    serde_json::to_value(ochre_wire::preview::TabsView::default()).unwrap(),
                ))
                .await
                .unwrap();
            break;
        }
        sent.push((method, params));
        host.outgoing
            .send(ServerMessage::ok(id, serde_json::json!({})))
            .await
            .unwrap();
    }
    // The first report may already have left before the others joined it; the last one is
    // always the newest, and never more than the three.
    assert!(!sent.is_empty() && sent.len() <= 3, "{sent:?}");
    assert_eq!(sent.last().unwrap().0, "preview_report");
    assert_eq!(sent.last().unwrap().1["report"]["nav"]["url"], "http://c/");
    // With the queue empty the host's answer is the truth again.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(client.preview_tabs(&thread).is_empty());
}

/// Answers the next `settings_update` as a host that takes every change does.
async fn next_settings_write(host: &mut crate::LinkEnd) -> ochre_wire::settings::Settings {
    let Some(ClientMessage::Request {
        id, method, params, ..
    }) = host.incoming.recv().await
    else {
        panic!("no settings were written");
    };
    assert_eq!(method, "settings_update");
    let asked: ochre_wire::SettingsUpdate = serde_json::from_value(params).unwrap();
    let saved = ochre_wire::SettingsSaved {
        settings: asked.settings.clone(),
        revision: 2,
    };
    host.outgoing
        .send(ServerMessage::ok(id, serde_json::to_value(saved).unwrap()))
        .await
        .unwrap();
    asked.settings
}

fn mic(name: &str) -> ochre_wire::voice::MicEntry {
    ochre_wire::voice::MicEntry::Device {
        device_id: "mic-7".into(),
        label: name.into(),
    }
}

/// A paired machine's client and this computer's, each with settings of its own.
async fn two_machines() -> ((Client, crate::LinkEnd), (Client, crate::LinkEnd)) {
    let (here, machine) = (client().await, client().await);
    let mut own = ochre_wire::settings::Settings {
        language: "de".into(),
        ..Default::default()
    };
    own.voice.microphones = vec![mic("The desk one")];
    for (client, settings) in [(&here.0, own), (&machine.0, Default::default())] {
        client.keep(ochre_wire::Slices {
            settings: Some(settings),
            settings_revision: 1,
            ..Default::default()
        });
    }
    machine.0.keep_own_settings(Default::default());
    machine.0.show_on(here.0.clone());
    (here, machine)
}

#[tokio::test]
async fn a_paired_machine_is_never_told_what_is_set_on_this_computer() {
    let ((here, mut here_end), (machine, mut machine_end)) = two_machines().await;
    assert_eq!(machine.settings().voice, here.settings().voice);
    assert_eq!(machine.settings().language, "de");

    // One save changes both halves at once.
    let mut wanted = machine.settings();
    wanted.auto_pull = true;
    wanted.voice.microphones = vec![mic("Another")];
    wanted.language = "fr".into();
    let (saved, there, kept) = tokio::join!(
        machine.update_settings(wanted),
        next_settings_write(&mut machine_end),
        next_settings_write(&mut here_end),
    );
    saved.unwrap();
    let only = ochre_wire::settings::Settings {
        auto_pull: true,
        ..Default::default()
    };
    assert_eq!(there, only);
    assert!(!kept.auto_pull, "the machine's change is not made here");
    assert_eq!(kept.voice.microphones, [mic("Another")]);
    assert_eq!(machine.settings().language, "fr");
    assert!(machine.settings().auto_pull);

    // What is only about this computer asks the machine nothing at all.
    let mut wanted = machine.settings();
    wanted.voice.microphones.clear();
    let (saved, kept) = tokio::join!(
        machine.update_settings(wanted),
        next_settings_write(&mut here_end),
    );
    saved.unwrap();
    assert!(kept.voice.microphones.is_empty());
    assert!(machine_end.incoming.try_recv().is_err());
}

#[tokio::test]
async fn a_session_without_the_right_does_not_ask_the_machine_to_change_its_settings() {
    let ((_here, mut here_end), (machine, mut machine_end)) = two_machines().await;
    let told = ochre_wire::Slices::opening(&Default::default(), false, &[]);
    machine.keep(told);
    let mut wanted = machine.settings();
    wanted.auto_pull = true;
    wanted.language = "fr".into();
    let (saved, kept) = tokio::join!(
        machine.update_settings(wanted),
        next_settings_write(&mut here_end),
    );
    assert!(matches!(saved, Err(ClientError::Wire(e)) if e.code == "forbidden"));
    assert_eq!(
        kept.language, "fr",
        "this computer's part is kept all the same"
    );
    assert!(!machine.settings().auto_pull);
    assert!(machine_end.incoming.try_recv().is_err());
}

#[tokio::test]
async fn a_client_of_a_paired_machine_answers_without_waiting_for_it() {
    let ((_here, _here_end), (machine, _silent)) = two_machines().await;
    let began = ochre_core::time::Instant::now();
    let _tabs = machine.preview_follow();
    machine.new_thread_model(None);
    assert!(machine.browser_history(&"p".into()).is_empty());
    assert!(began.elapsed() < Duration::from_millis(500));
}
