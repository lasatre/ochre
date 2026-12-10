//! The host side of the MCP Apps protocol (T3's `makeMcpAppHost` in
//! `packages/client-runtime/src/mcpApps/host.ts`) as a state machine with no I/O: it is given what
//! the app posted and the host's context, and answers with [`Effect`]s. A caller posts the
//! messages, runs the requests that need the outside world, and tells the machine how they went.
//!
//! An app is untrusted: every message is checked here, and nothing it sends is acted on without
//! the caller deciding to.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{PROTOCOL_VERSION, Reference};

/// The most an app may post in one message (T3's `MAX_MESSAGE_BYTES`).
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// Requests an app may have in flight at once.
pub const MAX_PENDING_REQUESTS: usize = 16;
/// How long an app has to answer `ui/resource-teardown` before it is closed anyway.
pub const TEARDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// The longest name an app's download may carry, in UTF-16 units like T3's.
const MAX_DOWNLOAD_NAME: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMode {
    Inline,
    Fullscreen,
    Pip,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Fullscreen => "fullscreen",
            Self::Pip => "pip",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "inline" => Self::Inline,
            "fullscreen" => Self::Fullscreen,
            "pip" => Self::Pip,
            _ => return None,
        })
    }
}

/// A file an app asks to save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Download {
    Embedded {
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
    },
    Link {
        name: String,
        uri: String,
        mime_type: Option<String>,
    },
}

impl Download {
    pub fn name(&self) -> &str {
        match self {
            Self::Embedded { name, .. } | Self::Link { name, .. } => name,
        }
    }
}

/// Something an app asked for that the host must do before answering.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    CallTool {
        name: String,
        arguments: Map<String, Value>,
    },
    ReadResource {
        uri: String,
    },
    OpenLink {
        url: String,
    },
    SendMessage {
        text: String,
    },
    /// Replaces what the app tells the agent on its next turn; no content clears it.
    UpdateModelContext {
        content: Option<Vec<Value>>,
        structured: Option<Map<String, Value>>,
    },
    RequestDisplayMode(DisplayMode),
    DownloadFile(Vec<Download>),
}

/// How a [`Request`] went.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The request's result: a tool result, a resource, or the display mode as a string.
    Done(Value),
    /// The user or a rule said no; the message tells the app why.
    Refused(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Send this to the app.
    Post(Value),
    /// Do this, then call [`Host::complete`] with the token.
    Ask { token: u64, request: Request },
    SizeChanged {
        width: Option<f64>,
        height: Option<f64>,
    },
    /// The app asks to be closed.
    RequestTeardown,
    /// The app answered `ui/resource-teardown`; it can go.
    TeardownDone,
}

fn id_of(value: Option<&Value>) -> Option<Value> {
    match value? {
        v @ Value::String(_) => Some(v.clone()),
        v @ Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => Some(v.clone()),
        _ => None,
    }
}

fn is_content_block(block: &Value) -> bool {
    let Some(object) = block.as_object() else {
        return false;
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        return false;
    };
    let strings = |fields: &[&str]| {
        fields
            .iter()
            .all(|f| object.get(*f).is_some_and(Value::is_string))
    };
    match kind {
        "resource" => object
            .get("resource")
            .and_then(Value::as_object)
            .is_some_and(|r| {
                r.get("uri").is_some_and(Value::is_string)
                    && (r.get("text").is_some_and(Value::is_string)
                        || r.get("blob").is_some_and(Value::is_string))
            }),
        "text" => strings(&["text"]),
        "image" | "audio" => strings(&["data", "mimeType"]),
        "resource_link" => strings(&["uri", "name"]),
        _ => false,
    }
}

/// The MCP Apps SDK rejects a whole notification or response over one field it does not accept:
/// null for an absent field, or a content block MCP does not define.
pub fn normalize_tool_result(result: &Value) -> Value {
    let object = result.as_object();
    let content: Vec<Value> = object
        .and_then(|o| o.get("content"))
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| is_content_block(b))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("content".into(), Value::Array(content));
    if let Some(object) = object {
        if let Some(structured) = object.get("structuredContent").filter(|v| v.is_object()) {
            out.insert("structuredContent".into(), structured.clone());
        }
        if object.get("isError") == Some(&Value::Bool(true)) {
            out.insert("isError".into(), Value::Bool(true));
        }
        if let Some(meta) = object.get("_meta").filter(|v| v.is_object()) {
            out.insert("_meta".into(), meta.clone());
        }
    }
    Value::Object(out)
}

fn download_name(uri: Option<&str>, name: Option<&str>) -> String {
    let raw = match (name.filter(|n| !n.trim().is_empty()), uri) {
        (Some(name), _) => name.to_owned(),
        (None, Some(uri)) => uri
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or("download")
            .to_owned(),
        (None, None) => "download".to_owned(),
    };
    let mut safe = String::new();
    let mut units = 0;
    for c in raw.chars() {
        let next = if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || (c as u32) < 32
        {
            '-'
        } else {
            c
        };
        units += next.len_utf16();
        if units > MAX_DOWNLOAD_NAME {
            break;
        }
        safe.push(next);
    }
    if safe.is_empty() {
        "download".into()
    } else {
        safe
    }
}

/// The bytes of an MCP resource content: its text, or its decoded blob.
pub fn resource_bytes(content: &Value) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let object = content.as_object()?;
    if let Some(text) = object.get("text").and_then(Value::as_str) {
        return Some(text.as_bytes().to_vec());
    }
    let blob = object.get("blob").and_then(Value::as_str)?;
    base64::engine::general_purpose::STANDARD
        .decode(blob.trim())
        .ok()
}

fn read_downloads(contents: Option<&Value>) -> Option<Vec<Download>> {
    let list = contents?.as_array().filter(|l| !l.is_empty())?;
    let mut files = Vec::new();
    for entry in list {
        let entry = entry.as_object()?;
        match entry.get("type").and_then(Value::as_str) {
            Some("resource") => {
                let resource = entry.get("resource")?.as_object()?;
                let bytes = resource_bytes(&Value::Object(resource.clone()))?;
                files.push(Download::Embedded {
                    name: download_name(
                        resource.get("uri").and_then(Value::as_str),
                        resource.get("name").and_then(Value::as_str),
                    ),
                    mime_type: resource
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("application/octet-stream")
                        .to_owned(),
                    bytes,
                });
            }
            Some("resource_link") => {
                let uri = entry.get("uri")?.as_str()?;
                files.push(Download::Link {
                    name: download_name(Some(uri), entry.get("name").and_then(Value::as_str)),
                    uri: uri.to_owned(),
                    mime_type: entry
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
            _ => return None,
        }
    }
    Some(files)
}

/// What a request in flight becomes when it finishes.
#[derive(Debug)]
struct Pending {
    id: Value,
    kind: PendingKind,
}

#[derive(Debug, PartialEq, Eq)]
enum PendingKind {
    CallTool,
    Plain,
    DisplayMode,
    Download,
}

pub struct Host {
    app: Reference,
    host_version: String,
    initialized: bool,
    disposed: bool,
    tool_call: Option<(Value, Option<Value>)>,
    tool_call_sent: bool,
    pending: HashMap<u64, Pending>,
    next_token: u64,
    /// The context the host has now, and the one the app was last told.
    context: Value,
    sent_context: Option<Value>,
    app_display_modes: Option<Vec<String>>,
    next_host_request: u64,
    teardown_ids: Vec<String>,
}

impl Host {
    pub fn new(app: Reference, host_version: &str, context: Value) -> Self {
        Self {
            app,
            host_version: host_version.to_owned(),
            initialized: false,
            disposed: false,
            tool_call: None,
            tool_call_sent: false,
            pending: HashMap::new(),
            next_token: 0,
            context,
            sent_context: None,
            app_display_modes: None,
            next_host_request: 0,
            teardown_ids: Vec::new(),
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn is_disposed(&self) -> bool {
        self.disposed
    }

    fn notify(method: &str, params: Value) -> Effect {
        Effect::Post(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn respond(id: &Value, result: Value) -> Effect {
        Effect::Post(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn fail(id: &Value, code: i32, message: &str) -> Effect {
        Effect::Post(
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        )
    }

    fn display_mode(&self) -> &str {
        self.context
            .get("displayMode")
            .and_then(Value::as_str)
            .unwrap_or("inline")
    }

    fn send_tool_call(&mut self, out: &mut Vec<Effect>) {
        if !self.initialized || self.tool_call_sent {
            return;
        }
        let Some((arguments, result)) = &self.tool_call else {
            return;
        };
        self.tool_call_sent = true;
        let arguments = if arguments.is_object() {
            arguments.clone()
        } else {
            json!({})
        };
        out.push(Self::notify(
            "ui/notifications/tool-input",
            json!({ "arguments": arguments }),
        ));
        if let Some(result) = result {
            out.push(Self::notify(
                "ui/notifications/tool-result",
                normalize_tool_result(result),
            ));
        }
    }

    /// The tool call the app is shown (its input and, once it finished, its result). A call that
    /// already has its result is not replaced; one that was running only gets its result.
    pub fn set_tool_call(&mut self, arguments: Value, result: Option<Value>) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.disposed {
            return out;
        }
        if self.tool_call.is_none() || !self.tool_call_sent {
            if self
                .tool_call
                .as_ref()
                .is_none_or(|(_, existing)| existing.is_none())
            {
                self.tool_call = Some((arguments, result));
            }
            self.send_tool_call(&mut out);
            return out;
        }
        let Some((existing_arguments, existing)) = &self.tool_call else {
            return out;
        };
        if existing.is_some() {
            return out;
        }
        let Some(result) = result else {
            return out;
        };
        // The app already has this call's input; it only needs the result.
        self.tool_call = Some((existing_arguments.clone(), Some(result.clone())));
        out.push(Self::notify(
            "ui/notifications/tool-result",
            normalize_tool_result(&result),
        ));
        out
    }

    /// The host's context changed (theme, size, display mode). The app is told what differs, once
    /// it has initialized; before that it reads the context from the initialize reply.
    pub fn update_context(&mut self, next: Value) -> Vec<Effect> {
        self.context = next;
        self.send_context_changes()
    }

    fn send_context_changes(&mut self) -> Vec<Effect> {
        if self.disposed || !self.initialized {
            return Vec::new();
        }
        let Some(sent) = self.sent_context.take() else {
            return Vec::new();
        };
        let mut changes = Map::new();
        if let Some(next) = self.context.as_object() {
            for (key, value) in next {
                if sent.get(key) != Some(value) {
                    changes.insert(key.clone(), value.clone());
                }
            }
        }
        self.sent_context = Some(self.context.clone());
        if changes.is_empty() {
            return Vec::new();
        }
        vec![Self::notify(
            "ui/notifications/host-context-changed",
            Value::Object(changes),
        )]
    }

    /// Handles what the app posted, as the text it arrived in. An oversized one is dropped (and
    /// a request among it answered).
    pub fn receive_text(&mut self, text: &str) -> Vec<Effect> {
        if self.disposed {
            return Vec::new();
        }
        let Ok(data) = serde_json::from_str::<Value>(text) else {
            return Vec::new();
        };
        if text.len() > MAX_MESSAGE_BYTES {
            return match Self::request_id(&data) {
                Some(id) => vec![Self::fail(&id, -32600, "Message too large.")],
                None => Vec::new(),
            };
        }
        self.receive(&data)
    }

    fn request_id(data: &Value) -> Option<Value> {
        data.get("method").and_then(Value::as_str)?;
        id_of(data.get("id"))
    }

    /// Handles one message the app posted; the caller has already checked where it came from.
    pub fn receive(&mut self, data: &Value) -> Vec<Effect> {
        if self.disposed {
            return Vec::new();
        }
        let Some(object) = data.as_object() else {
            return Vec::new();
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Vec::new();
        }
        if data.to_string().len() > MAX_MESSAGE_BYTES {
            return match Self::request_id(data) {
                Some(id) => vec![Self::fail(&id, -32600, "Message too large.")],
                None => Vec::new(),
            };
        }
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            // A response to a request of the host's own.
            if let Some(id) = id_of(object.get("id"))
                && (object.contains_key("result") || object.contains_key("error"))
            {
                return self.on_response(&id);
            }
            return Vec::new();
        };
        let empty = Map::new();
        let params = object
            .get("params")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        match id_of(object.get("id")) {
            Some(id) => self.on_request(&id, method, params),
            None => self.on_notification(method, params),
        }
    }

    fn on_response(&mut self, id: &Value) -> Vec<Effect> {
        let Some(text) = id.as_str() else {
            return Vec::new();
        };
        let Some(at) = self.teardown_ids.iter().position(|t| t == text) else {
            return Vec::new();
        };
        self.teardown_ids.remove(at);
        self.disposed = true;
        vec![Effect::TeardownDone]
    }

    fn ask(&mut self, id: &Value, kind: PendingKind, request: Request) -> Vec<Effect> {
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return vec![Self::fail(id, -32000, "Too many requests in flight.")];
        }
        let token = self.next_token;
        self.next_token += 1;
        self.pending.insert(
            token,
            Pending {
                id: id.clone(),
                kind,
            },
        );
        vec![Effect::Ask { token, request }]
    }

    fn on_request(&mut self, id: &Value, method: &str, params: &Map<String, Value>) -> Vec<Effect> {
        match method {
            "ui/initialize" => {
                self.app_display_modes = params
                    .get("appCapabilities")
                    .and_then(Value::as_object)
                    .and_then(|c| c.get("availableDisplayModes"))
                    .and_then(Value::as_array)
                    .map(|modes| {
                        modes
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    });
                self.sent_context = Some(self.context.clone());
                let mut sandbox = Map::new();
                if let Some(csp) = &self.app.csp {
                    sandbox.insert("csp".into(), csp.to_json());
                }
                if let Some(permissions) = &self.app.permissions {
                    sandbox.insert("permissions".into(), permissions.to_json());
                }
                vec![Self::respond(
                    id,
                    json!({
                        "protocolVersion": PROTOCOL_VERSION,
                        "hostInfo": { "name": "ochre", "version": self.host_version },
                        "hostCapabilities": {
                            "openLinks": {},
                            "serverTools": {},
                            "serverResources": {},
                            "logging": {},
                            "message": { "text": {} },
                            "updateModelContext": { "text": {}, "structuredContent": {} },
                            "downloadFile": {},
                            "sandbox": sandbox,
                        },
                        "hostContext": self.context,
                    }),
                )]
            }
            "ping" => vec![Self::respond(id, json!({}))],
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str);
                let arguments = match params.get("arguments") {
                    None | Some(Value::Null) => Some(Map::new()),
                    Some(Value::Object(o)) => Some(o.clone()),
                    Some(_) => None,
                };
                match (name, arguments) {
                    (Some(name), Some(arguments)) if !name.trim().is_empty() => self.ask(
                        id,
                        PendingKind::CallTool,
                        Request::CallTool {
                            name: name.to_owned(),
                            arguments,
                        },
                    ),
                    _ => vec![Self::fail(
                        id,
                        -32602,
                        "tools/call needs a tool name and object arguments.",
                    )],
                }
            }
            "resources/read" => match params.get("uri").and_then(Value::as_str) {
                Some(uri) if !uri.trim().is_empty() => self.ask(
                    id,
                    PendingKind::Plain,
                    Request::ReadResource {
                        uri: uri.to_owned(),
                    },
                ),
                _ => vec![Self::fail(id, -32602, "resources/read needs a uri.")],
            },
            "ui/open-link" => match params.get("url").and_then(Value::as_str) {
                Some(url)
                    if {
                        let lower = url.to_ascii_lowercase();
                        lower.starts_with("http://") || lower.starts_with("https://")
                    } =>
                {
                    self.ask(
                        id,
                        PendingKind::Plain,
                        Request::OpenLink {
                            url: url.to_owned(),
                        },
                    )
                }
                _ => vec![Self::fail(id, -32602, "Only http(s) links can be opened.")],
            },
            "ui/message" => {
                // The SDK sends an array of content blocks; the spec text shows one block.
                let blocks: Vec<&Value> = match params.get("content") {
                    Some(Value::Array(list)) => list.iter().collect(),
                    Some(other) => vec![other],
                    None => vec![&Value::Null],
                };
                let texts: Vec<Option<&str>> = blocks
                    .iter()
                    .map(|block| {
                        let block = block.as_object()?;
                        (block.get("type")?.as_str()? == "text")
                            .then(|| block.get("text")?.as_str())
                            .flatten()
                    })
                    .collect();
                if params.get("role").and_then(Value::as_str) != Some("user")
                    || texts.is_empty()
                    || texts.iter().any(Option::is_none)
                {
                    return vec![Self::fail(
                        id,
                        -32602,
                        "Only text messages from the user role are supported.",
                    )];
                }
                let text = texts.into_iter().flatten().collect::<Vec<_>>().join("\n");
                let text = text.trim();
                if text.is_empty() {
                    return vec![Self::fail(id, -32602, "ui/message needs non-empty text.")];
                }
                self.ask(
                    id,
                    PendingKind::Plain,
                    Request::SendMessage {
                        text: text.to_owned(),
                    },
                )
            }
            "ui/request-display-mode" => {
                let current = self.display_mode().to_owned();
                let offered = self
                    .context
                    .get("availableDisplayModes")
                    .and_then(Value::as_array);
                // A mode the host lacks, or the app did not declare, leaves the current one.
                let wanted = params
                    .get("mode")
                    .and_then(Value::as_str)
                    .filter(|mode| offered.is_some_and(|o| o.iter().any(|m| m == mode)))
                    .filter(|mode| {
                        self.app_display_modes
                            .as_ref()
                            .is_none_or(|app| app.iter().any(|m| m == mode))
                    })
                    .and_then(DisplayMode::parse);
                match wanted {
                    Some(mode) if mode.as_str() != current => self.ask(
                        id,
                        PendingKind::DisplayMode,
                        Request::RequestDisplayMode(mode),
                    ),
                    _ => vec![Self::respond(id, json!({ "mode": current }))],
                }
            }
            "ui/update-model-context" => {
                let content = match params.get("content") {
                    None => Some(None),
                    Some(Value::Array(list)) => Some(Some(list.clone())),
                    Some(_) => None,
                };
                let structured = match params.get("structuredContent") {
                    None => Some(None),
                    Some(Value::Object(o)) => Some(Some(o.clone())),
                    Some(_) => None,
                };
                match (content, structured) {
                    (Some(content), Some(structured)) => self.ask(
                        id,
                        PendingKind::Plain,
                        Request::UpdateModelContext {
                            content,
                            structured,
                        },
                    ),
                    _ => vec![Self::fail(
                        id,
                        -32602,
                        "Model context needs content blocks or an object of structured content.",
                    )],
                }
            }
            "ui/download-file" => match read_downloads(params.get("contents")) {
                Some(files) => self.ask(id, PendingKind::Download, Request::DownloadFile(files)),
                None => vec![Self::fail(
                    id,
                    -32602,
                    "ui/download-file needs embedded resources or resource links.",
                )],
            },
            other => vec![Self::fail(
                id,
                -32601,
                &format!("Method not found: {other}"),
            )],
        }
    }

    fn on_notification(&mut self, method: &str, params: &Map<String, Value>) -> Vec<Effect> {
        match method {
            "ui/notifications/initialized" => {
                if self.initialized {
                    return Vec::new();
                }
                self.initialized = true;
                let mut out = Vec::new();
                self.send_tool_call(&mut out);
                out.extend(self.send_context_changes());
                out
            }
            "ui/notifications/size-changed" => {
                let width = params.get("width").and_then(Value::as_f64);
                let height = params.get("height").and_then(Value::as_f64);
                if width.is_some() || height.is_some() {
                    vec![Effect::SizeChanged { width, height }]
                } else {
                    Vec::new()
                }
            }
            "ui/notifications/request-teardown" => vec![Effect::RequestTeardown],
            _ => Vec::new(),
        }
    }

    /// A request the host was asked to run (an [`Effect::Ask`]) finished.
    pub fn complete(&mut self, token: u64, outcome: Outcome) -> Vec<Effect> {
        let Some(pending) = self.pending.remove(&token) else {
            return Vec::new();
        };
        if self.disposed {
            return Vec::new();
        }
        let id = &pending.id;
        match (outcome, pending.kind) {
            (Outcome::Done(value), PendingKind::CallTool) => {
                vec![Self::respond(id, normalize_tool_result(&value))]
            }
            (Outcome::Done(value), PendingKind::DisplayMode) => {
                vec![Self::respond(id, json!({ "mode": value }))]
            }
            (Outcome::Done(value), PendingKind::Plain) => vec![Self::respond(id, value)],
            (Outcome::Done(_), PendingKind::Download) => vec![Self::respond(id, json!({}))],
            // A declined download is a result the app can read, not an error.
            (Outcome::Refused(_), PendingKind::Download) => {
                vec![Self::respond(id, json!({ "isError": true }))]
            }
            (Outcome::Refused(message) | Outcome::Failed(message), _) => {
                let message = if message.trim().is_empty() {
                    "Request failed."
                } else {
                    &message
                };
                vec![Self::fail(id, -32000, message)]
            }
        }
    }

    /// Asks the app to wrap up before its document goes away (`ui/resource-teardown`). It is
    /// answered with [`Effect::TeardownDone`], or the caller gives up after [`TEARDOWN_TIMEOUT`]
    /// and calls [`Host::dispose`]. Before the app initialized it has nothing to save, so it is
    /// done at once.
    pub fn teardown(&mut self) -> Vec<Effect> {
        if self.disposed || !self.initialized {
            self.disposed = true;
            return vec![Effect::TeardownDone];
        }
        let id = format!("ochre-host-{}", self.next_host_request);
        self.next_host_request += 1;
        self.teardown_ids.push(id.clone());
        vec![Effect::Post(json!({
            "jsonrpc": "2.0", "id": id, "method": "ui/resource-teardown", "params": {},
        }))]
    }

    pub fn dispose(&mut self) {
        self.disposed = true;
        self.pending.clear();
    }
}

/// T3's `mcpAppStyleVariables`: the page theme's variables under MCP Apps' names.
pub fn style_variables(variable: impl Fn(&str) -> Option<String>) -> Map<String, Value> {
    const PAIRS: [(&str, &str); 22] = [
        ("--color-background-primary", "--background"),
        ("--color-background-secondary", "--card"),
        ("--color-background-tertiary", "--muted"),
        ("--color-background-inverse", "--foreground"),
        ("--color-background-info", "--info"),
        ("--color-background-danger", "--destructive-surface"),
        ("--color-background-warning", "--warning-surface"),
        ("--color-text-primary", "--foreground"),
        ("--color-text-secondary", "--muted-foreground"),
        ("--color-text-tertiary", "--muted-foreground"),
        ("--color-text-inverse", "--background"),
        ("--color-text-info", "--info-foreground"),
        ("--color-text-danger", "--destructive-foreground"),
        ("--color-text-success", "--success-foreground"),
        ("--color-text-warning", "--warning-foreground"),
        ("--color-border-primary", "--border"),
        ("--color-border-secondary", "--input"),
        ("--color-border-danger", "--destructive"),
        ("--color-ring-primary", "--ring"),
        ("--font-sans", "--font-sans"),
        ("--font-mono", "--font-mono"),
        ("--border-radius-md", "--radius"),
    ];
    let mut out = Map::new();
    for (name, from) in PAIRS {
        if let Some(value) = variable(from).filter(|v| !v.is_empty()) {
            out.insert(name.into(), Value::String(value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_app::Csp;

    fn app() -> Reference {
        Reference {
            attachment_id: "thread-1-app-html".into(),
            server: "weather".into(),
            tool: "get_weather".into(),
            resource_uri: "ui://weather/dashboard".into(),
            csp: Some(Csp {
                connect_domains: vec!["https://api.weather.test".into()],
                ..Csp::default()
            }),
            permissions: None,
            prefers_border: None,
        }
    }

    fn context(theme: &str, mode: &str) -> Value {
        json!({
            "theme": theme,
            "styles": { "variables": { "--color-background-primary": if theme == "dark" { "#000" } else { "#fff" } } },
            "displayMode": mode,
            "availableDisplayModes": ["inline", "fullscreen"],
            "containerDimensions": { "width": 600, "maxHeight": 2000 },
            "platform": "desktop",
        })
    }

    fn host() -> Host {
        Host::new(app(), "1.0.0", context("dark", "inline"))
    }

    fn posts(effects: &[Effect]) -> Vec<&Value> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Post(v) => Some(v),
                _ => None,
            })
            .collect()
    }

    fn initialize(host: &mut Host, capabilities: Value) -> Vec<Effect> {
        let mut out = host.receive(&json!({
            "jsonrpc": "2.0", "id": "init", "method": "ui/initialize",
            "params": { "appCapabilities": capabilities },
        }));
        out.extend(
            host.receive(&json!({"jsonrpc": "2.0", "method": "ui/notifications/initialized"})),
        );
        out
    }

    fn call(id: Value, method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    fn ask(effects: &[Effect]) -> (u64, Request) {
        match effects.first() {
            Some(Effect::Ask { token, request }) => (*token, request.clone()),
            other => panic!("expected a request, got {other:?}"),
        }
    }

    #[test]
    fn it_initializes_then_replays_the_tool_input_and_result_after_initialized() {
        let mut host = host();
        host.set_tool_call(
            json!({"city": "Oslo"}),
            Some(json!({"content": [{"type": "text", "text": "Sunny"}]})),
        );
        let reply = host.receive(&call(
            json!(1),
            "ui/initialize",
            json!({"protocolVersion": "2026-01-26", "appInfo": {"name": "a", "version": "1"}}),
        ));
        let reply = &posts(&reply)[0];
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["protocolVersion"], "2026-01-26");
        assert_eq!(
            reply["result"]["hostCapabilities"]["serverTools"],
            json!({})
        );
        assert_eq!(
            reply["result"]["hostCapabilities"]["sandbox"]["csp"],
            json!({"connectDomains": ["https://api.weather.test"]})
        );
        assert_eq!(reply["result"]["hostContext"]["theme"], "dark");
        let after = host.receive(
            &json!({"jsonrpc": "2.0", "method": "ui/notifications/initialized", "params": {}}),
        );
        assert_eq!(
            after,
            [
                Effect::Post(
                    json!({"jsonrpc": "2.0", "method": "ui/notifications/tool-input", "params": {"arguments": {"city": "Oslo"}}})
                ),
                Effect::Post(
                    json!({"jsonrpc": "2.0", "method": "ui/notifications/tool-result", "params": {"content": [{"type": "text", "text": "Sunny"}]}})
                ),
            ]
        );
    }

    #[test]
    fn null_fields_and_blocks_mcp_does_not_define_are_dropped_from_results() {
        let result = normalize_tool_result(&json!({
            "content": [
                {"type": "text", "text": "t"},
                {"type": "image", "mimeType": "image/png"},
                {"type": "image", "data": "AA==", "mimeType": "image/png"},
                {"type": "resource", "resource": {"uri": "file:///a", "text": "x"}},
                {"type": "resource", "resource": {"uri": "file:///b"}},
            ],
            "structuredContent": null, "_meta": null, "isError": false,
        }));
        assert_eq!(
            result,
            json!({"content": [
                {"type": "text", "text": "t"},
                {"type": "image", "data": "AA==", "mimeType": "image/png"},
                {"type": "resource", "resource": {"uri": "file:///a", "text": "x"}},
            ]})
        );
        let kept = normalize_tool_result(
            &json!({"content": [], "structuredContent": {"a": 1}, "isError": true, "_meta": {"b": 2}}),
        );
        assert_eq!(kept["structuredContent"], json!({"a": 1}));
        assert_eq!(kept["isError"], true);
        assert_eq!(kept["_meta"], json!({"b": 2}));
    }

    #[test]
    fn a_later_result_for_a_call_that_had_none_is_sent_without_repeating_its_input() {
        let mut host = host();
        initialize(&mut host, json!({}));
        let first = host.set_tool_call(json!({"city": "Oslo"}), None);
        assert_eq!(first.len(), 1, "the input alone");
        let second = host.set_tool_call(
            json!({"city": "Oslo"}),
            Some(json!({"content": [{"type": "text", "text": "Sunny"}]})),
        );
        assert_eq!(posts(&second)[0]["method"], "ui/notifications/tool-result");
        assert_eq!(second.len(), 1);
        let third = host.set_tool_call(
            json!({"city": "Bergen"}),
            Some(json!({"content": [{"type": "text", "text": "Rain"}]})),
        );
        assert!(third.is_empty(), "a call with its result is not replaced");
    }

    #[test]
    fn ui_message_takes_one_text_block_or_the_sdks_array() {
        let mut host = host();
        let mut texts = Vec::new();
        let mut errors = Vec::new();
        for (id, content) in [
            (1, json!({"type": "text", "text": "one"})),
            (2, json!([{"type": "text", "text": "two"}])),
            (3, json!([{"type": "image", "data": "x"}])),
            (4, json!({"type": "text", "text": "   "})),
        ] {
            let effects = host.receive(&call(
                json!(id),
                "ui/message",
                json!({"role": "user", "content": content}),
            ));
            match effects.first() {
                Some(Effect::Ask {
                    request: Request::SendMessage { text },
                    ..
                }) => texts.push(text.clone()),
                Some(Effect::Post(v)) => errors.push((id, v["error"]["code"].clone())),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(texts, ["one", "two"]);
        assert_eq!(errors, [(3, json!(-32602)), (4, json!(-32602))]);
    }

    #[test]
    fn the_app_is_caught_up_on_context_that_changed_while_it_initialized() {
        let mut host = host();
        host.receive(&call(json!(1), "ui/initialize", json!({})));
        host.update_context(context("light", "inline"));
        let out =
            host.receive(&json!({"jsonrpc": "2.0", "method": "ui/notifications/initialized"}));
        assert_eq!(
            posts(&out).last().copied(),
            Some(&json!({
                "jsonrpc": "2.0", "method": "ui/notifications/host-context-changed",
                "params": { "theme": "light", "styles": context("light", "inline")["styles"] },
            }))
        );
    }

    #[test]
    fn a_tool_call_is_proxied_and_a_refusal_is_a_json_rpc_error() {
        let mut host = host();
        let (token, request) =
            ask(&host.receive(&call(json!(7), "tools/call", json!({"name": "refresh"}))));
        assert_eq!(
            request,
            Request::CallTool {
                name: "refresh".into(),
                arguments: Map::new()
            }
        );
        let done = host.complete(
            token,
            Outcome::Done(json!({"content": [], "structuredContent": {"ok": true}})),
        );
        assert_eq!(
            done,
            [Effect::Post(
                json!({"jsonrpc": "2.0", "id": 7, "result": {"content": [], "structuredContent": {"ok": true}}})
            )]
        );
        let (token, _) = ask(&host.receive(&call(
            json!(8),
            "tools/call",
            json!({"name": "delete_everything", "arguments": {}}),
        )));
        let refused = host.complete(token, Outcome::Refused("Declined by the user.".into()));
        assert_eq!(
            refused,
            [Effect::Post(
                json!({"jsonrpc": "2.0", "id": 8, "error": {"code": -32000, "message": "Declined by the user."}})
            )]
        );
    }

    #[test]
    fn malformed_requests_and_unknown_methods_are_rejected() {
        let mut host = host();
        let codes: Vec<Value> = [
            call(json!(1), "ui/open-link", json!({"url": "javascript:x"})),
            call(json!(3), "sampling/createMessage", json!({})),
            call(json!(4), "ui/message", json!({"role": "assistant"})),
            call(
                json!(5),
                "tools/call",
                json!({"name": "poll", "arguments": [1]}),
            ),
            call(json!(6), "resources/read", json!({})),
            call(
                json!(7),
                "ui/update-model-context",
                json!({"content": "no"}),
            ),
        ]
        .iter()
        .map(|m| posts(&host.receive(m))[0]["error"]["code"].clone())
        .collect();
        assert_eq!(codes, [-32602, -32601, -32602, -32602, -32602, -32602]);
        assert!(
            host.receive(&json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}))
                .is_empty()
        );
        assert!(host.receive(&json!("x")).is_empty());
    }

    #[test]
    fn requests_past_the_in_flight_limit_are_refused_and_nothing_posts_after_dispose() {
        let mut host = host();
        let mut tokens = Vec::new();
        let mut refused = Vec::new();
        for id in 0..17 {
            let effects = host.receive(&call(json!(id), "tools/call", json!({"name": "slow"})));
            match &effects[0] {
                Effect::Ask { token, .. } => tokens.push(*token),
                Effect::Post(v) => refused.push(v.clone()),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(
            refused,
            [
                json!({"jsonrpc": "2.0", "id": 16, "error": {"code": -32000, "message": "Too many requests in flight."}})
            ]
        );
        host.dispose();
        assert!(
            host.complete(tokens[0], Outcome::Done(json!({"content": []})))
                .is_empty()
        );
        assert!(host.receive(&call(json!(99), "ping", json!({}))).is_empty());
    }

    #[test]
    fn display_mode_switches_only_to_one_both_sides_offer_and_tells_the_app() {
        let mut host = host();
        initialize(
            &mut host,
            json!({"availableDisplayModes": ["inline", "fullscreen"]}),
        );
        let pip = host.receive(&call(
            json!(1),
            "ui/request-display-mode",
            json!({"mode": "pip"}),
        ));
        assert_eq!(posts(&pip)[0]["result"], json!({"mode": "inline"}));
        let (token, request) = ask(&host.receive(&call(
            json!(2),
            "ui/request-display-mode",
            json!({"mode": "fullscreen"}),
        )));
        assert_eq!(
            request,
            Request::RequestDisplayMode(DisplayMode::Fullscreen)
        );
        let answer = host.complete(token, Outcome::Done(json!("fullscreen")));
        assert_eq!(posts(&answer)[0]["result"], json!({"mode": "fullscreen"}));
        let changed = host.update_context(context("dark", "fullscreen"));
        assert_eq!(
            posts(&changed)[0]["params"],
            json!({"displayMode": "fullscreen"})
        );
        // Already there: answered without asking.
        let same = host.receive(&call(
            json!(3),
            "ui/request-display-mode",
            json!({"mode": "fullscreen"}),
        ));
        assert_eq!(posts(&same)[0]["result"], json!({"mode": "fullscreen"}));

        let mut declined = self::host();
        initialize(&mut declined, json!({"availableDisplayModes": ["inline"]}));
        let out = declined.receive(&call(
            json!(3),
            "ui/request-display-mode",
            json!({"mode": "fullscreen"}),
        ));
        assert_eq!(posts(&out)[0]["result"], json!({"mode": "inline"}));
    }

    #[test]
    fn model_context_and_downloads_are_forwarded_and_both_are_declared() {
        let mut host = host();
        let out = initialize(&mut host, json!({}));
        let capabilities = &posts(&out)[0]["result"]["hostCapabilities"];
        assert_eq!(
            capabilities["updateModelContext"],
            json!({"text": {}, "structuredContent": {}})
        );
        assert_eq!(capabilities["downloadFile"], json!({}));

        let (_, request) = ask(&host.receive(&call(json!(1), "ui/update-model-context", json!({
            "content": [{"type": "text", "text": "2 overdue"}], "structuredContent": {"overdue": 2},
        }))));
        assert_eq!(
            request,
            Request::UpdateModelContext {
                content: Some(vec![json!({"type": "text", "text": "2 overdue"})]),
                structured: json!({"overdue": 2}).as_object().cloned(),
            }
        );
        let embedded = json!({"type": "resource", "resource": {"uri": "file:///report.csv", "mimeType": "text/csv", "text": "a,b"}});
        let (token, request) = ask(&host.receive(&call(
            json!(2),
            "ui/download-file",
            json!({"contents": [embedded.clone()]}),
        )));
        assert_eq!(
            request,
            Request::DownloadFile(vec![Download::Embedded {
                name: "report.csv".into(),
                mime_type: "text/csv".into(),
                bytes: b"a,b".to_vec(),
            }])
        );
        assert_eq!(
            posts(&host.complete(token, Outcome::Done(json!({}))))[0]["result"],
            json!({})
        );
        let long = format!("{}😀.csv", "a".repeat(199));
        let (token, request) = ask(&host.receive(&call(json!(3), "ui/download-file", json!({
            "contents": [embedded, {"type": "resource_link", "uri": "ui://todos/export", "name": long}],
        }))));
        let Request::DownloadFile(files) = request else {
            panic!()
        };
        assert!(files[1].name().encode_utf16().count() <= 200);
        assert_eq!(files[1].name(), "a".repeat(199), "a pair is not split");
        let refused = host.complete(token, Outcome::Refused("Declined by the user.".into()));
        assert_eq!(posts(&refused)[0]["result"], json!({"isError": true}));
        let bad = host.receive(&call(
            json!(4),
            "ui/download-file",
            json!({"contents": [{}]}),
        ));
        assert_eq!(posts(&bad)[0]["error"]["code"], -32602);
        for uri in [
            "https://example.invalid/report.csv?version=2",
            "https://example.invalid/report.csv#page=2",
            "https://example.invalid/report.csv?next=/noise.json#page=3",
        ] {
            let message = json!({"type": "resource", "resource": {"uri": uri, "mimeType": "text/csv", "text": "a"}});
            let (_, request) = ask(&host.receive(&call(
                json!("d"),
                "ui/download-file",
                json!({"contents": [message]}),
            )));
            let Request::DownloadFile(files) = request else {
                panic!()
            };
            assert_eq!(files[0].name(), "report.csv");
        }
    }

    #[test]
    fn size_changes_and_teardown_requests_reach_the_caller() {
        let mut host = host();
        let out = host.receive(&json!({"jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": {"width": 400, "height": 250.5}}));
        assert_eq!(
            out,
            [Effect::SizeChanged {
                width: Some(400.0),
                height: Some(250.5)
            }]
        );
        assert!(
            host.receive(
                &json!({"jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": {}})
            )
            .is_empty()
        );
        assert_eq!(
            host.receive(&json!({"jsonrpc": "2.0", "method": "ui/notifications/request-teardown"})),
            [Effect::RequestTeardown]
        );
    }

    #[test]
    fn teardown_waits_for_an_app_that_initialized_and_not_for_one_that_did_not() {
        let mut fresh = host();
        assert_eq!(fresh.teardown(), [Effect::TeardownDone]);
        assert!(fresh.is_disposed());

        let mut host = host();
        initialize(&mut host, json!({}));
        let out = host.teardown();
        let post = posts(&out)[0].clone();
        assert_eq!(post["method"], "ui/resource-teardown");
        assert!(!host.is_disposed());
        let done = host.receive(&json!({"jsonrpc": "2.0", "id": post["id"], "result": {}}));
        assert_eq!(done, [Effect::TeardownDone]);
        assert!(host.is_disposed());
    }

    #[test]
    fn a_message_over_256_kib_is_refused_and_its_request_answered() {
        let mut host = host();
        let big = "x".repeat(MAX_MESSAGE_BYTES + 1);
        let text = call(
            json!(5),
            "tools/call",
            json!({"name": "a", "arguments": {"big": big}}),
        )
        .to_string();
        let out = host.receive_text(&text);
        assert_eq!(posts(&out)[0]["error"]["message"], "Message too large.");
        assert!(host.receive_text("{not json").is_empty());
    }

    #[test]
    fn style_variables_use_mcp_names_and_skip_what_the_theme_lacks() {
        let vars = style_variables(|name| match name {
            "--background" => Some("#000".into()),
            "--foreground" => Some("#fff".into()),
            "--card" => Some(String::new()),
            _ => None,
        });
        assert_eq!(vars["--color-background-primary"], "#000");
        assert_eq!(vars["--color-text-primary"], "#fff");
        assert_eq!(vars["--color-background-inverse"], "#fff");
        assert!(!vars.contains_key("--color-background-secondary"));
    }
}
