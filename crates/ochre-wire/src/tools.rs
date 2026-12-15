//! The MCP server shapes the settings and the Tools page share.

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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedServer {
    pub name: String,
    pub summary: String,
    pub defined_by: DefinedBy,
    /// On by the settings and the project, before the thread's switch.
    pub settings_enabled: bool,
    pub enabled: bool,
    #[serde(skip, default = "no_transport")]
    pub transport: McpTransport,
}

/// A skill a thread can use or not (T3's `tools.list` skill row).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedSkill {
    pub name: String,
    /// On by the settings and the project, before the thread's switch.
    pub settings_enabled: bool,
    pub enabled: bool,
}

/// What a thread (or a project's new threads) gets: T3's `tools.list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsList {
    pub mcp_servers: Vec<ListedServer>,
    pub skills: Vec<ListedSkill>,
}

/// `tools_list`: a thread's tools, or with no thread a project's new threads (or the settings').
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsListParams {
    #[serde(default)]
    pub thread_id: Option<ochre_core::ThreadId>,
    #[serde(default)]
    pub project_id: Option<ochre_core::ProjectId>,
}

/// `tools_list`'s answer: a listed server's transport is not part of its serialization (agents
/// read the list too), so it travels beside it, one per server in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsListed {
    pub list: ToolsList,
    pub transports: Vec<McpTransport>,
}

impl ToolsListed {
    pub fn new(mut list: ToolsList) -> Self {
        let transports = list
            .mcp_servers
            .iter_mut()
            .map(|s| s.transport.clone())
            .collect();
        Self { list, transports }
    }

    /// The list with each server's transport put back.
    pub fn into_list(self) -> ToolsList {
        let Self {
            mut list,
            transports,
        } = self;
        for (server, transport) in list.mcp_servers.iter_mut().zip(transports) {
            server.transport = transport;
        }
        list
    }
}

/// `mcp_server_save`: adds, replaces or (with no `server`) removes an MCP server; see the
/// engine's `mcp_server_save`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveServer {
    #[serde(default)]
    pub project_id: Option<ochre_core::ProjectId>,
    #[serde(default)]
    pub previous: Option<String>,
    pub name: String,
    #[serde(default)]
    pub server: Option<serde_json::Value>,
    /// `{ "secret": value }` stores a typed value as a secret (the Tools page does; agents do not).
    #[serde(default)]
    pub typed_secrets: bool,
}

fn no_transport() -> McpTransport {
    McpTransport::Stdio {
        command: String::new(),
        args: vec![],
        env: vec![],
    }
}
