//! The engine's side of T3's agent tools: listing what a thread gets (`tools.list`), a thread's
//! own switches, and the MCP server edits T3's `t3_mcp_servers_read` / `t3_mcp_server_update`
//! tools make.

use ochre_core::{Command, CommandError, ProjectId, ThreadId, ToolOverrides};
use serde_json::{Value, json};

use super::{Ochre, OchreError};
use crate::tools::{McpServer, McpTransport, McpVar, ProjectMcpServer};

pub use ochre_wire::tools::{ListedSkill, ToolsList};

impl Ochre {
    /// The MCP servers and skills a thread gets, or a project's new threads (T3's `tools.list`).
    pub fn tools_list(
        &self,
        thread_id: Option<&ThreadId>,
        project_id: Option<&ProjectId>,
    ) -> ToolsList {
        let (project, overrides) = self.read(|s| match thread_id.and_then(|t| s.threads.get(t)) {
            Some(t) => (Some(t.project_id.clone()), t.tool_overrides.clone()),
            None => (project_id.cloned(), ToolOverrides::default()),
        });
        let settings = self.settings();
        let project = project.map(|p| p.as_str().to_owned()).unwrap_or_default();
        let disabled: Vec<String> = crate::tools::project_disabled_skills(&settings, &project)
            .into_iter()
            .map(|s| s.to_lowercase())
            .collect();
        let known = self.catalog().map(|c| c.skills).unwrap_or_default();
        let skills = crate::tools::unique_skills(&known)
            .into_iter()
            .map(|name| {
                let settings_enabled = !disabled.contains(&name.to_lowercase());
                let enabled = overrides
                    .skills
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&name))
                    .map_or(settings_enabled, |(_, v)| *v);
                ListedSkill {
                    name,
                    settings_enabled,
                    enabled,
                }
            })
            .collect();
        ToolsList {
            mcp_servers: crate::tools::list_servers(&settings, &project, &overrides),
            skills,
        }
    }

    /// Replaces the thread's own MCP server and skill switches (T3's
    /// `thread.tool-overrides.set`); refused while it works, and its next turn starts a fresh
    /// session.
    pub async fn set_thread_tool_overrides(
        &self,
        thread_id: &ThreadId,
        overrides: ToolOverrides,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::SetThreadToolOverrides {
            thread_id: thread_id.clone(),
            overrides,
        })
        .await
    }

    /// T3's `t3_mcp_servers_read`: the servers the settings give agents, or with a project its
    /// own entries; a secret shows as `{ "stored": true }`.
    pub fn mcp_servers_read(&self, project_id: Option<&ProjectId>) -> Value {
        let settings = self.settings();
        let store = self.secrets();
        let owner = crate::secrets::owner(project_id.map(ProjectId::as_str));
        let vars = |server: &str, vars: &[McpVar], header: bool| -> Value {
            vars.iter()
                .map(|v| {
                    let value = if v.sensitive {
                        let name = crate::secrets::mcp_name(&owner, server, header, &v.name);
                        let stored = !v.value.is_empty()
                            || (v.value_redacted && matches!(store.get(&name), Ok(Some(_))));
                        json!({ "stored": stored })
                    } else {
                        json!(v.value)
                    };
                    (v.name.clone(), value)
                })
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        let shape = |server: &str, enabled: bool, t: Option<&McpTransport>| {
            let mut v = json!({ "enabled": enabled });
            match t {
                Some(McpTransport::Stdio { command, args, env }) => {
                    v["command"] = json!(command);
                    v["args"] = json!(args);
                    v["env"] = vars(server, env, false);
                }
                Some(McpTransport::Http {
                    url,
                    headers,
                    oauth,
                }) => {
                    v["url"] = json!(url);
                    v["headers"] = vars(server, headers, true);
                    if let Some(o) = oauth {
                        let secret = o.client_secret.iter().map(|s| {
                            let name = crate::secrets::client_secret_name(&owner, server);
                            !s.value.is_empty()
                                || (s.value_redacted && matches!(store.get(&name), Ok(Some(_))))
                        });
                        v["oauth"] = json!({ "client_id": o.client_id });
                        for stored in secret {
                            v["oauth"]["client_secret"] = json!({ "stored": stored });
                        }
                    }
                }
                None => {}
            }
            v
        };
        let servers: serde_json::Map<String, Value> = match project_id {
            Some(p) => settings
                .project_overrides
                .get(p.as_str())
                .map(|o| {
                    o.mcp_servers
                        .iter()
                        .map(|(k, s)| (k.clone(), shape(k, s.enabled, s.transport.as_ref())))
                        .collect()
                })
                .unwrap_or_default(),
            None => settings
                .mcp_servers
                .iter()
                .map(|(k, s)| (k.clone(), shape(k, s.enabled, Some(&s.transport))))
                .collect(),
        };
        json!({ "servers": servers })
    }

    /// T3's `t3_mcp_server_update`: adds, replaces or (with `server: null`) removes an MCP server
    /// the settings give agents; with a project, its own entry, where `{ enabled }` alone
    /// switches the inherited server. Values are saved as written (not secret);
    /// `{ "stored": true }` keeps a stored secret.
    pub fn mcp_server_update(
        &self,
        project_id: Option<&ProjectId>,
        name: &str,
        server: Option<&Value>,
    ) -> Result<(), OchreError> {
        self.mcp_server_save(project_id, None, name, server, false)
    }

    /// The Tools page's save: as [`Ochre::mcp_server_update`], and `{ "secret": value }` stores
    /// a typed value as a secret; `previous` is the name being edited, so a rename keeps its
    /// secrets and drops the old entry in the same save.
    pub fn mcp_server_save(
        &self,
        project_id: Option<&ProjectId>,
        previous: Option<&str>,
        name: &str,
        server: Option<&Value>,
        typed_secrets: bool,
    ) -> Result<(), OchreError> {
        crate::tools::check_name(name).map_err(CommandError::Invalid)?;
        let mut settings = self.settings();
        let from = previous.unwrap_or(name);
        let previous_transport: Option<McpTransport> = match project_id {
            Some(p) => settings
                .project_overrides
                .get(p.as_str())
                .and_then(|o| o.mcp_servers.get(from))
                .and_then(|s| s.transport.clone()),
            None => settings.mcp_servers.get(from).map(|s| s.transport.clone()),
        };
        let entry = match server {
            None | Some(Value::Null) => None,
            Some(v) => {
                let enabled = v["enabled"].as_bool().unwrap_or(true);
                let transport =
                    transport_from(v, from, previous_transport.as_ref(), typed_secrets)?;
                Some((enabled, transport))
            }
        };
        if from != name {
            match project_id {
                Some(p) => {
                    if let Some(o) = settings.project_overrides.get_mut(p.as_str()) {
                        o.mcp_servers.remove(from);
                    }
                }
                None => {
                    settings.mcp_servers.remove(from);
                }
            }
        }
        match project_id {
            Some(p) => {
                let o = settings
                    .project_overrides
                    .entry(p.as_str().to_owned())
                    .or_default();
                match entry {
                    None => {
                        o.mcp_servers.remove(name);
                    }
                    Some((enabled, transport)) => {
                        o.mcp_servers
                            .insert(name.to_owned(), ProjectMcpServer { enabled, transport });
                    }
                }
                if o.is_empty() {
                    settings.project_overrides.remove(p.as_str());
                }
            }
            None => match entry {
                None => {
                    settings.mcp_servers.remove(name);
                }
                Some((enabled, Some(transport))) => {
                    settings
                        .mcp_servers
                        .insert(name.to_owned(), McpServer { enabled, transport });
                }
                Some((enabled, None)) => match settings.mcp_servers.get_mut(name) {
                    Some(s) => s.enabled = enabled,
                    None => {
                        return Err(CommandError::Invalid(
                            "A server needs `command` or `url`.".into(),
                        )
                        .into());
                    }
                },
            },
        }
        self.update_settings(settings)
    }
}

/// A transport from T3's server shape: `command` (+ `args`, `env`) or `url` (+ `headers`, and
/// `oauth` with `client_id` and `client_secret`), or
/// none for a bare `{ enabled }`. A value is a string saved as written, `{ "stored": true }`
/// (optionally `"as"`, the variable's name before an edit) to keep a stored secret, or with
/// `typed_secrets` `{ "secret": value }`.
fn transport_from(
    v: &Value,
    server: &str,
    previous: Option<&McpTransport>,
    typed_secrets: bool,
) -> Result<Option<McpTransport>, OchreError> {
    let kept = |name: &str, header: bool| -> Option<McpVar> {
        let secret = match previous {
            Some(McpTransport::Http { oauth: Some(o), .. }) if !header => &o.client_secret,
            _ => &None,
        };
        let vars = match previous {
            Some(McpTransport::Http { .. }) if !header => secret.as_slice(),
            Some(McpTransport::Stdio { env, .. }) if !header => env.as_slice(),
            Some(McpTransport::Http { headers, .. }) if header => headers.as_slice(),
            _ => &[],
        };
        vars.iter()
            .find(|x| x.name == name && x.sensitive && (x.value_redacted || !x.value.is_empty()))
            .cloned()
    };
    let invalid = |m: String| -> OchreError { CommandError::Invalid(m).into() };
    let var = |name: &str, value: &Value, header: bool| -> Result<McpVar, OchreError> {
        let plain = |value: String, sensitive: bool| McpVar {
            name: name.to_owned(),
            value,
            sensitive,
            ..Default::default()
        };
        Ok(match value {
            Value::String(s) => plain(s.clone(), false),
            Value::Object(o) if o.get("stored").and_then(Value::as_bool) == Some(true) => {
                let was = o.get("as").and_then(Value::as_str).unwrap_or(name);
                let mut var = kept(was, header)
                    .ok_or_else(|| invalid(format!("No secret is stored for {name}.")))?;
                var.stored_as = Some((server.to_owned(), was.to_owned()));
                name.clone_into(&mut var.name);
                var
            }
            Value::Object(o) if typed_secrets && o.contains_key("secret") => {
                plain(o["secret"].as_str().unwrap_or_default().to_owned(), true)
            }
            Value::Object(o) if o.contains_key("secretRef") || o.contains_key("secret_ref") => {
                return Err(invalid(
                    "A `secretRef` can only be used from the thread that asked for it.".into(),
                ));
            }
            _ => {
                return Err(invalid(format!(
                    "{name}: give a string, or {{ \"stored\": true }} to keep a stored secret."
                )));
            }
        })
    };
    let vars = |field: &str, header: bool| -> Result<Vec<McpVar>, OchreError> {
        v[field]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| var(name, value, header))
            .collect()
    };
    if let Some(command) = v["command"].as_str() {
        if command.trim().is_empty() {
            return Err(CommandError::Invalid("`command` is empty.".into()).into());
        }
        let args = v["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        return Ok(Some(McpTransport::Stdio {
            command: command.trim().to_owned(),
            args,
            env: vars("env", false)?,
        }));
    }
    if let Some(url) = v["url"].as_str() {
        if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("${")) {
            return Err(
                CommandError::Invalid("`url` must start with http:// or https://.".into()).into(),
            );
        }
        let oauth = match &v["oauth"] {
            Value::Null => None,
            o => {
                let client_id = o["client_id"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                if client_id.is_empty() {
                    return Err(invalid("`oauth` needs a `client_id`.".into()));
                }
                let mut client_secret = match o.get(crate::tools::CLIENT_SECRET) {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(var(crate::tools::CLIENT_SECRET, value, false)?),
                };
                // Unlike a header, a client's secret is one however it was given.
                if let Some(s) = &mut client_secret {
                    s.sensitive = s.sensitive || !s.value.contains("${");
                }
                Some(crate::tools::McpOAuth {
                    client_id,
                    client_secret: client_secret
                        .filter(|s| s.value_redacted || !s.value.is_empty()),
                })
            }
        };
        return Ok(Some(McpTransport::Http {
            url: url.trim().to_owned(),
            headers: vars("headers", true)?,
            oauth,
        }));
    }
    Ok(None)
}
