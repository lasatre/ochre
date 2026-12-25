//! Settings → Sharing & access (T3's `ConnectionsSettings` and `AuthorizedClientsSettings`): the
//! pairing links and paired clients of this machine, with Revoke, and a dialog that makes a link
//! with chosen permissions and shows it as a QR code.

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_i18n::format::{Civil, Formats};
use ochre_i18n::{jsx, t};
use ochre_wire::pairing_url;
use ochre_wire::{CreatedGrant, GrantInfo, Scope, SessionInfo};
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Kit};

use crate::app::AppState;
use crate::layout::tap;

/// The permissions a link can carry, in the order the dialog lists them.
const CHOICES: [Scope; 4] = [Scope::Read, Scope::Operate, Scope::Files, Scope::Admin];

#[derive(Default)]
pub(crate) struct AccessPage {
    /// What the page shows, read from the host while it is open (it needs the owner).
    pub(crate) data: AccessData,
    pub(crate) read_at: f64,
    pub(crate) dialog: Option<GrantDialog>,
    pub(crate) created: Option<Box<Created>>,
    pub(crate) error: Option<String>,
    pub(crate) network: Box<crate::network_ui::NetworkUi>,
}

#[derive(Default)]
pub(crate) struct AccessData {
    pub(crate) list: ochre_wire::AccessList,
    pub(crate) net: ochre_wire::reach::View,
}

pub(crate) struct GrantDialog {
    label: TextEdit,
    scopes: [bool; 4],
}

impl Default for GrantDialog {
    fn default() -> Self {
        // T3's "Standard": everything but handing out access.
        Self {
            label: TextEdit::default(),
            scopes: [true, true, true, false],
        }
    }
}

/// A link just made: its secret is only here, once.
pub(crate) struct Created {
    grant: CreatedGrant,
    url: String,
    qr: Vec<bool>,
    width: usize,
    /// The routes the link can point at (T3's "Reach this machine via"); empty when none is
    /// shareable.
    options: Vec<Choice>,
    selected: usize,
}

struct Choice {
    label: String,
    detail: String,
    base: String,
}

impl Created {
    /// Points the link and its QR code at option `index`.
    fn choose(&mut self, index: usize) {
        let Some(choice) = self.options.get(index) else {
            return;
        };
        let url = pairing_url(&choice.base, &self.grant.secret);
        if let Ok(code) = qrcode::QrCode::new(url.as_bytes()) {
            self.width = code.width();
            self.qr = code
                .to_colors()
                .into_iter()
                .map(|c| c == qrcode::Color::Dark)
                .collect();
            self.url = url;
            self.selected = index;
        }
    }
}

fn scope_name(scope: Scope) -> String {
    match scope {
        Scope::Read => t!("Read"),
        Scope::Operate => t!("Operate"),
        Scope::Files => t!("Files"),
        Scope::Admin => t!("Manage access"),
        // Only the owner holds it: no session or link ever lists it.
        Scope::Owner => scope.name().to_owned(),
    }
}

fn scope_help(scope: Scope) -> String {
    match scope {
        Scope::Read => t!("See projects, threads, diffs and terminal screens."),
        Scope::Operate => t!("Send messages, answer approvals and type in terminals."),
        Scope::Files => t!("Read the files of a thread's folder."),
        Scope::Admin => jsx!("This client can create or revoke access for other devices."),
        Scope::Owner => String::new(),
    }
}

fn when(at: i64) -> String {
    use chrono::{Datelike, TimeZone, Timelike};
    chrono::Local
        .timestamp_millis_opt(at)
        .single()
        .map_or_else(String::new, |d| {
            Formats::current().date_time(Civil {
                year: d.year(),
                month: d.month() as u8,
                day: d.day() as u8,
                hour: d.hour() as u8,
                minute: d.minute() as u8,
            })
        })
}

/// T3's scope count label, "3 scopes".
fn scope_count(scopes: &[Scope]) -> String {
    t!(
        "{count, plural, one {{count} scope} other {{count} scopes}}",
        count = scopes.len()
    )
}

fn base_url(state: &AppState) -> Option<String> {
    let url = &state.endpoint.as_ref()?.url;
    Some(url.strip_suffix("/mcp").unwrap_or(url).to_owned())
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let list = state.access.data.list.clone();
    // How the host is reached is set on the host.
    let network = if state.page().is_some() {
        Vec::new()
    } else {
        crate::network_ui::rows(state, kit)
    };
    let network = std::iter::once(name_row(state, kit))
        .chain(network)
        .collect();

    let mut rows = vec![
        row()
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(8.0)
            .justify_end()
            .child(
                Button::new(t!("Revoke others"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(list.sessions.is_empty())
                    .on_press(|state: &mut AppState| {
                        state.access_revoke_others();
                    })
                    .build(kit)
                    .key("access-revoke-others"),
            )
            .child(
                Button::new(jsx!("Create link"))
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| {
                        state.access.dialog = Some(GrantDialog::default());
                        state.access.error = None;
                    })
                    .build(kit)
                    .key("access-create-link"),
            ),
    ];
    if let Some(error) = &state.access.error {
        rows.push(
            row().w_full().px(16.0).py(8.0).child(
                text(error.clone())
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap(),
            ),
        );
    }
    for grant in &list.grants {
        rows.push(grant_row(grant, kit));
    }
    for session in &list.sessions {
        rows.push(session_row(session, kit));
    }
    if list.grants.is_empty() && list.sessions.is_empty() {
        rows.push(
            row().w_full().px(16.0).py(14.0).child(
                text(jsx!("No pairing links or client sessions."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    let own = crate::connection_ui::sign_out_row(state, kit);
    col()
        .w_full()
        .gap(24.0)
        .children(
            own.map(|row| crate::settings_view::section(kit, &t!("This browser"), "", vec![row])),
        )
        .child(crate::settings_view::section(
            kit,
            &t!("Sharing & access"),
            "",
            network,
        ))
        .child(crate::settings_view::section(
            kit,
            &t!("Authorized clients"),
            "",
            rows,
        ))
}

/// What other devices call this computer (T3's "Rename environment").
fn name_row(state: &AppState, kit: &Kit) -> El {
    let name = TextInput::private(&state.settings_edits.environment_name)
        .label(t!("Machine name"))
        .placeholder(t!("Machine name"))
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.environment_name)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit)
        .key("access-machine-name");
    crate::settings_view::settings_row(
        kit,
        &t!("Machine name"),
        Some(&t!(
            "What your other devices call this computer. Anyone who has its address can read it. Leave empty to use the computer's own name."
        )),
        name,
    )
}

/// A browser cannot keep a copy out of the clipboard's history or clear it later, so rune refuses
/// a secret copy there; the link works once and briefly, and a copy is what was asked for.
fn copy_link(url: &str, tx: &mut Tx) {
    if cfg!(target_arch = "wasm32") {
        tx.copy(url.to_owned());
    } else {
        let _ = tx.copy_secret(url.to_owned(), std::time::Duration::from_secs(60));
    }
}

fn scope_chips(scopes: &[Scope], kit: &Kit) -> El {
    text(format!(
        "{} · {}",
        scope_count(scopes),
        scopes
            .iter()
            .map(|s| scope_name(*s))
            .collect::<Vec<_>>()
            .join(", ")
    ))
    .font(kit.ty.small)
    .color(kit.c.text_muted)
    .wrap()
}

fn grant_row(grant: &GrantInfo, kit: &Kit) -> El {
    let id = grant.id.clone();
    row()
        .key(format!("access-grant-{}", grant.id))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(crate::broadcast::private(
                    text(grant.label.clone().unwrap_or_else(|| t!("Pairing link")))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                ))
                .child(
                    text(t!("Link created at {time}", time = when(grant.created_at)))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .child(scope_chips(&grant.scopes, kit))
                .child(
                    text(jsx!("Create a new link to share from this client."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        )
        .children((!crate::broadcast::hides_private()).then(|| {
            Button::new(t!("Revoke"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.access_revoke_grant(&id))
                .build(kit)
                .key(format!("access-revoke-grant-{}", grant.id))
        }))
}

fn session_row(session: &SessionInfo, kit: &Kit) -> El {
    let id = session.id.clone();
    row()
        .key(format!("access-session-{}", session.id))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(crate::broadcast::private(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(session.label.clone().unwrap_or_else(|| t!("Client")))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(t!(
                        "Last connected at {time}",
                        time = when(session.last_seen)
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                )
                .child(scope_chips(&session.scopes, kit)),
        ))
        // Revoking blind could cut off the wrong one.
        .children((!crate::broadcast::hides_private()).then(|| {
            Button::new(t!("Revoke"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.access_revoke_session(&id))
                .build(kit)
                .key(format!("access-revoke-session-{}", session.id))
        }))
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    crate::network_ui::dialogs(state, kit, overlays);
    if let Some(created) = &state.access.created {
        link_dialog(created, kit, overlays);
    } else if let Some(dialog) = &state.access.dialog {
        create_dialog(dialog, kit, overlays);
    }
}

fn create_dialog(dialog: &GrantDialog, kit: &Kit, overlays: &mut Vec<El>) {
    let mut scopes = col().w_full().gap(6.0);
    for (index, scope) in CHOICES.into_iter().enumerate() {
        let on = dialog.scopes[index];
        scopes = scopes.child(
            row()
                .key(format!("access-scope-{}", scope.name()))
                .role("checkbox")
                .label(scope_name(scope))
                .focusable(true)
                .w_full()
                .min_h(36.0)
                .px(8.0)
                .gap(10.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    if let Some(d) = &mut state.access.dialog {
                        d.scopes[index] = !d.scopes[index];
                    }
                })
                .child(
                    Checkbox::new(on)
                        .label(scope_name(scope))
                        .hide_label()
                        .build(kit),
                )
                .child(
                    col()
                        .shrink()
                        .min_w(0.0)
                        .child(
                            text(scope_name(scope))
                                .font(kit.ty.ui)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(scope_help(scope))
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .wrap(),
                        ),
                ),
        );
    }
    let none = !dialog.scopes.iter().any(|s| *s);
    let presets = row()
        .gap(8.0)
        .child(
            Button::new(jsx!("Read only"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| {
                    if let Some(d) = &mut state.access.dialog {
                        d.scopes = [true, false, false, false];
                    }
                })
                .build(kit)
                .key("access-preset-read"),
        )
        .child(
            Button::new(t!("Standard", context = "standard permission preset"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| {
                    if let Some(d) = &mut state.access.dialog {
                        d.scopes = [true, true, true, false];
                    }
                })
                .build(kit)
                .key("access-preset-standard"),
        );
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(
            TextInput::private(&dialog.label)
                .label(jsx!("Client label (optional)"))
                .placeholder(t!("e.g. Living room iPad"))
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .access
                        .dialog
                        .get_or_insert_with(GrantDialog::default)
                        .label
                })
                .build(kit)
                .key("access-label"),
        )
        .child(
            col()
                .gap(2.0)
                .child(
                    text(jsx!("Permissions"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(jsx!("Limit what the paired client can do."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        )
        .child(presets)
        .child(scopes)
        .children(none.then(|| {
            text(jsx!("Select at least one permission."))
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
        }));
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.access.dialog = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Create link"))
                .disabled(none)
                .on_press(|state: &mut AppState| state.access_create_link())
                .build(kit)
                .key("access-create"),
        );
    Dialog::new("access-create-dialog", jsx!("Create pairing link"))
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.access.dialog = None)
        .child(body)
        .child(footer)
        .build(kit, overlays);
}

/// Whether `url` names the device that opens it (loopback) or none at all (a wildcard address),
/// so that no other device can open it (T3's `resolveCurrentOriginPairingUrl`).
fn names_this_device(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    if name == "localhost" || name.ends_with(".localhost") {
        return true;
    }
    name.parse::<std::net::IpAddr>().is_ok_and(|ip| {
        let ip = ip.to_canonical();
        ip.is_loopback() || ip.is_unspecified()
    })
}

fn link_dialog(created: &Created, kit: &Kit, overlays: &mut Vec<El>) {
    let unit = 4.0;
    let mut grid = col().gap(0.0);
    for y in 0..created.width {
        let mut line = row().gap(0.0);
        let mut x = 0;
        while x < created.width {
            let dark = created.qr[y * created.width + x];
            let start = x;
            while x < created.width && created.qr[y * created.width + x] == dark {
                x += 1;
            }
            line = line.child(el().size((x - start) as f32 * unit, unit).fill(if dark {
                rune::Color::BLACK
            } else {
                rune::Color::WHITE
            }));
        }
        grid = grid.child(line);
    }
    // The quiet zone a scanner needs.
    let qr = el()
        .padding(unit * 4.0)
        .fill(rune::Color::WHITE)
        .radius(kit.radius.md)
        .help(t!("Pairing link. Scan to open on another device"))
        .child(grid);
    let url = created.url.clone();
    let mut picker = col().w_full().gap(6.0);
    if created.options.len() > 1 {
        picker = picker.child(
            text(jsx!("Reach this machine via"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
        for (index, choice) in created.options.iter().enumerate() {
            let selected = index == created.selected;
            picker =
                picker.child(
                    row()
                        .key(format!("access-route-{index}"))
                        .role("radio")
                        .label(choice.label.clone())
                        .focusable(true)
                        .w_full()
                        .min_h(tap(36.0))
                        .px(8.0)
                        .gap(10.0)
                        .center_y()
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press(move |state: &mut AppState| {
                            if let Some(c) = &mut state.access.created {
                                c.choose(index);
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
                        .child(text(choice.label.clone()).font(kit.ty.ui_medium).color(
                            if selected {
                                kit.c.text_base
                            } else {
                                kit.c.text_muted
                            },
                        ))
                        .child(
                            text(choice.detail.clone())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate(),
                        ),
                );
        }
    }
    let local_only = created.options.is_empty();
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .items_center()
        .child(picker)
        // Nothing to scan when no other device can open the link.
        .children((!names_this_device(&created.url)).then(|| crate::broadcast::private(qr)))
        .child(crate::broadcast::private(
            text(created.url.clone())
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .selectable(true),
        ))
        .children(local_only.then(|| {
            text(t!(
                "This machine only. Turn on Network access, Tailscale HTTPS or a Cloudflare tunnel to share a link."
            ))
            .font(kit.ty.small)
            .color(kit.c.danger.fg)
            .wrap()
        }))
        .child(
            text(t!(
                "Works once and expires at {time}. Treat it like a password.",
                time = when(created.grant.expires_at)
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
        );
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Copy link"))
                .variant(ButtonVariant::Outline)
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                    copy_link(&url, tx);
                })
                .build(kit)
                .key("access-copy-link"),
        )
        .child(
            Button::new(jsx!("Done"))
                .on_press(|state: &mut AppState| state.access.created = None)
                .build(kit)
                .key("access-done"),
        );
    Dialog::new(
        "access-link-dialog",
        created
            .grant
            .label
            .clone()
            .unwrap_or_else(|| t!("Pairing link")),
    )
    .width(420.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.access.created = None)
    .child(body)
    .child(footer)
    .build(kit, overlays);
}

impl AppState {
    fn access_create_link(&mut self) {
        let Some(dialog) = self.access.dialog.take() else {
            return;
        };
        let scopes: Vec<Scope> = CHOICES
            .into_iter()
            .zip(dialog.scopes)
            .filter_map(|(scope, on)| on.then_some(scope))
            .collect();
        let label = Some(dialog.label.text.clone()).filter(|l| !l.trim().is_empty());
        let client = self.client.clone();
        self.ask_then(
            async move {
                let grant = client
                    .call::<ochre_wire::method::AccessCreateGrant>(ochre_wire::CreateGrantParams {
                        label,
                        scopes,
                    })
                    .await
                    .map_err(|e| e.message())?;
                let view = client
                    .call::<ochre_wire::method::NetworkViewRead>(ochre_wire::Empty {})
                    .await
                    .unwrap_or_default();
                Ok::<_, String>((grant, view))
            },
            |state, made| match made {
                Ok((grant, view)) => state.access_link_created(grant, view),
                Err(e) => state.access.error = Some(e),
            },
        );
    }

    fn access_link_created(&mut self, grant: CreatedGrant, view: ochre_wire::reach::View) {
        let default = view.default_route().map(|r| r.id.clone());
        let options: Vec<Choice> = view
            .routes
            .iter()
            .filter(|r| r.shareable)
            .map(|r| Choice {
                label: crate::network_ui::route_label(r.kind),
                detail: format!(
                    "{} \u{b7} {}",
                    r.url
                        .trim_start_matches("http://")
                        .trim_start_matches("https://")
                        .trim_end_matches('/'),
                    crate::network_ui::route_hint(r)
                ),
                base: r.url.clone(),
            })
            .collect();
        let selected = view
            .routes
            .iter()
            .filter(|r| r.shareable)
            .position(|r| Some(&r.id) == default.as_ref())
            .unwrap_or(0);
        // With nothing shareable the link still works on this machine (the browser pane
        // of another app, a test); the dialog says so rather than hiding it.
        let (base, options) = match options.get(selected) {
            Some(c) => (c.base.clone(), options),
            None => (
                base_url(self).unwrap_or_else(|| "http://127.0.0.1".into()),
                Vec::new(),
            ),
        };
        let mut created = Created {
            url: pairing_url(&base, &grant.secret),
            grant,
            qr: Vec::new(),
            width: 0,
            options,
            selected,
        };
        match qrcode::QrCode::new(created.url.as_bytes()) {
            Ok(code) => {
                created.width = code.width();
                created.qr = code
                    .to_colors()
                    .into_iter()
                    .map(|c| c == qrcode::Color::Dark)
                    .collect();
                self.access.created = Some(Box::new(created));
            }
            Err(e) => self.access.error = Some(e.to_string()),
        }
    }

    fn access_revoke_session(&mut self, id: &str) {
        self.call_then::<ochre_wire::method::AccessRevokeSession>(
            ochre_wire::IdParams { id: id.to_owned() },
            |state, revoked| state.access_revoked(revoked.map(|_| ())),
        );
    }

    fn access_revoke_grant(&mut self, id: &str) {
        self.call_then::<ochre_wire::method::AccessRevokeGrant>(
            ochre_wire::IdParams { id: id.to_owned() },
            |state, revoked| state.access_revoked(revoked.map(|_| ())),
        );
    }

    fn access_revoke_others(&mut self) {
        self.call_then::<ochre_wire::method::AccessRevokeOthers>(
            ochre_wire::Empty {},
            |state, revoked| state.access_revoked(revoked.map(|_| ())),
        );
    }

    fn access_revoked(&mut self, result: Result<(), String>) {
        if let Err(e) = result {
            self.access.error = Some(e);
        }
        self.access.read_at = f64::NEG_INFINITY;
    }

    /// Reads the page's data from the host (it needs the owner: the list holds who is paired)
    /// once a second while the page is open, and at once after a change.
    pub(crate) fn access_tick(&mut self, tx: &mut rune::Tx) -> bool {
        let open = self.settings_open
            && self.settings_page == crate::settings_view::page_index("Sharing & access");
        if !open {
            return false;
        }
        if self.clock - self.access.read_at >= 1.0 {
            self.access.read_at = self.clock;
            let client = self.client.clone();
            self.ask_then(
                async move {
                    let list = client
                        .call::<ochre_wire::method::AccessListMethod>(ochre_wire::Empty {})
                        .await
                        .unwrap_or_default();
                    let net = client
                        .call::<ochre_wire::method::NetworkViewRead>(ochre_wire::Empty {})
                        .await
                        .unwrap_or_default();
                    AccessData { list, net }
                },
                |state, data| state.access.data = data,
            );
            tx.wake_at(self.clock + 1.0);
            return false;
        }
        tx.wake_at(self.access.read_at + 1.0);
        false
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_link_no_other_device_can_open_has_no_code_to_scan() {
        for url in [
            "http://127.0.0.1:4000/pair#x",
            "http://127.8.0.1/pair",
            "http://localhost:80/pair",
            "http://app.localhost./pair",
            "http://0.0.0.0:4000/pair",
            "http://[::1]:4000/pair",
            "http://[::]/pair",
            "http://[::ffff:127.0.0.1]:4000/pair",
        ] {
            assert!(super::names_this_device(url), "{url}");
        }
        for url in [
            "http://192.168.1.20:4000/pair#x",
            "https://pc.tail1234.ts.net/pair",
            "http://[fd7a::1]:4000/pair",
            "https://localhost.example.com/pair",
        ] {
            assert!(!super::names_this_device(url), "{url}");
        }
    }
}
