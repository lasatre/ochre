//! SnapShots under Wayland, where no program may look at another one's window or keys: the
//! desktop takes the picture and holds the shortcut, through XDG Desktop Portal (T3's
//! `LinuxSnapShot.ts` and `PortalCaptureShortcut.ts`). A desktop without these portals does not
//! offer it.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ochre_wire::snapshot::DesktopShortcut;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, Message};

use super::bus::{self, Service};

/// The name of Ochre's desktop entry, which a portal shows to the person.
const APP_ID: &str = "codes.ochre.desktop";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENSHOT: Service = portal("org.freedesktop.portal.Screenshot");
const SHORTCUTS: Service = portal("org.freedesktop.portal.GlobalShortcuts");
const REGISTRY: Service = portal("org.freedesktop.host.portal.Registry");
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

/// The `target` of a screenshot that is the window in use.
const ACTIVE_WINDOW: u32 = 8;
const SHORTCUT_ID: &str = "ochre-snap-shot";
/// Asked of the desktop, which may give another one (T3's default on Niri).
const TRIGGER: &str = "CTRL+SHIFT+2";
/// A person reads a permission dialog first.
const CONSENT: Duration = Duration::from_secs(120);
const ANSWER: Duration = Duration::from_secs(5);
const MAX_PNG_BYTES: u64 = 64 * 1024 * 1024;

const fn portal(interface: &'static str) -> Service<'static> {
    Service {
        name: PORTAL,
        path: PATH,
        interface,
    }
}

type Options<'a> = HashMap<&'a str, Value<'a>>;
type Results = HashMap<String, OwnedValue>;

/// Whether the desktop has both portals SnapShots need.
pub(crate) fn offered() -> bool {
    bus::session().is_ok_and(|bus| offers(&bus))
}

fn offers(bus: &Connection) -> bool {
    [SCREENSHOT, SHORTCUTS]
        .iter()
        .all(|portal| portal.property::<u32>(bus, "version").is_some())
}

/// One conversation with the portal: it ties requests and sessions to the connection.
struct Talk {
    bus: Connection,
    messages: Receiver<Message>,
}

impl Talk {
    fn start(bus: Connection) -> zbus::Result<Self> {
        // Tells the portal who asks. Older ones do not have it, and a program that no desktop
        // entry describes is refused; both go on without a name.
        let _ = REGISTRY.call::<_, ()>(&bus, "Register", &(APP_ID, Options::new()));
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(PORTAL)?
            .path_namespace(PATH)?
            .build();
        // Before the first request: an answer can come before its call returns.
        let signals = MessageIterator::for_match_rule(rule, &bus, Some(64))?;
        let (sender, messages) = channel();
        std::thread::Builder::new()
            .name("ochre-portal".into())
            .spawn(move || {
                // Ends with the connection, or when nobody listens any more.
                for message in signals.flatten() {
                    if sender.send(message).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| zbus::Error::Failure(e.to_string()))?;
        Ok(Self { bus, messages })
    }

    /// Makes a request and waits for its answer. `None` when the person or the desktop said no.
    fn request(
        &self,
        send: impl FnOnce(&Connection, &str) -> zbus::Result<OwnedObjectPath>,
        patience: Duration,
    ) -> Result<Option<Results>, String> {
        let token = token();
        let handle = send(&self.bus, &token).map_err(|e| e.to_string())?;
        let until = Instant::now() + patience;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let message = match self.messages.recv_timeout(left) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => {
                    let request = Service {
                        path: handle.as_str(),
                        ..portal(REQUEST)
                    };
                    let _ = request.call::<_, ()>(&self.bus, "Close", &());
                    return Err("Your desktop did not answer.".to_owned());
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The desktop service stopped.".to_owned());
                }
            };
            if !is_signal(&message, REQUEST, "Response")
                || message.header().path().map(ObjectPath::as_str) != Some(handle.as_str())
            {
                continue;
            }
            let (status, results): (u32, Results) =
                message.body().deserialize().map_err(|e| e.to_string())?;
            return Ok((status == 0).then_some(results));
        }
    }
}

fn is_signal(message: &Message, interface: &str, member: &str) -> bool {
    let header = message.header();
    header.interface().is_some_and(|i| i.as_str() == interface)
        && header.member().is_some_and(|m| m.as_str() == member)
}

/// A name for a request that no other one of this connection has.
fn token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "ochre_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The picture the desktop takes, as a PNG: of the window in use where it can, else of what the
/// person picks. `None` when they pick nothing.
pub(crate) fn screenshot() -> Result<Option<Vec<u8>>, String> {
    let bus = bus::session().map_err(|e| e.to_string())?;
    screenshot_on(bus)
}

fn screenshot_on(bus: Connection) -> Result<Option<Vec<u8>>, String> {
    let targets: u32 = SCREENSHOT
        .property(&bus, "AvailableTargets")
        .unwrap_or_default();
    let talk = Talk::start(bus).map_err(|e| e.to_string())?;
    let results = talk.request(
        |bus, token| {
            let mut options = Options::from([
                ("handle_token", token.into()),
                ("modal", false.into()),
                ("interactive", (targets & ACTIVE_WINDOW == 0).into()),
            ]);
            if targets & ACTIVE_WINDOW != 0 {
                options.insert("target", ACTIVE_WINDOW.into());
            }
            SCREENSHOT.call(bus, "Screenshot", &("", options))
        },
        CONSENT,
    )?;
    let Some(mut results) = results else {
        return Ok(None);
    };
    let uri = results
        .remove("uri")
        .and_then(|uri| String::try_from(uri).ok())
        .ok_or("Your desktop returned no picture.")?;
    read_png(&uri).map(Some)
}

/// The file a portal wrote. It belongs to the desktop, so it is never deleted.
fn read_png(uri: &str) -> Result<Vec<u8>, String> {
    let path = file_path(uri).ok_or("Your desktop returned no file.")?;
    let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Your desktop returned no file.".to_owned());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PNG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_PNG_BYTES || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Your desktop returned no picture that can be used.".to_owned());
    }
    Ok(bytes)
}

/// The path of a `file:` address of this machine.
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digit = |b: Option<u8>| char::from(b?).to_digit(16);
            let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
            out.push((high * 16 + low) as u8);
        } else {
            out.push(byte);
        }
    }
    (!out.contains(&0)).then(|| std::ffi::OsString::from_vec(out).into())
}

/// The shortcut, held by the desktop for as long as this lives.
pub(crate) struct Shortcut(Arc<Mutex<Held>>);

enum Held {
    Connecting,
    By(Connection),
    LetGo,
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        let held = std::mem::replace(
            &mut *self.0.lock().unwrap_or_else(|e| e.into_inner()),
            Held::LetGo,
        );
        // The session belongs to the connection, and the thread that listens ends with it.
        if let Held::By(bus) = held {
            let _ = bus.close();
        }
    }
}

/// Asks the desktop for the shortcut, on a thread of its own: the person may be asked first.
pub(crate) fn watch(tell: impl Fn(DesktopShortcut) + Send + 'static) -> std::io::Result<Shortcut> {
    watch_on(bus::session, tell)
}

fn watch_on(
    connect: impl FnOnce() -> zbus::Result<Connection> + Send + 'static,
    tell: impl Fn(DesktopShortcut) + Send + 'static,
) -> std::io::Result<Shortcut> {
    let held = Arc::new(Mutex::new(Held::Connecting));
    let shared = held.clone();
    std::thread::Builder::new()
        .name("ochre-portal-shortcut".into())
        .spawn(move || {
            let ended = connect().map_err(|e| e.to_string()).and_then(|bus| {
                {
                    let mut held = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*held, Held::LetGo) {
                        return Ok(());
                    }
                    *held = Held::By(bus.clone());
                }
                hold(&Talk::start(bus).map_err(|e| e.to_string())?, &tell)
            });
            let wanted = !matches!(
                *shared.lock().unwrap_or_else(|e| e.into_inner()),
                Held::LetGo
            );
            if let (true, Err(error)) = (wanted, ended) {
                eprintln!("no shortcut for SnapShots from the desktop: {error}");
                tell(DesktopShortcut::Keys(None));
            }
        })?;
    Ok(Shortcut(held))
}

fn hold(talk: &Talk, tell: &impl Fn(DesktopShortcut)) -> Result<(), String> {
    let session = talk
        .request(
            |bus, handle| {
                let options = Options::from([
                    ("handle_token", handle.into()),
                    ("session_handle_token", token().into()),
                ]);
                SHORTCUTS.call(bus, "CreateSession", &(options,))
            },
            ANSWER,
        )?
        .and_then(|mut results| results.remove("session_handle"))
        .and_then(|handle| {
            // A string by the specification, an object path in some desktops.
            String::try_from(handle.try_clone().ok()?)
                .or_else(|_| OwnedObjectPath::try_from(handle).map(|path| path.to_string()))
                .ok()
        })
        .ok_or("no session")?;
    let session = OwnedObjectPath::try_from(session).map_err(|e| e.to_string())?;
    let bound = talk.request(
        |bus, handle| {
            let shortcut = Options::from([
                ("description", "Capture a window".into()),
                ("preferred_trigger", TRIGGER.into()),
            ]);
            SHORTCUTS.call(
                bus,
                "BindShortcuts",
                &(
                    &session,
                    vec![(SHORTCUT_ID, shortcut)],
                    "",
                    Options::from([("handle_token", handle.into())]),
                ),
            )
        },
        CONSENT,
    )?;
    let Some(mut bound) = bound else {
        return Err("it was not allowed".to_owned());
    };
    let keys = bound
        .remove("shortcuts")
        .and_then(|list| keys_of(list.try_into().ok()?));
    tell(DesktopShortcut::Keys(keys));
    while let Ok(message) = talk.messages.recv() {
        let header = message.header();
        if is_signal(&message, SHORTCUTS.interface, "Activated") {
            let body = message.body();
            let about = body.deserialize::<(ObjectPath, String, u64, Results)>();
            if about.is_ok_and(|(of, id, ..)| of == *session && id == SHORTCUT_ID) {
                tell(DesktopShortcut::Pressed);
            }
        } else if is_signal(&message, SHORTCUTS.interface, "ShortcutsChanged") {
            let body = message.body();
            if let Ok((of, shortcuts)) = body.deserialize::<(ObjectPath, Vec<(String, Results)>)>()
                && of == *session
            {
                tell(DesktopShortcut::Keys(keys_of(shortcuts)));
            }
        } else if is_signal(&message, SESSION, "Closed")
            && header.path().map(ObjectPath::as_str) == Some(session.as_str())
        {
            return Err("the desktop ended it".to_owned());
        }
    }
    Ok(())
}

/// The keys of the shortcut in a portal's list of `(id, {trigger_description, ...})`.
fn keys_of(shortcuts: Vec<(String, Results)>) -> Option<String> {
    shortcuts
        .into_iter()
        .find(|(id, _)| id == SHORTCUT_ID)
        .and_then(|(_, mut about)| about.remove("trigger_description"))
        .and_then(|keys| String::try_from(keys).ok())
        .map(|keys| keys.trim().to_owned())
        .filter(|keys| !keys.is_empty())
}

#[cfg(test)]
mod tests;
