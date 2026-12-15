use crate::link::Link;
use crate::update::ClientUpdate;
use ochre_core::{Project, Request, ThreadId};
use ochre_wire::{
    ClientMessage, Method, Push, Replica, ServerMessage, ThreadSummary, ThreadView, WireError,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// Updates kept for a listener that reads slowly; one that falls further behind is lagged and
/// should read everything again.
const FEED: usize = 1024;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ClientError {
    /// The host answered with an error.
    #[error("{}: {}", .0.code, .0.message)]
    Wire(WireError),
    /// The link is gone, before or while the call was waiting.
    #[error("the connection is closed")]
    Closed,
    #[error("the host did not answer in time")]
    Timeout,
    /// The answer did not have the shape the method promises.
    #[error("unreadable answer: {0}")]
    Decode(String),
}

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, WireError>>>>;

struct Inner {
    outgoing: mpsc::UnboundedSender<ClientMessage>,
    next_id: AtomicU64,
    pending: Pending,
    updates: broadcast::Sender<ClientUpdate>,
    hello: watch::Sender<Option<Arc<ServerMessage>>>,
    synced: watch::Sender<bool>,
    replica: Mutex<Replica>,
    /// How many holders watch each thread.
    watches: Mutex<HashMap<ThreadId, usize>>,
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "no timers in the browser build")
    )]
    timeout: Option<Duration>,
}

/// A handle on one link; cloning is cheap and every clone shares the link and its replica.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    /// Runs the link's reader on `runtime` and starts the shell stream: the replica fills with
    /// projects and thread summaries (see [`Self::synced`]).
    pub fn over(link: Link, runtime: &tokio::runtime::Handle) -> Self {
        Self::over_with(link, runtime, None)
    }

    /// [`Self::over`], where a call that gets no answer in `timeout` fails with
    /// [`ClientError::Timeout`]. Ignored in the browser build, which has no timers here.
    pub fn over_with(
        link: Link,
        runtime: &tokio::runtime::Handle,
        timeout: Option<Duration>,
    ) -> Self {
        let inner = Arc::new(Inner {
            outgoing: link.outgoing,
            next_id: AtomicU64::new(1),
            pending: Mutex::default(),
            updates: broadcast::channel(FEED).0,
            hello: watch::channel(None).0,
            synced: watch::channel(false).0,
            replica: Mutex::default(),
            watches: Mutex::default(),
            timeout,
        });
        let reader = inner.clone();
        let mut incoming = link.incoming;
        runtime.spawn(async move {
            while let Some(message) = incoming.recv().await {
                reader.take_in(message);
            }
            // The link ended: every call still waiting finds its sender dropped.
            reader
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            reader.hello.send_replace(None);
        });
        let client = Self { inner };
        let _ = client.send(ClientMessage::Subscribe { since: None });
        client
    }

    /// What changed besides answers, after the replica took it in. A listener that subscribes
    /// later misses what came before; read the replica for the state.
    pub fn listen(&self) -> broadcast::Receiver<ClientUpdate> {
        self.inner.updates.subscribe()
    }

    /// The host's [`ServerMessage::Hello`], once it has arrived (it is the first message of a
    /// link, so no listener can be early enough to see it). `None` if the link ends first.
    pub async fn hello(&self) -> Option<Arc<ServerMessage>> {
        let mut seen = self.inner.hello.subscribe();
        let hello = seen.wait_for(Option::is_some).await.ok()?;
        hello.clone()
    }

    /// Resolves once the replica holds the host's shell.
    pub async fn synced(&self) {
        let mut seen = self.inner.synced.subscribe();
        let _ = seen.wait_for(|synced| *synced).await;
    }

    /// Sends a stream message (`subscribe`, `subscribe-thread`, ...).
    pub fn send(&self, message: ClientMessage) -> Result<(), ClientError> {
        self.inner
            .outgoing
            .send(message)
            .map_err(|_| ClientError::Closed)
    }

    /// One typed request and its answer. When the method changed state, the replica already
    /// holds what it changed by the time this returns.
    pub async fn call<M: Method>(&self, params: M::Params) -> Result<M::Result, ClientError> {
        let params =
            serde_json::to_value(params).map_err(|e| ClientError::Decode(e.to_string()))?;
        let value = self.call_raw(M::NAME, params).await?;
        serde_json::from_value(value).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn call_raw(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, answer);
        let sent = self.send(ClientMessage::Request {
            id,
            method: method.to_owned(),
            params,
        });
        if let Err(error) = sent {
            self.inner.take(id);
            return Err(error);
        }
        match self.wait(answered).await {
            Err(error) => {
                self.inner.take(id);
                Err(error)
            }
            Ok(answer) => answer,
        }
    }

    async fn wait(
        &self,
        answered: oneshot::Receiver<Result<Value, WireError>>,
    ) -> Result<Result<Value, ClientError>, ClientError> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(limit) = self.inner.timeout {
            return match tokio::time::timeout(limit, answered).await {
                Err(_) => Err(ClientError::Timeout),
                Ok(Err(_)) => Err(ClientError::Closed),
                Ok(Ok(answer)) => Ok(answer.map_err(ClientError::Wire)),
            };
        }
        match answered.await {
            Err(_) => Err(ClientError::Closed),
            Ok(answer) => Ok(answer.map_err(ClientError::Wire)),
        }
    }

    fn replica<T>(&self, read: impl FnOnce(&Replica) -> T) -> T {
        read(&self.inner.replica.lock().unwrap_or_else(|e| e.into_inner()))
    }

    // Reads of the replica, as the engine's own reads answer them.

    pub fn list_projects(&self) -> Vec<Project> {
        self.replica(Replica::list_projects)
    }

    pub fn list_threads(&self, include_archived: bool) -> Vec<ThreadSummary> {
        self.replica(|r| r.list_threads(include_archived))
    }

    pub fn summary(&self, thread_id: &ThreadId) -> Option<ThreadSummary> {
        self.replica(|r| r.summary(thread_id).cloned())
    }

    /// A thread's history; `None` until the thread is watched and its snapshot has arrived.
    pub fn thread(&self, thread_id: &ThreadId) -> Option<ThreadView> {
        self.replica(|r| r.thread_view(thread_id))
    }

    pub fn pending_requests(&self, thread_id: Option<&ThreadId>) -> Vec<Request> {
        self.replica(|r| r.pending_requests(thread_id))
    }

    /// Follows a thread's items, turns and text until every holder of its watch is dropped.
    pub fn watch(&self, thread_id: &ThreadId) -> ThreadWatch {
        let first = {
            let mut watches = self.inner.watches.lock().unwrap_or_else(|e| e.into_inner());
            let count = watches.entry(thread_id.clone()).or_default();
            *count += 1;
            *count == 1
        };
        if first {
            let since = self.replica(|r| r.thread_seqs.get(thread_id).copied());
            let _ = self.send(ClientMessage::SubscribeThread {
                thread_id: thread_id.clone(),
                since,
            });
        }
        ThreadWatch {
            client: self.clone(),
            thread_id: thread_id.clone(),
        }
    }

    /// Threads with a watch, for tests and diagnostics.
    pub fn watched(&self) -> usize {
        self.inner
            .watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

/// One holder's interest in a thread's stream; the stream stops when the last is dropped and
/// the replica forgets the thread's items.
pub struct ThreadWatch {
    client: Client,
    thread_id: ThreadId,
}

impl Drop for ThreadWatch {
    fn drop(&mut self) {
        let last = {
            let mut watches = self
                .client
                .inner
                .watches
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match watches.get_mut(&self.thread_id) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    false
                }
                Some(_) => watches.remove(&self.thread_id).is_some(),
                None => false,
            }
        };
        if last {
            let _ = self.client.send(ClientMessage::UnsubscribeThread {
                thread_id: self.thread_id.clone(),
            });
            self.client
                .inner
                .replica
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .forget_thread(&self.thread_id);
        }
    }
}

impl Inner {
    fn take(&self, id: u64) -> Option<oneshot::Sender<Result<Value, WireError>>> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }

    fn announce(&self, update: ClientUpdate) {
        let _ = self.updates.send(update);
    }

    /// Applies one message from the host to the replica, then tells listeners.
    fn take_in(&self, message: ServerMessage) {
        match &message {
            ServerMessage::Response {
                id,
                result,
                error,
                seq,
            } => {
                if let Some(seq) = seq {
                    // The host sent every event up to `seq` before this answer.
                    let mut replica = self.replica.lock().unwrap_or_else(|e| e.into_inner());
                    replica.seq = replica.seq.max(*seq);
                }
                if let Some(waiting) = self.take(*id) {
                    let _ = waiting.send(match error {
                        Some(error) => Err(error.clone()),
                        None => Ok(result.clone().unwrap_or(Value::Null)),
                    });
                }
            }
            ServerMessage::Hello { .. } => {
                self.hello.send_replace(Some(Arc::new(message)));
            }
            ServerMessage::Push { push } => self.push(push.clone()),
            _ => {
                self.replica
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .apply(&message);
                match message {
                    ServerMessage::Snapshot { .. } => {
                        self.announce(ClientUpdate::Resync);
                    }
                    ServerMessage::Synchronized { .. } => {
                        self.synced.send_replace(true);
                    }
                    ServerMessage::Events { events, .. }
                    | ServerMessage::ThreadEvents { events, .. } => {
                        self.announce(ClientUpdate::Committed(Arc::new(events)));
                    }
                    ServerMessage::ThreadSnapshot { thread, .. } => {
                        self.announce(ClientUpdate::Summaries(vec![thread.summary.thread.id]));
                    }
                    ServerMessage::ThreadSummaries { summaries } => {
                        self.announce(ClientUpdate::Summaries(
                            summaries.into_iter().map(|s| s.thread.id).collect(),
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    fn push(&self, push: Push) {
        self.announce(match push {
            Push::TextDelta {
                thread_id,
                turn_id,
                item_id,
                text,
            } => ClientUpdate::TextDelta {
                thread_id,
                turn_id,
                item_id,
                text,
            },
            Push::OutputDelta {
                thread_id,
                turn_id,
                item_id,
                text,
            } => ClientUpdate::OutputDelta {
                thread_id,
                turn_id,
                item_id,
                text,
            },
            Push::Terminal { frame } => ClientUpdate::Terminal(frame),
            Push::PromptSuggestion { thread_id } => ClientUpdate::PromptSuggestion(thread_id),
            Push::PromptLink => ClientUpdate::PromptLink,
            Push::Reach => ClientUpdate::Reach,
            Push::Topic { topic, data } => ClientUpdate::Topic { topic, data },
            Push::Reread { topic } => ClientUpdate::Reread(topic),
        });
    }
}
