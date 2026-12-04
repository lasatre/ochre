//! T3's agent browser tools (`preview_*`, `apps/server/src/mcp/toolkits/preview` and
//! `previewControls`) over Ochre's preview tabs. Names, schemas and descriptions are T3's, with
//! its own tool names swapped for Ochre's (`t3_preview_close` is `preview_close`).

use base64::Engine;
use ochre_core::ThreadId;
use ochre_engine::Ochre;
use ochre_engine::automation::snapshot::{MAX_IDENTIFIER, bound_snapshot, cut_text};
use ochre_engine::automation::{AutomationError, Op, Request};
use serde_json::{Map, Value, json};

use crate::tools::ToolError;

pub const NAMES: [&str; 14] = [
    "preview_dialog",
    "preview_status",
    "preview_open",
    "preview_navigate",
    "preview_resize",
    "preview_set_appearance",
    "preview_snapshot",
    "preview_act",
    "preview_evaluate",
    "preview_wait_for",
    "preview_recording_start",
    "preview_recording_stop",
    "preview_list",
    "preview_close",
];

/// Tools that read; the rest need the calling thread's own turn to be running.
const READS: [&str; 4] = [
    "preview_status",
    "preview_snapshot",
    "preview_wait_for",
    "preview_list",
];

const URL_GUIDANCE: &str = "Absolute http(s) URL, or a bare host (https; http for loopback).";

fn tab_id() -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": 128 })
}

fn timeout_ms() -> Value {
    json!({ "type": "integer", "exclusiveMinimum": 0, "maximum": 60000, "description": "Default 15000." })
}

fn locator() -> Value {
    json!({ "type": "string", "minLength": 1 })
}

fn annotations(title: &str, read_only: bool, destructive: bool, idempotent: bool) -> Value {
    let mut a = json!({
        "title": title,
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "openWorldHint": true,
    });
    if idempotent {
        a["idempotentHint"] = json!(true);
    }
    a
}

fn def(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    annotations: Value,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": annotations,
    })
}

fn environment_port() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": { "const": "environment-port" },
            "port": { "type": "integer", "exclusiveMinimum": 0, "exclusiveMaximum": 65536, "description": "Dev-server port here." },
            "protocol": { "type": "string", "enum": ["http", "https"], "description": "Default http." },
            "path": { "type": "string", "description": "Path, query, and fragment, such as /settings?tab=account." },
        },
        "required": ["kind", "port"],
    })
}

pub fn definitions() -> Vec<Value> {
    let presets: Vec<&str> = ochre_engine::preview::VIEWPORT_PRESETS
        .iter()
        .map(|p| p.id)
        .collect();
    vec![
        def(
            "preview_dialog",
            "Answer `preview_status` dialogs with `promptText` for prompts. HTTP sign-in is user-only. Dismiss it with its `authChallengeId`.",
            json!({
                "tabId": tab_id(),
                "accept": { "type": "boolean" },
                "promptText": { "type": "string" },
                "authChallengeId": { "type": "string" },
            }),
            &["accept"],
            annotations("Resolve browser dialog", false, true, false),
        ),
        def(
            "preview_status",
            "Report tab state: owner, dialog, URL, title, loading and viewport. No tab (`tabId:null`): try `preview_open`. `tabs`: thread tabs; `profiles`: logins. Read any tab; act on yours or unclaimed tabs without human control.",
            json!({ "tabId": tab_id() }),
            &[],
            annotations("Get preview status", true, false, true),
        ),
        def(
            "preview_open",
            "Open a preview tab in this thread and show it. For a dev server, pass `target` instead of `url`. `open=false` keeps it in the background. Reuses your current tab unless `tabId` or `reuseExistingTab=false` says otherwise. Parallel subagents in one session must each use `reuseExistingTab=false`, then their own returned `tabId`.",
            json!({
                "tabId": tab_id(),
                "url": { "type": "string", "minLength": 1, "maxLength": 2048, "description": format!("First page URL. {URL_GUIDANCE} Omit to open a blank tab.") },
                "open": { "type": "boolean", "description": "Show the preview to the user. Default true. False for background only." },
                "show": { "type": "boolean", "description": "Old alias for `open`." },
                "reuseExistingTab": { "type": "boolean", "description": "Reuse `tabId`, or your current tab. Default true. False makes a new tab." },
                "profileId": { "type": "string", "minLength": 1, "maxLength": 64, "description": "Profile id or name from preview_status, for a new tab. Default: the user's. A tab keeps its profile." },
                "target": environment_port(),
            }),
            &[],
            annotations("Open browser preview", false, false, false),
        ),
        def(
            "preview_navigate",
            "Navigate the chosen tab. Pass `url` for a website, or `target:{kind:'environment-port',port}` for a dev server. Exactly one of `url` and `target`.",
            json!({
                "tabId": tab_id(),
                "url": { "type": "string", "minLength": 1, "maxLength": 2048, "description": format!("Website URL. {URL_GUIDANCE} For public pages.") },
                "target": { "anyOf": [
                    { "type": "object", "properties": { "kind": { "const": "url" }, "url": { "type": "string", "minLength": 1, "maxLength": 2048, "description": format!("Website URL. {URL_GUIDANCE}") } }, "required": ["kind", "url"] },
                    environment_port(),
                ] },
                "readiness": { "type": "string", "enum": ["load", "domContentLoaded", "none"], "description": "Default 'load'. 'none': return at once." },
                "timeoutMs": timeout_ms(),
            }),
            &[],
            annotations("Navigate browser preview", false, false, false),
        ),
        def(
            "preview_resize",
            "Resize the chosen tab: {mode:'fill'}, {mode:'freeform',width,height}, or {mode:'preset',preset,orientation}. Changes CSS size only, not the user agent.",
            json!({
                "tabId": tab_id(),
                "mode": { "type": "string", "enum": ["fill", "freeform", "preset"] },
                "preset": { "type": "string", "enum": presets },
                "width": { "type": "integer", "minimum": 240, "maximum": 3840 },
                "height": { "type": "integer", "minimum": 240, "maximum": 3840 },
                "orientation": { "type": "string", "enum": ["portrait", "landscape"] },
                "timeoutMs": timeout_ms(),
            }),
            &["mode"],
            annotations("Resize browser viewport", false, false, true),
        ),
        def(
            "preview_set_appearance",
            "Set `prefers-color-scheme` for the chosen tab: 'dark', 'light', or 'system' to clear the override.",
            json!({
                "tabId": tab_id(),
                "colorScheme": { "type": "string", "enum": ["system", "light", "dark"] },
            }),
            &["colorScheme"],
            annotations("Set preview appearance", false, false, true),
        ),
        def(
            "preview_snapshot",
            "Use it only when the current request asks for browser work, including checking an edit in the browser. Never use it unasked to verify your own edit, or to repeat a snapshot from an earlier turn. Works on a tab the user is driving. Returns page state, elements, diagnostics, and screenshot size. Target one element with `locator='aria-ref=<ref>'` from `accessibilityTree`, even in frames. Refs die on navigation, a new snapshot, or handoff. Text caps near 20 KB; on your own or an unclaimed tab, `preview_evaluate` reads more. To show a screenshot when asked: `save=true`, then embed ![alt](screenshotPath).",
            json!({
                "tabId": tab_id(),
                "includeImage": { "type": "boolean", "description": "Default false. True only to see the page." },
                "save": { "type": "boolean", "description": "Write PNG, return `screenshotPath`." },
            }),
            &[],
            annotations("Inspect browser page", false, false, false),
        ),
        def(
            "preview_act",
            "Act on the chosen tab. Target with `locator='aria-ref=<ref>'` from `preview_snapshot`; `x` and `y` go together. `timeoutMs` defaults to 15000. click: `button`, `clickCount` 1 to 3. type: literal `text`, `clear=true` replaces it. hover: shows menus or tooltips. select: `values` in one native <select>, by value or label; for a custom dropdown, click it open, then click the option. drag: `source` onto `target`. upload: absolute `paths` answer the file picker `preview_status` reports, [] cancels it, or a `locator` sets an <input type=file>. press: one `key`, such as 'Enter', with `modifiers`, to the focused element; click a field first to focus it. scroll: the tab, or one container with a locator; positive `deltaY` scrolls down, positive `deltaX` right.",
            json!({
                "action": { "type": "string", "enum": ["click", "type", "hover", "select", "drag", "upload", "press", "scroll"] },
                "tabId": tab_id(),
                "locator": locator(),
                "selector": locator(),
                "x": { "type": "number" },
                "y": { "type": "number" },
                "button": { "type": "string", "enum": ["left", "right", "middle"] },
                "clickCount": { "type": "integer" },
                "text": { "type": "string" },
                "clear": { "type": "boolean" },
                "values": { "type": "array", "items": { "type": "string" } },
                "source": locator(),
                "target": locator(),
                "paths": { "type": "array", "items": { "type": "string" } },
                "key": { "type": "string" },
                "modifiers": { "type": "array", "items": { "type": "string", "enum": ["Alt", "Control", "Meta", "Shift"] } },
                "deltaX": { "type": "number" },
                "deltaY": { "type": "number" },
                "timeoutMs": { "type": "integer" },
            }),
            &["action"],
            annotations("Act in preview page", false, true, false),
        ),
        def(
            "preview_evaluate",
            "Run JavaScript in the page. It can change page state. Returns `{value}`, up to 64 KB. Needs your tab, or an unclaimed one. To read a tab the user drives, use `preview_snapshot`. Page tools write only on user request.",
            json!({
                "tabId": tab_id(),
                "expression": { "type": "string", "minLength": 1, "maxLength": 64000 },
                "awaitPromise": { "type": "boolean", "description": "Default true." },
            }),
            &["expression"],
            annotations("Evaluate JavaScript in preview", false, true, false),
        ),
        def(
            "preview_wait_for",
            "Wait until all given locator, selector, text, and URL conditions match in the chosen tab.",
            json!({
                "tabId": tab_id(),
                "selector": locator(),
                "locator": locator(),
                "text": { "type": "string", "minLength": 1, "description": "Case counts." },
                "urlIncludes": { "type": "string", "minLength": 1 },
                "timeoutMs": timeout_ms(),
            }),
            &[],
            annotations("Wait for preview page condition", true, false, true),
        ),
        def(
            "preview_recording_start",
            "Start recording the chosen tab.",
            json!({ "tabId": tab_id() }),
            &[],
            annotations("Start browser recording", false, false, false),
        ),
        def(
            "preview_recording_stop",
            "Stop recording the chosen tab. Returns a local path to the recording file (max 50 MiB).",
            json!({ "tabId": tab_id() }),
            &[],
            annotations("Stop browser recording", false, false, false),
        ),
        def(
            "preview_list",
            "List this thread's preview tabs.",
            json!({
                "cursor": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 },
            }),
            &[],
            json!({ "readOnlyHint": true, "destructiveHint": false }),
        ),
        def(
            "preview_close",
            "Close one preview tab this thread owns. Use it on a tab you opened for your own check when you finish.",
            json!({ "tabId": tab_id() }),
            &["tabId"],
            json!({ "destructiveHint": true }),
        ),
    ]
}

/// Names this run of Ochre, so a client can tell a restart from a revision reset.
fn server_epoch() -> &'static str {
    static EPOCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    EPOCH.get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError(message.into())
}

/// T3 rejects top-level arguments the advertised schema does not list, naming them.
fn advertised_only(name: &str, args: &Value) -> Result<(), ToolError> {
    let Some(map) = args.as_object() else {
        return Ok(());
    };
    let def = definitions().into_iter().find(|d| d["name"] == name);
    let accepted: Vec<String> = def
        .as_ref()
        .and_then(|d| d["inputSchema"]["properties"].as_object())
        .map(|p| p.keys().cloned().collect())
        .unwrap_or_default();
    let unknown: Vec<&String> = map.keys().filter(|k| !accepted.contains(k)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = unknown
        .iter()
        .take(5)
        .map(|k| serde_json::to_string(&cut_text(k, 64)).unwrap_or_default())
        .collect();
    let more = if unknown.len() > named.len() {
        format!(" and {} more", unknown.len() - named.len())
    } else {
        String::new()
    };
    Err(invalid(format!(
        "Unknown argument{} {}{more}. Accepted arguments: {}.",
        if unknown.len() == 1 { "" } else { "s" },
        named.join(", "),
        if accepted.is_empty() {
            "none".to_owned()
        } else {
            accepted.join(", ")
        },
    )))
}

fn timeout_of(args: &Value) -> Result<Option<u64>, ToolError> {
    match args.get("timeoutMs").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => match v.as_u64() {
            Some(ms) if (1..=60_000).contains(&ms) => Ok(Some(ms)),
            _ => Err(invalid("timeoutMs must be an integer from 1 to 60000.")),
        },
    }
}

fn pointer_target(a: &Value) -> Result<(), ToolError> {
    let selectors = usize::from(a["selector"].is_string()) + usize::from(a["locator"].is_string());
    let (x, y) = (a["x"].is_number(), a["y"].is_number());
    if x != y {
        return Err(invalid("Coordinates require both x and y."));
    }
    if selectors + usize::from(x && y) != 1 {
        return Err(invalid("Provide exactly one target."));
    }
    Ok(())
}

fn at_most_one_selector(a: &Value) -> Result<(), ToolError> {
    if a["selector"].is_string() && a["locator"].is_string() {
        return Err(invalid("Provide at most one of selector or locator."));
    }
    Ok(())
}

/// T3's strict input of each `preview_act` action: the checks its schemas make.
pub fn decode_act(action: &str, a: &Value) -> Result<Value, ToolError> {
    let need = |key: &str| -> Result<(), ToolError> {
        if a[key].is_null() {
            Err(invalid(format!("`{key}` is required for {action}.")))
        } else {
            Ok(())
        }
    };
    match action {
        "click" | "hover" => {
            pointer_target(a)?;
            if action == "click" {
                if let Some(button) = a["button"].as_str()
                    && !["left", "right", "middle"].contains(&button)
                {
                    return Err(invalid("button must be left, right or middle."));
                }
                if let Some(count) = a.get("clickCount").filter(|v| !v.is_null())
                    && !count.as_i64().is_some_and(|c| (1..=3).contains(&c))
                {
                    return Err(invalid("clickCount must be an integer from 1 to 3."));
                }
            }
        }
        "type" => {
            need("text")?;
            if !a["text"].is_string() {
                return Err(invalid("`text` must be a string."));
            }
            at_most_one_selector(a)?;
        }
        "select" => {
            need("values")?;
            let values = a["values"].as_array();
            if values.is_none_or(|v| v.len() > 100 || v.iter().any(|x| !x.is_string())) {
                return Err(invalid("`values` must be up to 100 strings."));
            }
            if usize::from(a["selector"].is_string()) + usize::from(a["locator"].is_string()) != 1 {
                return Err(invalid("Provide exactly one of selector or locator."));
            }
        }
        "drag" => {
            need("source")?;
            need("target")?;
        }
        "upload" => {
            need("paths")?;
            let paths = a["paths"].as_array();
            if paths.is_none_or(|p| {
                p.len() > 20 || p.iter().any(|x| x.as_str().is_none_or(str::is_empty))
            }) {
                return Err(invalid("`paths` must be up to 20 non-empty strings."));
            }
            at_most_one_selector(a)?;
        }
        "press" => {
            need("key")?;
            if a["key"]
                .as_str()
                .is_none_or(|k| k.trim().is_empty() || k.trim() != k)
            {
                return Err(invalid("`key` must be a non-empty trimmed string."));
            }
            if let Some(mods) = a["modifiers"].as_array()
                && mods.iter().any(|m| {
                    !m.as_str()
                        .is_some_and(|m| ["Alt", "Control", "Meta", "Shift"].contains(&m))
                })
            {
                return Err(invalid("modifiers must be Alt, Control, Meta or Shift."));
            }
        }
        "scroll" => {
            at_most_one_selector(a)?;
            if !a["deltaX"].is_number() && !a["deltaY"].is_number() {
                return Err(invalid("Provide deltaX or deltaY."));
            }
        }
        other => return Err(invalid(format!("Unknown action \"{other}\"."))),
    }
    Ok(a.clone())
}

fn op_of(action: &str) -> Op {
    match action {
        "click" => Op::Click,
        "type" => Op::Type,
        "hover" => Op::Hover,
        "select" => Op::Select,
        "drag" => Op::Drag,
        "upload" => Op::Upload,
        "press" => Op::Press,
        _ => Op::Scroll,
    }
}

fn failure(error: AutomationError) -> ToolError {
    ToolError(error.message)
}

fn strip(args: &Value, keys: &[&str]) -> Value {
    let mut map: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
    for key in keys {
        map.remove(*key);
    }
    map.retain(|_, v| !v.is_null());
    Value::Object(map)
}

async fn invoke(ochre: &Ochre, me: &ThreadId, op: Op, args: &Value) -> Result<Value, ToolError> {
    let tab = args["tabId"].as_str().map(str::to_owned);
    let mut request = Request::new(me.clone(), op, strip(args, &["tabId"]));
    request.tab_id = tab;
    request.timeout_ms = timeout_of(args)?;
    ochre.preview_automation(request).await.map_err(failure)
}

fn save_screenshot(ochre: &Ochre, page_url: &str, png: &[u8]) -> Result<String, ToolError> {
    let dir = ochre.browser_artifacts_dir();
    let path = dir.join(format!(
        "{}.png",
        ochre_engine::recording::screenshot_id(page_url)
    ));
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&path, png))
        .map_err(|_| {
            ToolError(format!(
                "Could not save preview screenshot to {}.",
                path.display()
            ))
        })?;
    Ok(path.display().to_string())
}

/// The snapshot as T3's MCP layer hands it over: bounded JSON text, an image only when asked,
/// a saved PNG's path.
fn snapshot_result(
    ochre: &Ochre,
    snapshot: Value,
    include_image: bool,
    save: bool,
) -> Result<Value, ToolError> {
    let mut page = snapshot.clone();
    let screenshot = page
        .as_object_mut()
        .and_then(|m| m.remove("screenshot"))
        .unwrap_or_default();
    let full = page
        .as_object_mut()
        .and_then(|m| m.remove("fullScreenshot"));
    let needs_pixels = save || include_image;
    let decode = |data: &str| base64::engine::general_purpose::STANDARD.decode(data).ok();
    if needs_pixels && screenshot["data"].as_str().is_none() {
        return Err(invalid(
            "Preview snapshot did not contain requested PNG pixels.",
        ));
    }
    let png = needs_pixels
        .then(|| screenshot["data"].as_str().and_then(decode))
        .flatten();
    let url = page["url"].as_str().unwrap_or_default().to_owned();
    let screenshot_path = if save {
        let bytes = full
            .as_ref()
            .and_then(|f| f["data"].as_str())
            .and_then(decode)
            .or_else(|| png.clone())
            .unwrap_or_default();
        Some(save_screenshot(ochre, &url, &bytes)?)
    } else {
        None
    };
    if let Some(path) = &screenshot_path
        && !include_image
    {
        let saved = json!({ "url": cut_text(&url, MAX_IDENTIFIER), "screenshotPath": path });
        return Ok(with_content(
            saved.clone(),
            vec![json!({"type": "text", "text": saved.to_string()})],
        ));
    }
    page["screenshot"] = json!({
        "mimeType": "image/png",
        "width": screenshot["width"],
        "height": screenshot["height"],
    });
    if let Some(path) = &screenshot_path {
        page["screenshotPath"] = json!(path);
    }
    let (mut value, text, omitted) = bound_snapshot(&page);
    if !omitted.is_empty() {
        value["omitted"] = json!(omitted);
    }
    let mut content = vec![
        json!({"type": "text", "text": json!({"url": cut_text(&url, MAX_IDENTIFIER)}).to_string()}),
        json!({"type": "text", "text": text}),
    ];
    if !omitted.is_empty() {
        content.push(json!({"type": "text", "text": format!("Snapshot text was bounded. Omitted: {}.", omitted.join("; "))}));
    }
    if include_image && let Some(png) = png {
        content.push(json!({
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(png),
            "mimeType": "image/png",
        }));
    }
    Ok(with_content(value, content))
}

/// A result that carries its own MCP content blocks (the server lifts `_content` out).
fn with_content(mut value: Value, content: Vec<Value>) -> Value {
    value["_content"] = Value::Array(content);
    value
}

/// T3's `toolIcon` on the result of a call that works the page: the page's address, which the
/// work log shows as the page's icon. It is added to every result but those of `preview_status`,
/// `preview_open`, `preview_navigate` and `preview_snapshot`.
async fn with_tool_icon(
    ochre: &Ochre,
    me: &ThreadId,
    mut result: Value,
    tab: Option<&str>,
) -> Value {
    let tab = tab
        .map(str::to_owned)
        .or_else(|| result["tabId"].as_str().map(str::to_owned));
    let mut request = Request::new(me.clone(), Op::Status, json!({}));
    request.tab_id = tab;
    request.timeout_ms = Some(500);
    request.update_current = false;
    let page = ochre.preview_automation(request).await.ok();
    if let Some(url) = page.as_ref().and_then(|p| p["url"].as_str())
        && url.len() <= 4096
        && (url.starts_with("http://") || url.starts_with("https://"))
        && let Some(map) = result.as_object_mut()
    {
        map.insert(
            "toolIcon".to_owned(),
            json!({"_tag": "website", "pageUrl": url}),
        );
    }
    result
}

/// Calls one preview tool for the agent of thread `me`.
pub async fn call(
    ochre: &Ochre,
    name: &str,
    args: &Value,
    me: &ThreadId,
) -> Result<Value, ToolError> {
    let result = call_tool(ochre, name, args, me).await?;
    let icon = matches!(
        name,
        "preview_dialog"
            | "preview_resize"
            | "preview_set_appearance"
            | "preview_act"
            | "preview_evaluate"
            | "preview_wait_for"
            | "preview_recording_start"
            | "preview_recording_stop"
    );
    if icon {
        return Ok(with_tool_icon(ochre, me, result, args["tabId"].as_str()).await);
    }
    Ok(result)
}

async fn call_tool(
    ochre: &Ochre,
    name: &str,
    args: &Value,
    me: &ThreadId,
) -> Result<Value, ToolError> {
    advertised_only(name, args)?;
    match name {
        "preview_status" => invoke(ochre, me, Op::Status, args).await,
        "preview_dialog" => {
            if !args["accept"].is_boolean() {
                return Err(invalid("`accept` is required."));
            }
            invoke(ochre, me, Op::Dialog, args).await
        }
        "preview_open" => {
            if args["tabId"].is_string() && args["reuseExistingTab"] == false {
                return Err(invalid(
                    "tabId cannot be combined with reuseExistingTab=false.",
                ));
            }
            let target = args.get("target").filter(|t| !t.is_null()).cloned();
            let mut open = strip(args, &["target"]);
            if let Some(show) = args["open"].as_bool().or(args["show"].as_bool()) {
                open["open"] = json!(show);
                open["show"] = json!(show);
            }
            if open["reuseExistingTab"].is_null() {
                open["reuseExistingTab"] = json!(true);
            }
            if target.is_some() {
                // Models pass a dev server as both `url` and `target`; the target knows the environment.
                open.as_object_mut().map(|m| m.remove("url"));
            }
            let opened = invoke(ochre, me, Op::Open, &open).await?;
            let (Some(target), Some(tab)) = (target, opened["tabId"].as_str()) else {
                return Ok(opened);
            };
            let nav = json!({ "target": target, "tabId": tab });
            invoke(ochre, me, Op::Navigate, &nav).await
        }
        "preview_navigate" => {
            let (url, target) = (
                args["url"].is_string(),
                args.get("target").is_some_and(|t| !t.is_null()),
            );
            if usize::from(url) + usize::from(target) != 1 {
                return Err(invalid("Provide exactly one of url or target."));
            }
            if let Some(r) = args["readiness"].as_str()
                && !["load", "domContentLoaded", "none"].contains(&r)
            {
                return Err(invalid("readiness must be load, domContentLoaded or none."));
            }
            invoke(ochre, me, Op::Navigate, args).await
        }
        "preview_resize" => {
            ochre_engine::automation::resolve_viewport(args).map_err(failure)?;
            invoke(ochre, me, Op::Resize, args).await
        }
        "preview_set_appearance" => {
            if !matches!(
                args["colorScheme"].as_str(),
                Some("system" | "light" | "dark")
            ) {
                return Err(invalid("colorScheme must be system, light or dark."));
            }
            invoke(ochre, me, Op::SetColorScheme, args).await
        }
        "preview_snapshot" => {
            let include_image = args["includeImage"] == true;
            let save = args["save"] == true;
            let mut input = strip(args, &["includeImage", "save"]);
            if save {
                input["fullScreenshot"] = json!(true);
            }
            if !include_image && !save {
                input["pixelsRequired"] = json!(false);
            }
            let snapshot = invoke(ochre, me, Op::Snapshot, &input).await?;
            snapshot_result(ochre, snapshot, include_image, save)
        }
        "preview_act" => {
            let action = args["action"].as_str().unwrap_or_default().to_owned();
            let decoded = decode_act(&action, args)?;
            invoke(ochre, me, op_of(&action), &strip(&decoded, &["action"])).await
        }
        "preview_evaluate" => {
            let expression = args["expression"].as_str().unwrap_or_default();
            if expression.trim().is_empty()
                || expression.trim() != expression
                || expression.chars().count() > 64_000
            {
                return Err(invalid(
                    "`expression` must be a trimmed string of 1 to 64000 characters.",
                ));
            }
            let value = invoke(ochre, me, Op::Evaluate, args).await?;
            Ok(json!({ "value": value }))
        }
        "preview_wait_for" => {
            if args["selector"].is_string() && args["locator"].is_string() {
                return Err(invalid("Provide at most one of selector or locator."));
            }
            if !["selector", "locator", "text", "urlIncludes"]
                .iter()
                .any(|k| args[*k].is_string())
            {
                return Err(invalid("Provide at least one wait condition."));
            }
            invoke(ochre, me, Op::WaitFor, args).await
        }
        "preview_recording_start" => {
            let mut started = invoke(ochre, me, Op::RecordingStart, args).await?;
            started["maxSizeBytes"] = json!(ochre_engine::recording::MAX_AGENT_BYTES);
            Ok(started)
        }
        "preview_recording_stop" => invoke(ochre, me, Op::RecordingStop, args).await,
        "preview_list" => {
            if !ochre.agent_browser_access(me) {
                return Err(failure(AutomationError::unavailable()));
            }
            let (all, revision) = ochre.preview_automation_list(me);
            let start = args["cursor"].as_u64().unwrap_or(0) as usize;
            let limit = args["limit"].as_u64().map_or(20, |l| l.clamp(1, 50)) as usize;
            let end = (start + limit).min(all.len());
            Ok(json!({
                "sessions": all.get(start..end).unwrap_or_default(),
                "serverEpoch": server_epoch(),
                "revision": revision,
                "nextCursor": if end < all.len() { json!(end) } else { Value::Null },
            }))
        }
        "preview_close" => {
            if !ochre.agent_browser_access(me) {
                return Err(failure(AutomationError::unavailable()));
            }
            let tab = args["tabId"].as_str().unwrap_or_default().to_owned();
            if tab.is_empty() {
                return Err(invalid("`tabId` is required."));
            }
            // Close goes through the automation so ownership and human control are respected.
            let mut request = Request::new(me.clone(), Op::Close, json!({}));
            request.tab_id = Some(tab);
            ochre.preview_automation(request).await.map_err(failure)
        }
        other => Err(ToolError(format!("unknown tool {other}"))),
    }
}

/// Whether the call needs the calling thread's own turn to be running (T3's `actsAsCaller`).
pub fn writes(name: &str) -> bool {
    !READS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn description(name: &str) -> String {
        definitions()
            .into_iter()
            .find(|d| d["name"] == name)
            .and_then(|d| d["description"].as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// T3's text from `toolkits/preview/tools.ts` and `previewControls/tools.ts`. The only
    /// changes Ochre makes are named in the replacements: `t3_preview_close` is `preview_close`,
    /// features Ochre has no counterpart for (the server-runtime split, `html_render`)
    /// are dropped.
    #[test]
    fn descriptions_are_t3s_with_ochres_names() {
        let t3 = |text: &str| text.to_owned();
        assert_eq!(
            description("preview_status"),
            t3(
                "Report tab state: owner, dialog, URL, title, loading and viewport. No tab (`tabId:null`): try `preview_open`. `tabs`: thread tabs; `profiles`: logins. Read any tab; act on yours or unclaimed tabs without human control."
            )
        );
        assert_eq!(
            description("preview_open"),
            "Open a preview tab in this thread and show it. For a dev server, pass `target` instead of `url`. `open=false` keeps it in the background. Reuses your current tab unless `tabId` or `reuseExistingTab=false` says otherwise. Parallel subagents in one session must each use `reuseExistingTab=false`, then their own returned `tabId`."
        );
        assert_eq!(
            description("preview_dialog"),
            "Answer `preview_status` dialogs with `promptText` for prompts. HTTP sign-in is user-only. Dismiss it with its `authChallengeId`."
        );
        assert_eq!(
            description("preview_navigate"),
            "Navigate the chosen tab. Pass `url` for a website, or `target:{kind:'environment-port',port}` for a dev server. Exactly one of `url` and `target`."
        );
        assert_eq!(
            description("preview_resize"),
            "Resize the chosen tab: {mode:'fill'}, {mode:'freeform',width,height}, or {mode:'preset',preset,orientation}. Changes CSS size only, not the user agent."
        );
        assert_eq!(
            description("preview_set_appearance"),
            "Set `prefers-color-scheme` for the chosen tab: 'dark', 'light', or 'system' to clear the override."
        );
        assert_eq!(
            description("preview_snapshot"),
            "Use it only when the current request asks for browser work, including checking an edit in the browser. Never use it unasked to verify your own edit, or to repeat a snapshot from an earlier turn. Works on a tab the user is driving. Returns page state, elements, diagnostics, and screenshot size. Target one element with `locator='aria-ref=<ref>'` from `accessibilityTree`, even in frames. Refs die on navigation, a new snapshot, or handoff. Text caps near 20 KB; on your own or an unclaimed tab, `preview_evaluate` reads more. To show a screenshot when asked: `save=true`, then embed ![alt](screenshotPath)."
        );
        assert_eq!(
            description("preview_act"),
            "Act on the chosen tab. Target with `locator='aria-ref=<ref>'` from `preview_snapshot`; `x` and `y` go together. `timeoutMs` defaults to 15000. click: `button`, `clickCount` 1 to 3. type: literal `text`, `clear=true` replaces it. hover: shows menus or tooltips. select: `values` in one native <select>, by value or label; for a custom dropdown, click it open, then click the option. drag: `source` onto `target`. upload: absolute `paths` answer the file picker `preview_status` reports, [] cancels it, or a `locator` sets an <input type=file>. press: one `key`, such as 'Enter', with `modifiers`, to the focused element; click a field first to focus it. scroll: the tab, or one container with a locator; positive `deltaY` scrolls down, positive `deltaX` right."
        );
        assert_eq!(
            description("preview_evaluate"),
            t3("Run JavaScript in the page. It can change page state. Returns `{value}`, up to 64 KB. Needs your tab, or an unclaimed one. To read a tab the user drives, use `preview_snapshot`. Page tools write only on user request. Show results with `html_render`, never page tools.")
                .replace(" Show results with `html_render`, never page tools.", "")
        );
        assert_eq!(
            description("preview_wait_for"),
            "Wait until all given locator, selector, text, and URL conditions match in the chosen tab."
        );
        assert_eq!(
            description("preview_recording_start"),
            "Start recording the chosen tab."
        );
        assert_eq!(
            description("preview_recording_stop"),
            "Stop recording the chosen tab. Returns a local path to the recording file (max 50 MiB)."
        );
        assert_eq!(
            description("preview_list"),
            t3("List this thread's preview tabs. Only `runtime:'server'` entries can be automated here. Others are in the user's local desktop app. Never pass a non-server `tabId` to a `preview_*` tool. Tell the user that tab is on their local desktop and this environment cannot reach it.")
                .split(" Only ")
                .next()
                .unwrap_or_default()
        );
        assert_eq!(
            description("preview_close"),
            "Close one preview tab this thread owns. Use it on a tab you opened for your own check when you finish."
        );
        assert_eq!(definitions().len(), NAMES.len());
        for (def, name) in definitions().iter().zip(NAMES) {
            assert_eq!(def["name"], name);
        }
    }

    #[test]
    fn the_schemas_carry_t3s_fields() {
        let defs = definitions();
        let act = defs
            .iter()
            .find(|d| d["name"] == "preview_act")
            .expect("act");
        let props = act["inputSchema"]["properties"].as_object().expect("props");
        for key in [
            "action",
            "tabId",
            "locator",
            "selector",
            "x",
            "y",
            "button",
            "clickCount",
            "text",
            "clear",
            "values",
            "source",
            "target",
            "paths",
            "key",
            "modifiers",
            "deltaX",
            "deltaY",
            "timeoutMs",
        ] {
            assert!(props.contains_key(key), "{key}");
        }
        assert_eq!(act["inputSchema"]["required"], json!(["action"]));
        let resize = defs
            .iter()
            .find(|d| d["name"] == "preview_resize")
            .expect("resize");
        assert_eq!(
            resize["inputSchema"]["properties"]["preset"]["enum"]
                .as_array()
                .map(Vec::len),
            Some(17)
        );
    }

    /// T3's `preview_recording_start` and `preview_recording_stop` take only the tab, and are
    /// annotated as non-destructive open-world tools.
    #[test]
    fn the_recording_tools_match_t3s_schemas() {
        for (name, title) in [
            ("preview_recording_start", "Start browser recording"),
            ("preview_recording_stop", "Stop browser recording"),
        ] {
            let def = definitions()
                .into_iter()
                .find(|d| d["name"] == name)
                .expect("defined");
            assert_eq!(
                def["inputSchema"],
                json!({
                    "type": "object",
                    "properties": { "tabId": { "type": "string", "minLength": 1, "maxLength": 128 } },
                    "required": [],
                })
            );
            assert_eq!(
                def["annotations"],
                json!({"title": title, "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true})
            );
            assert!(writes(name));
        }
        let names: Vec<&str> = NAMES.to_vec();
        let at = |n: &str| names.iter().position(|x| *x == n).expect("listed");
        assert_eq!(at("preview_recording_start"), at("preview_wait_for") + 1);
        assert_eq!(at("preview_recording_stop"), at("preview_wait_for") + 2);
    }

    #[test]
    fn act_inputs_are_checked_per_action_with_t3s_messages() {
        let err = |action: &str, a: Value| decode_act(action, &a).expect_err("invalid").0;
        assert_eq!(err("click", json!({})), "Provide exactly one target.");
        assert_eq!(
            err("click", json!({"x": 1})),
            "Coordinates require both x and y."
        );
        assert_eq!(
            err(
                "click",
                json!({"locator": "aria-ref=e1", "x": 1.0, "y": 2.0})
            ),
            "Provide exactly one target."
        );
        assert!(decode_act("click", &json!({"x": 1.0, "y": 2.0, "clickCount": 3})).is_ok());
        assert!(err("click", json!({"x": 1.0, "y": 2.0, "clickCount": 4})).contains("clickCount"));
        assert_eq!(
            err(
                "type",
                json!({"text": "hi", "selector": "a", "locator": "b"})
            ),
            "Provide at most one of selector or locator."
        );
        assert!(err("type", json!({})).contains("`text` is required"));
        assert_eq!(
            err("select", json!({"values": ["a"]})),
            "Provide exactly one of selector or locator."
        );
        assert_eq!(err("scroll", json!({})), "Provide deltaX or deltaY.");
        assert!(decode_act("scroll", &json!({"deltaY": 200})).is_ok());
        assert!(err("press", json!({"key": " Enter"})).contains("trimmed"));
        assert!(err("press", json!({"key": "a", "modifiers": ["Hyper"]})).contains("modifiers"));
        assert!(err("upload", json!({"paths": [""]})).contains("paths"));
        assert!(
            decode_act("upload", &json!({"paths": []})).is_ok(),
            "[] cancels the picker"
        );
        assert!(err("drag", json!({"source": "a"})).contains("`target` is required"));
    }

    #[test]
    fn unknown_arguments_are_named_with_the_accepted_ones() {
        let error =
            advertised_only("preview_status", &json!({"tab": "t1", "x": 1})).expect_err("unknown");
        assert_eq!(
            error.0,
            "Unknown arguments \"tab\", \"x\". Accepted arguments: tabId."
        );
        assert!(advertised_only("preview_status", &json!({"tabId": "t1"})).is_ok());
    }

    #[test]
    fn only_reads_skip_the_live_turn_check() {
        for read in [
            "preview_status",
            "preview_snapshot",
            "preview_wait_for",
            "preview_list",
        ] {
            assert!(!writes(read), "{read}");
        }
        for write in [
            "preview_open",
            "preview_act",
            "preview_evaluate",
            "preview_close",
            "preview_resize",
        ] {
            assert!(writes(write), "{write}");
        }
    }
}
