//! A host for tests that runs nothing, so none of them can start a program or open a file.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::sync::{Arc, Mutex};

use ochre_client::LinkEnd;
use ochre_wire::editors::{Available, EditorInfo, Opened};
use ochre_wire::host_files::{LinkProbed, PathKind};
use ochre_wire::host_resources::{Feed, Pressure, Reading, Snapshot, TOPIC};
use ochre_wire::workspace::AttachmentSaved;
use ochre_wire::{ClientMessage, Push, ServerMessage, ShellState, Slices, ThreadView, WireError};

/// The other machine: it answers from memory, says yes to every path it is asked about, and
/// writes down what it was asked to do.
#[derive(Clone, Default)]
pub(crate) struct FakeHost {
    pub(crate) slices: Slices,
    /// Its projects and threads; without them it does not say hello either.
    pub(crate) shell: Option<ShellState>,
    pub(crate) threads: Vec<ThreadView>,
    pub(crate) asked: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    /// In front of the names it gives the files it is sent.
    pub(crate) names: &'static str,
    /// The method it takes its time with, for as long as it is in here.
    pub(crate) slow: Arc<Mutex<Option<&'static str>>>,
    /// How busy it says it is; without this it never says.
    pub(crate) load: Arc<Mutex<Option<Snapshot>>>,
    /// The method it says no to, for as long as it is in here.
    pub(crate) refuses: Arc<Mutex<Option<&'static str>>>,
}

/// A machine whose CPUs are this busy, with half of its memory free.
pub(crate) fn load(cpu: f64) -> Snapshot {
    Snapshot {
        sampled_at_ms: 0,
        cpu_utilization: Some(cpu),
        cpu_count: 8,
        available_memory_bytes: 50,
        total_memory_bytes: 100,
        disk_free_bytes: None,
        disk_total_bytes: None,
    }
}

impl FakeHost {
    pub(crate) fn says(load: &Snapshot) -> ServerMessage {
        let feed = Feed {
            seq: 1,
            pressure_seq: 1,
            reading: Some(Reading {
                snapshot: load.clone(),
                pressure: Pressure::default(),
            }),
        };
        ServerMessage::Push {
            push: Push::Topic {
                topic: TOPIC.into(),
                data: serde_json::to_value(feed).unwrap(),
            },
        }
    }

    fn answer(&self, method: &str, params: &serde_json::Value) -> Option<serde_json::Value> {
        let answer = match method {
            "bootstrap" => serde_json::to_value(&self.slices),
            "link_probe" => serde_json::to_value(LinkProbed {
                paths: vec![PathKind::File; params["paths"].as_array().map_or(0, Vec::len)],
                commits: Vec::new(),
            }),
            "settings_update" => serde_json::to_value(ochre_wire::SettingsSaved {
                settings: serde_json::from_value(params["settings"].clone()).unwrap(),
                revision: 2,
            }),
            "editors_available" => serde_json::to_value(Available {
                editors: vec![EditorInfo::new("vscode", "VS Code")],
                may_change: true,
            }),
            "editor_open" => serde_json::to_value(Opened {
                editor: "vscode".into(),
            }),
            "topic_subscribe" | "topic_unsubscribe" if self.load.lock().unwrap().is_some() => {
                serde_json::to_value(ochre_wire::Empty {})
            }
            "send" => serde_json::to_value(serde_json::json!({ "turn_id": "u9" })),
            "thread_shelve" => serde_json::to_value(ochre_core::Shelf::default()),
            "thread_set_shelf" => serde_json::to_value(ochre_wire::Empty {}),
            "attachment_put" => serde_json::to_value(AttachmentSaved {
                file: format!("{}kept.txt", self.names),
            }),
            "asset_get" => serde_json::to_value(serde_json::json!({
                "name": params["file"], "data": "aGVsbG8=",
            })),
            "provider_status" => serde_json::to_value(serde_json::json!({
                "provider": params["kind"], "enabled": true, "supported": true, "installed": true,
                "version": null, "binary": "agent", "message": null, "needs_sign_in": false,
                "checked_at": 0,
            })),
            "project_clone" => serde_json::to_value(serde_json::json!({ "project_id": "p9" })),
            "project_update" => serde_json::to_value(ochre_wire::Empty {}),
            "thread_launch" => serde_json::to_value(serde_json::json!({ "thread_id": "t2" })),
            _ => return None,
        };
        Some(answer.unwrap())
    }

    pub(crate) async fn serve(self, mut end: LinkEnd) {
        let connected = end.connection.borrow().is_connected();
        if connected && self.shell.is_some() && end.outgoing.send(Self::hello()).await.is_err() {
            return;
        }
        while let Some(message) = end.incoming.recv().await {
            let (id, method, params) = match message {
                ClientMessage::Request {
                    id, method, params, ..
                } => (id, method, params),
                // A machine that is away says nothing.
                _ if !end.connection.borrow().is_connected() => continue,
                other => {
                    for said in self.stream(&other) {
                        if end.outgoing.send(said).await.is_err() {
                            return;
                        }
                    }
                    continue;
                }
            };
            while self.slow.lock().unwrap().is_some_and(|slow| slow == method) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let refused = self.refuses.lock().unwrap().is_some_and(|no| no == method);
            let answer = match self.answer(&method, &params).filter(|_| !refused) {
                Some(answer) => ServerMessage::ok(id, answer),
                None => ServerMessage::err(id, WireError::new("invalid", "not on this host")),
            };
            let watches = method == "topic_subscribe" && params["topic"] == TOPIC;
            self.asked.lock().unwrap().push((method, params));
            if end.outgoing.send(answer).await.is_err() {
                return;
            }
            let load = self.load.lock().unwrap().clone().filter(|_| watches);
            if let Some(load) = load
                && end.outgoing.send(Self::says(&load)).await.is_err()
            {
                return;
            }
        }
    }

    fn stream(&self, asked: &ClientMessage) -> Vec<ServerMessage> {
        match (asked, &self.shell) {
            (ClientMessage::Subscribe { .. }, Some(shell)) => vec![
                ServerMessage::Snapshot {
                    seq: 1,
                    shell: shell.clone(),
                },
                ServerMessage::Synchronized { seq: 1 },
            ],
            (ClientMessage::SubscribeThread { thread_id, .. }, Some(_)) => {
                let thread = self
                    .threads
                    .iter()
                    .find(|t| t.summary.thread.id == *thread_id);
                let snapshot = thread.map(|thread| ServerMessage::ThreadSnapshot {
                    seq: 1,
                    thread: Box::new(thread.clone()),
                });
                let live = ServerMessage::Synchronized { seq: 1 };
                snapshot.into_iter().chain([live]).collect()
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn hello() -> ServerMessage {
        ServerMessage::Hello {
            protocol: ochre_wire::PROTOCOL,
            host_id: "owner".into(),
            home_id: "home".into(),
            features: vec![ochre_wire::request_key::FEATURE.into()],
            about: None,
        }
    }

    pub(crate) fn asked_for(&self, method: &str) -> Vec<serde_json::Value> {
        let asked = self.asked.lock().unwrap();
        let of_method = asked.iter().filter(|(name, _)| name == method);
        of_method.map(|(_, params)| params.clone()).collect()
    }

    pub(crate) fn was_asked(&self, method: &str) -> bool {
        let asked = self.asked.lock().unwrap();
        asked.iter().any(|(name, _)| name == method)
    }
}
