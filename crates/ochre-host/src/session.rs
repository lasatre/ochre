//! One client's conversation with the host: what it subscribed to, how far it has been sent, and
//! what it may call. Sockets pump bytes into [`Session::client_message`] and [`Session::update`]
//! and send what comes out of the channel; tests drive it directly.

use crate::answers::Answers;
use crate::methods::{Ctx, call};
use crate::terminal;
use ochre_core::ThreadId;
use ochre_engine::{EventsSince, Ochre, Update};
use ochre_wire::{
    ClientMessage, PROTOCOL, Push, Reread, Scope, Scopes, ServerMessage, WireError, event_thread,
    is_shell_event, scope_of,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// A terminal's output reaches a client at most this often (the first change after a quiet
/// spell goes at once, so a typed key echoes without delay).
const TERMINAL_TICK: Duration = Duration::from_millis(50);

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Events read from the log per step; a client far behind is caught up a page at a time.
const PAGE: usize = 500;

pub struct Session {
    ctx: Ctx,
    scopes: Scopes,
    out: mpsc::Sender<ServerMessage>,
    /// How far the shell stream has been sent; `None` before `Subscribe`.
    cursor: Option<u64>,
    /// Subscribed threads, each with the seq its history is current to: the thread's events at or
    /// below it are in what was sent, so the stream skips them.
    threads: BTreeMap<ThreadId, u64>,
    dirty_terminals: BTreeSet<(ThreadId, String)>,
    /// What each terminal's client has been sent, so the next frame carries only what changed.
    terminal_sent: HashMap<(ThreadId, String), terminal::Sent>,
    last_flush: Instant,
    /// Input that must reach a terminal in the order it was typed runs one at a time here.
    lane: OnceLock<mpsc::UnboundedSender<Job>>,
    /// What keyed requests were answered.
    answers: Arc<Answers>,
}

impl Session {
    pub fn new(
        ochre: Ochre,
        scopes: Scopes,
        session_id: Option<String>,
        out: mpsc::Sender<ServerMessage>,
    ) -> Self {
        Self {
            ctx: Ctx::new(ochre, scopes.clone(), session_id, out.clone()),
            scopes,
            out,
            cursor: None,
            threads: BTreeMap::new(),
            dirty_terminals: BTreeSet::new(),
            terminal_sent: HashMap::new(),
            last_flush: Instant::now() - TERMINAL_TICK,
            lane: OnceLock::new(),
            answers: Arc::default(),
        }
    }

    /// Shares the answers to keyed requests with the host's other sockets: a client that lost one
    /// asks again on the next.
    pub(crate) fn with_answers(mut self, answers: Arc<Answers>) -> Self {
        self.answers = answers;
        self
    }

    /// The first message of a socket.
    pub fn hello(&self) -> ServerMessage {
        ServerMessage::Hello {
            protocol: PROTOCOL,
            host_id: self.answers.id().to_owned(),
            home_id: self.ctx.ochre.reach().home_id().to_owned(),
            features: [
                "shell-stream",
                "thread-stream",
                "terminal",
                "files",
                "browser-host",
                ochre_wire::request_key::FEATURE,
            ]
            .map(String::from)
            .into_iter()
            .chain([format!(
                "{}{}",
                ochre_wire::VERSION_FEATURE,
                env!("CARGO_PKG_VERSION")
            )])
            .collect(),
            about: Some(self.ctx.ochre.about()),
        }
    }

    async fn send(&self, message: ServerMessage) {
        // A closed channel means the socket is gone; the pump notices and drops the session.
        let _ = self.out.send(message).await;
    }

    pub async fn client_message(&mut self, message: ClientMessage) {
        match message {
            ClientMessage::Subscribe { since } => {
                if !self.scopes.allows(Scope::Read) {
                    return;
                }
                self.subscribe(since).await;
            }
            ClientMessage::SubscribeThread { thread_id, since } => {
                if !self.scopes.allows(Scope::Read) {
                    return;
                }
                self.subscribe_thread(thread_id, since).await;
            }
            ClientMessage::UnsubscribeThread { thread_id } => {
                self.threads.remove(&thread_id);
            }
            ClientMessage::Request {
                id,
                method,
                params,
                key,
            } => self.request(id, method, params, key),
        }
    }

    fn request(&self, id: u64, method: String, params: serde_json::Value, key: Option<String>) {
        let denied = match scope_of(&method) {
            None => Some(WireError::new("unknown-method", method.as_str())),
            Some(scope) if !self.scopes.allows(scope) => Some(WireError::new(
                "forbidden",
                format!("{method} needs the {scope:?} scope"),
            )),
            Some(_) => None,
        };
        // The reverse channel's answers and page events change nothing in the log and arrive in
        // streams: they are not held for the shell stream.
        let changes_state = matches!(scope_of(&method), Some(Scope::Operate | Scope::Admin))
            && !method.starts_with("host_")
            && !method.starts_with("terminal_")
            && method != "run_chat_command";
        // Keys, resizes and scrolls of a terminal run in the order they were sent.
        let ordered = matches!(
            method.as_str(),
            "terminal_write" | "terminal_resize" | "terminal_scroll" | "terminal_scroll_bottom"
        );
        let (mut ctx, out) = (self.ctx.clone(), self.out.clone());
        ctx.request = id;
        let answers = self.answers.clone();
        // Requests run beside the stream, so a slow one blocks nothing.
        let work = async move {
            let run = async {
                match &key {
                    Some(key) => {
                        let work = call(&ctx, &method, params.clone());
                        let session = ctx.session_id.as_deref();
                        answers.once(session, key, &method, &params, work).await
                    }
                    None => call(&ctx, &method, params.clone()).await,
                }
            };
            let message = match denied {
                Some(error) => ServerMessage::err(id, error),
                None => match run.await {
                    Ok(result) => {
                        let message = ServerMessage::ok(id, result);
                        match changes_state {
                            true => match ctx.ochre.head_seq().await {
                                // A client skips events at or below the seq an answer names, so
                                // one that was not sent them all is not told it.
                                Ok(head) if ctx.stream_reached(head).await => message.at(head),
                                _ => message,
                            },
                            false => message,
                        }
                    }
                    Err(error) => ServerMessage::err(id, error),
                },
            };
            let _ = out.send(message).await;
        };
        if ordered {
            let lane = self.lane.get_or_init(|| {
                let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
                tokio::spawn(async move {
                    while let Some(job) = queue.recv().await {
                        job.await;
                    }
                });
                jobs
            });
            let _ = lane.send(Box::pin(work));
        } else {
            tokio::spawn(work);
        }
    }

    async fn subscribe(&mut self, since: Option<u64>) {
        self.cursor = None;
        if let Some(since) = since {
            // A cursor the log still covers resumes; anything else starts over.
            if let Ok(EventsSince::Events { .. }) = self.ctx.ochre.events_since(since, 1).await {
                self.cursor = Some(since);
            }
        }
        if self.cursor.is_none() {
            self.resync().await;
        }
        self.drain().await;
        let seq = self.cursor.unwrap_or_default();
        self.send(ServerMessage::Synchronized { seq }).await;
        self.ctx.synced.send_replace(self.cursor);
    }

    /// A snapshot of the shell, and of each thread the client follows, replacing what it holds.
    async fn resync(&mut self) {
        let followed: Vec<ThreadId> = std::mem::take(&mut self.threads).into_keys().collect();
        let Ok((head, shell)) = self.ctx.ochre.shell_at_head().await else {
            tracing::warn!("could not read the shell for a snapshot");
            return;
        };
        self.cursor = Some(head);
        self.send(ServerMessage::Snapshot { seq: head, shell })
            .await;
        for thread_id in followed {
            self.thread_snapshot(thread_id).await;
        }
    }

    async fn thread_snapshot(&mut self, thread_id: ThreadId) {
        if let Ok(Some((seq, view))) = self.ctx.ochre.thread_at_head(&thread_id).await {
            self.threads.insert(thread_id, seq);
            self.send(ServerMessage::ThreadSnapshot {
                seq,
                thread: Box::new(view),
            })
            .await;
        }
    }

    async fn subscribe_thread(&mut self, thread_id: ThreadId, since: Option<u64>) {
        let Some(cursor) = self.cursor else {
            tracing::warn!(%thread_id, "SubscribeThread before Subscribe is ignored");
            return;
        };
        if let Some(since) = since
            && since <= cursor
            && self.replay_thread(&thread_id, since, cursor).await
        {
            self.threads.insert(thread_id, cursor);
            return;
        }
        self.thread_snapshot(thread_id).await;
    }

    /// Sends the thread's events in `(since, upto]`; false when the log no longer holds them.
    async fn replay_thread(&self, thread_id: &ThreadId, since: u64, upto: u64) -> bool {
        let mut at = since;
        let mut events = Vec::new();
        while at < upto {
            match self.ctx.ochre.events_since(at, PAGE).await {
                Ok(EventsSince::Events { events: page, .. }) if !page.is_empty() => {
                    for (seq, event) in page {
                        if seq > upto {
                            at = upto;
                            break;
                        }
                        at = seq;
                        // The shell stream carries the shell events; a client that resumed both
                        // would see them twice.
                        if event_thread(&event) == Some(thread_id) && !is_shell_event(&event) {
                            events.push(event);
                        }
                    }
                }
                _ => return false,
            }
        }
        if !events.is_empty() {
            self.send(ServerMessage::ThreadEvents {
                thread_id: thread_id.clone(),
                seq: upto,
                events,
            })
            .await;
        }
        true
    }

    /// Sends the committed events after the cursor that the client subscribed to, a page at a
    /// time, and the summaries of the threads they touched.
    pub async fn drain(&mut self) {
        while let Some(cursor) = self.cursor {
            let page = match self.ctx.ochre.events_since(cursor, PAGE).await {
                Ok(EventsSince::Events { events, .. }) => events,
                Ok(EventsSince::Gone { .. }) | Err(_) => {
                    self.resync().await;
                    continue;
                }
            };
            let Some(last) = page.last().map(|(seq, _)| *seq) else {
                return;
            };
            let mut events = Vec::new();
            let mut touched = BTreeSet::new();
            for (seq, event) in page {
                if let Some(thread_id) = event_thread(&event) {
                    touched.insert(thread_id.clone());
                    if matches!(event, ochre_core::Event::ThreadDeleted { .. }) {
                        self.threads.remove(thread_id);
                    } else if !is_shell_event(&event)
                        && !self
                            .threads
                            .get(thread_id)
                            .is_some_and(|floor| seq > *floor)
                    {
                        continue;
                    }
                }
                events.push(event);
            }
            self.cursor = Some(last);
            if !events.is_empty() {
                self.send(ServerMessage::Events { seq: last, events }).await;
            }
            let ids: Vec<_> = touched.into_iter().collect();
            let summaries = self.ctx.ochre.thread_summaries(&ids);
            if !summaries.is_empty() {
                self.send(ServerMessage::ThreadSummaries { summaries })
                    .await;
            }
            self.ctx.synced.send_replace(self.cursor);
        }
    }

    /// What the engine just announced, for this client if it asked for it.
    pub async fn update(&mut self, update: Update) {
        match update {
            Update::Committed(_) => self.drain().await,
            Update::TextDelta {
                thread_id,
                turn_id,
                item_id,
                text,
            } => {
                if self.threads.contains_key(&thread_id) {
                    let push = Push::TextDelta {
                        thread_id,
                        turn_id,
                        item_id,
                        text,
                    };
                    self.send(ServerMessage::Push { push }).await;
                }
            }
            Update::OutputDelta {
                thread_id,
                turn_id,
                item_id,
                text,
            } => {
                if self.threads.contains_key(&thread_id) {
                    let push = Push::OutputDelta {
                        thread_id,
                        turn_id,
                        item_id,
                        text,
                    };
                    self.send(ServerMessage::Push { push }).await;
                }
            }
            Update::Terminal {
                thread_id,
                terminal_id,
            } => {
                let key = (thread_id, terminal_id);
                let following = self
                    .ctx
                    .following
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&key.0);
                let attached = {
                    let mut set = self.ctx.attached.lock().unwrap_or_else(|e| e.into_inner());
                    if following {
                        set.insert(key.clone());
                    }
                    set.contains(&key)
                };
                if attached {
                    self.dirty_terminals.insert(key);
                    // The first change after a quiet spell goes now; a busy shell is one frame
                    // per tick.
                    if self.last_flush.elapsed() >= TERMINAL_TICK {
                        self.flush_terminals().await;
                    }
                }
            }
            Update::Catalog => self.reread(Reread::Catalog).await,
            Update::Cleanup => self.reread(Reread::Cleanup).await,
            Update::ScheduledTasks => self.reread(Reread::ScheduledTasks).await,
            Update::Workflows => self.reread(Reread::Workflows).await,
            Update::AcpAuth(key) => {
                let terminal = (
                    ThreadId::from(ochre_wire::AUTH_THREAD_ID),
                    format!("auth:{key}"),
                );
                let attached = self
                    .ctx
                    .attached
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&terminal);
                if attached {
                    self.dirty_terminals.insert(terminal);
                }
                self.reread(Reread::AcpAuth(key)).await
            }
            Update::Antigravity => self.reread(Reread::Antigravity).await,
            Update::UsageLimits => self.reread(Reread::UsageLimits).await,
            Update::Themes => self.reread(Reread::Themes).await,
            Update::Keybindings => self.reread(Reread::Keybindings).await,
            Update::Settings => self.reread(Reread::Settings).await,
            Update::PromptSuggestion(thread_id) => {
                if self.threads.contains_key(&thread_id) {
                    let push = Push::PromptSuggestion { thread_id };
                    self.send(ServerMessage::Push { push }).await;
                }
            }
            // The window's own: links wait for it, not for a remote client. Reachability is
            // the owner's to see and change, not a paired session's.
            Update::PromptLink => self.owner_push(Push::PromptLink).await,
            Update::Reach => self.owner_push(Push::Reach).await,
        }
    }

    /// A push only the owner (no paired session) is told.
    async fn owner_push(&self, push: Push) {
        if self.ctx.session_id.is_none() {
            self.send(ServerMessage::Push { push }).await;
        }
    }

    async fn reread(&self, topic: Reread) {
        if self.scopes.allows(Scope::Read) {
            self.send(ServerMessage::Push {
                push: Push::Reread { topic },
            })
            .await;
        }
    }

    /// The updates channel overflowed: events come from the log, so only the terminals are
    /// unsure what they missed.
    pub async fn lagged(&mut self) {
        let attached = self
            .ctx
            .attached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.dirty_terminals.extend(attached);
        self.drain().await;
    }

    pub fn has_dirty_terminals(&self) -> bool {
        !self.dirty_terminals.is_empty()
    }

    /// Resolves when a request asked for a terminal's screen (an open, an attach, a scroll, a
    /// resize): the pump then calls [`Self::flush_terminals`] at once.
    pub async fn terminals_requested(&self) {
        self.ctx.requested.wake.notified().await;
    }

    /// Sends what changed on every terminal that changed since the last call: whole screens for
    /// the ones a request asked about, the changed rows for the rest. The pump calls it a few
    /// times a second, so a busy shell is one frame per tick.
    pub async fn flush_terminals(&mut self) {
        self.last_flush = Instant::now();
        let asked = std::mem::take(
            &mut *self
                .ctx
                .requested
                .keys
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for key in asked {
            self.terminal_sent.remove(&key);
            self.dirty_terminals.insert(key);
        }
        for key in std::mem::take(&mut self.dirty_terminals) {
            let Some(term) = crate::methods::terminal_of(&self.ctx, &key.0, &key.1) else {
                self.terminal_sent.remove(&key);
                continue;
            };
            let full = terminal::frame(&key.0, &key.1, &term);
            let Some(frame) = terminal::delta(full, self.terminal_sent.entry(key).or_default())
            else {
                continue;
            };
            self.send(ServerMessage::Push {
                push: Push::Terminal {
                    frame: Box::new(frame),
                },
            })
            .await;
        }
    }
}
