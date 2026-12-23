//! T3's agent tools (`packages/contracts/src/agentTools.ts`, `packages/shared/src/agentTools.ts`,
//! `apps/server/src/mcp/resolveAgentTools.ts`): the MCP servers and skills every agent session
//! gets, from settings, then the project's overrides, then the thread's own switches.

use std::collections::{BTreeMap, BTreeSet};

pub use ochre_wire::tools::{
    CLIENT_SECRET, DefinedBy, ListedServer, McpOAuth, McpServer, McpTransport, McpVar,
    ProjectMcpServer,
};
/// The tools a session gets: enabled servers with `${VAR}`s expanded, and the skills turned off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentTools {
    pub servers: Vec<(String, McpTransport)>,
    pub disabled_skills: Vec<String>,
    /// Servers of the agent's own config it must not load.
    pub agent_servers_off: Vec<String>,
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

/// Whether Ochre gives some agent a server of this name (T3's `isT3McpServer`).
pub fn is_ours(settings: &crate::settings::Settings, name: &str) -> bool {
    settings.mcp_servers.contains_key(name)
        || settings.project_overrides.values().any(|o| {
            o.mcp_servers
                .get(name)
                .is_some_and(|s| s.transport.is_some())
        })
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
        // A server Ochre itself gives agents has its own switch.
        agent_servers_off: settings
            .disabled_agent_mcp_servers
            .iter()
            .filter(|n| !is_ours(settings, n))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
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
        McpTransport::Http {
            url,
            headers,
            oauth,
        } => McpTransport::Http {
            url: expand(url, env)?,
            headers: expand_vars(headers, env)?,
            oauth: match oauth {
                Some(o) => Some(McpOAuth {
                    client_id: expand(&o.client_id, env)?,
                    client_secret: expand_vars(o.client_secret.as_slice(), env)?.pop(),
                }),
                None => None,
            },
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
                McpTransport::Http {
                    url,
                    headers,
                    oauth,
                } => {
                    let mut v = serde_json::json!({
                        "type": "http", "url": url, "headers": map(headers),
                    });
                    // The shape `claude mcp add --client-id` writes.
                    if let Some(o) = oauth {
                        v["oauth"] = serde_json::json!({ "clientId": o.client_id });
                        if let Some(secret) = &o.client_secret {
                            v["oauth"]["clientSecret"] = secret.value.clone().into();
                        }
                    }
                    v
                }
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
            McpTransport::Http { url, headers, .. } => http.then(|| {
                serde_json::json!({ "type": "http", "name": name, "url": url, "headers": pairs(headers) })
            }),
        })
        .collect()
}

/// `args` with one `--settings`: the user's own (JSON or a file, relative to `cwd`) with `extra`
/// over it, objects and lists merged. Claude Code reads only one, so two would drop the first.
pub fn with_claude_settings(
    args: &[String],
    cwd: &std::path::Path,
    extra: serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    if extra.is_empty() {
        return args.to_vec();
    }
    let mut out = Vec::new();
    let mut user = None;
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        if a == "--settings" {
            user = rest.next().cloned();
        } else if let Some(v) = a.strip_prefix("--settings=") {
            user = Some(v.to_owned());
        } else {
            out.push(a.clone());
        }
    }
    let text = match user {
        Some(text) if text.trim_start().starts_with('{') => Some(text),
        Some(path) => std::fs::read_to_string(cwd.join(&path))
            .map_err(|e| tracing::warn!(error = %e, %path, "could not read Claude's --settings"))
            .ok(),
        None => None,
    };
    let mut base: serde_json::Map<String, serde_json::Value> = text
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    for (key, value) in extra {
        match (base.get_mut(&key), value) {
            (Some(serde_json::Value::Object(old)), serde_json::Value::Object(new)) => {
                old.extend(new);
            }
            (Some(serde_json::Value::Array(old)), serde_json::Value::Array(new)) => old.extend(new),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
    out.extend([
        "--settings".into(),
        serde_json::Value::Object(base).to_string(),
    ]);
    out
}

/// The `skillOverrides` that turn the disabled skills off (T3's `withThreadSkillSettings`).
pub fn skill_overrides(disabled: &[String]) -> Option<serde_json::Value> {
    (!disabled.is_empty()).then(|| {
        disabled
            .iter()
            .map(|skill| (skill.clone(), serde_json::Value::String("off".into())))
            .collect::<serde_json::Map<_, _>>()
            .into()
    })
}

/// The `deniedMcpServers` that keep out servers of Claude's own config (T3's
/// `claudeToolSwitchSettings`). Claude merges that list from every settings source, so no file
/// of the user's is edited.
pub fn denied_servers(off: &[String]) -> Option<serde_json::Value> {
    (!off.is_empty()).then(|| {
        off.iter()
            .map(|name| serde_json::json!({ "serverName": name }))
            .collect()
    })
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
                    oauth: None,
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
                oauth: None,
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
        let dir = ochre_testdir::tempdir().unwrap();
        let user = r#"{"model":"x","skillOverrides":{"docs":"off"}}"#;
        std::fs::write(dir.path().join("mine.json"), user).unwrap();
        let own = |a: &str| vec!["--verbose".to_owned(), a.to_owned(), "--debug".to_owned()];
        for args in [
            own(&format!("--settings={user}")),
            own("--settings=mine.json"),
            [own("--settings"), vec![user.to_owned()]].concat(),
        ] {
            // `--settings` last takes the value that follows it.
            let args = match args.len() {
                3 => args,
                _ => vec![
                    args[0].clone(),
                    args[1].clone(),
                    args[3].clone(),
                    args[2].clone(),
                ],
            };
            let mut extra = serde_json::Map::new();
            assert_eq!(with_claude_settings(&args, dir.path(), extra.clone()), args);
            extra.insert("fastMode".into(), false.into());
            extra.insert(
                "skillOverrides".into(),
                skill_overrides(&["deploy".into()]).unwrap(),
            );
            assert_eq!(
                with_claude_settings(&args, dir.path(), extra),
                [
                    "--verbose",
                    "--debug",
                    "--settings",
                    r#"{"fastMode":false,"model":"x","skillOverrides":{"deploy":"off","docs":"off"}}"#
                ]
            );
        }
        assert_eq!(skill_overrides(&[]), None);
        assert_eq!(denied_servers(&[]), None);
        let args = [r#"--settings={"deniedMcpServers":[{"serverUrl":"https://x/*"}]}"#.to_owned()];
        let extra = [(
            "deniedMcpServers".to_owned(),
            denied_servers(&["figma".into()]).unwrap(),
        )];
        assert_eq!(
            with_claude_settings(&args, dir.path(), extra.into_iter().collect())[1],
            r#"{"deniedMcpServers":[{"serverUrl":"https://x/*"},{"serverName":"figma"}]}"#
        );
    }

    #[test]
    fn a_registered_client_reaches_the_agents_and_only_their_own_servers_are_turned_off() {
        let mut s = crate::settings::Settings::default();
        let server = |id: &str| McpServer {
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.example/x".into(),
                headers: vec![],
                oauth: Some(McpOAuth {
                    client_id: id.into(),
                    client_secret: Some(McpVar {
                        name: CLIENT_SECRET.into(),
                        sensitive: true,
                        value_redacted: true,
                        ..Default::default()
                    }),
                }),
            },
        };
        s.mcp_servers.insert("docs".into(), server("${APP}"));
        s.disabled_agent_mcp_servers = vec!["figma".into(), "docs".into(), "figma".into()];
        let secret = |name: &str| {
            assert_eq!(name, crate::secrets::client_secret_name("env", "docs"));
            Some("hush".to_owned())
        };
        let env = |name: &str| (name == "APP").then(|| "app-1".to_owned());
        let tools = resolve(&s, "", &Default::default(), &env, &secret);
        // A server of Ochre's own with that name keeps its own switch.
        assert_eq!(tools.agent_servers_off, ["figma"]);
        let claude = claude_mcp_config(&tools.servers);
        assert_eq!(
            claude["mcpServers"]["docs"]["oauth"],
            serde_json::json!({ "clientId": "app-1", "clientSecret": "hush" })
        );
        // The secret is not in what the settings file keeps.
        assert!(!serde_json::to_string(&s).unwrap().contains("hush"));
    }
}
