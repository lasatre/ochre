//! UI-agnostic terminal core for Ochre (ADR-010).
//!
//! This crate pairs a PTY (`portable-pty`, ConPTY on Windows) with the
//! `alacritty_terminal` VT parser and exposes a plain-data grid snapshot that a
//! UI framework (rune) can render without touching alacritty types. It mirrors
//! the semantics of the original TS terminal service (`apps/server/src/terminal`):
//! shell choice per OS, UTF-8 setup for PowerShell, TERM default, multiplexer
//! env blocklist, and tree termination.

mod error;
mod palette;
#[cfg(target_os = "linux")]
pub mod procs;
mod screen;
mod shell;
mod terminal;

pub use error::TerminalError;
pub use ochre_wire::terminal_keys::{Key, Modifiers, encode_key};
pub use palette::{DEFAULT_BACKGROUND, DEFAULT_FOREGROUND, Rgb};
pub use screen::{CellPoint, CursorInfo, CursorShape, Screen, ScreenCell, ScreenRow};
pub use terminal::{SpawnOptions, Terminal, WakerFn};
