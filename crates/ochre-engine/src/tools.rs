//! T3's agent tools (`packages/contracts/src/agentTools.ts`, `packages/shared/src/agentTools.ts`,
//! `apps/server/src/mcp/resolveAgentTools.ts`): the MCP servers and skills every agent session
//! gets, from settings, then the project's overrides, then the thread's own switches.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// One `KEY=value` of a server's environment or one HTTP header.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpVar {
    pub name: String,
    pub value: String,
    /// A secret: kept in the secret store, never shown (see `secrets`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    /// The value is in the secret store; `value` is empty.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub value_redacted: bool,
    /// The server and variable names a kept secret was stored under, when an edit renamed
    /// either; never saved.
    #[serde(skip)]
    pub stored_as: Option<(String, String)>,
}

/// How Ochre reaches an MCP server (T3's `McpServerTransport`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<McpVar>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: Vec<McpVar>,
    },
}

impl McpTransport {
    /// What a listing shows: the command line or the URL, never a value.
    pub fn summary(&self) -> String {
        match self {
            McpTransport::Stdio { command, args, .. } => std::iter::once(command.as_str())
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
            McpTransport::Http { url, .. } => url.clone(),
        }
    }
}

/// An MCP server the settings give agents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    #[serde(default = "yes")]
    pub enabled: bool,
    pub transport: McpTransport,
}

/// A project's entry for a server: its own definition, or a switch on the inherited one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMcpServer {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<McpTransport>,
}

fn yes() -> bool {
    true
}

/// Where a resolved server was defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DefinedBy {
    Settings,
    Project,
}

/// A server after project and thread choices, before `${VAR}` expansion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListedServer {
    pub name: String,
    pub summary: String,
    pub defined_by: DefinedBy,
    /// On by the settings and the project, before the thread's switch.
    pub settings_enabled: bool,
    pub enabled: bool,
    #[serde(skip)]
    pub transport: McpTransport,
}

/// The tools a session gets: enabled servers with `${VAR}`s expanded, and the skills turned off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentTools {
    pub servers: Vec<(String, McpTransport)>,
    pub disabled_skills: Vec<String>,
    /// Ochre's own server for this thread, when one runs.
    pub ochre: Option<crate::thread_mcp::OchreServer>,
}

/// T3's `McpServerName`: lowercase letters, digits, `-` and `_`, starting with a letter, 48 at
/// most; `ochre` is Ochre's own.
pub fn check_name(name: &str) -> Result<(), String> {
    if name == "ochre" || name == "ochre-direct" {
        return Err(format!("\u{201c}{name}\u{201d} is reserved for Ochre."));
    }
    let mut chars = name.chars();
    let ok = name.len() <= 48
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err("A server name is lowercase letters, digits, - and _, starting with a letter (48 at most).".into())
    }
}

/// The servers a project's threads get, before a thread's own switches (T3's
/// `mergeProjectMcpServers`): a project entry with a transport adds or replaces a server, one
/// without only switches an inherited one.
pub fn project_servers(
    settings: &crate::settings::Settings,
    project_id: &str,
) -> BTreeMap<String, (McpServer, DefinedBy)> {
    let mut out: BTreeMap<String, (McpServer, DefinedBy)> = settings
        .mcp_servers
        .iter()
        .map(|(k, v)| (k.clone(), (v.clone(), DefinedBy::Settings)))
        .collect();
    if let Some(o) = settings.project_overrides.get(project_id) {
        for (name, entry) in &o.mcp_servers {
            match &entry.transport {
                Some(t) => {
                    out.insert(
                        name.clone(),
                        (
                            McpServer {
                                enabled: entry.enabled,
                                transport: t.clone(),
                            },
                            DefinedBy::Project,
                        ),
                    );
                }
                None => {
                    if let Some((server, _)) = out.get_mut(name) {
                        server.enabled = entry.enabled;
                    }
                }
            }
        }
    }
    out
}

/// The skills turned off for a project's threads (T3's `mergeProjectDisabledSkills`).
pub fn project_disabled_skills(
    settings: &crate::settings::Settings,
    project_id: &str,
) -> Vec<String> {
    let mut set: BTreeMap<String, String> = settings
        .disabled_skills
        .iter()
        .map(|s| (s.to_lowercase(), s.clone()))
        .collect();
    if let Some(o) = settings.project_overrides.get(project_id) {
        for (name, off) in &o.disabled_skills {
            if *off {
                set.insert(name.to_lowercase(), name.clone());
            } else {
                set.remove(&name.to_lowercase());
            }
        }
    }
    set.into_values().collect()
}

/// Every server a thread sees, with what the settings say and what the thread chose (T3's
/// `tools.list`).
pub fn list_servers(
    settings: &crate::settings::Settings,
    project_id: &str,
    thread: &ochre_core::ToolOverrides,
) -> Vec<ListedServer> {
    project_servers(settings, project_id)
        .into_iter()
        .map(|(name, (server, defined_by))| ListedServer {
            enabled: thread
                .mcp_servers
                .get(&name)
                .copied()
                .unwrap_or(server.enabled),
            summary: server.transport.summary(),
            settings_enabled: server.enabled,
            defined_by,
            transport: server.transport,
            name,
        })
        .collect()
}

/// The tools a thread's session gets (T3's `resolveAgentTools`): servers sorted by name, each
/// `${VAR}` expanded; a server naming an unset variable with no default is left out.
pub fn resolve(
    settings: &crate::settings::Settings,
    project_id: &str,
    thread: &ochre_core::ToolOverrides,
    env: &dyn Fn(&str) -> Option<String>,
    secret: &dyn Fn(&str) -> Option<String>,
) -> AgentTools {
    let servers = list_servers(settings, project_id, thread)
        .into_iter()
        .filter(|s| s.enabled)
        .map(|s| {
            let owner = crate::secrets::owner(
                (s.defined_by == DefinedBy::Project).then_some(project_id),
            );
            let t = crate::secrets::materialize(&s.transport, &owner, &s.name, secret);
            (s.name, t)
        })
        .filter_map(|(name, t)| match expand_transport(&t, env) {
            Ok(t) => Some((name, t)),
            Err(var) => {
                tracing::warn!(server = %name, %var, "MCP server left out: its variable is not set");
                None
            }
        })
        .collect();
    let mut disabled: BTreeMap<String, String> = project_disabled_skills(settings, project_id)
        .into_iter()
        .map(|s| (s.to_lowercase(), s))
        .collect();
    for (name, on) in &thread.skills {
        if *on {
            disabled.remove(&name.to_lowercase());
        } else {
            disabled.insert(name.to_lowercase(), name.clone());
        }
    }
    AgentTools {
        servers,
        disabled_skills: disabled.into_values().collect(),
        ochre: None,
    }
}

/// T3's `${VAR}`, `${env:VAR}` and `${VAR:-default}`; the default also stands in for an empty
/// value. `Err` names a variable that is unset with no default.
pub fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let Some(end) = rest[at..].find('}') else {
            out.push_str(&rest[at..]);
            return Ok(out);
        };
        let inner = &rest[at + 2..at + end];
        let inner = inner.strip_prefix("env:").unwrap_or(inner);
        let (name, default) = match inner.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (inner, None),
        };
        let valid = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            out.push_str(&rest[at..at + end + 1]);
        } else {
            match (env(name).filter(|v| !v.is_empty()), default) {
                (Some(v), _) => out.push_str(&v),
                (None, Some(d)) => out.push_str(d),
                (None, None) if env(name).is_some() => {}
                (None, None) => return Err(name.to_owned()),
            }
        }
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn expand_vars(
    vars: &[McpVar],
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<McpVar>, String> {
    vars.iter()
        .map(|v| {
            Ok(McpVar {
                value: expand(&v.value, env)?,
                ..v.clone()
            })
        })
        .collect()
}

fn expand_transport(
    t: &McpTransport,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<McpTransport, String> {
    Ok(match t {
        McpTransport::Stdio {
            command,
            args,
            env: vars,
        } => McpTransport::Stdio {
            command: expand(command, env)?,
            args: args
                .iter()
                .map(|a| expand(a, env))
                .collect::<Result<_, _>>()?,
            env: expand_vars(vars, env)?,
        },
        McpTransport::Http { url, headers } => McpTransport::Http {
            url: expand(url, env)?,
            headers: expand_vars(headers, env)?,
        },
    })
}

/// Claude Code's `--mcp-config` document for the servers.
pub fn claude_mcp_config(servers: &[(String, McpTransport)]) -> serde_json::Value {
    let map = |vars: &[McpVar]| -> serde_json::Map<String, serde_json::Value> {
        vars.iter()
            .map(|v| (v.name.clone(), serde_json::Value::String(v.value.clone())))
            .collect()
    };
    let servers: serde_json::Map<String, serde_json::Value> = servers
        .iter()
        .map(|(name, t)| {
            let v = match t {
                McpTransport::Stdio { command, args, env } => serde_json::json!({
                    "type": "stdio", "command": command, "args": args, "env": map(env),
                }),
                McpTransport::Http { url, headers } => serde_json::json!({
                    "type": "http", "url": url, "headers": map(headers),
                }),
            };
            (name.clone(), v)
        })
        .collect();
    serde_json::json!({ "mcpServers": servers })
}

/// ACP's `mcpServers` for `session/new`: stdio entries without a `type` (every ACP version
/// reads those) with the command made absolute; http entries only when the agent takes them.
pub fn acp_mcp_servers(servers: &[(String, McpTransport)], http: bool) -> Vec<serde_json::Value> {
    let pairs = |vars: &[McpVar]| -> Vec<serde_json::Value> {
        vars.iter()
            .map(|v| serde_json::json!({ "name": v.name, "value": v.value }))
            .collect()
    };
    servers
        .iter()
        .filter_map(|(name, t)| match t {
            McpTransport::Stdio { command, args, env } => {
                let command = which::which(command)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| command.clone());
                Some(serde_json::json!({
                    "name": name, "command": command, "args": args, "env": pairs(env),
                }))
            }
            McpTransport::Http { url, headers } => http.then(|| {
                serde_json::json!({ "type": "http", "name": name, "url": url, "headers": pairs(headers) })
            }),
        })
        .collect()
}

/// Claude Code's `--settings`: the user's own settings argument with `skillOverrides` turning
/// the disabled skills off (T3's `withThreadSkillSettings`).
pub fn claude_skill_settings(user: Option<&str>, disabled: &[String]) -> Option<String> {
    if disabled.is_empty() {
        return None;
    }
    let mut base: serde_json::Value = match user {
        Some(text) if text.trim_start().starts_with('{') => {
            serde_json::from_str(text).unwrap_or_else(|_| serde_json::json!({}))
        }
        Some(path) => std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| serde_json::json!({})),
        None => serde_json::json!({}),
    };
    if !base.is_object() {
        base = serde_json::json!({});
    }
    let overrides = base["skillOverrides"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut overrides = overrides;
    for skill in disabled {
        overrides.insert(skill.clone(), serde_json::Value::String("off".into()));
    }
    base["skillOverrides"] = serde_json::Value::Object(overrides);
    Some(base.to_string())
}

/// The skills a listing offers, deduplicated by lowercased name.
pub fn unique_skills(skills: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    skills
        .iter()
        .filter(|s| seen.insert(s.to_lowercase()))
        .cloned()
        .collect()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        match name {
            "TOKEN" => Some("abc".into()),
            "EMPTY" => Some(String::new()),
            _ => None,
        }
    }

    #[test]
    fn variables_expand_as_t3() {
        assert_eq!(expand("Bearer ${TOKEN}", &env).unwrap(), "Bearer abc");
        assert_eq!(expand("${env:TOKEN}", &env).unwrap(), "abc");
        assert_eq!(expand("${MISSING:-x}", &env).unwrap(), "x");
        assert_eq!(expand("${EMPTY:-y}", &env).unwrap(), "y");
        assert_eq!(expand("${EMPTY}", &env).unwrap(), "");
        assert_eq!(expand("${MISSING}", &env).unwrap_err(), "MISSING");
        assert_eq!(expand("$5 ${not valid}", &env).unwrap(), "$5 ${not valid}");
    }

    #[test]
    fn settings_project_and_thread_resolve_in_order() {
        use crate::settings::{ProjectOverrides, Settings};
        let stdio = |c: &str| McpTransport::Stdio {
            command: c.into(),
            args: vec![],
            env: vec![McpVar {
                name: "K".into(),
                value: "${TOKEN}".into(),
                sensitive: true,
                ..Default::default()
            }],
        };
        let mut s = Settings::default();
        s.mcp_servers.insert(
            "docs".into(),
            McpServer {
                enabled: true,
                transport: stdio("docs-mcp"),
            },
        );
        s.mcp_servers.insert(
            "off".into(),
            McpServer {
                enabled: false,
                transport: stdio("off-mcp"),
            },
        );
        s.disabled_skills = vec!["Review".into()];
        let mut o = ProjectOverrides::default();
        o.mcp_servers.insert(
            "docs".into(),
            ProjectMcpServer {
                enabled: false,
                transport: None,
            },
        );
        o.mcp_servers.insert(
            "local".into(),
            ProjectMcpServer {
                enabled: true,
                transport: Some(McpTransport::Http {
                    url: "http://localhost/${MISSING:-mcp}".into(),
                    headers: vec![],
                }),
            },
        );
        o.disabled_skills.insert("review".into(), false);
        o.disabled_skills.insert("deploy".into(), true);
        s.project_overrides.insert("p".into(), o);
        let mut thread = ochre_core::ToolOverrides::default();
        thread.mcp_servers.insert("off".into(), true);
        thread.skills.insert("pdf".into(), false);
        let tools = resolve(&s, "p", &thread, &env, &|_| None);
        let names: Vec<&str> = tools.servers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["local", "off"]);
        assert_eq!(
            tools.servers[0].1,
            McpTransport::Http {
                url: "http://localhost/mcp".into(),
                headers: vec![]
            }
        );
        assert_eq!(tools.disabled_skills, ["deploy", "pdf"]);
        assert!(check_name("ochre").is_err());
        assert!(check_name("Docs").is_err());
        assert!(check_name("my-docs_2").is_ok());
    }

    #[test]
    fn skill_settings_merge_into_the_users_own() {
        let merged = claude_skill_settings(Some(r#"{"model":"x"}"#), &["deploy".into()]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["model"], "x");
        assert_eq!(v["skillOverrides"]["deploy"], "off");
        assert_eq!(claude_skill_settings(None, &[]), None);
    }
}
