use crate::link::{ConnectionState, Link};
use crate::spawner::Spawner;
use crate::update::ClientUpdate;
use ochre_core::time::Instant;
use ochre_core::{Project, Request, ThreadId};
use ochre_wire::request_key;
use ochre_wire::{
    ClientMessage, Method, Push, Replica, Reread, ServerMessage, Slices, ThreadSummary, ThreadView,
    WireError,
    keybindings::Keybindings,
    looks,
    looks::{Keeps, Looks},
    policy::ManagedPolicy,
    settings::Settings,
    themes::Theme,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};

/// Updates kept for a listener that reads slowly; one that falls further behind is lagged and
/// should read everything again.
const FEED: usize = 1024;
/// The longest a blocking call waits for its answer.
#[cfg(not(target_arch = "wasm32"))]
const BLOCKING_LIMIT: Duration = Duration::from_secs(5);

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

/// A request with a key that has no answer yet ([`request_key`]).
struct Keyed {
    message: ClientMessage,
    asked: Instant,
    /// The connection dropped after it left: it is asked again on the next one.
    interrupted: bool,
}

/// Who hears the steps of a request that is still running.
type Progress = Mutex<HashMap<u64, Arc<dyn Fn(Value) + Send + Sync>>>;

pub(crate) struct Inner {
    outgoing: mpsc::UnboundedSender<ClientMessage>,
    next_id: AtomicU64,
    pending: Pending,
    keyed: Mutex<HashMap<u64, Keyed>>,
    progress: Progress,
    updates: broadcast::Sender<ClientUpdate>,
    hello: watch::Sender<Option<Arc<ServerMessage>>>,
    connection: watch::Receiver<ConnectionState>,
    /// The link was not connected when the client was made: its first `Hello` starts the shell
    /// stream and reads the slices, as every later one resumes them.
    deferred_start: AtomicBool,
    retry: Arc<Notify>,
    synced: watch::Sender<bool>,
    replica: Mutex<Replica>,
    /// How many holders watch each thread.
    watches: Mutex<HashMap<ThreadId, usize>>,
    /// What an earlier visit of this page kept ([`Client::restore`]).
    restored: Mutex<crate::cache::Restored>,
    /// The slices read at connect and refreshed on a `Reread` (D6 of the plan, ADR-033).
    slices: Mutex<Arc<Slices>>,
    /// The settings a browser keeps itself; `None` for a client that keeps none.
    own_settings: Mutex<Option<Arc<Looks>>>,
    device: std::sync::OnceLock<Client>,
    /// The key rules with the defaults merged in, built once per read of the slices.
    keybindings: Mutex<Arc<Keybindings>>,
    themes: Mutex<Arc<Vec<Theme>>>,
    /// The managed policy rebuilt from the slice.
    policy: Mutex<Arc<ManagedPolicy>>,
    topics: Mutex<Topics>,
    pub(crate) roles: crate::host::Roles,
    /// The model lists whose probe this client asked for since the lists were last read.
    probing: Mutex<std::collections::HashSet<(ochre_core::ProviderKind, Option<String>)>>,
    /// Whether this client asked the host to probe for the catalog since the slices were read.
    catalog_asked: AtomicBool,
    /// Settings waiting to be written, in the order they were asked for.
    settings_writes: mpsc::UnboundedSender<SettingsWrite>,
    pub(crate) spawner: Spawner,
    /// What the host last said a new thread starts with, by project (for a client that cannot wait
    /// for the answer, so it reads the last one and asks again).
    pub(crate) new_thread_models:
        Mutex<HashMap<Option<ochre_core::ProjectId>, crate::threads::NewThreadModel>>,
    pub(crate) preview: crate::preview::Mirror,
    pub(crate) terminals: crate::terminals::Terminals,
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "no timers in the browser build")
    )]
    timeout: Option<Duration>,
    /// How files reach a host behind a socket; unset, they go over the link.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) upload: std::sync::OnceLock<crate::upload::Upload>,
}

enum SettingsWrite {
    Write(
        /// What was shown, and what it was changed to.
        Box<(Settings, Settings)>,
        oneshot::Sender<Result<(), ClientError>>,
    ),
    /// Answers once every write before it has.
    Flush(oneshot::Sender<()>),
}

/// What the host sends on the topics this client watches: how many holders each has, and the
/// latest data with a counter that moves on every arrival.
#[derive(Default)]
struct Topics {
    holders: HashMap<String, usize>,
    latest: HashMap<String, (u64, Value)>,
    arrivals: u64,
}

/// A handle on one link; cloning is cheap and every clone shares the link and its replica.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

impl ClientError {
    /// A transport answers the calls a dropped socket left with this code.
    fn from_wire(error: WireError) -> Self {
        if error.code == ochre_wire::DISCONNECTED || error.code == ochre_wire::INTERRUPTED {
            Self::Closed
        } else {
            Self::Wire(error)
        }
    }

    /// What to show: the host's own message, without the code in front.
    pub fn message(&self) -> String {
        match self {
            Self::Wire(error) => error.message.clone(),
            other => other.to_string(),
        }
    }
}

impl Client {
    /// Runs the link's reader on `runtime` and starts the shell stream: the replica fills with
    /// projects and thread summaries (see [`Self::synced`]).
    pub fn over(link: Link, runtime: impl Into<Spawner>) -> Self {
        Self::over_with(link, runtime, None)
    }

    /// [`Self::over`], where a call that gets no answer in `timeout` fails with
    /// [`ClientError::Timeout`]. Ignored in the browser build, which has no timers here.
    pub fn over_with(link: Link, runtime: impl Into<Spawner>, timeout: Option<Duration>) -> Self {
        let runtime: Spawner = runtime.into();
        let (settings_writes, mut writes) = mpsc::unbounded_channel::<SettingsWrite>();
        let inner = Arc::new(Inner {
            settings_writes,
            outgoing: link.outgoing,
            next_id: AtomicU64::new(1),
            pending: Mutex::default(),
            keyed: Mutex::default(),
            progress: Mutex::default(),
            updates: broadcast::channel(FEED).0,
            hello: watch::channel(None).0,
            connection: link.connection.clone(),
            deferred_start: AtomicBool::new(!link.connection.borrow().is_connected()),
            retry: link.retry.clone(),
            synced: watch::channel(false).0,
            replica: Mutex::default(),
            watches: Mutex::default(),
            restored: Mutex::default(),
            slices: Mutex::default(),
            own_settings: Mutex::default(),
            device: std::sync::OnceLock::new(),
            keybindings: Mutex::default(),
            themes: Mutex::default(),
            policy: Mutex::default(),
            topics: Mutex::default(),
            roles: Default::default(),
            probing: Mutex::default(),
            catalog_asked: AtomicBool::new(false),
            spawner: runtime.clone(),
            new_thread_models: Mutex::default(),
            preview: Default::default(),
            terminals: Default::default(),
            timeout,
            #[cfg(not(target_arch = "wasm32"))]
            upload: Default::default(),
        });
        // The reader holds the client weakly: dropping every handle ends the link, which ends the
        // transport behind it.
        let reader = Arc::downgrade(&inner);
        let mut incoming = link.incoming;
        let mut connection = link.connection;
        runtime.spawn(async move {
            loop {
                tokio::select! {
                    message = incoming.recv() => {
                        let Some(message) = message else { break };
                        let Some(inner) = reader.upgrade() else { break };
                        inner.take_in(message);
                    }
                    Ok(()) = connection.changed() => {
                        let state = connection.borrow_and_update().clone();
                        let Some(inner) = reader.upgrade() else { break };
                        if crate::trace::enabled() {
                            crate::trace::mark(&format!("connection {state:?}"));
                        }
                        if state.is_final() {
                            inner.give_up_keyed();
                        }
                        inner.announce(ClientUpdate::Connection(state));
                    }
                }
            }
            // The link ended: every call still waiting finds its sender dropped.
            if let Some(inner) = reader.upgrade() {
                inner
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                inner.hello.send_replace(None);
            }
        });
        // One write at a time, in the order they were asked for: each carries the revision the
        // one before it left.
        let writer = Arc::downgrade(&inner);
        runtime.spawn(async move {
            while let Some(write) = writes.recv().await {
                match write {
                    SettingsWrite::Write(write, reply) => {
                        let Some(inner) = writer.upgrade() else { break };
                        let (shown, settings) = *write;
                        let done = Self { inner }.write_settings(shown, settings).await;
                        let _ = reply.send(done);
                    }
                    SettingsWrite::Flush(reply) => {
                        let _ = reply.send(());
                    }
                }
            }
        });
        let client = Self { inner };
        if !client.inner.deferred_start.load(Ordering::Relaxed) {
            let _ = client.send(ClientMessage::Subscribe { since: None });
            let first = client.clone();
            runtime.spawn(async move {
                first.refresh_slices().await;
            });
        }
        client
    }

    /// Runs `task` on the client's spawner (the window's runtime, or the page's event loop), for
    /// work that waits for an answer and then hands it on: the window never blocks for one.
    pub fn spawn(&self, task: impl std::future::Future<Output = ()> + crate::MaybeSend + 'static) {
        self.inner.spawner.spawn(task);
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

    /// Changes at each hello.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
    pub(crate) fn watch_hello(&self) -> watch::Receiver<Option<Arc<ServerMessage>>> {
        self.inner.hello.subscribe()
    }

    /// The computer the host runs on, once it has said hello; older hosts do not say.
    pub fn about(&self) -> Option<ochre_wire::machine::About> {
        match self.inner.hello.borrow().as_deref() {
            Some(ServerMessage::Hello { about, .. }) => about.clone(),
            _ => None,
        }
    }

    /// The host's Ochre version, once it has said hello.
    pub fn host_version(&self) -> Option<String> {
        match self.inner.hello.borrow().as_deref() {
            Some(ServerMessage::Hello { features, .. }) => features
                .iter()
                .find_map(|f| f.strip_prefix(ochre_wire::VERSION_FEATURE))
                .map(str::to_owned),
            _ => None,
        }
    }

    /// Where the link stands. In-process links are always connected.
    pub fn connection(&self) -> ConnectionState {
        self.inner.connection.borrow().clone()
    }

    /// Follows [`Self::connection`].
    pub fn watch_connection(&self) -> watch::Receiver<ConnectionState> {
        self.inner.connection.clone()
    }

    /// Tries again now: after a refusal, a protocol mismatch, or instead of waiting out a backoff.
    pub fn reconnect(&self) {
        self.inner.retry.notify_one();
    }

    /// Whether the replica holds the host's shell.
    pub fn is_synced(&self) -> bool {
        *self.inner.synced.borrow()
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

    /// [`Self::call`] for a method that reports steps while it runs (`Push::Progress`): each one
    /// reaches `on_step` before the answer does.
    pub async fn call_with_progress<M: Method, P: serde::de::DeserializeOwned + 'static>(
        &self,
        params: M::Params,
        on_step: impl Fn(P) + Send + Sync + 'static,
    ) -> Result<M::Result, ClientError> {
        let params =
            serde_json::to_value(params).map_err(|e| ClientError::Decode(e.to_string()))?;
        let listener: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |data| {
            if let Ok(step) = serde_json::from_value(data) {
                on_step(step);
            }
        });
        let value = self.send_request(M::NAME, params, Some(listener)).await?;
        serde_json::from_value(value).map_err(|e| ClientError::Decode(e.to_string()))
    }

    /// Sends a request now, in the order of the calls to this method, without waiting. A failure
    /// reaches `failed` (on the runtime), as the answer of any other call would. Keys typed
    /// into a terminal go this way: each one leaves before the next is made.
    pub(crate) fn send_in_order(
        &self,
        method: &str,
        params: Value,
        failed: impl FnOnce(&Client, ClientError) + Send + 'static,
    ) {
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
            key: None,
        });
        if let Err(error) = sent {
            self.inner.take(id);
            failed(self, error);
            return;
        }
        let client = self.clone();
        self.inner.spawner.spawn(async move {
            match client.wait(answered).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) | Err(error) => {
                    client.inner.take(id);
                    failed(&client, error);
                }
            }
        });
    }

    pub async fn call_raw(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        self.send_request(method, params, None).await
    }

    /// A request that creates or sends something carries a key: when the connection drops before
    /// the answer, it is asked again on the next connection and the host does the work once.
    async fn send_request(
        &self,
        method: &str,
        params: Value,
        listener: Option<Arc<dyn Fn(Value) + Send + Sync>>,
    ) -> Result<Value, ClientError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        if let Some(listener) = listener {
            self.inner
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, listener);
        }
        let (answer, answered) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, answer);
        // Nobody waits for the answer of a call that was dropped or timed out, so it must not be
        // asked again either.
        let _waiting = Waiting {
            inner: &self.inner,
            id,
        };
        let key = request_key::is_keyed(method).then(|| uuid::Uuid::new_v4().to_string());
        let message = ClientMessage::Request {
            id,
            method: method.to_owned(),
            params,
            key: key.clone(),
        };
        if key.is_some() {
            self.inner.keyed().insert(
                id,
                Keyed {
                    message: message.clone(),
                    asked: Instant::now(),
                    interrupted: false,
                },
            );
        }
        self.send(message)?;
        self.wait(answered).await?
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
                Ok(Ok(answer)) => Ok(answer.map_err(ClientError::from_wire)),
            };
        }
        match answered.await {
            Err(_) => Err(ClientError::Closed),
            Ok(answer) => Ok(answer.map_err(ClientError::from_wire)),
        }
    }

    /// Reads the host's slices again (`bootstrap`) and keeps them.
    async fn refresh_slices(&self) {
        if let Ok(slices) = self
            .call::<ochre_wire::method::Bootstrap>(Default::default())
            .await
        {
            if crate::trace::enabled() {
                crate::trace::bytes(
                    "bootstrap",
                    serde_json::to_vec(&slices).map_or(0, |v| v.len()),
                );
            }
            self.keep(slices);
        }
    }

    pub(crate) fn keep(&self, slices: Slices) {
        self.inner.catalog_asked.store(false, Ordering::Relaxed);
        self.inner
            .probing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self
            .inner
            .keybindings
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(slices.keybindings.clone().with_rules());
        *self.inner.themes.lock().unwrap_or_else(|e| e.into_inner()) =
            Arc::new(slices.custom_themes.clone());
        *self.inner.policy.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(
            ManagedPolicy::from_document(&slices.policy.path, slices.policy.document.clone())
                .unwrap_or_default(),
        );
        *self.inner.slices.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(slices);
    }

    /// The effective settings as of the last read: the host's (for a session without `admin` what
    /// it is told of them, see [`ochre_wire::looks`]), with a browser's own values over them.
    pub fn settings(&self) -> Settings {
        let mut settings = self.host_settings();
        if let Some(own) = self.own_settings() {
            own.apply_own(&mut settings, self.keeps(), &self.policy());
        }
        match self.device() {
            Some(device) => looks::with_device_half(settings, &device.settings()),
            None => settings,
        }
    }

    /// The settings without this browser's own values.
    fn host_settings(&self) -> Settings {
        let slices = self.slices();
        match (&slices.settings, &slices.looks) {
            (Some(settings), _) => {
                let mut settings = settings.clone();
                if self.own_settings().is_some() {
                    looks::copy_window(&Settings::default(), &mut settings);
                }
                settings
            }
            (None, Some(looks)) => Settings {
                thread_groups_enabled: slices.thread_groups,
                ..looks.settings()
            },
            (None, None) => Settings::default(),
        }
    }

    /// What resetting a setting goes back to: the desktop's value in a browser that keeps its
    /// changes to itself, else the one Ochre comes with.
    pub fn default_settings(&self) -> Settings {
        if self.keeps_changes() {
            self.host_settings()
        } else {
            Settings::default()
        }
    }

    /// Whether changes to the settings stay with this client: a browser without `admin`.
    pub fn keeps_changes(&self) -> bool {
        self.own_settings().is_some() && self.device().is_none() && !self.may_change_settings()
    }

    fn keeps(&self) -> Keeps {
        match self.device() {
            Some(_) => Keeps::Machine,
            None => Keeps::Browser {
                admin: self.may_change_settings(),
            },
        }
    }

    /// Makes this the client of a paired machine in a window of `device`'s computer: how the window
    /// looks and works, its keys and themes are `device`'s, and changes to them go there and never
    /// to the machine. Such a client answers at once in every call that would else wait for the
    /// host, which may be asleep.
    pub fn show_on(&self, device: Client) {
        let _ = self.inner.device.set(device);
    }

    /// The client of the computer the window is on, when this one is a paired machine's.
    pub fn device(&self) -> Option<&Client> {
        self.inner.device.get()
    }

    /// Whose keys, themes and microphone this window uses: always this computer's.
    pub fn here(&self) -> &Client {
        self.device().unwrap_or(self)
    }

    /// Whether the few calls that answer their caller at once may wait for the host.
    pub(crate) fn may_wait(&self) -> bool {
        cfg!(not(target_arch = "wasm32")) && self.device().is_none()
    }

    /// Whether this session may change the host's settings, as far as the host has said.
    pub fn may_change_settings(&self) -> bool {
        self.slices().settings.is_some()
    }

    /// Makes this client one that keeps settings of its own (a browser), starting from `own`.
    pub fn keep_own_settings(&self, own: Looks) {
        *self
            .inner
            .own_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(own));
    }

    /// The values this browser has of its own.
    pub fn own_settings(&self) -> Option<Arc<Looks>> {
        self.inner
            .own_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The revision [`Self::settings`] was read at; a write that names it is refused when the
    /// settings moved on.
    pub fn settings_revision(&self) -> u64 {
        self.slices().settings_revision
    }

    /// The managed policy in force on the host.
    pub fn policy(&self) -> Arc<ManagedPolicy> {
        self.inner
            .policy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Each allowed agent's limit windows, as last read by the host.
    pub fn usage_limits(
        &self,
    ) -> std::collections::BTreeMap<ochre_wire::usage::Provider, ochre_wire::usage::limits::Limits>
    {
        self.slices().usage_limits.clone()
    }

    /// The scheduled tasks as last read (webhook tokens only for a session that may change them).
    pub fn scheduled_tasks(&self) -> Vec<ochre_wire::scheduled::ScheduledTask> {
        self.slices().scheduled_tasks.clone()
    }

    /// The models a picker offers for a provider (or an added ACP agent), as last read. An
    /// agent whose catalog is still unknown gets its probe started, once until the lists are
    /// read again (what painting a picker did when the UI ran on the engine's thread).
    pub fn models_for(
        &self,
        kind: ochre_core::ProviderKind,
        instance: Option<&str>,
    ) -> Vec<ochre_wire::models::ModelInfo> {
        self.model_list(kind, instance, |l| l.models.clone())
            .unwrap_or_default()
    }

    /// Whether the host's `ANTHROPIC_MODEL` names the default model of the list.
    pub fn default_model_from_env(&self, kind: ochre_core::ProviderKind) -> bool {
        self.model_list(kind, None, |l| l.default_from_env)
            .unwrap_or_default()
    }

    /// The current models the installed CLI is too old for.
    pub fn update_required(
        &self,
        kind: ochre_core::ProviderKind,
    ) -> Vec<ochre_wire::models::UpdateRequired> {
        self.model_list(kind, None, |l| l.update_required.clone())
            .unwrap_or_default()
    }

    /// Asks the host to look for a newer model manifest; a change comes as a catalog push.
    pub fn refresh_models(&self, now: bool) {
        let client = self.clone();
        self.inner.spawner.spawn(async move {
            let _ = client
                .call::<ochre_wire::method::ModelsRefresh>(ochre_wire::models::RefreshModels {
                    now,
                })
                .await;
        });
    }

    /// Every model a provider lists, hidden ones too.
    pub fn models_unfiltered(
        &self,
        kind: ochre_core::ProviderKind,
    ) -> Vec<ochre_wire::models::ModelInfo> {
        self.model_list(kind, None, |l| l.unfiltered.clone())
            .unwrap_or_default()
    }

    /// A provider's model display names.
    pub fn model_names_for(
        &self,
        kind: ochre_core::ProviderKind,
        instance: Option<&str>,
    ) -> Vec<ochre_wire::models::ModelName> {
        self.model_list(kind, instance, |l| l.names.clone())
            .unwrap_or_default()
    }

    fn model_list<T>(
        &self,
        kind: ochre_core::ProviderKind,
        instance: Option<&str>,
        read: impl FnOnce(&ochre_wire::models::ModelList) -> T,
    ) -> Option<T> {
        let slices = self.slices();
        let list = slices
            .models
            .iter()
            .find(|l| l.kind == kind && l.instance.as_deref() == instance)?;
        if !list.known {
            let key = (kind, instance.map(str::to_owned));
            let first = self
                .inner
                .probing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone());
            if first {
                let client = self.clone();
                self.inner.spawner.spawn(async move {
                    let _ = client
                        .call::<ochre_wire::method::ModelsLoad>(ochre_wire::models::LoadModels {
                            kind: key.0,
                            instance: key.1,
                        })
                        .await;
                });
            }
        }
        Some(read(list))
    }

    /// Claude Code's slash commands and skills, once the host knows them. Asking before they are
    /// known starts the host's probe, once until the slices are read again.
    pub fn catalog(&self) -> Option<ochre_wire::threads::Catalog> {
        let catalog = self.slices().catalog.clone();
        if catalog.is_none() {
            let first = !self.inner.catalog_asked.swap(true, Ordering::Relaxed);
            if first {
                let client = self.clone();
                self.inner.spawner.spawn(async move {
                    let _ = client
                        .call::<ochre_wire::method::CatalogLoad>(Default::default())
                        .await;
                });
            }
        }
        catalog
    }

    /// One scheduled task as last read.
    pub fn scheduled_task(&self, id: &str) -> Option<ochre_wire::scheduled::ScheduledTask> {
        self.slices()
            .scheduled_tasks
            .iter()
            .find(|t| t.id == id)
            .cloned()
    }

    /// What the host says of itself: its data folder and MCP port.
    pub fn host_info(&self) -> ochre_wire::HostInfo {
        self.slices().host.clone()
    }

    /// Saves settings and keeps what the host stored, so the next read sees it. Writes happen in
    /// the order they were asked for, whichever task awaits them; a refused one reads the host's
    /// settings again before it answers.
    pub fn update_settings(
        &self,
        settings: Settings,
    ) -> impl std::future::Future<Output = Result<(), ClientError>> + Send + 'static {
        self.update_settings_from(self.settings(), settings)
    }

    /// [`Self::update_settings`], where the person changed `shown` into `settings`: the
    /// difference is what a browser keeps to itself.
    pub fn update_settings_from(
        &self,
        shown: Settings,
        settings: Settings,
    ) -> impl std::future::Future<Output = Result<(), ClientError>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let queued = self
            .inner
            .settings_writes
            .send(SettingsWrite::Write(Box::new((shown, settings)), reply))
            .is_ok();
        async move {
            if !queued {
                return Err(ClientError::Closed);
            }
            answer.await.unwrap_or(Err(ClientError::Closed))
        }
    }

    /// Resolves once every settings write asked for before this call has been answered, so a call
    /// that depends on a setting can follow it.
    pub fn flush_settings(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let queued = self
            .inner
            .settings_writes
            .send(SettingsWrite::Flush(reply))
            .is_ok();
        async move {
            if queued {
                let _ = answer.await;
            }
        }
    }

    async fn write_settings(
        &self,
        shown: Settings,
        mut settings: Settings,
    ) -> Result<(), ClientError> {
        if let Some(device) = self.device() {
            return self.write_split(device, shown, settings).await;
        }
        let slices = self.slices();
        // Until the host has said what this session may do, nobody knows whose change this is.
        let known =
            slices.settings.is_some() || slices.looks.is_some() || !slices.host.home.is_empty();
        if let Some(own) = self.own_settings().filter(|_| known) {
            let mut own = (*own).clone();
            let default = self.host_settings();
            own.take_own(&shown, &mut settings, &default, self.keeps());
            self.keep_own_settings(own);
            if let Some(host) = slices.settings.as_ref().filter(|_| self.device().is_none()) {
                looks::copy_window(host, &mut settings);
            }
            if settings == *slices.settings.as_ref().unwrap_or(&shown) {
                return Ok(());
            }
        }
        self.send_settings(settings).await
    }

    /// A window on a paired machine: what is about this computer is saved on this computer, and
    /// the machine is sent its own part only, with nothing of this computer in it.
    async fn write_split(
        &self,
        device: &Client,
        shown: Settings,
        mut settings: Settings,
    ) -> Result<(), ClientError> {
        let mut own = (*self.own_settings().unwrap_or_default()).clone();
        let default = self.host_settings();
        own.take_own(&shown, &mut settings, &default, Keeps::Machine);
        self.keep_own_settings(own);

        let machine = self.slices().settings.clone();
        let before = device.settings();
        let mut here = before.clone();
        let mut there = settings;
        looks::split_change(
            &shown,
            &mut there,
            &mut here,
            machine.as_ref().unwrap_or(&shown),
        );
        let saved = if here == before {
            Ok(())
        } else {
            Box::pin(device.update_settings_from(before, here)).await
        };
        match machine {
            Some(machine) if there == machine => saved,
            Some(_) => self.send_settings(there).await.and(saved),
            None if there == shown => saved,
            // It would refuse this session, so it is not even asked.
            None => Err(ClientError::Wire(WireError::new(
                "forbidden",
                "this session may not change the settings of the machine",
            ))),
        }
    }

    async fn send_settings(&self, settings: Settings) -> Result<(), ClientError> {
        let saved = self
            .call::<ochre_wire::method::SettingsUpdateMethod>(ochre_wire::SettingsUpdate {
                settings,
                revision: Some(self.settings_revision()),
            })
            .await;
        match saved {
            Ok(saved) => {
                let mut slices = (*self.slices()).clone();
                slices.thread_groups = saved.settings.thread_groups_enabled;
                slices.settings = Some(saved.settings);
                slices.settings_revision = saved.revision;
                self.keep(slices);
                Ok(())
            }
            Err(e) => {
                self.refresh_slices().await;
                Err(e)
            }
        }
    }

    /// Reads the slices again, so what a change just did is what the next read sees.
    pub async fn refresh(&self) {
        self.refresh_slices().await;
    }

    /// Reads the slices again and waits; for start-up and tests, off the window's thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn refresh_blocking(&self) {
        let (client, runtime) = (self.clone(), self.inner.spawner.clone());
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(move || runtime.block_on(client.refresh_slices()))
                .join();
        });
    }

    /// The key rules in force, defaults merged in; cheap, so a key press may ask.
    pub fn keybindings(&self) -> Arc<Keybindings> {
        self.here()
            .inner
            .keybindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Keeps rules the host just answered with, so the next read sees them.
    pub fn set_keybindings(&self, keybindings: Keybindings) {
        *self
            .here()
            .inner
            .keybindings
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(keybindings.with_rules());
    }

    /// The user's own themes, in the order they were added.
    pub fn custom_themes(&self) -> Arc<Vec<Theme>> {
        self.here()
            .inner
            .themes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A built-in or custom theme by id.
    pub fn theme(&self, id: &str) -> Option<Theme> {
        let id = ochre_wire::themes::canonical_id(id);
        ochre_wire::themes::built_in()
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .or_else(|| self.custom_themes().iter().find(|t| t.id == id).cloned())
    }

    /// The slices as of the last read; cheap, so the render path may call it every frame.
    pub fn slices(&self) -> Arc<Slices> {
        self.inner
            .slices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// [`Self::call_sync`] for the few client methods that answer their caller at once (a tab's
    /// name, the model a draft starts with); they are the only blocking reads left on the
    /// window's thread, and say so in their docs.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn call_bounded<M: Method>(
        &self,
        params: M::Params,
    ) -> Result<M::Result, ClientError> {
        self.call_sync::<M>(params)
    }

    /// [`Self::call`] for a thread that is not the window's and has no runtime of its own (the
    /// voice backends' worker threads, thumbnail decoders), run on a helper thread so it works
    /// inside and outside a runtime.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn call_sync<M: Method>(&self, params: M::Params) -> Result<M::Result, ClientError> {
        // A window must not hang on a host that is gone: fail at once while the link is down and
        // give up on a slow answer.
        if matches!(
            self.connection(),
            ConnectionState::Reconnecting { .. }
                | ConnectionState::Refused(_)
                | ConnectionState::Incompatible { .. }
        ) {
            return Err(ClientError::Closed);
        }
        let (client, runtime) = (self.clone(), self.inner.spawner.clone());
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    runtime.block_on(async {
                        tokio::time::timeout(BLOCKING_LIMIT, client.call::<M>(params))
                            .await
                            .unwrap_or(Err(ClientError::Timeout))
                    })
                })
                .join()
                .unwrap_or(Err(ClientError::Closed))
        })
    }

    /// Starts the host's sampler for `topic` and sends its data here until every holder of the
    /// returned guard is dropped. The data is read with [`Self::topic`].
    pub fn watch_topic(&self, topic: &str) -> TopicWatch {
        let first = {
            let mut topics = self.inner.topics.lock().unwrap_or_else(|e| e.into_inner());
            let count = topics.holders.entry(topic.to_owned()).or_default();
            *count += 1;
            *count == 1
        };
        if first {
            self.topic_request("topic_subscribe", topic);
        }
        TopicWatch {
            client: self.clone(),
            topic: topic.to_owned(),
        }
    }

    /// The latest data of a watched topic and a counter that changes whenever data arrives;
    /// `None` until the first arrives.
    pub fn topic(&self, topic: &str) -> Option<(u64, Value)> {
        self.inner
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest
            .get(topic)
            .cloned()
    }

    /// The topic's data as `T`, with its arrival counter.
    pub fn topic_as<T: serde::de::DeserializeOwned>(&self, topic: &str) -> Option<(u64, T)> {
        let (seq, value) = self.topic(topic)?;
        Some((seq, serde_json::from_value(value).ok()?))
    }

    /// Only the arrival counter, for a tick that wants to know whether to read at all.
    pub fn topic_arrivals(&self, topic: &str) -> u64 {
        self.inner
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest
            .get(topic)
            .map_or(0, |(seq, _)| *seq)
    }

    /// A request nobody waits for: the answer is dropped when it arrives.
    fn topic_request(&self, method: &str, topic: &str) {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let _ = self.send(ClientMessage::Request {
            id,
            method: method.to_owned(),
            params: serde_json::json!({ "topic": topic }),
            key: None,
        });
    }

    pub(crate) fn replica<T>(&self, read: impl FnOnce(&Replica) -> T) -> T {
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
            let since = self
                .replica(|r| r.thread_seqs.get(thread_id).copied())
                .or_else(|| self.open_kept(thread_id));
            let _ = self.send(ClientMessage::SubscribeThread {
                thread_id: thread_id.clone(),
                since,
            });
            self.settle_kept(thread_id);
        }
        ThreadWatch {
            client: self.clone(),
            thread_id: thread_id.clone(),
        }
    }

    pub(crate) fn restored(&self) -> std::sync::MutexGuard<'_, crate::cache::Restored> {
        self.inner.restored()
    }

    /// Shows a thread from the kept copy until the host has sent what followed: the seq the
    /// copy is current to, or `None` without a copy (or without the thread).
    fn open_kept(&self, thread_id: &ThreadId) -> Option<u64> {
        let summary = self.summary(thread_id)?;
        let mut restored = self.restored();
        let (seq, mut view) = restored.threads.get(thread_id).cloned()?;
        restored.behind.insert(thread_id.clone(), seq);
        // The lists may be newer than the copy of the thread.
        view.summary = summary;
        self.inner
            .replica_mut()
            .apply(&ServerMessage::ThreadSnapshot {
                seq,
                thread: Box::new(view),
            });
        Some(seq)
    }

    /// Once the host has answered after a kept thread's subscription, everything it missed has
    /// arrived (the host says nothing when that is nothing), so the thread follows the lists.
    fn settle_kept(&self, thread_id: &ThreadId) {
        if !self.connection().is_connected() || !self.restored().behind.contains_key(thread_id) {
            return;
        }
        let (client, id) = (self.clone(), thread_id.clone());
        self.spawn(async move {
            if client
                .call::<ochre_wire::method::Ping>(ochre_wire::Empty {})
                .await
                .is_ok()
            {
                let mut restored = client.restored();
                restored.behind.remove(&id);
                restored.threads.remove(&id);
            }
        });
    }

    /// The data folder of the host this client is on, by the id the host gives it.
    pub fn home_id(&self) -> Option<String> {
        match self.inner.hello.borrow().as_deref() {
            Some(ServerMessage::Hello { home_id, .. }) => Some(home_id.clone()),
            _ => None,
        }
    }

    /// The home this client is live with: connected, and its lists are the host's.
    pub(crate) fn live_home(&self) -> Option<String> {
        if !self.connection().is_connected() || !self.replica(|r| r.synchronized) {
            return None;
        }
        match self.inner.hello.borrow().as_deref() {
            Some(ServerMessage::Hello { home_id, .. }) => Some(home_id.clone()),
            _ => None,
        }
    }

    /// The watched threads whose history is here and current.
    pub(crate) fn held_threads(&self) -> Vec<(ThreadId, ThreadView)> {
        let watched: Vec<ThreadId> = self
            .inner
            .watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let restored = self.restored();
        watched
            .into_iter()
            .filter(|id| !restored.behind.contains_key(id))
            .filter_map(|id| self.thread(&id).map(|view| (id, view)))
            .collect()
    }

    /// Resolves once the replica holds the thread's history, that is, once its snapshot (or a
    /// replay up to the head) has arrived after [`Self::watch`]. A thread the host does not
    /// have never resolves: bound the wait.
    pub async fn thread_ready(&self, thread_id: &ThreadId) {
        // Listening first, so a snapshot that lands between the check and the wait is not missed.
        let mut updates = self.listen();
        loop {
            if self.replica(|r| r.thread_seqs.contains_key(thread_id)) {
                return;
            }
            if let Err(broadcast::error::RecvError::Closed) = updates.recv().await {
                return;
            }
        }
    }

    /// Asks for a watched thread's whole history again.
    pub fn reload_thread(&self, thread_id: &ThreadId) {
        let _ = self.send(ClientMessage::SubscribeThread {
            thread_id: thread_id.clone(),
            since: None,
        });
    }

    /// [`Self::thread_ready`] for code that cannot await, for at most `limit`. Scaffolding on
    /// the in-process link, where the snapshot is a hop away; false when the time ran out.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn thread_ready_blocking(&self, thread_id: &ThreadId, limit: Duration) -> bool {
        let (client, runtime, id) = (self.clone(), self.inner.spawner.clone(), thread_id.clone());
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    runtime.block_on(async {
                        tokio::time::timeout(limit, client.thread_ready(&id))
                            .await
                            .is_ok()
                    })
                })
                .join()
                .unwrap_or(false)
        })
    }

    /// [`Self::synced`] for code that cannot await, for at most `limit`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn synced_blocking(&self, limit: Duration) -> bool {
        let (client, runtime) = (self.clone(), self.inner.spawner.clone());
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    runtime.block_on(async {
                        tokio::time::timeout(limit, client.synced()).await.is_ok()
                    })
                })
                .join()
                .unwrap_or(false)
        })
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

impl ThreadWatch {
    pub fn thread_id(&self) -> &ThreadId {
        &self.thread_id
    }
}

/// One holder's interest in a topic; the host stops its sampler when the last is dropped.
pub struct TopicWatch {
    client: Client,
    topic: String,
}

impl Drop for TopicWatch {
    fn drop(&mut self) {
        let last = {
            let mut topics = self
                .client
                .inner
                .topics
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match topics.holders.get_mut(&self.topic) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    false
                }
                Some(_) => {
                    topics.holders.remove(&self.topic);
                    topics.latest.remove(&self.topic);
                    true
                }
                None => false,
            }
        };
        if last {
            self.client.topic_request("topic_unsubscribe", &self.topic);
        }
    }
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
            self.client.restored().behind.remove(&self.thread_id);
            self.client
                .inner
                .replica
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .forget_thread(&self.thread_id);
        }
    }
}

/// Forgets a request when its caller stops waiting for it.
struct Waiting<'a> {
    inner: &'a Inner,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.inner.take(self.id);
    }
}

impl Inner {
    fn restored(&self) -> std::sync::MutexGuard<'_, crate::cache::Restored> {
        self.restored.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn replica_mut(&self) -> std::sync::MutexGuard<'_, Replica> {
        self.replica.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn keyed(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Keyed>> {
        self.keyed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a transport's failure of request `id` only puts it off until the next connection.
    fn put_off(&self, id: u64, error: &WireError) -> bool {
        let mut keyed = self.keyed();
        let Some(request) = keyed.get_mut(&id) else {
            return false;
        };
        // Asked again just as the connection dropped once more: it still may have run before.
        if error.code == ochre_wire::INTERRUPTED
            || (error.code == ochre_wire::DISCONNECTED && request.interrupted)
        {
            request.interrupted = true;
            return !self.connection.borrow().is_final();
        }
        false
    }

    /// Asks the interrupted requests again, if the host that got them first is the one that
    /// answers now and still remembers their keys; the rest fail.
    fn ask_again(&self, previous: Option<&ServerMessage>, now: &ServerMessage) {
        let same = match (previous, now) {
            (
                Some(ServerMessage::Hello {
                    host_id: before, ..
                }),
                ServerMessage::Hello {
                    host_id, features, ..
                },
            ) => before == host_id && features.iter().any(|f| f == request_key::FEATURE),
            _ => false,
        };
        let mut again: Vec<(u64, Option<ClientMessage>)> = self
            .keyed()
            .iter()
            .filter(|(_, r)| r.interrupted)
            .map(|(id, r)| {
                let known = same && r.asked.elapsed() < request_key::ASK_AGAIN_WITHIN;
                (*id, known.then(|| r.message.clone()))
            })
            .collect();
        again.sort_by_key(|(id, _)| *id);
        for (id, message) in again {
            match message {
                Some(message) => {
                    let _ = self.outgoing.send(message);
                }
                None => self.interrupt(id),
            }
        }
    }

    /// No connection will come by itself: the requests that waited for one fail.
    fn give_up_keyed(&self) {
        let waiting: Vec<u64> = self
            .keyed()
            .iter()
            .filter(|(_, r)| r.interrupted)
            .map(|(id, _)| *id)
            .collect();
        for id in waiting {
            self.interrupt(id);
        }
    }

    fn interrupt(&self, id: u64) {
        if let Some(waiting) = self.take(id) {
            let _ = waiting.send(Err(WireError::new(
                ochre_wire::INTERRUPTED,
                "the connection to the host was lost",
            )));
        }
    }

    fn take(&self, id: u64) -> Option<oneshot::Sender<Result<Value, WireError>>> {
        self.keyed().remove(&id);
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }

    pub(crate) fn announce(&self, update: ClientUpdate) {
        let _ = self.updates.send(update);
    }

    /// Applies one message from the host to the replica, then tells listeners.
    fn take_in(self: &Arc<Self>, message: ServerMessage) {
        crate::trace::received(&message);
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
                if error.as_ref().is_some_and(|e| self.put_off(*id, e)) {
                    return;
                }
                if let Some(waiting) = self.take(*id) {
                    let _ = waiting.send(match error {
                        Some(error) => Err(error.clone()),
                        None => Ok(result.clone().unwrap_or(Value::Null)),
                    });
                }
            }
            ServerMessage::Hello { .. } => {
                let previous = self.hello.send_replace(Some(Arc::new(message.clone())));
                // A second hello is a second socket: pick up where the first stopped.
                let first = self.deferred_start.swap(false, Ordering::Relaxed);
                if previous.is_some() || first {
                    self.resume(previous.as_deref(), &message);
                }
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

    /// A new socket to the same host: ask for what the replica missed, not for everything.
    fn resume(self: &Arc<Self>, previous: Option<&ServerMessage>, now: &ServerMessage) {
        let ServerMessage::Hello { home_id: after, .. } = now else {
            return;
        };
        // Seqs only compare within one data folder.
        let kept_home = self.restored().home_id.take();
        let same = match (previous, kept_home) {
            (
                Some(ServerMessage::Hello {
                    home_id: before, ..
                }),
                _,
            ) => before == after,
            (_, Some(kept)) if kept != *after => {
                // Another Ochre answers where the kept lists came from: they are not its lists.
                *self.restored() = Default::default();
                *self.replica_mut() = Replica::default();
                self.announce(ClientUpdate::Resync);
                false
            }
            _ => true,
        };
        let (since, thread_since) = {
            let behind = self.restored().behind.clone();
            let replica = self.replica.lock().unwrap_or_else(|e| e.into_inner());
            let since = (same && replica.seq > 0).then_some(replica.seq);
            let watched: Vec<(ThreadId, Option<u64>)> = self
                .watches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .map(|id| {
                    // Live events of a watched thread arrive with the shell's, so the thread is
                    // as current as the shell cursor, unless it came from a kept copy.
                    let held = replica.thread_seqs.contains_key(id);
                    let at = behind.get(id).copied().or(since);
                    (id.clone(), at.filter(|_| held && since.is_some()))
                })
                .collect();
            (since, watched)
        };
        let _ = self.outgoing.send(ClientMessage::Subscribe { since });
        for (thread_id, since) in thread_since {
            let _ = self
                .outgoing
                .send(ClientMessage::SubscribeThread { thread_id, since });
        }
        // After the subscription, so the events a repeated answer names are sent before it.
        self.ask_again(previous, now);
        let client = Client {
            inner: self.clone(),
        };
        let behind: Vec<ThreadId> = self.restored().behind.keys().cloned().collect();
        for thread_id in &behind {
            client.settle_kept(thread_id);
        }
        client.claim_again();
        let topics: Vec<String> = self
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .holders
            .keys()
            .cloned()
            .collect();
        for topic in &topics {
            client.topic_request("topic_subscribe", topic);
        }
        for (thread_id, terminal_id) in self.terminals.followed() {
            client.terminal_attach(&thread_id, &terminal_id);
        }
        let preview = topics.iter().any(|t| t == ochre_wire::preview::TOPIC);
        self.spawner.spawn(async move {
            // What the host holds besides the log may have changed while the socket was down.
            client.refresh_slices().await;
            client.inner.announce(ClientUpdate::Slices);
            if preview
                && let Ok(view) = client
                    .call::<ochre_wire::method::PreviewTabsRead>(Default::default())
                    .await
            {
                client.inner.preview.accept(view);
            }
        });
    }

    fn push(self: &Arc<Self>, push: Push) {
        if let Push::Progress { request, data } = push {
            let listener = self
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&request)
                .cloned();
            if let Some(listener) = listener {
                listener(data);
            }
            return;
        }
        if let Push::Reread { topic } = &push
            && Self::in_slices(topic)
        {
            // The slice is read again first, so a listener that reacts reads the new one.
            let (inner, topic) = (self.clone(), topic.clone());
            self.spawner.spawn(async move {
                Client {
                    inner: inner.clone(),
                }
                .refresh_slices()
                .await;
                inner.announce(ClientUpdate::Reread(topic));
            });
            return;
        }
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
            Push::Terminal { frame } => {
                let (thread_id, terminal_id) = (frame.thread_id.clone(), frame.terminal_id.clone());
                if !self.terminals.take(&frame) {
                    // A delta the copy cannot take: ask for the whole screen again.
                    let client = Client {
                        inner: self.clone(),
                    };
                    client.terminal_attach(&thread_id, &terminal_id);
                    return;
                }
                ClientUpdate::Terminal {
                    thread_id,
                    terminal_id,
                }
            }
            Push::PromptSuggestion { thread_id } => ClientUpdate::PromptSuggestion(thread_id),
            Push::PromptLink => ClientUpdate::PromptLink,
            Push::Reach => ClientUpdate::Reach,
            Push::Topic { topic, data } => {
                if topic == ochre_wire::preview::TOPIC
                    && let Ok(view) = serde_json::from_value(data.clone())
                {
                    self.preview.accept(view);
                }
                let mut topics = self.topics.lock().unwrap_or_else(|e| e.into_inner());
                // Data that arrives after the last holder left is not kept.
                if topics.holders.contains_key(&topic) {
                    topics.arrivals += 1;
                    let at = topics.arrivals;
                    topics.latest.insert(topic.clone(), (at, data.clone()));
                }
                ClientUpdate::Topic { topic, data }
            }
            Push::Reread { topic } => ClientUpdate::Reread(topic),
            Push::HostJob { id, call } => ClientUpdate::HostJob {
                id,
                call: Box::new(call),
            },
            Push::Progress { .. } => return,
        });
    }
}

impl Inner {
    /// Whether a `Reread` of this topic is one of the slices `bootstrap` returns.
    fn in_slices(topic: &Reread) -> bool {
        matches!(
            topic,
            Reread::Cleanup
                | Reread::Themes
                | Reread::Keybindings
                | Reread::Settings
                | Reread::UsageLimits
                | Reread::ScheduledTasks
                | Reread::Catalog
        )
    }
}
