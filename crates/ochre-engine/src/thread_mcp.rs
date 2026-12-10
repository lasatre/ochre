//! Ochre's own MCP server for agents running inside a thread (T3's `t3-code` server,
//! `McpSessionRegistry.ts`): each session gets a token naming its thread, so the tools act on
//! that thread by default and stay within its permission mode.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use base64::Engine as _;
use ochre_core::ThreadId;
use sha2::Digest as _;

use crate::Ochre;

/// The server's name in every session; `mcp_server_update` refuses it for the user's own.
pub const SERVER_NAME: &str = "ochre";

/// What agents are told about Ochre's tools (T3's `T3_CODE_ORCHESTRATION_INSTRUCTIONS`, for the
/// tools Ochre has). `native_subagents`: the agent has its own subagent tool (Claude's `Agent`).
pub fn instructions(native_subagents: bool) -> String {
    let subagents = if native_subagents {
        "- Subagents: use your native tool when the child uses your provider, a model it offers and no settings beyond yours (Claude `Agent`, `run_in_background:false`). Use `delegate_task` for another provider's model, user-asked settings, or a separate checkout (`isolation:\"worktree\"`). Background agent: `delegate_task`, never a background `Agent`."
    } else {
        "- Use `delegate_task` for subagents, including when the child uses your provider and model. Set `isolation:\"worktree\"` for a separate checkout."
    };
    format!("{HEAD}\n{subagents}\n{DELEGATES}\n{REST}\n\n{VISUALS}\n\n{PULL_REQUEST_LINKING}")
}

const HEAD: &str = "## Ochre

Ordinary coding tasks need no Ochre tools.
";

const DELEGATES: &str = "- Call `orchestrator_capabilities` once per thread, before the first `delegate_task`. Again only after an error or a user-named provider change. Settings go in `target.options`. Provider or model unavailable: say so. Never switch unasked or fall back to native tools or CLIs. Never make a child's checkout in the shell or in `task`.
- Every new delegate review or re-check is a new `delegate_task` (brief, findings, objections), never a `thread_send`. Fix small review findings yourself; start no delegate for them. When told to proceed without a delegate, or to run fewer, `task_cancel` the extras. Start no replacement.
- Follow a running delegate's `next`. Don't poll it (`task_status`, `sleep`, watchers). Stop a delegate run you replace or no longer need with `task_cancel`, never `thread_interrupt` on a child thread.
- As a subagent or child, do the work yourself. Start no subagents unless your task says to.";

const REST: &str = "- A login, token, PIN, pairing code or sudo password only the user can give: call `request_secret`, not a chat ask or a handoff. Not for access you have. Sudo: if `sudo -n <cmd>` needs a password, use `delivery: \"file\"` and run `sudo -S -p '' <cmd> < \"$file\"`; the password takes stdin, so give other input as a file argument. Asked only to schedule: `schedule_task` without running its prompt.
- Ochre's tools act on this thread when you omit `thread_id`, and on this thread's project when you omit `project_id`.
- `thread_launch` makes a new top-level thread, only when the user asks for a new thread. \"Subagent\", \"delegate\", and \"parallel\" never mean one.
- Given a thread id, `thread_read` it before you answer about it. Asked to settle a thread, this one too: `thread_shelve`.
- Adding or changing an MCP server for Ochre's agents: `mcp_server_update`, never settings.json.
- Ochre tools may load late. Try the name once before you call it absent.";

/// T3's "Visuals and preview" section of its orchestration instructions.
const VISUALS: &str = "### Visuals and preview

- Answer data with a trend or comparison with a chart and show any visual the user asks for here: pass an HTML file path or inline HTML to `html_preview`, then `html_render`. A screenshot on disk or a text description doesn't show it. Never start a server for it. Page tools write only on user request. Never use them to show results. Asked for an image to post, send or use elsewhere: a `.png` file and its path, never `html_render`.
- Never use `preview_*` unasked to verify or show your own edit. Use them when the current request asks for browser work, including recording edits, or names a page or tab. Don't repeat preview calls from an earlier turn. Public pages: web fetch or search unless browser work was asked; then preview tools only, no web fetch. Close a tab you opened before you reply, unless the user asks for it or uses it.";

/// T3's `PULL_REQUEST_LINKING_INSTRUCTIONS` (its `gh or cafe` is `gh`).
const PULL_REQUEST_LINKING: &str = "<pull_request_linking>
Link each PR you create, take over, or push to: link_pull_request, or link_pull_requests for several, full URL, every stack layer, as your next call. Host tools don't link for you. If linking fails, say so. Skip PRs you only read or review and PRs named only as background. Call watch_pull_request when asked to monitor or babysit, or when work you were asked to do, such as a merge, still waits on checks or reviews, even after an earlier unwatch. Finish any needed branch update and push first, then watch and end your turn. Otherwise act now or hand back. Delegated children never watch, even if the brief says babysit. After PR work, a child's last line is: PR <full URL>, head <SHA>, checks and reviews <state>. Links and watches persist across pushes. For PR waits, no sleep, loops, gh --watch, Monitor or ScheduleWakeup. Before handback, call unwatch_pull_request on any PR you watch. When pull_request_* tools are listed, use them, not gh, to read, list, open, edit, review, reply on, close, or merge PRs, and ci_logs and ci_rerun for their checks. pull_request_create links for you.
If available, call link_issue for each issue you take on or file, even via CLI; skip issues you only read.
</pull_request_linking>";

/// The server as a session gets it: where it listens and the thread's own token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OchreServer {
    pub url: String,
    pub authorization: String,
    /// `ochre mcp` with the token, for agents that take no http MCP servers.
    pub bridge: Option<(std::path::PathBuf, Vec<(String, String)>)>,
}

#[derive(Default)]
pub(crate) struct ThreadTokens {
    by_hash: HashMap<String, ThreadId>,
    by_thread: HashMap<ThreadId, String>,
}

fn hash(token: &str) -> String {
    sha2::Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Ochre {
    /// Where Ochre's MCP server listens; sessions started after this get it.
    pub fn set_mcp_port(&self, port: u16) {
        self.inner.mcp_port.store(port, Ordering::Relaxed);
    }

    fn tokens(&self) -> std::sync::MutexGuard<'_, ThreadTokens> {
        self.inner
            .thread_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A fresh token for the thread's next session; the last one stops working. `None` when no
    /// MCP server runs. Only its hash is kept.
    pub(crate) fn thread_server(&self, thread_id: &ThreadId) -> Option<OchreServer> {
        let port = self.inner.mcp_port.load(Ordering::Relaxed);
        if port == 0 {
            return None;
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).ok()?;
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        {
            let mut t = self.tokens();
            if let Some(old) = t.by_thread.insert(thread_id.clone(), hash(&token)) {
                t.by_hash.remove(&old);
            }
            t.by_hash.insert(hash(&token), thread_id.clone());
        }
        let bridge = std::env::current_exe().ok().map(|exe| {
            (
                exe,
                vec![
                    (
                        "OCHRE_HOME".to_owned(),
                        self.inner.config.home.display().to_string(),
                    ),
                    ("OCHRE_MCP_TOKEN".to_owned(), token.clone()),
                ],
            )
        });
        Some(OchreServer {
            url: format!("http://127.0.0.1:{port}/mcp"),
            authorization: format!("Bearer {token}"),
            bridge,
        })
    }

    /// The session ended: its token no longer works.
    pub(crate) fn revoke_thread_token(&self, thread_id: &ThreadId) {
        let mut t = self.tokens();
        if let Some(old) = t.by_thread.remove(thread_id) {
            t.by_hash.remove(&old);
        }
    }

    /// The thread a session token belongs to.
    pub fn thread_for_token(&self, token: &str) -> Option<ThreadId> {
        self.tokens().by_hash.get(&hash(token)).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_told_to_show_visuals_with_the_html_tools() {
        for native in [true, false] {
            let text = instructions(native);
            assert!(text.contains("### Visuals and preview"));
            assert!(text.contains(
                "pass an HTML file path or inline HTML to `html_preview`, then `html_render`."
            ));
            assert!(text.contains("never `html_render`."));
            assert!(
                text.contains("Never use `preview_*` unasked to verify or show your own edit.")
            );
            // The sections stay apart.
            assert!(text.contains("\n\n### Visuals and preview\n\n- Answer data"));
            assert!(text.contains("uses it.\n\n<pull_request_linking>"));
            assert!(text.contains(
                "When pull_request_* tools are listed, use them, not gh, to read, list, open, edit, review, reply on, close, or merge PRs, and ci_logs and ci_rerun for their checks. pull_request_create links for you."
            ));
        }
    }
}
