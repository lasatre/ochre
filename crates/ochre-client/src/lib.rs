//! The client half of the host protocol (ADR-020, ADR-033). A [`Client`] sends typed requests
//! over a [`Link`] and hands everything else the host says to whoever listens. It has no engine
//! dependency, so the browser build links it.

mod client;
mod link;

pub use client::{Client, ClientError};
pub use link::{Link, LinkEnd};

#[cfg(test)]
mod tests;
