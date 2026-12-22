//! Reachability data (roadmap 7.5): the settings, status and routes the Network access rows and
//! the CLI show, and the change they send. Pure data and the route rules; the sockets and the
//! supervisors of Tailscale and `cloudflared` are `ochre-engine`'s `reach`.

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// The port `tailscale serve` publishes on unless the user chooses another.
pub const DEFAULT_TAILSCALE_PORT: u16 = 443;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AddrKind {
    /// The local network.
    Lan,
    /// Reached through Tailscale's adapter.
    Tailnet,
}

/// An address Ochre may listen on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Candidate {
    pub ip: Ipv4Addr,
    pub kind: AddrKind,
    pub iface: String,
}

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
            tailscale_port: DEFAULT_TAILSCALE_PORT,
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
    /// Listening for other devices, which are refused until the owner allows plain HTTP.
    pub fn needs_plain_http(&self) -> bool {
        !self.shareable && matches!(self.kind, RouteKind::Lan | RouteKind::Tailnet)
    }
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// The id prefix of a route kind (`lan:192.168.1.5`).
pub fn route_prefix(kind: RouteKind) -> &'static str {
    match kind {
        RouteKind::Lan => "lan",
        RouteKind::Tailnet => "tailnet",
        RouteKind::Loopback => "loopback",
        RouteKind::Tailscale => "tailscale",
        RouteKind::Tunnel => "tunnel",
    }
}
