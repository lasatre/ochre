//! Hermit's engine: durable store, effect worker, provider adapters and the [`Hermit`] facade
//! that the UI, MCP server and CLI all call (ADR-007).

pub mod checkpoints;
mod hermit;
pub mod models;
mod notify;
pub mod paths;
pub mod process;
pub mod provider;
pub mod settings;
pub mod store;
pub mod textgen;

pub use hermit::{
    Config, Hermit, HermitError, ImportSummary, LaunchThread, NewWorktree, ProviderStatus,
    ThreadSummary, ThreadView, Update,
};
pub use hermit_core as core;
pub use hermit_git as git;
pub use hermit_terminal as terminal;
