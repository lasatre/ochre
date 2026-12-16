//! The window-facing half of MCP Apps: the host protocol an app's page speaks ([`host`]) and the
//! driver that runs one app in a capture view ([`driver`]). What an app's requests need from the
//! session behind it comes through [`driver::AppBackend`].

pub mod driver;
pub mod host;

pub use ochre_wire::mcp_app::{MAX_HEIGHT, PROTOCOL_VERSION, Reference};
