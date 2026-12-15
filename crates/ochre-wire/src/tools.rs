//!! The MCP server shapes the settings and the Tools page share.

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
