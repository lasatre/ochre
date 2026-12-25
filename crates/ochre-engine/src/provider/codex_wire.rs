//! What the Codex adapter needs apart from its session: the settings a permission mode maps to
//! (T3's `codexRuntimeModeTurnDefaults`), the per-thread config, MCP elicitation answers
//! (`CodexMcpElicitation.ts`), rate-limit windows (`codexUsageLimits.ts`), the model catalog and
//! the sign-in check, which each run a short `codex app-server` of their own.

use super::SessionConfig;
use crate::models::{AcpCatalog, Choice, ModelOption};
use crate::process::Tie as _;
use crate::tools::McpTransport;
use ochre_core::{PermissionMode, RequestDecision};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

/// T3's `MAX_THREAD_GOAL_OBJECTIVE_CHARS` (`effect-codex-app-server/src/schema.ts`).
pub const MAX_GOAL_OBJECTIVE_CHARS: usize = 4_000;

/// T3's "not authenticated" text (`CodexProvider.ts`).
pub const SIGNED_OUT: &str = "Codex CLI is not authenticated. Run `codex login` and try again.";

/// T3's `CODEX_PROMPT_SUGGESTION_PROMPT`.
pub const SUGGESTION_PROMPT: &str = "Predict the next message the user will send in this conversation. Reply with only that message, written as the user would type it, in under 20 words. Do not use tools. If there is no clear next step, reply with nothing.";

/// What a failed usage limit says on the turn (T3's wording for Claude, with Codex's name).
pub const USAGE_LIMIT_MESSAGE: &str =
    "Codex usage limit reached. Send the message again once the limit resets.";

/// The arguments of every `codex app-server` Ochre starts: T3's `codexAppServerArgs`, with its
/// user's launch arguments after them. `--strict-config` rejects the unload-delay key before
/// Codex 0.154, so it is left out then.
pub fn app_server_args(extra: &[String]) -> Vec<String> {
    let mut args = vec!["app-server".to_owned()];
    if !extra.iter().any(|a| a == "--strict-config") {
        args.extend(["-c".into(), "thread_unload_delay_secs=0".into()]);
    }
    args.extend(extra.iter().cloned());
    args
}

/// The `initialize` request's parameters (T3's `buildCodexInitializeParams` and client
/// capabilities): experimental API on, and MCP apps through the `io.modelcontextprotocol/ui`
/// extension.
/// Whether this Codex keeps a turn's additional context through a compaction: 0.171 and later
/// do, and an older one needs it resent. `user_agent` reads `name/version ...`.
pub fn compaction_keeps_context(user_agent: &str) -> bool {
    version(user_agent).is_none_or(|(major, minor)| major > 0 || minor >= 171)
}

/// Whether this Codex records a user message under the `clientUserMessageId` it was sent with
/// (T3's `supportsRestartSteerReceipts`): 0.166 and later.
pub fn names_messages(user_agent: &str) -> bool {
    version(user_agent).is_some_and(|(major, minor)| major > 0 || minor >= 166)
}

/// Whether `features.async_compaction` can be a table in this Codex: from 0.163, whose first
/// prereleases take only a boolean.
pub fn takes_compaction_threshold(user_agent: &str) -> bool {
    let prerelease = user_agent
        .split('/')
        .nth(1)
        .and_then(|v| v.split_whitespace().next())
        .is_some_and(|v| v.contains('-'));
    version(user_agent)
        .is_some_and(|(major, minor)| major > 0 || minor > 163 || minor == 163 && !prerelease)
}

/// Lets Codex compact beside the turn and swap the result in at a step boundary (T3's Labs
/// "Background compaction"). It starts at 65% of the context window and has to stop the turn for
/// it at 90%; starting at 85% (`late`) compacts about as rarely as the limit and still finishes
/// beside the turn. The feature is under development, so Codex would warn on every thread.
pub fn compact_in_background(config: &mut Value, late: bool) {
    config["features.async_compaction"] = if late {
        json!({ "enabled": true, "model_async_compact_threshold_percent": 85 })
    } else {
        json!(true)
    };
    config["suppress_unstable_features_warning"] = json!(true);
}

fn version(user_agent: &str) -> Option<(u64, u64)> {
    let mut parts = user_agent
        .split('/')
        .nth(1)?
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u64>().unwrap_or(0));
    Some((parts.next()?, parts.next()?))
}

/// Additional context entries as the response items `thread/inject_items` takes (T3's
/// `restoreAdditionalContext`): untrusted entries are quoted user input, the rest developer text.
pub fn context_items(context: &Value) -> Vec<Value> {
    context
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, entry)| {
            let value = entry["value"].as_str().unwrap_or_default();
            if entry["kind"] == "untrusted" {
                json!({ "type": "message", "role": "user", "content": [{
                    "type": "input_text", "text": format!("<external_{key}>{value}</external_{key}>") }] })
            } else {
                json!({ "type": "message", "role": "developer", "content": [{
                    "type": "input_text", "text": format!("<{key}>{value}</{key}>") }] })
            }
        })
        .collect()
}

fn is_currency(c: char) -> bool {
    matches!(c,
        '$' | '\u{a2}'..='\u{a5}' | '\u{58f}' | '\u{60b}' | '\u{9f2}' | '\u{9f3}' | '\u{af1}'
        | '\u{bf9}' | '\u{e3f}' | '\u{17db}' | '\u{20a0}'..='\u{20c0}' | '\u{a838}'
        | '\u{fdfc}' | '\u{fe69}' | '\u{ff04}' | '\u{ffe0}' | '\u{ffe1}' | '\u{ffe5}' | '\u{ffe6}')
}

/// T3's `codexSkillMentionText`: a skill typed with any currency sigil (`EURreview`) is a `$name`
/// to Codex, which parses nothing else. A word starts a mention when it follows whitespace, has a
/// letter and is not an amount such as `5k`.
pub fn skill_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_space = true;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if previous_space && is_currency(c) {
            let name: String = rest[c.len_utf8()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-'))
                .collect();
            let tail = rest[c.len_utf8() + name.len()..].chars().next();
            let named = name
                .chars()
                .next()
                .is_some_and(|f| f.is_ascii_alphanumeric())
                && name.chars().any(|c| c.is_ascii_alphabetic())
                && tail.is_none_or(char::is_whitespace);
            let amount = name.chars().next().is_some_and(|f| f.is_ascii_digit())
                && name
                    .trim_start_matches(|c: char| c.is_ascii_digit() || c == '_')
                    .len()
                    <= 1
                && tail.is_none_or(char::is_whitespace);
            if named && !amount {
                out.push('$');
                out.push_str(&name);
                rest = &rest[c.len_utf8() + name.len()..];
                previous_space = false;
                continue;
            }
        }
        previous_space = c.is_whitespace();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

pub fn initialize_params() -> Value {
    json!({
        "clientInfo": { "name": "Ochre", "title": "Ochre", "version": env!("CARGO_PKG_VERSION") },
        "capabilities": {
            "experimentalApi": true,
            "optOutNotificationMethods": ["turn/diff/updated"],
            "extensions": { "io.modelcontextprotocol/ui": { "mimeTypes": ["text/html;profile=mcp-app"] } },
        },
    })
}

/// T3's `codexRuntimeModeTurnDefaults`: the approval policy and sandbox of a permission mode.
/// Full access is a granular policy, under which Codex still asks before commands it deems
/// dangerous, and which keeps browser and app access prompts reaching the client.
pub fn mode_policy(mode: PermissionMode, extra_roots: &[String]) -> (Value, Value) {
    match mode {
        PermissionMode::Supervised | PermissionMode::Plan => {
            (json!("untrusted"), json!({ "type": "readOnly" }))
        }
        PermissionMode::AcceptEdits => {
            let mut sandbox = json!({ "type": "workspaceWrite" });
            if !extra_roots.is_empty() {
                sandbox["writableRoots"] = json!(extra_roots);
            }
            (json!("on-request"), sandbox)
        }
        PermissionMode::FullAccess => (
            json!({ "granular": {
                "mcp_elicitations": true,
                "request_permissions": false,
                "rules": false,
                "sandbox_approval": false,
                "skill_approval": false,
            } }),
            json!({ "type": "dangerFullAccess" }),
        ),
    }
}

fn mcp_server(transport: &McpTransport) -> Value {
    match transport {
        McpTransport::Stdio { command, args, env } => json!({
            "command": command,
            "args": args,
            "env": env.iter().map(|v| (v.name.clone(), json!(v.value))).collect::<Map<_, _>>(),
        }),
        McpTransport::Http {
            url,
            headers,
            oauth,
        } => {
            let mut v = json!({
                "url": url,
                "http_headers": headers.iter().map(|v| (v.name.clone(), json!(v.value))).collect::<Map<_, _>>(),
            });
            if let Some(o) = oauth {
                v["oauth"] = json!({ "client_id": o.client_id });
                if let Some(secret) = &o.client_secret {
                    v["oauth"]["client_secret"] = json!(secret.value);
                }
            }
            v
        }
    }
}

/// The thread's `config` (T3's `codexThreadRuntimeParams`): the settings Ochre needs of Codex,
/// the thread's id for its shell, and the user's MCP servers and Ochre's own, one key each so
/// servers named in Codex's own config survive.
pub fn thread_config(config: &SessionConfig) -> Value {
    let mut c = Map::new();
    c.insert("tools.update_plan.enabled".into(), json!(true));
    // MCP startup grace in milliseconds: the 1 s default excludes cold npx/uvx servers from the
    // first model request.
    c.insert("mcp_optional_startup_grace_ms".into(), json!(10_000));
    c.insert(
        "features.concurrent_reasoning_summaries".into(),
        json!(true),
    );
    if let Some(effort) = config.model_options.get("reasoningEffort") {
        c.insert("model_reasoning_effort".into(), json!(effort));
    }
    // One app-server serves the thread, so the id goes in the shell's policy, which the port
    // scanner reads.
    c.insert(
        format!(
            "shell_environment_policy.set.{}",
            crate::port_scanner::AGENT_THREAD_ENV
        ),
        json!(config.thread_id.as_str()),
    );
    let tools = &config.tools;
    for (name, transport) in &tools.servers {
        c.insert(format!("mcp_servers.{name}"), mcp_server(transport));
    }
    // A partial entry for a server Codex has no definition of fails the thread, so only the names
    // its config defines are switched off. A dot in one would name another key.
    if !tools.agent_servers_off.is_empty() {
        let defined = crate::agent_mcp::codex_names(&config.env.iter().cloned().collect());
        for name in &tools.agent_servers_off {
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if defined.contains(name)
                && name.chars().all(plain)
                && !c.contains_key(&format!("mcp_servers.{name}"))
            {
                c.insert(format!("mcp_servers.{name}.enabled"), json!(false));
            }
        }
    }
    if let Some(ochre) = &tools.ochre {
        c.insert(
            format!("mcp_servers.{}", crate::thread_mcp::SERVER_NAME),
            json!({
                "url": ochre.url,
                // `request_secret` can wait an hour: keep Codex's tool timeout above that.
                "tool_timeout_sec": 65 * 60,
                "http_headers": { "Authorization": ochre.authorization },
            }),
        );
    }
    if !tools.disabled_skills.is_empty() {
        c.insert(
            "skills".into(),
            json!({ "config": tools.disabled_skills.iter()
                .map(|name| json!({ "name": name, "enabled": false })).collect::<Vec<_>>() }),
        );
    }
    Value::Object(c)
}

/// The text of a command's approval card (T3's `codexCommandApprovalPrompt`).
pub fn command_prompt(p: &Value) -> Option<String> {
    let mut lines = Vec::new();
    if let Some(c) = p["command"].as_str().filter(|c| !c.trim().is_empty()) {
        lines.push(c.to_owned());
    }
    if let Some(c) = p["cwd"].as_str().filter(|c| !c.trim().is_empty()) {
        lines.push(format!("cwd {c}"));
    }
    if let Some(n) = p["networkApprovalContext"].as_object() {
        lines.push(format!(
            "network {} {}",
            n.get("protocol")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            n.get("host").and_then(Value::as_str).unwrap_or_default()
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// What a permissions request asks for, one line each (T3's `codexPermissionsApprovalPrompt`).
pub fn permissions_prompt(permissions: &Value) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut add = |l: String| {
        if !lines.contains(&l) {
            lines.push(l);
        }
    };
    for access in ["read", "write"] {
        for path in permissions["fileSystem"][access]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            add(format!("{access} {path}"));
        }
    }
    for entry in permissions["fileSystem"]["entries"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let path = &entry["path"];
        let label = match path["type"].as_str() {
            Some("path") => path["path"].as_str().unwrap_or_default().to_owned(),
            Some("glob_pattern") => path["pattern"].as_str().unwrap_or_default().to_owned(),
            _ => match path["value"]["kind"].as_str() {
                Some("root") => "/ (entire filesystem)".into(),
                Some("slash_tmp") => "/tmp".into(),
                Some("tmpdir") => "temporary directory".into(),
                Some("minimal") => "minimal system paths".into(),
                Some("project_roots") => [
                    "project roots",
                    path["value"]["subpath"].as_str().unwrap_or_default(),
                ]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("/"),
                _ => "unknown path".into(),
            },
        };
        add(format!(
            "{} {label}",
            entry["access"].as_str().unwrap_or_default()
        ));
    }
    if permissions["network"]["enabled"] == true {
        add("network".into());
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

// ---- MCP elicitation (T3's `CodexMcpElicitation.ts`) ----

fn persistence(value: &str) -> bool {
    let v = value.to_lowercase();
    v.contains("session")
        || ["always", "permanent", "forever", "persistent"]
            .iter()
            .any(|w| v.contains(w))
}

/// `once`, `accept`, `approve` or `allow`, optionally `once only` or `this time`.
fn is_once(value: &str) -> bool {
    let v = value.trim().to_lowercase();
    let mut words = v
        .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
        .filter(|w| !w.is_empty());
    if !matches!(words.next(), Some("once" | "accept" | "approve" | "allow")) {
        return false;
    }
    let rest: Vec<&str> = words.collect();
    matches!(
        rest.as_slice(),
        [] | ["once"] | ["once", "only"] | ["this", "time"]
    )
}

fn field_options(field: &Value) -> Vec<String> {
    if let Some(one_of) = field["oneOf"].as_array() {
        return one_of
            .iter()
            .filter_map(|o| o["const"].as_str().map(str::to_owned))
            .collect();
    }
    field["enum"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn persistence_field(key: &str, field: &Value) -> bool {
    persistence(key)
        || key.eq_ignore_ascii_case("persist")
        || persistence(field["title"].as_str().unwrap_or_default())
        || persistence(field["description"].as_str().unwrap_or_default())
}

/// T3's `toMcpElicitationResponse` for an approval or a refusal. A form is answered with its
/// "once" choice or defaults; one with a required field Ochre cannot fill is cancelled, as is a
/// link (declining it would read as the user's refusal and be saved as a thread-wide denial).
pub fn elicitation_response(params: &Value, decision: &RequestDecision) -> Value {
    let session = matches!(decision, RequestDecision::AllowSession);
    if !session && !matches!(decision, RequestDecision::Allow) {
        return json!({ "action": "decline" });
    }
    if params["mode"] == "url" {
        return json!({ "action": "cancel" });
    }
    let form = params["requestedSchema"]
        .is_object()
        .then_some(&params["requestedSchema"]);
    let mut content = Map::new();
    for (key, field) in form
        .and_then(|f| f["properties"].as_object())
        .into_iter()
        .flatten()
    {
        let chosen = field_options(field).into_iter().find(|o| {
            if session {
                o.to_lowercase().contains("session")
            } else {
                is_once(o) && !persistence(o)
            }
        });
        if let Some(option) = chosen {
            content.insert(key.clone(), json!(option));
        } else if field["type"] == "boolean" && persistence_field(key, field) {
            content.insert(key.clone(), json!(false));
        } else if !field["default"].is_null() {
            content.insert(key.clone(), field["default"].clone());
        }
    }
    if form
        .and_then(|f| f["required"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|k| !content.contains_key(k))
    {
        return json!({ "action": "cancel" });
    }
    let mut out = json!({ "action": "accept" });
    if session {
        out["_meta"] = json!({ "persist": "session" });
    }
    if form.is_some() {
        out["content"] = Value::Object(content);
    }
    out
}

/// Whether an elicitation offers a grant for the session (T3 shows "Always allow this session"
/// only then): its `_meta.persist` or one of its form choices names the session, and the form
/// can be answered that way.
pub fn elicitation_offers_session(params: &Value) -> bool {
    let meta = &params["_meta"]["persist"];
    let in_meta = meta
        .as_str()
        .map(|p| p.to_lowercase().contains("session"))
        .or_else(|| {
            meta.as_array().map(|all| {
                all.iter()
                    .filter_map(Value::as_str)
                    .any(|p| p.to_lowercase().contains("session"))
            })
        })
        .unwrap_or(false);
    let in_form = params["requestedSchema"]["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(_, field)| {
            field_options(field)
                .iter()
                .any(|o| o.to_lowercase().contains("session"))
        });
    (in_meta || in_form)
        && elicitation_response(params, &RequestDecision::AllowSession)["action"] == "accept"
}

/// The app an elicitation asks for, for the card's title (T3's `describeMcpElicitation`).
pub fn elicitation_app(params: &Value) -> String {
    let meta = &params["_meta"];
    [
        &meta["app_name"],
        &meta["appName"],
        &meta["app"],
        &meta["target"]["app"],
        &meta["target"]["name"],
        &meta["tool_params"]["app_name"],
        &meta["tool_params"]["app"],
    ]
    .iter()
    .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
    .map(str::to_owned)
    .or_else(|| {
        params["message"]
            .as_str()?
            .strip_prefix("Allow ChatGPT to use ")?
            .strip_suffix('?')
            .map(str::to_owned)
    })
    .or_else(|| {
        [&meta["connector_name"], &meta["connectorName"]]
            .iter()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
            .map(str::to_owned)
    })
    .or_else(|| params["serverName"].as_str().map(str::to_owned))
    .unwrap_or_default()
}

// ---- rate limits (T3's `codexUsageLimits.ts`) ----

/// Rate-limit notifications are partial: omitted fields keep their earlier values, and
/// model-specific snapshots never replace the main allowance.
pub fn merge_rate_limits(previous: Option<&Value>, update: &Value) -> Option<Value> {
    if let Some(id) = update["limitId"].as_str()
        && id != "codex"
    {
        return previous.cloned();
    }
    let Some(prev) = previous else {
        return Some(update.clone());
    };
    let mut merged = prev.clone();
    if let (Some(m), Some(u)) = (merged.as_object_mut(), update.as_object()) {
        for key in [
            "limitId",
            "planType",
            "rateLimitReachedType",
            "primary",
            "secondary",
            "individualLimit",
        ] {
            if let Some(v) = u.get(key) {
                m.insert(key.into(), v.clone());
            }
        }
    }
    Some(merged)
}

/// The windows of a snapshot (`primary` and `secondary` are positions: without a duration, paid
/// plans have a five-hour and a weekly window and Free and Go a monthly one), as Ochre's limits.
pub fn rate_limit_windows(snapshot: &Value) -> Vec<crate::usage::limits::LimitWindow> {
    use crate::usage::limits::{LimitWindow, WindowKind};
    if let Some(id) = snapshot["limitId"].as_str()
        && id != "codex"
    {
        return vec![];
    }
    let monthly = matches!(snapshot["planType"].as_str(), Some("free" | "go"));
    let mut windows = Vec::new();
    for (id, fallback) in [
        ("primary", if monthly { 43_200 } else { 300 }),
        ("secondary", 10_080),
    ] {
        let w = &snapshot[id];
        let Some(used) = w["usedPercent"].as_f64().filter(|p| p.is_finite()) else {
            continue;
        };
        let mins = w["windowDurationMins"].as_i64().unwrap_or(fallback);
        let (kind, label) = if mins >= 43_200 {
            (WindowKind::Monthly, "Monthly")
        } else if mins >= 10_080 {
            (WindowKind::Weekly, "Weekly")
        } else {
            (WindowKind::Session, "Session")
        };
        windows.push(LimitWindow {
            id: id.into(),
            kind,
            label: label.into(),
            used_percent: used.clamp(0.0, 100.0),
            resets_at: w["resetsAt"].as_i64().filter(|s| *s > 0).map(|s| s * 1000),
            window_duration_mins: Some(mins),
        });
    }
    if let Some(remaining) = snapshot["individualLimit"]["remainingPercent"]
        .as_f64()
        .filter(|p| p.is_finite())
    {
        windows.push(LimitWindow {
            id: "individual".into(),
            kind: WindowKind::Monthly,
            label: "Monthly credit limit".into(),
            used_percent: (100.0 - remaining).clamp(0.0, 100.0),
            resets_at: snapshot["individualLimit"]["resetsAt"]
                .as_i64()
                .filter(|s| *s > 0)
                .map(|s| s * 1000),
            window_duration_mins: None,
        });
    }
    windows
}

/// T3's `codexUsageLimitResetAt`: when every exhausted window has reset; none when one gives no
/// time.
pub fn usage_limit_reset(snapshot: &Value) -> Option<i64> {
    let full: Vec<_> = rate_limit_windows(snapshot)
        .into_iter()
        .filter(|w| w.used_percent >= 100.0)
        .collect();
    if full.is_empty() || full.iter().any(|w| w.resets_at.is_none()) {
        return None;
    }
    full.iter().filter_map(|w| w.resets_at).max()
}

/// A snapshot as the Usage page's limits.
pub fn limits_of(snapshot: &Value, now: i64) -> crate::usage::limits::Limits {
    crate::usage::limits::Limits {
        checked_at: now,
        windows: rate_limit_windows(snapshot),
        plan: snapshot["planType"].as_str().map(str::to_owned),
        external_usage: Some((
            "ChatGPT usage".into(),
            "https://chatgpt.com/#settings/Usage".into(),
        )),
        ..Default::default()
    }
}

/// T3's `codexMessageResetAt`: a usage limit's reset in its error text, in the local time Codex
/// printed it in: "Try again at 3:37 PM." for today, else "try again at Nov 11th, 2026 3:37 PM.".
/// Codex drops the seconds, so the next minute is the first one past the reset. `None` when it
/// is not in the text or is not after `failed_at`.
pub fn message_reset_at(message: &str, failed_at: chrono::DateTime<chrono::Local>) -> Option<i64> {
    use chrono::{Datelike, NaiveDate, TimeZone};
    let lower = message.to_lowercase();
    let at = lower.find("try again at ")? + "try again at ".len();
    let rest = message[at..].trim_start();
    let mut words = rest.split_whitespace();
    let first = words.next()?;
    let (date, time, meridiem) = if first.chars().next()?.is_ascii_alphabetic() {
        let day = words.next()?.trim_end_matches(',');
        let day: u32 = day
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse()
            .ok()?;
        let year: i32 = words.next()?.parse().ok()?;
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .iter()
        .position(|m| *m == first)? as u32
            + 1;
        (
            NaiveDate::from_ymd_opt(year, month, day)?,
            words.next()?,
            words.next()?,
        )
    } else {
        let today = failed_at.date_naive();
        (
            NaiveDate::from_ymd_opt(today.year(), today.month(), today.day())?,
            first,
            words.next()?,
        )
    };
    let (hour, minute) = time.split_once(':')?;
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    let meridiem = meridiem.trim_end_matches('.');
    let pm = match meridiem {
        "PM" => true,
        "AM" => false,
        _ => return None,
    };
    let naive = date.and_hms_opt((hour % 12) + if pm { 12 } else { 0 }, minute, 0)?;
    // The repeated hour at a DST fall-back takes its later instant so a resume never fires early.
    let reset = chrono::Local.from_local_datetime(&naive).latest()? + chrono::Duration::minutes(1);
    (reset > failed_at).then(|| reset.timestamp_millis())
}

// ---- the model catalog and the sign-in check: one short app-server each ----

/// A `codex app-server` started for a question or two: it is initialized, asked in turn and
/// killed when dropped.
pub struct OneShot {
    _tree: crate::process::TreeGuard,
    _child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    next_id: i64,
}

impl OneShot {
    pub async fn start(
        binary: &Path,
        extra_args: &[String],
        env: &[(String, String)],
        cwd: &Path,
    ) -> Option<OneShot> {
        let mut cmd = tokio::process::Command::new(binary);
        cmd.args(app_server_args(extra_args))
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        cmd.tie();
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd.spawn().ok()?;
        let stdin = child.stdin.take()?;
        let lines = tokio::io::BufReader::new(child.stdout.take()?).lines();
        let mut shot = OneShot {
            _tree: crate::process::TreeGuard::new(&child),
            _child: child,
            stdin,
            lines,
            next_id: 0,
        };
        shot.request("initialize", initialize_params()).await.ok()?;
        shot.send(&json!({ "method": "initialized" })).await.ok()?;
        Some(shot)
    }

    async fn send(&mut self, v: &Value) -> std::io::Result<()> {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await?;
        self.stdin.flush().await
    }

    /// The result of a request, or the error's message.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "id": id, "method": method, "params": params }))
            .await
            .map_err(|e| e.to_string())?;
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| e.to_string())?
                .ok_or("Codex exited.")?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["id"] == json!(id) && v.get("method").is_none() {
                return match v.get("error").filter(|e| !e.is_null()) {
                    Some(e) => Err(e["message"].as_str().unwrap_or("request failed").to_owned()),
                    None => Ok(v["result"].clone()),
                };
            }
        }
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

fn effort_label(effort: &str) -> String {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        other => return other.to_owned(),
    }
    .to_owned()
}

/// A model's picker options (T3's `mapCodexModelCapabilities`): its reasoning efforts and, when
/// it has them, its service tiers (`Standard` first).
pub fn model_options(model: &Value) -> Vec<ModelOption> {
    let default = model["defaultReasoningEffort"].as_str().unwrap_or_default();
    let efforts: Vec<Choice> = model["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["reasoningEffort"].as_str())
        .map(|e| Choice {
            id: e.to_owned(),
            label: effort_label(e),
            is_default: e == default,
        })
        .collect();
    let mut options = Vec::new();
    if !efforts.is_empty() {
        options.push(ModelOption {
            id: "reasoningEffort".into(),
            label: "Reasoning".into(),
            kind: "select".into(),
            choices: efforts,
            role: Some("reasoning".into()),
        });
    }
    let mut tiers: Vec<(String, String)> = model["serviceTiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| Some((t["id"].as_str()?.to_owned(), t["name"].as_str()?.to_owned())))
        .collect();
    if tiers.is_empty() {
        tiers = model["additionalSpeedTiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| {
                (
                    id.to_owned(),
                    if id == "fast" {
                        "Fast".to_owned()
                    } else {
                        id.to_owned()
                    },
                )
            })
            .collect();
    }
    if !tiers.is_empty() {
        let default_tier = model["defaultServiceTier"]
            .as_str()
            .filter(|d| tiers.iter().any(|(id, _)| id == d))
            .unwrap_or("default")
            .to_owned();
        let mut choices = vec![Choice {
            id: "default".into(),
            label: "Standard".into(),
            is_default: default_tier == "default",
        }];
        choices.extend(tiers.into_iter().map(|(id, name)| Choice {
            is_default: id == default_tier,
            id,
            label: name,
        }));
        options.push(ModelOption {
            id: "serviceTier".into(),
            label: "Service Tier".into(),
            kind: "select".into(),
            choices,
            role: None,
        });
    }
    options
}

/// The models `model/list` offers, as a catalog the picker reads. No turn runs.
pub async fn probe_models(
    binary: &Path,
    extra_args: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> Option<AcpCatalog> {
    let work = async {
        let mut shot = OneShot::start(binary, extra_args, env, cwd).await?;
        let mut catalog = AcpCatalog::default();
        let mut cursor = Value::Null;
        // A bounded number of pages: a server that repeats a cursor must not hold the probe.
        for _ in 0..20 {
            let page = shot
                .request(
                    "model/list",
                    if cursor.is_null() {
                        json!({})
                    } else {
                        json!({ "cursor": cursor })
                    },
                )
                .await
                .ok()?;
            for model in page["data"].as_array().into_iter().flatten() {
                let Some(slug) = model["model"].as_str() else {
                    continue;
                };
                let name = model["displayName"].as_str().unwrap_or(slug);
                catalog.models.push((slug.to_owned(), name.to_owned()));
                catalog
                    .per_model
                    .insert(slug.to_owned(), model_options(model));
                if model["isDefault"] == true {
                    catalog.current_model = Some(slug.to_owned());
                }
            }
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        (!catalog.models.is_empty()).then_some(catalog)
    };
    tokio::time::timeout(PROBE_TIMEOUT, work)
        .await
        .ok()
        .flatten()
}

/// T3's `accountProbeStatus`: a Codex with no account that needs one is signed out. The message
/// names a `CODEX_HOME` the instance sets, since `codex login` must run with it. `None` when it
/// is signed in or when it cannot tell.
pub async fn sign_in_check(binary: &Path, env: &[(String, String)]) -> Option<String> {
    let cwd = std::env::temp_dir();
    let work = async {
        let mut shot = OneShot::start(binary, &[], env, &cwd).await?;
        shot.request("account/read", json!({})).await.ok()
    };
    let account = tokio::time::timeout(PROBE_TIMEOUT, work).await.ok()??;
    if !account["account"].is_null() || account["requiresOpenaiAuth"] != true {
        return None;
    }
    let home = env.iter().find(|(k, _)| k == "CODEX_HOME").map(|(_, v)| v);
    Some(match home {
        Some(home) => format!(
            "Codex CLI is not authenticated. Run `codex login` with CODEX_HOME set to {} and try again.",
            serde_json::to_string(home).unwrap_or_else(|_| home.clone())
        ),
        None => SIGNED_OUT.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn skills_typed_with_any_currency_sigil_become_dollar_mentions() {
        assert_eq!(skill_mentions("use \u{20ac}review now"), "use $review now");
        assert_eq!(skill_mentions("\u{a3}my-skill"), "$my-skill");
        // Amounts, mid-word sigils and sigils without a name stay.
        assert_eq!(
            skill_mentions("costs \u{20ac}5 or \u{20ac}10k"),
            "costs \u{20ac}5 or \u{20ac}10k"
        );
        assert_eq!(
            skill_mentions("a\u{20ac}b \u{20ac} x"),
            "a\u{20ac}b \u{20ac} x"
        );
        assert_eq!(skill_mentions("$review stays"), "$review stays");
    }

    #[test]
    fn older_codex_loses_context_in_a_compaction() {
        assert!(!compaction_keeps_context("codex/0.170.2 (Windows)"));
        assert!(compaction_keeps_context("codex/0.171.0"));
        assert!(compaction_keeps_context("codex/1.0.0"));
        assert!(compaction_keeps_context("unknown"));
        let items = context_items(&json!({
            "ochre": { "kind": "application", "value": "be brief" },
            "note": { "kind": "untrusted", "value": "from an app" } }));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["role"], "user");
        assert_eq!(
            items[0]["content"][0]["text"],
            "<external_note>from an app</external_note>"
        );
        assert_eq!(items[1]["role"], "developer");
        assert_eq!(items[1]["content"][0]["text"], "<ochre>be brief</ochre>");
    }

    #[test]
    fn modes_map_to_t3s_policies() {
        let (approval, sandbox) = mode_policy(PermissionMode::Supervised, &[]);
        assert_eq!(
            (approval, sandbox),
            (json!("untrusted"), json!({ "type": "readOnly" }))
        );
        let (approval, sandbox) = mode_policy(PermissionMode::AcceptEdits, &["C:\\other".into()]);
        assert_eq!(approval, json!("on-request"));
        assert_eq!(
            sandbox,
            json!({ "type": "workspaceWrite", "writableRoots": ["C:\\other"] })
        );
        let (approval, sandbox) = mode_policy(PermissionMode::FullAccess, &[]);
        assert_eq!(approval["granular"]["sandbox_approval"], false);
        assert_eq!(sandbox["type"], "dangerFullAccess");
    }

    #[test]
    fn launch_arguments_follow_t3() {
        assert_eq!(
            app_server_args(&["-c".into(), "x=1".into()]),
            [
                "app-server",
                "-c",
                "thread_unload_delay_secs=0",
                "-c",
                "x=1"
            ]
        );
        assert_eq!(
            app_server_args(&["--strict-config".into()]),
            ["app-server", "--strict-config"]
        );
    }

    #[test]
    fn an_elicitation_form_takes_its_once_choice_or_defaults() {
        let params = json!({
            "mode": "form", "serverName": "docs", "message": "Allow?",
            "requestedSchema": { "type": "object", "required": ["scope"], "properties": {
                "scope": { "type": "string", "oneOf": [
                    { "const": "always", "title": "Always" }, { "const": "once", "title": "Once" }] },
                "remember": { "type": "boolean", "title": "Always allow" },
                "note": { "type": "string", "default": "hi" } } },
        });
        let accepted = elicitation_response(&params, &RequestDecision::Allow);
        assert_eq!(
            accepted,
            json!({ "action": "accept", "content": { "scope": "once", "remember": false, "note": "hi" } })
        );
        assert_eq!(
            elicitation_response(&params, &RequestDecision::Deny { message: None }),
            json!({ "action": "decline" })
        );
        // A required field with no answer Ochre can give cancels.
        let blocked = json!({ "mode": "form", "requestedSchema": { "required": ["x"],
            "properties": { "x": { "type": "string" } } } });
        assert_eq!(
            elicitation_response(&blocked, &RequestDecision::Allow)["action"],
            "cancel"
        );
        // A link is never answered.
        assert_eq!(
            elicitation_response(&json!({ "mode": "url" }), &RequestDecision::Allow)["action"],
            "cancel"
        );
        // A schemaless request is accepted without content.
        assert_eq!(
            elicitation_response(
                &json!({ "mode": "form", "message": "x" }),
                &RequestDecision::Allow
            ),
            json!({ "action": "accept" })
        );
    }

    #[test]
    fn the_app_an_elicitation_names_comes_from_its_meta_or_message() {
        assert_eq!(
            elicitation_app(&json!({ "_meta": { "app_name": "Slack" }, "serverName": "s" })),
            "Slack"
        );
        assert_eq!(
            elicitation_app(
                &json!({ "message": "Allow ChatGPT to use Notion?", "serverName": "s" })
            ),
            "Notion"
        );
        assert_eq!(
            elicitation_app(&json!({ "message": "?", "serverName": "docs" })),
            "docs"
        );
    }

    #[test]
    fn rate_limits_become_windows_merge_partially_and_give_the_reset() {
        let snapshot = json!({
            "limitId": "codex", "planType": "plus",
            "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 40, "resetsAt": 1_800_086_400 },
        });
        let windows = rate_limit_windows(&snapshot);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].label, "Session");
        assert_eq!(windows[1].label, "Weekly");
        assert_eq!(windows[1].window_duration_mins, Some(10_080));
        assert_eq!(usage_limit_reset(&snapshot), Some(1_800_000_000_000));
        // A free plan's first window is monthly when no duration says otherwise.
        let free = json!({ "planType": "free", "primary": { "usedPercent": 1 } });
        assert_eq!(rate_limit_windows(&free)[0].label, "Monthly");
        // A model-specific snapshot never replaces the main one, and omitted fields stay.
        let other = json!({ "limitId": "codex_other", "primary": { "usedPercent": 1 } });
        assert_eq!(
            merge_rate_limits(Some(&snapshot), &other),
            Some(snapshot.clone())
        );
        let merged =
            merge_rate_limits(Some(&snapshot), &json!({ "primary": { "usedPercent": 5 } }))
                .unwrap();
        assert_eq!(merged["primary"]["usedPercent"], 5);
        assert_eq!(merged["secondary"]["usedPercent"], 40);
        // An exhausted window without a reset time gives none.
        let open = json!({ "primary": { "usedPercent": 100 } });
        assert_eq!(usage_limit_reset(&open), None);
    }

    #[test]
    fn a_reset_time_in_the_error_text_is_read_in_local_time() {
        use chrono::TimeZone;
        let failed = chrono::Local
            .with_ymd_and_hms(2026, 12, 10, 10, 0, 0)
            .unwrap();
        let today =
            message_reset_at("You've hit your usage limit. Try again at 3:37 PM.", failed).unwrap();
        let expected = chrono::Local
            .with_ymd_and_hms(2026, 12, 10, 15, 38, 0)
            .unwrap();
        assert_eq!(today, expected.timestamp_millis());
        let later = message_reset_at("try again at Dec 25th, 2026 12:05 AM.", failed).unwrap();
        let expected = chrono::Local
            .with_ymd_and_hms(2026, 12, 25, 0, 6, 0)
            .unwrap();
        assert_eq!(later, expected.timestamp_millis());
        assert_eq!(
            message_reset_at("Try again at 9:00 AM.", failed),
            None,
            "already past"
        );
        assert_eq!(message_reset_at("no time here", failed), None);
    }

    #[test]
    fn a_model_offers_its_efforts_and_service_tiers() {
        let model = json!({ "model": "m", "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "medium" }],
            "additionalSpeedTiers": ["fast"] });
        let options = model_options(&model);
        assert_eq!(options[0].id, "reasoningEffort");
        assert_eq!(options[0].role.as_deref(), Some("reasoning"));
        assert!(options[0].choices[1].is_default);
        assert_eq!(options[1].id, "serviceTier");
        assert_eq!(
            options[1]
                .choices
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["default", "fast"]
        );
        assert!(options[1].choices[0].is_default);
    }

    #[test]
    fn a_permissions_request_is_listed_line_by_line() {
        let permissions = json!({ "fileSystem": { "read": ["a"], "write": ["b"],
            "entries": [{ "access": "read", "path": { "type": "path", "path": "a" } },
                        { "access": "write", "path": { "type": "special", "value": { "kind": "tmpdir" } } }] },
            "network": { "enabled": true } });
        assert_eq!(
            permissions_prompt(&permissions).unwrap(),
            "read a\nwrite b\nwrite temporary directory\nnetwork"
        );
        assert_eq!(permissions_prompt(&json!({})), None);
    }

    #[test]
    fn background_compaction_takes_a_threshold_from_codex_0_163() {
        for (agent, takes) in [
            ("ochre/0.163.0 (Windows)", true),
            ("ochre/0.163.0-alpha.2 (Windows)", false),
            ("ochre/0.162.9 (Windows)", false),
            ("ochre/0.170.0-alpha.1 (Windows)", true),
            ("ochre/1.0.0", true),
            ("nothing", false),
        ] {
            assert_eq!(takes_compaction_threshold(agent), takes, "{agent}");
        }
    }
}
