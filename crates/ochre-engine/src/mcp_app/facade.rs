//! What an MCP app's host asks of the engine (T3's `McpAppRequests`): its server's tools and
//! resources through the thread's running Claude Code, and the note it leaves for the agent. A
//! submodule of `ochre`, which owns the sessions.

use std::sync::Arc;
use std::time::Duration;

use ochre_core::{ItemId, ItemKind, ProviderKind, ThreadId};
use serde_json::{Map, Value};

use super::Ochre;
use crate::automation::BoxFut;
use crate::html_render::snapshot::{self, Snapshot, SnapshotKey};
use crate::html_render::theme::Theme;
use crate::mcp_app::claude::{self, ToolInfo};
use crate::mcp_app::codex;
use crate::mcp_app::context::{MAX_BYTES, Note};
use crate::mcp_app::csp::COLOR_SCHEME_KEY;
use crate::mcp_app::driver::{AppBackend, AppRun, Facts, Frame, Picture, arguments_of, drive};
use crate::mcp_app::host::DisplayMode;
use crate::mcp_app::{AppCall, McpAppError, Reference, app_from_tool_call};
use crate::mcp_app::{DEFAULT_HEIGHT, clamp_height};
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

    /// The thread's running Claude Code or Codex, for an app that belongs to it.
    fn mcp_app_control(
        &self,
        thread: &ThreadId,
        item: &ItemId,
    ) -> Result<
        (
            Reference,
            ProviderKind,
            tokio::sync::mpsc::UnboundedSender<SessionInput>,
        ),
        McpAppError,
    > {
        let call = self.mcp_app_call(item).ok_or(McpAppError::NotAnApp)?;
        let provider = self
            .read(|s| s.threads.get(thread).map(|t| t.provider))
            .ok_or(McpAppError::NotAnApp)?;
        if !matches!(provider, ProviderKind::ClaudeCode | ProviderKind::Codex) {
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
        Ok((call.reference, provider, control))
    }

    pub async fn mcp_app_tool_info(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
    ) -> Result<ToolInfo, McpAppError> {
        let (app, provider, control) = self.mcp_app_control(thread, item)?;
        match provider {
            ProviderKind::Codex => codex::tool_info(&control, &app.server, name).await,
            _ => claude::tool_info(&control, &app.server, name).await,
        }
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
        let (app, provider, control) = self.mcp_app_control(thread, item)?;
        match provider {
            ProviderKind::Codex => codex::call_tool(&control, &app.server, name, arguments).await,
            _ => claude::call_tool(&control, &app.server, name, arguments).await,
        }
        .map_err(failed)
    }

    pub async fn mcp_app_read_resource(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        uri: &str,
    ) -> Result<Value, McpAppError> {
        let (app, provider, control) = self.mcp_app_control(thread, item)?;
        match provider {
            ProviderKind::Codex => codex::read_resource(&control, &app.server, uri).await,
            _ => claude::read_resource(&control, &app.server, uri).await,
        }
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

/// A picture of an app is given this long, the wait for the capture view included.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(25);
/// Waits for fonts and two paint frames, so late layout is in the picture.
const SETTLE_SCRIPT: &str = "document.fonts.ready.then(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))";
/// How long the picture waits for an app to say how tall it is, once it has initialized.
const FIRST_SIZE: Duration = Duration::from_millis(2500);
/// How long a size must stand before it is taken as the app's last.
const SIZE_SETTLED: Duration = Duration::from_millis(350);

impl Ochre {
    /// The timeline's picture of an app: its document at `width` in `theme`, run through the host
    /// protocol until it has its result and has said how tall it is, then photographed. Saved
    /// beside the other pictures (and found by the same key); `content_height` is the height the
    /// app reported, clamped as T3 clamps a frame.
    pub async fn mcp_app_snapshot(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        width: f32,
        scale: f32,
        theme: &Theme,
    ) -> Result<Snapshot, String> {
        let call = self.mcp_app_call(item).ok_or("this tool call has no app")?;
        let attachment_id = call.reference.attachment_id.clone();
        let dir = self.attachments_dir();
        let file = crate::html_render::page_path(&dir, &attachment_id)
            .ok_or("the app has no valid name")?;
        let key = SnapshotKey::new(&attachment_id, width, scale, theme);
        let found = {
            let (dir, key) = (dir.clone(), key.clone());
            tokio::task::spawn_blocking(move || snapshot::find(&dir, &key))
                .await
                .map_err(|e| e.to_string())?
        };
        if let Some(found) = found {
            return Ok(found);
        }
        let html = tokio::task::spawn_blocking(move || std::fs::read_to_string(file))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|_| "the app's document is missing".to_owned())?;
        let host = self.html_host().ok_or("Ochre's window is closed.")?;
        // The tool's definition is the app's `toolInfo`, when the thread can say.
        let tool = self
            .mcp_app_tool_info(thread, item, &call.reference.tool)
            .await
            .ok()
            .and_then(|info| info.tool);
        let (css_width, dark, fragment) = (
            key.width,
            theme.dark,
            format!("#{COLOR_SCHEME_KEY}={}", theme.appearance()),
        );
        let run = AppRun {
            backend: std::sync::Arc::new(self.clone()),
            thread: thread.clone(),
            item: item.clone(),
            reference: call.reference,
            arguments: arguments_of(&call.input),
            result: call.result,
        };
        let first = Frame {
            theme: theme.clone(),
            mode: DisplayMode::Inline,
            width: f64::from(css_width),
            height: None,
        };
        let css_scale = scale;
        let (png, content) = self
            .with_capture(&host, SNAPSHOT_TIMEOUT, |capturer| async move {
                let messages = capturer.install_app_bridge().await?;
                capturer
                    .open_app(Arc::new(html), css_width, dark, &fragment)
                    .await?;
                let facts = Facts::read(&capturer, tool).await;
                let picture = Arc::new(Picture::default());
                let (_commands, commands) = tokio::sync::mpsc::unbounded_channel();
                let driver = tokio::spawn(drive(
                    capturer.clone(),
                    messages,
                    commands,
                    run,
                    picture.clone(),
                    facts,
                    first,
                ));
                let height = wait_for_size(&picture).await;
                driver.abort();
                let _ = driver.await;
                let content = match height {
                    Some(h) => clamp_height(h),
                    None => DEFAULT_HEIGHT,
                };
                capturer.set_frame(css_width, content).await?;
                let _ = capturer.eval(SETTLE_SCRIPT).await;
                let scale = snapshot::effective_scale(css_scale, content);
                let png = capturer
                    .screenshot_scaled(css_width, content, scale)
                    .await?;
                Ok((png, content))
            })
            .await?;
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, png)
            .map_err(|_| "the picture could not be read".to_owned())?;
        let path = dir.join(key.file_name(content));
        {
            let (dir, path, key) = (dir.clone(), path.clone(), key.clone());
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&path, bytes)?;
                snapshot::prune(&dir, &key);
                Ok::<(), std::io::Error>(())
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("the picture could not be saved: {e}"))?;
        }
        Ok(Snapshot {
            path,
            content_height: content,
        })
    }
}

/// Waits until the app has initialized and its size has settled; the last height it reported.
async fn wait_for_size(picture: &Picture) -> Option<f64> {
    let started = tokio::time::Instant::now();
    // The app has to initialize at all: the capture's own limit ends the wait otherwise.
    while !picture.is_ready() {
        picture.changed().await;
    }
    let ready_at = tokio::time::Instant::now();
    loop {
        let waited = ready_at.elapsed();
        match picture.reported() {
            Some((height, at)) if at.elapsed() >= SIZE_SETTLED => return Some(height),
            None if waited >= FIRST_SIZE => return None,
            _ => {}
        }
        // A page that keeps resizing is taken as it stands once it has had its time.
        if started.elapsed() > SIZE_SETTLED * 12 + FIRST_SIZE {
            return picture.reported().map(|(h, _)| h);
        }
        let _ = tokio::time::timeout(SIZE_SETTLED / 2, picture.changed()).await;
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

/// The app driver on the host asks the engine itself.
impl AppBackend for Ochre {
    fn tool_info(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
    ) -> BoxFut<'_, Result<ToolInfo, String>> {
        let (thread, item, name) = (thread.clone(), item.clone(), name.to_owned());
        Box::pin(async move {
            self.mcp_app_tool_info(&thread, &item, &name)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn call_tool(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> BoxFut<'_, Result<Value, String>> {
        let (thread, item, name) = (thread.clone(), item.clone(), name.to_owned());
        let arguments = arguments.clone();
        Box::pin(async move {
            self.mcp_app_call_tool(&thread, &item, &name, &arguments)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn read_resource(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        uri: &str,
    ) -> BoxFut<'_, Result<Value, String>> {
        let (thread, item, uri) = (thread.clone(), item.clone(), uri.to_owned());
        Box::pin(async move {
            self.mcp_app_read_resource(&thread, &item, &uri)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn update_model_context(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        content: Option<&[Value]>,
        structured: Option<&Map<String, Value>>,
    ) -> BoxFut<'_, Result<(), String>> {
        let result = self
            .mcp_app_update_model_context(thread, item, content, structured)
            .map_err(|e| e.to_string());
        Box::pin(async move { result })
    }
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
