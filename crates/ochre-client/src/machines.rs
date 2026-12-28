//! The other computers this one is paired with: the list, pairing and leaving.
//!
//! `<home>/machines.json` is the list, without secrets. Each machine's token is a file of its own
//! under `<home>/secrets`, sealed for this user together with everything that decides where the
//! token is sent: a list somebody edited can make a machine unusable, never lead its token to
//! another address. What a window keeps of a machine is in `<home>/machines/<key>`.
//!
//! Pairing and leaving wait for the network: call them off the UI thread.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use ochre_wire::machine::{About, MachineKind, shown_name};
use ochre_wire::{PairParams, PairedSession, Scope};
use serde::{Deserialize, Serialize};

use crate::remote::{self, Address, Environment, Remote};
use crate::ssh::{self, Cancel, Target, Tunnels};
use crate::{Client, ws};

/// How long the machine has for each answer.
const PATIENCE: Duration = Duration::from_secs(10);
/// Leaving a machine that is away should not hold the user up.
const GOODBYE: Duration = Duration::from_secs(5);

/// A machine's name on this computer: its token file and its folder. Never told to a host.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MachineKey(uuid::Uuid);

impl TryFrom<String> for MachineKey {
    type Error = uuid::Error;

    /// Only an id: a list somebody edited must not name a folder of its own.
    fn try_from(text: String) -> Result<Self, uuid::Error> {
        text.parse().map(Self)
    }
}

impl From<MachineKey> for String {
    fn from(key: MachineKey) -> Self {
        key.to_string()
    }
}

impl std::fmt::Display for MachineKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

/// A paired machine as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub key: MachineKey,
    /// What it calls itself.
    pub label: String,
    /// What the user calls it here instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub address: String,
    pub home_id: String,
    #[serde(default)]
    pub os: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MachineKind>,
    /// What this computer may do there.
    #[serde(default)]
    pub scopes: Vec<Scope>,
    /// When it last answered (Unix milliseconds).
    #[serde(default)]
    pub last_seen: i64,
}

impl Machine {
    pub fn shown(&self) -> &str {
        match &self.name {
            Some(name) => name,
            None if self.label.is_empty() => &self.address,
            None => &self.label,
        }
    }

    /// Whom to call for a machine that is reached over SSH.
    pub fn ssh(&self) -> Option<Target> {
        Target::from_address(&self.address)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct List {
    machines: Vec<Machine>,
}

/// What is sealed.
#[derive(Serialize, Deserialize)]
struct Secret {
    token: String,
    address: String,
    home_id: String,
    accept_http: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authority: Option<String>,
}

impl Secret {
    /// `address` is where the machine is saved to be, which `remote` has for the moment only when
    /// a tunnel leads there.
    fn of(remote: &Remote, address: &str) -> Self {
        let base64 = base64::engine::general_purpose::STANDARD;
        Self {
            token: remote.token.clone(),
            address: address.to_owned(),
            home_id: remote.home_id.clone(),
            accept_http: remote.accept_http,
            authority: remote.authority.as_ref().map(|der| base64.encode(der)),
        }
    }

    fn remote(self, address: Option<Address>) -> Option<Remote> {
        let base64 = base64::engine::general_purpose::STANDARD;
        let authority = match self.authority {
            Some(text) => Some(Arc::from(base64.decode(text).ok()?)),
            None => None,
        };
        Some(Remote {
            address: address.or_else(|| Address::parse(&self.address))?,
            token: self.token,
            home_id: self.home_id,
            accept_http: self.accept_http,
            authority,
        })
    }
}

/// An address and the one-time code for it, from a pairing link or typed.
#[derive(Clone, PartialEq, Eq)]
pub struct Invite {
    address: Address,
    /// The user named the scheme, or a link did.
    exact: bool,
    code: String,
}

impl std::fmt::Debug for Invite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invite")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl Invite {
    /// `https://host/pair#code`.
    pub fn from_link(link: &str) -> Result<Self, PairError> {
        let (page, code) = link.trim().split_once('#').ok_or(PairError::NotALink)?;
        let base = page.strip_suffix("/pair").ok_or(PairError::NotALink)?;
        Self::new(Address::parse(base).ok_or(PairError::NotALink)?, true, code)
    }

    /// An address and a code typed apart. Without a scheme `https` is meant. A whole link in
    /// either field is taken for what it is.
    pub fn from_parts(address: &str, code: &str) -> Result<Self, PairError> {
        for text in [address, code] {
            if text.contains('#') {
                return Self::from_link(text);
            }
        }
        let address = address.trim();
        let exact = address.contains("://");
        let parsed = if exact {
            Address::parse(address)
        } else {
            Address::parse(&format!("https://{address}"))
        };
        Self::new(parsed.ok_or(PairError::NotAnAddress)?, exact, code)
    }

    fn new(address: Address, exact: bool, code: &str) -> Result<Self, PairError> {
        let code = code.trim();
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
        if code.is_empty() || code.len() > 256 || !code.bytes().all(plain) {
            return Err(PairError::NoCode);
        }
        Ok(Self {
            address,
            exact,
            code: code.to_owned(),
        })
    }

    pub fn address(&self) -> &Address {
        &self.address
    }
}

/// What this computer is to a machine it pairs with.
#[derive(Clone, Debug)]
pub struct Me {
    /// This computer's own data folder, which is not another machine.
    pub home_id: String,
    /// How the machine lists this computer among its clients.
    pub label: Option<String>,
}

/// What the user chose for a pairing.
#[derive(Clone, Debug, Default)]
pub struct Terms {
    /// Also to change the machine's settings and who may use it.
    pub admin: bool,
    /// The user accepted that others on the network can read the connection, the token included.
    pub accept_http: bool,
    /// Pair this one again rather than add another.
    pub again: Option<MachineKey>,
    /// See [`Remote::authority`].
    pub authority: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PairError {
    #[error("this is not a pairing link")]
    NotALink,
    #[error("this is not an address")]
    NotAnAddress,
    #[error("the pairing code is missing or is not one")]
    NoCode,
    /// Plain `http`, which the user has to accept for this machine first.
    #[error("the connection to this machine would not be encrypted")]
    NotEncrypted,
    /// Plain `http`, which the machine does not allow (`ochre auth insecure on`).
    #[error("this machine takes other computers over HTTPS only")]
    HttpNotAllowed,
    #[error("the machine did not answer: {0}")]
    Unreachable(String),
    #[error("what answered is not an Ochre")]
    NotOchre,
    #[error("this is the Ochre of this computer")]
    ThisComputer,
    #[error("this machine is already added as {}", .0.shown())]
    AlreadyAdded(Box<Machine>),
    /// Pairing again reached a machine that is not the one to pair.
    #[error("another Ochre answered at this address")]
    OtherMachine,
    /// The machine's own words.
    #[error("{0}")]
    Refused(String),
    #[error("the machine could not be saved: {0}")]
    NotSaved(String),
    #[error(transparent)]
    Ssh(#[from] ssh::Error),
}

/// Why a machine of the list cannot be used until it is paired again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("this machine has to be paired again")]
pub struct PairAgain;

/// What leads to a machine that is reached over SSH, for as long as its client lives.
pub(crate) struct Line {
    machines: Machines,
    key: MachineKey,
}

impl Line {
    pub(crate) async fn ready(&self) -> Result<(), String> {
        // Without a usable token there is nothing to go there for.
        let Ok(secret) = self.machines.secret(&self.key) else {
            return Ok(());
        };
        match (
            Target::from_address(&secret.address),
            &self.machines.0.tunnels,
        ) {
            (Some(target), Some(tunnels)) => {
                let ready = tunnels.ready(&self.key, &target).await;
                ready.map_err(|e| e.to_string())
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if let Some(tunnels) = &self.machines.0.tunnels {
            tunnels.close(&self.key);
        }
    }
}

/// The list of one home, shared by whoever asks.
#[derive(Clone)]
pub struct Machines(Arc<Inner>);

struct Inner {
    home: PathBuf,
    tunnels: Option<Tunnels>,
    changing: Mutex<()>,
}

impl Machines {
    pub fn of(home: &Path) -> Self {
        Self::new(home, None)
    }

    /// [`Self::of`] that can also reach machines over SSH.
    pub fn with_tunnels(home: &Path, tunnels: Tunnels) -> Self {
        Self::new(home, Some(tunnels))
    }

    fn new(home: &Path, tunnels: Option<Tunnels>) -> Self {
        Self(Arc::new(Inner {
            home: home.to_path_buf(),
            tunnels,
            changing: Mutex::new(()),
        }))
    }

    pub fn tunnels(&self) -> Option<&Tunnels> {
        self.0.tunnels.as_ref()
    }

    fn file(&self) -> PathBuf {
        self.0.home.join("machines.json")
    }

    fn token_file(&self, key: &MachineKey) -> PathBuf {
        self.0
            .home
            .join("secrets")
            .join(format!("machine-{key}.bin"))
    }

    /// Where a window keeps what belongs to the machine: drafts, layouts, its offline copy.
    pub fn folder(&self, key: &MachineKey) -> PathBuf {
        self.0.home.join("machines").join(key.to_string())
    }

    fn read(&self) -> io::Result<List> {
        match std::fs::read(self.file()) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(List::default()),
            Err(e) => Err(e),
        }
    }

    /// In the order they were added. An error means the file is there and cannot be read; nothing
    /// is changed then either.
    pub fn list(&self) -> io::Result<Vec<Machine>> {
        self.read().map(|list| list.machines)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, ()> {
        self.0.changing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Another window of this home may have changed the list, so each change reads it first.
    fn change<T>(&self, change: impl FnOnce(&mut Vec<Machine>) -> T) -> io::Result<T> {
        let _changing = self.lock();
        self.change_locked(change)
    }

    /// [`Self::change`] for who holds the lock.
    fn change_locked<T>(&self, change: impl FnOnce(&mut Vec<Machine>) -> T) -> io::Result<T> {
        let mut list = self.read()?;
        let done = change(&mut list.machines);
        let bytes = serde_json::to_vec_pretty(&list).map_err(io::Error::other)?;
        replace(&self.file(), &bytes)?;
        Ok(done)
    }

    /// Gives the machine a name of the user's on this computer; an empty one takes it back.
    pub fn rename(&self, key: &MachineKey, name: &str) -> io::Result<()> {
        self.edit(key, |machine| machine.name = shown_name(name))
    }

    /// The machine answered at `now` and said this about itself.
    pub fn seen(&self, key: &MachineKey, about: Option<&About>, now: i64) -> io::Result<()> {
        self.edit(key, |machine| {
            machine.last_seen = now;
            if let Some(about) = about {
                machine.describe(&about.label, &about.os);
                machine.kind = about.kind;
            }
        })
    }

    fn edit(&self, key: &MachineKey, edit: impl FnOnce(&mut Machine)) -> io::Result<()> {
        self.change(|machines| {
            if let Some(machine) = machines.iter_mut().find(|m| m.key == *key) {
                edit(machine);
            }
        })
    }

    /// Where the machine is and the token for it. One that is reached over SSH is at the port its
    /// tunnel has now.
    pub fn remote(&self, key: &MachineKey) -> Result<Remote, PairAgain> {
        let secret = self.secret(key)?;
        let through = Target::from_address(&secret.address).map(|_| {
            let tunnels = self.0.tunnels.as_ref();
            // Nothing answers at port 0, as while a machine is off.
            Address::loopback(tunnels.and_then(|t| t.port(key)).unwrap_or(0))
        });
        secret.remote(through).ok_or(PairAgain)
    }

    fn secret(&self, key: &MachineKey) -> Result<Secret, PairAgain> {
        let machine = self
            .list()
            .ok()
            .and_then(|list| list.into_iter().find(|machine| machine.key == *key));
        let machine = machine.ok_or(PairAgain)?;
        let secret = std::fs::read(self.token_file(key)).map_err(|_| PairAgain)?;
        let secret = ochre_os::private::unseal(&secret, &purpose(key)).map_err(|_| PairAgain)?;
        let secret: Secret = serde_json::from_slice(&secret).map_err(|_| PairAgain)?;
        // What the user sees in the list is what gets the token.
        if secret.address != machine.address || secret.home_id != machine.home_id {
            return Err(PairAgain);
        }
        Ok(secret)
    }

    fn keep_token(&self, machine: &Machine, remote: &Remote) -> io::Result<()> {
        let key = &machine.key;
        let secret =
            serde_json::to_vec(&Secret::of(remote, &machine.address)).map_err(io::Error::other)?;
        let sealed = ochre_os::private::seal(&secret, &purpose(key))?;
        let file = self.token_file(key);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
            ochre_os::private::owner_only(folder, 0o700);
        }
        replace(&file, &sealed)
    }

    /// A client on the machine. A token that is gone or not usable is
    /// [`crate::ConnectionState::Refused`], as one the machine revoked is.
    pub fn connect(
        &self,
        key: &MachineKey,
        runtime: &tokio::runtime::Handle,
        options: ws::Options,
    ) -> Client {
        let line = self.0.tunnels.is_some().then(|| Line {
            machines: self.clone(),
            key: key.clone(),
        });
        let (machines, key) = (self.clone(), key.clone());
        ws::connect_remote_by(move || machines.remote(&key).ok(), line, runtime, options)
    }

    /// Trades the code for a token of this computer's own, after making sure whom it goes to.
    pub fn pair(
        &self,
        invite: &Invite,
        me: &Me,
        terms: &Terms,
        now: i64,
    ) -> Result<Machine, PairError> {
        let agent = remote::agent(terms.authority.as_deref(), PATIENCE);
        let (address, environment) = find(&agent, invite, terms.accept_http)?;
        let saved = address.to_string();
        let code = || Ok(invite.code.clone());
        let stays = &Cancel::default();
        let machine = self.pair_found(
            &agent,
            address,
            environment,
            saved,
            me,
            terms,
            now,
            code,
            stays,
        )?;
        // It may have been reached over SSH before.
        if let Some(tunnels) = &self.0.tunnels {
            tunnels.close(&machine.key);
        }
        Ok(machine)
    }

    /// Pairs with the machine `ssh` reaches at `target`. Signing in there is what proves that this
    /// user may: the code comes the same way. The tunnel stays for the client that follows.
    pub fn pair_over_ssh(
        &self,
        target: &Target,
        me: &Me,
        terms: &Terms,
        now: i64,
        cancel: &Cancel,
    ) -> Result<Machine, PairError> {
        let tunnels = self.0.tunnels.as_ref().ok_or(ssh::Error::NoSsh)?;
        let tunnel = tunnels.open_blocking(target, cancel)?;
        let agent = remote::agent(None, PATIENCE);
        let address = Address::loopback(tunnel.port);
        let environment = remote::environment(&agent, &address).map_err(silent)?;
        let code = || Ok(tunnels.code_blocking(&tunnel, terms.admin, cancel)?);
        let saved = target.address();
        let machine = self.pair_found(
            &agent,
            address,
            environment,
            saved,
            me,
            terms,
            now,
            code,
            cancel,
        )?;
        tunnels.keep(&machine.key, tunnel);
        Ok(machine)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the rest of the two ways to pair"
    )]
    fn pair_found(
        &self,
        agent: &ureq::Agent,
        address: Address,
        environment: Environment,
        saved: String,
        me: &Me,
        terms: &Terms,
        now: i64,
        code: impl FnOnce() -> Result<String, PairError>,
        cancel: &Cancel,
    ) -> Result<Machine, PairError> {
        let known = self.list().map_err(not_saved)?;
        let before = self.expected(&environment, me, terms, &known)?;

        let session = exchange(agent, &address, &code()?, me, terms.admin)?;
        let key = before
            .as_ref()
            .map_or_else(|| MachineKey(uuid::Uuid::new_v4()), |m| m.key.clone());
        let remote = Remote {
            address,
            token: session.token,
            home_id: environment.home_id.clone(),
            accept_http: terms.accept_http,
            authority: terms.authority.clone(),
        };
        let mut machine = Machine {
            key,
            label: String::new(),
            name: before.as_ref().and_then(|m| m.name.clone()),
            address: saved,
            home_id: environment.home_id,
            os: String::new(),
            kind: before.as_ref().and_then(|m| m.kind),
            scopes: session.session.scopes,
            last_seen: now,
        };
        machine.describe(&environment.label, &environment.os);
        let replaced = before.and_then(|m| self.remote(&m.key).ok()).map(|old| {
            // Its own way may be gone, and it is the same Ochre at the end of this one.
            if machine.ssh().is_some() || old.address.port == 0 {
                Remote {
                    token: old.token,
                    ..remote.clone()
                }
            } else {
                old
            }
        });
        let kept = match cancel.cancelled() {
            true => Err(ssh::Error::Cancelled.into()),
            false => self.keep(&machine, &remote),
        };
        if let Err(error) = kept {
            // A session nobody holds the token of would stay in the machine's list.
            leave(&remote);
            return Err(error);
        }
        if let Some(old) = replaced {
            leave(&old);
        }
        Ok(machine)
    }

    /// The machine to pair again, `None` for a new one, or why the one that answered is neither.
    fn expected(
        &self,
        environment: &Environment,
        me: &Me,
        terms: &Terms,
        known: &[Machine],
    ) -> Result<Option<Machine>, PairError> {
        let home_id = &environment.home_id;
        if home_id.is_empty() || home_id.len() > 256 {
            return Err(PairError::NotOchre);
        }
        if *home_id == me.home_id {
            return Err(PairError::ThisComputer);
        }
        let same = known.iter().find(|m| m.home_id == *home_id);
        match (&terms.again, same) {
            (None, None) => Ok(None),
            (None, Some(machine)) => Err(PairError::AlreadyAdded(Box::new(machine.clone()))),
            (Some(key), Some(machine)) if machine.key == *key => Ok(Some(machine.clone())),
            (Some(_), _) => Err(PairError::OtherMachine),
        }
    }

    fn keep(&self, machine: &Machine, remote: &Remote) -> Result<(), PairError> {
        let listed = self.change(|machines| {
            // Another window may have added it while this one was asking.
            if let Some(other) = machines
                .iter()
                .find(|m| m.home_id == machine.home_id && m.key != machine.key)
            {
                return Err(PairError::AlreadyAdded(Box::new(other.clone())));
            }
            self.keep_token(machine, remote).map_err(not_saved)?;
            match machines.iter_mut().find(|m| m.key == machine.key) {
                Some(entry) => *entry = machine.clone(),
                None => machines.push(machine.clone()),
            }
            Ok(())
        });
        match listed {
            Ok(done) => done,
            Err(error) => {
                let _ = std::fs::remove_file(self.token_file(&machine.key));
                Err(not_saved(error))
            }
        }
    }

    /// Signs out of the machine and deletes everything of it here. Answers whether the machine
    /// ended the session; when it did not, it is to be revoked there.
    pub fn remove(&self, key: &MachineKey) -> io::Result<bool> {
        let signed_out = self.remote(key).is_ok_and(|remote| leave(&remote));
        if let Some(tunnels) = &self.0.tunnels {
            tunnels.close(key);
        }
        // Off the list first and all under one lock: a copy being written looks there.
        let _changing = self.lock();
        gone(std::fs::remove_file(self.token_file(key)))?;
        self.change_locked(|machines| machines.retain(|m| m.key != *key))?;
        gone(std::fs::remove_dir_all(self.folder(key)))?;
        Ok(signed_out)
    }
}

impl Machine {
    fn describe(&mut self, label: &str, os: &str) {
        self.label = shown_name(label).unwrap_or_default();
        self.os = shown_name(os).unwrap_or_default();
    }
}

fn purpose(key: &MachineKey) -> String {
    format!("ochre machine {key}")
}

fn not_saved(error: io::Error) -> PairError {
    PairError::NotSaved(error.to_string())
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    removed.or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(e),
    })
}

/// Writes beside the file and renames over it, so a crash never leaves half of it.
pub(crate) fn replace(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = file.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let done = ochre_os::private::write(&part, bytes).and_then(|()| std::fs::rename(&part, file));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// Which address of the invite answers, and as whom. Nothing secret is sent yet. Plain `http`
/// is tried after `https` only when the user named no scheme, and only where it may be used.
fn find(
    agent: &ureq::Agent,
    invite: &Invite,
    accept_http: bool,
) -> Result<(Address, Environment), PairError> {
    let address = &invite.address;
    let may_be_plain = accept_http || address.is_loopback();
    if !address.secure && !may_be_plain {
        return Err(PairError::NotEncrypted);
    }
    let asked = remote::environment(agent, address);
    let (address, answer) = match asked {
        Err(remote::Silence::NoAnswer(why)) if !invite.exact && may_be_plain => {
            let plain = Address {
                secure: false,
                ..address.clone()
            };
            let asked = remote::environment(agent, &plain);
            // Why `https` failed says more than why the guess did.
            match asked {
                Err(remote::Silence::NoAnswer(_)) => (plain, Err(remote::Silence::NoAnswer(why))),
                asked => (plain, asked),
            }
        }
        asked => (address.clone(), asked),
    };
    let environment = answer.map_err(silent)?;
    if address.is_exposed() && !environment.allow_insecure {
        return Err(PairError::HttpNotAllowed);
    }
    Ok((address, environment))
}

fn silent(silence: remote::Silence) -> PairError {
    match silence {
        remote::Silence::NoAnswer(why) => PairError::Unreachable(why),
        remote::Silence::NotOchre(_) => PairError::NotOchre,
    }
}

fn exchange(
    agent: &ureq::Agent,
    address: &Address,
    code: &str,
    me: &Me,
    admin: bool,
) -> Result<PairedSession, PairError> {
    let mut scopes = vec![Scope::Read, Scope::Operate, Scope::Files];
    scopes.extend(admin.then_some(Scope::Admin));
    let params = PairParams {
        secret: code.to_owned(),
        label: me.label.as_deref().and_then(shown_name),
        scopes: Some(scopes),
    };
    let unreachable = |e: ureq::Error| PairError::Unreachable(e.to_string());
    let mut response = agent
        .post(address.http("/api/auth/pair"))
        .content_type("application/json")
        .send(serde_json::to_vec(&params).map_err(|_| PairError::NoCode)?)
        .map_err(unreachable)?;
    let ok = response.status() == 200;
    let status = response.status();
    let body = response
        .body_mut()
        .with_config()
        .limit(remote::SMALL)
        .read_to_string()
        .map_err(unreachable)?;
    if !ok {
        let said = serde_json::from_str::<ochre_wire::WireError>(&body).ok();
        return Err(match said {
            Some(e) if e.code == "insecure" => PairError::HttpNotAllowed,
            Some(e) => PairError::Refused(one_line(&e.message)),
            None => PairError::Refused(format!("the machine answered {status}")),
        });
    }
    serde_json::from_str::<PairedSession>(&body)
        .ok()
        // It goes into a header.
        .filter(|s| !s.token.is_empty() && s.token.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or(PairError::NotOchre)
}

fn one_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Ends the session on the machine, which is checked first as for every use of the token.
fn leave(remote: &Remote) -> bool {
    let agent = remote::agent(remote.authority.as_deref(), GOODBYE);
    remote.check(&agent).is_ok()
        && agent
            .post(remote.address.http("/api/auth/sign-out"))
            .header("Authorization", format!("Bearer {}", remote.token))
            .send_empty()
            .is_ok_and(|response| response.status() == 200)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn an_invite_is_a_link_or_an_address_and_a_code() {
        let link = "https://box.example.ts.net/pair#g-Code_1";
        let invite = Invite::from_link(link).unwrap();
        assert_eq!(invite.address().to_string(), "https://box.example.ts.net");
        assert_eq!(invite.code, "g-Code_1");
        assert!(!format!("{invite:?}").contains("g-Code_1"));
        // The whole link in either field.
        assert_eq!(Invite::from_parts(link, "").unwrap(), invite);
        assert_eq!(Invite::from_parts("", link).unwrap(), invite);

        let typed = |address: &str| {
            let invite = Invite::from_parts(address, " c0de ").unwrap();
            assert_eq!(invite.code, "c0de");
            (invite.address.to_string(), invite.exact)
        };
        assert_eq!(typed("box"), ("https://box".into(), false));
        assert_eq!(
            typed(" 192.0.2.7:4317/ "),
            ("https://192.0.2.7:4317".into(), false)
        );
        assert_eq!(
            typed("http://192.0.2.7:4317"),
            ("http://192.0.2.7:4317".into(), true)
        );

        for link in [
            "https://box/pair",
            "https://box/other#code",
            "https://box/pair?x=1#code",
            "https://known@box/pair#code",
            "file:///pair#code",
            "ochre://box/pair#code",
        ] {
            assert_eq!(Invite::from_link(link), Err(PairError::NotALink), "{link}");
        }
        for code in ["", "a b", "a/b", "a\"b", &"x".repeat(300)] {
            assert_eq!(Invite::from_parts("box", code), Err(PairError::NoCode));
        }
        for address in ["", "ftp://box", "box/path", "a@box", "\\\\box\\share"] {
            let parsed = Invite::from_parts(address, "code");
            assert_eq!(parsed, Err(PairError::NotAnAddress), "{address}");
        }
    }

    #[test]
    fn a_list_somebody_edited_names_no_folder_of_its_own() {
        let home = std::env::temp_dir().join(format!("ochre-list-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let machines = Machines::of(&home);
        assert!(machines.list().unwrap().is_empty());
        let bad =
            r#"{"machines":[{"key":"../..","label":"x","address":"https://x","home_id":"h"}]}"#;
        std::fs::write(home.join("machines.json"), bad).unwrap();
        assert!(machines.list().is_err());
        // And a file that cannot be read is not written over.
        let key = MachineKey(uuid::Uuid::new_v4());
        assert!(machines.rename(&key, "x").is_err());
        assert_eq!(
            std::fs::read_to_string(home.join("machines.json")).unwrap(),
            bad
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
