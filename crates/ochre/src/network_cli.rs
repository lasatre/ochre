//! `ochre network ...` (T3's `t3 serve --lan`, `--tailscale-serve` and `t3 pair --tailscale`):
//! Network access, Tailscale HTTPS and the Cloudflare tunnel of the running Ochre. They talk to
//! the owner's `/api/network` with `endpoint.json`'s token, from this machine only: network
//! exposure is decided where Ochre runs, never by a paired device.

use anyhow::{Context, bail};
use clap::Subcommand;
use ochre_engine::reach::{
    NetworkProblem, Patch, ReachStatus, Route, TailscaleState, Tunnel, TunnelState, View, tailscale,
};
use serde_json::Value;

#[derive(Subcommand)]
pub enum NetworkCmd {
    /// What is listening, the addresses a device can use and what Tailscale and the tunnel are doing.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Listen on this machine's private network addresses as well as loopback (saved). Every
    /// private address, or just `--interface <ip>`.
    On {
        #[arg(long)]
        interface: Option<String>,
    },
    /// Listen on loopback only; connections from the network are closed.
    Off,
    /// Publish Ochre at its MagicDNS HTTPS address with `tailscale serve`.
    #[command(subcommand)]
    Tailscale(TailscaleCmd),
    /// A Cloudflare tunnel Ochre starts and supervises (needs `cloudflared`).
    #[command(subcommand)]
    Tunnel(TunnelCmd),
    /// Which address pairing links use unless told otherwise: a route id from `status`, or
    /// `auto` for the first shareable one.
    Default { route: String },
}

#[derive(Subcommand)]
pub enum TailscaleCmd {
    On {
        /// The HTTPS port to publish on.
        #[arg(long, default_value_t = tailscale::DEFAULT_PORT)]
        port: u16,
    },
    Off,
}

#[derive(Subcommand)]
pub enum TunnelCmd {
    /// A throwaway `*.trycloudflare.com` address, new at every start.
    Quick,
    /// Your own Cloudflare tunnel. The token comes from `OCHRE_TUNNEL_TOKEN`, or from standard
    /// input with `--token-stdin`, or the one already stored. Point the tunnel's public hostname
    /// at the host port `status` shows.
    Named {
        /// The public hostname, when the tunnel's configuration does not report it.
        #[arg(long)]
        hostname: Option<String>,
        #[arg(long)]
        token_stdin: bool,
    },
    Off,
}

/// A plain-HTTP call to the owner's host routes.
fn request(
    endpoint: &ochre_mcp::Endpoint,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let builder = ureq::http::Request::builder()
        .method(method)
        .uri(format!("http://127.0.0.1:{}{path}", endpoint.port))
        .header("authorization", format!("Bearer {}", endpoint.token))
        .header("content-type", "application/json");
    let mut response = agent.run(builder.body(body.map(|b| b.to_string()).unwrap_or_default())?)?;
    let status = response.status();
    let text = response.body_mut().read_to_string()?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    if !status.is_success() {
        bail!(
            "{}",
            value["message"]
                .as_str()
                .map_or_else(|| format!("the owner answered {status}"), str::to_owned)
        );
    }
    Ok(value)
}

pub fn view(endpoint: &ochre_mcp::Endpoint) -> anyhow::Result<View> {
    Ok(serde_json::from_value(request(
        endpoint,
        "GET",
        "/api/network",
        None,
    )?)?)
}

pub fn change(endpoint: &ochre_mcp::Endpoint, patch: &Patch) -> anyhow::Result<View> {
    Ok(serde_json::from_value(request(
        endpoint,
        "POST",
        "/api/network",
        Some(serde_json::to_value(patch)?),
    )?)?)
}

pub fn tailscale_text(state: &TailscaleState) -> String {
    match state {
        TailscaleState::Off => "off".into(),
        TailscaleState::Checking => "checking".into(),
        TailscaleState::NotInstalled => "the tailscale command was not found; install Tailscale".into(),
        TailscaleState::NotRunning => "Tailscale is not running; start it".into(),
        TailscaleState::NotLoggedIn => "Tailscale is signed out; sign in".into(),
        TailscaleState::HttpsDisabled => "the tailnet has not enabled HTTPS certificates (https://login.tailscale.com/admin/dns)".into(),
        TailscaleState::NoMagicDns => "this machine has no MagicDNS name; enable MagicDNS on the tailnet".into(),
        TailscaleState::PortBusy => "the HTTPS port already serves another app; pick another with --port".into(),
        TailscaleState::PermissionDenied => "Tailscale refused: this user may not change Serve (on Linux: `sudo tailscale set --operator=$USER`)".into(),
        TailscaleState::Failed { message } => format!("failed: {message}"),
        TailscaleState::Waiting { url } => format!("{url} (published; waiting for it to answer, the first use can take a moment while Tailscale provisions certificates)"),
        TailscaleState::Serving { url } => format!("{url} (answers as this Ochre)"),
    }
}

pub fn tunnel_text(state: &TunnelState) -> String {
    match state {
        TunnelState::Off => "off".into(),
        TunnelState::NotInstalled => {
            "the cloudflared command was not found; install it (".to_owned()
                + if cfg!(windows) {
                    "winget install Cloudflare.cloudflared"
                } else {
                    "https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/"
                }
                + ")"
        }
        TunnelState::MissingToken => "a named tunnel needs its token".into(),
        TunnelState::Starting => "starting".into(),
        TunnelState::Connecting => "connecting to Cloudflare".into(),
        TunnelState::Unreachable { url } => format!(
            "{url} (connected, but that name does not reach Ochre; point the tunnel's service at the host port)"
        ),
        TunnelState::Ready { url } => format!("{url} (answers as this Ochre)"),
        TunnelState::Failed { message } => format!("failed: {message}"),
    }
}

pub fn problem_text(p: &NetworkProblem) -> String {
    match p {
        NetworkProblem::NoAddress => "No private network address was found on this machine.".into(),
        NetworkProblem::AddressGone { address } => {
            format!("The address {address} is not on this machine right now.")
        }
        NetworkProblem::Bind { address, message } => {
            format!("Could not listen on {address}: {message}")
        }
        NetworkProblem::Host { message } => format!("Could not listen: {message}"),
    }
}

/// The ways to an address another device can use, HTTPS first.
const TURN_ON: &str = "`ochre network tailscale on` or `ochre network tunnel quick`; on a network you trust, `ochre network on` with `ochre auth insecure on` allows plain HTTP";

fn describe(view: &View) -> String {
    let ReachStatus {
        host_port,
        network_error,
        tailscale,
        tunnel,
        ..
    } = &view.status;
    let mut out = String::new();
    out += &format!(
        "Network access: {}\n",
        if view.settings.network_access {
            match &view.settings.interface {
                Some(ip) => format!("on, only {ip}"),
                None => "on, every private address".to_owned(),
            }
        } else {
            "off (this machine only)".to_owned()
        }
    );
    if let Some(e) = network_error {
        out += &format!("  problem: {}\n", problem_text(e));
    }
    out += &format!("Host port: {host_port}\n");
    out += &format!("Tailscale HTTPS: {}\n", tailscale_text(tailscale));
    out += &format!("Cloudflare tunnel: {}\n", tunnel_text(tunnel));
    out += "Routes:\n";
    let default = view.default_route().map(|r| r.id.clone());
    for r in &view.routes {
        out += &format!(
            "  {:<22} {:<18} {}{}{}\n",
            r.id,
            r.label(),
            r.url,
            if r.shareable {
                ""
            } else if r.needs_plain_http() {
                "  (plain HTTP, refused; see `ochre auth insecure`)"
            } else {
                "  (this machine only)"
            },
            if default.as_deref() == Some(r.id.as_str()) {
                "  [default]"
            } else {
                ""
            }
        );
    }
    if view.default_route().is_none() {
        out += &format!("  No shareable route yet: turn on {TURN_ON}.\n");
    }
    out.trim_end().to_owned()
}

pub async fn run(cmd: NetworkCmd) -> anyhow::Result<()> {
    let endpoint = crate::owner::connect().await?;
    let mut patch = Patch::default();
    match cmd {
        NetworkCmd::Status { json } => {
            let v = view(&endpoint)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("{}", describe(&v));
            }
            return Ok(());
        }
        NetworkCmd::On { interface } => {
            patch.network_access = Some(true);
            patch.interface = Some(interface.unwrap_or_default());
        }
        NetworkCmd::Off => patch.network_access = Some(false),
        NetworkCmd::Tailscale(TailscaleCmd::On { port }) => {
            patch.tailscale = Some(true);
            patch.tailscale_port = Some(port);
        }
        NetworkCmd::Tailscale(TailscaleCmd::Off) => patch.tailscale = Some(false),
        NetworkCmd::Tunnel(TunnelCmd::Quick) => patch.tunnel = Some(Tunnel::Quick),
        NetworkCmd::Tunnel(TunnelCmd::Off) => patch.tunnel = Some(Tunnel::Off),
        NetworkCmd::Tunnel(TunnelCmd::Named {
            hostname,
            token_stdin,
        }) => {
            let token = if token_stdin {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                    .context("reading the token from standard input")?;
                Some(text)
            } else {
                std::env::var("OCHRE_TUNNEL_TOKEN").ok()
            };
            patch.tunnel_token = token.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
            patch.tunnel = Some(Tunnel::Named { hostname });
        }
        NetworkCmd::Default { route } => {
            patch.default_route = Some(if route == "auto" {
                String::new()
            } else {
                route
            });
        }
    }
    let v = change(&endpoint, &patch)?;
    println!("{}", describe(&v));
    Ok(())
}

/// The URL a pairing link points at: `--url`, else `--route`, else the default route. With none
/// shareable it is an error unless the loopback address is all that was asked for: a link that
/// only works on this machine is not handed out as if it were shareable.
pub fn pairing_base(
    endpoint: &ochre_mcp::Endpoint,
    url: Option<String>,
    route: Option<&str>,
    tailscale: bool,
) -> anyhow::Result<(String, Option<Route>)> {
    if let Some(url) = url {
        return Ok((url, None));
    }
    if tailscale {
        change(
            endpoint,
            &Patch {
                tailscale: Some(true),
                ..Patch::default()
            },
        )?;
        // Serve provisions a certificate on first use; wait for the route to answer.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let v = view(endpoint)?;
            if let Some(r) = v.route("tailscale") {
                return Ok((r.url.clone(), Some(r.clone())));
            }
            match &v.status.tailscale {
                TailscaleState::Waiting { .. } | TailscaleState::Checking
                    if std::time::Instant::now() < deadline => {}
                other => bail!("Tailscale HTTPS is not ready: {}", tailscale_text(other)),
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    let v = view(endpoint)?;
    let found = match route {
        // Asked for by name, this machine's own address is fine (a browser on this machine).
        Some("loopback") => v
            .routes
            .iter()
            .find(|r| r.kind == ochre_engine::reach::RouteKind::Loopback)
            .cloned()
            .context("the host is not listening yet")?,
        Some(name) => v.route(name).cloned().with_context(|| {
            format!("no shareable route called '{name}'; see `ochre network status`")
        })?,
        None => match v.default_route() {
            Some(r) => r.clone(),
            None => {
                let local = v
                    .routes
                    .iter()
                    .find(|r| r.kind == ochre_engine::reach::RouteKind::Loopback);
                bail!(
                    "no address another device can use is available{}. Turn one on with {TURN_ON}, or pass --url.",
                    local.map_or(String::new(), |r| format!(
                        " ({} only works on this machine)",
                        r.url
                    ))
                )
            }
        },
    };
    Ok((found.url.clone(), Some(found)))
}
