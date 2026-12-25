//! The Linux side of the safe API in `lib.rs`: files of the system, and the desktop's services
//! over D-Bus. Each of them may be missing; then the answer is "nothing known".

pub(crate) mod atspi;
pub(crate) mod bus;
pub(crate) mod display;
pub(crate) mod editors;
pub(crate) mod entries;
pub(crate) mod entry_icon;
pub(crate) mod files;
pub(crate) mod icons;
pub(crate) mod network;
pub(crate) mod notify;
pub(crate) mod portal;
pub(crate) mod power;
pub(crate) mod session;
pub(crate) mod session_end;
pub(crate) mod spawn;
pub(crate) mod speech;
pub(crate) mod terminal;
pub(crate) mod x11;

/// A shortcut being watched for, in one of the two ways.
pub(crate) enum Watch {
    Keys(#[expect(dead_code, reason = "watches until it is dropped")] x11::Hook),
    Desktop(#[expect(dead_code, reason = "held until it is dropped")] portal::Shortcut),
}

/// Whether the session is a Wayland one, where an X server knows only its own programs.
pub(crate) fn wayland() -> bool {
    ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}
