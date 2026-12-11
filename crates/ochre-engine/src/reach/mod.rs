//! Reachability (roadmap 7.5): how a phone or another computer gets to this Ochre. T3's
//! "Network access" switch, its Tailscale HTTPS row, the routes a pairing link can use, and
//! `cloudflared` supervised for a quick tunnel or the user's own named Cloudflare tunnel (what
//! T3 Connect's tunnel gives without a relay).
//!
//! This module holds the settings (`<home>/network.json`), the status the Settings page and the
//! CLI show, the route list and the supervisors of the two helper programs. The sockets belong
//! to `ochre-host` (it has the web router); it reads [`Reach::settings`], follows
//! [`Reach::subscribe`] and reports what it bound with [`Reach::report_listening`].
//!
//! Routes are untrusted hints (T3's docs/internals/05_remote.md): a route is offered only after
//! something answered on it as this Ochre (`/.well-known/ochre/environment`), and nothing falls
//! back to loopback when no shareable route exists.

pub mod cloudflared;
pub mod interfaces;
pub mod tailscale;

use crate::ochre::Update;
use crate::secrets::SecretStore;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};

pub use interfaces::{AddrKind, Candidate};

pub const FILE: &str = "network.json";
/// The secret store entry holding the named tunnel's token.
pub const TOKEN_SECRET: &str = "cloudflared-tunnel-token";

/// What the Cloudflare tunnel is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum Tunnel {
    #[default]
    Off,
    /// A throwaway `*.trycloudflare.com` address, new at every start.
    Quick,
    /// The user's own tunnel (its token is a secret); `hostname` is the public name when the
    /// tunnel's configuration does not report one.
    Named {
        #[serde(default)]
        hostname: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReachSettings {
    /// Listen on this machine's private addresses as well as loopback (T3's Network access).
    pub network_access: bool,
    /// Listen on this one address only; `None` is every private one.
    pub interface: Option<String>,
    /// Publish the host with `tailscale serve` (T3's Tailscale HTTPS).
    pub tailscale: bool,
    pub tailscale_port: u16,
    pub tunnel: Tunnel,
    /// The port of the host listeners, chosen once and kept so a phone's saved address, a
    /// Tailscale route and a named tunnel's service keep working across restarts; 0 until chosen.
    pub host_port: u16,
    /// The route pairing links use unless a link says otherwise.
    pub default_route: Option<String>,
}

impl Default for ReachSettings {
    fn default() -> Self {
        Self {
            network_access: false,
            interface: None,
            tailscale: false,
            tailscale_port: tailscale::DEFAULT_PORT,
            tunnel: Tunnel::Off,
            host_port: 0,
            default_route: None,
        }
    }
}

/// An address the host is listening on besides loopback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listening {
    pub ip: Ipv4Addr,
    pub kind: AddrKind,
    pub iface: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum TailscaleState {
    #[default]
    Off,
    Checking,
    NotInstalled,
    NotRunning,
    NotLoggedIn,
    /// The tailnet has not enabled HTTPS certificates.
    HttpsDisabled,
    NoMagicDns,
    /// The Serve port already serves another app.
    PortBusy,
    /// Needs an operator or administrator (Linux), or another permission.
    PermissionDenied,
    Failed {
        message: String,
    },
    /// Configured, but nothing has answered as Ochre yet (certificates take a moment).
    Waiting {
        url: String,
    },
    Serving {
        url: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum TunnelState {
    #[default]
    Off,
    NotInstalled,
    /// A named tunnel needs its token.
    MissingToken,
    Starting,
    /// `cloudflared` runs and is registering with Cloudflare.
    Connecting,
    /// Connected, but the public name does not reach Ochre (the tunnel's service must point at
    /// the host port).
    Unreachable {
        url: String,
    },
    Ready {
        url: String,
    },
    Failed {
        message: String,
    },
}

/// Why Network access cannot listen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "problem", rename_all = "kebab-case")]
pub enum NetworkProblem {
    /// No private address on any adapter.
    NoAddress,
    /// The address the user chose is not on this machine now.
    AddressGone {
        address: String,
    },
    Bind {
        address: String,
        message: String,
    },
    /// The host could not listen even on loopback.
    Host {
        message: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachStatus {
    /// The host listeners' port (0 before they are up).
    pub host_port: u16,
    pub listening: Vec<Listening>,
    /// Why Network access could not listen (no address, port taken, the chosen address gone).
    pub network_error: Option<NetworkProblem>,
    pub tailscale: TailscaleState,
    pub tunnel: TunnelState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteKind {
    /// This machine only: never shareable.
    Loopback,
    Lan,
    /// A Tailscale address over plain HTTP.
    Tailnet,
    /// `https://<name>.ts.net` from `tailscale serve`.
    Tailscale,
    Tunnel,
}

/// A way to reach this Ochre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub id: String,
    pub kind: RouteKind,
    /// With a trailing slash.
    pub url: String,
    pub https: bool,
    /// Another device can use it.
    pub shareable: bool,
}

impl Route {
    /// T3's "Reachable at" wording per kind, in English for the CLI.
    pub fn label(&self) -> &'static str {
        match self.kind {
            RouteKind::Loopback => "This machine",
            RouteKind::Lan => "Local network",
            RouteKind::Tailnet | RouteKind::Tailscale => "Tailscale",
            RouteKind::Tunnel => "Cloudflare tunnel",
        }
    }
}

/// The timings of the supervisors; tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How often `/ready` is asked of a running connector (T3: 30 s).
    pub ready_every: Duration,
    pub ready_timeout: Duration,
    /// Consecutive "not ready" answers before the connector is restarted, doubling after each
    /// restart up to `unready_max` (T3: 6 and 60).
    pub unready_checks: u32,
    pub unready_max: u32,
    /// A connector that ran this long restarts at once; a shorter run backs off.
    pub stable_uptime: Duration,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    /// How long a stopped connector gets to exit before it is killed.
    pub kill_grace: Duration,
    /// No registration this long means a dead tunnel: restart it (T3: 3 minutes).
    pub registration_timeout: Duration,
    /// How often the public address is asked whether it answers as this Ochre while it does not.
    pub probe_every: Duration,
    /// How often the Tailscale route is checked and repaired (T3: 30 s).
    pub tailscale_every: Duration,
    /// How often a missing `cloudflared` is looked for again.
    pub missing_every: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ready_every: Duration::from_secs(30),
            ready_timeout: Duration::from_secs(5),
            unready_checks: 6,
            unready_max: 60,
            stable_uptime: Duration::from_secs(30),
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            kill_grace: Duration::from_secs(5),
            registration_timeout: Duration::from_secs(180),
            probe_every: Duration::from_secs(5),
            tailscale_every: Duration::from_secs(30),
            missing_every: Duration::from_secs(30),
        }
    }
}

type Probe = dyn Fn(&str, &str) -> bool + Send + Sync;
type Source = dyn Fn() -> Vec<interfaces::Iface> + Send + Sync;
type AddressSource = dyn Fn() -> Vec<Candidate> + Send + Sync;

/// What the supervisors run and ask; tests replace them.
#[derive(Clone)]
pub struct Tools {
    pub tailscale: PathBuf,
    pub cloudflared: PathBuf,
    probe: Arc<Probe>,
    interfaces: Arc<Source>,
    addresses: Option<Arc<AddressSource>>,
}

impl Tools {
    fn from_env() -> Self {
        #[allow(unused_mut, reason = "only debug builds change it")]
        let mut tools = Self {
            tailscale: tailscale::find_binary(),
            cloudflared: cloudflared::find_binary(),
            probe: Arc::new(probe_environment),
            interfaces: Arc::new(interfaces::list),
            addresses: None,
        };
        // Debug builds only, for the headless checks: routes answer without a network, and the
        // addresses to listen on are named (loopback ones, so no firewall prompt appears).
        #[cfg(debug_assertions)]
        {
            if std::env::var_os("OCHRE_REACH_TRUST_ROUTES").is_some() {
                tools.probe = Arc::new(|_, _| true);
            }
            if let Ok(list) = std::env::var("OCHRE_REACH_ADDRESSES") {
                let found: Vec<Candidate> = list
                    .split(',')
                    .filter_map(|ip| ip.trim().parse().ok())
                    .map(|ip| Candidate {
                        ip,
                        kind: AddrKind::Lan,
                        iface: "Ethernet".into(),
                    })
                    .collect();
                tools.addresses = Some(Arc::new(move || found.clone()));
            }
        }
        tools
    }

    /// Answers whether `url` is served by the Ochre with this home id.
    pub fn with_probe(
        mut self,
        probe: impl Fn(&str, &str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.probe = Arc::new(probe);
        self
    }

    /// Replaces the adapter scan with these addresses, so a test can listen on one the machine
    /// really has (the scan only ever offers private ones).
    pub fn with_addresses(
        mut self,
        source: impl Fn() -> Vec<Candidate> + Send + Sync + 'static,
    ) -> Self {
        self.addresses = Some(Arc::new(source));
        self
    }

    pub fn with_interfaces(
        mut self,
        source: impl Fn() -> Vec<interfaces::Iface> + Send + Sync + 'static,
    ) -> Self {
        self.interfaces = Arc::new(source);
        self
    }
}

/// `GET <base>.well-known/ochre/environment`: only the Ochre of this data folder counts, since
/// another app or another Ochre can hold a Serve port or a tunnel's name.
fn probe_environment(base: &str, home_id: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(2_500)))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!(
        "{}/.well-known/ochre/environment",
        base.trim_end_matches('/')
    );
    let Ok(mut response) = agent.get(&url).call() else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    response
        .body_mut()
        .read_to_string()
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v["home_id"].as_str() == Some(home_id))
}

/// Names the data folder; kept in it, so it survives restarts and moves with the folder.
pub fn home_id(home: &Path) -> String {
    let path = home.join("home-id");
    if let Ok(id) = std::fs::read_to_string(&path)
        && !id.trim().is_empty()
    {
        return id.trim().to_owned();
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    if let Err(e) = std::fs::write(&path, &id) {
        tracing::warn!(error = %e, "could not save home-id");
    }
    id
}

/// A change to apply; absent fields stay as they are. An empty string clears `interface`,
/// `default_route` and (through [`Reach::set_tunnel_token`]) the token.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Patch {
    pub network_access: Option<bool>,
    pub interface: Option<String>,
    pub tailscale: Option<bool>,
    pub tailscale_port: Option<u16>,
    pub tunnel: Option<Tunnel>,
    /// The named tunnel's token; stored as a secret, never echoed back.
    pub tunnel_token: Option<String>,
    pub default_route: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub settings: ReachSettings,
    pub status: ReachStatus,
    pub routes: Vec<Route>,
    pub has_tunnel_token: bool,
}

impl View {
    /// The route pairing links use: the saved default while it is still available, else the first
    /// shareable one. `None` when nothing shareable exists, and then nothing falls back to
    /// loopback: the caller says Network access, Tailscale or a tunnel must be on.
    pub fn default_route(&self) -> Option<&Route> {
        self.settings
            .default_route
            .as_deref()
            .and_then(|id| self.routes.iter().find(|r| r.id == id && r.shareable))
            .or_else(|| self.routes.iter().find(|r| r.shareable))
    }

    /// A shareable route by id (`lan:192.168.1.5`) or by kind (`lan`, `tailnet`, `tailscale`,
    /// `tunnel`).
    pub fn route(&self, name: &str) -> Option<&Route> {
        self.routes
            .iter()
            .filter(|r| r.shareable)
            .find(|r| r.id == name)
            .or_else(|| {
                self.routes
                    .iter()
                    .filter(|r| r.shareable)
                    .find(|r| route_prefix(r.kind) == name)
            })
    }
}

pub struct Reach {
    home: PathBuf,
    secrets: SecretStore,
    updates: broadcast::Sender<Update>,
    settings: Mutex<ReachSettings>,
    status: Mutex<ReachStatus>,
    tx: watch::Sender<ReachSettings>,
    /// The port the host listeners bound; the supervisors wait for it.
    port: watch::Sender<u16>,
    tools: Mutex<Tools>,
    timing: Mutex<Timing>,
    home_id: String,
}

impl Reach {
    pub fn open(home: &Path, updates: broadcast::Sender<Update>) -> Arc<Self> {
        let path = home.join(FILE);
        let settings: ReachSettings = std::fs::read(&path)
            .ok()
            .and_then(|b| {
                serde_json::from_slice(&b)
                    .map_err(|e| tracing::warn!(error = %e, "network.json is unreadable; starting with defaults"))
                    .ok()
            })
            .unwrap_or_default();
        let (tx, _) = watch::channel(settings.clone());
        Arc::new(Self {
            home: home.to_owned(),
            secrets: SecretStore::new(home),
            updates,
            settings: Mutex::new(settings),
            status: Mutex::new(ReachStatus::default()),
            tx,
            port: watch::channel(0).0,
            tools: Mutex::new(Tools::from_env()),
            timing: Mutex::new(Timing::default()),
            home_id: home_id(home),
        })
    }

    pub fn home_id(&self) -> &str {
        &self.home_id
    }

    pub fn settings(&self) -> ReachSettings {
        lock(&self.settings).clone()
    }

    pub fn status(&self) -> ReachStatus {
        lock(&self.status).clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<ReachSettings> {
        self.tx.subscribe()
    }

    /// The port the host listeners bound, once they have.
    pub fn subscribe_port(&self) -> watch::Receiver<u16> {
        self.port.subscribe()
    }

    pub fn tools(&self) -> Tools {
        lock(&self.tools).clone()
    }

    pub fn set_tools(&self, tools: Tools) {
        *lock(&self.tools) = tools;
    }

    pub fn timing(&self) -> Timing {
        *lock(&self.timing)
    }

    pub fn set_timing(&self, timing: Timing) {
        *lock(&self.timing) = timing;
    }

    /// Changes the settings, saves them and tells the listeners and supervisors. Nothing is
    /// written when nothing changed.
    pub fn change(&self, edit: impl FnOnce(&mut ReachSettings)) -> std::io::Result<ReachSettings> {
        let mut settings = lock(&self.settings);
        let before = settings.clone();
        edit(&mut settings);
        if let Some(ip) = &settings.interface
            && ip.parse::<Ipv4Addr>().is_err()
        {
            *settings = before;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the address to listen on must be an IPv4 address",
            ));
        }
        if settings.tailscale_port == 0 {
            settings.tailscale_port = tailscale::DEFAULT_PORT;
        }
        let after = settings.clone();
        if after == before {
            return Ok(after);
        }
        if let Err(e) = write_settings(&self.home, &after) {
            *settings = before;
            return Err(e);
        }
        drop(settings);
        self.tx.send_replace(after.clone());
        self.notify();
        Ok(after)
    }

    /// Whether the named tunnel's token is stored.
    pub fn has_tunnel_token(&self) -> bool {
        self.secrets
            .get(TOKEN_SECRET)
            .ok()
            .flatten()
            .is_some_and(|t| !t.trim().is_empty())
    }

    /// Stores (or with `None` forgets) the named tunnel's token and restarts the connector.
    pub fn set_tunnel_token(&self, token: Option<&str>) -> std::io::Result<()> {
        match token.map(str::trim).filter(|t| !t.is_empty()) {
            Some(token) => self.secrets.set(TOKEN_SECRET, token)?,
            None => self.secrets.remove(TOKEN_SECRET)?,
        }
        // The connector follows the settings, so nudge it with a revision it can see.
        self.tx.send_modify(|_| {});
        self.notify();
        Ok(())
    }

    pub(crate) fn tunnel_token(&self) -> Option<String> {
        self.secrets
            .get(TOKEN_SECRET)
            .ok()
            .flatten()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
    }

    pub fn notify(&self) {
        let _ = self.updates.send(Update::Reach);
    }

    pub(crate) fn update_status(&self, edit: impl FnOnce(&mut ReachStatus)) {
        let changed = {
            let mut status = lock(&self.status);
            let before = status.clone();
            edit(&mut status);
            *status != before
        };
        if changed {
            self.notify();
        }
    }

    /// The host reports the port its listeners hold and the addresses it listens on besides
    /// loopback (or why it could not). A new port is remembered so it is tried first next time.
    pub fn report_listening(
        &self,
        port: u16,
        listening: Vec<Listening>,
        error: Option<NetworkProblem>,
    ) {
        if port != 0 && self.settings().host_port != port {
            let _ = self.change(|s| s.host_port = port);
        }
        self.update_status(|s| {
            s.host_port = port;
            s.listening = listening;
            s.network_error = error;
        });
        self.port.send_if_modified(|current| {
            let changed = *current != port;
            *current = port;
            changed
        });
    }

    /// The addresses the host should listen on besides loopback for the current settings: none
    /// unless Network access is on.
    pub fn wanted_addresses(&self) -> Vec<Candidate> {
        let settings = self.settings();
        if !settings.network_access {
            return Vec::new();
        }
        interfaces::choose(self.available_addresses(), settings.interface.as_deref())
    }

    /// Every address Ochre could listen on now, for the interface choice (not narrowed).
    pub fn available_addresses(&self) -> Vec<Candidate> {
        let tools = lock(&self.tools).clone();
        match &tools.addresses {
            Some(source) => source(),
            None => interfaces::candidates(&(tools.interfaces)(), cfg!(windows)),
        }
    }

    /// The adapters' fingerprint, which changes when a network comes or goes.
    pub fn interface_signature(&self) -> String {
        let source = lock(&self.tools).interfaces.clone();
        interfaces::signature(&source())
    }

    /// Whether `url` answers as this Ochre.
    pub async fn verify(&self, url: &str) -> bool {
        let probe = lock(&self.tools).probe.clone();
        let (url, home_id) = (url.to_owned(), self.home_id.clone());
        tokio::task::spawn_blocking(move || probe(&url, &home_id))
            .await
            .unwrap_or(false)
    }

    /// Every way another device can reach this Ochre now, loopback first, then in the order
    /// T3 prefers them: the local network, a Tailscale address, Tailscale HTTPS, the tunnel.
    pub fn routes(&self) -> Vec<Route> {
        let status = self.status();
        let mut out = Vec::new();
        if status.host_port != 0 {
            out.push(Route {
                id: "loopback".into(),
                kind: RouteKind::Loopback,
                url: format!("http://127.0.0.1:{}/", status.host_port),
                https: false,
                shareable: false,
            });
        }
        let mut lan: Vec<Route> = Vec::new();
        let mut tailnet: Vec<Route> = Vec::new();
        for l in &status.listening {
            let kind = match l.kind {
                AddrKind::Lan => RouteKind::Lan,
                AddrKind::Tailnet => RouteKind::Tailnet,
            };
            let route = Route {
                id: format!("{}:{}", route_prefix(kind), l.ip),
                kind,
                url: format!("http://{}:{}/", l.ip, status.host_port),
                https: false,
                shareable: true,
            };
            if kind == RouteKind::Lan {
                lan.push(route);
            } else {
                tailnet.push(route);
            }
        }
        out.extend(lan);
        out.extend(tailnet);
        if let TailscaleState::Serving { url } = &status.tailscale {
            out.push(Route {
                id: "tailscale".into(),
                kind: RouteKind::Tailscale,
                url: url.clone(),
                https: true,
                shareable: true,
            });
        }
        if let TunnelState::Ready { url } = &status.tunnel {
            out.push(Route {
                id: "tunnel".into(),
                kind: RouteKind::Tunnel,
                url: url.clone(),
                https: true,
                shareable: true,
            });
        }
        out
    }

    /// The route pairing links use; see [`View::default_route`].
    pub fn default_route(&self) -> Option<Route> {
        self.view().default_route().cloned()
    }

    /// Everything the Settings page, the CLI and `GET /api/network` show.
    pub fn view(&self) -> View {
        View {
            settings: self.settings(),
            status: self.status(),
            routes: self.routes(),
            has_tunnel_token: self.has_tunnel_token(),
        }
    }

    /// Applies a change from the page or the CLI.
    pub fn apply(&self, patch: Patch) -> Result<(), String> {
        let tunnel_now = self.settings().tunnel;
        let tunnel = patch.tunnel.clone().unwrap_or(tunnel_now);
        if let Some(token) = &patch.tunnel_token {
            self.set_tunnel_token(Some(token))
                .map_err(|e| e.to_string())?;
        }
        if patch.tunnel.is_some()
            && matches!(tunnel, Tunnel::Named { .. })
            && !self.has_tunnel_token()
        {
            return Err("A named tunnel needs its token from the Cloudflare dashboard.".into());
        }
        if let Some(port) = patch.tailscale_port
            && port == 0
        {
            return Err("The Tailscale HTTPS port must be from 1 to 65535.".into());
        }
        self.change(|s| {
            if let Some(on) = patch.network_access {
                s.network_access = on;
            }
            if let Some(ip) = &patch.interface {
                s.interface = Some(ip.trim().to_owned()).filter(|ip| !ip.is_empty());
            }
            if let Some(on) = patch.tailscale {
                s.tailscale = on;
            }
            if let Some(port) = patch.tailscale_port {
                s.tailscale_port = port;
            }
            if let Some(t) = patch.tunnel {
                s.tunnel = t;
            }
            if let Some(route) = &patch.default_route {
                s.default_route = Some(route.clone()).filter(|r| !r.is_empty());
            }
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Starts the Tailscale and tunnel supervisors on the current runtime.
    pub fn start(self: &Arc<Self>) {
        tokio::spawn(tailscale_supervisor(self.clone()));
        tokio::spawn(cloudflared::supervisor(self.clone()));
    }
}

fn route_prefix(kind: RouteKind) -> &'static str {
    match kind {
        RouteKind::Lan => "lan",
        RouteKind::Tailnet => "tailnet",
        RouteKind::Loopback => "loopback",
        RouteKind::Tailscale => "tailscale",
        RouteKind::Tunnel => "tunnel",
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_settings(home: &Path, settings: &ReachSettings) -> std::io::Result<()> {
    let path = home.join(FILE);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    std::fs::rename(&tmp, &path)
}

/// Waits until `key` (read from the settings and the host's port) differs from `seen`; `None`
/// when the owner is gone.
pub(crate) async fn changed<K: PartialEq>(
    rx: &mut watch::Receiver<ReachSettings>,
    port_rx: &mut watch::Receiver<u16>,
    seen: &K,
    key: impl Fn(&ReachSettings, u16) -> K,
) -> Option<()> {
    loop {
        tokio::select! {
            r = rx.changed() => r.ok()?,
            r = port_rx.changed() => r.ok()?,
        }
        let now = key(&rx.borrow_and_update(), *port_rx.borrow_and_update());
        if now != *seen {
            return Some(());
        }
    }
}

/// Keeps `tailscale serve` pointed at the host port while the setting is on (T3's
/// `layerTailscaleServe`): checks the CLI, the tailnet's HTTPS capability and the root route's
/// holder, publishes, confirms the URL answers as this Ochre, and every 30 s takes back a route
/// left on a dead port. Turning it off removes the route when it is ours.
async fn tailscale_supervisor(reach: Arc<Reach>) {
    let mut rx = reach.subscribe();
    let mut port_rx = reach.subscribe_port();
    // The (serve port, host port) of a route this loop published.
    let mut published: Option<(u16, u16)> = None;
    loop {
        let settings = rx.borrow_and_update().clone();
        let host_port = *port_rx.borrow_and_update();
        let serve_port = settings.tailscale_port;
        let wanted = settings.tailscale && host_port != 0;
        if let Some((old_serve, old_host)) = published
            && (!wanted || old_serve != serve_port || old_host != host_port)
        {
            tailscale_release(&reach, old_serve, old_host).await;
            published = None;
        }
        if wanted {
            let key = (true, serve_port, host_port);
            tokio::select! {
                () = tailscale_run(&reach, serve_port, host_port, &mut published) => {}
                r = changed(&mut rx, &mut port_rx, &key, |s, p| (s.tailscale, s.tailscale_port, p)) => {
                    if r.is_none() { return; }
                    continue;
                }
            }
        } else {
            reach.update_status(|s| {
                s.tailscale = if settings.tailscale {
                    TailscaleState::Checking
                } else {
                    TailscaleState::Off
                }
            });
        }
        // Done (a failure retrying cannot fix) or idle: wait for the settings to move.
        tokio::select! {
            r = rx.changed() => if r.is_err() { return; },
            r = port_rx.changed() => if r.is_err() { return; },
        }
    }
}

/// Publishes the host and looks after the route until cancelled; returns by itself, with the
/// status saying why, on a failure that retrying cannot fix.
async fn tailscale_run(
    reach: &Arc<Reach>,
    serve_port: u16,
    host_port: u16,
    published: &mut Option<(u16, u16)>,
) {
    let cli = tailscale::Cli {
        bin: reach.tools().tailscale,
    };
    reach.update_status(|s| s.tailscale = TailscaleState::Checking);
    let fail = |state: TailscaleState| reach.update_status(|s| s.tailscale = state);
    let status = match cli.status().await {
        Ok(status) => status,
        Err(tailscale::Error::Spawn(_)) => return fail(TailscaleState::NotInstalled),
        Err(tailscale::Error::Exit { diagnostic, .. }) => {
            return fail(match diagnostic {
                Some(tailscale::Diagnostic::NotLoggedIn) => TailscaleState::NotLoggedIn,
                Some(tailscale::Diagnostic::NotRunning) => TailscaleState::NotRunning,
                Some(tailscale::Diagnostic::PermissionDenied) => TailscaleState::PermissionDenied,
                _ => TailscaleState::Failed {
                    message: "tailscale status failed".into(),
                },
            });
        }
        Err(e) => {
            return fail(TailscaleState::Failed {
                message: e.to_string(),
            });
        }
    };
    if status.running == Some(false) {
        return fail(TailscaleState::NotRunning);
    }
    let Some(name) = status.magic_dns_name.clone() else {
        return fail(TailscaleState::NoMagicDns);
    };
    if status.https_enabled == Some(false) {
        return fail(TailscaleState::HttpsDisabled);
    }
    let url = tailscale::base_url(&name, serve_port);
    let holder = |cli: tailscale::Cli| read_holder(cli, serve_port, host_port);
    // An unreadable Serve status is not a reason to leave the route off: publishing replaces only
    // the root handler of our own port, and a refused port fails below.
    if holder(cli.clone()).await == Some(tailscale::Holder::Other) {
        return fail(TailscaleState::PortBusy);
    }
    if let Err(e) = cli.serve(host_port, serve_port).await {
        return fail(match e {
            tailscale::Error::HttpsDisabled => TailscaleState::HttpsDisabled,
            tailscale::Error::Exit {
                diagnostic: Some(tailscale::Diagnostic::PermissionDenied),
                ..
            } => TailscaleState::PermissionDenied,
            tailscale::Error::Exit {
                diagnostic: Some(tailscale::Diagnostic::NotLoggedIn),
                ..
            } => TailscaleState::NotLoggedIn,
            tailscale::Error::Exit {
                diagnostic: Some(tailscale::Diagnostic::UnsupportedTarget),
                ..
            } => TailscaleState::Failed {
                message: "this Tailscale install can only proxy to localhost".into(),
            },
            other => TailscaleState::Failed {
                message: other.to_string(),
            },
        });
    }
    *published = Some((serve_port, host_port));
    tracing::info!(host_port, serve_port, "Tailscale Serve configured");
    reach.update_status(|s| s.tailscale = TailscaleState::Waiting { url: url.clone() });
    let timing = reach.timing();
    let mut verified = false;
    let mut tick = tokio::time::interval(timing.probe_every);
    let mut since_repair = Duration::ZERO;
    loop {
        tick.tick().await;
        if !verified {
            verified = reach.verify(&url).await;
            if verified {
                reach.update_status(|s| s.tailscale = TailscaleState::Serving { url: url.clone() });
            }
        }
        // Startup is not the only time the route can go stale: whoever finds it on a dead port
        // takes it back.
        since_repair += timing.probe_every;
        if since_repair >= timing.tailscale_every {
            since_repair = Duration::ZERO;
            if holder(cli.clone()).await == Some(tailscale::Holder::Dead)
                && cli.serve(host_port, serve_port).await.is_ok()
            {
                tracing::info!(host_port, serve_port, "Tailscale Serve repaired");
            }
            if verified && !reach.verify(&url).await {
                verified = false;
                reach.update_status(|s| s.tailscale = TailscaleState::Waiting { url: url.clone() });
            }
        }
    }
}

/// Who answers at the root of `serve_port` now; the check for a live port is a blocking connect.
async fn read_holder(
    cli: tailscale::Cli,
    serve_port: u16,
    host_port: u16,
) -> Option<tailscale::Holder> {
    let json = cli.serve_status().await.ok()?;
    tokio::task::spawn_blocking(move || {
        tailscale::holder(&json, serve_port, host_port, tailscale::is_listening)
    })
    .await
    .ok()
    .flatten()
}

/// Removes our route at `serve_port` unless another app holds it by now.
async fn tailscale_release(reach: &Arc<Reach>, serve_port: u16, host_port: u16) {
    let cli = tailscale::Cli {
        bin: reach.tools().tailscale,
    };
    if read_holder(cli.clone(), serve_port, host_port).await == Some(tailscale::Holder::Ours) {
        match cli.serve_off(serve_port).await {
            Ok(()) => tracing::info!(serve_port, "Tailscale Serve disabled"),
            Err(e) => tracing::warn!(error = %e, "could not turn Tailscale Serve off"),
        }
    } else {
        tracing::info!(
            serve_port,
            "Tailscale Serve left on: its root route is not ours"
        );
    }
}
