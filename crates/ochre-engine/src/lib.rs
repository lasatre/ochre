//! Ochre's engine: durable store, effect worker, provider adapters and the [`Ochre`] facade
//! that the UI, MCP server and CLI all call (ADR-007).

pub mod automation;
pub mod background;
pub mod browser_profile;
pub mod checkpoints;
pub mod doctor;
pub mod editors;
pub mod favicon;
pub mod github;
pub mod github_page;
pub mod github_pr;
mod github_stack;
pub mod host_power;
pub mod host_pressure;
pub mod host_resources;
pub mod html_render;
pub mod issues;
pub mod keybindings;
pub mod mcp_app;
pub mod milestones;
pub mod models;
mod notify;
mod ochre;
pub mod output;
pub mod paths;
pub mod policy;
pub mod port_scanner;
pub mod pr_handoff;
pub mod pr_page;
pub mod preview;
pub mod process;
pub mod process_monitor;
pub mod project_file;
pub mod prompt_link;
pub mod provider;
pub mod provider_updates;
pub mod reclaim;
pub mod recording;
pub mod review_guide;
pub mod scm_text;
pub mod secrets;
pub mod settings;
pub mod snapshot;
pub mod store;
pub mod task_folders;
pub mod terminal_links;
pub mod terminals;
pub mod textgen;
pub mod themes;
pub mod thread_notify;
pub mod thread_search;
pub mod tools;
pub mod trace;
pub mod trace_diagnostics;
pub mod triage;
pub mod usage;
pub mod voice;
pub mod workspace;
pub mod workspace_folders;

pub use ochre::acp_auth;
pub use ochre::acp_registry;
pub use ochre::acp_sessions;
pub use ochre::agent_sessions;
pub use ochre::agent_sessions_import;
pub use ochre::antigravity;
pub use ochre::cleanup;
pub use ochre::delegation;
pub use ochre::issues_ops;
pub use ochre::multi_repo;
pub use ochre::pr_page_ops;
pub use ochre::pr_watch;
pub use ochre::pull_requests;
pub use ochre::scheduled_tasks;
pub use ochre::scheduled_webhooks;
pub use ochre::scratch;
pub use ochre::secret_requests;
pub use ochre::source_control;
pub use ochre::thread_mcp;
pub use ochre::{
    Config, ContextTransfer, ImportSummary, LaunchThread, NewWorktree, Ochre, OchreError,
    PromptSuggestion, ProviderStatus, RESUME_PROMPT, RefSelection, SETUP_THREAD_ID, ShelfAction,
    ThreadSummary, ThreadView, Update,
};
pub use ochre_core as core;
pub use ochre_git as git;
pub use ochre_terminal as terminal;
