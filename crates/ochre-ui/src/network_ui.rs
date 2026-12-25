//! Settings → Sharing & access, the reachability rows (T3's `ConnectionsSettings`): Network access
//! with the addresses it listens on, Tailscale HTTPS, and the Cloudflare tunnel Ochre supervises.
//! Unlike T3's desktop these take effect at once; nothing restarts.

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use crate::motion::Switch;
use ochre_i18n::{jsx, t};
use ochre_wire::reach::{
    AddrKind, Candidate, NetworkProblem, Patch, Route, RouteKind, TailscaleState, Tunnel,
    TunnelState,
};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;

#[derive(Default)]
pub(crate) struct NetworkUi {
    /// The address list under the Network access row is open.
    pub(crate) expanded: bool,
    /// The adapters' addresses, read when the list opens (a scan per frame would be wasteful).
    addresses: Vec<Candidate>,
    confirm_network: bool,
    tailscale: Option<TailscaleDialog>,
    tunnel: Option<TunnelDialog>,
    pub(crate) error: Option<String>,
}

struct TailscaleDialog {
    port: TextEdit,
}

struct TunnelDialog {
    named: bool,
    token: TextEdit,
    hostname: TextEdit,
}

/// T3's names for the kinds of route.
pub(crate) fn route_label(kind: RouteKind) -> String {
    match kind {
        RouteKind::Loopback => t!("This machine"),
        RouteKind::Lan => t!("Local network"),
        RouteKind::Tailnet | RouteKind::Tailscale => t!("Tailscale"),
        RouteKind::Tunnel => t!("Cloudflare tunnel"),
    }
}

/// T3's `endpointShareHint`.
pub(crate) fn route_hint(route: &Route) -> String {
    match route.kind {
        RouteKind::Loopback => t!("Clients on this machine"),
        RouteKind::Lan => t!("Devices on the same network"),
        RouteKind::Tailnet | RouteKind::Tailscale => t!("Devices on your private network"),
        RouteKind::Tunnel => t!("Reachable from anywhere"),
    }
}

fn problem_text(p: &NetworkProblem) -> String {
    match p {
        NetworkProblem::NoAddress => t!("No private network address was found on this machine."),
        NetworkProblem::AddressGone { address } => {
            t!(
                "The address {address} is not on this machine right now.",
                address = address.clone()
            )
        }
        NetworkProblem::Bind { address, message } => t!(
            "Could not listen on {address}: {message}",
            address = address.clone(),
            message = message.clone()
        ),
        NetworkProblem::Host { message } => t!(
            "Could not listen on {address}: {message}",
            address = "127.0.0.1".to_owned(),
            message = message.clone()
        ),
    }
}

fn tailscale_text(state: &TailscaleState, port: u16) -> String {
    match state {
        TailscaleState::Off => {
            t!("Use Tailscale Serve to expose this backend through a MagicDNS HTTPS URL.")
        }
        TailscaleState::Checking => t!("Loading…"),
        TailscaleState::NotInstalled
        | TailscaleState::NotRunning
        | TailscaleState::NotLoggedIn
        | TailscaleState::NoMagicDns => {
            t!("Start Tailscale to set up HTTPS access through MagicDNS.")
        }
        TailscaleState::HttpsDisabled => t!(
            "Tailscale needs HTTPS certificates enabled for your tailnet (login.tailscale.com/admin/dns)."
        ),
        TailscaleState::PortBusy => t!(
            "Port {port} already serves another app. Pick another HTTPS port.",
            port = port
        ),
        TailscaleState::PermissionDenied => t!(
            "Tailscale could not publish Ochre: {message}",
            // Serve is the operator's; Ochre never asks for administrator rights itself.
            message = if cfg!(target_os = "linux") {
                "permission denied (`sudo tailscale set --operator=$USER`)".to_owned()
            } else {
                "permission denied".to_owned()
            }
        ),
        TailscaleState::Failed { message } => t!(
            "Tailscale could not publish Ochre: {message}",
            message = message.clone()
        ),
        TailscaleState::Waiting { url } => {
            t!("Waiting for {url} to answer…", url = url.clone())
        }
        TailscaleState::Serving { url } => url.clone(),
    }
}

fn tunnel_text(state: &TunnelState, host_port: u16) -> String {
    match state {
        TunnelState::Off => t!(
            "Reach this machine from anywhere through Cloudflare. Ochre starts and watches cloudflared for you."
        ),
        TunnelState::NotInstalled => t!("cloudflared was not found. Install it, then try again."),
        TunnelState::MissingToken => t!("A named tunnel needs its token."),
        TunnelState::Starting | TunnelState::Connecting => t!("Connecting to Cloudflare…"),
        TunnelState::Unreachable { .. } => t!(
            "Connected, but this address does not reach Ochre. Point the tunnel's service at http://localhost:{port}.",
            port = host_port
        ),
        TunnelState::Ready { url } => url.clone(),
        TunnelState::Failed { message } => {
            t!("The tunnel stopped: {message}", message = message.clone())
        }
    }
}

/// A settings row whose description is an element (the address list toggle sits in it).
fn row_with(kit: &Kit, title: String, description: El, control: El) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(24.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(description),
        )
        .child(control)
}

fn muted(kit: &Kit, s: String) -> El {
    text(s).font(kit.ty.small).color(kit.c.text_muted).wrap()
}

pub(crate) fn rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let reach = &state.access.data.net;
    let settings = &reach.settings;
    let status = &reach.status;
    let routes = &reach.routes;
    let ui = &state.access.network;
    let mut out = Vec::new();

    // Network access.
    let endpoints: Vec<&Route> = routes
        .iter()
        .filter(|r| {
            matches!(
                r.kind,
                RouteKind::Loopback | RouteKind::Lan | RouteKind::Tailnet
            )
        })
        .collect();
    let shown = endpoints.iter().find(|r| r.shareable).copied();
    let description = if let Some(problem) = status
        .network_error
        .as_ref()
        // Without its own port nothing is reachable, a tunnel or Tailscale included.
        .filter(|p| settings.network_access || matches!(p, NetworkProblem::Host { .. }))
    {
        text(problem_text(problem))
            .font(kit.ty.small)
            .color(kit.c.danger.fg)
            .wrap()
    } else if settings.network_access {
        // Refused until the owner allows plain HTTP: the hint says how, and the list stays in reach.
        let refused = shown.is_none() && endpoints.iter().any(|r| r.needs_plain_http());
        let hidden = endpoints.len() - usize::from(shown.is_some());
        let line = match shown {
            Some(route) => text(t!(
                "Reachable at {url}",
                url = route.url.trim_end_matches('/').to_owned()
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .truncate(),
            None if refused => muted(
                kit,
                t!(
                    "Other devices need HTTPS: turn on Tailscale HTTPS or a Cloudflare tunnel. On a network you trust, {command} allows plain HTTP.",
                    command = "`ochre auth insecure on`".to_owned()
                ),
            )
            .shrink(),
            None => text(t!("Exposed on all interfaces."))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        };
        let toggle = ((shown.is_some() || refused) && hidden > 0).then(|| {
            Button::new(if ui.expanded {
                t!("Hide")
            } else {
                format!("+{hidden}")
            })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|state: &mut AppState| state.network_toggle_list())
            .build(kit)
            .key("network-list-toggle")
        });
        row().gap(8.0).center_y().child(line).children(toggle)
    } else {
        muted(kit, t!("Limited to this machine."))
    };
    let on = settings.network_access;
    out.push(row_with(
        kit,
        t!("Network access"),
        description,
        Switch::new(on)
            .web()
            .label(t!("Enable network access"))
            .hide_label()
            .on_toggle(move |state: &mut AppState| {
                if on {
                    state.network_apply(Patch {
                        network_access: Some(false),
                        ..Patch::default()
                    });
                } else {
                    state.access.network.confirm_network = true;
                }
            })
            .build(kit)
            .key("network-switch"),
    ));
    if ui.expanded && settings.network_access {
        let default = reach.default_route().map(|r| r.id.clone());
        for route in &endpoints {
            out.push(endpoint_row(
                kit,
                route,
                default.as_deref() == Some(route.id.as_str()),
            ));
        }
        out.push(listen_on_row(
            kit,
            &ui.addresses,
            settings.interface.as_deref(),
        ));
    }

    // Tailscale HTTPS.
    let ts_on = settings.tailscale;
    out.push(row_with(
        kit,
        t!("Tailscale HTTPS"),
        muted(
            kit,
            tailscale_text(&status.tailscale, settings.tailscale_port),
        )
        .key(match status.tailscale {
            TailscaleState::Serving { .. } => "tailscale-ready",
            _ => "tailscale-status",
        }),
        Switch::new(ts_on)
            .web()
            .label(t!("Enable Tailscale HTTPS"))
            .hide_label()
            .on_toggle(move |state: &mut AppState| {
                if ts_on {
                    state.network_apply(Patch {
                        tailscale: Some(false),
                        ..Patch::default()
                    });
                } else {
                    let port = state.access.data.net.settings.tailscale_port;
                    state.access.network.tailscale = Some(TailscaleDialog {
                        port: TextEdit::new(port.to_string()),
                    });
                }
            })
            .build(kit)
            .key("tailscale-switch"),
    ));

    // Cloudflare tunnel.
    let tunnel_on = settings.tunnel != Tunnel::Off;
    out.push(row_with(
        kit,
        t!("Cloudflare tunnel"),
        // A headless script waits for the key: the connector answers in its own time.
        muted(kit, tunnel_text(&status.tunnel, status.host_port)).key(match status.tunnel {
            TunnelState::Ready { .. } => "tunnel-ready",
            _ => "tunnel-status",
        }),
        Switch::new(tunnel_on)
            .web()
            .label(t!("Enable Cloudflare tunnel"))
            .hide_label()
            .on_toggle(move |state: &mut AppState| {
                if tunnel_on {
                    state.network_apply(Patch {
                        tunnel: Some(Tunnel::Off),
                        ..Patch::default()
                    });
                } else {
                    state.access.network.tunnel = Some(TunnelDialog {
                        named: false,
                        token: TextEdit::default(),
                        hostname: TextEdit::default(),
                    });
                }
            })
            .build(kit)
            .key("tunnel-switch"),
    ));
    if let Some(error) = &ui.error {
        out.push(
            row().w_full().px(16.0).py(8.0).child(
                text(error.clone())
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap(),
            ),
        );
    }
    out
}

fn endpoint_row(kit: &Kit, route: &Route, is_default: bool) -> El {
    let id = route.id.clone();
    let mut actions = row().gap(8.0).center_y();
    if is_default {
        actions = actions.child(
            text(t!("Default", context = "default endpoint badge"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    } else if route.shareable {
        actions = actions.child(
            Button::new(jsx!("Set as default"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| {
                    state.network_apply(Patch {
                        default_route: Some(id.clone()),
                        ..Patch::default()
                    });
                })
                .build(kit)
                .key(format!("network-default-{}", route.id)),
        );
    }
    row()
        .key(format!("network-route-{}", route.id))
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(12.0)
                        .child(
                            text(route_label(route.kind))
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(route.url.trim_end_matches('/').to_owned())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate(),
                        ),
                )
                .child(
                    text(route_hint(route))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        )
        .child(actions)
}

/// Which address Network access listens on: every private one, or one of them.
fn listen_on_row(kit: &Kit, addresses: &[Candidate], chosen: Option<&str>) -> El {
    let choice = |label: String, ip: Option<String>, selected: bool, key: String| {
        Button::new(label)
            .variant(if selected {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Outline
            })
            .control_size(ControlSize::Small)
            .on_press(move |state: &mut AppState| {
                state.network_apply(Patch {
                    interface: Some(ip.clone().unwrap_or_default()),
                    ..Patch::default()
                });
            })
            .build(kit)
            .key(key)
    };
    let mut chips = row().gap(8.0).flex_wrap();
    chips = chips.child(choice(
        t!("Every private address"),
        None,
        chosen.is_none(),
        "network-interface-all".into(),
    ));
    for c in addresses {
        let ip = c.ip.to_string();
        chips = chips.child(choice(
            match c.kind {
                AddrKind::Lan => format!("{ip} ({})", c.iface),
                AddrKind::Tailnet => format!("{ip} (Tailscale)"),
            },
            Some(ip.clone()),
            chosen == Some(ip.as_str()),
            format!("network-interface-{ip}"),
        ));
    }
    row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(
            text(t!("Listen on"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(chips)
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let ui = &state.access.network;
    if ui.confirm_network {
        confirm_network(kit, overlays);
    } else if let Some(d) = &ui.tailscale {
        tailscale_dialog(d, kit, overlays);
    } else if let Some(d) = &ui.tunnel {
        tunnel_dialog(d, state.access.data.net.status.host_port, kit, overlays);
    }
}

fn footer(kit: &Kit, cancel: impl Fn(&mut AppState) + 'static, ok: El) -> El {
    row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(cancel)
                .build(kit)
                .key("network-cancel"),
        )
        .child(ok)
}

fn confirm_network(kit: &Kit, overlays: &mut Vec<El>) {
    let body = col().w_full().padding(16.0).child(muted(
        kit,
        t!("Let your other devices connect to Ochre over the network. Pair devices to give them access."),
    ));
    let ok = Button::new(t!("Enable"))
        .on_press(|state: &mut AppState| {
            state.access.network.confirm_network = false;
            state.network_apply(Patch {
                network_access: Some(true),
                ..Patch::default()
            });
        })
        .build(kit)
        .key("network-confirm");
    Dialog::new("network-confirm-dialog", t!("Enable network access?"))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.access.network.confirm_network = false)
        .child(body)
        .child(footer(
            kit,
            |state: &mut AppState| state.access.network.confirm_network = false,
            ok,
        ))
        .build(kit, overlays);
}

fn parse_port(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|p| *p >= 1)
}

fn tailscale_dialog(d: &TailscaleDialog, kit: &Kit, overlays: &mut Vec<El>) {
    let valid = parse_port(&d.port.text).is_some();
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(muted(
            kit,
            t!("Ochre will set up Tailscale Serve and ask Tailscale to proxy HTTPS traffic to this machine."),
        ))
        .child(
            TextInput::new(&d.port)
                .label(jsx!("HTTPS port"))
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .access
                        .network
                        .tailscale
                        .get_or_insert_with(|| TailscaleDialog {
                            port: TextEdit::default(),
                        })
                        .port
                })
                .build(kit)
                .key("tailscale-port"),
        )
        .children((!valid).then(|| {
            text(jsx!("Enter a port from 1 to 65535."))
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
        }));
    let ok = Button::new(t!("Enable"))
        .disabled(!valid)
        .on_press(|state: &mut AppState| {
            let Some(d) = state.access.network.tailscale.take() else {
                return;
            };
            if let Some(port) = parse_port(&d.port.text) {
                state.network_apply(Patch {
                    tailscale: Some(true),
                    tailscale_port: Some(port),
                    ..Patch::default()
                });
            }
        })
        .build(kit)
        .key("tailscale-enable");
    Dialog::new("tailscale-dialog", jsx!("Set up Tailscale HTTPS?"))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.access.network.tailscale = None)
        .child(body)
        .child(footer(
            kit,
            |state: &mut AppState| state.access.network.tailscale = None,
            ok,
        ))
        .build(kit, overlays);
}

fn tunnel_dialog(d: &TunnelDialog, host_port: u16, kit: &Kit, overlays: &mut Vec<El>) {
    let choice = |named: bool, title: String, help: String| {
        let selected = d.named == named;
        row()
            .key(if named {
                "tunnel-named"
            } else {
                "tunnel-quick"
            })
            .role("radio")
            .label(title.clone())
            .focusable(true)
            .w_full()
            .min_h(44.0)
            .px(8.0)
            .gap(10.0)
            .center_y()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                if let Some(d) = &mut state.access.network.tunnel {
                    d.named = named;
                }
            })
            .child(
                el().size(14.0, 14.0)
                    .radius(7.0)
                    .border(1.0, kit.c.text_muted)
                    .fill(if selected {
                        kit.c.text_base
                    } else {
                        rune::Color::TRANSPARENT
                    }),
            )
            .child(
                col()
                    .shrink()
                    .min_w(0.0)
                    .child(text(title).font(kit.ty.ui).color(kit.c.text_base))
                    .child(muted(kit, help)),
            )
    };
    let mut body = col()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .child(choice(
            false,
            t!("Quick tunnel"),
            t!("A temporary address that changes every time the tunnel starts."),
        ))
        .child(choice(
            true,
            t!("Named tunnel"),
            t!(
                "Your own Cloudflare tunnel. Point its public hostname at http://localhost:{port}.",
                port = host_port
            ),
        ));
    if d.named {
        body = body
            .child(
                TextInput::new(&d.token)
                    .label(t!("Tunnel token"))
                    .placeholder(t!("Tunnel token"))
                    .width(None)
                    .secure()
                    .on_edit(|state: &mut AppState| &mut tunnel_draft(state).token)
                    .build(kit)
                    .key("tunnel-token"),
            )
            .child(
                TextInput::new(&d.hostname)
                    .label(t!("Public hostname (optional)"))
                    .placeholder(t!("Public hostname (optional)"))
                    .width(None)
                    .on_edit(|state: &mut AppState| &mut tunnel_draft(state).hostname)
                    .build(kit)
                    .key("tunnel-hostname"),
            );
    }
    let ok = Button::new(t!("Enable"))
        .on_press(|state: &mut AppState| {
            let Some(d) = state.access.network.tunnel.take() else {
                return;
            };
            let token = Some(d.token.text.trim().to_owned()).filter(|t| !t.is_empty());
            let tunnel = if d.named {
                Tunnel::Named {
                    hostname: Some(d.hostname.text.trim().to_owned()).filter(|h| !h.is_empty()),
                }
            } else {
                Tunnel::Quick
            };
            state.network_apply(Patch {
                tunnel: Some(tunnel),
                tunnel_token: token,
                ..Patch::default()
            });
        })
        .build(kit)
        .key("tunnel-enable");
    Dialog::new("tunnel-dialog", t!("Set up Cloudflare tunnel"))
        .width(460.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.access.network.tunnel = None)
        .child(body)
        .child(footer(
            kit,
            |state: &mut AppState| state.access.network.tunnel = None,
            ok,
        ))
        .build(kit, overlays);
}

fn tunnel_draft(state: &mut AppState) -> &mut TunnelDialog {
    state
        .access
        .network
        .tunnel
        .get_or_insert_with(|| TunnelDialog {
            named: true,
            token: TextEdit::default(),
            hostname: TextEdit::default(),
        })
}

impl AppState {
    pub(crate) fn network_apply(&mut self, patch: Patch) {
        self.call_then::<ochre_wire::method::NetworkApply>(patch, |state, applied| {
            state.access.network.error = applied.err();
            state.access.read_at = f64::NEG_INFINITY;
        });
    }

    fn network_toggle_list(&mut self) {
        self.access.network.expanded = !self.access.network.expanded;
        if self.access.network.expanded {
            self.call_then::<ochre_wire::method::NetworkAddresses>(
                ochre_wire::Empty {},
                |state, addresses| state.access.network.addresses = addresses.unwrap_or_default(),
            );
        }
    }
}
