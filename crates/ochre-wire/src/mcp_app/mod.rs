//! The pure parts of T3's MCP Apps: the reference a tool call leaves on its item, the tool-name
//! rules and the app's errors. The host, the driver and the Claude control requests are the
//! engine's.

pub mod csp;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use csp::{
    Csp, Permissions, content_security_policy, inject_color_scheme, inject_csp, read_csp,
    read_permissions,
};

pub const PROTOCOL_VERSION: &str = "2026-01-26";
pub const MIME_TYPE: &str = "text/html;profile=mcp-app";
pub const RESOURCE_SCHEME: &str = "ui://";
/// The key a tool item's output carries the reference under (T3's `t3McpApp`).
pub const OUTPUT_KEY: &str = "ochreMcpApp";
pub const MIN_HEIGHT: u32 = 80;
pub const DEFAULT_HEIGHT: u32 = 320;
pub const MAX_HEIGHT: u32 = 2000;
pub const MAX_HTML_BYTES: usize = 5 * 1024 * 1024;
const MAX_NAME_LENGTH: usize = 256;
const MAX_RESOURCE_URI_LENGTH: usize = 4096;

/// What a tool call leaves on its item so the timeline can show the app (T3's
/// `McpAppReference`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// The stored document, `<attachments>/<attachment_id>.html`.
    pub attachment_id: String,
    pub server: String,
    pub tool: String,
    pub resource_uri: String,
    pub csp: Option<Csp>,
    pub permissions: Option<Permissions>,
    pub prefers_border: Option<bool>,
}

impl Reference {
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("attachmentId".into(), json!(self.attachment_id));
        object.insert("server".into(), json!(self.server));
        object.insert("tool".into(), json!(self.tool));
        object.insert("resourceUri".into(), json!(self.resource_uri));
        if let Some(csp) = &self.csp {
            object.insert("csp".into(), csp.to_json());
        }
        if let Some(permissions) = &self.permissions {
            object.insert("permissions".into(), permissions.to_json());
        }
        if let Some(border) = self.prefers_border {
            object.insert("prefersBorder".into(), json!(border));
        }
        Value::Object(object)
    }

    /// Whether two references name the same stored document (T3's `mcpAppReferencesEqual`).
    pub fn same_document(&self, other: &Reference) -> bool {
        self.attachment_id == other.attachment_id
            && self.server == other.server
            && self.tool == other.tool
            && self.resource_uri == other.resource_uri
    }
}

fn bounded_name(value: Option<&Value>) -> Option<&str> {
    let text = value?.as_str()?;
    (!text.trim().is_empty() && text.chars().count() <= MAX_NAME_LENGTH).then_some(text)
}

/// T3's `readMcpAppReference`: a reference from untrusted JSON, or none.
pub fn read_reference(value: &Value) -> Option<Reference> {
    let object = value.as_object()?;
    let attachment_id = bounded_name(object.get("attachmentId"))?;
    let server = bounded_name(object.get("server"))?;
    let tool = bounded_name(object.get("tool"))?;
    let resource_uri = object.get("resourceUri")?.as_str()?;
    if resource_uri.chars().count() > MAX_RESOURCE_URI_LENGTH
        || !resource_uri.starts_with(RESOURCE_SCHEME)
    {
        return None;
    }
    Some(Reference {
        attachment_id: attachment_id.to_owned(),
        server: server.to_owned(),
        tool: tool.to_owned(),
        resource_uri: resource_uri.to_owned(),
        csp: object.get("csp").and_then(read_csp),
        permissions: object.get("permissions").and_then(read_permissions),
        prefers_border: object.get("prefersBorder").and_then(Value::as_bool),
    })
}

/// A tool's `_meta.ui.resourceUri`, or the deprecated flat `ui/resourceUri` (T3's
/// `mcpAppToolResourceUri`).
pub fn tool_resource_uri(meta: &Value) -> Option<String> {
    let object = meta.as_object()?;
    let nested = object
        .get("ui")
        .and_then(Value::as_object)
        .and_then(|ui| ui.get("resourceUri"));
    let uri = nested.or_else(|| object.get("ui/resourceUri"))?.as_str()?;
    (uri.chars().count() <= MAX_RESOURCE_URI_LENGTH && uri.starts_with(RESOURCE_SCHEME))
        .then(|| uri.to_owned())
}

/// Whether an app may call this tool: with no `visibility` it may, else only when it lists
/// `"app"` (T3's `mcpAppToolCallableByApp`).
pub fn tool_callable_by_app(meta: &Value) -> bool {
    match meta
        .as_object()
        .and_then(|m| m.get("ui"))
        .and_then(Value::as_object)
        .and_then(|ui| ui.get("visibility"))
        .and_then(Value::as_array)
    {
        Some(visibility) => visibility.iter().any(|v| v == "app"),
        None => true,
    }
}

/// Claude Code's name for a tool part: every character outside `[a-zA-Z0-9_-]` becomes `_`.
pub fn claude_tool_name_part(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Claude Code's `mcp__<server>__` prefix; it also collapses and trims `_` in `claude.ai `
/// connector names.
pub fn claude_tool_prefix(server: &str) -> String {
    let part = claude_tool_name_part(server);
    let part = if server.starts_with("claude.ai ") {
        let mut collapsed = String::with_capacity(part.len());
        for c in part.chars() {
            if !(c == '_' && collapsed.ends_with('_')) {
                collapsed.push(c);
            }
        }
        collapsed.trim_matches('_').to_owned()
    } else {
        part
    };
    format!("mcp__{part}__")
}

/// Claude Code names MCP tools `mcp__<server>__<tool>`.
pub fn claude_tool_name(server: &str, tool: &str) -> String {
    format!(
        "{}{}",
        claude_tool_prefix(server),
        claude_tool_name_part(tool)
    )
}

/// T3's `clampMcpAppHeight`.
pub fn clamp_height(height: f64) -> u32 {
    if !height.is_finite() {
        return DEFAULT_HEIGHT;
    }
    height
        .round()
        .clamp(f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT)) as u32
}

/// The name an app's document is saved under (T3's `mcpAppFileName`).
pub fn file_name(reference: &Reference) -> String {
    let mut name = String::new();
    let mut gap = false;
    for c in reference.tool.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            if gap {
                name.push('-');
                gap = false;
            }
            name.push(c);
        } else {
            gap = true;
        }
    }
    if gap {
        name.push('-');
    }
    let name: String = name.chars().take(80).collect();
    format!("{}.html", if name.is_empty() { "app" } else { &name })
}

/// A tool call's output that carries an app: the reference, and the call's own result as an MCP
/// tool result (T3's `{ t3McpApp, result }`).
pub fn output_with_app(reference: &Reference, result: &Value) -> String {
    json!({ OUTPUT_KEY: reference.to_json(), "result": result }).to_string()
}

/// T3's `mcpAppFromToolItem`: the app a finished tool call carries. Only a reference naming the
/// server and tool the item's own name stands for counts, so a tool cannot show another
/// server's app. A call that failed has none.
pub fn app_from_tool_call(name: &str, output: Option<&str>) -> Option<(Reference, Value)> {
    let text = output?;
    // A timeline asks about every tool call: most outputs are not an app's, and none is parsed.
    if !text.starts_with(&format!("{{\"{OUTPUT_KEY}\":")) {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    let reference = read_reference(value.get(OUTPUT_KEY)?)?;
    let dotted = format!("{}.{}", reference.server, reference.tool);
    if name != dotted && name != claude_tool_name(&reference.server, &reference.tool) {
        return None;
    }
    let result = value.get("result").cloned().unwrap_or(Value::Null);
    Some((reference, result))
}

/// T3's `withoutForgedMcpApp`: a tool's own output that happens to carry the app key was not
/// written by the engine, so it is kept as plain output under `result`.
pub fn without_forged_app(output: &str) -> String {
    match serde_json::from_str::<Value>(output) {
        Ok(value) if value.get(OUTPUT_KEY).is_some() => json!({ "result": value }).to_string(),
        _ => output.to_owned(),
    }
}

/// The MCP tool result a Claude `mcp__` call's output text stands for (T3's
/// `claudeMcpCallToolResult`): the text as one text block, or the structure it holds.
pub fn call_tool_result(output: &str) -> Value {
    if let Ok(Value::Object(record)) = serde_json::from_str::<Value>(output)
        && record.contains_key("content")
    {
        return normalize_call_tool_result(&Value::Object(record));
    }
    json!({ "content": [{ "type": "text", "text": output }] })
}

/// A reply of Claude's `mcp_call` as an MCP tool result: `content` as blocks (a string becomes
/// one text block), with `structuredContent`, `isError` and `_meta` carried over.
pub fn normalize_call_tool_result(value: &Value) -> Value {
    let record = value.as_object();
    let content = match record {
        Some(record) => record.get("content"),
        None => Some(value),
    };
    let blocks = match content {
        Some(Value::String(text)) => json!([{ "type": "text", "text": text }]),
        Some(Value::Array(blocks)) => Value::Array(blocks.clone()),
        _ => json!([]),
    };
    let mut result = Map::new();
    result.insert("content".into(), blocks);
    if let Some(record) = record {
        if let Some(structured) = record.get("structuredContent").filter(|v| !v.is_null()) {
            result.insert("structuredContent".into(), structured.clone());
        }
        if record.get("isError") == Some(&Value::Bool(true)) {
            result.insert("isError".into(), Value::Bool(true));
        }
        if let Some(meta) = record.get("_meta").filter(|v| !v.is_null()) {
            result.insert("_meta".into(), meta.clone());
        }
    }
    Value::Object(result)
}

/// How an app is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// Why a request of an app could not run (T3's `McpAppRequestErrorReason`), with T3's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpAppError {
    NotAnApp,
    ProviderUnsupported,
    SessionStopped,
    ToolNotCallable,
    UnsupportedContent,
    Failed(String),
}

impl std::fmt::Display for McpAppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAnApp => "This tool call has no MCP app.",
            Self::ProviderUnsupported => "This thread's provider cannot run MCP app requests.",
            Self::SessionStopped => "The app's thread is not running. Send a message in the thread that created it to use the app again.",
            Self::ToolNotCallable => "This app cannot call that tool.",
            Self::UnsupportedContent => "Only text and structured content are supported.",
            Self::Failed(detail) if detail.is_empty() => "The app's MCP server request failed.",
            Self::Failed(detail) => detail,
        })
    }
}

impl std::error::Error for McpAppError {}

/// An app's tool call as the timeline holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppCall {
    pub reference: Reference,
    /// The tool's arguments.
    pub input: Value,
    /// The call's own result, as an MCP tool result.
    pub result: Value,
}

/// What the session knows of an app's tool: whether the app may call it, whether it only reads,
/// and the tool itself (T3's `toolInfo`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub callable: bool,
    pub read_only: bool,
    pub title: Option<String>,
    pub tool: Option<Value>,
}

/// `mcp_app_call`: the app an item carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemParams {
    pub item_id: ochre_core::ItemId,
}

/// `mcp_app_tool_info`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfoParams {
    pub thread: ochre_core::ThreadId,
    pub item_id: ochre_core::ItemId,
    pub name: String,
}

/// `mcp_app_call_tool`: an app calls a tool of its own server through the thread's session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallToolParams {
    pub thread: ochre_core::ThreadId,
    pub item_id: ochre_core::ItemId,
    pub name: String,
    #[serde(default)]
    pub arguments: Map<String, Value>,
}

/// `mcp_app_read_resource`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadResourceParams {
    pub thread: ochre_core::ThreadId,
    pub item_id: ochre_core::ItemId,
    pub uri: String,
}

/// What an MCP server answered an app: a tool result or a resource read, as MCP gives it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppAnswer {
    pub result: Value,
}

/// `mcp_app_model_context`: what the app tells the agent on its next message (empty clears it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelContextParams {
    pub thread: ochre_core::ThreadId,
    pub item_id: ochre_core::ItemId,
    #[serde(default)]
    pub content: Option<Vec<Value>>,
    #[serde(default)]
    pub structured: Option<Map<String, Value>>,
}

/// `html_document`: a stored page (an HTML reply's or an app's) by its attachment id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentParams {
    pub attachment_id: String,
}

/// A stored page's HTML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentText {
    pub html: String,
}

/// `mcp_app_snapshot`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotParams {
    pub thread: ochre_core::ThreadId,
    pub item_id: ochre_core::ItemId,
    pub width: f32,
    pub scale: f32,
    pub theme: crate::html_render::theme::Theme,
}
