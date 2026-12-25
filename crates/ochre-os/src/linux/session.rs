//! The desktop session of the user, for a process that was started outside of it (the background
//! service): where its screen is, which only the systemd user manager can tell.

use super::bus::{self, Service};

const NAMES: [&str; 3] = ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"];

fn has_screen(get: &dyn Fn(&str) -> Option<String>) -> bool {
    NAMES[..2]
        .iter()
        .any(|name| get(name).is_some_and(|v| !v.trim().is_empty()))
}

/// Whether this process has a screen of its own.
pub(crate) fn here() -> bool {
    has_screen(&|name| std::env::var(name).ok())
}

/// The variables that lead to the desktop's screen when this process has none; empty when it has
/// one, or when there is no desktop either.
pub(crate) fn vars() -> Vec<(String, String)> {
    if here() {
        return Vec::new();
    }
    const MANAGER: Service = Service {
        name: "org.freedesktop.systemd1",
        path: "/org/freedesktop/systemd1",
        interface: "org.freedesktop.systemd1.Manager",
    };
    let environment = bus::session()
        .ok()
        .filter(|bus| MANAGER.runs(bus))
        .and_then(|bus| MANAGER.property::<Vec<String>>(&bus, "Environment"))
        .unwrap_or_default();
    pick(&environment)
}

fn pick(environment: &[String]) -> Vec<(String, String)> {
    let found: Vec<(String, String)> = environment
        .iter()
        .filter_map(|entry| entry.split_once('='))
        .filter(|(name, value)| NAMES.contains(name) && !value.trim().is_empty())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let get = |name: &str| {
        found
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    if has_screen(&get) { found } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_managers_environment_gives_the_screen_and_nothing_else() {
        let list = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let found = pick(&list(&["PATH=/x", "DISPLAY=:1", "XAUTHORITY=/run/a=b"]));
        assert_eq!(
            found,
            [
                ("DISPLAY".to_owned(), ":1".to_owned()),
                ("XAUTHORITY".to_owned(), "/run/a=b".to_owned())
            ]
        );
        // A key without a screen opens nothing.
        assert!(pick(&list(&["XAUTHORITY=/run/a", "DISPLAY="])).is_empty());
    }
}
