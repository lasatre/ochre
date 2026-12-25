//! Desktop notifications (`org.freedesktop.Notifications`) and the count on the dock's icon.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::Value;
use zbus::{MatchRule, message::Type};

use super::bus::{self, Service};
use crate::{APP_ID, Toast};

const SERVER: Service = Service {
    name: "org.freedesktop.Notifications",
    path: "/org/freedesktop/Notifications",
    interface: "org.freedesktop.Notifications",
};
/// Milliseconds a notification stays that should be seen (Windows' long toast).
const LONG: i32 = 25_000;
/// The server's own time.
const USUAL: i32 = -1;

type Clicked = Arc<dyn Fn(Option<String>) + Send + Sync>;

struct Shown {
    /// The number the server gave it.
    id: u32,
    clicked: Clicked,
    /// Lets a window come to the front; it arrives just before the click it belongs to.
    token: Option<String>,
}

#[derive(Default)]
struct Desk {
    /// Docks forget the count when the connection that told it ends, so it is kept.
    bus: Option<Connection>,
    /// By group and tag.
    shown: HashMap<(String, String), Shown>,
    /// What the server can do; asked once, and again when it is replaced.
    abilities: Option<Vec<String>>,
}

type Shared = Arc<Mutex<Desk>>;

fn desk() -> &'static Shared {
    static DESK: std::sync::OnceLock<Shared> = std::sync::OnceLock::new();
    DESK.get_or_init(Shared::default)
}

fn lock(desk: &Shared) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(|e| e.into_inner())
}

/// Blocks for the server: call it off the UI thread.
pub(crate) fn show(toast: &Toast, clicked: Clicked) -> Result<(), String> {
    show_on(desk(), bus::session, toast, clicked).map_err(|e| e.to_string())
}

pub(crate) fn close(tag: &str, group: &str) {
    let mut desk = lock(desk());
    if let Some(shown) = desk.shown.remove(&(group.to_owned(), tag.to_owned()))
        && let Some(bus) = &desk.bus
    {
        let _ = SERVER.call::<_, ()>(bus, "CloseNotification", &shown.id);
    }
}

/// The number on the dock's icon (Ubuntu's and KDE's docks, and the ones that follow them).
pub(crate) fn badge(count: usize) {
    let desk = desk();
    let mut held = lock(desk);
    if connected(desk, &mut held, bus::session).is_ok()
        && let Some(bus) = &held.bus
    {
        let _ = say_count(bus, count);
    }
}

fn say_count(bus: &Connection, count: usize) -> zbus::Result<()> {
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    let state = HashMap::from([
        ("count", Value::from(count)),
        ("count-visible", Value::from(count > 0)),
    ]);
    bus.emit_signal(
        None::<&str>,
        "/com/canonical/unity/launcherentry/1",
        "com.canonical.Unity.LauncherEntry",
        "Update",
        &(format!("application://{APP_ID}.desktop"), state),
    )
}

/// Connects when there is no connection, and listens for what happens to the notifications.
fn connected(
    desk: &Shared,
    held: &mut Desk,
    connect: impl Fn() -> zbus::Result<Connection>,
) -> zbus::Result<()> {
    if held.bus.is_some() {
        return Ok(());
    }
    let bus = connect()?;
    // Only the server's own signals, so no other program can fake a click.
    let server = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SERVER.name)?
        .interface(SERVER.interface)?
        .build();
    let owner = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, SERVER.name)?
        .build();
    let signals = MessageIterator::for_match_rule(server, &bus, Some(64))?;
    let owners = MessageIterator::for_match_rule(owner, &bus, Some(8))?;
    let listen = |mut messages: MessageIterator, ends: bool| {
        let desk = Arc::downgrade(desk);
        std::thread::Builder::new()
            .name("ochre-notify".into())
            .spawn(move || {
                for message in messages.by_ref().flatten() {
                    let Some(desk) = desk.upgrade() else { return };
                    heard(&desk, &message);
                }
                // The bus is gone; the next notification looks for it again.
                if ends && let Some(desk) = desk.upgrade() {
                    *lock(&desk) = Desk::default();
                }
            })
    };
    listen(signals, true)?;
    listen(owners, false)?;
    held.bus = Some(bus);
    Ok(())
}

fn heard(desk: &Shared, message: &zbus::Message) {
    let header = message.header();
    let body = message.body();
    match header.member().map(|m| m.as_str()) {
        Some("ActivationToken") => {
            if let Ok((id, token)) = body.deserialize::<(u32, String)>()
                && let Some(shown) = lock(desk).shown.values_mut().find(|s| s.id == id)
            {
                shown.token = Some(token);
            }
        }
        Some("ActionInvoked") => {
            let Ok((id, _action)) = body.deserialize::<(u32, String)>() else {
                return;
            };
            let click = {
                let mut desk = lock(desk);
                let shown = desk.shown.values_mut().find(|s| s.id == id);
                shown.map(|s| (s.clicked.clone(), s.token.take()))
            };
            // Without the lock: what it calls may show or close one.
            if let Some((clicked, token)) = click {
                clicked(token);
            }
        }
        Some("NotificationClosed") => {
            if let Ok((id, _reason)) = body.deserialize::<(u32, u32)>() {
                lock(desk).shown.retain(|_, s| s.id != id);
            }
        }
        // Another server counts from the start again.
        Some("NameOwnerChanged") => {
            let mut desk = lock(desk);
            desk.shown.clear();
            desk.abilities = None;
        }
        _ => {}
    }
}

fn show_on(
    desk: &Shared,
    connect: impl Fn() -> zbus::Result<Connection>,
    toast: &Toast,
    clicked: Clicked,
) -> zbus::Result<()> {
    // Held until the server has answered, so a click cannot come before its number is known.
    let mut held = lock(desk);
    connected(desk, &mut held, connect)?;
    let Desk {
        bus: Some(bus),
        shown,
        abilities,
    } = &mut *held
    else {
        return Err(zbus::Error::Failure("no session bus".into()));
    };
    if abilities.is_none() {
        *abilities = Some(SERVER.call(bus, "GetCapabilities", &())?);
    }
    let can = |what: &str| abilities.iter().flatten().any(|a| a == what);
    let body = if can("body-markup") {
        escape(&toast.body)
    } else {
        toast.body.clone()
    };
    let actions = if can("actions") {
        // The name of a click on the notification itself. Some servers show it as a button.
        vec!["default", "Ochre"]
    } else {
        Vec::new()
    };
    let hints = HashMap::from([
        ("desktop-entry", Value::from(APP_ID)),
        // Ochre plays its own.
        ("suppress-sound", Value::from(true)),
        ("urgency", Value::from(1u8)),
    ]);
    let key = (toast.group.clone(), toast.tag.clone());
    let replaces = shown.get(&key).map_or(0, |s| s.id);
    let time = if toast.long { LONG } else { USUAL };
    let id: u32 = SERVER.call(
        bus,
        "Notify",
        &(
            "Ochre",
            replaces,
            APP_ID,
            toast.title.as_str(),
            body,
            actions,
            hints,
            time,
        ),
    )?;
    let new = Shown {
        id,
        clicked,
        token: None,
    };
    shown.insert(key, new);
    Ok(())
}

/// The body is a small markup language, so a title with `<b>` in it would vanish.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::bus::testing::Bus;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    #[derive(Debug, PartialEq)]
    enum Asked {
        Notify {
            replaces: u32,
            title: String,
            body: String,
            time: i32,
        },
        Close(u32),
    }

    struct Server {
        asked: Sender<Asked>,
        next: u32,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Server {
        fn get_capabilities(&self) -> Vec<String> {
            ["actions", "body", "body-markup"]
                .map(str::to_owned)
                .to_vec()
        }

        #[expect(clippy::too_many_arguments, reason = "the interface has them")]
        fn notify(
            &mut self,
            _app: String,
            replaces: u32,
            _icon: String,
            title: String,
            body: String,
            actions: Vec<String>,
            hints: HashMap<String, zbus::zvariant::OwnedValue>,
            time: i32,
        ) -> u32 {
            assert_eq!(actions[0], "default");
            assert!(hints.contains_key("desktop-entry"));
            let _ = self.asked.send(Asked::Notify {
                replaces,
                title,
                body,
                time,
            });
            if replaces != 0 {
                return replaces;
            }
            self.next += 1;
            self.next
        }

        fn close_notification(&self, id: u32) {
            let _ = self.asked.send(Asked::Close(id));
        }
    }

    fn server(bus: &Bus) -> (Connection, Receiver<Asked>) {
        let (asked, seen) = channel();
        let connection = bus
            .builder()
            .name(SERVER.name)
            .and_then(|b| b.serve_at(SERVER.path, Server { asked, next: 6 }))
            .and_then(|b| b.build())
            .expect("server");
        (connection, seen)
    }

    fn toast(tag: &str, body: &str) -> Toast {
        Toast {
            app_id: String::new(),
            title: "Thread <completed>".into(),
            body: body.into(),
            tag: tag.into(),
            group: "g".into(),
            long: tag == "a",
        }
    }

    const PATIENCE: Duration = Duration::from_secs(10);

    #[test]
    fn a_newer_one_takes_the_place_of_the_older_and_a_click_brings_its_token() {
        let bus = Bus::start();
        let (server_bus, asked) = server(&bus);
        let desk = Shared::default();
        let connect = || Ok(bus.connect());
        let (send, clicks) = channel();
        let click = |name: &'static str| -> Clicked {
            let send = send.clone();
            Arc::new(move |token| drop(send.send((name, token))))
        };
        let next = || asked.recv_timeout(PATIENCE).expect("asked");

        show_on(
            &desk,
            connect,
            &toast("a", "1 < 2 & <b>x</b>"),
            click("old"),
        )
        .expect("shown");
        let first = Asked::Notify {
            replaces: 0,
            // Only the body is markup.
            title: "Thread <completed>".into(),
            body: "1 &lt; 2 &amp; &lt;b&gt;x&lt;/b&gt;".into(),
            time: LONG,
        };
        assert_eq!(next(), first);
        show_on(&desk, connect, &toast("a", "again"), click("new")).expect("shown");
        assert!(matches!(next(), Asked::Notify { replaces: 7, .. }));
        show_on(&desk, connect, &toast("b", "other"), click("other")).expect("shown");
        assert!(matches!(
            next(),
            Asked::Notify {
                replaces: 0,
                time: USUAL,
                ..
            }
        ));

        let say = |member: &str, text: &str| {
            server_bus
                .emit_signal(
                    None::<&str>,
                    SERVER.path,
                    SERVER.interface,
                    member,
                    &(7u32, text),
                )
                .expect("signal");
        };
        say("ActivationToken", "token-1");
        say("ActionInvoked", "default");
        let clicked = clicks.recv_timeout(PATIENCE).expect("clicked");
        assert_eq!(clicked, ("new", Some("token-1".to_owned())));

        // Another program's signal is no click.
        bus.connect()
            .emit_signal(
                None::<&str>,
                SERVER.path,
                SERVER.interface,
                "ActionInvoked",
                &(8u32, "default"),
            )
            .expect("signal");
        // One that was closed is not replaced.
        server_bus
            .emit_signal(
                None::<&str>,
                SERVER.path,
                SERVER.interface,
                "NotificationClosed",
                &(7u32, 2u32),
            )
            .expect("signal");
        let deadline = std::time::Instant::now() + PATIENCE;
        while lock(&desk).shown.len() > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(clicks.try_recv().is_err());
        show_on(&desk, connect, &toast("a", "new"), click("x")).expect("shown");
        assert!(matches!(next(), Asked::Notify { replaces: 0, .. }));
    }

    #[test]
    fn a_new_server_starts_afresh_and_none_is_an_error() {
        let bus = Bus::start();
        let desk = Shared::default();
        let connect = || Ok(bus.connect());
        let none: Clicked = Arc::new(|_| {});
        assert!(show_on(&desk, connect, &toast("a", ""), none.clone()).is_err());
        let (first, asked) = server(&bus);
        show_on(&desk, connect, &toast("a", ""), none.clone()).expect("shown");
        assert!(matches!(
            asked.recv_timeout(PATIENCE),
            Ok(Asked::Notify { .. })
        ));
        drop(first);
        let deadline = std::time::Instant::now() + PATIENCE;
        while !lock(&desk).shown.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (_second, asked) = server(&bus);
        show_on(&desk, connect, &toast("a", ""), none).expect("shown");
        assert!(matches!(
            asked.recv_timeout(PATIENCE),
            Ok(Asked::Notify { replaces: 0, .. })
        ));
    }

    #[test]
    fn the_count_is_told_to_the_docks() {
        let bus = Bus::start();
        let dock = bus.connect();
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface("com.canonical.Unity.LauncherEntry")
            .expect("rule")
            .build();
        let mut signals = MessageIterator::for_match_rule(rule, &dock, None).expect("signals");
        say_count(&bus.connect(), 3).expect("told");
        let message = signals.next().expect("one").expect("signal");
        let (app, state) = message
            .body()
            .deserialize::<(String, HashMap<String, zbus::zvariant::OwnedValue>)>()
            .expect("body");
        assert_eq!(app, "application://codes.ochre.desktop.desktop");
        assert_eq!(i64::try_from(&state["count"]), Ok(3));
        assert_eq!(bool::try_from(&state["count-visible"]), Ok(true));
    }
}
