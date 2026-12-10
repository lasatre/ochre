//! What an MCP app's host asks of the engine (T3's `McpAppRequests`): its server's tools and
//! resources through the thread's running Claude Code, and the note it leaves for the agent. A
//! submodule of `ochre`, which owns the sessions.

use std::sync::Arc;

use ochre_core::{ItemId, ItemKind, ProviderKind, ThreadId};
use serde_json::{Map, Value};

use super::Ochre;
use crate::mcp_app::claude::{self, ToolInfo};
use crate::mcp_app::context::{MAX_BYTES, Note};
use crate::mcp_app::{AppCall, McpAppError, Reference, app_from_tool_call};
use crate::provider::{AppContext, SessionInput};

fn failed(detail: String) -> McpAppError {
    match detail.as_str() {
        "tool-not-callable" => McpAppError::ToolNotCallable,
        _ => McpAppError::Failed(detail),
    }
}

impl Ochre {
    /// The app a tool item carries, with its call.
    pub fn mcp_app_call(&self, item_id: &ItemId) -> Option<AppCall> {
        self.read(|s| {
            let ItemKind::ToolCall {
                name,
                input,
                output,
                is_error: false,
                ..
            } = &s.items.get(item_id)?.kind
            else {
                return None;
            };
            let (reference, result) = app_from_tool_call(name, output.as_deref())?;
            Some(AppCall {
                reference,
                input: input.clone(),
                result,
            })
        })
    }

    /// The stored document of an app.
    pub fn mcp_app_file(&self, attachment_id: &str) -> Option<std::path::PathBuf> {
        crate::html_render::page_path(&self.attachments_dir(), attachment_id)
    }

    /// The notes apps left for a thread's agent, read each time the session sends a message. It
    /// holds the engine weakly, so a session does not keep the engine alive.
    pub(crate) fn app_context_for(&self, thread: &ThreadId) -> AppContext {
        let (inner, thread) = (Arc::downgrade(&self.inner), thread.clone());
        AppContext(Some(Arc::new(move || {
            let Some(inner) = inner.upgrade() else {
                return Vec::new();
            };
            let ochre = Ochre { inner };
            ochre
                .inner
                .mcp_app_context
                .for_thread(thread.as_str(), |item| {
                    ochre.read(|s| s.items.contains_key(&ItemId::from(item)))
                })
                .iter()
                .map(Note::for_provider)
                .collect()
        })))
    }

    /// The thread's running Claude Code, for an app that belongs to it.
    fn mcp_app_control(
        &self,
        thread: &ThreadId,
        item: &ItemId,
    ) -> Result<(Reference, tokio::sync::mpsc::UnboundedSender<SessionInput>), McpAppError> {
        let call = self.mcp_app_call(item).ok_or(McpAppError::NotAnApp)?;
        let provider = self
            .read(|s| s.threads.get(thread).map(|t| t.provider))
            .ok_or(McpAppError::NotAnApp)?;
        if provider != ProviderKind::ClaudeCode {
            return Err(McpAppError::ProviderUnsupported);
        }
        let control = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread)
            .filter(|tx| !tx.is_closed())
            .cloned()
            .ok_or(McpAppError::SessionStopped)?;
        Ok((call.reference, control))
    }

    pub async fn mcp_app_tool_info(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
    ) -> Result<ToolInfo, McpAppError> {
        let (app, control) = self.mcp_app_control(thread, item)?;
        claude::tool_info(&control, &app.server, name)
            .await
            .map_err(failed)
    }

    /// An app calls a tool of its server. The caller asks the person first when
    /// [`Ochre::mcp_app_tool_info`] says the tool is not read-only.
    pub async fn mcp_app_call_tool(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpAppError> {
        let (app, control) = self.mcp_app_control(thread, item)?;
        claude::call_tool(&control, &app.server, name, arguments)
            .await
            .map_err(failed)
    }

    pub async fn mcp_app_read_resource(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        uri: &str,
    ) -> Result<Value, McpAppError> {
        let (app, control) = self.mcp_app_control(thread, item)?;
        claude::read_resource(&control, &app.server, uri)
            .await
            .map_err(failed)
    }

    /// An app sets what it tells the agent on its next message (empty text clears it). The note
    /// belongs to the thread the app was opened in.
    pub fn mcp_app_update_model_context(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        content: Option<&[Value]>,
        structured: Option<&Map<String, Value>>,
    ) -> Result<(), McpAppError> {
        let call = self.mcp_app_call(item).ok_or(McpAppError::NotAnApp)?;
        let mut texts: Vec<String> = Vec::new();
        for block in content.unwrap_or_default() {
            match (block["type"].as_str(), block["text"].as_str()) {
                (Some("text"), Some(text)) => texts.push(text.to_owned()),
                _ => return Err(McpAppError::UnsupportedContent),
            }
        }
        if let Some(structured) = structured {
            texts.push(Value::Object(structured.clone()).to_string());
        }
        let text = texts.join("\n");
        if text.len() > MAX_BYTES {
            return Err(McpAppError::Failed(
                "Model context is too large.".to_owned(),
            ));
        }
        self.inner.mcp_app_context.set(
            thread.as_str(),
            Note {
                item_id: item.as_str().to_owned(),
                server: call.reference.server,
                tool: call.reference.tool,
                text,
                updated_at: iso_now(),
            },
        );
        Ok(())
    }
}

/// The time now as an ISO 8601 UTC time, the way a note is stamped.
fn iso_now() -> String {
    let millis = crate::provider::now_ms();
    let (seconds, ms) = (millis.div_euclid(1000), millis.rem_euclid(1000));
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_stamped_with_an_iso_time() {
        let stamp = iso_now();
        assert_eq!(stamp.len(), 24);
        assert!(stamp.starts_with("20") && stamp.ends_with('Z'), "{stamp}");
    }

    #[test]
    fn errors_read_as_t3s_do() {
        assert_eq!(
            McpAppError::NotAnApp.to_string(),
            "This tool call has no MCP app."
        );
        assert_eq!(
            failed("tool-not-callable".into()),
            McpAppError::ToolNotCallable
        );
        assert_eq!(
            McpAppError::Failed(String::new()).to_string(),
            "The app's MCP server request failed."
        );
    }
}
