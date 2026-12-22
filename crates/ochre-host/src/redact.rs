//! What a session without the admin scope is not shown: values that work as keys. Settings and
//! webhook tokens are left out of `bootstrap` for the same reason.

use ochre_wire::auth::{AuthState, Interaction};
use ochre_wire::policy::PolicyDocument;
use ochre_wire::process_monitor::{self, History};
use ochre_wire::tools::{McpTransport, ToolsListed};
use serde_json::Value;

/// A process's arguments can hold keys (Claude Code is handed its MCP servers' headers there), so
/// only its program is named.
pub(crate) fn history(mut history: History) -> History {
    for p in &mut history.top_processes {
        p.command.clone_from(&p.name);
    }
    history
}

/// The same for the live list, as [`process_monitor::Feed`] sends it.
pub(crate) fn topic(topic: &str, data: &mut Value) {
    if topic != process_monitor::TOPIC {
        return;
    }
    let processes = data.pointer_mut("/snapshot/processes");
    for p in processes
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        p["command"] = p["name"].clone();
    }
}

/// An MCP server's arguments, variables, headers and address can hold keys.
pub(crate) fn tools(mut listed: ToolsListed) -> ToolsListed {
    let servers = listed.list.mcp_servers.iter_mut();
    for (server, transport) in servers.zip(std::mem::take(&mut listed.transports)) {
        server.summary = match transport {
            McpTransport::Stdio { command, .. } => command,
            McpTransport::Http { url, .. } => {
                let (scheme, rest) = url.split_once("://").unwrap_or(("", url.as_str()));
                let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
                let host = authority.rsplit('@').next().unwrap_or_default();
                format!("{scheme}://{host}")
            }
        };
    }
    listed
}

/// A sign-in in progress: whoever has its link and code can finish it.
pub(crate) fn sign_in(mut state: AuthState) -> AuthState {
    state.interaction = Interaction::None;
    state
}

/// The variables an administrator sets for a provider, by name only.
pub(crate) fn policy(document: PolicyDocument) -> PolicyDocument {
    fn blank(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(blank),
            Value::Object(map) => {
                for (key, value) in map {
                    match value {
                        Value::Array(variables) if key == "environment" => {
                            for v in variables.iter_mut().filter(|v| v["value"].is_string()) {
                                v["value"] = "".into();
                            }
                        }
                        other => blank(other),
                    }
                }
            }
            _ => {}
        }
    }
    let mut document = document;
    for setting in document.settings.iter_mut().flat_map(|s| s.values_mut()) {
        blank(&mut setting.value);
    }
    document
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_left_out_and_names_stay() {
        let mut feed = json!({ "seq": 1, "snapshot": { "processes": [
            { "name": "claude.exe", "command": "claude --mcp-config KEY" }
        ] } });
        topic(process_monitor::TOPIC, &mut feed);
        assert_eq!(feed["snapshot"]["processes"][0]["command"], "claude.exe");
        let mut none = json!({ "snapshot": null });
        topic(process_monitor::TOPIC, &mut none);

        let server = |transport| {
            json!({ "name": "s", "summary": "KEY", "defined_by": "settings",
                "settings_enabled": true, "enabled": true, "transport": transport })
        };
        let listed: ToolsListed = serde_json::from_value(json!({
            "list": { "skills": [], "mcp_servers": [server(1), server(2)] },
            "transports": [
                McpTransport::Stdio { command: "npx".into(), args: vec!["--key=KEY".into()], env: vec![] },
                McpTransport::Http { url: "https://me:KEY@mcp.example/x?key=KEY".into(), headers: vec![], oauth: None },
            ],
        }))
        .unwrap();
        let told = tools(listed);
        let summaries: Vec<_> = told
            .list
            .mcp_servers
            .iter()
            .map(|s| &s.summary[..])
            .collect();
        assert_eq!(summaries, ["npx", "https://mcp.example"]);
        assert!(!serde_json::to_string(&told).unwrap().contains("KEY"));

        let document = PolicyDocument::decode(&json!({
            "schemaVersion": 1, "organization": "Acme",
            "settings": { "providers": { "locked": true, "value": { "instances": { "claude":
                { "environment": [{ "name": "ANTHROPIC_API_KEY", "value": "KEY" }] } } } } },
        }))
        .unwrap();
        let text = serde_json::to_string(&policy(document)).unwrap();
        assert!(
            text.contains("ANTHROPIC_API_KEY") && !text.contains("\"KEY\""),
            "{text}"
        );
    }
}
