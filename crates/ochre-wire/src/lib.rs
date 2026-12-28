//! The wire contract between an Ochre host and its clients (ADR-020, ADR-031).
//!
//! No I/O and no engine dependency, so the browser build links it. The state a client replicates is
//! the engine's own [`ochre_core::State`], fed by the same [`ochre_core::Event`] stream; this crate
//! adds the envelopes around it, the request and push shapes, and the DTOs the UI reads that used
//! to live in `ochre-engine`.

mod access;
pub mod acp_registry;
pub mod acp_sessions;
pub mod agent_sessions;
pub mod antigravity;
pub mod attachments;
pub mod auth;
pub mod background;
pub mod browser_profile;
pub mod cdp;
pub mod cleanup;
pub mod closing;
mod dto;
pub mod editors;
pub mod forge;
pub mod forge_links;
pub mod git;
pub mod github;
pub mod github_page;
pub mod github_pr;
pub mod hash;
pub mod host_files;
pub mod host_jobs;
pub mod host_pressure;
pub mod host_resources;
pub mod html_render;
pub mod issues;
pub mod keybindings;
pub mod looks;
pub mod machine;
pub mod mcp_app;
pub mod media;
mod message;
mod methods;
pub mod models;
pub mod multi_repo;
pub mod policy;
pub mod port_scanner;
pub mod pr_handoff;
pub mod pr_page;
pub mod pr_page_ops;
pub mod pr_watch;
pub mod preview;
pub mod process_monitor;
pub mod project_file;
pub mod projects;
pub mod prompt_link;
pub mod providers;
pub mod pull_requests;
pub mod reach;
pub mod read_aloud;
pub mod reclaim;
pub mod recording;
mod replica;
pub mod repository_identity;
pub mod request_key;
pub mod review_guide;
pub mod scheduled;
pub mod scm_hosts;
pub mod scm_text;
mod scope;
pub mod scratch;
pub mod search_fold;
pub mod secret_providers;
pub mod settings;
pub mod snapshot;
pub mod source_control;
pub mod task_folders;
mod terminal;
pub mod terminal_keys;
pub mod text_generators;
pub mod themes;
pub mod thread_groups;
pub mod thread_link;
pub mod thread_notify;
pub mod thread_search;
pub mod threads;
pub mod tools;
pub mod trace_diagnostics;
pub mod triage;
mod update;
pub mod usage;
pub mod voice;
pub mod workflows;
pub mod workspace;
pub mod workspace_folders;
pub mod worktree_setup;

pub use access::*;
pub use dto::*;
pub use message::*;
pub use methods::{Empty, METHODS, Method, method};
pub use replica::Replica;
pub use scope::{Scope, Scopes, scope_of};
pub use terminal::*;
pub use update::Update;

/// Bumped when a message changes shape. The host sends it in [`ServerMessage::Hello`]; a client
/// that does not know it stops.
pub const PROTOCOL: u32 = 1;

#[cfg(test)]
mod tests;
