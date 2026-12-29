//! The Win32 and COM calls behind the safe API in `lib.rs`.

pub mod awake;
pub(crate) mod capture;
pub mod console;
pub(crate) mod display;
pub(crate) mod flash;
pub(crate) mod hook;
pub(crate) mod icon;
pub(crate) mod identity;
pub(crate) mod keys;
pub(crate) mod links;
pub mod listeners;
pub(crate) mod machine;
pub(crate) mod network;
pub(crate) mod power;
pub mod processes;
pub(crate) mod seal;
pub(crate) mod shell;
pub(crate) mod shortcut_icon;
pub(crate) mod speech;
pub(crate) mod toast;
pub(crate) mod uia;
pub(crate) mod user_path;
pub(crate) mod window;
pub(crate) mod window_icon;

use windows::Win32::Foundation::HWND;

/// An `HWND` from the integer the API passes around.
pub(crate) fn hwnd(id: isize) -> HWND {
    HWND(id as *mut std::ffi::c_void)
}

/// UTF-16, NUL-terminated, for a wide-string argument.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(any(test, feature = "scratch"))]
pub mod scratch;
