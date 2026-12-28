//! The end of the session or of the machine, told in time to close: logind before a shutdown,
//! and GNOME's session manager (Cinnamon's and MATE's too) before a logout. Other desktops close
//! the windows and send SIGTERM.

use std::sync::Arc;

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{OwnedFd, OwnedObjectPath};
use zbus::{MatchRule, message::Type};

use super::bus::{self, Service};
use crate::APP_ID;

const LOGIN: Service = Service {
    name: "org.freedesktop.login1",
    path: "/org/freedesktop/login1",
    interface: "org.freedesktop.login1.Manager",
};
const SESSION: Service = Service {
    name: "org.gnome.SessionManager",
    path: "/org/gnome/SessionManager",
    interface: "org.gnome.SessionManager",
};
const CLIENT: &str = "org.gnome.SessionManager.ClientPrivate";

type Tell = Arc<dyn Fn() + Send + Sync>;

/// `tell` runs once for every end that is announced, on a thread of its own.
pub(crate) fn watch(tell: Tell) {
    watch_shutdown(tell.clone());
    if let Ok(bus) = bus::session()
        && SESSION.runs(&bus)
    {
        let _ = logout(bus, tell);
    }
}

/// [`watch`] for the machine alone.
pub(crate) fn watch_shutdown(tell: Tell) {
    if let Ok(bus) = bus::system()
        && LOGIN.runs(&bus)
    {
        let _ = shutdown(bus, tell);
    }
}

fn thread(work: impl FnOnce() + Send + 'static) -> zbus::Result<()> {
    std::thread::Builder::new()
        .name("ochre-session".into())
        .spawn(work)?;
    Ok(())
}

fn shutdown(bus: Connection, tell: Tell) -> zbus::Result<()> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(LOGIN.name)?
        .interface(LOGIN.interface)?
        .member("PrepareForShutdown")?
        .build();
    let signals = MessageIterator::for_match_rule(rule, &bus, None)?;
    // Without it the machine does not wait for anyone. It ends with this process.
    let hold: zbus::Result<OwnedFd> = LOGIN.call(
        &bus,
        "Inhibit",
        &("shutdown", "Ochre", "Saves what is open", "delay"),
    );
    thread(move || {
        let _hold = hold;
        for message in signals.flatten() {
            if message.body().deserialize::<bool>() == Ok(true) {
                tell();
            }
        }
    })
}

fn logout(bus: Connection, tell: Tell) -> zbus::Result<()> {
    let client: OwnedObjectPath = SESSION.call(&bus, "RegisterClient", &(APP_ID, ""))?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SESSION.name)?
        .interface(CLIENT)?
        .path(client.as_str().to_owned())?
        .build();
    let signals = MessageIterator::for_match_rule(rule, &bus, None)?;
    thread(move || {
        let answer = || {
            let client = Service {
                interface: CLIENT,
                path: client.as_str(),
                ..SESSION
            };
            let _ = client.call::<_, ()>(&bus, "EndSessionResponse", &(true, ""));
        };
        for message in signals.flatten() {
            let header = message.header();
            match header.member().map(|m| m.as_str()) {
                // The question whether it may end, which Ochre never holds up.
                Some("QueryEndSession") => answer(),
                Some("EndSession") => {
                    tell();
                    answer();
                }
                Some("Stop") => tell(),
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::bus::testing::Bus;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    const PATIENCE: Duration = Duration::from_secs(10);
    const CLIENT_PATH: &str = "/org/gnome/SessionManager/Client1";

    struct Manager;

    #[zbus::interface(name = "org.gnome.SessionManager")]
    impl Manager {
        fn register_client(&self, app: String, _startup: String) -> OwnedObjectPath {
            assert_eq!(app, APP_ID);
            OwnedObjectPath::try_from(CLIENT_PATH).expect("path")
        }
    }

    struct Client(Sender<&'static str>);

    #[zbus::interface(name = "org.gnome.SessionManager.ClientPrivate")]
    impl Client {
        fn end_session_response(&self, ok: bool, _reason: String) {
            assert!(ok);
            let _ = self.0.send("answered");
        }
    }

    #[test]
    fn a_logout_is_answered_and_told_once_it_is_decided() {
        let bus = Bus::start();
        let (send, seen) = channel();
        let manager = bus
            .builder()
            .name(SESSION.name)
            .and_then(|b| b.serve_at(SESSION.path, Manager))
            .and_then(|b| b.serve_at(CLIENT_PATH, Client(send.clone())))
            .and_then(|b| b.build())
            .expect("manager");
        logout(
            bus.connect(),
            Arc::new(move || {
                let _ = send.send("told");
            }),
        )
        .expect("watch");
        let say = |member: &str| {
            manager
                .emit_signal(None::<&str>, CLIENT_PATH, CLIENT, member, &0u32)
                .expect("signal");
        };
        let next = || seen.recv_timeout(PATIENCE).expect("something");
        say("QueryEndSession");
        assert_eq!(next(), "answered");
        say("EndSession");
        assert_eq!((next(), next()), ("told", "answered"));
    }

    struct Login;

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl Login {
        fn inhibit(&self, what: String, _who: String, _why: String, mode: String) -> OwnedFd {
            assert_eq!((what.as_str(), mode.as_str()), ("shutdown", "delay"));
            let file = std::fs::File::open("/dev/null").expect("file");
            std::os::fd::OwnedFd::from(file).into()
        }
    }

    #[test]
    fn a_shutdown_is_told_and_one_taken_back_is_not() {
        let bus = Bus::start();
        let login = bus
            .builder()
            .name(LOGIN.name)
            .and_then(|b| b.serve_at(LOGIN.path, Login))
            .and_then(|b| b.build())
            .expect("login");
        let (send, seen) = channel();
        shutdown(
            bus.connect(),
            Arc::new(move || {
                let _ = send.send(());
            }),
        )
        .expect("watch");
        for starts in [false, true] {
            login
                .emit_signal(
                    None::<&str>,
                    LOGIN.path,
                    LOGIN.interface,
                    "PrepareForShutdown",
                    &starts,
                )
                .expect("signal");
        }
        seen.recv_timeout(PATIENCE).expect("told");
        assert!(seen.recv_timeout(Duration::from_millis(50)).is_err());
    }
}
