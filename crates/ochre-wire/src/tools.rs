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
        /// A client the user registered with the server, for servers such as Google's that do not
        /// let an agent register one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth: Option<McpOAuth>,
    },
}

/// The variable name a client's secret is kept under.
pub const CLIENT_SECRET: &str = "client_secret";

/// T3's `McpServerOAuth`. The agents sign in themselves, so it has no issuer or token endpoint,
/// which only T3's own sign-in reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpOAuth {
    pub client_id: String,
    /// Named [`CLIENT_SECRET`]; kept as a sensitive variable is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<McpVar>,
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

/// One agent config file that names a server (T3's `AgentMcpServerSource`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMcpSource {
    pub agent: String,
    pub file: String,
    /// The folder of the one project it applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

/// `agent_mcp_servers`: a server an agent loads from its own config. A value written there is
/// never part of it, only the name of what the user enters again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMcpServer {
    pub name: String,
    /// `None` for an SSE server, which Ochre cannot run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<McpTransport>,
    #[serde(default)]
    pub values_to_enter: Vec<String>,
    /// Settings Ochre keeps no place for, such as a working folder or timeouts.
    #[serde(default)]
    pub dropped: Vec<String>,
    pub sources: Vec<AgentMcpSource>,
}

/// The longest name `mcp_server_save` takes.
const SERVER_NAME_MAX: usize = 48;

fn name_base(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let base: String = out
        .trim_start_matches(|c: char| !c.is_ascii_lowercase())
        .trim_end_matches('-')
        .chars()
        .take(SERVER_NAME_MAX)
        .collect();
    if base.is_empty() {
        "server".to_owned()
    } else {
        base
    }
}

fn numbered(base: &str, n: usize) -> String {
    let suffix = format!("-{n}");
    let cut = base.len().min(SERVER_NAME_MAX - suffix.len());
    format!("{}{suffix}", &base[..cut])
}

fn reserved(name: &str) -> bool {
    matches!(name, "ochre" | "ochre-direct")
}

/// T3's `suggestMcpServerName`: a name Ochre takes for a server an agent calls `name`, unused.
pub fn suggest_server_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = name_base(name);
    let free = |candidate: &String| !taken(candidate) && !reserved(candidate);
    std::iter::once(base.clone())
        .chain((2..).map(|n| numbered(&base, n)))
        .find(free)
        .unwrap_or(base)
}

impl AgentMcpServer {
    /// T3's `isAgentMcpServerInT3`: Ochre has it at the same address and variables under this
    /// name, or the `-<n>` name an import picks. A written value cannot be compared.
    pub fn is_added(&self, name: &str, saved: &McpTransport) -> bool {
        let Some(found) = &self.transport else {
            return false;
        };
        let base = name_base(&self.name);
        let named = name == base
            || name
                .rsplit_once('-')
                .and_then(|(_, n)| n.parse().ok())
                .is_some_and(|n: usize| n >= 2 && name == numbered(&base, n));
        // An argument left out of an import may be filled in, or gone from the saved ones.
        let same_args = |found: &[String], saved: &[String]| {
            if self.values_to_enter.is_empty() {
                return found == saved;
            }
            let blanks = found.iter().filter(|a| a.is_empty()).count();
            let mut kept = found.iter().filter(|a| !a.is_empty()).peekable();
            let mut extra = 0;
            for arg in saved {
                let same =
                    |f: &&String| arg == *f || (f.ends_with('=') && arg.starts_with(f.as_str()));
                if kept.next_if(same).is_none() {
                    extra += 1;
                }
            }
            kept.peek().is_none() && extra <= blanks
        };
        let (theirs, ours, header) = match (found, saved) {
            (
                McpTransport::Stdio { command, args, env },
                McpTransport::Stdio {
                    command: c,
                    args: a,
                    env: e,
                },
            ) if command == c && same_args(args, a) => (env, e, false),
            (
                McpTransport::Http { url, headers, .. },
                McpTransport::Http {
                    url: u, headers: h, ..
                },
            ) if url == u
                || self
                    .values_to_enter
                    .iter()
                    .any(|v| v.ends_with("in the URL")) =>
            {
                (headers, h, true)
            }
            _ => return false,
        };
        let same_name = |a: &str, b: &str| a == b || (header && a.eq_ignore_ascii_case(b));
        named
            && theirs.len() == ours.len()
            && theirs.iter().all(|v| {
                ours.iter().any(|own| {
                    same_name(&own.name, &v.name) && (v.sensitive || own.value == v.value)
                })
            })
    }
}

fn no_transport() -> McpTransport {
    McpTransport::Stdio {
        command: String::new(),
        args: vec![],
        env: vec![],
    }
}

/// The tool name an agent calls to show the user a message mid-turn (T3's `send_to_user`).
pub const SEND_TO_USER: &str = "send_to_user";
/// T3's `SEND_TO_USER_MAX_LENGTH`.
pub const SEND_TO_USER_MAX: usize = 4_000;

/// The Markdown a finished `send_to_user` call showed the user, which the timeline shows as the
/// agent's own words. `name` is the tool as the provider names it (`mcp__ochre__send_to_user`,
/// an imported T3 thread's `mcp__t3-code__send_to_user`, or a bare name); `output` its result.
pub fn sent_message(name: &str, output: &str) -> Option<String> {
    if name != SEND_TO_USER && !name.ends_with(&format!("__{SEND_TO_USER}")) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    let text = value
        .get("sent_message")
        .or_else(|| value.get("sentMessage"))?
        .as_str()?;
    (!text.trim().is_empty() && text.chars().count() <= SEND_TO_USER_MAX).then(|| text.to_owned())
}

#[cfg(test)]
mod agent_server_tests {
    use super::*;

    #[test]
    fn an_import_gets_a_name_ochre_takes_and_is_known_under_it_later() {
        let taken = |n: &str| n == "docs" || n == "docs-2";
        assert_eq!(suggest_server_name("Docs", taken), "docs-3");
        assert_eq!(suggest_server_name("9 My Server!", |_| false), "my-server");
        assert_eq!(suggest_server_name("ochre", |_| false), "ochre-2");
        assert_eq!(suggest_server_name("\u{65e5}", |_| false), "server");
        let long = "a".repeat(60);
        assert_eq!(
            suggest_server_name(&long, |n| n.len() == 48 && !n.contains('-')).len(),
            48
        );

        let env = |value: &str, sensitive| {
            vec![McpVar {
                name: "KEY".into(),
                value: value.into(),
                sensitive,
                ..Default::default()
            }]
        };
        let run = |arg: &str, env| McpTransport::Stdio {
            command: "npx".into(),
            args: vec![arg.into()],
            env,
        };
        let found = AgentMcpServer {
            name: "Docs".into(),
            transport: Some(run("docs", env("", true))),
            values_to_enter: vec!["KEY".into()],
            dropped: vec![],
            sources: vec![],
        };
        let saved = run("docs", env("", true));
        assert!(found.is_added("docs", &saved) && found.is_added("docs-2", &saved));
        assert!(!found.is_added("other", &saved) && !found.is_added("docs-1", &saved));
        assert!(!found.is_added("docs", &run("else", env("", true))));
        assert!(!found.is_added("docs", &run("docs", vec![])));

        // The key passed as an argument was left out, then typed in, or not.
        let args = |args: &[&str]| McpTransport::Stdio {
            command: "npx".into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            env: vec![],
        };
        let found = AgentMcpServer {
            transport: Some(args(&["docs", "--key", "", "--token="])),
            values_to_enter: vec!["--key".into(), "--token".into()],
            ..found
        };
        assert!(found.is_added("docs", &args(&["docs", "--key", "k", "--token=t"])));
        assert!(found.is_added("docs", &args(&["docs", "--key", "--token="])));
        assert!(!found.is_added("docs", &args(&["docs", "--token=t"])));
        assert!(!found.is_added("docs", &args(&["other", "docs", "--key", "k", "--token=t"])));
    }
}
