//! Settings → Tools: the MCP servers and skills every agent session gets (T3's `mcpServers` and
//! `disabledSkills`, which T3 edits in `settings.json`; Ochre gives them a page).

use ochre_engine::tools::{DefinedBy, McpTransport};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, Kit, SegmentedControl, Switch, TextArea, TextInput,
};
use serde_json::{Value, json};

use crate::app::AppState;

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
    error: Option<String>,
}

fn edit(text: &str) -> TextEdit {
    let mut e = TextEdit::default();
    e.replace_text(text);
    e
}

impl ServerEditor {
    fn new(name: Option<&str>, transport: Option<&McpTransport>) -> Self {
        let lines = |vars: &[ochre_engine::tools::McpVar], sep: &str| {
            vars.iter()
                .map(|v| format!("{}{sep}{}", v.name, v.value))
                .collect::<Vec<_>>()
                .join("\n")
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
            Some(McpTransport::Http { url, headers }) => (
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
        ServerEditor {
            editing: name.map(str::to_owned),
            name: edit(name.unwrap_or("")),
            kind,
            command: edit(&command),
            args: edit(&args),
            env: edit(&env),
            url: edit(&url),
            headers: edit(&headers),
            error: None,
        }
    }

    /// The server in the shape T3's `t3_mcp_server_update` takes.
    fn server(&self) -> Value {
        let pairs = |text: &str, sep: char| -> serde_json::Map<String, Value> {
            text.lines()
                .filter_map(|l| l.split_once(sep))
                .map(|(k, v)| (k.trim().to_owned(), json!(v.trim())))
                .filter(|(k, _)| !k.is_empty())
                .collect()
        };
        if self.kind == 0 {
            json!({
                "command": self.command.text.trim(),
                "args": self.args.text.lines().map(str::trim).filter(|a| !a.is_empty()).collect::<Vec<_>>(),
                "env": pairs(&self.env.text, '='),
            })
        } else {
            json!({ "url": self.url.text.trim(), "headers": pairs(&self.headers.text, ':') })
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
    let list = state.ochre.tools_list(None, project.as_ref());
    let mut servers = vec![];
    for s in &list.mcp_servers {
        let name = s.name.clone();
        let on = s.enabled;
        let detail = match (&project, s.defined_by) {
            (Some(_), DefinedBy::Project) => {
                format!("{} \u{b7} Defined by this project", s.summary)
            }
            _ => s.summary.clone(),
        };
        let (edit_name, transport) = (s.name.clone(), s.transport.clone());
        let editable = project.is_none() || s.defined_by == DefinedBy::Project;
        let mut controls = row().gap(8.0).center_y();
        if editable {
            controls = controls.child(
                Button::new("Edit")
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
                .label(format!("Use {}", s.name))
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
                text("No MCP servers yet. Add one to give it to every agent.")
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    servers.push(
        row().w_full().px(16.0).py(10.0).child(
            Button::new("Add MCP server")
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
                .label(format!("Use {}", skill.name))
                .hide_label()
                .on_toggle(move |state: &mut AppState| state.switch_skill(&name, !on))
                .build(kit)
                .key(format!("settings-skill-{}", skill.name)),
        ));
    }
    if skills.is_empty() {
        skills.push(
            el().w_full().padding(16.0).child(
                text("Skills appear once Claude Code has started a session.")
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
            "MCP servers",
            "Servers every agent session gets, next to Ochre's own. Agents get a change when their next session starts.",
            servers,
        ))
        .child(section(
            kit,
            "Skills",
            "Skills agents may use. A turned-off skill is hidden from Claude Code; OpenCode has no way to hide one.",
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
        .child(field("Name"))
        .child(
            TextInput::new(&e.name)
                .label("Name")
                .placeholder("docs")
                .width(None)
                .on_edit(|state: &mut AppState| &mut editor(state).name)
                .build(kit)
                .key("mcp-name"),
        )
        .child(
            SegmentedControl::new(&["Command", "URL"], Some(e.kind))
                .label("Transport")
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
            .child(field("Command"))
            .child(
                TextInput::new(&e.command)
                    .label("Command")
                    .placeholder("npx")
                    .width(None)
                    .on_edit(|state: &mut AppState| &mut editor(state).command)
                    .build(kit)
                    .key("mcp-command"),
            )
            .child(field("Arguments"))
            .child(
                TextArea::new(&e.args)
                    .label("Arguments")
                    .placeholder("-y\n@modelcontextprotocol/server-everything")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|state: &mut AppState| &mut editor(state).args)
                    .build(kit)
                    .key("mcp-args"),
            )
            .child(help("One argument per line."))
            .child(field("Environment"))
            .child(
                TextArea::new(&e.env)
                    .label("Environment")
                    .placeholder("API_KEY=${API_KEY}")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|state: &mut AppState| &mut editor(state).env)
                    .build(kit)
                    .key("mcp-env"),
            );
    } else {
        body = body
            .child(field("URL"))
            .child(
                TextInput::new(&e.url)
                    .label("URL")
                    .placeholder("https://example.com/mcp")
                    .width(None)
                    .on_edit(|state: &mut AppState| &mut editor(state).url)
                    .build(kit)
                    .key("mcp-url"),
            )
            .child(field("Headers"))
            .child(
                TextArea::new(&e.headers)
                    .label("Headers")
                    .placeholder("Authorization: Bearer ${TOKEN}")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|state: &mut AppState| &mut editor(state).headers)
                    .build(kit)
                    .key("mcp-headers"),
            );
    }
    body = body
        .child(help(if e.kind == 0 {
            "One KEY=value per line. ${VAR} reads Ochre's environment; ${VAR:-default} falls back."
        } else {
            "One Name: value per line. ${VAR} reads Ochre's environment; ${VAR:-default} falls back."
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
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| state.delete_mcp_server())
                .build(kit)
                .key("mcp-delete"),
        );
    }
    footer = footer
        .child(el().grow(1.0))
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.server_editor = None)
                .build(kit),
        )
        .child(
            Button::new("Save server")
                .on_press(|state: &mut AppState| state.save_mcp_server())
                .build(kit)
                .key("mcp-save"),
        );
    Dialog::new(
        "mcp-server",
        if e.editing.is_some() {
            "Edit MCP server"
        } else {
            "Add MCP server"
        },
    )
    .description(if state.settings_project.is_some() {
        "This project's threads get it, on top of the servers every project gets."
    } else {
        "Every agent session gets it, next to Ochre's own."
    })
    .width(480.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.server_editor = None)
    .child(body)
    .child(footer)
    .build(kit, overlays);
}

impl AppState {
    fn after_tools_change(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.settings = self.ochre.settings();
                self.server_editor = None;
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
        let server = e.server();
        let old = e.editing.clone();
        let project = self.settings_project.clone();
        let mut result = self
            .ochre
            .mcp_server_update(project.as_ref(), &name, Some(&server))
            .map_err(|e| e.to_string());
        // A rename removes the old name.
        if result.is_ok()
            && let Some(old) = old.filter(|o| o != &name)
        {
            result = self
                .ochre
                .mcp_server_update(project.as_ref(), &old, None)
                .map_err(|e| e.to_string());
        }
        self.after_tools_change(result);
    }

    pub(crate) fn delete_mcp_server(&mut self) {
        let Some(name) = self.server_editor.as_ref().and_then(|e| e.editing.clone()) else {
            return;
        };
        let project = self.settings_project.clone();
        let result = self
            .ochre
            .mcp_server_update(project.as_ref(), &name, None)
            .map_err(|e| e.to_string());
        self.after_tools_change(result);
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
        let result = self
            .ochre
            .mcp_server_update(project.as_ref(), name, Some(&server))
            .map_err(|e| e.to_string());
        self.after_tools_change(result);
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
