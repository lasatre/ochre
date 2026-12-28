//! What a page keeps between visits (7.4 W11): the lists and the last few threads, so a reload
//! while the host is away shows them. This is the format and what goes in it; where the records
//! live, and whose they are, is the page's business (`dev/web/store.js`).
//!
//! The records are the host's own messages (a shell snapshot and thread snapshots), so restoring
//! is what connecting does, and the next connection resumes from their seqs.

use crate::client::Client;
use ochre_core::ThreadId;
use ochre_wire::{PROTOCOL, ServerMessage, ShellState, Slices, ThreadView};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The layout of the records. A page's records also carry its build ([`tag`]): a field an older
/// decoder dropped is never sent again by a resume, so another build's copy is not read at all.
const FORMAT: u32 = 1;
/// Threads kept, the ones opened last (D6).
const THREADS: usize = 5;
/// A thread larger than this is left out: writing it would hold the page up.
const THREAD_MAX: usize = 8 * 1024 * 1024;
/// Lists larger than this are not kept.
const SHELL_MAX: usize = 24 * 1024 * 1024;

const SHELL: &str = "shell";
const THREAD: &str = "thread:";

/// What the records of a page built as `build` are marked with.
pub fn tag(build: &str) -> String {
    format!("{FORMAT}.{PROTOCOL}.{build}")
}

#[derive(Deserialize)]
struct Tagged {
    tag: String,
}

#[derive(Serialize, Deserialize)]
struct ShellRecord {
    tag: String,
    home_id: String,
    seq: u64,
    shell: ShellState,
    slices: Slices,
    /// The kept threads, the one opened last first.
    recent: Vec<ThreadId>,
    /// When the lists were last current (Unix milliseconds).
    saved_at: i64,
}

#[derive(Serialize, Deserialize)]
struct ThreadRecord {
    tag: String,
    seq: u64,
    thread: ThreadView,
}

/// A page's records, read back.
pub struct Kept {
    home_id: String,
    seq: u64,
    shell: ShellState,
    slices: Slices,
    threads: BTreeMap<ThreadId, (u64, ThreadView)>,
    recent: Vec<ThreadId>,
    pub saved_at: i64,
}

impl Kept {
    /// Reads the records a page built as `tag` wrote for the home `home_id`. `None` when they are
    /// another build's or home's, or cannot be read: the caller drops them all. A thread that
    /// cannot be read is left out.
    pub fn read(tag: &str, home_id: &str, records: &BTreeMap<String, String>) -> Option<Self> {
        let ours = |text: &str| serde_json::from_str::<Tagged>(text).is_ok_and(|r| r.tag == tag);
        let shell = records.get(SHELL).filter(|text| ours(text))?;
        let shell: ShellRecord = serde_json::from_str(shell).ok()?;
        if shell.home_id != home_id {
            return None;
        }
        let threads = shell
            .recent
            .iter()
            .filter_map(|id| {
                let text = records.get(&format!("{THREAD}{id}")).filter(|t| ours(t))?;
                let record: ThreadRecord = serde_json::from_str(text).ok()?;
                (record.thread.summary.thread.id == *id)
                    .then(|| (id.clone(), (record.seq, record.thread)))
            })
            .collect();
        Some(Self {
            home_id: shell.home_id,
            seq: shell.seq,
            shell: shell.shell,
            slices: shell.slices,
            threads,
            recent: shell.recent,
            saved_at: shell.saved_at,
        })
    }
}

/// What to write: records to put, and every key that may stay (the rest are dropped).
#[derive(Debug, PartialEq, Eq)]
pub struct Records {
    pub put: Vec<(String, String)>,
    pub keep: Vec<String>,
}

/// Follows a client and says what to write.
pub struct Keeper {
    tag: String,
    recent: Vec<ThreadId>,
    /// The log head the last records were current to.
    written: Option<u64>,
}

impl Keeper {
    /// `kept` is what the page restored, whose threads stay kept until others are opened.
    pub fn new(tag: String, kept: Option<&Kept>) -> Self {
        Self {
            tag,
            recent: kept.map(|k| k.recent.clone()).unwrap_or_default(),
            written: None,
        }
    }

    /// The records are gone: the next ones are written whole.
    pub fn start_over(&mut self) {
        self.recent.clear();
        self.written = None;
    }

    /// The records of what `client` holds now. `None` while it is not live (a copy never
    /// overwrites a newer one with itself) or when nothing changed since the last call.
    pub fn records(&mut self, client: &Client, now: i64) -> Option<Records> {
        let home_id = client.live_home()?;
        let held = client.held_threads();
        let opened: Vec<ThreadId> = held
            .iter()
            .map(|(id, _)| id)
            .filter(|id| !self.recent.contains(id))
            .cloned()
            .collect();
        let head = client.replica(|r| r.seq);
        if opened.is_empty() && self.written == Some(head) {
            return None;
        }
        // Threads open now count as opened last; among them the order stands.
        let (open, rest): (Vec<_>, Vec<_>) = opened
            .into_iter()
            .chain(self.recent.drain(..))
            .partition(|id| held.iter().any(|(h, _)| h == id));
        self.recent = open.into_iter().chain(rest).collect();
        // A deleted thread goes from the disk too (Ochre's shell names every thread).
        self.recent
            .retain(|id| client.replica(|r| r.summaries.contains_key(id)));
        self.recent.truncate(THREADS);

        let mut put = Vec::new();
        for (id, thread) in held {
            if !self.recent.contains(&id) {
                continue;
            }
            let record = ThreadRecord {
                tag: self.tag.clone(),
                seq: head,
                thread,
            };
            match serde_json::to_string(&record) {
                Ok(text) if text.len() <= THREAD_MAX => put.push((format!("{THREAD}{id}"), text)),
                _ => self.recent.retain(|r| *r != id),
            }
        }
        let shell = ShellRecord {
            tag: self.tag.clone(),
            home_id,
            seq: head,
            shell: client.replica(|r| ShellState {
                projects: r.list_projects(),
                threads: r.summaries.values().cloned().collect(),
            }),
            slices: looks(&client.slices()),
            recent: self.recent.clone(),
            saved_at: now,
        };
        let shell = serde_json::to_string(&shell).ok()?;
        if shell.len() > SHELL_MAX {
            return None;
        }
        put.push((SHELL.to_owned(), shell));
        self.written = Some(head);
        let keep = self.recent.iter().map(|id| format!("{THREAD}{id}"));
        Some(Records {
            keep: keep.chain([SHELL.to_owned()]).collect(),
            put,
        })
    }
}

/// The slices a page needs to look like itself. Settings hold tokens and commands, so only what
/// every client may know of them ([`ochre_wire::looks`]) is written to the browser's disk.
fn looks(slices: &Slices) -> Slices {
    let opening = slices
        .settings
        .as_ref()
        .map(|s| Slices::opening(s, true, &[]))
        .unwrap_or_default();
    Slices {
        settings: opening.settings,
        looks: slices.looks.clone(),
        thread_groups: slices.thread_groups,
        keybindings: slices.keybindings.clone(),
        custom_themes: slices.custom_themes.clone(),
        models: slices.models.clone(),
        scratch: slices.scratch.clone(),
        repositories: slices.repositories.clone(),
        ..Slices::default()
    }
}

/// The kept threads a client can still open, and whose they are.
#[derive(Default)]
pub(crate) struct Restored {
    pub(crate) home_id: Option<String>,
    pub(crate) threads: BTreeMap<ThreadId, (u64, ThreadView)>,
    /// Open threads shown from a kept copy, with the seq it is current to: the host must send
    /// what followed from there, not from the lists' seq.
    pub(crate) behind: BTreeMap<ThreadId, u64>,
    saved_at: Option<i64>,
}

impl Client {
    /// Fills the replica with what an earlier visit kept, before the link has connected. The
    /// first `Hello` resumes from it.
    pub fn restore(&self, kept: Kept) {
        self.keep(kept.slices);
        let mut restored = self.restored();
        restored.home_id = Some(kept.home_id);
        restored.threads = kept.threads;
        restored.saved_at = Some(kept.saved_at);
        self.inner.replica_mut().apply(&ServerMessage::Snapshot {
            seq: kept.seq,
            shell: kept.shell,
        });
    }

    /// Takes the look the host gave with the page itself ([`Slices::opening`]), newer than what an
    /// earlier visit kept, for the frames before the link is up.
    pub fn open_with(&self, opening: Slices) {
        let mut slices = (*self.slices()).clone();
        slices.settings = opening.settings;
        slices.looks = opening.looks;
        slices.thread_groups = opening.thread_groups;
        for theme in opening.custom_themes {
            slices.custom_themes.retain(|t| t.id != theme.id);
            slices.custom_themes.push(theme);
        }
        self.keep(slices);
    }

    /// When the lists this page started from were the host's (Unix milliseconds).
    pub fn kept_at(&self) -> Option<i64> {
        self.restored().saved_at
    }

    /// Lets go of everything the host sent: this client may no longer see it.
    pub fn forget(&self) {
        *self.restored() = Restored::default();
        *self.inner.replica_mut() = Default::default();
        self.keep(Slices::default());
        self.inner.announce(crate::ClientUpdate::Resync);
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use crate::{ConnectionState, Link, LinkEnd};
    use ochre_core::{Event, Project};
    use ochre_wire::settings::Settings;
    use ochre_wire::{ClientMessage, ThreadSummary};

    fn project() -> Project {
        serde_json::from_value(serde_json::json!({
            "id": "p1", "name": "demo", "root": "C:/demo", "created_at": 1
        }))
        .unwrap()
    }

    fn summary(id: &str, title: &str) -> ThreadSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": "p1", "title": title, "created_at": 1, "updated_at": 1,
            "provider": "claude-code", "permission_mode": "supervised", "archived": false,
            "activity": "idle", "pending_requests": 0, "pending_questions": 0
        }))
        .unwrap()
    }

    fn view(id: &str, title: &str) -> ThreadView {
        ThreadView {
            summary: summary(id, title),
            turns: vec![],
            items: vec![],
            requests: vec![],
        }
    }

    fn hello(home: &str) -> ServerMessage {
        ServerMessage::Hello {
            protocol: PROTOCOL,
            host_id: "owner-1".into(),
            home_id: home.into(),
            features: vec![],
            about: None,
        }
    }

    fn page() -> (Client, LinkEnd) {
        let (link, end) = Link::pair_at(ConnectionState::Connecting);
        let client = Client::over(link, &tokio::runtime::Handle::current());
        (client, end)
    }

    /// Connects `end` as the host with `threads`, all of them open in the page.
    async fn live(client: &Client, end: &mut LinkEnd, seq: u64, threads: &[&str]) {
        end.connection.send_replace(ConnectionState::Connected);
        end.outgoing.send(hello("home-a")).await.unwrap();
        let shell = ShellState {
            projects: vec![project()],
            threads: threads
                .iter()
                .map(|id| summary(id, "Shell title"))
                .collect(),
        };
        let messages = [
            ServerMessage::Snapshot { seq, shell },
            ServerMessage::Synchronized { seq },
        ];
        for message in messages {
            end.outgoing.send(message).await.unwrap();
        }
        client.synced().await;
        for id in threads {
            let thread = Box::new(view(id, "Shell title"));
            let snapshot = ServerMessage::ThreadSnapshot { seq, thread };
            end.outgoing.send(snapshot).await.unwrap();
            client.thread_ready(&ThreadId::from(*id)).await;
        }
    }

    async fn sent(end: &mut LinkEnd) -> Vec<ClientMessage> {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        let mut all = Vec::new();
        while let Ok(message) = end.incoming.try_recv() {
            all.push(message);
        }
        all
    }

    fn stored(records: &Records) -> BTreeMap<String, String> {
        records.put.iter().cloned().collect()
    }

    /// What a page that showed `threads` leaves behind.
    async fn left_behind(threads: &[&str]) -> BTreeMap<String, String> {
        let (client, mut end) = page();
        let _watches: Vec<_> = threads
            .iter()
            .map(|id| client.watch(&ThreadId::from(*id)))
            .collect();
        live(&client, &mut end, 7, threads).await;
        let mut keeper = Keeper::new(tag("b1"), None);
        stored(&keeper.records(&client, 1000).unwrap())
    }

    #[tokio::test]
    async fn a_reload_shows_what_was_kept_and_resumes_from_it() {
        let records = left_behind(&["t1"]).await;
        let kept = Kept::read(&tag("b1"), "home-a", &records).unwrap();
        assert_eq!(kept.saved_at, 1000);
        let (client, mut end) = page();
        client.restore(kept);
        let id = ThreadId::from("t1");
        assert_eq!(client.list_projects().len(), 1);
        assert_eq!(client.list_threads(false).len(), 1);
        assert!(client.thread(&id).is_none(), "nobody opened it");
        let watch = client.watch(&id);
        assert!(client.thread(&id).is_some(), "opened from the copy");
        // Closing it while away and opening it again still works.
        drop(watch);
        let _watch = client.watch(&id);
        assert!(client.thread(&id).is_some());
        sent(&mut end).await;

        end.connection.send_replace(ConnectionState::Connected);
        end.outgoing.send(hello("home-a")).await.unwrap();
        let messages = sent(&mut end).await;
        assert!(messages.contains(&ClientMessage::Subscribe { since: Some(7) }));
        assert!(messages.contains(&ClientMessage::SubscribeThread {
            thread_id: id,
            since: Some(7)
        }));
    }

    #[tokio::test]
    async fn an_older_thread_copy_is_brought_up_from_its_own_seq() {
        let mut records = left_behind(&["t1"]).await;
        let mut old: serde_json::Value = serde_json::from_str(&records["thread:t1"]).unwrap();
        old["seq"] = 3.into();
        records.insert("thread:t1".into(), old.to_string());
        let (client, mut end) = page();
        client.restore(Kept::read(&tag("b1"), "home-a", &records).unwrap());
        let _watch = client.watch(&ThreadId::from("t1"));
        end.connection.send_replace(ConnectionState::Connected);
        end.outgoing.send(hello("home-a")).await.unwrap();
        assert!(
            sent(&mut end)
                .await
                .contains(&ClientMessage::SubscribeThread {
                    thread_id: "t1".into(),
                    since: Some(3)
                })
        );
    }

    #[tokio::test]
    async fn records_of_another_build_home_or_shape_are_not_read() {
        let records = left_behind(&["t1"]).await;
        assert!(Kept::read(&tag("b2"), "home-a", &records).is_none());
        assert!(Kept::read(&tag("b1"), "home-b", &records).is_none());
        assert!(Kept::read(&tag("b1"), "home-a", &BTreeMap::new()).is_none());
        let mut broken = records.clone();
        broken.insert("shell".into(), "{\"tag\":\"half".into());
        assert!(Kept::read(&tag("b1"), "home-a", &broken).is_none());
        // Right tag, wrong content: discarded all the same.
        let text = format!("{{\"tag\":\"{}\",\"seq\":\"x\"}}", tag("b1"));
        broken.insert("shell".into(), text);
        assert!(Kept::read(&tag("b1"), "home-a", &broken).is_none());
        // One unreadable thread costs only itself.
        let mut one = records;
        one.insert("thread:t1".into(), "?".into());
        let kept = Kept::read(&tag("b1"), "home-a", &one).unwrap();
        assert!(kept.threads.is_empty());
    }

    #[tokio::test]
    async fn another_home_behind_the_same_address_never_shows_the_kept_one() {
        let records = left_behind(&["t1"]).await;
        let (client, mut end) = page();
        client.restore(Kept::read(&tag("b1"), "home-a", &records).unwrap());
        let _watch = client.watch(&ThreadId::from("t1"));
        end.connection.send_replace(ConnectionState::Connected);
        end.outgoing.send(hello("home-b")).await.unwrap();
        let messages = sent(&mut end).await;
        assert!(messages.contains(&ClientMessage::Subscribe { since: None }));
        assert!(client.list_projects().is_empty());
        assert!(client.list_threads(true).is_empty());
        assert!(client.thread(&ThreadId::from("t1")).is_none());
    }

    #[tokio::test]
    async fn the_last_five_opened_are_kept_and_a_deleted_one_goes() {
        let ids = ["t1", "t2", "t3", "t4", "t5", "t6"];
        let (client, mut end) = page();
        let mut keeper = Keeper::new(tag("b1"), None);
        let mut watches: Vec<_> = ids[..5]
            .iter()
            .map(|id| client.watch(&ThreadId::from(*id)))
            .collect();
        live(&client, &mut end, 7, &ids).await;
        let first = keeper.records(&client, 1).unwrap();
        assert_eq!(first.keep.len(), 6);
        assert!(!first.keep.contains(&"thread:t6".to_owned()));
        assert!(keeper.records(&client, 2).is_none(), "nothing changed");
        // One closes and the sixth opens: it pushes the closed one out.
        drop(watches.remove(0));
        watches.push(client.watch(&ThreadId::from("t6")));
        let thread = Box::new(view("t6", "Six"));
        let snapshot = ServerMessage::ThreadSnapshot { seq: 7, thread };
        end.outgoing.send(snapshot).await.unwrap();
        client.thread_ready(&ThreadId::from("t6")).await;
        let next = keeper.records(&client, 3).unwrap();
        assert!(next.keep.contains(&"thread:t6".to_owned()));
        assert!(!next.keep.contains(&"thread:t1".to_owned()));
        let events = vec![Event::ThreadDeleted {
            thread_id: "t6".into(),
        }];
        let deleted = ServerMessage::Events { seq: 8, events };
        end.outgoing.send(deleted).await.unwrap();
        sent(&mut end).await;
        let last = keeper.records(&client, 4).unwrap();
        assert!(!last.keep.contains(&"thread:t6".to_owned()));
    }

    #[tokio::test]
    async fn nothing_is_written_while_the_link_is_down_and_forgetting_empties_the_client() {
        let (client, mut end) = page();
        let mut keeper = Keeper::new(tag("b1"), None);
        assert!(keeper.records(&client, 1).is_none(), "never connected");
        let _watch = client.watch(&ThreadId::from("t1"));
        live(&client, &mut end, 7, &["t1"]).await;
        end.connection.send_replace(ConnectionState::Reconnecting {
            attempt: 1,
            error: String::new(),
        });
        assert!(keeper.records(&client, 1).is_none());
        client.forget();
        assert!(client.list_projects().is_empty() && client.list_threads(true).is_empty());
        assert!(client.thread(&ThreadId::from("t1")).is_none());
        // Even connected again, there is nothing to write until the host has sent it anew.
        end.connection.send_replace(ConnectionState::Connected);
        assert!(keeper.records(&client, 1).is_none());
    }

    #[test]
    fn settings_keep_their_looks_and_lose_their_secrets() {
        let mut settings = Settings {
            language: "de".into(),
            branch_name_instructions: "private words".into(),
            ..Settings::default()
        };
        settings.webhook = Some(
            serde_json::from_value(
                serde_json::json!({ "url": "https://x.test/", "token": "hush" }),
            )
            .unwrap(),
        );
        let slices = Slices {
            settings: Some(settings),
            ..Slices::default()
        };
        let kept = serde_json::to_string(&looks(&slices)).unwrap();
        assert!(kept.contains("\"de\""));
        assert!(!kept.contains("hush") && !kept.contains("private words"));
    }

    fn german() -> Settings {
        Settings {
            language: "de".into(),
            ..Settings::default()
        }
    }

    #[tokio::test]
    async fn the_look_that_came_with_the_page_is_newer_than_the_kept_one() {
        let (client, _end) = page();
        client.keep(looks(&Slices {
            settings: Some(Settings::default()),
            ..Slices::default()
        }));
        client.open_with(Slices::opening(&german(), true, &[]));
        assert_eq!(client.settings().language, "de");
        // Cut to the look, so nothing may be written from it: it names no revision.
        assert_eq!(client.settings_revision(), 0);
        client.open_with(Slices::opening(&german(), false, &[]));
        assert!(client.slices().settings.is_none());
        assert_eq!(client.settings().language, "de");
    }

    #[tokio::test]
    async fn an_older_host_that_tells_no_look_still_leaves_a_browser_its_own() {
        let (client, _end) = page();
        client.keep_own_settings(Default::default());
        let old = serde_json::json!({ "settings": null, "host": { "home": "h", "mcp_port": 0 } });
        client.keep(serde_json::from_value(old).unwrap());
        assert_eq!(client.settings(), Settings::default());
        client.update_settings(german()).await.unwrap();
        assert_eq!(client.settings(), german());
        assert_eq!(client.default_settings(), Settings::default());
    }

    #[test]
    fn a_page_without_admin_keeps_the_look_it_was_told() {
        let told = Slices::opening(&german(), false, &[]);
        let kept = serde_json::to_string(&looks(&told)).unwrap();
        let kept: Slices = serde_json::from_str(&kept).unwrap();
        assert_eq!((kept.looks, kept.settings), (told.looks, None));
    }
}
