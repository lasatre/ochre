use crate::link::Link;
use ochre_wire::{ClientMessage, Method, ServerMessage, WireError};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// Messages kept for a listener that reads slowly; one that falls further behind is told.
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
    feed: broadcast::Sender<Arc<ServerMessage>>,
    hello: watch::Sender<Option<Arc<ServerMessage>>>,
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "no timers in the browser build")
    )]
    timeout: Option<Duration>,
}

/// A handle on one link; cloning is cheap and every clone shares the link.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    /// Runs the link's reader on `runtime`. Everything but responses (hello, snapshots, events,
    /// pushes) goes to [`Self::listen`]ers; one that subscribes later misses what came before.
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
        let (feed, _) = broadcast::channel(FEED);
        let inner = Arc::new(Inner {
            outgoing: link.outgoing,
            next_id: AtomicU64::new(1),
            pending: Mutex::default(),
            feed,
            hello: watch::channel(None).0,
            timeout,
        });
        let reader = inner.clone();
        let mut incoming = link.incoming;
        runtime.spawn(async move {
            while let Some(message) = incoming.recv().await {
                match message {
                    ServerMessage::Response {
                        id, result, error, ..
                    } => {
                        let waiting = reader.take(id);
                        if let Some(waiting) = waiting {
                            let _ = waiting.send(match error {
                                Some(error) => Err(error),
                                None => Ok(result.unwrap_or(Value::Null)),
                            });
                        }
                    }
                    other => {
                        let other = Arc::new(other);
                        if matches!(*other, ServerMessage::Hello { .. }) {
                            reader.hello.send_replace(Some(other.clone()));
                        }
                        let _ = reader.feed.send(other);
                    }
                }
            }
            // The link ended: every call still waiting finds its sender dropped.
            reader
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        });
        Self { inner }
    }

    /// What the host says besides answers.
    pub fn listen(&self) -> broadcast::Receiver<Arc<ServerMessage>> {
        self.inner.feed.subscribe()
    }

    /// The host's [`ServerMessage::Hello`], once it has arrived (it is the first message of a
    /// link, so no listener can be early enough to see it). `None` if the link ends first.
    pub async fn hello(&self) -> Option<Arc<ServerMessage>> {
        let mut seen = self.inner.hello.subscribe();
        let hello = seen.wait_for(Option::is_some).await.ok()?;
        hello.clone()
    }

    /// Sends a stream message (`subscribe`, `subscribe-thread`, ...).
    pub fn send(&self, message: ClientMessage) -> Result<(), ClientError> {
        self.inner
            .outgoing
            .send(message)
            .map_err(|_| ClientError::Closed)
    }

    /// One typed request and its answer.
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
}

impl Inner {
    fn take(&self, id: u64) -> Option<oneshot::Sender<Result<Value, WireError>>> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }
}
