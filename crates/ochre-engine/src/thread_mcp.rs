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
    instructions_for(native_subagents, false)
}

/// [`instructions`], with the browser section when the thread has the browser tools (T3's
/// `T3_CODE_BROWSER_TOOL_INSTRUCTIONS`, which comes first).
pub fn instructions_for(native_subagents: bool, browser: bool) -> String {
    let subagents = if native_subagents {
        "- Subagents: use your native tool when the child uses your provider, a model it offers and no settings beyond yours (Claude `Agent`, `run_in_background:false`; Codex `spawn_agent`, then wait). Use `delegate_task` for another provider's model, user-asked settings, a separate checkout (`isolation:\"worktree\"`), or `delegate_task` by name. A native type on another provider's model counts too. Background agent: `delegate_task`, never a background `Agent`."
    } else {
        "- Use `delegate_task` for subagents, including when the child uses your provider and model. Set `isolation:\"worktree\"` for a separate checkout."
    };
    let browser = if browser {
        format!("{BROWSER}\n\n")
    } else {
        String::new()
    };
    format!(
        "{browser}{HEAD}\n{subagents} Workflow only when asked.\n{DELEGATES}\n{REST}\n\n{VISUALS}\n\n{PULL_REQUEST_LINKING}"
    )
}

/// T3's "T3 Code browser" section, for threads that have the `preview_*` tools.
const BROWSER: &str = "## Ochre browser

When browser work was asked, `preview_*` is the browser you share with the user: `preview_status` first, then `preview_open` if no tab can be automated. Prefer snapshot locators over coordinates. Switch browsers only if the tools are absent or `preview_open` says unsupported, the user asks, or two preview calls fail on one step. Then quote the error and switch.";

/// What an ACP agent is told of the interaction mode (T3's `T3_CODE_ACP_*_MODE_INSTRUCTIONS`):
/// ACP has no system prompt and no plan mode of its own, so it rides on the prompt.
pub fn acp_mode_instructions(plan: bool) -> &'static str {
    if plan {
        "## Ochre interaction mode: Plan

Investigate with read-only actions and do not edit files or otherwise execute the implementation. Resolve discoverable facts before asking questions. When the requirements are decision complete, return a concrete implementation plan and do not start implementing it. Treat this mode as active until Ochre supplies a different interaction-mode instruction."
    } else {
        "## Ochre interaction mode: Default

Prefer making reasonable assumptions and carrying out the user's request. Ask a concise question only when a missing user decision would materially change the result. Treat this mode as active until Ochre supplies a different interaction-mode instruction."
    }
}

/// T3's `CLAUDE_SEND_TO_USER_INSTRUCTIONS`: Claude returns text written before a tool call only
/// as a short summary.
pub const CLAUDE_SEND_TO_USER: &str = "### Text the user must read mid-turn

Text you write before a tool call may reach the user only as a one-line summary. When the user must read something in full before your turn ends, such as a draft, a code block, or what a question you're about to ask refers to, send it with `send_to_user`. Put everything else in your final reply.";

/// T3's `CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS`.
pub const CLAUDE_BACKGROUND_WAIT: &str = "### Background work you wait on

To wait for a background command or Monitor you started (tests, a build), call `background_wait` with its task ID before you end your turn. If only the user can end it (sign-in), add `needs_user_action: true`. Do not mark work you leave running, or PRs.";

/// T3's `CLAUDE_BACKGROUND_MOVE_INSTRUCTIONS`: Claude Code words every move as the user's, and
/// only Ochre asks for them.
pub const CLAUDE_BACKGROUND_MOVE: &str =
    "\"Manually backgrounded by user\" means Ochre moved it to deliver a message, not the user.";

/// T3's `<runtime_info>` (`buildRuntimeInstructions`): where the agent runs, and how to link the
/// files it cites. `model` and `effort` are left out when the harness manages them itself.
pub fn runtime_info(harness: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let line = |v: &str| v.split_whitespace().collect::<Vec<_>>().join(" ");
    let model = model
        .map(line)
        .filter(|m| !m.is_empty() && m != "auto" && m != "default");
    let effort = effort.map(line).filter(|e| !e.is_empty());
    format!(
        "<runtime_info>In case you're asked: you are running in Ochre through the {}{}{}. No need to mention this otherwise. You can embed images, video, and audio using Markdown image syntax with absolute file paths. Link every other file you cite or produce by its absolute path, as in [http.ts:42]({}/abs/path/http.ts:42), so the user can open it in Ochre's files viewer.</runtime_info>",
        format_args!("{} harness", line(harness)),
        model.map_or_else(String::new, |m| format!(", as {m}")),
        effort.map_or_else(String::new, |e| format!(" with {e} reasoning effort")),
        // Shown a path without a drive, agents write `/C:/…`.
        if cfg!(windows) { "C:" } else { "" },
    )
}

const HEAD: &str = "## Ochre

Ordinary coding tasks need no Ochre tools.
";

const DELEGATES: &str = "- Call `orchestrator_capabilities` once per thread, before the first `delegate_task`. Again only after an error or a user-named provider change. Settings go in `target.options`. Provider or model unavailable: say so. Never switch unasked or fall back to native tools, Workflow or CLIs. Never make a child's checkout in the shell or in `task`.
- Every new delegate review or re-check is a new `delegate_task` (brief, findings, objections), never a `thread_send`. Fix small review findings yourself; start no delegate for them. When told to proceed without a delegate, or to run fewer, `task_cancel` the extras. Start no replacement.
- Follow a running delegate's `next`. Don't poll it (`task_status`, `sleep`, watchers, Monitor, ScheduleWakeup). Stop a delegate run you replace or no longer need with `task_cancel`, never `thread_interrupt` on a `child_thread_id`.
- Told to use up, save or spread an agent's usage: `usage_read` `limits` first. Send that provider the parts of the current work it can do well, with `delegate_task`. After each result read `limits` again with `refresh:true`, and stop sending when a window is nearly used up. Never invent work to spend usage. Limits not readable: say which agent the user has to allow on the Usage page.
- As a subagent or child, do the work yourself. Start no subagents unless your task says to.";

const REST: &str = "- A login, token, PIN, pairing code or sudo password only the user can give: call `request_secret`, not a chat ask or a handoff. Not for access you have. Sudo: if `sudo -n <cmd>` needs a password, use `delivery: \"file\"` and run `sudo -S -p '' <cmd> < \"$file\"`; the password takes stdin, so give other input as a file argument. Asked only to schedule: `schedule_task` without running its prompt.
- Ochre's tools act on this thread when you omit `thread_id`, and on this thread's project when you omit `project_id`.
- `thread_launch` and `create_threads` make new top-level threads, only when the user asks for a new thread. \"Subagent\", \"delegate\", and \"parallel\" never mean one. Worktree thread: set `workspace_strategy`. Honor a requested base. Otherwise independent work uses the default branch as `remote/branch` with `start_from_origin:true`; with no remote, use the local default. Required unpublished commits and dependent work use their local base. Shell worktrees don't bind it, and no checkout setup in its prompt. No `workspace_strategy`: project root, not your worktree.
- Given a thread id, `thread_read` it before you answer about it. To look back past a compaction, `thread_read` this thread (id: `thread_list`), never a transcript file, even if the summary names it. Asked to settle a thread, this one too: `thread_shelve`.
- In your reply, mention a thread by its `link`, verbatim, never a plain title or bare id.
- Adding or changing an MCP server for Ochre's agents: `mcp_server_update`, never settings.json.
- Ochre tools may load late. Try the name once before calling it absent.";

/// T3's "Visuals and preview" section of its orchestration instructions.
const VISUALS: &str = "### Visuals and preview

- Answer data with a trend or comparison with a chart and show any visual the user asks for here: pass an HTML file path or inline HTML to `html_preview`, then `html_render`. A screenshot on disk or a text description doesn't show it. Never start a server for it. Page tools write only on user request. Never use them to show results. Asked for an image to post, send or use elsewhere: a `.png` file and its path, never `html_render`.
- Never use `preview_*` unasked to verify or show your own edit. Use them when the current request asks for browser work, including recording edits, or names a page or tab. Don't repeat preview calls from an earlier turn. Public pages: web fetch or search unless browser work was asked; then preview tools only, no web fetch. Close a tab you opened before you reply, unless the user asks for it or uses it.";

/// T3's `PULL_REQUEST_LINKING_INSTRUCTIONS` (its `gh or cafe` is `gh`).
const PULL_REQUEST_LINKING: &str = "<pull_request_linking>
Link each PR you create, take over, or push to: link_pull_request, or link_pull_requests for several, full URL, every stack layer, as your next call. Host tools don't link for you. If linking fails, say so. Skip PRs you only read or review and PRs named only as background. Call watch_pull_request when asked to monitor or babysit, or when work you were asked to do, such as a merge, still waits on checks or reviews, even after an earlier unwatch. Finish any needed branch update and push first, then watch and end your turn. Otherwise act now or hand back. Delegated children never watch, even if the brief says babysit. After PR work, a child's last line is: PR <full URL>, head <SHA>, checks and reviews <state>. Links and watches persist across pushes. For PR waits, no sleep, loops, gh --watch, Monitor or ScheduleWakeup. Before handback, call unwatch_pull_request on any PR you watch. When pull_request_* tools are listed, use them, not gh, to read, list, open, edit, review, reply on, close, or merge PRs, and ci_logs and ci_rerun for their checks. pull_request_create links for you.
If available, call link_issue for each issue you take on or file, even via CLI; skip issues you only read.
</pull_request_linking>";

pub use ochre_wire::tools::{SEND_TO_USER, SEND_TO_USER_MAX, sent_message};

/// The server as a session gets it: where it listens and the thread's own token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OchreServer {
    pub url: String,
    pub authorization: String,
    /// `ochre mcp` with the token, for agents that take no http MCP servers.
    pub bridge: Option<(std::path::PathBuf, Vec<(String, String)>)>,
    /// The thread has the browser tools (the Browser setting, or its project's override).
    pub browser: bool,
}

impl OchreServer {
    /// What the agent is told about Ochre's tools in this session.
    pub fn instructions(&self, native_subagents: bool) -> String {
        instructions_for(native_subagents, self.browser)
    }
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
            browser: self.agent_browser_access(thread_id),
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
    fn instructions_carry_t3s_guidance_and_the_browser_section_only_with_the_tools() {
        let text = instructions_for(true, false);
        for needle in [
            "Codex `spawn_agent`, then wait",
            "or `delegate_task` by name. A native type on another provider's model counts too.",
            "Workflow only when asked.",
            "Never switch unasked or fall back to native tools, Workflow or CLIs.",
            "watchers, Monitor, ScheduleWakeup",
            "never `thread_interrupt` on a `child_thread_id`",
            "`thread_launch` and `create_threads` make new top-level threads",
            "To look back past a compaction, `thread_read` this thread (id: `thread_list`), never a transcript file, even if the summary names it.",
            "Worktree thread: set `workspace_strategy`. Honor a requested base. Otherwise independent work uses the default branch as `remote/branch` with `start_from_origin:true`",
            "In your reply, mention a thread by its `link`, verbatim, never a plain title or bare id.",
        ] {
            assert!(text.contains(needle), "{needle}");
        }
        assert!(!text.contains("## Ochre browser"));
        let with = instructions_for(false, true);
        assert!(with.starts_with("## Ochre browser\n\nWhen browser work was asked, `preview_*` is the browser you share with the user: `preview_status` first"));
        assert!(with.contains("\n\n## Ochre\n"));
        assert!(!with.contains("`spawn_agent`"));
        // The server hands the thread its own: the browser section follows the tools.
        let server = |browser| OchreServer {
            url: String::new(),
            authorization: String::new(),
            bridge: None,
            browser,
        };
        assert!(server(true).instructions(true).contains("## Ochre browser"));
        assert!(
            !server(false)
                .instructions(true)
                .contains("## Ochre browser")
        );
    }

    #[test]
    fn acp_agents_get_the_mode_text_and_claude_its_runtime_info() {
        assert!(acp_mode_instructions(true).starts_with("## Ochre interaction mode: Plan"));
        assert!(acp_mode_instructions(true).contains("do not edit files"));
        assert!(acp_mode_instructions(false).starts_with("## Ochre interaction mode: Default"));
        let info = runtime_info("Claude Code", Some("claude-sonnet"), Some("high"));
        assert!(info.starts_with("<runtime_info>In case you're asked: you are running in Ochre through the Claude Code harness, as claude-sonnet with high reasoning effort. No need to mention this otherwise."));
        let drive = if cfg!(windows) { "C:" } else { "" };
        assert!(info.contains(&format!("[http.ts:42]({drive}/abs/path/http.ts:42)")));
        assert!(info.ends_with("</runtime_info>"));
        // A model the harness chooses is not named.
        let managed = runtime_info("Claude Code", Some("default"), None);
        assert!(managed.contains("Claude Code harness. No need"));
        assert!(CLAUDE_SEND_TO_USER.contains("send it with `send_to_user`"));
    }

    #[test]
    fn a_sent_message_is_read_from_the_tool_result() {
        let out = r##"{"sent_message":"# Draft\n\nBody","message":"Shown to the user. Don't repeat it."}"##;
        for name in [
            "send_to_user",
            "mcp__ochre__send_to_user",
            "mcp__t3-code__send_to_user",
        ] {
            assert_eq!(sent_message(name, out).as_deref(), Some("# Draft\n\nBody"));
        }
        // An imported T3 thread's result keeps its own key.
        assert!(sent_message("mcp__t3-code__send_to_user", r#"{"sentMessage":"hi"}"#).is_some());
        assert!(sent_message("send_to_user", r#"{"sent_message":"  "}"#).is_none());
        assert!(sent_message("Bash", out).is_none());
        assert!(sent_message("send_to_user", "not json").is_none());
        let long = format!(r#"{{"sent_message":"{}"}}"#, "x".repeat(4_001));
        assert!(sent_message("send_to_user", &long).is_none());
    }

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
