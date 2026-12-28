//! The machine's power and lock state for [`ochre_wire::background`] (T3's `HostPowerSnapshot`).
//!
//! Windows is asked directly; Linux reads `/sys` and asks the desktop's services. Other platforms
//! report nothing known, which pauses nothing.

use ochre_wire::background::Host;

/// One reading of this machine. May block; call it off the UI thread. A failed query is an unknown reading.
pub fn read() -> Host {
    read_host()
}

#[cfg(windows)]
fn read_host() -> Host {
    crate::win::power::read()
}

#[cfg(target_os = "linux")]
fn read_host() -> Host {
    crate::linux::power::read()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read_host() -> Host {
    Host::default()
}
