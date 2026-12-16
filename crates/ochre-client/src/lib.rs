//! The client half of the host protocol (ADR-020, ADR-033). A [`Client`] sends typed requests
//! over a [`Link`] and hands everything else the host says to whoever listens. It has no engine
//! dependency, so the browser build links it. It also keeps a replica of the host's state, so
//! reads of projects, threads and watched threads need no request.

mod client;
mod host;
mod link;
mod preview;
mod terminals;
mod threads;
mod update;

pub use client::{Client, ClientError, ThreadWatch, TopicWatch};
pub use link::{Link, LinkEnd};
pub use terminals::{TerminalInput, TerminalState};
pub use update::ClientUpdate;

#[cfg(test)]
mod tests;
