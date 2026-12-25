//! Short talks with services on the session and system bus.

use std::time::Duration;

use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{DynamicType, OwnedValue};

/// A service that hangs must not hang its caller.
const PATIENCE: Duration = Duration::from_secs(3);

pub(crate) fn session() -> zbus::Result<Connection> {
    Builder::session()?.method_timeout(PATIENCE).build()
}

pub(crate) fn system() -> zbus::Result<Connection> {
    Builder::system()?.method_timeout(PATIENCE).build()
}

/// A service: its bus name, object and interface.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Service<'a> {
    pub name: &'a str,
    pub path: &'a str,
    pub interface: &'a str,
}

impl Service<'_> {
    pub(crate) fn call<A, R>(&self, bus: &Connection, method: &str, args: &A) -> zbus::Result<R>
    where
        A: serde::Serialize + DynamicType,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        bus.call_method(
            Some(self.name),
            self.path,
            Some(self.interface),
            method,
            args,
        )?
        .body()
        .deserialize()
    }

    pub(crate) fn property<T: TryFrom<OwnedValue>>(
        &self,
        bus: &Connection,
        name: &str,
    ) -> Option<T> {
        let properties = Service {
            interface: "org.freedesktop.DBus.Properties",
            ..*self
        };
        let value: OwnedValue = properties.call(bus, "Get", &(self.interface, name)).ok()?;
        T::try_from(value).ok()
    }

    /// Whether it runs now. Asking a service that does not would make the bus start it.
    pub(crate) fn runs(&self, bus: &Connection) -> bool {
        const BUS: Service = Service {
            name: "org.freedesktop.DBus",
            path: "/org/freedesktop/DBus",
            interface: "org.freedesktop.DBus",
        };
        BUS.call(bus, "NameHasOwner", &self.name).unwrap_or(false)
    }
}

/// A bus of a test's own, so that no service of the desktop is asked or answered for.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};

    pub(crate) struct Bus {
        daemon: Child,
        address: String,
    }

    impl Bus {
        pub(crate) fn start() -> Self {
            let mut daemon = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--nopidfile", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("these tests need `dbus-daemon`");
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().expect("stdout"))
                .read_line(&mut address)
                .expect("address");
            Self {
                daemon,
                address: address.trim().to_owned(),
            }
        }

        pub(crate) fn connect(&self) -> Connection {
            self.builder().build().expect("connection")
        }

        pub(crate) fn builder(&self) -> Builder<'_> {
            Builder::address(self.address.as_str())
                .expect("address")
                .method_timeout(PATIENCE)
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }
}
