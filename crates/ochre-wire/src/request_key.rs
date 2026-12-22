//! Keys for requests that create or send something (ADR-033). The client makes one key per call
//! and repeats it when it asks again after a dropped connection; the host remembers the keys it
//! has seen and answers a repeat with the first result, so the work happens once.

use std::time::Duration;

/// How long after a keyed request finished the host still answers its key.
pub const KEPT_FOR: Duration = Duration::from_secs(600);

/// How old a request may be when a client asks again. Under [`KEPT_FOR`] by a wide margin: a
/// host that has forgotten the key would do the work a second time.
pub const ASK_AGAIN_WITHIN: Duration = Duration::from_secs(300);

/// A key is a UUID; anything longer than this is refused.
pub const MAX_LEN: usize = 64;

/// The [`crate::ServerMessage::Hello`] feature of a host that remembers keys.
pub const FEATURE: &str = "request-keys";

/// Methods whose repetition does something twice (a second message, thread, commit, comment) or
/// answers a question that is already answered. The rest either only set a value or are not
/// asked again: a call without a key that the connection cut off fails, as it always did.
/// Results of these are small, because the host keeps them; the one creating method left out is
/// `access_create_grant`, whose result is a secret.
const KEYED: &[&str] = &[
    "dispatch",
    "send",
    "respond_request",
    "thread_fork",
    "thread_side_chat",
    "thread_launch",
    "thread_merge_back",
    "thread_move_workspace",
    "thread_send_to",
    "thread_send_fresh",
    "thread_steer",
    "request_answer",
    "queued_send_now",
    "queue_resume",
    "thread_idle_compaction",
    "plan_implement",
    "secret_answer",
    "run_chat_command",
    "scheduled_task_upsert",
    "scheduled_task_run",
    "workflow_signal",
    "acp_registry_add",
    "acp_local_add",
    "acp_session_import",
    "workspace_create",
    "attachment_put",
    "project_create",
    "project_new",
    "project_clone",
    "project_script_run",
    "project_from_thread",
    "task_folder_add_repository",
    "scratch_ensure",
    "agent_sessions_import",
    "t3_import",
    "git_action_run",
    "vcs_publish",
    "pr_page_act",
    "pr_page_quick",
    "pr_page_merge",
    "pr_page_comment",
    "pr_page_review",
    "pr_page_react",
    "pr_page_checkout",
    "guide_generate",
    "issue_comment",
    "issue_react",
    "preview_open",
];

/// Whether a client gives a request for `method` a key.
#[must_use]
pub fn is_keyed(method: &str) -> bool {
    KEYED.contains(&method)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scope, scope_of};

    #[test]
    fn every_keyed_method_exists_and_changes_something() {
        for method in KEYED {
            assert!(
                matches!(scope_of(method), Some(Scope::Operate | Scope::Admin)),
                "{method}"
            );
        }
    }
}
