//! Power, lock and idle state behind [`crate::host_power`].

use std::path::Path;

use ochre_wire::background::Host;
use zbus::blocking::Connection;
use zbus::zvariant::OwnedObjectPath;

use super::bus::{self, Service};

/// Its old name and its new one.
const PROFILES: [Service; 2] = [
    Service {
        name: "org.freedesktop.UPower.PowerProfiles",
        path: "/org/freedesktop/UPower/PowerProfiles",
        interface: "org.freedesktop.UPower.PowerProfiles",
    },
    Service {
        name: "net.hadess.PowerProfiles",
        path: "/net/hadess/PowerProfiles",
        interface: "net.hadess.PowerProfiles",
    },
];
const LOGIN: &str = "org.freedesktop.login1";
const SESSION: &str = "org.freedesktop.login1.Session";
const MUTTER_IDLE: Service = Service {
    name: "org.gnome.Mutter.IdleMonitor",
    path: "/org/gnome/Mutter/IdleMonitor/Core",
    interface: "org.gnome.Mutter.IdleMonitor",
};

pub(crate) fn read() -> Host {
    let system = bus::system().ok();
    let login = system.as_ref().and_then(login_session);
    Host {
        locked: login.as_ref().and_then(|s| s.locked),
        on_battery: Some(on_battery(Path::new("/sys/class/power_supply"))),
        low_power: system.as_ref().and_then(low_power),
        idle_secs: idle_secs().or(login.and_then(|s| s.idle_secs)),
        // The kernel lowers it all the time, which says nothing about heat or a power limit.
        speed_limit: None,
    }
}

/// Whether the machine draws on its battery. One without a battery is on mains.
fn on_battery(dir: &Path) -> bool {
    let mut discharging = false;
    let mut unplugged = false;
    let mut battery = false;
    for supply in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let read = |name: &str| {
            std::fs::read_to_string(supply.path().join(name))
                .map(|s| s.trim().to_owned())
                .unwrap_or_default()
        };
        // The battery of a mouse or a headset.
        if read("scope") == "Device" {
            continue;
        }
        match read("type").as_str() {
            "Battery" => {
                battery = true;
                discharging |= read("status") == "Discharging";
            }
            // `Mains`, `USB`, `Wireless`.
            _ => match read("online").as_str() {
                "0" => unplugged = true,
                "" => {}
                _ => return false,
            },
        }
    }
    battery && (discharging || unplugged)
}

fn low_power(bus: &Connection) -> Option<bool> {
    let service = PROFILES.iter().find(|s| s.runs(bus))?;
    let profile: String = service.property(bus, "ActiveProfile")?;
    Some(profile == "power-saver")
}

struct LoginSession {
    locked: Option<bool>,
    /// Known once the desktop calls the session idle, which it does after minutes.
    idle_secs: Option<u64>,
}

/// The user's graphical session. This process may be a service that is in none itself.
fn login_session(bus: &Connection) -> Option<LoginSession> {
    let user = Service {
        name: LOGIN,
        path: "/org/freedesktop/login1/user/self",
        interface: "org.freedesktop.login1.User",
    };
    if !user.runs(bus) {
        return None;
    }
    let display: zbus::zvariant::OwnedValue = user.property(bus, "Display")?;
    let (id, path) = <(String, OwnedObjectPath)>::try_from(display).ok()?;
    if id.is_empty() {
        return None;
    }
    let session = Service {
        name: LOGIN,
        path: path.as_str(),
        interface: SESSION,
    };
    let idle = session.property::<bool>(bus, "IdleHint") == Some(true);
    let since = session
        .property::<u64>(bus, "IdleSinceHint")
        .filter(|_| idle);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(LoginSession {
        locked: session.property(bus, "LockedHint"),
        idle_secs: since.map(|micros| now.saturating_sub(micros / 1_000_000)),
    })
}

/// Seconds since the last input: GNOME's compositor tells, or the X server. Other Wayland
/// compositors tell only those who wait for a time they name.
fn idle_secs() -> Option<u64> {
    if let Ok(bus) = bus::session()
        && MUTTER_IDLE.runs(&bus)
        && let Ok(millis) = MUTTER_IDLE.call::<_, u64>(&bus, "GetIdletime", &())
    {
        return Some(millis / 1000);
    }
    // Under Wayland the X server sees only the input of X programs.
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("WAYLAND_DISPLAY") || !set("DISPLAY") {
        return None;
    }
    x_idle_secs()
}

fn x_idle_secs() -> Option<u64> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::screensaver::ConnectionExt as _;
    let (x, screen) = x11rb::connect(None).ok()?;
    let root = x.setup().roots.get(screen)?.root;
    let info = x.screensaver_query_info(root).ok()?.reply().ok()?;
    Some(u64::from(info.ms_since_user_input) / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder like `/sys/class/power_supply`.
    fn supplies(list: &[(&str, &[(&str, &str)])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        for (name, files) in list {
            let supply = dir.path().join(name);
            std::fs::create_dir(&supply).expect("supply");
            for (file, text) in *files {
                std::fs::write(supply.join(file), format!("{text}\n")).expect("file");
            }
        }
        dir
    }

    #[test]
    fn a_laptop_is_on_battery_when_nothing_feeds_it() {
        let on = |list: &[(&str, &[(&str, &str)])]| on_battery(supplies(list).path());
        let full: &[(&str, &str)] = &[("type", "Battery"), ("status", "Not charging")];
        let falling: &[(&str, &str)] = &[("type", "Battery"), ("status", "Discharging")];
        assert!(on(&[
            ("BAT0", falling),
            ("AC", &[("type", "Mains"), ("online", "0")])
        ]));
        assert!(on(&[("BAT0", falling)]));
        assert!(on(&[
            ("BAT0", full),
            ("AC", &[("type", "Mains"), ("online", "0")])
        ]));
        // A weak charger: the battery helps, and the plug is in.
        assert!(!on(&[
            ("BAT0", falling),
            ("USBC", &[("type", "USB"), ("online", "1")])
        ]));
        assert!(!on(&[("BAT0", full)]));
    }

    #[test]
    fn a_desktop_with_a_wireless_mouse_is_on_mains() {
        let mouse: &[(&str, &str)] = &[
            ("type", "Battery"),
            ("scope", "Device"),
            ("status", "Discharging"),
        ];
        assert!(!on_battery(supplies(&[("hidpp_battery_0", mouse)]).path()));
        assert!(!on_battery(Path::new("/no/such/folder")));
    }

    #[test]
    fn this_machine_can_be_read() {
        assert!(read().on_battery.is_some());
    }
}
