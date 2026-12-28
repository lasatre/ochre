//! The client half of the host protocol (ADR-020, ADR-033). A [`Client`] sends typed requests
//! over a [`Link`] and hands everything else the host says to whoever listens. It has no engine
//! dependency, so the browser build links it. It also keeps a replica of the host's state, so
//! reads of projects, threads and watched threads need no request.

pub mod cache;
mod client;
mod host;
mod host_files;
#[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
mod kept;
mod link;
#[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
pub mod machines;
mod preview;
#[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
pub mod remote;
mod spawner;
#[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
pub mod ssh;
pub mod supervisor;
mod terminals;
mod threads;
pub mod trace;
mod update;
#[cfg(not(target_arch = "wasm32"))]
mod upload;
#[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
pub mod ws;

pub use client::{Client, ClientError, ThreadWatch, TopicWatch};
pub use link::{ConnectionState, Link, LinkEnd};
pub use spawner::{BoxTask, MaybeSend, Spawner};
pub use terminals::{TerminalInput, TerminalState};
pub use update::ClientUpdate;

#[cfg(test)]
mod tests;
