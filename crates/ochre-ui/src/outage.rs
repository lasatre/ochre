//! What a page does while its host is out of reach (7.4 W12). A desktop window sits beside its
//! host or takes the home over, so none of this applies to it ([`AppState::page`]).
//!
//! A message sent during a short break waits for the connection and leaves once. T3 waits 15
//! seconds for the next session (`UNSENT_MESSAGE_WAIT`) and its composer refuses a send while the
//! machine is known to be away; the same line is drawn here: a send waits while the link has been
//! down for less than [`WAIT`], for at most [`WAIT`], and otherwise the text stays in the
//! composer and the person is told. A message that left before the break is asked again under its
//! request key (ADR-033). Nothing else waits: every other change is refused while the host is away.

use std::future::Future;
use std::sync::mpsc::Sender;
use std::time::Duration;

use ochre_client::{Client, ClientError, ConnectionState};
use ochre_core::time::Instant;
use ochre_core::{ItemKind, Millis, ThreadId};
use ochre_i18n::t;
use ochre_wire::source_control::Cta;

use crate::app::{AppState, Incoming};
use crate::attachments::Pending;
use crate::composer::Pane;
use crate::page_platform::Browser;

/// A break shorter than this is not worth a band (T3 delays its status the same way).
const QUIET: Duration = Duration::from_millis(600);

/// How long a message waits for the connection (T3's `UNSENT_MESSAGE_WAIT`).
pub(crate) const WAIT: Duration = Duration::from_secs(15);

/// A page's picture of its link.
#[derive(Default)]
pub(crate) struct Outage {
    /// When the link went down, or the page started without one; `None` while it is up.
    since: Option<Instant>,
    /// When what is on screen was last the host's (Unix milliseconds).
    pub(crate) current_at: Option<Millis>,
    /// Messages that wait for the connection, or for the host's answer.
    messages: Vec<Message>,
    next: u64,
    /// The host's present state has arrived once. What a page starts from is an earlier visit's,
    /// so what happened in between is no news to announce.
    pub(crate) caught_up: bool,
    /// The band is up.
    shown: bool,
}

/// A message from the moment the person sent it until the host has it.
struct Message {
    id: u64,
    /// The draft it came from (`AppState::draft_key`).
    key: String,
    pane: Pane,
    typed: String,
    pending: Vec<Pending>,
    /// It still waits for a connection.
    waiting: bool,
}

/// How a message ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Sent,
    /// It never reached the host.
    NotSent,
    /// It left, no answer came, and the host could not be asked what became of it.
    Unknown,
    /// The host refused it.
    Refused(String),
}

/// What the send's task holds: when to go, and whom to tell.
pub(crate) struct Ticket {
    id: u64,
    client: Client,
    sender: Sender<Incoming>,
    wake: rune::Waker,
}

impl Ticket {
    fn tell(&self, message: Incoming) {
        if self.sender.send(message).is_ok() {
            (self.wake)();
        }
    }

    /// Waits for the connection; true when the message may leave now.
    pub(crate) async fn leaves(&self) -> bool {
        let up = connected_within(&self.client, WAIT).await;
        if up {
            self.tell(Incoming::MessageLeft(self.id));
        }
        up
    }

    pub(crate) fn done(self, delivery: Delivery) {
        self.tell(Incoming::MessageDone(self.id, delivery));
    }
}

/// Whether the link is up within `limit`. A link that waits for the person says no at once.
async fn connected_within(client: &Client, limit: Duration) -> bool {
    let mut link = client.watch_connection();
    let up = async {
        loop {
            let state = link.borrow_and_update().clone();
            if state.is_connected() || state.is_final() {
                return state.is_connected();
            }
            if link.changed().await.is_err() {
                return false;
            }
        }
    };
    tokio::select! {
        up = up => up,
        () = crate::sleep::sleep(limit) => false,
    }
}

/// How many messages of the thread say exactly `text`.
fn sent_before(thread: &ochre_wire::ThreadView, text: &str) -> usize {
    thread
        .items
        .iter()
        .filter(|item| matches!(&item.kind, ItemKind::UserMessage { text: said } if said == text))
        .count()
}

/// `sent` in front of what was typed since (T3's `putAhead`).
fn ahead(sent: &str, since: &str) -> String {
    if since.trim().is_empty() || since == sent {
        sent.to_owned()
    } else if sent.trim().is_empty() {
        since.to_owned()
    } else {
        format!("{}\n\n{since}", sent.trim_end())
    }
}

impl AppState {
    /// The browser, when this window is a page in one.
    pub(crate) fn page(&self) -> Option<&dyn Browser> {
        self.platform.browser()
    }

    /// A page whose host does not answer now.
    pub(crate) fn offline(&self) -> bool {
        self.page().is_some() && !self.client.connection().is_connected()
    }

    /// The connection changed, or the page starts.
    pub(crate) fn follow_link(&mut self) {
        if self.page().is_none() {
            return;
        }
        if self.client.connection().is_connected() {
            self.outage.since = None;
            self.retry_file_drafts();
        } else if self.outage.since.is_none() {
            self.outage.since = Some(Instant::now());
            self.outage.current_at = match self.outage.current_at.take() {
                Some(_) => Some(crate::view::now_millis()),
                None => self.client.kept_at(),
            };
        }
    }

    /// The host's lists arrived over a live link: from here on they are current.
    pub(crate) fn link_is_current(&mut self) {
        if self.page().is_none() || !self.client.connection().is_connected() {
            return;
        }
        self.outage.current_at = Some(crate::view::now_millis());
        if !std::mem::replace(&mut self.outage.caught_up, true) {
            self.notify_baseline();
        }
    }

    /// Whether the page says that its host is away: not for a break nobody would notice.
    pub(crate) fn outage_shows(&self) -> bool {
        self.outage.since.is_some_and(|at| at.elapsed() >= QUIET)
    }

    /// Wakes the window when the band is due; true when it comes or goes.
    pub(crate) fn outage_tick(&mut self, tx: &mut rune::Tx) -> bool {
        if let Some(rest) = self
            .outage
            .since
            .and_then(|at| QUIET.checked_sub(at.elapsed()))
        {
            tx.wake_after(rest + Duration::from_millis(20));
        }
        let shows = self.outage_shows();
        std::mem::replace(&mut self.outage.shown, shows) != shows
    }

    /// Whether a message waits for the connection.
    pub(crate) fn message_waits(&self) -> bool {
        self.outage.messages.iter().any(|m| m.waiting)
    }

    /// Refuses a change while the host is away, and says so.
    pub(crate) fn refuse_offline(&mut self) -> bool {
        let refused = self.offline();
        let title = t!("You are offline");
        if refused && !self.toasts.iter().any(|toast| toast.title == title) {
            self.toast(
                title,
                Some(t!(
                    "Reconnecting to the environment. Try again once it is connected."
                )),
                true,
                Cta::None,
            );
        }
        refused
    }

    /// Whether a send must be refused now, its text left where it is: the host has been away for
    /// longer than a message waits, or will not be back by itself. `waits` is false for what
    /// cannot wait at all.
    pub(crate) fn refuse_send(&mut self, waits: bool) -> bool {
        if !self.offline() {
            return false;
        }
        let short = self.outage.since.is_none_or(|at| at.elapsed() < WAIT);
        if waits && short && !self.client.connection().is_final() {
            return false;
        }
        self.say_not_sent();
        true
    }

    fn say_not_sent(&mut self) {
        self.toast(
            t!("Not connected: message not sent"),
            Some(t!(
                "Reconnecting to the environment. Try again once it is connected."
            )),
            true,
            Cta::None,
        );
    }

    /// Holds the subject composer's message until the host has it. `None` outside a page.
    pub(crate) fn hold_message(&mut self, typed: &str, pending: &[Pending]) -> Option<Ticket> {
        self.page()?;
        let key = self.draft_key()?;
        self.outage.next += 1;
        let id = self.outage.next;
        let waiting = !self.client.connection().is_connected();
        if waiting {
            // A page closed while the message waits finds it in its draft again.
            let whole = crate::attachments::message_with(typed, pending);
            self.memory.hold_unsent(id, &key, &whole);
        }
        self.outage.messages.push(Message {
            id,
            key,
            pane: self.subject_pane(),
            typed: typed.to_owned(),
            pending: pending.to_vec(),
            waiting,
        });
        Some(Ticket {
            id,
            client: self.client.clone(),
            sender: self.sender.clone(),
            wake: self.wake.clone(),
        })
    }

    /// Sends a message to a thread. In a page it waits out a short break, and one the host never
    /// got returns to its composer; `ticket` came from [`Self::hold_message`].
    pub(crate) fn deliver(
        &mut self,
        ticket: Option<Ticket>,
        thread: ThreadId,
        prompt: String,
        send: impl Future<Output = Result<(), ClientError>> + Send + 'static,
    ) {
        let Some(ticket) = ticket else {
            return self.spawn_unit(async move {
                send.await.map_err(|e| crate::client_calls::engine_text(&e))
            });
        };
        let before = self
            .client
            .thread(&thread)
            .map_or(0, |view| sent_before(&view, &prompt));
        self.spawn(async move {
            if !ticket.leaves().await {
                return ticket.done(Delivery::NotSent);
            }
            let delivery = match send.await {
                Ok(()) => Delivery::Sent,
                Err(ClientError::Closed) => {
                    // It left, and the host that got it is gone (or was away too long to ask
                    // again). The thread says whether it arrived.
                    let client = &ticket.client;
                    match connected_within(client, 4 * WAIT).await {
                        true => match client.read_thread(&thread).await {
                            Ok(Some(view)) if sent_before(&view, &prompt) > before => {
                                Delivery::Sent
                            }
                            Ok(_) => Delivery::NotSent,
                            Err(_) => Delivery::Unknown,
                        },
                        false => Delivery::Unknown,
                    }
                }
                Err(error) => Delivery::Refused(crate::client_calls::engine_text(&error)),
            };
            ticket.done(delivery);
        });
    }

    /// The message left: only from here on the host may have it, so a page closed now does not
    /// offer its text again.
    pub(crate) fn message_left(&mut self, id: u64) {
        self.memory.drop_unsent(id);
        if let Some(message) = self.outage.messages.iter_mut().find(|m| m.id == id) {
            message.waiting = false;
        }
    }

    pub(crate) fn message_done(&mut self, id: u64, delivery: Delivery) {
        self.memory.drop_unsent(id);
        let Some(at) = self.outage.messages.iter().position(|m| m.id == id) else {
            return;
        };
        let message = self.outage.messages.remove(at);
        match delivery {
            Delivery::Sent => return,
            Delivery::NotSent => self.say_not_sent(),
            Delivery::Unknown => self.toast(
                t!("The message may not have been sent"),
                Some(t!(
                    "The connection was lost before Ochre confirmed it. Check the thread before you send it again."
                )),
                true,
                Cta::None,
            ),
            Delivery::Refused(error) => {
                let pane = message.pane.clone();
                self.as_pane(&pane, |state| state.say(error));
            }
        }
        self.give_back(message);
    }

    /// Puts an unsent message in front of what its composer holds now, or of its draft when the
    /// person has moved on.
    fn give_back(&mut self, message: Message) {
        let pane = message.pane.clone();
        self.as_pane(&pane, |state| {
            if state.draft_key().as_ref() != Some(&message.key) {
                let mut kept = crate::composer::ComposerState::default();
                kept.fill(&state.memory.draft(&message.key));
                let since = crate::commands::serialize(&kept.edit);
                crate::commands::restore(&mut kept.edit, &ahead(&message.typed, &since));
                kept.pending.splice(0..0, message.pending);
                state.memory.set_draft(&message.key, &kept.draft_text());
                return;
            }
            let since = crate::commands::serialize(&state.cs().edit);
            let composer = state.cs_mut();
            crate::commands::restore(&mut composer.edit, &ahead(&message.typed, &since));
            composer.pending.splice(0..0, message.pending);
            state.composer_changed();
        });
    }

    /// Whether the host refused this browser: its session ended.
    pub(crate) fn signed_out(&self) -> bool {
        self.page().is_some() && matches!(self.client.connection(), ConnectionState::Refused(_))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::page_platform::MemoryFiles;
    use crate::platform::{Capabilities, StubPlatform};
    use ochre_client::{Link, LinkEnd};
    use ochre_wire::{ClientMessage, PROTOCOL, ServerMessage, WireError, request_key};
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Nothing;

    impl Browser for Nothing {
        fn sound(&self, _: crate::Cue) {}
        fn toast(&self, _: crate::notify_ui::SystemToast, _: crate::notify_ui::Activation) {}
        fn badge(&self, _: usize) {}
        fn allow_toasts(&self) {}
        fn reload(&self) {}
        fn sign_out(&self) {}
        fn has_no_network(&self) -> bool {
            false
        }
        fn has_webgl(&self) -> bool {
            true
        }
        fn icon(&self, _: &str) {}
        fn theme_color(&self, _: &str) {}
    }

    struct Page {
        rt: tokio::runtime::Runtime,
        state: AppState,
        end: LinkEnd,
        files: Arc<MemoryFiles>,
    }

    fn thread(items: serde_json::Value) -> ochre_wire::ThreadView {
        serde_json::from_value(serde_json::json!({
            "id": "t1", "project_id": "p1", "title": "One", "created_at": 1, "updated_at": 1,
            "provider": "claude-code", "permission_mode": "supervised", "archived": false,
            "activity": "idle", "pending_requests": 0, "pending_questions": 0,
            "turns": [], "items": items, "requests": []
        }))
        .unwrap()
    }

    impl Page {
        /// A page with one thread open, live with its host.
        fn new() -> Self {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let (link, end) = Link::pair_at(ConnectionState::Connecting);
            let client = Client::over(link, rt.handle());
            let files = Arc::new(MemoryFiles::new([], || {}));
            let handle = rt.handle().clone();
            let platform = StubPlatform::new(PathBuf::from("/page"), move |task| {
                handle.spawn(task);
            })
            .with_capabilities(Capabilities::BROWSER)
            .with_files(files.clone())
            .with_browser(Nothing);
            let mut state = AppState::new(client, Arc::new(platform));
            state.setup(Arc::new(|| {}));
            let mut page = Self {
                rt,
                state,
                end,
                files,
            };
            page.hello("owner-1");
            let shell = ochre_wire::ShellState {
                projects: vec![],
                threads: vec![thread(serde_json::json!([])).summary],
            };
            page.say(ServerMessage::Snapshot { seq: 1, shell });
            page.say(ServerMessage::Synchronized { seq: 1 });
            page.rt.block_on(page.state.client.synced());
            page.state.selected = Some(ThreadId::from("t1"));
            page.state.sync_thread_watch();
            page.say(ServerMessage::ThreadSnapshot {
                seq: 1,
                thread: Box::new(thread(serde_json::json!([]))),
            });
            let client = page.state.client.clone();
            page.rt
                .block_on(async move { client.thread_ready(&ThreadId::from("t1")).await });
            page.poll();
            page.take("bootstrap");
            page
        }

        fn say(&mut self, message: ServerMessage) {
            self.rt.block_on(self.end.outgoing.send(message)).unwrap();
        }

        fn hello(&mut self, host_id: &str) {
            self.end.connection.send_replace(ConnectionState::Connected);
            self.say(ServerMessage::Hello {
                protocol: PROTOCOL,
                host_id: host_id.into(),
                home_id: "home".into(),
                features: vec![request_key::FEATURE.into()],
            });
        }

        fn drop_link(&mut self) {
            self.end
                .connection
                .send_replace(ConnectionState::Reconnecting {
                    attempt: 1,
                    error: "gone".into(),
                });
            self.poll();
        }

        fn poll(&mut self) {
            std::thread::sleep(Duration::from_millis(60));
            let _ = self.state.poll(1.0, &mut rune::Tx::default());
        }

        /// The requests for `method` that reached the host's end so far: id and key.
        fn take(&mut self, method: &str) -> Vec<(u64, Option<String>)> {
            std::thread::sleep(Duration::from_millis(60));
            let mut found = Vec::new();
            while let Ok(message) = self.end.incoming.try_recv() {
                if let ClientMessage::Request {
                    id, method: m, key, ..
                } = message
                    && m == method
                {
                    found.push((id, key));
                }
            }
            found
        }

        fn send(&mut self, text: &str) {
            self.state.cs_mut().edit.replace_text(text);
            self.state.send_composer();
        }

        fn draft(&self) -> String {
            self.state.cs().edit.text.clone()
        }

        fn toasts(&self) -> Vec<String> {
            self.state.toasts.iter().map(|t| t.title.clone()).collect()
        }

        fn answer(&mut self, id: u64) {
            self.say(ServerMessage::ok(
                id,
                serde_json::json!({ "turn_id": "u1" }),
            ));
            self.poll();
        }
    }

    #[test]
    fn a_thread_whose_history_does_not_come_says_so_and_can_be_asked_for_again() {
        let mut page = Page::new();
        let mut summary = thread(serde_json::json!([])).summary;
        summary.thread.id = ThreadId::from("t2");
        summary.has_user_message = true;
        let shell = ochre_wire::ShellState {
            projects: vec![],
            threads: vec![summary.clone()],
        };
        page.say(ServerMessage::Snapshot { seq: 2, shell });
        page.poll();
        let id = ThreadId::from("t2");
        page.state.selected = Some(id.clone());
        page.state.refresh();
        page.take("bootstrap");
        let Page {
            rt, state, mut end, ..
        } = page;
        let env = rune::Env::new(false, 1.0);
        let mut ui = rune::Runtime::new(state, crate::view::view, (1000.0, 700.0), env);
        let shows = |ui: &mut rune::Runtime<AppState>, clock: f64, key: &str| {
            ui.update(|state, tx| {
                state.poll(clock, tx);
            });
            for _ in 0..30 {
                ui.frame(1.0 / 60.0);
            }
            assert!(ui.presented(key).is_some(), "{key} at {clock}");
        };
        shows(&mut ui, 1.0, "thread-loading");
        let window = format!("{:?}", ui.elements());
        assert!(!window.contains("No active thread"), "{window}");
        shows(&mut ui, 10.0, "thread-loading");
        shows(&mut ui, 11.5, "thread-load-failed");
        let ([x, y, w, h], _) = ui.presented("thread-load-retry").unwrap();
        ui.pointer_down(x + w / 2.0, y + h / 2.0);
        ui.pointer_up(x + w / 2.0, y + h / 2.0);
        shows(&mut ui, 12.0, "thread-loading");
        let mut asked = 0;
        while let Ok(message) = end.incoming.try_recv() {
            let again = ClientMessage::SubscribeThread {
                thread_id: id.clone(),
                since: None,
            };
            asked += usize::from(message == again);
        }
        assert_eq!(asked, 1);
        // A history that lacks what the lists know of is no empty thread either.
        let short = ochre_wire::ThreadView {
            summary,
            turns: vec![],
            items: vec![],
            requests: vec![],
        };
        rt.block_on(end.outgoing.send(ServerMessage::ThreadSnapshot {
            seq: 2,
            thread: Box::new(short),
        }))
        .unwrap();
        std::thread::sleep(Duration::from_millis(60));
        shows(&mut ui, 13.0, "thread-loading");
    }

    #[test]
    fn a_message_sent_during_a_short_break_waits_and_leaves_once() {
        let mut page = Page::new();
        page.drop_link();
        page.send("hold on");
        assert_eq!(page.draft(), "", "the composer is free again");
        assert!(page.state.message_waits());
        assert!(
            page.take("send").is_empty(),
            "nothing leaves without a link"
        );
        let kept = page.files.all();
        assert!(
            kept.iter()
                .any(|(_, bytes)| String::from_utf8_lossy(bytes).contains("hold on")),
            "a page closed now would find it again"
        );
        page.hello("owner-1");
        page.poll();
        let sent = page.take("send");
        assert_eq!(sent.len(), 1);
        page.answer(sent[0].0);
        assert!(!page.state.message_waits() && page.toasts().is_empty());
        assert!(page.take("send").is_empty());
        assert_eq!(page.draft(), "");
        let left = page.files.all();
        assert!(
            !left
                .iter()
                .any(|(_, bytes)| String::from_utf8_lossy(bytes).contains("hold on"))
        );
    }

    #[test]
    fn a_message_cut_off_on_its_way_is_asked_again_under_its_key() {
        let mut page = Page::new();
        page.send("on its way");
        let first = page.take("send");
        page.say(ServerMessage::err(
            first[0].0,
            WireError::new(ochre_wire::INTERRUPTED, "gone"),
        ));
        page.drop_link();
        page.hello("owner-1");
        page.poll();
        let again = page.take("send");
        assert_eq!(again, first, "the same request, so the host does it once");
        assert!(first[0].1.is_some());
        page.answer(again[0].0);
        assert!(page.toasts().is_empty() && page.draft().is_empty());
    }

    #[test]
    fn after_a_longer_break_the_text_stays_and_the_person_is_told() {
        let mut page = Page::new();
        page.drop_link();
        page.state.outage.since = Some(Instant::now() - WAIT);
        page.send("too late");
        assert_eq!(page.draft(), "too late");
        assert_eq!(page.toasts(), ["Not connected: message not sent"]);
        page.hello("owner-1");
        page.poll();
        assert!(page.take("send").is_empty(), "it is the person's to send");
    }

    #[test]
    fn a_message_that_waited_in_vain_returns_ahead_of_what_was_typed_since() {
        let mut page = Page::new();
        page.drop_link();
        page.send("first");
        page.state.cs_mut().edit.replace_text("second");
        let id = page.state.outage.next;
        page.state.message_done(id, Delivery::NotSent);
        assert_eq!(page.draft(), "first\n\nsecond");
        assert_eq!(page.toasts(), ["Not connected: message not sent"]);
        // Moved on to another thread: it returns to its own draft.
        page.state.cs_mut().edit.replace_text("");
        page.send("third");
        let id = page.state.outage.next;
        page.state.selected = Some(ThreadId::from("t2"));
        page.state.message_done(id, Delivery::NotSent);
        assert_eq!(page.state.memory.draft("t1"), "third");
        assert_eq!(page.draft(), "");
    }

    #[test]
    fn a_new_owner_is_asked_what_became_of_a_message_it_does_not_remember() {
        for arrived in [true, false] {
            let mut page = Page::new();
            page.send("did it land");
            let first = page.take("send");
            page.say(ServerMessage::err(
                first[0].0,
                WireError::new(ochre_wire::INTERRUPTED, "gone"),
            ));
            page.drop_link();
            page.hello("owner-2");
            page.poll();
            let asked = page.take("read_thread");
            assert_eq!(asked.len(), 1, "asked, never sent again");
            let items = match arrived {
                true => serde_json::json!([{
                    "id": "i1", "thread_id": "t1", "turn_id": "u1", "created_at": 2,
                    "updated_at": 2,
                    "kind": { "type": "user-message", "text": "did it land" }
                }]),
                false => serde_json::json!([]),
            };
            let view = serde_json::to_value(thread(items)).unwrap();
            page.say(ServerMessage::ok(asked[0].0, view));
            page.poll();
            assert_eq!(page.draft().is_empty(), arrived);
            assert_eq!(page.toasts().is_empty(), arrived);
        }
    }

    #[test]
    fn a_new_thread_that_never_left_is_a_draft_again() {
        let mut page = Page::new();
        page.state.selected = None;
        page.state.draft_project = Some(ochre_core::ProjectId::from("p1"));
        page.drop_link();
        page.send("start here");
        assert!(page.state.launching && page.draft().is_empty());
        // The link will not come back by itself, so waiting is over at once.
        page.end
            .connection
            .send_replace(ConnectionState::Refused("gone".into()));
        page.poll();
        assert!(!page.state.launching);
        assert_eq!(page.draft(), "start here");
        assert_eq!(page.toasts(), ["Not connected: message not sent"]);
    }

    #[test]
    fn a_page_that_closed_while_a_message_waited_finds_it_in_its_draft() {
        let mut page = Page::new();
        page.drop_link();
        page.send("unfinished business");
        let platform = page.state.platform.clone();
        let memory = crate::composer_memory::ComposerMemory::open(platform);
        assert_eq!(memory.draft("t1"), "unfinished business");
    }

    #[test]
    fn a_file_typed_in_during_a_break_saves_afterwards() {
        let mut page = Page::new();
        page.state.projects = serde_json::from_value(serde_json::json!([
            { "id": "p1", "name": "One", "root": "/one", "created_at": 1 }
        ]))
        .unwrap();
        page.state.open_file("a.txt", None);
        let read = page.take("workspace_read");
        page.say(ServerMessage::ok(
            read[0].0,
            serde_json::json!({
                "relative_path": "a.txt", "contents": "read", "byte_length": 4, "truncated": false
            }),
        ));
        page.poll();
        page.drop_link();
        let view = page.state.files.views.get_mut("a.txt").unwrap();
        view.show("mine".into());
        page.state.file_edited("a.txt");
        for _ in 0..15 {
            page.poll();
        }
        // What the transport answers while there is no connection.
        let write = page.take("workspace_write");
        page.say(ServerMessage::err(
            write[0].0,
            WireError::new(ochre_wire::DISCONNECTED, "gone"),
        ));
        page.poll();
        assert!(page.take("workspace_write").is_empty());
        page.hello("owner-1");
        page.poll();
        assert_eq!(page.take("workspace_write").len(), 1);
    }

    #[test]
    fn other_changes_are_refused_while_the_host_is_away() {
        let mut page = Page::new();
        page.drop_link();
        page.state.shelve(
            ThreadId::from("t1"),
            ochre_wire::threads::ShelfAction::Settle,
        );
        assert_eq!(page.toasts(), ["You are offline"]);
        page.hello("owner-1");
        page.poll();
        assert!(page.take("thread_shelve").is_empty());
        page.state.shelve(
            ThreadId::from("t1"),
            ochre_wire::threads::ShelfAction::Settle,
        );
        assert_eq!(page.take("thread_shelve").len(), 1);
    }
}
