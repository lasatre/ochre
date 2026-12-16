//! The change stream the engine publishes and a client follows.

use ochre_core::{Event, ItemId, ThreadId, TurnId};
use std::sync::Arc;

/// A change the UI, MCP and CLI can follow.
#[derive(Clone, Debug)]
pub enum Update {
    /// Events committed and applied to the read model, in order.
    Committed(Arc<Vec<Event>>),
    /// Streaming assistant text, not persisted. The item is recorded with the full text later,
    /// under the same `item_id`.
    TextDelta {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// Live output of a running command, not persisted. The item is recorded with the whole
    /// output when the command ends, under the same `item_id`.
    OutputDelta {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// One of the thread's terminals has new output or exited; read it with `Ochre::terminal`.
    Terminal {
        thread_id: ThreadId,
        terminal_id: String,
    },
    /// Claude Code's commands and skills became known; read them with `Ochre::catalog`.
    Catalog,
    /// A thread got a predicted next message; read it with `Ochre::prompt_suggestion`.
    PromptSuggestion(ThreadId),
    /// A prompt link arrived; the window takes it with `Ochre::take_prompt_links`.
    PromptLink,
    /// A worktree cleanup sweep finished; read it with `Ochre::cleanup_report`.
    Cleanup,
    /// The scheduled tasks changed; read them with `Ochre::scheduled_tasks`.
    ScheduledTasks,
    /// A workflow run, question or definition changed; read them with `Ochre::workflows`.
    Workflows,
    /// A provider's sign-in changed, or its login terminal printed; read it with
    /// `Ochre::auth_state` (the key is `acp_auth::Target::key`).
    AcpAuth(String),
    /// Antigravity's runtime installation changed; read it with `Ochre::antigravity_install`.
    Antigravity,
    /// Subscription limit windows were read; see `Ochre::usage_limits`.
    UsageLimits,
    /// The user's themes or the theme in use changed; read them with `Ochre::custom_themes`
    /// and `Ochre::settings`.
    Themes,
    /// The keybindings file changed; read it with `Ochre::keybindings`.
    Keybindings,
    /// Network access, Tailscale or the tunnel changed settings or state; read them with
    /// `Ochre::reach`.
    Reach,
    /// The settings were written (by this window or another client); read them with
    /// `Ochre::settings`.
    Settings,
}
