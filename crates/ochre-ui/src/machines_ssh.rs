//! A machine that is reached with nothing but `ssh` (`ochre_client::ssh`): the other half of "Add
//! environment", and what `ssh` asks the person meanwhile. Words are T3's where it has them
//! (`AddEnvironmentDialog.tsx`, `SshPasswordPromptDialog.tsx`).

use std::collections::VecDeque;
use std::sync::Arc;

use ochre_client::machines::{Machine, PairError, Terms};
use ochre_client::ssh::{self, BadTarget, Cancel, Kind, Question, Target, Told};
use ochre_i18n::{jsx, t};
use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, WithTx};
use crate::broadcast::{self, TextInput};
use crate::dialog::Dialog;
use crate::machines::Place;
use crate::machines_ui::{Pair, field, pair_words, update_words};

/// How many names of the config are offered at once.
const OFFERED: usize = 6;

/// What "Add environment" has for SSH.
#[derive(Default)]
pub(crate) struct Ssh {
    pub(crate) on: bool,
    pub(crate) host: TextEdit,
    port: TextEdit,
    /// The names in the person's `ssh` config.
    hosts: Vec<String>,
    cancel: Option<Cancel>,
}

/// What `ssh` waits for, in the order it asked.
#[derive(Default)]
pub(crate) struct Questions {
    waiting: VecDeque<Question>,
    answer: TextEdit,
}

impl Questions {
    /// The one to show. A key that waits to be touched holds no question up.
    fn first(&self) -> Option<&Question> {
        let asks = |question: &&Question| question.kind != Kind::Touch;
        let first = self.waiting.iter().find(asks);
        first.or_else(|| self.waiting.front())
    }

    fn shown(&self) -> Option<u64> {
        Some(self.first()?.id)
    }

    pub(crate) fn any(&self) -> bool {
        self.first().is_some()
    }

    /// Takes one out, with what was typed if it was the one on the screen.
    fn take(&mut self, id: u64) -> Option<(Question, String)> {
        let at = self.waiting.iter().position(|question| question.id == id)?;
        let typed = if self.shown() == Some(id) {
            std::mem::take(&mut std::mem::take(&mut self.answer).text)
        } else {
            String::new()
        };
        Some((self.waiting.remove(at)?, typed))
    }
}

impl Ssh {
    /// For a machine that is paired again.
    pub(crate) fn of(machine: &Machine) -> Option<Self> {
        let target = machine.ssh()?;
        let mut ssh = Self {
            on: true,
            ..Self::default()
        };
        ssh.host.replace_text(target.to_string());
        Some(ssh)
    }

    fn matching(&self) -> Vec<String> {
        let typed = self.host.text.trim().to_lowercase();
        let fits = |host: &&String| {
            let host = host.to_lowercase();
            host.contains(&typed) && host != typed
        };
        let found = self.hosts.iter().filter(fits);
        found.take(OFFERED).cloned().collect()
    }
}

fn target_words(error: BadTarget) -> String {
    match error {
        BadTarget::Empty => t!("SSH host or alias is required."),
        BadTarget::NotAHost => t!(
            "This is not a host. Enter a name from your SSH config, or an address such as {example}.",
            example = "user@192.168.1.20"
        ),
        BadTarget::NotAPort => t!("SSH port must be between 1 and 65535."),
    }
}

/// What went wrong on the way to `host`, and the words of `ssh` for who wants them.
fn ssh_words(error: &ssh::Error, host: &str) -> (String, Option<String>) {
    let plain = |words| (words, None);
    match error {
        ssh::Error::NoSsh if cfg!(windows) => plain(t!(
            "This computer has no ssh program. Add \u{201c}OpenSSH Client\u{201d} in the optional features of Windows."
        )),
        ssh::Error::NoSsh => plain(t!(
            "This computer has no ssh program. Install the OpenSSH client."
        )),
        ssh::Error::Cancelled => plain(t!("The sign-in was cancelled.")),
        ssh::Error::AsksForSignIn => plain(t!(
            "{host} asks for a password or a code. Choose \u{201c}{action}\u{201d} to sign in.",
            host = host,
            action = t!("Retry now")
        )),
        ssh::Error::NotLetIn(detail) => (
            t!(
                "{host} did not accept the sign-in. Check the user name and the key or password.",
                host = host
            ),
            Some(detail.clone()),
        ),
        ssh::Error::UnknownKey => plain(t!(
            "The key of {host} is not among this computer's known hosts. Try again to check it. If your SSH config allows known hosts only, add it to them first.",
            host = host
        )),
        ssh::Error::KeyChanged(detail) => (
            t!(
                "The key of {host} has changed, so Ochre did not connect. Another computer may be answering in its place. If {host} was set up anew, remove its old key from your known hosts and try again.",
                host = host
            ),
            Some(detail.clone()),
        ),
        ssh::Error::Unreachable(detail) => (
            t!(
                "{host} did not answer. Check the name, that the computer is on, and that it accepts SSH connections.",
                host = host
            ),
            Some(detail.clone()),
        ),
        ssh::Error::NoOchre => plain(t!(
            "Ochre was not found on {host}. Install it there, then try again.",
            host = host
        )),
        ssh::Error::OldOchre => plain(update_words(host, true)),
        ssh::Error::NewOchre => plain(update_words(host, false)),
        ssh::Error::NotStarted(detail) => (
            t!("Ochre on {host} did not start.", host = host),
            Some(detail.clone()),
        ),
    }
}

/// [`pair_words`] for a machine that was reached through `ssh`.
fn pairing_words(error: &PairError, host: &str, name: &str) -> (String, Option<String>) {
    match error {
        PairError::Ssh(error) => ssh_words(error, host),
        PairError::Unreachable(detail) => (
            t!("The connection to Ochre on {host} was lost.", host = host),
            Some(detail.clone()),
        ),
        PairError::NotOchre | PairError::Refused(_) => (
            t!("Ochre on {host} did not accept the pairing.", host = host),
            None,
        ),
        other => pair_words(other, host, name),
    }
}

/// Where a machine is, as the list shows it.
pub(crate) fn address(machine: &Machine) -> String {
    match machine.ssh() {
        Some(target) => format!("SSH \u{b7} {target}"),
        None => machine.address.clone(),
    }
}

impl AppState {
    /// Has `ssh` ask the person in this window, which has to be able to wake up by now.
    pub(crate) fn answer_ssh_here(&self) {
        let Some(fleet) = &self.fleet else { return };
        let Some(tunnels) = fleet.others.list.tunnels() else {
            return;
        };
        let (sender, wake) = (fleet.sender.clone(), self.wake.clone());
        tunnels.ask_through(Arc::new(move |told| {
            let told: WithTx = Box::new(move |state, tx| state.ssh_tells(told, tx));
            // Without a window nobody answers, and `ssh` ends.
            if sender.send(told).is_ok() {
                wake();
            }
        }));
    }

    pub(crate) fn ssh_tells(&mut self, told: Told, tx: &mut Tx) {
        let questions = &mut self.machines_ui.questions;
        let before = questions.shown();
        let ended = match told {
            Told::Asks(question) => {
                questions.waiting.push_back(question);
                false
            }
            Told::Over(id) => questions.take(id).is_some(),
        };
        if questions.shown() != before {
            // Who was still typing for the one before must not answer this one with it.
            self.show_question(!ended, tx);
        }
    }

    fn show_question(&self, to_type: bool, tx: &mut Tx) {
        if let Some(question) = self.machines_ui.questions.first() {
            let field = match question.kind {
                Kind::Passphrase | Kind::Secret if to_type => "machine-ssh-answer",
                _ => "machine-cancel",
            };
            tx.focus_when_shown(field, true);
        }
    }

    /// Answers the question that was on the screen when the button was pressed.
    fn answer_question(&mut self, id: u64, yes: bool, tx: &mut Tx) {
        let Some((question, typed)) = self.machines_ui.questions.take(id) else {
            return;
        };
        match question.kind {
            Kind::HostKey => question.trust(yes),
            Kind::Passphrase | Kind::Secret => question.answer(yes.then_some(typed)),
            Kind::Touch => question.answer(None),
        }
        self.show_question(true, tx);
    }

    /// The person wants the machine at `place` now, so its `ssh` may ask.
    pub(crate) fn may_ask(&self, place: &Place) {
        let tunnels = self.fleet.as_ref().and_then(|f| f.others.list.tunnels());
        if let (Some(tunnels), Some(key)) = (tunnels, place) {
            tunnels.may_ask(key);
        }
    }

    /// "Retry now" for the machine in front.
    pub(crate) fn try_again(&self) {
        self.may_ask(&self.place);
        self.client.reconnect();
    }

    /// Why there is no way to the machine at `place`, when that is known: in one word, and what to
    /// do about it.
    pub(crate) fn ssh_problem(&self, place: &Place, name: &str) -> Option<(String, bool, String)> {
        let key = place.as_ref()?;
        let error = self.fleet.as_ref()?.others.list.tunnels()?.problem(key)?;
        let (words, bad) = match error {
            ssh::Error::AsksForSignIn => (t!("Sign-in needed"), false),
            _ => (t!("Offline"), error.needs_person()),
        };
        Some((words, bad, ssh_words(&error, name).0))
    }

    pub(crate) fn choose_ssh(&mut self, on: bool, tx: &mut Tx) {
        let pair = &mut self.machines_ui.pair;
        if pair.busy {
            return;
        }
        pair.ssh.on = on;
        pair.problem = None;
        tx.focus_when_shown(
            if on {
                "machine-ssh-host"
            } else {
                "machine-host"
            },
            true,
        );
        if on {
            self.read_ssh_hosts();
        }
    }

    pub(crate) fn read_ssh_hosts(&self) {
        let home = self.fleet.as_ref().and_then(|f| f.platform.home_dir());
        if let Some(home) = home {
            self.off_thread(
                move || ssh::hosts(&home),
                |state, hosts, _| state.machines_ui.pair.ssh.hosts = hosts,
            );
        }
    }

    pub(crate) fn pair_over_ssh(&mut self) {
        let Some(fleet) = &self.fleet else { return };
        let pair = &self.machines_ui.pair;
        if !pair.open || pair.busy {
            return;
        }
        let target = match Target::parse(&pair.ssh.host.text, pair.ssh.port.text.trim()) {
            Ok(target) => target,
            Err(error) => {
                self.machines_ui.pair.problem = Some((target_words(error), None));
                return;
            }
        };
        let (name, me) = (self.name_of(&pair.again), self.as_client());
        let terms = Terms {
            admin: pair.admin,
            again: pair.again.clone(),
            ..Terms::default()
        };
        let (list, cancel) = (fleet.others.list.clone(), Cancel::default());
        let (host, now) = (target.host().to_owned(), crate::view::now_millis());
        let pair = &mut self.machines_ui.pair;
        pair.busy = true;
        pair.problem = None;
        pair.ssh.cancel = Some(cancel.clone());
        self.off_thread(
            move || list.pair_over_ssh(&target, &me, &terms, now, &cancel),
            move |state, done, _| {
                state.pairing_done(done, |error| match error {
                    // The person knows.
                    PairError::Ssh(ssh::Error::Cancelled) => None,
                    error => Some(pairing_words(error, &host, &name)),
                });
            },
        );
    }
}

/// Closes "Add environment". While it is at work over SSH that is given up first.
pub(crate) fn close(state: &mut AppState) {
    let pair = &mut state.machines_ui.pair;
    if !pair.busy {
        *pair = Pair::default();
    } else if let Some(cancel) = &pair.ssh.cancel {
        cancel.cancel();
    }
}

/// How the other computer is reached (T3's two cards).
pub(crate) fn modes(pair: &Pair, kit: &Kit) -> El {
    let card = |key: &'static str, ssh: bool, title: String, about: String| {
        let on = pair.ssh.on == ssh;
        let edge = if on {
            kit.c.text_base
        } else {
            kit.c.border_muted
        };
        col()
            .key(key)
            .role("radio")
            .label(title.clone())
            .checked(on)
            .focusable(true)
            .grow(1.0)
            .shrink()
            .w(0.0)
            .padding(12.0)
            .gap(4.0)
            .radius(kit.radius.md)
            .border(1.0, edge)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.choose_ssh(ssh, tx))
            .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
            .child(
                text(about)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
            )
    };
    row()
        .w_full()
        .gap(8.0)
        .child(card(
            "machine-mode-link",
            false,
            t!("Remote link"),
            t!("Enter a backend host and pairing code."),
        ))
        .child(card(
            "machine-mode-ssh",
            true,
            "SSH".to_owned(),
            t!("Use the SSH config and keys of this computer."),
        ))
}

/// The fields of the SSH choice.
pub(crate) fn fields(pair: &Pair, kit: &Kit) -> El {
    let submit = |state: &mut AppState, _: &mut Tx| state.pair_over_ssh();
    let host = TextInput::private(&pair.ssh.host)
        .label(jsx!("SSH host or alias"))
        .placeholder(t!("Search hosts or type devbox"))
        .width(None)
        .disabled(pair.busy)
        .on_edit(|state: &mut AppState| &mut state.machines_ui.pair.ssh.host)
        .on_change(|state: &mut AppState, _| state.machines_ui.pair.problem = None)
        .on_submit(move |state: &mut AppState, _: &mut Tx| state.pair_over_ssh())
        .build(kit)
        .key("machine-ssh-host");
    let port = TextInput::new(&pair.ssh.port)
        .label(jsx!("Port"))
        .placeholder("22")
        .width(None)
        .disabled(pair.busy)
        .on_edit(|state: &mut AppState| &mut state.machines_ui.pair.ssh.port)
        .on_change(|state: &mut AppState, _| state.machines_ui.pair.problem = None)
        .on_submit(submit)
        .build(kit)
        .key("machine-ssh-port");
    let offered = if pair.busy {
        Vec::new()
    } else {
        pair.ssh.matching()
    };
    let offer = |(index, name): (usize, String)| {
        let picked = name.clone();
        let button = Button::new(name)
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                let ssh = &mut state.machines_ui.pair.ssh;
                ssh.host.replace_text(&picked);
                state.machines_ui.pair.problem = None;
                tx.focus_when_shown("machine-ssh-host", false);
            })
            .build(kit)
            .key(format!("machine-ssh-pick-{index}"));
        broadcast::private(button)
    };
    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(col().grow(1.0).shrink().min_w(0.0).child(field(
                    kit,
                    jsx!("SSH host or alias"),
                    host,
                )))
                .child(col().w(88.0).child(field(kit, jsx!("Port"), port))),
        )
        .children((!offered.is_empty()).then(|| {
            row()
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(offered.into_iter().enumerate().map(offer))
        }))
}

/// What `ssh` asks, over everything else.
pub(crate) fn question_dialog(questions: &Questions, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(question) = questions.first() else {
        return;
    };
    let id = question.id;
    let cancel = move |state: &mut AppState, tx: &mut Tx| state.answer_question(id, false, tx);
    let go = move |state: &mut AppState, tx: &mut Tx| state.answer_question(id, true, tx);
    let new = question.kind == Kind::HostKey;
    // The buttons ask what the last line of a new key does.
    let shown = question.text.split("Are you sure").next();
    let shown = shown.filter(|_| new).unwrap_or(&question.text).trim_end();
    let words = text(shown.to_owned()).color(kit.c.text_base);
    let body = col().w_full().padding(16.0).gap(10.0).child(
        text(format!("SSH \u{b7} {}", question.target))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap_anywhere(),
    );
    let (title, about, action, body) = if question.kind == Kind::Touch {
        (
            t!("Touch your security key"),
            t!("The connection goes on after that."),
            None,
            body.child(words.font(kit.ty.small_medium).wrap_anywhere()),
        )
    } else if new {
        (
            t!("Connect to a new computer?"),
            t!(
                "This computer has not connected to it before. Compare the fingerprint with the one of the other computer, and connect only if they are the same."
            ),
            Some(t!("Connect")),
            body.child(words.font(kit.ty.mono).wrap_anywhere()),
        )
    } else {
        let input = TextInput::private(&questions.answer)
            .label(question.text.clone())
            .width(None)
            .secure()
            .on_edit(|state: &mut AppState| &mut state.machines_ui.questions.answer)
            .on_submit(go)
            .build(kit)
            .key("machine-ssh-answer");
        let wrong = question.again.then(|| {
            text(t!("That was not accepted. Try again."))
                .key("machine-ssh-again")
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
        });
        (
            jsx!("SSH verification required"),
            t!("Ochre passes the answer to ssh on this computer and does not keep it."),
            Some(jsx!("Continue")),
            body.child(words.font(kit.ty.small_medium).wrap_anywhere())
                .child(input)
                .children(wrong),
        )
    };
    let buttons = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press_tx(cancel)
                .build(kit)
                .key("machine-cancel"),
        )
        .children(action.map(|action| {
            Button::new(action)
                .on_press_tx(go)
                .build(kit)
                .key("machine-ssh-go")
        }));
    Dialog::new("machine-ssh-question", title)
        .description(about)
        .width(460.0)
        .fit()
        .open(true)
        .close_disabled(true)
        .child(body)
        .child(buttons)
        .build(kit, overlays);
}
