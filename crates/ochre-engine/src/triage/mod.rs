//! T3's "Triage an issue": a session folder with machine facts and a playbook, which a coding
//! agent of the user's reads to investigate an Ochre problem and help file a good issue.
//! `ochre triage` runs an agent CLI on it; the app opens a thread with the prompt
//! ([`TriageService::prepare`], [`Ochre::prepare_triage`](crate::Ochre::prepare_triage)).
//!
//! ## The prompt the app drops into the composer
//!
//! [`TriagePrompt::prompt`] is `Read [triage-playbook.md](<encoded absolute path>) and follow it. `
//! (T3's `serializeComposerFileLink`): the label is the file name with Markdown escaped, the
//! destination the absolute path percent-encoded as `encodeURI` does plus `( ) & # ? \`. A rooted
//! or drive path gets no `./` prefix (a Windows path reads `C:%5CUsers%5C...`). The text ends
//! with a space so the user writes what went wrong after the chip.

mod cli;
mod context;
mod playbook;
mod service;
mod session;
#[cfg(test)]
mod tests;

pub use cli::{
    AGENT_IDS, AGENTS, Agent, CliError, CliOptions, Installed, Launch, installed_agents, run_cli,
};
pub use context::{
    ContextInput, Entry, SourceClone, TriageClient, TriagePaths, build_app_prompt, build_context,
    build_launch_prompt, build_seed_prompt, composer_file_link,
};
pub use playbook::playbook;
pub use service::{Source, TriageError, TriagePrompt, TriageService, pick_source_ref};
pub use session::{Session, describe_owner, source_cache_dir, write_session};

/// Where Ochre's source lives. Every place that names the repository goes through this; the
/// playbook template names it `<<REPO>>`, and `.github/` mirrors the rendered text.
pub const REPOSITORY_SLUG: &str = "lasatre/ochre";

/// The repository's clone URL.
pub fn repository_url() -> String {
    format!("https://github.com/{REPOSITORY_SLUG}")
}

/// The playbook's file name inside a session folder (T3's `TRIAGE_PROMPT_FILE_NAME`).
pub const PROMPT_FILE_NAME: &str = "triage-playbook.md";

/// This build's version; its release tag is `v<VERSION>`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
