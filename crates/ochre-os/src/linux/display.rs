//! Whether the screen shows anything: the screen savers and lock screens of the desktops say when
//! they cover it, and GNOME's compositor when it turns the screens off.

use std::collections::HashSet;

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::OwnedValue;
use zbus::{MatchRule, message::Type};

use super::bus::{self, Service};

type Tell = Box<dyn Fn(bool) + Send + Sync>;

const fn saver(name: &'static str, path: &'static str) -> Service<'static> {
    Service {
        name,
        path,
        interface: name,
    }
}

const SAVERS: [Service; 5] = [
    saver(
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
    ),
    saver("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
    saver("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
    saver("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
    saver("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
];
const MUTTER: Service = Service {
    name: "org.gnome.Mutter.DisplayConfig",
    path: "/org/gnome/Mutter/DisplayConfig",
    interface: "org.gnome.Mutter.DisplayConfig",
};
const POWER_SAVE: &str = "PowerSaveMode";

/// Tells `tell` at once and at every change, on a thread of its own, until the process ends.
/// `false` without a session bus: nobody would tell.
pub(crate) fn watch(tell: Tell) -> bool {
    bus::session().and_then(|bus| watch_on(bus, tell)).is_ok()
}

fn watch_on(bus: Connection, tell: Tell) -> zbus::Result<()> {
    // Before the first look, so that a change in between is not missed.
    let mut signals = Vec::new();
    for (interface, member) in [
        (None, "ActiveChanged"),
        (Some("org.freedesktop.DBus.Properties"), "PropertiesChanged"),
        (Some("org.freedesktop.DBus"), "NameOwnerChanged"),
    ] {
        let mut rule = MatchRule::builder().msg_type(Type::Signal).member(member)?;
        if let Some(interface) = interface {
            rule = rule.interface(interface)?;
        }
        if member == "PropertiesChanged" {
            rule = rule.path(MUTTER.path)?;
        }
        signals.push(rule.build());
    }
    let mut dark = Dark::default();
    let (send, changes) = std::sync::mpsc::channel();
    for rule in signals {
        let messages = MessageIterator::for_match_rule(rule, &bus, Some(64))?;
        let send = send.clone();
        std::thread::Builder::new()
            .name("ochre-screen".into())
            .spawn(move || {
                for message in messages.flatten() {
                    if let Some(change) = read(&message)
                        && send.send(change).is_err()
                    {
                        return;
                    }
                }
            })?;
    }
    for service in SAVERS.iter().filter(|s| s.runs(&bus)) {
        if let Ok(active) = service.call::<_, bool>(&bus, "GetActive", &()) {
            dark.set(service.name, active);
        }
    }
    if MUTTER.runs(&bus)
        && let Some(mode) = MUTTER.property::<i32>(&bus, POWER_SAVE)
    {
        dark.set(MUTTER.name, mode > 0);
    }
    std::thread::Builder::new()
        .name("ochre-screen".into())
        .spawn(move || {
            let mut told = dark.on();
            tell(told);
            for (name, off) in changes {
                dark.set(name, off);
                if dark.on() != told {
                    told = dark.on();
                    tell(told);
                }
            }
        })?;
    Ok(())
}

/// Who says that the screen shows nothing.
#[derive(Default)]
struct Dark(HashSet<&'static str>);

impl Dark {
    fn set(&mut self, name: &'static str, off: bool) {
        if off {
            self.0.insert(name);
        } else {
            self.0.remove(name);
        }
    }

    fn on(&self) -> bool {
        self.0.is_empty()
    }
}

fn read(message: &zbus::Message) -> Option<(&'static str, bool)> {
    let header = message.header();
    let body = message.body();
    match header.member()?.as_str() {
        "ActiveChanged" => {
            let interface = header.interface()?;
            let saver = SAVERS.iter().find(|s| s.interface == interface.as_str())?;
            Some((saver.name, body.deserialize::<bool>().ok()?))
        }
        "PropertiesChanged" => {
            let (_, changed, _) = body
                .deserialize::<(
                    String,
                    std::collections::HashMap<String, OwnedValue>,
                    Vec<String>,
                )>()
                .ok()?;
            let mode = i32::try_from(changed.get(POWER_SAVE)?).ok()?;
            Some((MUTTER.name, mode > 0))
        }
        // One that crashed while it covered the screen covers it no more.
        "NameOwnerChanged" => {
            let (name, _, owner) = body.deserialize::<(String, String, String)>().ok()?;
            let known = SAVERS.iter().chain([&MUTTER]).find(|s| s.name == name)?;
            owner.is_empty().then_some((known.name, false))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::bus::testing::Bus;
    use std::sync::mpsc;
    use std::time::Duration;

    struct Saver;

    #[zbus::interface(name = "org.gnome.ScreenSaver")]
    impl Saver {
        fn get_active(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_lock_screen_turns_the_screen_off_until_it_goes() {
        let bus = Bus::start();
        let saver = bus
            .builder()
            .name("org.gnome.ScreenSaver")
            .and_then(|b| b.serve_at("/org/gnome/ScreenSaver", Saver))
            .and_then(|b| b.build())
            .expect("saver");
        let (send, told) = mpsc::channel();
        watch_on(
            bus.connect(),
            Box::new(move |on| {
                let _ = send.send(on);
            }),
        )
        .expect("watch");
        let next = || told.recv_timeout(Duration::from_secs(10)).expect("told");
        assert!(!next(), "covered when the watch starts");
        let say = |active: bool| {
            saver
                .emit_signal(
                    None::<&str>,
                    "/org/gnome/ScreenSaver",
                    "org.gnome.ScreenSaver",
                    "ActiveChanged",
                    &active,
                )
                .expect("signal");
        };
        say(false);
        assert!(next());
        say(true);
        assert!(!next());
        // It ends without a word.
        drop(saver);
        assert!(next());
    }
}
