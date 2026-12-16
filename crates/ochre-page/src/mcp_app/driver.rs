//! Runs one MCP app in a capture view: serves its document, reads what the page posts, and gives
//! the page its host (T3's `McpAppFrame` without the React). The protocol itself is the state
//! machine in [`super::host`]; this module is what happens around it: posting its messages into
//! the page, doing the requests it hands back, and asking the person where a request needs a
//! yes.
//!
//! One driver serves the timeline's picture (which refuses anything that needs a person) and the
//! live view (`ochre-ui`'s dialog), which differ only in their [`Interaction`].

use std::sync::Arc;

use ochre_core::{ItemId, ThreadId};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::host::{
    DisplayMode, Download, Effect, Host, Outcome, Request, TEARDOWN_TIMEOUT, resource_bytes,
    style_variables,
};
use super::{MAX_HEIGHT, Reference};
use crate::html_render::capture::Capturer;
use crate::link::BoxFut;
use ochre_wire::html_render::theme::Theme;
use ochre_wire::mcp_app::ToolInfo;

/// The most an app may save in one file (T3's `MAX_DOWNLOAD_BYTES`).
pub const MAX_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;

/// What a person is asked, and what the host does for the window. Every method that asks says
/// `None` when it cannot ask, which the app is told as a refusal.
pub trait Interaction: Send + Sync {
    /// "Allow {server} to run {tool}?" with the arguments, for a tool that is not read-only.
    fn confirm_tool(&self, server: &str, tool: &str, arguments: &str) -> BoxFut<'_, Option<bool>>;
    /// "Send this message from {server}?"
    fn confirm_message(&self, server: &str, text: &str) -> BoxFut<'_, Option<bool>>;
    /// "Save {names} from {server}?"
    fn confirm_save(&self, server: &str, names: &str) -> BoxFut<'_, Option<bool>>;
    /// Opens a link the app asked for. Only while someone is using the app (T3: "Links open
    /// only from a click in the app.").
    fn open_link(&self, url: &str) -> BoxFut<'_, Result<(), String>>;
    /// Sends `text` to the agent as the user's next message.
    fn send_message(&self, text: &str) -> BoxFut<'_, Result<(), String>>;
    /// Switches the display mode if it may; says which mode applies.
    fn request_display_mode(&self, mode: DisplayMode) -> BoxFut<'_, DisplayMode>;
    fn save_file(
        &self,
        name: &str,
        mime_type: &str,
        bytes: Vec<u8>,
    ) -> BoxFut<'_, Result<(), String>>;
    /// The app initialized.
    fn ready(&self);
    fn size_changed(&self, width: Option<f64>, height: Option<f64>);
    /// The app asks to be closed.
    fn request_teardown(&self);
}

/// What the host tells the app about where it sits: T3's `hostContext` minus what the page
/// itself knows.
#[derive(Clone, Debug)]
pub struct Frame {
    pub theme: Theme,
    pub mode: DisplayMode,
    pub width: f64,
    /// The box's height when it is fixed (full screen); inline the app sizes itself up to
    /// [`MAX_HEIGHT`].
    pub height: Option<f64>,
}

/// What stays the same across [`Frame`]s: the page's own language and zone, and the tool.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub locale: Option<String>,
    pub time_zone: Option<String>,
    pub tool: Option<Value>,
}

/// Reads the page's own locale and time zone, as T3 reads them from `navigator`.
pub const FACTS_SCRIPT: &str = "JSON.stringify({locale: navigator.language, timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone})";

impl Facts {
    pub async fn read(capturer: &Capturer, tool: Option<Value>) -> Self {
        let page: Value = capturer
            .eval(FACTS_SCRIPT)
            .await
            .ok()
            .and_then(|v| v.as_str().and_then(|s| serde_json::from_str(s).ok()))
            .unwrap_or(Value::Null);
        Self {
            locale: page["locale"].as_str().map(str::to_owned),
            time_zone: page["timeZone"].as_str().map(str::to_owned),
            tool,
        }
    }

    pub fn context(&self, frame: &Frame) -> Value {
        let variables = style_variables(|name| frame.theme.get(name).map(str::to_owned));
        let mut context = json!({
            "theme": frame.theme.appearance(),
            "styles": { "variables": variables },
            "displayMode": frame.mode.as_str(),
            "availableDisplayModes": ["inline", "fullscreen"],
            "containerDimensions": match frame.mode {
                DisplayMode::Fullscreen => json!({
                    "width": frame.width.round() as i64,
                    "height": frame.height.unwrap_or(frame.width).round() as i64,
                }),
                _ => json!({ "width": frame.width.round() as i64, "maxHeight": MAX_HEIGHT }),
            },
            "platform": "desktop",
            "userAgent": format!("ochre/{}", env!("CARGO_PKG_VERSION")),
            "deviceCapabilities": { "touch": false, "hover": true },
            "safeAreaInsets": { "top": 0, "right": 0, "bottom": 0, "left": 0 },
        });
        if let Some(locale) = &self.locale {
            context["locale"] = json!(locale);
        }
        if let Some(zone) = &self.time_zone {
            context["timeZone"] = json!(zone);
        }
        if let Some(tool) = &self.tool {
            context["toolInfo"] = json!({ "tool": tool });
        }
        context
    }
}

/// What an app's requests need from the session behind it: the engine itself on the host, a
/// client's host methods in a window. Every error is the text the app is told.
pub trait AppBackend: Send + Sync {
    /// Whether the app may call a tool of its server, whether it only reads, and the tool.
    fn tool_info(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
    ) -> BoxFut<'_, Result<ToolInfo, String>>;
    /// Calls a tool of the app's server through the thread's session.
    fn call_tool(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> BoxFut<'_, Result<Value, String>>;
    /// Reads a resource of the app's server.
    fn read_resource(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        uri: &str,
    ) -> BoxFut<'_, Result<Value, String>>;
    /// Sets what the app tells the agent on its next message (nothing clears it).
    fn update_model_context(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        content: Option<&[Value]>,
        structured: Option<&Map<String, Value>>,
    ) -> BoxFut<'_, Result<(), String>>;
}

/// What the app is told it was called with.
#[derive(Clone)]
pub struct AppRun {
    pub backend: Arc<dyn AppBackend>,
    /// The thread the app's call belongs to.
    pub thread: ThreadId,
    /// The tool call's item.
    pub item: ItemId,
    pub reference: Reference,
    pub arguments: Value,
    pub result: Value,
}

pub enum Command {
    Frame(Frame),
    /// The app's page is going away: it is asked to wrap up first.
    Teardown,
}

const REFUSED: &str = "Declined by the user.";
const CANNOT_ASK: &str = "Ochre could not ask for approval here.";

fn refused_or_declined(answer: Option<bool>) -> Result<(), Outcome> {
    match answer {
        Some(true) => Ok(()),
        Some(false) => Err(Outcome::Refused(REFUSED.to_owned())),
        None => Err(Outcome::Refused(CANNOT_ASK.to_owned())),
    }
}

/// Does one request of the app.
async fn handle(run: &AppRun, interaction: &dyn Interaction, request: Request) -> Outcome {
    let (backend, thread, item) = (run.backend.as_ref(), &run.thread, &run.item);
    let server = run.reference.server.as_str();
    match request {
        Request::CallTool { name, arguments } => {
            let info = match backend.tool_info(thread, item, &name).await {
                Ok(info) => info,
                Err(e) => return Outcome::Failed(e),
            };
            if !info.callable {
                return Outcome::Refused("This app cannot call that tool.".to_owned());
            }
            if !info.read_only {
                let shown = serde_json::to_string_pretty(&arguments).unwrap_or_default();
                let title = info.title.as_deref().unwrap_or(&name);
                if let Err(refusal) =
                    refused_or_declined(interaction.confirm_tool(server, title, &shown).await)
                {
                    return refusal;
                }
            }
            match backend.call_tool(thread, item, &name, &arguments).await {
                Ok(result) => Outcome::Done(result),
                Err(e) => Outcome::Failed(e),
            }
        }
        Request::ReadResource { uri } => match backend.read_resource(thread, item, &uri).await {
            Ok(result) => Outcome::Done(result),
            Err(e) => Outcome::Failed(e),
        },
        Request::OpenLink { url } => match interaction.open_link(&url).await {
            Ok(()) => Outcome::Done(json!({})),
            Err(message) => Outcome::Refused(message),
        },
        Request::SendMessage { text } => {
            if let Err(refusal) =
                refused_or_declined(interaction.confirm_message(server, &text).await)
            {
                return refusal;
            }
            match interaction.send_message(&text).await {
                Ok(()) => Outcome::Done(json!({})),
                Err(message) => Outcome::Refused(message),
            }
        }
        Request::UpdateModelContext {
            content,
            structured,
        } => {
            match backend
                .update_model_context(thread, item, content.as_deref(), structured.as_ref())
                .await
            {
                Ok(()) => Outcome::Done(json!({})),
                Err(e) => Outcome::Failed(e),
            }
        }
        Request::RequestDisplayMode(mode) => {
            Outcome::Done(json!(interaction.request_display_mode(mode).await.as_str()))
        }
        Request::DownloadFile(files) => {
            let names = files
                .iter()
                .map(Download::name)
                .collect::<Vec<_>>()
                .join(", ");
            if let Err(refusal) =
                refused_or_declined(interaction.confirm_save(server, &names).await)
            {
                return refusal;
            }
            for file in files {
                let (name, mime, bytes) = match file {
                    Download::Embedded {
                        name,
                        mime_type,
                        bytes,
                    } => (name, mime_type, Some(bytes)),
                    Download::Link {
                        name,
                        uri,
                        mime_type,
                    } => match backend.read_resource(thread, item, &uri).await {
                        Ok(read) => {
                            let content = &read["contents"][0];
                            let mime = content["mimeType"]
                                .as_str()
                                .map(str::to_owned)
                                .or(mime_type)
                                .unwrap_or_else(|| "application/octet-stream".to_owned());
                            (name, mime, resource_bytes(content))
                        }
                        Err(e) => return Outcome::Failed(e),
                    },
                };
                let Some(bytes) = bytes else {
                    return Outcome::Failed(format!("{name} has no contents."));
                };
                if bytes.len() > MAX_DOWNLOAD_BYTES {
                    return Outcome::Failed(format!("{name} is too large to save."));
                }
                if let Err(message) = interaction.save_file(&name, &mime, bytes).await {
                    return Outcome::Failed(message);
                }
            }
            Outcome::Done(json!({}))
        }
    }
}

/// Serves an app until it is torn down or the page goes away. `messages` are what the page
/// posted (from [`Capturer::install_app_bridge`]); `facts` and `first` make its context.
pub async fn drive(
    capturer: Arc<Capturer>,
    mut messages: UnboundedReceiver<String>,
    mut commands: UnboundedReceiver<Command>,
    run: AppRun,
    interaction: Arc<dyn Interaction>,
    facts: Facts,
    first: Frame,
) {
    let mut host = Host::new(
        run.reference.clone(),
        env!("CARGO_PKG_VERSION"),
        facts.context(&first),
    );
    let mut effects = host.set_tool_call(run.arguments.clone(), Some(run.result.clone()));
    let (done, mut finished) = unbounded_channel::<(u64, Outcome)>();
    let mut teardown_by: Option<tokio::time::Instant> = None;
    let mut ready = false;
    loop {
        for effect in std::mem::take(&mut effects) {
            match effect {
                Effect::Post(message) => {
                    if let Err(error) = capturer.post(&message).await {
                        tracing::debug!(%error, "could not post to an MCP app");
                    }
                }
                Effect::Ask { token, request } => {
                    let (run, interaction, done) = (run.clone(), interaction.clone(), done.clone());
                    tokio::spawn(async move {
                        let outcome = handle(&run, interaction.as_ref(), request).await;
                        let _ = done.send((token, outcome));
                    });
                }
                Effect::SizeChanged { width, height } => interaction.size_changed(width, height),
                Effect::RequestTeardown => interaction.request_teardown(),
                Effect::TeardownDone => return,
            }
        }
        if host.is_initialized() && !ready {
            ready = true;
            interaction.ready();
        }
        let deadline = teardown_by;
        tokio::select! {
            Some(text) = messages.recv() => effects = host.receive_text(&text),
            Some((token, outcome)) = finished.recv() => effects = host.complete(token, outcome),
            Some(command) = commands.recv() => match command {
                Command::Frame(frame) => effects = host.update_context(facts.context(&frame)),
                Command::Teardown => {
                    effects = host.teardown();
                    teardown_by = Some(tokio::time::Instant::now() + TEARDOWN_TIMEOUT);
                }
            },
            () = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                host.dispose();
                return;
            }
            else => return,
        }
    }
}

/// Everything a refusing host does: for the timeline's picture, where nobody can be asked and
/// nothing may leave the page. It remembers what the app reported.
#[derive(Default)]
pub struct Picture {
    state: std::sync::Mutex<PictureState>,
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct PictureState {
    ready: bool,
    height: Option<f64>,
    reported_at: Option<std::time::Instant>,
}

impl Picture {
    pub fn is_ready(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).ready
    }

    /// The height the app last reported, and when.
    pub fn reported(&self) -> Option<(f64, std::time::Instant)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Some((state.height?, state.reported_at?))
    }

    pub async fn changed(&self) {
        self.changed.notified().await;
    }
}

impl Interaction for Picture {
    fn confirm_tool(&self, _: &str, _: &str, _: &str) -> BoxFut<'_, Option<bool>> {
        Box::pin(async { None })
    }

    fn confirm_message(&self, _: &str, _: &str) -> BoxFut<'_, Option<bool>> {
        Box::pin(async { None })
    }

    fn confirm_save(&self, _: &str, _: &str) -> BoxFut<'_, Option<bool>> {
        Box::pin(async { None })
    }

    fn open_link(&self, _: &str) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Err("Links open only from a click in the app.".to_owned()) })
    }

    fn send_message(&self, _: &str) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Err("Messages are not available here.".to_owned()) })
    }

    fn request_display_mode(&self, _: DisplayMode) -> BoxFut<'_, DisplayMode> {
        Box::pin(async { DisplayMode::Inline })
    }

    fn save_file(&self, _: &str, _: &str, _: Vec<u8>) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Err(CANNOT_ASK.to_owned()) })
    }

    fn ready(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).ready = true;
        self.changed.notify_waiters();
    }

    fn size_changed(&self, _: Option<f64>, height: Option<f64>) {
        if let Some(height) = height {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.height = Some(height);
            state.reported_at = Some(std::time::Instant::now());
        }
        self.changed.notify_waiters();
    }

    fn request_teardown(&self) {}
}

/// Tool-call arguments as an object, the way an app is told them.
pub fn arguments_of(input: &Value) -> Value {
    match input {
        Value::Object(_) => input.clone(),
        _ => Value::Object(Map::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_render::theme::default_theme;

    fn frame(mode: DisplayMode) -> Frame {
        Frame {
            theme: default_theme(true),
            mode,
            width: 600.4,
            height: Some(500.0),
        }
    }

    #[test]
    fn the_context_follows_t3s_shape() {
        let facts = Facts {
            locale: Some("en-US".into()),
            time_zone: Some("Europe/Oslo".into()),
            tool: Some(json!({"name": "get_weather"})),
        };
        let inline = facts.context(&frame(DisplayMode::Inline));
        assert_eq!(inline["theme"], "dark");
        assert_eq!(inline["displayMode"], "inline");
        assert_eq!(
            inline["availableDisplayModes"],
            json!(["inline", "fullscreen"])
        );
        assert_eq!(
            inline["containerDimensions"],
            json!({"width": 600, "maxHeight": 2000})
        );
        assert_eq!(inline["platform"], "desktop");
        assert_eq!(inline["locale"], "en-US");
        assert_eq!(inline["timeZone"], "Europe/Oslo");
        assert_eq!(inline["toolInfo"], json!({"tool": {"name": "get_weather"}}));
        assert!(inline["styles"]["variables"]["--color-background-primary"].is_string());
        assert_eq!(inline["safeAreaInsets"]["top"], 0);
        let full = facts.context(&frame(DisplayMode::Fullscreen));
        assert_eq!(
            full["containerDimensions"],
            json!({"width": 600, "height": 500})
        );
        let bare = Facts::default().context(&frame(DisplayMode::Inline));
        assert!(bare.get("locale").is_none() && bare.get("toolInfo").is_none());
    }

    #[test]
    fn a_picture_remembers_what_the_app_reported() {
        let picture = Picture::default();
        assert!(!picture.is_ready() && picture.reported().is_none());
        picture.ready();
        picture.size_changed(Some(300.0), Some(412.0));
        assert!(picture.is_ready());
        assert_eq!(picture.reported().map(|(h, _)| h), Some(412.0));
        picture.size_changed(None, None);
        assert_eq!(picture.reported().map(|(h, _)| h), Some(412.0));
    }
}
