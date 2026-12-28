//! What a person sees of the machines: the menu in the composer that switches, the
//! Environments of the Connections page with their dialogs, and the page of a machine that ended
//! the pairing. The sidebar's filter is in `machine_filter.rs`.
//! Words and structure are T3's (`SavedEnvironmentRows.tsx`, `AddEnvironmentDialog.tsx`,
//! `RenameEnvironmentDialog.tsx`). Nothing here shows until there is another machine, except the
//! section in Settings that adds the first.

use ochre_client::ConnectionState;
use ochre_client::machines::{Invite, Machine, MachineKey, Me, PairError, Terms};
use ochre_i18n::{jsx, t};
use ochre_wire::machine::MachineKind;
use ochre_wire::source_control::Cta;
use rune::{Color, El, Icon, PopupItem, PopupMenu, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Kit};

use crate::app::AppState;
use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use crate::icons;
use crate::layout::tap;
use crate::machines::Place;
use crate::machines_ssh as ssh;
use crate::palette::{Glyph, Row, Target, row_of};
use crate::projects::lucide_icon;
use crate::theme::Look;
use crate::view::glyph;

/// The dialogs about machines. They belong to the window, whichever machine is in front.
#[derive(Default)]
pub(crate) struct Ui {
    pub(crate) pair: Pair,
    rename: Option<MachineKey>,
    name: TextEdit,
    remove: Option<MachineKey>,
    pub(crate) questions: ssh::Questions,
    /// A removal or a new name is on its way.
    busy: bool,
    /// The open draft goes to another machine.
    pub(crate) moving: Option<crate::draft_machine::Moving>,
    pub(crate) moves: u64,
    /// The lists the sidebar's scope was last made whole for.
    pub(crate) scoped_at: u64,
    /// Its project is to be cloned on one.
    pub(crate) adding: Option<Box<crate::add_to_machine::Adding>>,
}

#[derive(Default)]
pub(crate) struct Pair {
    pub(crate) open: bool,
    /// The machine to pair again; `None` adds one.
    pub(crate) again: Option<MachineKey>,
    pub(crate) ssh: ssh::Ssh,
    pub(crate) host: TextEdit,
    pub(crate) code: TextEdit,
    /// How much was in both fields before the last change.
    typed: usize,
    pub(crate) admin: bool,
    /// The address is a plain `http` one, so the person is asked about it.
    asks_http: bool,
    accept_http: bool,
    pub(crate) busy: bool,
    pub(crate) problem: Option<(String, Option<String>)>,
}

/// How things are with a machine.
pub(crate) struct Status {
    pub(crate) words: String,
    pub(crate) bad: bool,
    /// What the person can do about it.
    pub(crate) help: Option<String>,
}

/// `front` has the machines, `state` is the one's own.
pub(crate) fn status(front: &AppState, state: &AppState, name: &str) -> Status {
    let says = |words, bad, help| Status { words, bad, help };
    match state.client.connection() {
        ConnectionState::Connected => says(t!("Connected"), false, None),
        ConnectionState::Connecting => says(t!("Connecting"), false, None),
        state if state.is_another_ochre() => says(another_ochre(), true, Some(another_words(name))),
        ConnectionState::Reconnecting { .. } => match front.ssh_problem(&state.place, name) {
            Some((words, bad, help)) => says(words, bad, Some(help)),
            None => says(
                t!("Offline"),
                false,
                Some(t!(
                    "{name} does not answer. Check that it is on and that Ochre runs there; it connects by itself then.",
                    name = name
                )),
            ),
        },
        ConnectionState::Refused(_) => says(
            t!("Not paired any more"),
            true,
            Some(t!(
                "{name} ended this computer's access. Pair it again to go on.",
                name = name
            )),
        ),
        ConnectionState::Incompatible { host, client } => says(
            t!("Client not supported"),
            true,
            Some(update_words(name, host < client)),
        ),
    }
}

/// What answers at a machine's address is not that machine.
pub(crate) fn another_ochre() -> String {
    t!("Another Ochre answers")
}

pub(crate) fn another_words(name: &str) -> String {
    t!(
        "Another Ochre answers at the address of {name}, for example because its data was reset there. Remove {name} here and pair it again.",
        name = name
    )
}

/// Which of the two has to be updated, for one that speaks another protocol version.
pub(crate) fn update_words(name: &str, it_is_older: bool) -> String {
    if it_is_older {
        t!(
            "Ochre on {name} is older than this one. Update it there.",
            name = name
        )
    } else {
        t!(
            "Ochre on {name} is newer than this one. Update Ochre on this computer.",
            name = name
        )
    }
}

/// What the machine at `place` is called where this computer stands among the others.
pub(crate) fn called(state: &AppState, place: &Place) -> String {
    let own = || Some(state.client.here().about()?.label).filter(|label| !label.is_empty());
    match place {
        None => own().unwrap_or_else(|| t!("This machine")),
        Some(_) => state.name_of(place),
    }
}

/// How things are with it in a word or two, and whether that is bad.
pub(crate) fn standing(state: &AppState, place: &Place) -> (String, bool) {
    match (place, state.at(place)) {
        (Some(_), Some(on)) => {
            let status = status(state, on, &state.name_of(place));
            (status.words, status.bad)
        }
        (Some(_), None) => (String::new(), false),
        (None, _) => (t!("This machine"), false),
    }
}

pub(crate) fn server_icon() -> &'static Icon {
    kind_icon(Some(MachineKind::Server))
}

fn kind_icon(kind: Option<MachineKind>) -> &'static Icon {
    let named = |name| lucide_icon(name).unwrap_or(&icons::MONITOR);
    match kind {
        Some(MachineKind::Desktop) => &icons::MONITOR,
        Some(MachineKind::Laptop) => named("laptop"),
        Some(MachineKind::Cloud) => named("cloud"),
        _ => named("server"),
    }
}

/// What went wrong in words a person can act on, and the machine's own for who wants them.
pub(crate) fn pair_words(error: &PairError, address: &str, name: &str) -> (String, Option<String>) {
    let plain = |words| (words, None);
    match error {
        PairError::NotALink => plain(t!(
            "This is not a pairing link. Copy the whole link from Settings > Sharing & access on the other computer."
        )),
        PairError::NotAnAddress => plain(t!(
            "This is not an address. Enter the one the other computer shows in Settings > Sharing & access."
        )),
        PairError::NoCode => plain(t!(
            "Enter the pairing code. Create one on the other computer, in Settings > Sharing & access."
        )),
        PairError::NotEncrypted => plain(t!(
            "This connection is not encrypted: others on the network could read it and use this computer's access. Use an address that starts with https, or accept that below."
        )),
        PairError::HttpNotAllowed => plain(t!(
            "The other computer takes encrypted connections only. Use an address that starts with https, such as its Tailscale one."
        )),
        PairError::Unreachable(detail) => (
            t!(
                "{address} did not answer. Check the address, that the computer is on, and that Ochre runs there with Network access or Tailscale turned on.",
                address = address
            ),
            Some(detail.clone()),
        ),
        PairError::NotOchre => plain(t!(
            "Something answered at {address}, but it is not Ochre. Check the address and its port.",
            address = address
        )),
        PairError::ThisComputer => plain(t!(
            "This is the computer you are using. Create the pairing code on the other one."
        )),
        PairError::AlreadyAdded(machine) => plain(t!(
            "This computer is already in the list as {name}. To renew its pairing, choose Pair again in its menu.",
            name = machine.shown()
        )),
        PairError::OtherMachine => plain(t!(
            "Another computer than {name} answered. Check the address, or add it as a new environment.",
            name = name
        )),
        // What the machine said about it is in its own language and adds nothing.
        PairError::Refused(_) => plain(t!(
            "The other computer did not accept the code. A code works once and expires, so create a new one there."
        )),
        PairError::NotSaved(error) => (
            t!("The pairing could not be saved on this computer."),
            Some(error.clone()),
        ),
        // `machines_ssh` has the words for these.
        PairError::Ssh(error) => plain(error.to_string()),
    }
}

impl AppState {
    /// Whether there is another machine to switch to.
    pub(crate) fn has_machines(&self) -> bool {
        self.fleet.as_ref().is_some_and(|f| !f.known.is_empty())
    }

    pub(crate) fn icon_of(&self, place: &Place) -> &'static Icon {
        let says = self.at(place).and_then(|s| s.client.about()?.kind);
        kind_icon(says.or_else(|| match place {
            Some(key) => self.fleet.as_ref()?.machine(key)?.kind,
            None => Some(MachineKind::Desktop),
        }))
    }

    /// Whether the machine in front lets this computer change its settings.
    pub(crate) fn may_manage(&self) -> bool {
        let machine = self
            .place
            .as_ref()
            .and_then(|key| self.fleet.as_ref()?.machine(key));
        machine.is_none_or(|m| m.scopes.contains(&ochre_wire::Scope::Admin))
    }

    /// Whether the machine in front no longer lets this computer in.
    pub(crate) fn pairing_ended(&self) -> bool {
        self.platform.paired() && matches!(self.client.connection(), ConnectionState::Refused(_))
    }

    /// Whether there is nothing of the machine in front to show: it no longer lets this computer
    /// in, or it is away and has never been loaded here.
    pub(crate) fn machine_blank(&self) -> bool {
        self.pairing_ended() || self.platform.paired() && !self.shell_known()
    }

    /// The menu of the switcher, under `anchor`.
    pub(crate) fn show_machines(&mut self, anchor: &'static str, tx: &mut Tx) {
        let places = self.places();
        let mut menu = PopupMenu::new();
        for (index, place) in places.iter().enumerate() {
            let name = self.name_of(place);
            let state = self.at(place).filter(|s| s.place.is_some());
            let away = state
                .map(|s| status(self, s, &name))
                .filter(|_| state.is_some_and(|s| !s.client.connection().is_connected()));
            let waiting = self.at(place).map_or(0, AppState::waiting_threads);
            let title = match away {
                Some(status) => format!("{name} \u{b7} {}", status.words),
                None if waiting > 0 => format!("{name} \u{b7} {}", waiting_words(waiting)),
                None => name,
            };
            menu = menu.item(
                PopupItem::new(format!("machine-{index}"), title).checked(*place == self.place),
            );
        }
        menu = menu
            .separator()
            .item(PopupItem::new("add", t!("Add environment")))
            .item(PopupItem::new("manage", t!("Manage environments")));
        self.show_menu(tx, menu, anchor, move |state, picked, tx| match picked {
            Some("add") => state.open_pairing(None, tx),
            Some("manage") => state.manage_machines(),
            Some(id) => {
                let index = id.strip_prefix("machine-").and_then(|n| n.parse().ok());
                if let Some(place) = index.and_then(|n: usize| places.get(n)) {
                    state.switch_to(place, tx);
                }
            }
            None => {}
        });
    }

    /// Settings > Connections.
    pub(crate) fn manage_machines(&mut self) {
        self.open_settings();
        self.select_settings_page(crate::settings_view::page_index("Connections"));
    }

    /// Opens "Add environment", or the same dialog for a machine to pair again.
    pub(crate) fn open_pairing(&mut self, again: Option<MachineKey>, tx: &mut Tx) {
        if self.fleet.is_none() || self.machines_ui.pair.busy {
            return;
        }
        let machine = again
            .as_ref()
            .and_then(|key| self.fleet.as_ref()?.machine(key));
        let mut pair = Pair {
            open: true,
            admin: machine.is_some_and(|m| m.scopes.contains(&ochre_wire::Scope::Admin)),
            ..Pair::default()
        };
        let mut field = "machine-host";
        if let Some(machine) = machine {
            match ssh::Ssh::of(machine) {
                Some(ssh) => (pair.ssh, field) = (ssh, "machine-ssh-host"),
                None => {
                    pair.host.replace_text(&machine.address);
                    field = "machine-code";
                }
            }
        }
        pair.again = again;
        self.machines_ui.pair = pair;
        self.read_ssh_hosts();
        tx.focus_when_shown(field, true);
    }

    /// A link that was pasted into either field fills both. One typed by hand waits for
    /// [`Self::pair_now`], or its code would be cut off after the first letter.
    fn pairing_typed(&mut self) {
        let pair = &mut self.machines_ui.pair;
        pair.problem = None;
        let before = pair.typed;
        pair.typed = pair.host.text.len() + pair.code.text.len();
        if pair.typed > before + '\u{10ffff}'.len_utf8() {
            self.pairing_split();
        }
    }

    fn pairing_split(&mut self) {
        let pair = &mut self.machines_ui.pair;
        let link = [&pair.host, &pair.code]
            .into_iter()
            .map(|field| field.text.trim())
            .find(|text| text.contains("/pair#"))
            .map(str::to_owned);
        if let Some((page, code)) = link.as_deref().and_then(|link| link.split_once("/pair#")) {
            pair.host.replace_text(page);
            pair.code.replace_text(code);
            pair.typed = pair.host.text.len() + pair.code.text.len();
        }
    }

    /// What this computer is to a machine it pairs with.
    pub(crate) fn as_client(&self) -> Me {
        let own = self.client.here();
        Me {
            home_id: own.home_id().unwrap_or_default(),
            label: own.about().map(|about| about.label),
        }
    }

    pub(crate) fn pair_now(&mut self) {
        if self.machines_ui.pair.ssh.on {
            return self.pair_over_ssh();
        }
        self.pairing_split();
        let Some(fleet) = &self.fleet else { return };
        let pair = &self.machines_ui.pair;
        if !pair.open || pair.busy {
            return;
        }
        let name = self.name_of(&pair.again);
        let address = pair.host.text.trim().to_owned();
        let invite = match Invite::from_parts(&address, &pair.code.text) {
            Ok(invite) => invite,
            Err(error) => {
                self.machines_ui.pair.problem = Some(pair_words(&error, &address, &name));
                return;
            }
        };
        let me = self.as_client();
        let terms = Terms {
            admin: pair.admin,
            accept_http: pair.accept_http,
            again: pair.again.clone(),
            authority: None,
        };
        let list = fleet.others.list.clone();
        let now = crate::view::now_millis();
        self.machines_ui.pair.busy = true;
        self.machines_ui.pair.problem = None;
        self.off_thread(
            move || list.pair(&invite, &me, &terms, now),
            move |state, done, _| {
                state.machines_ui.pair.asks_http |= matches!(done, Err(PairError::NotEncrypted));
                state.pairing_done(done, |error| Some(pair_words(error, &address, &name)));
            },
        );
    }

    pub(crate) fn pairing_done(
        &mut self,
        done: Result<Machine, PairError>,
        words: impl FnOnce(&PairError) -> Option<(String, Option<String>)>,
    ) {
        let pair = &mut self.machines_ui.pair;
        pair.busy = false;
        let machine = match done {
            Ok(machine) => machine,
            Err(error) => {
                pair.problem = words(&error);
                return;
            }
        };
        let again = pair.again.is_some();
        *pair = Pair::default();
        self.read_machines(move |state, tx| {
            let place = Some(machine.key.clone());
            let name = state.name_of(&place);
            if again {
                state.on_machine(&place, tx, |state, _| state.client.reconnect());
                state.toast(
                    t!("{name} is paired again", name = name),
                    None,
                    false,
                    Cta::None,
                );
                return;
            }
            state.toast_with(
                jsx!("Environment added"),
                Some(t!(
                    "The environment is saved and will reconnect on app startup."
                )),
                false,
                vec![(
                    t!("Switch to {name}", name = name),
                    crate::fanout::ToastAction::ShowMachine(place),
                )],
            );
        });
    }

    fn open_rename(&mut self, key: MachineKey, tx: &mut Tx) {
        let ui = &mut *self.machines_ui;
        ui.name = TextEdit::default();
        if let Some(name) = self
            .fleet
            .as_ref()
            .and_then(|f| f.machine(&key))
            .map(Machine::shown)
        {
            ui.name.replace_text(name);
        }
        ui.rename = Some(key);
        tx.focus_when_shown("machine-name", true);
    }

    fn rename_now(&mut self) {
        let (Some(fleet), Some(key)) = (&self.fleet, self.machines_ui.rename.take()) else {
            return;
        };
        let (list, name) = (
            fleet.others.list.clone(),
            self.machines_ui.name.text.trim().to_owned(),
        );
        self.off_thread(
            move || list.rename(&key, &name),
            |state, done, _| match done {
                Ok(()) => state.read_machines(|_, _| {}),
                Err(error) => state.toast(
                    t!("The environment could not be renamed"),
                    Some(error.to_string()),
                    true,
                    Cta::None,
                ),
            },
        );
    }

    fn remove_now(&mut self) {
        let (Some(fleet), Some(key)) = (&self.fleet, self.machines_ui.remove.clone()) else {
            return;
        };
        if std::mem::replace(&mut self.machines_ui.busy, true) {
            return;
        }
        let list = fleet.others.list.clone();
        let name = self.name_of(&Some(key.clone()));
        self.off_thread(
            move || list.remove(&key),
            move |state, done, _| {
                state.machines_ui.busy = false;
                state.machines_ui.remove = None;
                match done {
                    Ok(true) => {}
                    Ok(false) => state.toast(
                        t!("{name} was removed here only", name = name),
                        Some(t!(
                            "It did not answer, so it still lists this computer. Revoke it there, in Settings > Sharing & access."
                        )),
                        true,
                        Cta::None,
                    ),
                    Err(error) => state.toast(
                        t!("Could not remove backend"),
                        Some(error.to_string()),
                        true,
                        Cta::None,
                    ),
                }
                state.read_machines(|_, _| {});
            },
        );
    }

    fn show_machine_menu(&mut self, key: MachineKey, tx: &mut Tx) {
        let menu = PopupMenu::new()
            .item(PopupItem::new("rename", jsx!("Rename\u{2026}")))
            .item(PopupItem::new("pair", t!("Pair again\u{2026}")))
            .separator()
            .item(PopupItem::new("remove", t!("Remove from this device\u{2026}")).symbol("danger"));
        let anchor = format!("machine-more-{key}");
        self.show_menu(tx, menu, anchor, move |state, picked, tx| match picked {
            Some("rename") => state.open_rename(key, tx),
            Some("pair") => state.open_pairing(Some(key), tx),
            Some("remove") => state.machines_ui.remove = Some(key),
            _ => {}
        });
    }
}

fn waiting_words(count: usize) -> String {
    t!(
        "{count, plural, one {{count} thread waits for you} other {{count} threads wait for you}}",
        count = count
    )
}

fn dot(color: Color) -> El {
    el().size(7.0, 7.0).radius(3.5).fill(color)
}

/// The switcher over the page of a narrow window whose machine has nothing to show: the machine
/// in front, and whether another one waits.
pub(crate) fn switcher(state: &AppState, look: &Look) -> Option<El> {
    if !state.has_machines() {
        return None;
    }
    let (kit, side) = (&look.kit, &look.side);
    let elsewhere = state.place.is_some();
    let name = state.name_of(&state.place);
    let status = elsewhere.then(|| status(state, state, &name));
    let away = status
        .as_ref()
        .filter(|_| !state.client.connection().is_connected());
    let waiting: usize = state
        .places()
        .iter()
        .filter(|place| **place != state.place)
        .filter_map(|place| state.at(place))
        .map(AppState::waiting_threads)
        .sum();
    let mut help = t!("Showing {name}. Press to switch.", name = name.as_str());
    if let Some(more) = away.and_then(|s| s.help.as_ref()) {
        help = format!("{help}\n{more}");
    }
    let button = row()
        .key("machine-switcher")
        .role("button")
        .label(t!("Environment: {name}", name = name.as_str()))
        .help(help)
        .focusable(true)
        .w_full()
        .h(tap(32.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .fill(if elsewhere {
            side.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover(side.row_hover)
        .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
            state.show_machines("machine-switcher", tx);
        })
        .child(glyph(state.icon_of(&state.place), 16.0, side.icon))
        .child(
            text(name)
                .font(kit.ty.ui_medium)
                .color(side.fg)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .children(away.map(|s| {
            text(s.words.clone())
                .key(if s.help.is_some() { "machine-away" } else { "machine-connecting" })
                .font(kit.ty.small)
                .color(if s.bad { kit.c.danger.fg } else { side.muted })
                .truncate()
                .shrink()
                .min_w(0.0)
        }))
        .child(el().grow(1.0))
        .children((waiting > 0).then(|| {
            row()
                .key("machines-waiting")
                .gap(5.0)
                .center_y()
                .label(t!(
                    "{count, plural, one {{count} thread waits for you elsewhere} other {{count} threads wait for you elsewhere}}",
                    count = waiting
                ))
                .child(dot(kit.c.warning.fg))
                .child(
                    text(waiting.to_string())
                        .font(kit.ty.small_medium)
                        .color(side.muted),
                )
        }))
        .child(glyph(&icons::CHEVRONS_UP_DOWN, 14.0, side.icon));
    Some(
        row()
            .w_full()
            .px(crate::sidebar::INSET)
            .pb(4.0)
            .child(button),
    )
}

/// The palette's rows for switching.
pub(crate) fn palette_rows(state: &AppState) -> Vec<Row> {
    if state.fleet.is_none() {
        return Vec::new();
    }
    let others = state.places().into_iter().filter(|p| *p != state.place);
    let mut rows: Vec<Row> = others
        .map(|place| {
            let name = state.name_of(&place);
            row_of(
                t!("Switch to {name}", name = name),
                Glyph::Icon(state.icon_of(&place)),
                Target::Machine(place),
            )
            .keywords("switch environment machine computer host remote show")
        })
        .collect();
    rows.push(
        row_of(
            t!("Add environment"),
            Glyph::Icon(kind_icon(Some(MachineKind::Server))),
            Target::AddMachine,
        )
        .keywords("add pair connect environment machine computer host remote"),
    );
    rows
}

/// The page of a machine there is nothing to show of ([`AppState::machine_blank`]): why, and what
/// to do about it.
pub(crate) fn blank(state: &AppState, kit: &Kit) -> El {
    let name = state.name_of(&state.place);
    let ended = state.pairing_ended();
    let (title, about) = match state.client.connection() {
        ConnectionState::Refused(_) => (
            t!("{name} is not paired any more", name = name.as_str()),
            Some(t!(
                "It ended this computer's access. What it showed here was deleted; nothing on it changed. Create a new pairing code there, in Settings > Sharing & access, to go on."
            )),
        ),
        ConnectionState::Connecting | ConnectionState::Connected => {
            (t!("Connecting to {name}...", name = name.as_str()), None)
        }
        state if state.is_another_ochre() => (another_ochre(), Some(another_words(&name))),
        ConnectionState::Reconnecting { .. } => (
            t!("{name} is offline", name = name.as_str()),
            status(state, state, &name).help,
        ),
        ConnectionState::Incompatible { .. } => {
            (t!("Client not supported"), status(state, state, &name).help)
        }
    };
    let waiting = about.is_none();
    let key = state.place.clone();
    let again = ended.then(|| {
        Button::new(t!("Pair again"))
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_pairing(key.clone(), tx);
            })
            .build(kit)
            .key("machine-ended-pair")
    });
    let retry = (!waiting).then(|| {
        Button::new(if ended {
            t!("Try again")
        } else {
            t!("Retry now")
        })
        .variant(ButtonVariant::Outline)
        .on_press(|state: &mut AppState| state.try_again())
        .build(kit)
        .key("machine-ended-retry")
    });
    col()
        .key("machine-ended")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .center()
        .padding(24.0)
        .gap(12.0)
        .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
        .children(about.map(|about| {
            text(about)
                .align(rune::Align::Center)
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .max_w(420.0)
                .wrap()
        }))
        .children((!waiting).then(|| row().gap(8.0).children(again).children(retry)))
}

/// Settings > Connections > Environments.
pub(crate) fn section(state: &AppState, kit: &Kit) -> Option<El> {
    let fleet = state.fleet.as_ref()?;
    crate::settings_search::claim(&t!("Environments"));
    let head = row()
        .w_full()
        .px(4.0)
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(t!("Environments"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(t!(
                        "Your other computers with Ochre. The sidebar lists the threads of all of them."
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
                ),
        )
        .child(
            Button::new(jsx!("Add environment"))
                .icon(&icons::PLUS)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.open_pairing(None, tx))
                .build(kit)
                .key("machine-add"),
        );
    let rows = if fleet.known.is_empty() {
        vec![empty(kit)]
    } else {
        std::iter::once(here_row(state, kit))
            .chain(fleet.known.iter().map(|m| machine_row(state, m, kit)))
            .collect()
    };
    Some(
        col()
            .w_full()
            .gap(8.0)
            .child(head)
            .child(crate::settings_view::section_card(kit, rows)),
    )
}

fn empty(kit: &Kit) -> El {
    col()
        .key("machines-empty")
        .w_full()
        .items_center()
        .px(16.0)
        .py(24.0)
        .gap(4.0)
        .child(
            text(jsx!("No saved remote environments"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(t!(
                "Click \u{201c}Add environment\u{201d} to pair another environment."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
        )
}

fn show_button(state: &AppState, place: Place, name: &str, kit: &Kit) -> El {
    if state.place == place {
        return text(t!("In this window"))
            .font(kit.ty.small)
            .color(kit.c.text_muted);
    }
    let key = format!("machine-show-{}", place_slug(&place));
    Button::new(t!("Switch", context = "to another computer"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.bring_forward(&place, tx);
        })
        .build(kit)
        .label(t!("Switch to {name}", name = name))
        .key(key)
}

pub(crate) fn place_slug(place: &Place) -> String {
    place
        .as_ref()
        .map_or_else(|| "here".to_owned(), MachineKey::to_string)
}

/// An icon, a name, a line about it and what can be done (T3's `EnvironmentRow`).
fn environment_row(
    state: &AppState,
    place: &Place,
    line: El,
    help: Option<El>,
    controls: El,
    kit: &Kit,
) -> El {
    row()
        .key(format!("machine-row-{}", place_slug(place)))
        .flex_wrap()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(glyph(state.icon_of(place), 18.0, kit.c.icon_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(180.0)
                .gap(2.0)
                .child(
                    text(state.name_of(place))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(line)
                .children(help),
        )
        .child(controls)
}

fn here_row(state: &AppState, kit: &Kit) -> El {
    let label = state
        .client
        .here()
        .about()
        .map(|about| about.label)
        .unwrap_or_default();
    environment_row(
        state,
        &None,
        text(label)
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .truncate(),
        None,
        show_button(state, None, &t!("This machine"), kit),
        kit,
    )
}

fn machine_row(state: &AppState, machine: &Machine, kit: &Kit) -> El {
    let place = Some(machine.key.clone());
    let name = machine.shown();
    let (line, help, retry, ended) = match state.at(&place) {
        Some(on) => {
            let connection = on.client.connection();
            let status = status(state, on, name);
            let color = if status.bad {
                kit.c.danger.fg
            } else {
                kit.c.text_muted
            };
            let line = row()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(format!("{} \u{b7}", ssh::address(machine)))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(text(status.words).font(kit.ty.small).color(color));
            let help = status.help.map(|words| {
                let words = text(words).font(kit.ty.small).color(color).wrap();
                match &connection {
                    ConnectionState::Reconnecting { error, .. } if !error.is_empty() => {
                        words.help(error.clone())
                    }
                    _ => words,
                }
            });
            let ended = matches!(connection, ConnectionState::Refused(_));
            let retry = !ended
                && !matches!(
                    connection,
                    ConnectionState::Connected | ConnectionState::Connecting
                );
            (line, help, retry, ended)
        }
        None => (text(ssh::address(machine)), None, false, false),
    };
    let (pair, more, retried) = (machine.key.clone(), machine.key.clone(), place.clone());
    let controls = row()
        .gap(8.0)
        .center_y()
        .children(ended.then(|| {
            Button::new(t!("Pair again"))
                .control_size(ControlSize::Small)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_pairing(Some(pair.clone()), tx);
                })
                .build(kit)
                .key(format!("machine-pair-{}", machine.key))
        }))
        .children(retry.then(|| {
            Button::new(t!("Retry now"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.may_ask(&retried);
                    state.on_machine(&retried, tx, |state, _| state.client.reconnect());
                })
                .build(kit)
                .key(format!("machine-retry-{}", machine.key))
        }))
        .child(show_button(state, place.clone(), name, kit))
        .child(
            el().key(format!("machine-more-{}", machine.key))
                .role("button")
                .label(t!("More actions for {label}", label = name))
                .help(t!("More actions for {label}", label = name))
                .size(tap(28.0), tap(28.0))
                .center()
                .radius(kit.radius.sm)
                .focusable(true)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.show_machine_menu(more.clone(), tx);
                })
                .child(glyph(&icons::ELLIPSIS, 15.0, kit.c.icon_muted)),
        );
    environment_row(state, &place, line, help, controls, kit)
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.fleet.is_none() {
        return;
    }
    let ui = &*state.machines_ui;
    // One at a time: what is asked belongs to what the other one is doing.
    if ui.questions.any() {
        ssh::question_dialog(&ui.questions, kit, overlays);
    } else if ui.pair.open {
        pair_dialog(state, &ui.pair, kit, overlays);
    }
    crate::add_to_machine::dialog(state, kit, overlays);
    if ui.rename.is_some() {
        rename_dialog(ui, kit, overlays);
    }
    if let Some(key) = &ui.remove {
        remove_dialog(&state.name_of(&Some(key.clone())), ui.busy, kit, overlays);
    }
}

pub(crate) fn footer(kit: &Kit, busy: bool, close: fn(&mut AppState), action: El) -> El {
    row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .disabled(busy)
                .on_press(close)
                .build(kit)
                .key("machine-cancel"),
        )
        .child(action)
}

pub(crate) fn field(kit: &Kit, label: String, input: El) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(text(label).font(kit.ty.small_medium).color(kit.c.text_base))
        .child(input)
}

/// A choice with a line under it; the whole row presses.
fn choice(
    kit: &Kit,
    key: &'static str,
    on: bool,
    title: &str,
    help: String,
    toggle: fn(&mut Pair),
) -> El {
    row()
        .key(key)
        .role("checkbox")
        .label(title)
        .focusable(true)
        .w_full()
        .min_h(36.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| toggle(&mut state.machines_ui.pair))
        .child(Checkbox::new(on).label(title).hide_label().build(kit))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(kit.ty.ui).color(kit.c.text_base).wrap())
                .child(text(help).font(kit.ty.small).color(kit.c.text_muted).wrap()),
        )
}

fn pair_dialog(state: &AppState, pair: &Pair, kit: &Kit, overlays: &mut Vec<El>) {
    let over_ssh = pair.ssh.on;
    let host = TextInput::private(&pair.host)
        .label(jsx!("Host"))
        .placeholder("backend.example.com")
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.machines_ui.pair.host)
        .on_change(|state: &mut AppState, _| state.pairing_typed())
        .on_submit(|state: &mut AppState, _: &mut Tx| state.pair_now())
        .build(kit)
        .key("machine-host");
    let code = TextInput::private(&pair.code)
        .label(jsx!("Pairing code"))
        .placeholder(t!("PAIRCODE"))
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.machines_ui.pair.code)
        .on_change(|state: &mut AppState, _| state.pairing_typed())
        .on_submit(|state: &mut AppState, _: &mut Tx| state.pair_now())
        .build(kit)
        .key("machine-code");
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(ssh::modes(pair, kit))
        .children(over_ssh.then(|| ssh::fields(pair, kit)))
        .children((!over_ssh).then(|| field(kit, jsx!("Host"), host)))
        .children((!over_ssh).then(|| field(kit, jsx!("Pairing code"), code)))
        .children((!over_ssh).then(|| {
            text(jsx!(
                "Paste a full pairing URL here to fill both fields automatically."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap()
        }))
        .child(choice(
            kit,
            "machine-admin",
            pair.admin,
            &t!("Also manage this computer"),
            if over_ssh {
                t!("Change its settings and who may use it.")
            } else {
                t!(
                    "Change its settings and who may use it. The pairing link must allow \u{201c}{permission}\u{201d} too.",
                    permission = t!("Manage access")
                )
            },
            |pair| pair.admin = !pair.admin,
        ))
        .children(pair.problem.as_ref().map(|(words, detail)| {
            col()
                .key("machine-problem")
                .role("alert")
                .w_full()
                .gap(4.0)
                .child(
                    text(words.clone())
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .wrap(),
                )
                .children(detail.as_ref().filter(|d| !d.is_empty()).map(|detail| {
                    text(detail.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap_anywhere()
                }))
        }))
        .children((pair.asks_http && !over_ssh).then(|| {
            choice(
                kit,
                "machine-http",
                pair.accept_http,
                &t!("Connect without encryption"),
                t!("Only on a network where you trust everyone."),
                |pair| pair.accept_http = !pair.accept_http,
            )
        }));
    let (title, about, action) = match &pair.again {
        Some(_) => {
            let name = state.name_of(&pair.again);
            (
                t!("Pair {name} again", name = name),
                if over_ssh {
                    t!("Ochre signs in over SSH and pairs again. Drafts and the list stay.")
                } else {
                    t!(
                        "Create a pairing link on it, in Settings > Sharing & access, and enter it here. Drafts and the list stay."
                    )
                },
                t!("Pair again"),
            )
        }
        None => (
            t!("Add Environment"),
            if over_ssh {
                t!(
                    "Ochre has to be installed on the other computer. It is started there when it does not run."
                )
            } else {
                t!(
                    "On the other computer, open Ochre's Settings > Sharing & access and create a pairing link."
                )
            },
            t!("Add environment"),
        ),
    };
    let empty = if over_ssh {
        pair.ssh.host.text.trim().is_empty()
    } else {
        pair.host.text.trim().is_empty() && pair.code.text.trim().is_empty()
    };
    let action = Button::new(if pair.busy {
        t!("Adding\u{2026}")
    } else {
        action
    })
    .disabled(pair.busy || empty)
    .on_press(AppState::pair_now)
    .build(kit)
    .key("machine-pair");
    Dialog::new("machine-pair-dialog", title)
        .description(about)
        .width(460.0)
        .fit()
        .open(true)
        .close_disabled(pair.busy)
        .on_close(ssh::close)
        .child(body)
        .child(footer(kit, pair.busy && !over_ssh, ssh::close, action))
        .build(kit, overlays);
}

fn rename_dialog(ui: &Ui, kit: &Kit, overlays: &mut Vec<El>) {
    let close = |state: &mut AppState| state.machines_ui.rename = None;
    let input = TextInput::new(&ui.name)
        .label(jsx!("Name"))
        .placeholder(t!("Machine name"))
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.machines_ui.name)
        .on_submit(|state: &mut AppState, _: &mut Tx| state.rename_now())
        .build(kit)
        .key("machine-name");
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .child(field(kit, jsx!("Name"), input))
        .child(
            text(t!(
                "Only on this computer. Leave it empty for the name the other computer gives itself."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
        );
    let save = Button::new(t!("Save"))
        .on_press(AppState::rename_now)
        .build(kit)
        .key("machine-rename-save");
    Dialog::new("machine-rename-dialog", jsx!("Rename environment"))
        .width(420.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(body)
        .child(footer(kit, false, close, save))
        .build(kit, overlays);
}

fn remove_dialog(name: &str, busy: bool, kit: &Kit, overlays: &mut Vec<El>) {
    let close = |state: &mut AppState| state.machines_ui.remove = None;
    let remove = Button::new(if busy {
        t!("Removing\u{2026}")
    } else {
        t!("Remove")
    })
    .variant(ButtonVariant::Danger)
    .disabled(busy)
    .on_press(AppState::remove_now)
    .build(kit)
    .key("machine-remove");
    Dialog::new(
        "machine-remove-dialog",
        t!("Remove {name} from this device?", name = name),
    )
    .description(t!(
        "This forgets its pairing and what is kept of it here, unsent drafts included. Its threads and files stay on it."
    ))
    .width(420.0)
    .fit()
    .open(true)
    .close_disabled(busy)
    .on_close(close)
    .child(footer(kit, busy, close, remove))
    .build(kit, overlays);
}
