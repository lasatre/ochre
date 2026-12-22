//! Provider CLI health and update shapes.

use ochre_core::{Millis, PermissionMode, ProviderKind};
use serde::{Deserialize, Serialize};

/// A provider CLI's health, from [`Ochre::provider_status`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub provider: ProviderKind,
    pub enabled: bool,
    /// Ochre has an adapter for it.
    pub supported: bool,
    pub installed: bool,
    pub version: Option<String>,
    /// The executable that would be launched.
    pub binary: String,
    /// Why it is not ready, when it is not.
    pub message: Option<String>,
    /// Installed, but its CLI is signed out (T3's "Not authenticated").
    pub needs_sign_in: bool,
    pub checked_at: Millis,
}

/// A newer version of a provider CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUpdate {
    pub current: String,
    pub latest: String,
    /// What running the update does, as typed.
    pub command: String,
}

/// `provider_status`: one provider's health, from the cache unless `refresh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusParams {
    pub kind: ProviderKind,
    #[serde(default)]
    pub refresh: bool,
}

/// `provider_update_check`: whether a newer version exists; `force` skips the check interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub kind: ProviderKind,
    #[serde(default)]
    pub force: bool,
}

/// `provider_update_check`'s answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFound {
    pub update: Option<ProviderUpdate>,
}

/// `provider_update_run`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRun {
    pub kind: ProviderKind,
}

/// What a provider declares it supports. Orchestration and UI read these, never the kind.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Capabilities {
    pub permission_modes: &'static [PermissionMode],
    pub interrupt: bool,
    pub resume: bool,
    /// The conversation can be rewound to the end of an earlier turn, or branched from it.
    pub rollback: bool,
    /// A message can join the running turn (T3's steer).
    pub steer: bool,
    /// Synthetic user context can lead a prompt: the inline context handoff. Every provider
    /// takes plain prompt text, so all are true; a provider that could not would be no
    /// handoff target.
    pub inline_context: bool,
    /// The provider takes history through its own protocol (T3's Codex `injectHistory`)
    /// instead of in the prompt. None of Ochre's does.
    pub injects_history: bool,
}

pub fn capabilities(kind: ProviderKind) -> Capabilities {
    match kind {
        ProviderKind::ClaudeCode => CLAUDE_CAPABILITIES,
        ProviderKind::OpenCode => ACP_CAPABILITIES,
        // A registry agent's permissions are its own: every tool call may ask.
        ProviderKind::Acp => Capabilities {
            permission_modes: &[PermissionMode::Supervised, PermissionMode::Plan],
            ..ACP_CAPABILITIES
        },
        // T3's Kiro, Grok and fx drivers offer approval-required and full access only.
        ProviderKind::Kiro | ProviderKind::Grok | ProviderKind::Fx => Capabilities {
            permission_modes: &[
                PermissionMode::Supervised,
                PermissionMode::FullAccess,
                PermissionMode::Plan,
            ],
            ..ACP_CAPABILITIES
        },
        // Antigravity always asks; Ochre answers from the thread's mode (T3's policy). A
        // message sent during a turn joins it (agy 1.5's second prompt).
        ProviderKind::Antigravity => Capabilities {
            permission_modes: &[
                PermissionMode::Supervised,
                PermissionMode::AcceptEdits,
                PermissionMode::FullAccess,
                PermissionMode::Plan,
            ],
            steer: true,
            ..ACP_CAPABILITIES
        },
        ProviderKind::Codex => CODEX_CAPABILITIES,
        ProviderKind::Pi => PI_CAPABILITIES,
        ProviderKind::Muse => MUSE_CAPABILITIES,
    }
}

pub const ACP_CAPABILITIES: Capabilities = Capabilities {
    // Enforced through OpenCode's own permission config (`opencode_permission_env`).
    permission_modes: &[
        PermissionMode::Supervised,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAccess,
        PermissionMode::Plan,
    ],
    interrupt: true,
    resume: true,
    rollback: false,
    steer: false,
    inline_context: true,
    injects_history: false,
};

pub const CLAUDE_CAPABILITIES: Capabilities = Capabilities {
    permission_modes: &[
        PermissionMode::Supervised,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAccess,
        PermissionMode::Plan,
    ],
    interrupt: true,
    resume: true,
    rollback: true,
    steer: true,
    inline_context: true,
    injects_history: false,
};

pub const CODEX_CAPABILITIES: Capabilities = Capabilities {
    permission_modes: &[
        PermissionMode::Supervised,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAccess,
        PermissionMode::Plan,
    ],
    interrupt: true,
    resume: true,
    rollback: true,
    steer: true,
    inline_context: true,
    injects_history: false,
};

pub const MUSE_CAPABILITIES: Capabilities = Capabilities {
    // T3: no accept-edits mode; only :ask-me and :unrestricted are mapped.
    permission_modes: &[PermissionMode::Supervised, PermissionMode::FullAccess],
    interrupt: true,
    resume: true,
    // Muse rejects completed-turn forks; a fork or rewind is a handoff of the kept conversation.
    rollback: false,
    steer: true,
    inline_context: true,
    injects_history: false,
};

pub const PI_CAPABILITIES: Capabilities = Capabilities {
    // Auto is not offered: it behaves as Supervised.
    permission_modes: &[
        PermissionMode::Supervised,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAccess,
    ],
    interrupt: true,
    resume: true,
    rollback: true,
    steer: true,
    inline_context: true,
    injects_history: false,
};

/// T3's failure text for a turn a usage limit stopped.
pub const USAGE_LIMIT_MESSAGE: &str =
    "Claude usage limit reached. Send the message again once the limit resets.";

pub const PI_INSTALL_COMMAND: &str =
    "npm install -g --ignore-scripts @earendil-works/pi-coding-agent";

/// The executable a provider is found by on PATH.
pub fn binary_name(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::ClaudeCode => "claude",
        ProviderKind::OpenCode => "opencode",
        ProviderKind::Codex => "codex",
        ProviderKind::Pi => "pi",
        ProviderKind::Muse => "muse",
        ProviderKind::Kiro => "kiro-cli",
        ProviderKind::Grok => "grok",
        ProviderKind::Fx => "fx",
        ProviderKind::Antigravity => "agy",
        ProviderKind::Acp => "",
    }
}

/// The secret a provider variable's own value is kept under.
pub fn provider_env_secret(kind: ProviderKind, name: &str) -> String {
    format!(
        "provider-env-{}-{}",
        binary_name(kind),
        crate::secret_providers::encode(name)
    )
}

/// T3's `parseSemver`: missing parts are 0, build metadata is ignored.
pub fn parse_version(version: &str) -> Option<([u64; 3], Vec<&str>)> {
    let version = version.trim().split('+').next()?;
    let (main, pre) = version.split_once('-').unwrap_or((version, ""));
    let main = main.strip_prefix('v').unwrap_or(main);
    let mut parts = [0; 3];
    for (index, part) in main.split('.').enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *parts.get_mut(index)? = part.parse().ok()?;
    }
    Some((parts, pre.split('.').filter(|p| !p.is_empty()).collect()))
}

/// Semver order; `None` when either does not read as a version.
pub fn compare_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    let (left, left_pre) = parse_version(left)?;
    let (right, right_pre) = parse_version(right)?;
    // A release comes after its prereleases; numbers come before words.
    let key = |p: &str| match p.parse::<u64>() {
        Ok(n) => (0, n, String::new()),
        Err(_) => (1, 0, p.to_owned()),
    };
    Some(
        left.cmp(&right)
            .then_with(|| left_pre.is_empty().cmp(&right_pre.is_empty()))
            .then_with(|| {
                left_pre
                    .iter()
                    .map(|p| key(p))
                    .cmp(right_pre.iter().map(|p| key(p)))
            }),
    )
}
