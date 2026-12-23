//! The MCP servers agents load from their own config files, for "Found in your agents" (T3's
//! `AgentMcpServers.ts`). Read-only: no agent's file is ever written. Written values never leave
//! this module, not in an answer and not in a log; the user enters them again.

use ochre_wire::tools::{AgentMcpServer, AgentMcpSource, McpTransport, McpVar};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

/// One server as one config file states it.
#[derive(Debug, PartialEq)]
struct Found {
    name: String,
    transport: Option<McpTransport>,
    values_to_enter: Vec<String>,
    dropped: Vec<String>,
    disabled: bool,
    /// The folder of the one project the server applies to.
    project: Option<String>,
}

/// `${VAR}` or `${env:VAR}`, alone or after an auth scheme, as `${VAR}`. A fallback
/// (`${TOKEN:-sk-…}`) or other text beside it can hold the secret itself.
fn reference(value: &str) -> Option<String> {
    let (scheme, rest) = ["Bearer ", "Basic ", "Token "]
        .iter()
        .find_map(|s| value.strip_prefix(s).map(|rest| (*s, rest)))
        .unwrap_or(("", value));
    let name = rest.strip_prefix("${")?.strip_suffix('}')?;
    let name = name.strip_prefix("env:").unwrap_or(name);
    let mut chars = name.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    plain.then(|| format!("{scheme}${{{name}}}"))
}

fn plain(name: &str, value: String) -> McpVar {
    McpVar {
        name: name.to_owned(),
        value,
        ..Default::default()
    }
}

/// Written values stay behind; a plain reference or "" comes along. A blank name is skipped, and
/// only the first of two headers that differ in case counts.
fn variables(record: Option<&Value>, header: bool, enter: &mut Vec<String>) -> Vec<McpVar> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (raw, value) in record.and_then(Value::as_object).into_iter().flatten() {
        let (name, Some(value)) = (raw.trim(), value.as_str()) else {
            continue;
        };
        if name.is_empty() || !seen.insert(key(name, header)) {
            continue;
        }
        if value.is_empty() {
            out.push(plain(name, String::new()));
        } else if let Some(value) = reference(value) {
            out.push(plain(name, value));
        } else {
            enter.push(if header {
                format!("{name} header")
            } else {
                name.to_owned()
            });
            out.push(McpVar {
                sensitive: true,
                ..plain(name, String::new())
            });
        }
    }
    out
}

fn key(name: &str, header: bool) -> String {
    if header {
        name.to_lowercase()
    } else {
        name.to_owned()
    }
}

/// One entry per name, the first winning: a value written out beats one passed through.
fn first_by_name(vars: Vec<McpVar>, header: bool) -> Vec<McpVar> {
    let mut seen = HashSet::new();
    vars.into_iter()
        .filter(|v| seen.insert(key(&v.name, header)))
        .collect()
}

/// Names that say their value is a secret. T3 shows arguments and addresses as written; a token
/// passed there is as secret as one in `env`, so Ochre leaves it behind too.
fn names_a_secret(name: &str) -> bool {
    let name = name.to_lowercase().replace(['-', '_'], "");
    [
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "accesskey",
        "auth",
        "credential",
        "privatekey",
        "bearer",
    ]
    .iter()
    .any(|word| name.contains(word))
        || name == "key"
        || name == "pat"
        || name == "header"
}

/// Values that are secrets by their look, wherever they stand.
fn looks_secret(value: &str) -> bool {
    const PREFIXES: [&str; 12] = [
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "eyJ",
        "Bearer ",
    ];
    PREFIXES.iter().any(|p| value.starts_with(p))
}

fn arguments(value: Option<&Value>, enter: &mut Vec<String>) -> Vec<String> {
    let args: Vec<&str> = value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    let mut secret_next: Option<&str> = None;
    for arg in args {
        let named = secret_next.take();
        if reference(arg).is_some() {
            out.push(arg.to_owned());
        } else if let Some(flag) = named.filter(|_| !arg.starts_with('-')) {
            enter.push(flag.to_owned());
            out.push(String::new());
        } else if let Some((flag, written)) = arg
            .split_once('=')
            .filter(|(flag, _)| names_a_secret(flag) && !flag.contains(['/', ':']))
        {
            if written.is_empty() || reference(written).is_some() {
                out.push(arg.to_owned());
            } else {
                enter.push(flag.to_owned());
                out.push(format!("{flag}="));
            }
        } else if looks_secret(arg) {
            enter.push(format!("argument {}", out.len() + 1));
            out.push(String::new());
        } else {
            if arg.starts_with('-') && names_a_secret(arg) {
                secret_next = Some(arg);
            }
            out.push(address(arg, enter));
        }
    }
    out
}

/// A URL without the sign-in or the secret query values written in it.
fn address(url: &str, enter: &mut Vec<String>) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, rest) = rest.split_at(end);
    let host = match host.rsplit_once('@') {
        Some((_, host)) => {
            enter.push("sign-in in the URL".to_owned());
            host
        }
        None => host,
    };
    let Some((path, query)) = rest.split_once('?') else {
        return format!("{scheme}://{host}{rest}");
    };
    let (query, fragment) = match query.split_once('#') {
        Some((query, fragment)) => (query, format!("#{fragment}")),
        None => (query, String::new()),
    };
    let query: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, value))
                if !value.is_empty()
                    && reference(value).is_none()
                    && (names_a_secret(name) || looks_secret(value)) =>
            {
                enter.push(format!("{name} in the URL"));
                format!("{name}=")
            }
            _ => pair.to_owned(),
        })
        .collect();
    format!("{scheme}://{host}{path}?{}{fragment}", query.join("&"))
}

fn dropped(entry: &Map<String, Value>, known: &[&str]) -> Vec<String> {
    entry
        .keys()
        .filter(|k| !known.contains(&k.as_str()))
        .cloned()
        .collect()
}

/// The `mcpServers` shape Claude, Cursor (Grok Build), Kiro, Antigravity and fx share.
fn json_entry(name: &str, entry: &Value, project: Option<&str>) -> Option<Found> {
    let entry = entry.as_object()?;
    let text = |k: &str| entry.get(k).and_then(Value::as_str);
    let mut values_to_enter = Vec::new();
    // `enabled` wins over `disabled` when both are set.
    let disabled = match entry.get("enabled") {
        Some(on) => *on == Value::Bool(false),
        None => entry.get("disabled") == Some(&Value::Bool(true)),
    };
    let transport = if let Some(command) = text("command") {
        Some(McpTransport::Stdio {
            command: command.to_owned(),
            args: arguments(entry.get("args"), &mut values_to_enter),
            env: variables(entry.get("env"), false, &mut values_to_enter),
        })
    } else {
        let url = text("url")
            .or_else(|| text("serverUrl"))
            .or_else(|| text("httpUrl"))?;
        match text("type") {
            Some("sse") => None,
            // A WebSocket server is not an HTTP one, and there is no transport for it.
            Some("ws") => return None,
            _ => Some(McpTransport::Http {
                oauth: None,
                url: address(url, &mut values_to_enter),
                headers: variables(entry.get("headers"), true, &mut values_to_enter),
            }),
        }
    };
    Some(Found {
        name: name.to_owned(),
        transport,
        values_to_enter,
        dropped: dropped(
            entry,
            &[
                "type",
                "command",
                "args",
                "env",
                "url",
                "serverUrl",
                "httpUrl",
                "headers",
                "disabled",
                "enabled",
            ],
        ),
        disabled,
        project: project.map(str::to_owned),
    })
}

fn json_servers(servers: Option<&Value>, project: Option<&str>) -> Vec<Found> {
    servers
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, entry)| json_entry(name, entry, project))
        .collect()
}

/// A JSON (or JSONC) file with a top-level `mcpServers`.
fn parse_json(text: &str) -> Vec<Found> {
    ochre_wire::themes::vscode::parse_jsonc(text)
        .map(|file| json_servers(file.get("mcpServers"), None))
        .unwrap_or_default()
}

/// Claude's `.claude.json`: user servers, then each project's own.
fn parse_claude(text: &str) -> Vec<Found> {
    let Some(file) = ochre_wire::themes::vscode::parse_jsonc(text) else {
        return Vec::new();
    };
    let mut out = json_servers(file.get("mcpServers"), None);
    for (folder, project) in file
        .get("projects")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        out.extend(json_servers(project.get("mcpServers"), Some(folder)));
    }
    out
}

/// Codex's `config.toml` `[mcp_servers.<name>]` tables.
fn parse_codex(text: &str) -> Vec<Found> {
    let Ok(file) = toml::from_str::<Value>(text) else {
        return Vec::new();
    };
    let servers = file.get("mcp_servers").and_then(Value::as_object);
    servers
        .into_iter()
        .flatten()
        .filter_map(|(name, entry)| codex_entry(name, entry.as_object()?))
        .collect()
}

fn codex_entry(name: &str, entry: &Map<String, Value>) -> Option<Found> {
    let text = |k: &str| entry.get(k).and_then(Value::as_str);
    let mut values_to_enter = Vec::new();
    let transport = if let Some(command) = text("command") {
        let args = arguments(entry.get("args"), &mut values_to_enter);
        let mut env = variables(entry.get("env"), false, &mut values_to_enter);
        // Names Codex passes on from its own environment, skipping unset ones: an empty default
        // keeps one of them from leaving the whole server out. Codex also takes `{ name, source }`.
        env.extend(
            entry
                .get("env_vars")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| item.as_str().or_else(|| item.get("name")?.as_str()))
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(|name| plain(name, format!("${{{name}:-}}"))),
        );
        McpTransport::Stdio {
            command: command.to_owned(),
            args,
            env: first_by_name(env, false),
        }
    } else {
        let url = address(text("url")?, &mut values_to_enter);
        let mut headers = variables(entry.get("http_headers"), true, &mut values_to_enter);
        if let Some(bearer) = text("bearer_token_env_var")
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            headers.push(plain("Authorization", format!("Bearer ${{{bearer}}}")));
        }
        headers.extend(
            entry
                .get("env_http_headers")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(header, variable)| {
                    let (header, variable) = (header.trim(), variable.as_str()?.trim());
                    (!header.is_empty() && !variable.is_empty())
                        .then(|| plain(header, format!("${{{variable}:-}}")))
                }),
        );
        McpTransport::Http {
            oauth: None,
            url,
            headers: first_by_name(headers, true),
        }
    };
    Some(Found {
        name: name.to_owned(),
        transport: Some(transport),
        values_to_enter,
        dropped: dropped(
            entry,
            &[
                "command",
                "args",
                "env",
                "env_vars",
                "url",
                "bearer_token_env_var",
                "http_headers",
                "env_http_headers",
                "enabled",
            ],
        ),
        disabled: entry.get("enabled") == Some(&Value::Bool(false)),
        project: None,
    })
}

type Parse = fn(&str) -> Vec<Found>;

/// The files to read. `claude` and `codex` are the agents' folders, `None` for one that is off.
struct Places {
    home: PathBuf,
    /// The folder that holds `.claude.json`.
    claude: Option<PathBuf>,
    codex: Option<PathBuf>,
    fx: PathBuf,
}

impl Places {
    fn files(&self) -> Vec<(&'static str, PathBuf, Parse)> {
        let mut files: Vec<(&'static str, PathBuf, Parse)> = Vec::new();
        if let Some(dir) = &self.claude {
            files.push(("Claude", dir.join(".claude.json"), parse_claude));
        }
        if let Some(dir) = &self.codex {
            files.push(("Codex", dir.join("config.toml"), parse_codex));
        }
        let at = |parts: &[&str]| parts.iter().fold(self.home.clone(), |p, part| p.join(part));
        files.extend([
            (
                "Grok Build",
                at(&[".cursor", "mcp.json"]),
                parse_json as Parse,
            ),
            ("Kiro", at(&[".kiro", "settings", "mcp.json"]), parse_json),
            (
                "Antigravity",
                at(&[".gemini", "antigravity", "mcp_config.json"]),
                parse_json,
            ),
            ("fx", self.fx.join("mcp.json"), parse_json),
        ]);
        files
    }

    fn list(&self) -> Vec<AgentMcpServer> {
        let mut out: Vec<AgentMcpServer> = Vec::new();
        for (agent, path, parse) in self.files() {
            // A missing or unreadable file names none.
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for found in parse(text.trim_start_matches('\u{feff}')) {
                let source = AgentMcpSource {
                    agent: agent.to_owned(),
                    file: self.tilde(&path.to_string_lossy()),
                    project: found.project.as_deref().map(|p| self.tilde(p)),
                    disabled: found.disabled,
                };
                // The same server in several files is listed once, with each it came from.
                let same = out
                    .iter_mut()
                    .find(|s| s.name == found.name && s.transport == found.transport);
                if let Some(listed) = same {
                    listed.sources.push(source);
                    for setting in found.dropped {
                        if !listed.dropped.contains(&setting) {
                            listed.dropped.push(setting);
                        }
                    }
                } else {
                    out.push(AgentMcpServer {
                        name: found.name,
                        transport: found.transport,
                        values_to_enter: found.values_to_enter,
                        dropped: found.dropped,
                        sources: vec![source],
                    });
                }
            }
        }
        out
    }

    fn tilde(&self, file: &str) -> String {
        let home = self.home.to_string_lossy();
        match file.strip_prefix(home.as_ref()) {
            Some("") => "~".to_owned(),
            Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
            _ => file.to_owned(),
        }
    }
}

/// The environment an agent starts with decides where it keeps its config.
fn moved(env: &BTreeMap<String, String>, variable: &str) -> Option<PathBuf> {
    let value = env
        .get(variable)
        .cloned()
        .or_else(|| std::env::var(variable).ok())?;
    let value = value.trim();
    (!value.is_empty()).then(|| crate::paths::expand_home(value))
}

/// The servers Codex's own config defines, with the environment its session starts with.
pub(crate) fn codex_names(env: &BTreeMap<String, String>) -> HashSet<String> {
    let dir = moved(env, "CODEX_HOME").unwrap_or_else(|| crate::paths::expand_home("~/.codex"));
    std::fs::read_to_string(dir.join("config.toml"))
        .map(|text| parse_codex(&text).into_iter().map(|f| f.name).collect())
        .unwrap_or_default()
}

impl crate::Ochre {
    /// Every MCP server the agents' own config files name.
    pub async fn agent_mcp_servers(&self) -> Result<Vec<AgentMcpServer>, crate::OchreError> {
        use ochre_core::ProviderKind;
        let settings = self.settings();
        let home = crate::paths::expand_home("~");
        let on = |kind| Some(settings.provider(kind)).filter(|p| p.enabled);
        let places = Places {
            // Without CLAUDE_CONFIG_DIR, Claude keeps .claude.json in the home folder itself.
            claude: on(ProviderKind::ClaudeCode)
                .map(|p| moved(&p.env, "CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.clone())),
            codex: on(ProviderKind::Codex)
                .map(|p| moved(&p.env, "CODEX_HOME").unwrap_or_else(|| home.join(".codex"))),
            fx: moved(&BTreeMap::new(), "FX_HOME").unwrap_or_else(|| home.join(".fx")),
            home,
        };
        tokio::task::spawn_blocking(move || places.list())
            .await
            .map_err(|e| ochre_core::CommandError::Invalid(e.to_string()).into())
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use std::path::Path;

    fn write(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn places(home: &Path) -> Places {
        Places {
            home: home.to_path_buf(),
            claude: Some(home.to_path_buf()),
            codex: Some(home.join(".codex")),
            fx: home.join(".fx"),
        }
    }

    #[test]
    fn servers_are_found_in_every_agents_file_and_no_secret_or_file_is_touched() {
        let home = tempfile::tempdir().unwrap();
        let claude = r#"{
            // comments are fine
            "mcpServers": {
                "docs": { "command": "npx", "args": ["-y", "docs", "--api-key", "SECRET-arg", "--token=SECRET-eq"],
                          "env": { "DOCS_KEY": "SECRET-env", "REF": "${env:DOCS_REF}", "EMPTY": "", " ": "SECRET-blank",
                                   "FALLBACK": "${X:-SECRET-default}" }, "timeout": 5 },
                "live": { "type": "ws", "url": "wss://x" },
                "old": { "type": "sse", "url": "https://old" }
            },
            "projects": { "C:/work/app": { "mcpServers": {
                "api": { "type": "http", "url": "https://me:SECRET-user@api.dev/mcp?api_key=SECRET-query&team=a",
                         "headers": { "Authorization": "Bearer SECRET-header", "authorization": "SECRET-twice", "X-Org": "${ORG}" } }
            } } }
        }"#;
        write(home.path(), ".claude.json", claude);
        let codex = r#"
            [mcp_servers.docs]
            command = "npx"
            args = ["other"]
            env_vars = ["PATHY", { name = "TABLE", source = "local" }]
            enabled = false
            startup_timeout_sec = 9
            [mcp_servers.hosted]
            url = "https://h.dev/mcp"
            bearer_token_env_var = "H_TOKEN"
            env_http_headers = { "X-Team" = "TEAM" }
        "#;
        write(home.path(), ".codex/config.toml", codex);
        write(
            home.path(),
            ".cursor/mcp.json",
            r#"{"mcpServers":{"same":{"command":"same","cwd":"/x"}}}"#,
        );
        write(
            home.path(),
            ".kiro/settings/mcp.json",
            r#"{"mcpServers":{"same":{"command":"same","disabled":true,"autoApprove":[]}}}"#,
        );
        write(
            home.path(),
            ".gemini/antigravity/mcp_config.json",
            "{ not json",
        );
        let found = places(home.path()).list();

        let json = serde_json::to_string(&found).unwrap();
        assert!(!json.contains("SECRET"), "{json}");
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["docs", "old", "api", "docs", "hosted", "same"]);

        let docs = &found[0];
        assert_eq!(
            docs.values_to_enter,
            ["--api-key", "--token", "DOCS_KEY", "FALLBACK"]
        );
        assert_eq!(docs.dropped, ["timeout"]);
        let Some(McpTransport::Stdio { args, env, .. }) = &docs.transport else {
            panic!("{docs:?}")
        };
        assert_eq!(args, &["-y", "docs", "--api-key", "", "--token="]);
        let env: Vec<(&str, &str, bool)> = env
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_str(), v.sensitive))
            .collect();
        assert_eq!(
            env,
            [
                ("DOCS_KEY", "", true),
                ("EMPTY", "", false),
                ("FALLBACK", "", true),
                ("REF", "${DOCS_REF}", false),
            ]
        );
        assert_eq!(found[1].transport, None, "SSE is listed, not offered");

        let api = &found[2];
        assert_eq!(api.sources[0].project.as_deref(), Some("C:/work/app"));
        let Some(McpTransport::Http { url, headers, .. }) = &api.transport else {
            panic!("{api:?}")
        };
        assert_eq!(url, "https://api.dev/mcp?api_key=&team=a");
        assert_eq!(headers.len(), 2, "one Authorization whatever its case");

        assert!(found[3].sources[0].disabled);
        let Some(McpTransport::Stdio { env, .. }) = &found[3].transport else {
            panic!()
        };
        assert_eq!(env[0].value, "${PATHY:-}");
        assert_eq!(env[1].value, "${TABLE:-}");
        let Some(McpTransport::Http { headers, .. }) = &found[4].transport else {
            panic!()
        };
        assert_eq!(headers[0].value, "Bearer ${H_TOKEN}");
        assert_eq!(headers[1].value, "${TEAM:-}");

        let same = &found[5];
        let from: Vec<(&str, bool)> = same
            .sources
            .iter()
            .map(|s| (s.agent.as_str(), s.disabled))
            .collect();
        assert_eq!(from, [("Grok Build", false), ("Kiro", true)]);
        assert_eq!(same.dropped, ["cwd", "autoApprove"]);
        assert!(same.sources[0].file.starts_with('~'));

        assert_eq!(
            std::fs::read_to_string(home.path().join(".claude.json")).unwrap(),
            claude
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join(".codex/config.toml")).unwrap(),
            codex
        );
    }

    #[test]
    fn an_agent_that_is_off_or_elsewhere_is_read_where_it_is() {
        let home = tempfile::tempdir().unwrap();
        write(
            home.path(),
            ".claude.json",
            r#"{"mcpServers":{"a":{"command":"a"}}}"#,
        );
        let off = Places {
            claude: None,
            ..places(home.path())
        };
        assert!(off.list().is_empty());
        let env = BTreeMap::from([("CLAUDE_CONFIG_DIR".to_owned(), "~/work".to_owned())]);
        assert_eq!(
            moved(&env, "CLAUDE_CONFIG_DIR"),
            Some(crate::paths::expand_home("~/work"))
        );
    }
}
