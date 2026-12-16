//! Provider and agent sign-in as the setup screen shows it.

use std::collections::BTreeMap;

use ochre_core::ProviderKind;
use serde::{Deserialize, Serialize};

/// How a method signs in (T3's `ProviderAuthMethod.type`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthKind {
    /// The agent signs in itself, perhaps through a browser link it hands over.
    Agent,
    /// The agent's login command, run in a terminal.
    Terminal {
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    /// Environment variables the user sets on the agent.
    Credentials {
        vars: Vec<String>,
        link: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: AuthKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Starting,
    Waiting,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
}

/// What the sign-in waits on from the user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Interaction {
    #[default]
    None,
    /// The login terminal ([`Ochre::auth_terminal`]).
    Terminal,
    /// A link to open in the browser.
    Browser { url: String, message: String },
    /// A Google sign-in link, and a field for the code its page shows (Antigravity).
    Code { url: String, message: String },
}

/// A provider's sign-in, as the setup screen shows it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuthState {
    pub phase: Phase,
    pub message: Option<String>,
    /// `None` until discovered.
    pub methods: Option<Vec<AuthMethod>>,
    pub discovering: bool,
    pub interaction: Interaction,
    /// A sign-in finished here and nothing about the launch changed since.
    pub signed_in: bool,
    pub can_logout: bool,
    /// The agent lists its own sessions (`sessionCapabilities.list`).
    pub can_list_sessions: bool,
}

impl AuthState {
    pub fn active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Starting | Phase::Waiting | Phase::Verifying
        )
    }
}

/// Who signs in: an added ACP agent, or a built-in CLI.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum Target {
    Agent(String),
    Builtin(ProviderKind),
}

impl Target {
    pub fn key(&self) -> String {
        match self {
            Target::Agent(id) => format!("acp:{id}"),
            Target::Builtin(kind) => format!("{kind:?}"),
        }
    }

    /// The target a [`Self::key`] names.
    pub fn from_key(key: &str) -> Option<Target> {
        if let Some(id) = key.strip_prefix("acp:") {
            return Some(Target::Agent(id.to_owned()));
        }
        ProviderKind::SUPPORTED
            .into_iter()
            .find(|k| format!("{k:?}") == key)
            .map(Target::Builtin)
    }
}

/// Methods that act on one sign-in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetParams {
    pub target: Target,
}

/// `auth_discover`: ask an added agent which sign-in methods it has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverParams {
    pub id: String,
    #[serde(default)]
    pub refresh: bool,
}

/// `auth_start`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartParams {
    pub target: Target,
    pub method: Option<String>,
}

/// `auth_answer_link`: open the link the sign-in found, or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerLink {
    pub target: Target,
    pub accepted: bool,
}

/// `auth_submit_code`: the code a sign-in page showed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitCode {
    pub target: Target,
    pub code: String,
}
