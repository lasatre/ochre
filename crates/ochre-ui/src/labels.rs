//! Small shared domain labels: T3's permission-mode names and the modes a provider enforces.

use ochre_core::{PermissionMode, ProviderKind};
use ochre_i18n::{Msg, msg};

/// T3's runtime-mode names.
pub(crate) fn permission_label(mode: PermissionMode) -> String {
    const SUPERVISED: Msg = msg!(
        "Supervised",
        context = "permission mode, agent asks before acting"
    );
    const ACCEPT_EDITS: Msg = msg!("Auto-accept edits");
    const FULL_ACCESS: Msg = msg!("Full access");
    const PLAN: Msg = msg!(
        "Plan",
        context = "permission mode, agent plans without editing"
    );
    match mode {
        PermissionMode::Supervised => SUPERVISED,
        PermissionMode::AcceptEdits => ACCEPT_EDITS,
        PermissionMode::FullAccess => FULL_ACCESS,
        PermissionMode::Plan => PLAN,
    }
    .text()
}

/// The permission modes the provider enforces natively; the pickers offer only these.
pub(crate) fn supported_modes(kind: ProviderKind) -> Vec<PermissionMode> {
    ochre_engine::provider::capabilities(kind)
        .permission_modes
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::{permission_label, supported_modes};
    use ochre_core::{PermissionMode, ProviderKind};

    #[test]
    fn claude_code_offers_every_mode_in_t3_order() {
        assert_eq!(
            supported_modes(ProviderKind::ClaudeCode),
            vec![
                PermissionMode::Supervised,
                PermissionMode::AcceptEdits,
                PermissionMode::FullAccess,
                PermissionMode::Plan,
            ]
        );
    }

    #[test]
    fn opencode_offers_the_modes_its_permission_config_enforces_and_plan_by_prompt() {
        // Plan is T3's interaction mode for ACP agents: told in the prompt, with every edit asking.
        assert_eq!(
            supported_modes(ProviderKind::OpenCode),
            vec![
                PermissionMode::Supervised,
                PermissionMode::AcceptEdits,
                PermissionMode::FullAccess,
                PermissionMode::Plan
            ]
        );
    }

    #[test]
    fn labels_match_the_composer_and_settings_wording() {
        assert_eq!(
            permission_label(PermissionMode::AcceptEdits),
            "Auto-accept edits"
        );
        assert_eq!(permission_label(PermissionMode::FullAccess), "Full access");
        assert_eq!(permission_label(PermissionMode::Plan), "Plan");
        assert_eq!(permission_label(PermissionMode::Supervised), "Supervised");
    }
}
