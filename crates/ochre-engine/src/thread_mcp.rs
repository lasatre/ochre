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
/// tools Ochre has).
pub const INSTRUCTIONS: &str = "## Ochre

Ordinary coding tasks need no Ochre tools.

- Ochre's tools act on this thread when you omit `thread_id`, and on this thread's project when you omit `project_id`.
- `thread_launch` makes a new top-level thread, only when the user asks for a new thread. \"Subagent\", \"delegate\", and \"parallel\" never mean one.
- Given a thread id, `thread_read` it before you answer about it. Asked to settle a thread, this one too: `thread_shelve`.
- Adding or changing an MCP server for Ochre's agents: `mcp_server_update`, never settings.json.
- Ochre tools may load late. Try the name once before you call it absent.";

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
