//! Ochre on another computer, reached with nothing but `ssh` to it.
//!
//! One `ssh` process of the system runs `ochre over-ssh` there and stays. Connections to a
//! loopback port here go through its two pipes ([`mux`]) to the Ochre there, so nothing has to
//! listen on the network, one sign-in is enough, and the forwards of the user's own config stay
//! out of it. A machine reached this way has an `ssh://` address in the list; its port here is
//! another one every time. Who asks for a tunnel decides about retries (`crate::supervisor`);
//! nothing here tries twice.

mod ask;
pub mod far;
mod hosts;
mod mux;
mod target;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use ochre_core::time::Instant;
use tokio::io::{AsyncBufRead, AsyncReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};

pub use ask::{Asker, Kind, Question, Told, answer_if_asked};
pub use hosts::hosts;
pub use target::{BadTarget, Target};

use crate::machines::MachineKey;
use ask::Desk;
use far::{Answer, Ask, FAILED, MARK, NONE, READY};
use mux::{Event, Frame, Mux};

/// How long it may all take, not counting the person: the network, the sign-in and an Ochre that
/// has to start there first.
const PATIENCE: Duration = Duration::from_secs(45);
/// How long a tunnel has to show that it still leads somewhere.
const ALIVE_WITHIN: Duration = Duration::from_secs(5);
/// How long somebody who asked for a machine is taken to wait for it.
const WANTED: Duration = Duration::from_secs(60);
const PING_EVERY: Duration = Duration::from_secs(20);
/// What is kept of what `ssh` says, and read before the tunnel starts.
const WORDS: usize = 16 * 1024;
const GREETING: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("there is no ssh program on this computer")]
    NoSsh,
    #[error("the sign-in was given up")]
    Cancelled,
    /// It would have asked, and nobody was there.
    #[error("the computer asks for a sign-in")]
    AsksForSignIn,
    #[error("the computer did not accept the sign-in")]
    NotLetIn(String),
    /// Nobody was there to look at the key.
    #[error("this computer does not know the other one yet")]
    UnknownKey,
    /// It may be another computer that answers.
    #[error("the key of the computer has changed")]
    KeyChanged(String),
    #[error("ssh could not connect: {0}")]
    Unreachable(String),
    #[error("there is no Ochre on that computer")]
    NoOchre,
    #[error("the Ochre on that computer is too old for this")]
    OldOchre,
    #[error("the Ochre on that computer is newer than this one")]
    NewOchre,
    #[error("the Ochre on that computer did not start: {0}")]
    NotStarted(String),
}

impl Error {
    /// Whether trying again by itself is no use, or does harm: a computer locks out who fails to
    /// sign in too often.
    pub fn needs_person(&self) -> bool {
        !matches!(self, Self::Unreachable(_) | Self::NotStarted(_))
    }
}

/// The programs and the folder this uses. Tests have their own.
#[derive(Clone, Debug)]
pub struct Programs {
    pub ssh: PathBuf,
    /// Asks what `ssh` wants to know: a program whose `main` starts with [`answer_if_asked`].
    pub askpass: PathBuf,
}

impl Programs {
    /// `OCHRE_SSH_BIN` stands in for the system's `ssh`.
    pub fn from_env() -> Self {
        let ssh = std::env::var_os("OCHRE_SSH_BIN").map_or_else(system_ssh, PathBuf::from);
        Self {
            ssh,
            askpass: std::env::current_exe().unwrap_or_default(),
        }
    }
}

/// Windows has its own, which knows the key agent of Windows; one that comes with Git may be
/// first in `PATH`.
fn system_ssh() -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from);
        let own = root.map(|root| root.join("System32/OpenSSH/ssh.exe"));
        return own
            .filter(|ssh| ssh.is_file())
            .unwrap_or_else(|| "ssh.exe".into());
    }
    "ssh".into()
}

#[derive(Default)]
struct Machine {
    tunnel: Option<Arc<Tunnel>>,
    problem: Option<Error>,
    /// Nothing is tried until the person asks for it.
    rests: bool,
    /// Whether the last attempt put a question to the person.
    asked: bool,
    /// When the person last asked for it, and so was there to answer.
    wanted: Option<Instant>,
}

impl Machine {
    /// Whether the person may be asked. It is good for one attempt.
    fn may_ask(&mut self) -> bool {
        self.wanted.take().is_some_and(|at| at.elapsed() < WANTED)
    }
}

struct Inner {
    runtime: tokio::runtime::Handle,
    programs: Programs,
    asker: Mutex<Option<Asker>>,
    machines: Mutex<HashMap<MachineKey, Machine>>,
}

/// The tunnels of this process, at most one for each machine.
#[derive(Clone)]
pub struct Tunnels(Arc<Inner>);

/// Gives an attempt up from outside.
#[derive(Clone)]
pub struct Cancel(watch::Sender<bool>);

impl Default for Cancel {
    fn default() -> Self {
        Self(watch::Sender::new(false))
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn cancelled(&self) -> bool {
        *self.0.borrow()
    }

    async fn wait(&self) {
        let _ = self.0.subscribe().wait_for(|cancelled| *cancelled).await;
    }
}

impl Tunnels {
    pub fn new(programs: Programs, runtime: tokio::runtime::Handle) -> Self {
        Self(Arc::new(Inner {
            runtime,
            programs,
            asker: Mutex::default(),
            machines: Mutex::default(),
        }))
    }

    /// Who shows what `ssh` asks. Without one nothing is asked.
    pub fn ask_through(&self, asker: Asker) {
        *self.0.asker.lock().unwrap_or_else(|e| e.into_inner()) = Some(asker);
    }

    fn asker(&self) -> Option<Asker> {
        let asker = self.0.asker.lock().unwrap_or_else(|e| e.into_inner());
        asker.clone()
    }

    fn machines(&self) -> MutexGuard<'_, HashMap<MachineKey, Machine>> {
        self.0.machines.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next attempt may ask the person, who has just asked for it.
    pub fn may_ask(&self, key: &MachineKey) {
        self.machines().entry(key.clone()).or_default().wanted = Some(Instant::now());
    }

    /// Why the last attempt failed, `None` while there is a tunnel.
    pub fn problem(&self, key: &MachineKey) -> Option<Error> {
        self.machines().get(key)?.problem.clone()
    }

    /// Where the machine is reached now.
    pub(crate) fn port(&self, key: &MachineKey) -> Option<u16> {
        let machines = self.machines();
        let tunnel = machines.get(key)?.tunnel.as_ref()?;
        tunnel.alive().then_some(tunnel.port)
    }

    fn tunnel(&self, key: &MachineKey) -> Option<Arc<Tunnel>> {
        self.machines().get(key)?.tunnel.clone()
    }

    pub(crate) fn keep(&self, key: &MachineKey, tunnel: Arc<Tunnel>) {
        let machine = Machine {
            tunnel: Some(tunnel),
            ..Machine::default()
        };
        self.machines().insert(key.clone(), machine);
    }

    /// Ends the machine's tunnel. What runs there goes on; an Ochre that was started for it ends
    /// by itself when nobody uses it.
    pub(crate) fn close(&self, key: &MachineKey) {
        self.machines().remove(key);
    }

    /// Makes sure that there is a tunnel to the machine and that it works.
    pub(crate) async fn ready(&self, key: &MachineKey, target: &Target) -> Result<(), Error> {
        // Another one can take its place meanwhile: the machine was paired again.
        while let Some(tunnel) = self.tunnel(key) {
            let answers = tunnel.answers().await;
            let mut machines = self.machines();
            let machine = machines.entry(key.clone()).or_default();
            if answers {
                machine.wanted = None;
                machine.problem = None;
                machine.rests = false;
                return Ok(());
            }
            machine.tunnel.take_if(|now| Arc::ptr_eq(now, &tunnel));
        }
        let (problem, may_ask) = {
            let mut machines = self.machines();
            let machine = machines.entry(key.clone()).or_default();
            let problem = machine.problem.clone().filter(|_| machine.rests);
            (problem, machine.may_ask())
        };
        if let Some(problem) = problem.filter(|_| !may_ask) {
            return Err(problem);
        }
        let (opened, asked) = self.open(target, may_ask).await;
        let mut machines = self.machines();
        let machine = machines.entry(key.clone()).or_default();
        match opened {
            Ok(tunnel) => {
                machine.tunnel = Some(tunnel);
                machine.problem = None;
                machine.rests = false;
                // Pressed while this went on. It is no leave to ask next time.
                machine.wanted = None;
                Ok(())
            }
            // It was paired again meanwhile.
            Err(_) if machine.tunnel.as_ref().is_some_and(|t| t.alive()) => Ok(()),
            Err(error) => {
                if may_ask {
                    machine.wanted = None;
                }
                // They signed in a moment ago and it failed after that. That is what they want to
                // know, not that it asks again.
                let before = machine
                    .problem
                    .take()
                    .filter(|_| machine.asked && !may_ask && matches!(error, Error::AsksForSignIn));
                machine.rests = error.needs_person();
                machine.asked = asked;
                let error = before.unwrap_or(error);
                machine.problem = Some(error.clone());
                Err(error)
            }
        }
    }

    /// [`Self::open`] for a thread that may wait.
    pub(crate) fn open_blocking(
        &self,
        target: &Target,
        cancel: &Cancel,
    ) -> Result<Arc<Tunnel>, Error> {
        self.0.runtime.block_on(async {
            tokio::select! {
                (opened, _) = self.open(target, true) => opened,
                () = cancel.wait() => Err(Error::Cancelled),
            }
        })
    }

    pub(crate) fn code_blocking(
        &self,
        tunnel: &Tunnel,
        admin: bool,
        cancel: &Cancel,
    ) -> Result<String, Error> {
        self.0.runtime.block_on(async {
            tokio::select! {
                biased;
                () = cancel.wait() => Err(Error::Cancelled),
                code = tunnel.code(admin) => code,
            }
        })
    }

    /// Also answers whether the person was asked something.
    async fn open(&self, target: &Target, may_ask: bool) -> (Result<Arc<Tunnel>, Error>, bool) {
        match Desk::open().await {
            Ok(desk) => {
                let opened = self.open_at(&desk, target, may_ask).await;
                (opened, may_ask && desk.asked.load(Ordering::Relaxed))
            }
            Err(error) => (Err(here(error)), false),
        }
    }

    async fn open_at(
        &self,
        desk: &Desk,
        target: &Target,
        may_ask: bool,
    ) -> Result<Arc<Tunnel>, Error> {
        let asker = self.asker().filter(|_| may_ask);
        let programs = &self.0.programs;
        let strict = strict(&programs.ssh, target).await?;

        let mut ssh = command(&programs.ssh);
        ssh.args(options(target, strict, asker.is_some())).args([
            "--",
            &target.destination(),
            &there(),
        ]);
        // Also when nobody may be asked: `BatchMode` does not reach the `ssh` it starts for a jump
        // host, and one that cannot ask tries empty passwords there.
        desk.serve_to(&mut ssh, &programs.askpass).map_err(here)?;
        let mut ssh = Ssh::start(&mut ssh)?;
        let child = &mut ssh.child;
        let (Some(input), Some(output), Some(words)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Error::Unreachable(String::new()));
        };
        let mut output = BufReader::new(output);
        let said = Arc::new(Mutex::new(Vec::new()));
        let listening = tokio::spawn(remember(words, said.clone()));

        let attend = async {
            match &asker {
                Some(asker) => (
                    Error::Cancelled,
                    desk.attend(asker, &target.to_string()).await,
                ),
                None => match desk.question().await {
                    (Kind::HostKey, held) => (Error::UnknownKey, held),
                    (_, held) => (Error::AsksForSignIn, held),
                },
            }
        };
        let greeting = tokio::select! {
            greeting = greeting(&mut output) => greeting,
            (why, held) = attend => {
                // In this order: an `ssh` whose question ends first takes that for an empty
                // answer and sends it.
                drop(ssh);
                drop(held);
                return Err(why);
            }
            () = patience(desk) => {
                return Err(Error::Unreachable("no answer in time".to_owned()));
            }
        };
        if greeting.as_deref() == Some(READY) {
            return Tunnel::start(ssh, input, output).await.map_err(here);
        }
        let failed = greeting.as_deref().and_then(|g| g.strip_prefix(FAILED));
        if let Some(why) = failed {
            return Err(Error::NotStarted(line(why)));
        }
        if greeting.as_deref().is_some_and(|g| g.starts_with("ready")) {
            return Err(Error::NewOchre);
        }
        // Its last words may still be on their way.
        let last = async {
            let _ = ssh.child.wait().await;
            let _ = listening.await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), last).await;
        let said = said.lock().unwrap_or_else(|e| e.into_inner());
        let said = String::from_utf8_lossy(&said);
        Err(explain(&said, greeting.as_deref(), asker.is_some()))
    }
}

fn here(error: io::Error) -> Error {
    Error::Unreachable(error.to_string())
}

fn not_started(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => Error::NoSsh,
        _ => here(error),
    }
}

fn command(ssh: &Path) -> Command {
    let mut command = std::process::Command::new(ssh);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // Without a terminal it asks nobody but us, and Ctrl+C in one is not for it.
    ochre_os::detach(&mut command);
    let mut command = Command::from(command);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

/// Keeps an `ssh` that only reads its config from asking.
fn quiet(ssh: &mut Command) {
    ssh.env("SSH_ASKPASS_REQUIRE", "never");
    for name in ["SSH_ASKPASS", "DISPLAY", "WAYLAND_DISPLAY"] {
        ssh.env_remove(name);
    }
}

/// An `ssh` of ours. Dropping it ends it and everything it started.
struct Ssh {
    child: Child,
    family: Option<ochre_os::Family>,
}

impl Ssh {
    fn start(command: &mut Command) -> Result<Self, Error> {
        let child = command.spawn().map_err(not_started)?;
        let family = child.id().map(ochre_os::Family::of);
        Ok(Self { child, family })
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        // One that was waited for has no number any more.
        if let (Some(family), Some(_)) = (&self.family, self.child.id()) {
            family.end();
        }
    }
}

fn options(target: &Target, strict: bool, asks: bool) -> Vec<String> {
    let host_key = format!(
        "StrictHostKeyChecking={}",
        if strict { "yes" } else { "ask" }
    );
    let batch = format!("BatchMode={}", if asks { "no" } else { "yes" });
    let mut all = vec!["-T".to_owned()];
    for option in [
        host_key.as_str(),
        batch.as_str(),
        "ConnectTimeout=10",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=3",
        // What the config has for a session of the person's own.
        "RemoteCommand=none",
        "RequestTTY=no",
        "PermitLocalCommand=no",
        // A key that a name server vouches for would be taken without a question.
        "VerifyHostKeyDNS=no",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "ForwardX11Trusted=no",
        "Tunnel=no",
        // One that is already signed in may be used; others must not come to depend on this one.
        "ControlMaster=no",
        "EscapeChar=none",
        // Its words decide what the person is told.
        "LogLevel=ERROR",
    ] {
        all.extend(["-o".to_owned(), option.to_owned()]);
    }
    if let Some(port) = target.port() {
        all.extend(["-p".to_owned(), port.to_string()]);
    }
    all
}

/// Whether the config refuses every computer it does not know. That stays; anything looser
/// becomes a question.
async fn strict(ssh: &Path, target: &Target) -> Result<bool, Error> {
    let mut command = command(ssh);
    command.arg("-G");
    if let Some(port) = target.port() {
        command.args(["-p", &port.to_string()]);
    }
    command.args(["--", &target.destination()]);
    command.stdin(Stdio::null());
    quiet(&mut command);
    let child = command.spawn().map_err(not_started)?;
    let family = child.id().map(ochre_os::Family::of);
    let mut output = std::pin::pin!(child.wait_with_output());
    let Ok(answer) = tokio::time::timeout(Duration::from_secs(10), &mut output).await else {
        // The config can have it run programs.
        if let Some(family) = family {
            family.end();
        }
        return Err(Error::Unreachable(
            "ssh does not read its config".to_owned(),
        ));
    };
    let answer = answer.map_err(here)?;
    if !answer.status.success() {
        return Err(Error::Unreachable(line(&String::from_utf8_lossy(
            &answer.stderr,
        ))));
    }
    let answer = String::from_utf8_lossy(&answer.stdout).to_ascii_lowercase();
    let value = answer
        .lines()
        .find_map(|line| line.trim().strip_prefix("stricthostkeychecking "));
    Ok(matches!(value.map(str::trim), Some("yes" | "true")))
}

/// What runs on the other computer. It is the same for every one and takes nothing from here.
///
/// The user's shell there reads it, whichever that is: Base64 keeps the script from all of them.
/// On Windows that shell is `cmd`, which knows no `sh` and goes on after the `||`; elsewhere the
/// script always ends well.
fn there() -> String {
    let script = base64::engine::general_purpose::STANDARD.encode(include_str!("ssh/find.sh"));
    let run = far::COMMAND;
    format!(
        "sh -c 'eval \"$(echo {script} | base64 -d)\"' \
         || \"%LOCALAPPDATA%\\Programs\\Ochre\\ochre.exe\" {run} || ochre {run} || echo {MARK}{NONE}"
    )
}

/// Counts down while the person is not asked anything.
async fn patience(desk: &Desk) {
    let step = Duration::from_millis(250);
    let mut left = PATIENCE;
    while !left.is_zero() {
        tokio::time::sleep(step).await;
        if desk.waits.load(Ordering::Relaxed) == 0 {
            left = left.saturating_sub(step);
        }
    }
}

/// The first line with our mark, without it.
async fn greeting(from: &mut (impl AsyncBufRead + Unpin)) -> Option<String> {
    let mut line = Vec::new();
    for _ in 0..GREETING {
        match from.read_u8().await.ok()? {
            b'\n' => {
                let text = String::from_utf8_lossy(&line);
                if let Some((_, said)) = text.split_once(MARK) {
                    return Some(said.trim().to_owned());
                }
                line.clear();
            }
            byte if line.len() < 1024 => line.push(byte),
            _ => {}
        }
    }
    None
}

/// Keeps the end of what `ssh` says.
async fn remember(mut from: impl tokio::io::AsyncRead + Unpin, said: Arc<Mutex<Vec<u8>>>) {
    let mut buffer = [0; 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
        said.extend_from_slice(&buffer[..count]);
        let over = said.len().saturating_sub(WORDS);
        said.drain(..over);
    }
}

/// The last lines of `text`, short enough to show.
fn line(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.chars().filter(|c| !c.is_control()).take(300).collect())
        .filter(|line: &String| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(3)..].join("\n")
}

fn explain(said: &str, greeting: Option<&str>, asked: bool) -> Error {
    let has = |text: &str| said.contains(text);
    if has("unrecognized subcommand") && has(far::COMMAND) {
        Error::OldOchre
    } else if greeting == Some(NONE) {
        Error::NoOchre
    } else if has("HOST IDENTIFICATION HAS CHANGED") || has("REVOKED HOST KEY") {
        let place = said.lines().find(|line| line.starts_with("Offending "));
        Error::KeyChanged(line(place.unwrap_or_default()))
    } else if has("Host key verification failed") {
        Error::UnknownKey
    } else if has("Permission denied (") || has("Too many authentication failures") {
        if asked {
            Error::NotLetIn(line(said))
        } else {
            Error::AsksForSignIn
        }
    } else {
        Error::Unreachable(line(said))
    }
}

/// A way to the Ochre of another computer. Dropping it ends the `ssh` it goes through.
pub(crate) struct Tunnel {
    pub(crate) port: u16,
    mux: Arc<Mux>,
    alive: Arc<AtomicBool>,
    /// Changes with everything the other side says.
    heard: watch::Receiver<()>,
    answers: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
    task: tokio::task::AbortHandle,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// However the tunnel ends, its connections end with it.
struct Ending(Arc<Mux>, Arc<AtomicBool>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.1.store(false, Ordering::Release);
        self.0.close();
    }
}

impl Tunnel {
    async fn start(
        ssh: Ssh,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    ) -> io::Result<Arc<Self>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let (mux, frames) = Mux::new();
        let alive = Arc::new(AtomicBool::new(true));
        let (hears, heard) = watch::channel(());
        let (answered, answers) = mpsc::channel(4);
        let ending = Ending(mux.clone(), alive.clone());
        let task = tokio::spawn(run(
            ending, ssh, input, output, listener, frames, hears, answered,
        ))
        .abort_handle();
        Ok(Arc::new(Self {
            port,
            mux,
            alive,
            heard,
            answers: tokio::sync::Mutex::new(answers),
            task,
        }))
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// After this computer slept, an `ssh` can hold a connection that is long gone.
    async fn answers(&self) -> bool {
        let mut heard = self.heard.clone();
        heard.mark_unchanged();
        let asked = async {
            self.mux.send(Frame::Ping).await.ok()?;
            heard.changed().await.ok()
        };
        let answered = tokio::time::timeout(ALIVE_WITHIN, asked).await;
        self.alive() && matches!(answered, Ok(Some(())))
    }

    async fn code(&self, admin: bool) -> Result<String, Error> {
        let mut answers = self.answers.lock().await;
        let asked = async {
            let ask = serde_json::to_vec(&Ask::Pair { admin }).ok()?;
            self.mux.send(Frame::Said(ask)).await.ok()?;
            serde_json::from_slice(&answers.recv().await?).ok()
        };
        let answer = tokio::time::timeout(Duration::from_secs(20), asked).await;
        match answer.ok().flatten() {
            Some(Answer::Code(code)) => Ok(code),
            Some(Answer::Failed(why)) => Err(Error::NotStarted(line(&why))),
            None => Err(Error::Unreachable("no pairing code came".to_owned())),
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "the parts of one tunnel, once")]
async fn run(
    ending: Ending,
    mut ssh: Ssh,
    mut input: ChildStdin,
    mut output: BufReader<ChildStdout>,
    listener: TcpListener,
    frames: mpsc::Receiver<Frame>,
    hears: watch::Sender<()>,
    answered: mpsc::Sender<Vec<u8>>,
) {
    // Gone before the port is: another program could take that, and gets no token.
    let ending = ending;
    let mux = &ending.0;
    let read = async {
        loop {
            let frame = match Frame::read(&mut output).await {
                Ok(frame) => frame,
                Err(error) => return error,
            };
            hears.send_replace(());
            match mux.take(frame) {
                // It gets no connection to anything here.
                Ok(Some(Event::Open(_))) => return io::ErrorKind::InvalidData.into(),
                Ok(Some(Event::Said(said))) => {
                    let _ = answered.try_send(said);
                }
                Ok(None) => {}
                Err(error) => return error,
            }
        }
    };
    let accept = async {
        let mut id = 0_u32;
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            if !mux.has_room() {
                continue;
            }
            id = id.wrapping_add(1);
            let _ = stream.set_nodelay(true);
            // In this order: nothing of a connection may come before its opening.
            if mux.send(Frame::Open(id)).await.is_err() {
                return;
            }
            mux.carry(id, async move { Ok(stream) });
        }
    };
    let ping = async {
        loop {
            tokio::time::sleep(PING_EVERY).await;
            if mux.send(Frame::Ping).await.is_err() {
                return;
            }
        }
    };
    let why = tokio::select! {
        error = read => Some(error),
        ended = mux::write(frames, &mut input) => ended.err(),
        () = accept => None,
        () = ping => None,
        _ = ssh.child.wait() => None,
    };
    tracing::info!(?why, "the tunnel to a machine ended");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn what_ssh_says_is_told_apart() {
        let changed = "@@@@@\n@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\n\
            Offending ED25519 key in /x/known_hosts:3\nHost key verification failed.\n";
        assert_eq!(
            explain(changed, None, true),
            Error::KeyChanged("Offending ED25519 key in /x/known_hosts:3".into())
        );
        let unknown = "No ED25519 host key is known for box and you have requested strict checking.\n\
            Host key verification failed.\n";
        assert_eq!(explain(unknown, None, false), Error::UnknownKey);
        let denied = "me@box: Permission denied (publickey,password).\n";
        assert_eq!(explain(denied, None, false), Error::AsksForSignIn);
        assert!(matches!(explain(denied, None, true), Error::NotLetIn(_)));
        assert_eq!(explain("sh: x\n", Some(NONE), true), Error::NoOchre);
        let old = "error: unrecognized subcommand 'over-ssh'\n";
        assert_eq!(explain(old, None, true), Error::OldOchre);
        let long = format!("{}\n\u{1b}[31mlast\n", "x".repeat(5000));
        let Error::Unreachable(shown) = explain(&long, None, true) else {
            panic!("a reason nobody knows is passed on");
        };
        assert!(shown.len() < 400 && shown.ends_with("\n[31mlast"));
    }

    #[test]
    fn nothing_of_the_config_that_opens_a_door_is_used() {
        let target = Target::parse("me@box", "2222").expect("a target");
        let options = options(&target, false, false).join(" ");
        for option in [
            "StrictHostKeyChecking=ask",
            "BatchMode=yes",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "RemoteCommand=none",
            "VerifyHostKeyDNS=no",
            "-p 2222",
        ] {
            assert!(options.contains(option), "{option}");
        }
        let mut ssh = command(Path::new("ssh"));
        quiet(&mut ssh);
        let env: HashMap<_, _> = ssh.as_std().get_envs().collect();
        assert_eq!(
            env[OsStr::new("SSH_ASKPASS_REQUIRE")],
            Some(OsStr::new("never"))
        );
        for name in ["SSH_ASKPASS", "DISPLAY", "WAYLAND_DISPLAY"] {
            assert_eq!(env[OsStr::new(name)], None, "{name}");
        }

        // Quotes in pairs, and nothing `cmd` or a shell reads outside of them but `||`.
        let there = there();
        assert!(there.len() < 8000 && there.is_ascii() && !there.contains('\n'));
        let outside: String = there.split('"').step_by(2).collect();
        assert!(
            !outside
                .replace("||", "")
                .contains(['|', '>', '<', '&', '(', ')', ';'])
        );
    }
}
