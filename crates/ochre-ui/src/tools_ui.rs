//! Settings → Tools: the MCP servers and skills every agent session gets (T3's `mcpServers` and
//! `disabledSkills`, which T3 edits in `settings.json`; Ochre gives them a page).

use crate::broadcast::{TextArea, TextInput};
use crate::dialog::Dialog;
use crate::motion::Switch;
use ochre_i18n::{jsx, t};
use ochre_wire::tools::{AgentMcpServer, DefinedBy, McpTransport};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl};
use serde_json::{Value, json};

use crate::app::{AppState, Incoming};
use ochre_core::ThreadId;

/// The Add / Edit MCP server dialog.
pub(crate) struct ServerEditor {
    editing: Option<String>,
    name: TextEdit,
    /// 0 a command, 1 a URL.
    kind: usize,
    command: TextEdit,
    args: TextEdit,
    env: TextEdit,
    url: TextEdit,
    headers: TextEdit,
    /// The user registered a client with the server, and its id and secret.
    manual: bool,
    client_id: TextEdit,
    client_secret: TextEdit,
    /// A secret is stored, kept while nothing is typed over it.
    secret_saved: bool,
    /// The variables as loaded, in order: name and whether it was a secret.
    loaded: Vec<(String, bool)>,
    /// An agent's server being added, with what was left behind in its file.
    import: Option<AgentMcpServer>,
    error: Option<String>,
}

/// T3's `SECRET_REDACTED`: what a stored secret shows as.
const REDACTED: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

fn edit(text: &str) -> TextEdit {
    let mut e = TextEdit::default();
    e.replace_text(text);
    e
}

impl ServerEditor {
    fn new(name: Option<&str>, transport: Option<&McpTransport>) -> Self {
        let lines = |vars: &[ochre_wire::tools::McpVar], sep: &str| {
            vars.iter()
                .map(|v| {
                    let value = if v.sensitive {
                        REDACTED
                    } else {
                        v.value.as_str()
                    };
                    format!("{}{sep}{value}", v.name)
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let loaded = match transport {
            Some(McpTransport::Stdio { env: vars, .. })
            | Some(McpTransport::Http { headers: vars, .. }) => {
                vars.iter().map(|v| (v.name.clone(), v.sensitive)).collect()
            }
            None => vec![],
        };
        let (kind, command, args, env, url, headers) = match transport {
            Some(McpTransport::Stdio { command, args, env }) => (
                0,
                command.clone(),
                args.join("\n"),
                lines(env, "="),
                String::new(),
                String::new(),
            ),
            Some(McpTransport::Http { url, headers, .. }) => (
                1,
                String::new(),
                String::new(),
                String::new(),
                url.clone(),
                lines(headers, ": "),
            ),
            None => (
                0,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ),
        };
        let oauth = match transport {
            Some(McpTransport::Http { oauth, .. }) => oauth.clone(),
            _ => None,
        };
        let secret = oauth.as_ref().and_then(|o| o.client_secret.as_ref());
        ServerEditor {
            manual: oauth.is_some(),
            client_id: edit(oauth.as_ref().map_or("", |o| o.client_id.as_str())),
            // A `${NAME}` is not the secret itself, so it shows.
            client_secret: edit(
                secret
                    .filter(|s| !s.sensitive)
                    .map_or("", |s| s.value.as_str()),
            ),
            secret_saved: secret.is_some_and(|s| s.sensitive),
            editing: name.map(str::to_owned),
            name: edit(name.unwrap_or("")),
            kind,
            command: edit(&command),
            args: edit(&args),
            env: edit(&env),
            url: edit(&url),
            headers: edit(&headers),
            loaded,
            import: None,
            error: None,
        }
    }

    /// The Add dialog filled from an agent's config; what was written there is entered again.
    fn import(server: &AgentMcpServer, name: String) -> Self {
        let mut e = Self::new(None, server.transport.as_ref());
        // Nothing is stored under this name yet, so no field shows a kept secret.
        for field in [&mut e.env, &mut e.headers] {
            let text = field.text.replace(REDACTED, "");
            field.replace_text(&text);
        }
        e.loaded.clear();
        e.name.replace_text(&name);
        e.import = Some(server.clone());
        e
    }

    /// The server in the shape `mcp_server_save` takes: `••••••` keeps a stored secret (the
    /// variable at the same line when it was renamed); a typed value without `${…}` is stored
    /// as a secret unless the variable was plain before.
    fn server(&self) -> Value {
        let pairs = |text: &str, sep: char| -> serde_json::Map<String, Value> {
            text.lines()
                .filter_map(|l| l.split_once(sep))
                .map(|(k, v)| (k.trim(), v.trim()))
                .filter(|(k, _)| !k.is_empty())
                .enumerate()
                .map(|(i, (k, v))| {
                    let was = self.loaded.iter().find(|(n, _)| n == k);
                    let value = if v == REDACTED {
                        let at = was
                            .filter(|(_, secret)| *secret)
                            .or_else(|| self.loaded.get(i).filter(|(_, secret)| *secret))
                            .map_or(k, |(n, _)| n.as_str());
                        json!({ "stored": true, "as": at })
                    } else if v.is_empty() || v.contains("${") || was.is_some_and(|(_, s)| !s) {
                        json!(v)
                    } else {
                        json!({ "secret": v })
                    };
                    (k.to_owned(), value)
                })
                .collect()
        };
        if self.kind == 0 {
            json!({
                "command": self.command.text.trim(),
                "args": self.args.text.lines().map(str::trim).filter(|a| !a.is_empty()).collect::<Vec<_>>(),
                "env": pairs(&self.env.text, '='),
            })
        } else {
            let mut server =
                json!({ "url": self.url.text.trim(), "headers": pairs(&self.headers.text, ':') });
            if self.manual {
                server["oauth"] = json!({ "client_id": self.client_id.text.trim() });
                let typed = self.client_secret.text.trim();
                if typed.contains("${") {
                    server["oauth"]["client_secret"] = json!(typed);
                } else if !typed.is_empty() {
                    server["oauth"]["client_secret"] = json!({ "secret": typed });
                } else if self.secret_saved {
                    server["oauth"]["client_secret"] = json!({ "stored": true });
                }
            }
            server
        }
    }
}

fn editor(state: &mut AppState) -> &mut ServerEditor {
    state
        .server_editor
        .get_or_insert_with(|| ServerEditor::new(None, None))
}

/// The Tools page.
pub(crate) fn tools_page(
    state: &AppState,
    kit: &Kit,
    section: impl Fn(&Kit, &str, &str, Vec<El>) -> El,
    row_of: impl Fn(&Kit, &str, Option<&str>, El) -> El,
) -> El {
    let project = state.settings_project.clone();
    let list = state.tools_list(None, project.as_ref());
    let mut servers = vec![];
    for s in &list.mcp_servers {
        let name = s.name.clone();
        let on = s.enabled;
        let detail = match (&project, s.defined_by) {
            (Some(_), DefinedBy::Project) => {
                t!(
                    "{summary} \u{b7} Defined by this project",
                    summary = s.summary
                )
            }
            _ => s.summary.clone(),
        };
        let (edit_name, transport) = (s.name.clone(), s.transport.clone());
        let editable = project.is_none() || s.defined_by == DefinedBy::Project;
        let mut controls = row().gap(8.0).center_y();
        if editable {
            controls = controls.child(
                Button::new(jsx!("Edit"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| {
                        state.server_editor =
                            Some(ServerEditor::new(Some(&edit_name), Some(&transport)));
                    })
                    .build(kit)
                    .key(format!("settings-mcp-edit-{}", s.name)),
            );
        }
        controls = controls.child(
            Switch::new(on)
                .web()
                .label(t!("Use {model}", model = s.name))
                .hide_label()
                .on_toggle(move |state: &mut AppState| state.switch_mcp_server(&name, !on))
                .build(kit)
                .key(format!("settings-mcp-switch-{}", s.name)),
        );
        servers.push(row_of(kit, &s.name, Some(&detail), controls));
    }
    if servers.is_empty() {
        servers.push(
            el().w_full().padding(16.0).child(
                text(t!("No MCP servers yet. Add one to give it to every agent."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    servers.push(
        row().w_full().px(16.0).py(10.0).child(
            Button::new(t!("Add MCP server"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| {
                    state.server_editor = Some(ServerEditor::new(None, None))
                })
                .build(kit)
                .key("settings-mcp-add"),
        ),
    );
    let mut skills = vec![];
    for skill in &list.skills {
        let (name, on) = (skill.name.clone(), skill.enabled);
        skills.push(row_of(
            kit,
            &skill.name,
            None,
            Switch::new(on)
                .web()
                .label(t!("Use {model}", model = skill.name))
                .hide_label()
                .on_toggle(move |state: &mut AppState| state.switch_skill(&name, !on))
                .build(kit)
                .key(format!("settings-skill-{}", skill.name)),
        ));
    }
    if skills.is_empty() {
        skills.push(
            el().w_full().padding(16.0).child(
                text(t!("Skills appear once Claude Code has started a session."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    col()
        .w_full()
        .gap(24.0)
        .child(section(
            kit,
            &t!("MCP servers"),
            &t!("Servers every agent session gets, next to Ochre's own. Agents get a change when their next session starts."),
            servers,
        ))
        .children(
            project
                .is_none()
                .then(|| section(kit, &t!("Found in your agents"), &found_description(), found_rows(state, kit))),
        )
        .child(section(
            kit,
            &t!("Skills"),
            &t!("Skills agents may use. A turned-off skill is hidden from Claude Code; OpenCode has no way to hide one."),
            skills,
        ))
}

pub(crate) fn server_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(e) = &state.server_editor else {
        return;
    };
    let field = |label: &str| {
        text(label.to_owned())
            .font(kit.ty.small_medium)
            .color(kit.c.text_base)
    };
    let mut body = col()
        .w_full()
        .px(16.0)
        .gap(8.0)
        .child(field(&t!("Name")))
        .child(
            TextInput::new(&e.name)
                .label(t!("Name"))
                .placeholder("docs")
                .width(None)
                .on_edit(|state: &mut AppState| &mut editor(state).name)
                .build(kit)
                .key("mcp-name"),
        )
        .child(
            SegmentedControl::new(&[&t!("Command"), &t!("URL")], Some(e.kind))
                .label(t!("Transport"))
                .fit()
                .on_pick(|state: &mut AppState, i, _| editor(state).kind = i)
                .build(kit),
        );
    let help = |t: &str| {
        text(t.to_owned())
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap()
    };
    if e.kind == 0 {
        body = body
            .child(field(&t!("Command")))
            .child(
                TextInput::new(&e.command)
                    .label(t!("Command"))
                    .placeholder("npx")
                    .width(None)
                    .on_edit(|state: &mut AppState| &mut editor(state).command)
                    .build(kit)
                    .key("mcp-command"),
            )
            .child(field(&t!("Arguments")))
            .child(
                TextArea::new(&e.args)
                    .label(t!("Arguments"))
                    .placeholder("-y\n@modelcontextprotocol/server-everything")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|state: &mut AppState| &mut editor(state).args)
                    .build(kit)
                    .key("mcp-args"),
            )
            .child(help(&t!("One argument per line.")))
            .child(field(&t!("Environment")))
            .child(
                TextArea::new(&e.env)
                    .label(t!("Environment"))
                    .placeholder("API_KEY=${API_KEY}")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|state: &mut AppState| &mut editor(state).env)
                    .build(kit)
                    .key("mcp-env"),
            );
    } else {
        body = body
            .child(field(&t!("URL")))
            .child(
                TextInput::new(&e.url)
                    .label(t!("URL"))
                    .placeholder("https://example.com/mcp")
                    .width(None)
                    .on_edit(|state: &mut AppState| &mut editor(state).url)
                    .build(kit)
                    .key("mcp-url"),
            )
            .child(field(&t!("Headers")))
            .child(
                TextArea::new(&e.headers)
                    .label(t!("Headers"))
                    .placeholder("Authorization: Bearer ${TOKEN}")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|state: &mut AppState| &mut editor(state).headers)
                    .build(kit)
                    .key("mcp-headers"),
            );
        body = body
            .child(help(&jsx!("One Name: value per line. ${VAR} reads Ochre's environment; ${VAR:-default} falls back. A typed value is kept in Ochre's secret store and shows as \u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}.")))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(field(&jsx!("Client registration")).grow(1.0))
                    .child(
                        SegmentedControl::new(
                            &[&jsx!("Automatic"), &jsx!("Manual")],
                            Some(usize::from(e.manual)),
                        )
                        .label(t!("Client registration"))
                        .fit()
                        .on_pick(|state: &mut AppState, i, _| editor(state).manual = i == 1)
                        .build(kit)
                        .key("mcp-client"),
                    ),
            )
            .child(help(&if e.manual {
                jsx!("Use a client you registered with the server, for servers such as Google's that don't let agents register one.")
            } else {
                jsx!("The agent registers a client itself when the server signs in with OAuth and allows it.")
            }));
        if e.manual {
            body = body
                .child(field(&jsx!("Client ID")))
                .child(
                    TextInput::new(&e.client_id)
                        .label(jsx!("Client ID"))
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut editor(state).client_id)
                        .build(kit)
                        .key("mcp-client-id"),
                )
                .child(field(&jsx!("Client secret")))
                .child(
                    TextInput::new(&e.client_secret)
                        .label(jsx!("Client secret"))
                        .placeholder(if e.secret_saved {
                            t!("Saved. Type to replace it.")
                        } else {
                            t!("Only if the client has one")
                        })
                        .secure()
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut editor(state).client_secret)
                        .build(kit)
                        .key("mcp-client-secret"),
                );
        }
    }
    body = body
        .children((e.kind == 0).then(|| help(&jsx!("One KEY=value per line. ${VAR} reads Ochre's environment; ${VAR:-default} falls back. A typed value is kept in Ochre's secret store and shows as \u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}."))))
        .children(e.import.iter().flat_map(|server| {
            let mut notes = Vec::new();
            if !server.values_to_enter.is_empty() {
                notes.push(
                    text(t!(
                        "Enter these again, their values stay in the agent's config: {names}.",
                        names = server.values_to_enter.join(", ")
                    ))
                    .key("mcp-enter-again")
                    .font(kit.ty.small)
                    .color(kit.c.warning.fg)
                    .wrap(),
                );
            }
            if !server.dropped.is_empty() {
                notes.push(help(&t!(
                    "Ochre doesn't keep these settings: {settings}.",
                    settings = server.dropped.join(", ")
                )));
            }
            notes
        }))
        .children(e.error.clone().map(|error| {
            text(error)
                .key("mcp-error")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }));
    let mut footer = row().w_full().padding(16.0).gap(8.0).center_y();
    if e.editing.is_some() {
        footer = footer.child(
            Button::new(t!("Delete"))
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| state.delete_mcp_server())
                .build(kit)
                .key("mcp-delete"),
        );
    }
    footer = footer
        .child(el().grow(1.0))
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.server_editor = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Save server"))
                .on_press(|state: &mut AppState| state.save_mcp_server())
                .build(kit)
                .key("mcp-save"),
        );
    Dialog::new(
        "mcp-server",
        if e.editing.is_some() {
            t!("Edit MCP server")
        } else if let Some(server) = &e.import {
            t!("Add {server} to Ochre", server = server.name.clone())
        } else {
            t!("Add MCP server")
        },
    )
    .description(if e.import.is_some() {
        jsx!("Every agent gets it from Ochre. The agent's own config stays as it is.")
    } else if state.settings_project.is_some() {
        t!("This project's threads get it, on top of the servers every project gets.")
    } else {
        t!("Every agent session gets it, next to Ochre's own.")
    })
    .width(480.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.server_editor = None)
    .child(body)
    .child(footer)
    .build(kit, overlays);
}

fn found_description() -> String {
    jsx!(
        "Servers from your agents' own configs. Adding one copies it to Ochre without changing their files."
    )
}

/// What the last look at the agents' configs found.
#[derive(Default)]
pub(crate) enum FoundServers {
    #[default]
    Unasked,
    Asking,
    Read(Vec<AgentMcpServer>),
    Failed(String),
}

/// T3's `formatAgentSourcesCompact` and `formatAgentSourcesDetail`.
fn sources(server: &AgentMcpServer) -> (String, String) {
    let mut short: Vec<String> = Vec::new();
    let mut full: Vec<String> = Vec::new();
    for s in &server.sources {
        let (a, b) = match &s.project {
            None => (s.agent.clone(), format!("{} ({})", s.agent, s.file)),
            Some(project) => {
                let folder = project
                    .trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(project);
                (
                    format!("{} \u{b7} {folder}", s.agent),
                    format!("{} \u{b7} {project} ({})", s.agent, s.file),
                )
            }
        };
        if !short.contains(&a) {
            short.push(a);
        }
        if !full.contains(&b) {
            full.push(b);
        }
    }
    (short.join(", "), full.join("\n"))
}

/// T3's `AgentMcpServerRows`: what each agent's config names, and Add for what Ochre lacks.
fn found_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let note = |title: String, detail: Option<String>, control: El| {
        vec![crate::settings_view::plain_row(
            kit,
            &title,
            detail.as_deref(),
            control,
        )]
    };
    let servers = match &state.extra.found_servers {
        FoundServers::Unasked | FoundServers::Asking => {
            return note(
                jsx!("Reading your agents' configs…"),
                None,
                rune_kit::Spinner::new()
                    .size(14.0)
                    .color(kit.c.icon_muted)
                    .build(kit),
            );
        }
        FoundServers::Failed(error) => {
            return note(
                jsx!("Couldn't read your agents' configs"),
                Some(error.clone()),
                Button::new(jsx!("Try again"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| state.look_for_agent_servers())
                    .build(kit),
            );
        }
        FoundServers::Read(servers)
            if servers.is_empty() && state.settings.disabled_agent_mcp_servers.is_empty() =>
        {
            return note(
                jsx!("No MCP servers found"),
                Some(jsx!(
                    "None of Claude, Codex, Grok Build, Kiro, Antigravity or fx names one in its config."
                )),
                el(),
            );
        }
        FoundServers::Read(servers) => servers,
    };
    let ours = &state.settings.mcp_servers;
    let added = |s: &AgentMcpServer| ours.iter().any(|(name, o)| s.is_added(name, &o.transport));
    let mut listed: Vec<(u8, usize, &AgentMcpServer)> = servers
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let rank = if s.transport.is_none() {
                2
            } else {
                u8::from(added(s))
            };
            (rank, i, s)
        })
        .collect();
    listed.sort_by_key(|(rank, _, s)| (*rank, s.name.to_lowercase()));
    // One turned off may come from a file Ochre does not read, such as a plugin's.
    let unlisted: Vec<El> = state
        .settings
        .disabled_agent_mcp_servers
        .iter()
        .filter(|name| state.agent_server_off(name) && !servers.iter().any(|s| s.name == **name))
        .map(|name| {
            let back = name.clone();
            crate::settings_view::plain_row(
                kit,
                name,
                None,
                Button::new(t!(
                    "Turn on",
                    context = "lets agents load an MCP server again"
                ))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.switch_agent_server(&back, true))
                .build(kit)
                .key(format!("agent-mcp-on-{name}")),
            )
        })
        .collect();
    listed
        .into_iter()
        .map(|(rank, index, server)| {
            let (short, full) = sources(server);
            let quiet = |label: String, help: String| {
                text(label)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .help(help)
            };
            let off = state.agent_server_off(&server.name);
            let action = match rank {
                _ if off => {
                    let name = server.name.clone();
                    Button::new(t!(
                        "Turn on",
                        context = "lets agents load an MCP server again"
                    ))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| {
                        state.switch_agent_server(&name, true)
                    })
                    .build(kit)
                    .label(t!(
                        "Turn {server} back on for agents in Ochre",
                        server = server.name.as_str()
                    ))
                    .key(format!("agent-mcp-on-{index}"))
                }
                2 => quiet(
                    t!(
                        "Unsupported",
                        context = "agent MCP server uses unsupported transport"
                    ),
                    t!("Uses SSE, which Ochre doesn't support."),
                ),
                1 => row()
                    .gap(4.0)
                    .center_y()
                    .child(crate::view::glyph(
                        &crate::icons::CHECK,
                        14.0,
                        kit.c.icon_muted,
                    ))
                    .child(quiet(
                        t!(
                            "Added",
                            context = "agent MCP server already added to T3 Code"
                        ),
                        t!("Already in Ochre."),
                    )),
                _ => {
                    let import = server.clone();
                    Button::new(t!(
                        "Add",
                        context = "verb, adds an agent's MCP server to T3 Code"
                    ))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| {
                        let taken = &state.settings.mcp_servers;
                        let name = ochre_wire::tools::suggest_server_name(&import.name, |n| {
                            taken.contains_key(n)
                        });
                        state.server_editor = Some(ServerEditor::import(&import, name));
                    })
                    .build(kit)
                    .label(t!("Add {server} to Ochre", server = server.name.clone()))
                    .key(format!("agent-mcp-add-{index}"))
                }
            };
            let address = server
                .transport
                .as_ref()
                .map_or_else(|| jsx!("SSE transport"), McpTransport::summary);
            // Only Claude and Codex can be told to leave out a server of their own.
            let can_stop = !off
                && !state.settings.mcp_servers.contains_key(&server.name)
                && server
                    .sources
                    .iter()
                    .any(|s| !s.disabled && matches!(s.agent.as_str(), "Claude" | "Codex"));
            let stop = can_stop.then(|| {
                let name = server.name.clone();
                Button::new(t!("Turn off"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| {
                        state.switch_agent_server(&name, false)
                    })
                    .build(kit)
                    .label(t!(
                        "Turn off {server} for agents in Ochre",
                        server = server.name.as_str()
                    ))
                    .help(t!(
                        "Agents in Ochre will stop loading this server. The original config stays in place. You can turn it back on under Found in your agents."
                    ))
                    .key(format!("agent-mcp-off-{index}"))
            });
            let ink = if rank == 0 && !off {
                kit.c.text_base
            } else {
                kit.c.text_muted
            };
            row()
                .key(format!("agent-mcp-{index}"))
                .w_full()
                .min_h(42.0)
                .px(16.0)
                .py(6.0)
                .gap(16.0)
                .center_y()
                .child(
                    text(server.name.clone())
                        .font(kit.ty.ui_medium)
                        .color(ink)
                        .w(140.0)
                        .truncate(),
                )
                .child(
                    text(address)
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(short)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .max_w(150.0)
                        .truncate()
                        .help(full),
                )
                .children(stop)
                .child(action)
        })
        .chain(unlisted)
        .collect()
}

impl AppState {
    /// A server of the agents' own that Ochre's sessions skip; one Ochre gives has its own switch.
    fn agent_server_off(&self, name: &str) -> bool {
        let off = &self.settings.disabled_agent_mcp_servers;
        off.iter().any(|n| n == name) && !self.settings.mcp_servers.contains_key(name)
    }

    /// Keeps a server of the agents' own config out of Ochre's sessions, or lets it back in. The
    /// config file stays as it is.
    fn switch_agent_server(&mut self, name: &str, on: bool) {
        let off = &mut self.settings.disabled_agent_mcp_servers;
        off.retain(|n| n != name);
        if !on {
            off.push(name.to_owned());
            off.sort();
        }
        self.save_settings();
    }

    /// The first look, however the Tools page was reached.
    pub(crate) fn agent_servers_tick(&mut self) {
        if self.settings_open
            && matches!(self.extra.found_servers, FoundServers::Unasked)
            && crate::settings_view::PAGES.get(self.settings_page) == Some(&"Tools")
        {
            self.look_for_agent_servers();
        }
    }

    /// Reads the agents' configs again (the Tools page opened).
    pub(crate) fn look_for_agent_servers(&mut self) {
        if !matches!(self.extra.found_servers, FoundServers::Read(_)) {
            self.extra.found_servers = FoundServers::Asking;
        }
        self.engine_then::<ochre_wire::method::AgentMcpServers>(
            ochre_wire::Empty {},
            false,
            |state, found| {
                state.extra.found_servers = match found {
                    Ok(servers) => FoundServers::Read(servers),
                    Err(error) => FoundServers::Failed(error),
                };
            },
        );
    }

    pub(crate) fn after_tools_change(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.reread_settings(|state| state.server_editor = None);
            }
            Err(e) => {
                if let Some(ed) = &mut self.server_editor {
                    ed.error = Some(e);
                } else {
                    self.settings_error = Some(e);
                }
            }
        }
    }

    pub(crate) fn save_mcp_server(&mut self) {
        let Some(e) = &self.server_editor else {
            return;
        };
        let name = e.name.text.trim().to_owned();
        let mut server = e.server();
        // Off only when every agent that names it has it switched off.
        if let Some(import) = &e.import {
            server["enabled"] = json!(import.sources.iter().any(|s| !s.disabled));
        }
        let old = e.editing.clone();
        let project = self.settings_project.clone();
        self.save_mcp_server_via_client(ochre_wire::tools::SaveServer {
            project_id: project,
            previous: old,
            name,
            server: Some(server),
            typed_secrets: true,
        });
    }

    pub(crate) fn delete_mcp_server(&mut self) {
        let Some(name) = self.server_editor.as_ref().and_then(|e| e.editing.clone()) else {
            return;
        };
        let project = self.settings_project.clone();
        self.save_mcp_server_via_client(ochre_wire::tools::SaveServer {
            project_id: project,
            previous: None,
            name,
            server: None,
            typed_secrets: false,
        });
    }

    /// The server switch: the settings' own server, or with a project its entry for it.
    pub(crate) fn switch_mcp_server(&mut self, name: &str, on: bool) {
        let project = self.settings_project.clone();
        let own = project.as_ref().and_then(|p| {
            self.settings
                .project_overrides
                .get(p.as_str())
                .and_then(|o| o.mcp_servers.get(name))
                .and_then(|s| s.transport.clone())
        });
        let mut server = json!({ "enabled": on });
        if let Some(t) = &own {
            let e = ServerEditor::new(Some(name), Some(t));
            server = e.server();
            server["enabled"] = json!(on);
        } else if project.is_none()
            && let Some(s) = self.settings.mcp_servers.get(name)
        {
            server = ServerEditor::new(Some(name), Some(&s.transport)).server();
            server["enabled"] = json!(on);
        }
        self.save_mcp_server_via_client(ochre_wire::tools::SaveServer {
            project_id: project,
            previous: None,
            name: name.to_owned(),
            server: Some(server),
            typed_secrets: true,
        });
    }

    /// A skill switch: the settings' `disabled_skills`, or with a project its own switch.
    pub(crate) fn switch_skill(&mut self, name: &str, on: bool) {
        match self.settings_project.clone() {
            None => {
                let list = &mut self.settings.disabled_skills;
                list.retain(|s| !s.eq_ignore_ascii_case(name));
                if !on {
                    list.push(name.to_owned());
                    list.sort();
                }
            }
            Some(p) => {
                let o = self
                    .settings
                    .project_overrides
                    .entry(p.as_str().to_owned())
                    .or_default();
                o.disabled_skills.insert(name.to_owned(), !on);
            }
        }
        self.save_settings();
    }
}

// ---- A thread's own tools (T3's `toolOverrides`; T3 has no screen for them yet) ----

/// The thread's "Tools" dialog: each MCP server and skill on or off for this thread, against
/// what the settings give it.
pub(crate) fn thread_tools_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(thread_id) = &state.thread_tools else {
        return;
    };
    let list = state.tools_list(Some(thread_id), None);
    let summary = state.summary_of(thread_id);
    let busy = summary.is_some_and(|s| s.activity != ochre_core::ThreadActivity::Idle);
    let overrides = summary
        .map(|s| s.thread.tool_overrides.clone())
        .unwrap_or_default();
    let tool_row = |key: String, name: String, on: bool, settings_on: bool, skill: bool| {
        let differs = on != settings_on;
        let detail = if differs {
            if on {
                t!("On for this thread; the settings turn it off.")
            } else {
                t!("Off for this thread; the settings turn it on.")
            }
        } else {
            t!("Follows the settings")
        };
        let (n1, n2) = (name.clone(), name.clone());
        let mut controls = row().gap(8.0).center_y();
        if differs {
            controls = controls.child(
                Button::new(t!("Follow settings"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| state.set_thread_tool(&n1, skill, None))
                    .build(kit),
            );
        }
        controls = controls.child(
            Switch::new(on)
                .web()
                .label(t!("Use {name}", name = name))
                .hide_label()
                .on_toggle(move |state: &mut AppState| {
                    // Back to the settings' value drops the switch, as T3's
                    // `withThreadToolOverride` does.
                    let value = (!on != settings_on).then_some(!on);
                    state.set_thread_tool(&n2, skill, value)
                })
                .build(kit)
                .key(format!("{key}-switch")),
        );
        let r = row()
            .key(key)
            .w_full()
            .px(16.0)
            .py(8.0)
            .gap(12.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(name).font(kit.ty.ui_medium).color(kit.c.text_base))
                    .child(text(detail).font(kit.ty.small).color(kit.c.text_muted)),
            )
            .child(controls);
        if busy { r.inert().opacity(0.5) } else { r }
    };
    let heading = |t: &str| {
        el().w_full().px(16.0).pt(10.0).child(
            text(t.to_owned())
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
    };
    let mut body = col().w_full().gap(2.0);
    if busy {
        body = body.child(
            el().w_full().px(16.0).pb(6.0).child(
                text(t!(
                    "Tools can change once the thread's current work finishes."
                ))
                .font(kit.ty.small)
                .color(kit.c.warning.fg)
                .wrap(),
            ),
        );
    }
    body = body.child(heading(&t!("MCP servers")));
    if list.mcp_servers.is_empty() {
        body = body.child(
            el().w_full().px(16.0).py(6.0).child(
                text(t!("No MCP servers in Settings > Tools."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    for s in &list.mcp_servers {
        body = body.child(tool_row(
            format!("thread-tool-server-{}", s.name),
            s.name.clone(),
            s.enabled,
            s.settings_enabled,
            false,
        ));
    }
    body = body.child(heading(&t!("Skills")));
    if list.skills.is_empty() {
        body = body.child(
            el().w_full().px(16.0).py(6.0).child(
                text(t!("Skills appear once Claude Code has started a session."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    for s in &list.skills {
        body = body.child(tool_row(
            format!("thread-tool-skill-{}", s.name),
            s.name.clone(),
            s.enabled,
            s.settings_enabled,
            true,
        ));
    }
    let mut footer = row().w_full().padding(16.0).gap(8.0).center_y();
    if !overrides.is_empty() && !busy {
        footer = footer.child(
            Button::new(t!("Follow settings for all"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.reset_thread_tools())
                .build(kit)
                .key("thread-tools-reset"),
        );
    }
    footer = footer.child(el().grow(1.0)).child(
        Button::new(t!("Done"))
            .on_press(|state: &mut AppState| state.thread_tools = None)
            .build(kit)
            .key("thread-tools-done"),
    );
    Dialog::new("thread-tools", t!("Thread tools"))
        .description(t!("Turn MCP servers and skills on or off for this thread only. The next turn starts a fresh agent session with them."))
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.thread_tools = None)
        .child(col().w_full().max_h(420.0).scroll(rune::ScrollSpec::default()).child(body))
        .child(footer)
        .build(kit, overlays);
}

impl AppState {
    /// Sets one of the open dialog's thread switches; `None` follows the settings again.
    pub(crate) fn set_thread_tool(&mut self, name: &str, skill: bool, value: Option<bool>) {
        let Some(thread_id) = self.thread_tools.clone() else {
            return;
        };
        let mut overrides = self
            .summary_of(&thread_id)
            .map(|s| s.thread.tool_overrides.clone())
            .unwrap_or_default();
        let map = if skill {
            &mut overrides.skills
        } else {
            &mut overrides.mcp_servers
        };
        match value {
            Some(v) => {
                map.insert(name.to_owned(), v);
            }
            None => {
                map.remove(name);
            }
        }
        self.apply_thread_tools(thread_id, overrides);
    }

    pub(crate) fn reset_thread_tools(&mut self) {
        if let Some(thread_id) = self.thread_tools.clone() {
            self.apply_thread_tools(thread_id, Default::default());
        }
    }

    fn apply_thread_tools(&mut self, thread_id: ThreadId, overrides: ochre_core::ToolOverrides) {
        let client = self.client.clone();
        self.spawn_message(async move {
            match client
                .set_thread_tool_overrides(&thread_id, overrides)
                .await
            {
                Ok(()) => Incoming::Done,
                Err(e) => Incoming::Toast {
                    title: t!("Could not change the thread's tools"),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }
}
