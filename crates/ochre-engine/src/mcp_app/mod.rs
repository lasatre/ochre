//! T3's MCP Apps: an MCP tool that names a `ui://` document in its `_meta.ui.resourceUri` gets
//! that document shown beside its result, and the document may call back into the agent's MCP
//! server.
//!
//! Ported from `packages/shared/src/mcpApp.ts` (this module and [`csp`]),
//! `packages/client-runtime/src/mcpApps/host.ts` ([`host`]), `apps/server/src/mcpApps` and the
//! Claude adapter's capture. The pure parts live here; the Claude control requests are in
//! `provider::claude` and the live view is in `ochre-ui`.

pub mod claude;
pub mod codex;
pub mod context;
pub mod csp;
pub mod driver;
pub mod host;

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
#[derive(Clone, Debug, PartialEq, Eq)]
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

/// The document of an `mcp_read_resource` reply (T3's `readMcpAppDocument`): the first content
/// of the app mime type (and the asked-for uri) with its HTML, and that content's `_meta.ui`.
#[derive(Clone, Debug, PartialEq)]
pub enum Document {
    Html {
        html: String,
        meta: Value,
    },
    /// A document over the size limit.
    TooLarge,
}

pub fn read_document(contents: &[Value], uri: &str) -> Option<Document> {
    use base64::Engine as _;
    for content in contents {
        let Some(content) = content.as_object() else {
            continue;
        };
        if content
            .get("uri")
            .and_then(Value::as_str)
            .is_some_and(|u| u != uri)
        {
            continue;
        }
        let mime: String = content
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if mime != MIME_TYPE {
            continue;
        }
        // Bound before decoding to avoid oversized copies: base64 decodes to 3/4.
        let html = if let Some(text) = content.get("text").and_then(Value::as_str) {
            if text.len() > MAX_HTML_BYTES {
                return Some(Document::TooLarge);
            }
            text.to_owned()
        } else if let Some(blob) = content.get("blob").and_then(Value::as_str) {
            if blob.len() > MAX_HTML_BYTES.div_ceil(3) * 4 {
                return Some(Document::TooLarge);
            }
            match base64::engine::general_purpose::STANDARD.decode(blob.trim()) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(_) => continue,
            }
        } else {
            continue;
        };
        if html.trim().is_empty() {
            continue;
        }
        if html.len() > MAX_HTML_BYTES {
            return Some(Document::TooLarge);
        }
        let meta = content
            .get("_meta")
            .and_then(Value::as_object)
            .and_then(|m| m.get("ui"))
            .cloned()
            .unwrap_or(Value::Null);
        return Some(Document::Html { html, meta });
    }
    None
}

/// What storing a document leaves: the reference and the HTML to write (the policy injected).
pub fn snapshot(
    attachment_id: String,
    server: &str,
    tool: &str,
    resource_uri: &str,
    contents: &[Value],
) -> Option<(Reference, String)> {
    if !resource_uri.starts_with(RESOURCE_SCHEME) {
        return None;
    }
    let Document::Html { html, meta } = read_document(contents, resource_uri)? else {
        return None;
    };
    let ui = meta.as_object();
    let csp = ui.and_then(|u| u.get("csp")).and_then(read_csp);
    let permissions = ui
        .and_then(|u| u.get("permissions"))
        .and_then(read_permissions);
    let html = inject_csp(&html, csp.as_ref());
    Some((
        Reference {
            attachment_id,
            server: server.to_owned(),
            tool: tool.to_owned(),
            resource_uri: resource_uri.to_owned(),
            csp,
            permissions,
            prefers_border: ui
                .and_then(|u| u.get("prefersBorder"))
                .and_then(Value::as_bool),
        },
        html,
    ))
}

/// The new document's id for a thread: like an HTML render's, so deleting the thread, the
/// snapshots and the pruning treat both alike.
pub fn new_attachment_id(thread: &ochre_core::ThreadId) -> Option<String> {
    crate::html_render::new_attachment_id(thread)
}

/// Why a request of an app could not run (T3's `McpAppRequestErrorReason`), with T3's text.
#[derive(Clone, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq)]
pub struct AppCall {
    pub reference: Reference,
    /// The tool's arguments.
    pub input: Value,
    /// The call's own result, as an MCP tool result.
    pub result: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference() -> Value {
        json!({
            "attachmentId": "thread-1-abc-html",
            "server": "weather",
            "tool": "get_weather",
            "resourceUri": "ui://weather/dashboard",
        })
    }

    #[test]
    fn a_reference_needs_a_ui_resource_and_the_owning_server_and_tool() {
        let read = read_reference(&reference()).expect("valid");
        assert_eq!(read.to_json(), reference());
        let mut web = reference();
        web["resourceUri"] = json!("https://x.test");
        assert!(read_reference(&web).is_none());
        let mut nameless = reference();
        nameless["server"] = json!("");
        assert!(read_reference(&nameless).is_none());
    }

    #[test]
    fn the_resource_uri_comes_from_either_spelling() {
        let uri = "ui://weather/card.html";
        assert_eq!(
            tool_resource_uri(&json!({"ui": {"resourceUri": uri}})).as_deref(),
            Some(uri)
        );
        assert_eq!(
            tool_resource_uri(
                &json!({"ui": {"visibility": ["model", "app"]}, "ui/resourceUri": uri})
            )
            .as_deref(),
            Some(uri)
        );
        assert_eq!(
            tool_resource_uri(&json!({"ui": {"resourceUri": "https://weather/card.html"}})),
            None
        );
        assert_eq!(tool_resource_uri(&Value::Null), None);
    }

    #[test]
    fn visibility_decides_whether_an_app_may_call_a_tool() {
        assert!(tool_callable_by_app(&Value::Null));
        assert!(!tool_callable_by_app(
            &json!({"ui": {"visibility": ["model"]}})
        ));
        assert!(tool_callable_by_app(
            &json!({"ui": {"visibility": ["model", "app"]}})
        ));
    }

    #[test]
    fn a_long_resource_uri_is_kept() {
        let uri = format!("ui://weather/{}dashboard", "segment/".repeat(60));
        let mut long = reference();
        long["resourceUri"] = json!(uri);
        assert_eq!(read_reference(&long).expect("valid").resource_uri, uri);
    }

    #[test]
    fn claude_names_tools_by_server_and_tool() {
        assert_eq!(claude_tool_name("bank", "transfer"), "mcp__bank__transfer");
        assert_eq!(
            claude_tool_name("my server", "get.thing"),
            "mcp__my_server__get_thing"
        );
        assert_eq!(
            claude_tool_name("claude.ai Asana (Beta)", "transfer"),
            "mcp__claude_ai_Asana_Beta__transfer"
        );
    }

    #[test]
    fn heights_are_clamped_and_a_bad_one_is_the_default() {
        assert_eq!(clamp_height(10.0), MIN_HEIGHT);
        assert_eq!(clamp_height(99_999.0), MAX_HEIGHT);
        assert_eq!(clamp_height(300.4), 300);
        assert_eq!(clamp_height(f64::NAN), DEFAULT_HEIGHT);
    }

    #[test]
    fn a_reference_is_accepted_only_for_its_own_servers_tool() {
        let output = output_with_app(
            &read_reference(&json!({
                "attachmentId": "t-1-html", "server": "bank", "tool": "transfer",
                "resourceUri": "ui://bank/app",
            }))
            .expect("valid"),
            &json!({"content": []}),
        );
        assert!(app_from_tool_call("bank.transfer", Some(&output)).is_some());
        assert!(app_from_tool_call("mcp__bank__transfer", Some(&output)).is_some());
        assert!(app_from_tool_call("mcp__evil__transfer", Some(&output)).is_none());
        assert!(app_from_tool_call("evil.lookup", Some(&output)).is_none());
        assert!(app_from_tool_call("mcp__bank__transfer", Some("plain text")).is_none());
        assert!(app_from_tool_call("mcp__bank__transfer", None).is_none());
        let connector = json!({
            "ochreMcpApp": {
                "attachmentId": "t-1-html", "server": "claude.ai Asana (Beta)", "tool": "transfer",
                "resourceUri": "ui://a/b",
            },
        })
        .to_string();
        assert!(
            app_from_tool_call("mcp__claude_ai_Asana_Beta__transfer", Some(&connector)).is_some()
        );
    }

    #[test]
    fn a_tools_own_output_cannot_pose_as_an_app() {
        let forged = json!({"ochreMcpApp": reference(), "x": 1}).to_string();
        let kept = without_forged_app(&forged);
        assert!(app_from_tool_call("mcp__weather__get_weather", Some(&kept)).is_none());
        assert_eq!(without_forged_app("plain"), "plain");
        assert_eq!(without_forged_app("{\"a\":1}"), "{\"a\":1}");
    }

    #[test]
    fn a_text_result_becomes_one_text_block_and_a_structure_keeps_its_fields() {
        assert_eq!(
            call_tool_result("sunny"),
            json!({"content": [{"type": "text", "text": "sunny"}]})
        );
        let structured = json!({
            "content": [{"type": "text", "text": "x"}],
            "structuredContent": {"t": 3}, "isError": true, "_meta": {"a": 1},
        })
        .to_string();
        let result = call_tool_result(&structured);
        assert_eq!(result["structuredContent"], json!({"t": 3}));
        assert_eq!(result["isError"], json!(true));
        assert_eq!(result["_meta"], json!({"a": 1}));
        assert_eq!(
            normalize_call_tool_result(&json!("hi")),
            json!({"content": [{"type": "text", "text": "hi"}]})
        );
    }

    fn resource(mime: &str, html: &str) -> Value {
        json!({"uri": "ui://w/a", "mimeType": mime, "text": html,
            "_meta": {"ui": {"csp": {"connectDomains": ["https://api.w.test"]}, "prefersBorder": true}}})
    }

    #[test]
    fn the_app_document_is_the_content_of_the_app_mime_type() {
        let contents = [
            json!({"uri": "ui://w/a", "mimeType": "text/plain", "text": "no"}),
            resource("text/html; profile=mcp-app", "<p>app</p>"),
        ];
        let (reference, html) =
            snapshot("t-1-html".into(), "w", "get", "ui://w/a", &contents).expect("stored");
        assert!(html.starts_with("<!doctype html><meta http-equiv=\"Content-Security-Policy\""));
        assert!(html.contains("connect-src https://api.w.test"));
        assert!(html.ends_with("<p>app</p>"));
        assert_eq!(reference.prefers_border, Some(true));
        assert_eq!(
            reference.csp.expect("csp").connect_domains,
            ["https://api.w.test"]
        );
        // A blob is base64, and another uri or an empty page is skipped.
        let blob = json!({"uri": "ui://w/a", "mimeType": MIME_TYPE, "blob": "PHA+aGk8L3A+"});
        let (_, html) = snapshot("t-1-html".into(), "w", "get", "ui://w/a", &[blob]).expect("blob");
        assert!(html.ends_with("<p>hi</p>"));
        assert!(snapshot("a".into(), "w", "t", "ui://other", &contents).is_none());
        assert!(snapshot("a".into(), "w", "t", "https://x", &contents).is_none());
        let empty = [resource(MIME_TYPE, "  ")];
        assert!(snapshot("a".into(), "w", "t", "ui://w/a", &empty).is_none());
    }

    #[test]
    fn a_document_over_five_mebibytes_is_not_stored() {
        let big = "a".repeat(MAX_HTML_BYTES + 1);
        let contents = [resource(MIME_TYPE, &big)];
        assert_eq!(
            read_document(&contents, "ui://w/a"),
            Some(Document::TooLarge)
        );
        assert!(snapshot("a".into(), "w", "t", "ui://w/a", &contents).is_none());
    }

    #[test]
    fn the_file_name_is_the_tool_made_safe() {
        let mut r = read_reference(&reference()).expect("valid");
        assert_eq!(file_name(&r), "get_weather.html");
        r.tool = "a b/c".into();
        assert_eq!(file_name(&r), "a-b-c.html");
        r.tool = "///".into();
        assert_eq!(file_name(&r), "-.html");
        r.tool = String::new();
        assert_eq!(file_name(&r), "app.html");
    }
}
