//! What a failed browser tool says. The wording is T3's (`previewAutomation.ts`), with its tool
//! names and product name swapped for Ochre's.

use serde_json::Value;

/// A tool failure: T3's error tag, and the message the agent reads.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationError {
    pub tag: &'static str,
    pub message: String,
    pub detail: Option<Value>,
}

impl std::fmt::Display for AutomationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AutomationError {}

/// T3's `PreviewAutomationControlReason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlReason {
    AgentMismatch,
    UnclaimedTab,
    HumanControl,
    TabRequired,
    Closed,
    Interrupted,
    DialogPending,
    TabLimit,
}

impl ControlReason {
    pub fn name(self) -> &'static str {
        match self {
            ControlReason::AgentMismatch => "agentMismatch",
            ControlReason::UnclaimedTab => "unclaimedTab",
            ControlReason::HumanControl => "humanControl",
            ControlReason::TabRequired => "tabRequired",
            ControlReason::Closed => "closed",
            ControlReason::Interrupted => "interrupted",
            ControlReason::DialogPending => "dialogPending",
            ControlReason::TabLimit => "tabLimit",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            ControlReason::AgentMismatch => {
                "This browser tab belongs to another agent session or a human. Open your own tab."
            }
            ControlReason::UnclaimedTab => {
                "This tab has no agent owner. Ask the user to close it in the browser panel."
            }
            ControlReason::HumanControl => {
                "A human controls this browser tab. Wait until they release control."
            }
            ControlReason::TabRequired => {
                "Multiple browser tabs belong to this session. Pass a tabId from preview_open or from the tabs listed by preview_status."
            }
            ControlReason::DialogPending => {
                "A browser dialog is pending. Read preview_status and resolve it with preview_dialog."
            }
            ControlReason::TabLimit => {
                "Too many browser tabs are open. Close one with preview_close, or reuse a tabId from preview_status tabs."
            }
            ControlReason::Closed => "This browser tab is closed. Call preview_open.",
            ControlReason::Interrupted => {
                "Browser control changed. Take a fresh snapshot before trying again."
            }
        }
    }
}

impl AutomationError {
    fn new(tag: &'static str, message: impl Into<String>) -> Self {
        Self {
            tag,
            message: message.into(),
            detail: None,
        }
    }

    /// The Browser setting "Agent browser access" is off for this thread.
    pub fn unavailable() -> Self {
        Self::new(
            "PreviewAutomationUnavailableError",
            "Browser preview tools are off for this thread. Do not retry them. To check a page, use a headless browser from the shell, such as Playwright, or curl. The user can turn on \"Agent browser access\" in Settings.",
        )
    }

    /// No window shows the preview (a CLI-started owner, or one still starting).
    pub fn no_host(op: &str) -> Self {
        Self::new(
            "PreviewAutomationNoAvailableHostError",
            format!(
                "No preview automation host is available for {op}. Ochre's window may be starting, or not running. Retry preview_status, then call preview_open if no tab is available. If it remains unavailable, report the browser connection failure."
            ),
        )
    }

    pub fn tab_not_found(op: &str, tab: Option<&str>) -> Self {
        Self::new(
            "PreviewAutomationTabNotFoundError",
            match tab {
                Some(tab) => format!(
                    "Preview tab {tab} was not found for {op}. Omit tabId to use the current tab, or call preview_open."
                ),
                None => {
                    format!("No active preview tab was found for {op}. Call preview_open first.")
                }
            },
        )
    }

    pub fn timeout(op: &str, timeout_ms: u64, stages: &[&str], reason: Option<&str>) -> Self {
        let mut message = format!("Preview automation {op} timed out after {timeout_ms}ms.");
        if !stages.is_empty() {
            message.push_str(&format!(" Waiting for: {}.", stages.join(", ")));
        }
        if let Some(reason) = reason {
            message.push(' ');
            message.push_str(reason);
        }
        Self {
            tag: "PreviewAutomationTimeoutError",
            message,
            detail: Some(serde_json::json!({ "timeoutMs": timeout_ms })),
        }
    }

    pub fn control(reason: ControlReason) -> Self {
        Self {
            tag: "PreviewAutomationControlInterruptedError",
            message: reason.message().to_owned(),
            detail: Some(Value::String(reason.name().to_owned())),
        }
    }

    /// An agent tried to answer an HTTP sign-in prompt: only the person can.
    pub fn sign_in_in_panel() -> Self {
        Self {
            tag: "PreviewAutomationControlInterruptedError",
            message: "Enter HTTP sign-in credentials in the Browser panel.".to_owned(),
            detail: Some(Value::String(
                ControlReason::DialogPending.name().to_owned(),
            )),
        }
    }

    pub fn execution(op: &str, reason: impl AsRef<str>) -> Self {
        let reason: String = reason.as_ref().chars().take(500).collect();
        Self::new(
            "PreviewAutomationExecutionError",
            format!("Preview automation {op} failed: {reason}"),
        )
    }

    pub fn stale_ref() -> Self {
        Self {
            tag: "PreviewAutomationInvalidSelectorError",
            message: "This element ref is stale. Navigation, dialogs, and new snapshots replace refs; take a fresh snapshot and use its refs.".to_owned(),
            detail: Some(serde_json::json!({ "staleRef": true })),
        }
    }

    /// `kind` is `locator` or `selector`; `len` the characters the agent sent.
    pub fn invalid_selector(op: &str, kind: &str, len: usize) -> Self {
        let guidance = if kind == "locator" {
            "Use aria-ref=<ref> from the latest snapshot or a role/text selector; put CSS in selector."
        } else {
            "selector takes CSS; use locator for aria-ref=<ref>, role, or text targets."
        };
        Self::new(
            "PreviewAutomationInvalidSelectorError",
            format!(
                "Preview automation {op} received an invalid {kind} ({len} characters). {guidance}"
            ),
        )
    }

    pub fn not_editable(op: &str, kind: Option<(&str, usize)>) -> Self {
        Self::new(
            "PreviewAutomationTargetNotEditableError",
            match kind {
                Some(("focused-element", _)) => {
                    format!("Preview automation {op} requires an editable focused element.")
                }
                Some((kind, len)) => format!(
                    "Preview automation {op} requires an editable {kind} ({len} characters)."
                ),
                None => format!("Preview automation {op} requires an editable target."),
            },
        )
    }

    pub fn too_large(op: &str, maximum: usize) -> Self {
        Self {
            tag: "PreviewAutomationResultTooLargeError",
            message: format!(
                "Preview automation {op} produced a result larger than {maximum} bytes."
            ),
            detail: Some(serde_json::json!({ "maximumBytes": maximum })),
        }
    }

    pub fn recording_not_active() -> Self {
        Self::new(
            "PreviewAutomationRecordingNotActiveError",
            "No recording is active for this tab.",
        )
    }

    pub fn recording_empty() -> Self {
        Self::new(
            "PreviewAutomationExecutionError",
            "The recording captured no frames.",
        )
    }

    pub fn recording_too_large() -> Self {
        Self::new(
            "PreviewAutomationRecordingTooLargeError",
            "The recording exceeds 50 MiB. Make a shorter recording.",
        )
    }

    pub fn recording_transfer() -> Self {
        Self::new(
            "PreviewAutomationRecordingTransferError",
            "Preview recording could not be saved to the agent environment.",
        )
    }

    /// `preview_open` named a profile that does not exist.
    pub fn unknown_profile(message: String) -> Self {
        Self::new("PreviewAutomationUnknownProfileError", message)
    }

    /// An argument the schema allows but the operation cannot use.
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_t3s_with_ochres_tool_names() {
        assert_eq!(
            AutomationError::tab_not_found("click", Some("tab_9")).message,
            "Preview tab tab_9 was not found for click. Omit tabId to use the current tab, or call preview_open."
        );
        assert_eq!(
            AutomationError::tab_not_found("click", None).message,
            "No active preview tab was found for click. Call preview_open first."
        );
        assert_eq!(
            AutomationError::control(ControlReason::TabLimit).message,
            "Too many browser tabs are open. Close one with preview_close, or reuse a tabId from preview_status tabs."
        );
        assert_eq!(
            AutomationError::timeout("snapshot", 10_000, &["screenshot", "frames"], None).message,
            "Preview automation snapshot timed out after 10000ms. Waiting for: screenshot, frames."
        );
        assert!(
            AutomationError::unavailable()
                .message
                .contains("\"Agent browser access\" in Settings")
        );
        assert_eq!(
            AutomationError::execution("evaluate", "boom").message,
            "Preview automation evaluate failed: boom"
        );
    }
}
