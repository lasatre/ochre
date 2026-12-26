//! Added ACP agents in Settings → Providers (T3's provider instance cards for `acpRegistry`) and
//! the Add provider dialog with the ACP Registry search and the local command form.

use ochre_i18n::{jsx, t};
use std::collections::BTreeMap;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use crate::motion::Switch;
use ochre_wire::acp_registry::DistKind;
use ochre_wire::acp_registry::SearchResult;
use ochre_wire::settings::{AcpAgent, AcpSource};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::layout::tap;

/// The Add provider dialog (T3's `AddProviderInstanceDialog` with its registry search step).
#[derive(Default)]
pub(crate) struct AcpAdd {
    pub(crate) query: TextEdit,
    pub(crate) results: Option<Vec<SearchResult>>,
    pub(crate) error: Option<String>,
    pub(crate) searching: bool,
    /// Agent id -> "Downloading" or "Preparing", while it installs.
    pub(crate) busy: BTreeMap<String, &'static str>,
    pub(crate) added: Vec<String>,
    pub(crate) local_label: TextEdit,
    pub(crate) local_command: TextEdit,
    pub(crate) local_args: TextEdit,
    pub(crate) local_error: Option<String>,
    /// The agent just added, on the Sign in step (T3's "Continue to sign-in").
    pub(crate) signing_in: Option<String>,
}

/// Per added agent: executable override, extra arguments, environment, auth method.
pub(crate) fn agent_edits(agents: &[AcpAgent]) -> BTreeMap<String, [TextEdit; 4]> {
    agents
        .iter()
        .map(|a| {
            let seed = |s: String| {
                let mut e = TextEdit::default();
                e.replace_text(&s);
                e
            };
            let env: Vec<String> = a.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            (
                a.id.clone(),
                [
                    seed(
                        a.binary
                            .as_ref()
                            .map(|b| b.display().to_string())
                            .unwrap_or_default(),
                    ),
                    seed(a.args.join(" ")),
                    seed(env.join("\n")),
                    seed(a.auth_method.clone().unwrap_or_default()),
                ],
            )
        })
        .collect()
}

/// The label of a pending step; the tags stay English in the state.
fn busy_label(tag: &str) -> String {
    match tag {
        "Downloading" => t!("Downloading"),
        "Preparing" => t!("Preparing"),
        other => other.to_owned(),
    }
}

fn source_line(a: &AcpAgent) -> String {
    match &a.source {
        AcpSource::Registry { agent_id, .. } => {
            t!("ACP Registry · {id}", id = agent_id.clone())
        }
        AcpSource::Local { command } => {
            t!(
                "Local ACP · {command}",
                command = command.display().to_string()
            )
        }
    }
}

/// The added agents' cards and the Add provider button.
pub(crate) fn agents_section(state: &AppState, kit: &Kit) -> El {
    let mut list = col().w_full().gap(16.0);
    for a in &state.settings.acp_agents {
        let Some([binary, args, env, auth]) = state.acp_edits.get(&a.id) else {
            continue;
        };
        let (ready, version, error) = state.acp_status.get(&a.id).cloned().unwrap_or((
            false,
            None,
            Some(t!("Checking provider status")),
        ));
        let (dot, line) = if !a.enabled {
            (kit.c.text_faint, t!("Turned off"))
        } else if ready {
            (
                kit.c.success.fg,
                match version {
                    Some(v) => t!("Available · {version}", version = v),
                    None => t!("Available"),
                },
            )
        } else {
            (kit.c.danger.fg, error.unwrap_or_default())
        };
        let id = a.id.clone();
        let field = |edit: &TextEdit, label: String, hint: String, slot: usize| {
            let id = id.clone();
            TextInput::new(edit)
                .label(label)
                .placeholder(hint)
                .width(Some(280.0))
                .on_edit(move |state: &mut AppState| {
                    &mut state.acp_edits.entry(id.clone()).or_default()[slot]
                })
                .on_change(|state: &mut AppState, _| state.save_settings())
                .build(kit)
        };
        let toggle_id = a.id.clone();
        let remove_id = a.id.clone();
        let env_id = a.id.clone();
        let mut rows = vec![
            row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(8.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(text(line).font(kit.ty.small).color(kit.c.text_muted).wrap())
                        .child(
                            text(source_line(a))
                                .font(kit.ty.small)
                                .color(kit.c.text_faint)
                                .truncate(),
                        ),
                )
                .child(
                    Button::new(jsx!("Remove"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(move |state: &mut AppState| state.remove_acp_agent(&remove_id))
                        .build(kit)
                        .key(format!("acp-remove-{}", a.id)),
                ),
            crate::settings_view::settings_row(
                kit,
                &jsx!("Enabled"),
                Some(&t!("Turned-off providers cannot start threads.")),
                Switch::new(a.enabled)
                    .web()
                    .label(jsx!("Enabled"))
                    .hide_label()
                    .on_toggle(move |state: &mut AppState| state.toggle_acp_agent(&toggle_id))
                    .build(kit),
            ),
            crate::settings_view::settings_row(
                kit,
                &t!("Executable override"),
                Some(&t!("Runs this instead, with the agent's own arguments.")),
                field(binary, t!("Executable override"), t!("Registry default"), 0),
            ),
            crate::settings_view::settings_row(
                kit,
                &t!("Extra arguments"),
                Some(&t!("Added after the agent's own.")),
                field(args, t!("Extra arguments"), "--flag value".to_owned(), 1),
            ),
            crate::settings_view::settings_row(
                kit,
                &t!("Authentication method"),
                Some(&t!(
                    "The sign-in method to use at session start; empty lets the agent decide."
                )),
                field(auth, t!("Authentication method"), "auto".to_owned(), 3),
            ),
            crate::settings_view::settings_row(
                kit,
                &t!("Environment"),
                Some(&t!(
                    "API keys, base URLs, and other per-instance CLI settings. One KEY=VALUE per line."
                )),
                crate::broadcast::TextArea::new(env)
                    .label(t!("Environment"))
                    .placeholder("KEY=value")
                    .width(Some(280.0))
                    .auto_grow(1, 4)
                    .on_edit(move |state: &mut AppState| {
                        &mut state.acp_edits.entry(env_id.clone()).or_default()[2]
                    })
                    .on_change(|state: &mut AppState, _| state.save_settings())
                    .build(kit),
            ),
        ];
        // The Account row goes right under the status.
        let account = crate::auth_ui::account_rows(
            state,
            kit,
            &ochre_wire::auth::Target::Agent(a.id.clone()),
        );
        for (i, r) in account.into_iter().enumerate() {
            rows.insert(1 + i, r);
        }
        rows.push(custom_models_row(state, kit, a));
        rows.extend(sessions_rows(state, kit, a));
        list = list.child(crate::settings_view::section(kit, &a.label, "", rows));
    }
    col().w_full().gap(16.0).child(list).child(
        row().w_full().child(
            Button::new(t!("Add provider"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.open_acp_add())
                .build(kit)
                .key("acp-add-provider"),
        ),
    )
}

fn result_row(r: &SearchResult, add: &crate::acp_ui::AcpAdd, kit: &Kit) -> El {
    let id = r.agent.id.clone();
    let (label, enabled) = if add.added.contains(&id) {
        (t!("Added"), false)
    } else if let Some(busy) = add.busy.get(&id) {
        (busy_label(busy), false)
    } else {
        (t!("Add"), add.busy.is_empty())
    };
    let integrity = if r.integrity == "sha256" {
        t!("SHA-256 verified")
    } else {
        t!("Registry")
    };
    let how = match r.distribution {
        DistKind::Binary => t!("Binary"),
        DistKind::Npx => "npm".to_owned(),
        DistKind::Uvx => "uv".to_owned(),
        DistKind::Auto => String::new(),
    };
    let mut button = Button::new(label)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline);
    if enabled {
        button = button.on_press(move |state: &mut AppState| state.add_acp_registry_agent(&id));
    }
    let mut button = button.build(kit).key(format!("acp-add-{}", r.agent.id));
    if !enabled {
        button = button.opacity(0.6);
    }
    row()
        .key(format!("acp-result-{}", r.agent.id))
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .child(crate::model_picker::monogram(&r.agent.name, kit))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(r.agent.name.clone())
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(r.agent.version.clone())
                                .font(kit.ty.small)
                                .color(kit.c.text_faint),
                        ),
                )
                .child(
                    text(r.agent.description.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                )
                .child(
                    text(format!("{how} · {integrity}"))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                ),
        )
        .child(button)
}

/// T3's Add provider dialog: the registry search, and a local ACP command.
pub(crate) fn add_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(add) = &state.acp_add else {
        return;
    };
    if let Some(id) = &add.signing_in {
        let target = ochre_wire::auth::Target::Agent(id.clone());
        let s = state
            .auth_states
            .get(&target.key())
            .cloned()
            .unwrap_or_default();
        let label = state
            .settings
            .acp_agents
            .iter()
            .find(|a| &a.id == id)
            .map_or_else(|| id.clone(), |a| a.label.clone());
        let mut done = Button::new(if s.signed_in {
            jsx!("Done")
        } else {
            t!("Skip for now")
        })
        .control_size(ControlSize::Small)
        .variant(if s.signed_in {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        });
        if !s.active() {
            done = done.on_press(|state: &mut AppState| state.acp_add = None);
        }
        Dialog::new("acp-add", t!("Add provider"))
            .description(t!("Sign in to {provider}.", provider = label))
            .width(560.0)
            .fit()
            .open(true)
            .on_close(|state: &mut AppState| state.acp_add = None)
            .child(
                col()
                    .w_full()
                    .children(crate::auth_ui::account_rows(state, kit, &target)),
            )
            .child(
                row()
                    .w_full()
                    .padding(16.0)
                    .justify_end()
                    .child(done.build(kit).key("acp-sign-in-done")),
            )
            .build(kit, overlays);
        return;
    }
    let search = TextInput::new(&add.query)
        .label(t!("Search ACP Registry"))
        .placeholder(t!("Search agents…"))
        .width(None)
        .small()
        .search(16.0)
        .on_edit(|state: &mut AppState| {
            &mut state.acp_add.get_or_insert_with(Default::default).query
        })
        .on_submit(|state: &mut AppState, _| state.search_acp_registry())
        .build(kit)
        .key("acp-search");
    let mut results = col().w_full();
    if add.searching {
        results = results.child(
            text(jsx!("Searching the registry..."))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .padding(12.0),
        );
    } else if let Some(e) = &add.error {
        results = results.child(
            text(e.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .padding(12.0),
        );
    } else if let Some(list) = &add.results {
        if list.is_empty() {
            results = results.child(
                col()
                    .padding(12.0)
                    .gap(2.0)
                    .child(
                        text(jsx!("No compatible agents found"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(jsx!("Try a broader search."))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    ),
            );
        }
        for r in list {
            results = results.child(result_row(r, add, kit));
        }
    }
    let local_input = |edit: &TextEdit, label: String, hint: String, slot: usize| {
        col()
            .w_full()
            .gap(4.0)
            .child(
                text(label.clone())
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted),
            )
            .child(
                TextInput::new(edit)
                    .label(label)
                    .placeholder(hint)
                    .width(None)
                    .on_edit(move |state: &mut AppState| {
                        let a = state.acp_add.get_or_insert_with(Default::default);
                        match slot {
                            0 => &mut a.local_label,
                            1 => &mut a.local_command,
                            _ => &mut a.local_args,
                        }
                    })
                    .build(kit)
                    .key(format!("acp-local-{slot}")),
            )
    };
    let local = col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .child(
            text(t!("Local ACP command"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(t!("Run an installed ACP executable on this machine."))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(local_input(
            &add.local_label,
            t!("Label", context = "noun, display name"),
            jsx!("Shown in the provider list."),
            0,
        ))
        .child(local_input(
            &add.local_command,
            t!("Executable"),
            if cfg!(target_os = "linux") {
                "/path/to/agent".to_owned()
            } else {
                "C:\\path\\to\\agent.exe".to_owned()
            },
            1,
        ))
        .child(local_input(
            &add.local_args,
            t!("Arguments"),
            "acp".to_owned(),
            2,
        ))
        .children(
            add.local_error
                .clone()
                .map(|e| text(e).font(kit.ty.small).color(kit.c.danger.fg).wrap()),
        )
        .child(
            row().w_full().justify_end().child(
                Button::new(t!("Add instance"))
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| state.add_local_acp_agent())
                    .build(kit)
                    .key("acp-local-add"),
            ),
        );
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            col()
                .w_full()
                .px(12.0)
                .gap(6.0)
                .child(
                    text(jsx!("Or choose from ACP Registry"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(search),
        )
        .child(
            col()
                .w_full()
                .max_h(320.0)
                .scroll(rune::ScrollSpec::default())
                .child(results),
        )
        .child(el().w_full().h(1.0).fill(kit.c.border_muted))
        .child(local);
    Dialog::new("acp-add", t!("Add provider"))
        .description(t!("Select an ACP or configure one manually."))
        .width(560.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.acp_add = None)
        .child(
            col()
                .w_full()
                .max_h(600.0)
                .scroll(rune::ScrollSpec::default())
                .child(body),
        )
        .build(kit, overlays);
}

impl AppState {
    pub(crate) fn open_acp_add(&mut self) {
        self.acp_add = Some(AcpAdd::default());
        self.search_acp_registry();
    }

    pub(crate) fn search_acp_registry(&mut self) {
        let Some(add) = self.acp_add.as_mut() else {
            return;
        };
        add.searching = true;
        add.error = None;
        let query = add.query.text.clone();
        let client = self.client.clone();
        self.spawn_message(async move {
            crate::app::Incoming::AcpSearch(
                client
                    .call::<ochre_wire::method::AcpRegistrySearch>(
                        ochre_wire::acp_registry::SearchParams { query },
                    )
                    .await
                    .map_err(|e| crate::client_calls::engine_text(&e)),
            )
        });
    }

    pub(crate) fn acp_searched(&mut self, result: Result<Vec<SearchResult>, String>) {
        if let Some(add) = self.acp_add.as_mut() {
            add.searching = false;
            match result {
                Ok(list) => add.results = Some(list),
                Err(e) => add.error = Some(e),
            }
        }
    }

    pub(crate) fn add_acp_registry_agent(&mut self, agent_id: &str) {
        let Some(add) = self.acp_add.as_mut() else {
            return;
        };
        let binary = add
            .results
            .iter()
            .flatten()
            .any(|r| r.agent.id == agent_id && r.distribution == DistKind::Binary);
        add.busy.insert(
            agent_id.to_owned(),
            if binary { "Downloading" } else { "Preparing" },
        );
        let (client, id) = (self.client.clone(), agent_id.to_owned());
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::AcpRegistryAdd>(ochre_wire::acp_registry::AddRegistry {
                    agent_id: id.clone(),
                    label: None,
                    distribution: DistKind::Auto,
                })
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            crate::app::Incoming::AcpAdded {
                agent_id: id,
                result,
            }
        });
    }

    pub(crate) fn acp_added(&mut self, agent_id: String, result: Result<AcpAgent, String>) {
        self.reload_acp_agents();
        match result {
            Ok(agent) => {
                // T3 goes on to the Sign in step instead of a toast.
                if let Some(add) = self.acp_add.as_mut() {
                    add.busy.remove(&agent_id);
                    add.added.push(agent_id);
                    add.signing_in = Some(agent.id.clone());
                }
                let target = ochre_wire::auth::Target::Agent(agent.id);
                self.read_auth(target.key(), target, Some(true));
            }
            Err(e) => {
                if let Some(add) = self.acp_add.as_mut() {
                    add.busy.remove(&agent_id);
                }
                self.toast(
                    t!("Could not add the agent"),
                    Some(e),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
        }
    }

    pub(crate) fn add_local_acp_agent(&mut self) {
        let Some(add) = self.acp_add.as_mut() else {
            return;
        };
        let args: Vec<String> = add
            .local_args
            .text
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let params = ochre_wire::acp_registry::AddLocal {
            label: add.local_label.text.clone(),
            command: add.local_command.text.clone(),
            args,
        };
        self.engine_then::<ochre_wire::method::AcpLocalAdd>(params, false, |state, added| {
            match added {
                Ok(agent) => {
                    state.acp_add = None;
                    state.reload_acp_agents();
                    state.toast(
                        t!("Provider instance added"),
                        Some(t!(
                            "ACP agent ''{name}'' was added.",
                            name = agent.label.clone()
                        )),
                        false,
                        ochre_wire::source_control::Cta::None,
                    );
                }
                Err(e) => {
                    if let Some(add) = state.acp_add.as_mut() {
                        add.local_error = Some(e);
                    }
                }
            }
        });
    }

    pub(crate) fn toggle_acp_agent(&mut self, id: &str) {
        if let Some(a) = self.settings.acp_agents.iter_mut().find(|a| a.id == id) {
            a.enabled = !a.enabled;
        }
        self.save_settings();
        self.check_acp_agents();
    }

    pub(crate) fn remove_acp_agent(&mut self, id: &str) {
        let (client, id) = (self.client.clone(), id.to_owned());
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::AcpAgentRemove>(ochre_wire::IdParams { id })
                .await
            {
                Ok(_) => crate::app::Incoming::AcpRemoved,
                Err(e) => crate::app::Incoming::Toast {
                    title: t!("Could not remove the agent"),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }

    /// Takes the engine's list of added agents (it changed outside the settings page).
    pub(crate) fn reload_acp_agents(&mut self) {
        let client = self.client.clone();
        self.ask_then(async move { client.refresh().await }, |state, ()| {
            state.settings.acp_agents = state.client.settings().acp_agents;
            state.settings_shown.acp_agents = state.settings.acp_agents.clone();
            state.acp_edits = agent_edits(&state.settings.acp_agents);
            state.check_acp_agents();
        });
    }

    /// Whether each added agent can launch (its install or command on disk).
    pub(crate) fn check_acp_agents(&mut self) {
        let ids = self
            .settings
            .acp_agents
            .iter()
            .map(|a| a.id.clone())
            .collect();
        self.call_then::<ochre_wire::method::AcpAgentsStatus>(
            ochre_wire::acp_registry::StatusParams { ids },
            |state, status| {
                state.acp_status = status
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| (s.id, (s.ready, s.version, s.error)))
                    .collect();
            },
        );
    }

    /// Folds the cards' text fields into the added agents.
    pub(crate) fn fold_acp_edits(&mut self) {
        for a in self.settings.acp_agents.iter_mut() {
            let Some([binary, args, env, auth]) = self.acp_edits.get(&a.id) else {
                continue;
            };
            let binary = binary.text.trim();
            a.binary = (!binary.is_empty()).then(|| binary.into());
            a.args = args.text.split_whitespace().map(str::to_owned).collect();
            a.env = env
                .text
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                .filter(|(k, _)| !k.is_empty())
                .collect();
            let auth = auth.text.trim();
            a.auth_method = (!auth.is_empty() && auth != "auto").then(|| auth.to_owned());
        }
    }
}

/// One agent's Native sessions row (T3's `AcpSessionManagementSection`).
#[derive(Default)]
pub(crate) struct SessionsView {
    pub(crate) project: Option<ochre_core::ProjectId>,
    pub(crate) page: Option<ochre_wire::acp_sessions::SessionPage>,
    pub(crate) loading: bool,
    /// Session id -> "Importing" or "Deleting", while it runs.
    pub(crate) busy: BTreeMap<String, &'static str>,
}

/// Native sessions: list the agent's own conversations in a project and import or delete them.
pub(crate) fn sessions_rows(state: &AppState, kit: &Kit, agent: &AcpAgent) -> Vec<El> {
    let key = ochre_wire::auth::Target::Agent(agent.id.clone()).key();
    if !state
        .auth_states
        .get(&key)
        .is_some_and(|s| s.can_list_sessions)
    {
        return vec![];
    }
    let view = state.acp_sessions.get(&agent.id);
    let projects: Vec<(String, String)> = state
        .projects
        .iter()
        .filter(|p| p.archived_at.is_none())
        .map(|p| (p.id.to_string(), p.name.clone()))
        .collect();
    let chosen = view
        .and_then(|v| v.project.clone())
        .or_else(|| state.projects.first().map(|p| p.id.clone()));
    let chosen_name = chosen
        .as_ref()
        .and_then(|c| state.projects.iter().find(|p| &p.id == c))
        .map_or_else(|| t!("No project"), |p| p.name.clone());
    let id = agent.id.clone();
    let anchor = format!("acp-sessions-project-{}", agent.id);
    let anchor2 = anchor.clone();
    let current = chosen.as_ref().map(ToString::to_string).unwrap_or_default();
    let picker = row()
        .key(anchor)
        .role("button")
        .label(t!("Project for ACP sessions"))
        .focusable(true)
        .h(tap(28.0))
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut rune::Tx| {
            let id = id.clone();
            state.show_menu(
                tx,
                rune::PopupMenu::picker(projects.clone(), &current),
                anchor2.clone(),
                move |state: &mut AppState, picked, _| {
                    if let Some(p) = picked {
                        let v = state.acp_sessions.entry(id.clone()).or_default();
                        v.project = Some(ochre_core::ProjectId::from(p));
                        v.page = None;
                    }
                },
            );
        })
        .child(
            text(chosen_name)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(rune::icon(&crate::icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    let loading = view.is_some_and(|v| v.loading);
    let list_id = agent.id.clone();
    let list_label = if loading {
        t!("Loading")
    } else if view.is_some_and(|v| v.page.is_some()) {
        t!("Refresh")
    } else {
        t!("List sessions")
    };
    let mut list_button = Button::new(list_label)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline);
    if !loading && chosen.is_some() {
        let project = chosen.clone();
        list_button = list_button.on_press(move |state: &mut AppState| {
            if let Some(p) = project.clone() {
                state.list_acp_sessions(&list_id, p);
            }
        });
    }
    let mut rows = vec![crate::settings_view::settings_row(
        kit,
        &t!("Native sessions"),
        Some(&if state.projects.is_empty() {
            t!("Add a project before importing sessions.")
        } else {
            t!("Resume agent-owned conversations as Ochre threads.")
        }),
        row().gap(8.0).center_y().child(picker).child(
            list_button
                .build(kit)
                .key(format!("acp-sessions-list-{}", agent.id)),
        ),
    )];
    if let (Some(v), Some(project)) = (view, chosen.clone())
        && let Some(page) = &v.page
    {
        let mut list = col().w_full().px(16.0).pb(10.0).gap(2.0);
        if page.sessions.is_empty() {
            list = list.child(
                text(t!("No sessions in this project."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        for s in &page.sessions {
            let busy = v.busy.get(&s.session_id).copied();
            let (imp_id, del_id, imp_s, del_sid, imp_p, del_p) = (
                agent.id.clone(),
                agent.id.clone(),
                s.clone(),
                s.session_id.clone(),
                project.clone(),
                project.clone(),
            );
            let imported = s.thread_id.is_some();
            let mut import = Button::new(match busy {
                Some("Importing") => t!("Importing"),
                _ if imported => t!("Imported"),
                _ => t!("Import", context = "verb"),
            })
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline);
            if busy.is_none() && page.capabilities.load {
                import = import.on_press(move |state: &mut AppState| {
                    state.import_acp_session(&imp_id, imp_p.clone(), imp_s.clone())
                });
            }
            let mut delete = Button::new(if busy == Some("Deleting") {
                t!("Deleting")
            } else {
                t!("Delete", context = "verb, deletes a session")
            })
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost);
            if busy.is_none() && !imported {
                delete = delete.on_press(move |state: &mut AppState| {
                    state.delete_acp_session(&del_id, del_p.clone(), &del_sid)
                });
            }
            list = list.child(
                row()
                    .key(format!("acp-session-{}", s.session_id))
                    .w_full()
                    .py(4.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .child(
                                text(s.title.clone().unwrap_or_else(|| s.session_id.clone()))
                                    .font(kit.ty.ui_medium)
                                    .color(kit.c.text_base)
                                    .truncate(),
                            )
                            .children(
                                s.updated_at
                                    .clone()
                                    .map(|u| text(u).font(kit.ty.small).color(kit.c.text_faint)),
                            ),
                    )
                    .child(
                        import
                            .build(kit)
                            .key(format!("acp-session-import-{}", s.session_id)),
                    )
                    .children(page.capabilities.delete.then(|| {
                        delete
                            .build(kit)
                            .key(format!("acp-session-delete-{}", s.session_id))
                            .opacity(if imported { 0.5 } else { 1.0 })
                    })),
            );
        }
        rows.push(list);
    }
    rows
}

/// Custom models: model ids the picker always shows and sessions set as given.
pub(crate) fn custom_models_row(state: &AppState, kit: &Kit, agent: &AcpAgent) -> El {
    let id = agent.id.clone();
    let mut chips = row().gap(6.0).center_y();
    for m in &agent.custom_models {
        let (rid, rm) = (agent.id.clone(), m.clone());
        chips = chips.child(
            row()
                .key(format!("acp-custom-{}-{m}", agent.id))
                .gap(4.0)
                .px(8.0)
                .py(2.0)
                .center_y()
                .radius(kit.radius.sm)
                .fill(kit.c.text_base.alpha(0.08))
                .child(text(m.clone()).font(kit.ty.small).color(kit.c.text_base))
                .child(
                    row()
                        .role("button")
                        .label(t!("Remove custom model {model}", model = m.clone()))
                        .focusable(true)
                        .on_press(move |state: &mut AppState| state.remove_custom_model(&rid, &rm))
                        .child(rune::icon(&crate::icons::CLOSE, 11.0).color(kit.c.icon_muted)),
                ),
        );
    }
    let edit_id = id.clone();
    let add_id = id.clone();
    let empty = TextEdit::default();
    let input = TextInput::new(state.acp_custom_model_edits.get(&id).unwrap_or(&empty))
        .label(jsx!("Add custom model"))
        .placeholder("model-slug")
        .width(Some(180.0))
        .on_edit(move |state: &mut AppState| {
            state
                .acp_custom_model_edits
                .entry(edit_id.clone())
                .or_default()
        })
        .on_submit(move |state: &mut AppState, _| state.add_custom_model(&add_id))
        .build(kit)
        .key(format!("acp-custom-input-{id}"));
    let add_id2 = id.clone();
    crate::settings_view::settings_row(
        kit,
        &t!("Custom models"),
        Some(&t!("Custom models are always shown in the picker")),
        col().gap(6.0).child(chips).child(
            row().gap(6.0).center_y().child(input).child(
                Button::new(t!("Add"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(move |state: &mut AppState| state.add_custom_model(&add_id2))
                    .build(kit)
                    .key(format!("acp-custom-add-{id}")),
            ),
        ),
    )
}

/// The agent's first page of sessions in a project.
async fn sessions_page(
    client: &ochre_client::Client,
    id: &str,
    project: &ochre_core::ProjectId,
) -> Result<ochre_wire::acp_sessions::SessionPage, String> {
    client
        .call::<ochre_wire::method::AcpSessions>(ochre_wire::acp_sessions::ListParams {
            id: id.to_owned(),
            project: project.clone(),
            cursor: None,
        })
        .await
        .map_err(|e| crate::client_calls::engine_text(&e))
}

impl AppState {
    pub(crate) fn list_acp_sessions(&mut self, id: &str, project: ochre_core::ProjectId) {
        let v = self.acp_sessions.entry(id.to_owned()).or_default();
        v.loading = true;
        v.project = Some(project.clone());
        let (client, id) = (self.client.clone(), id.to_owned());
        self.spawn_message(async move {
            let result = sessions_page(&client, &id, &project).await;
            crate::app::Incoming::AcpSessions {
                agent_id: id,
                result,
                toast: None,
            }
        });
    }

    pub(crate) fn acp_sessions_listed(
        &mut self,
        agent_id: String,
        result: Result<ochre_wire::acp_sessions::SessionPage, String>,
        toast: Option<(String, Option<String>)>,
    ) {
        let v = self.acp_sessions.entry(agent_id).or_default();
        v.loading = false;
        v.busy.clear();
        let failed = match result {
            Ok(page) => {
                v.page = Some(page);
                None
            }
            Err(e) => Some(e),
        };
        if let Some((title, detail)) = toast {
            let error = detail.is_some();
            self.toast(&title, detail, error, ochre_wire::source_control::Cta::None);
        }
        if let Some(e) = failed {
            self.toast(
                t!("Could not list ACP sessions"),
                Some(e),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    pub(crate) fn import_acp_session(
        &mut self,
        id: &str,
        project: ochre_core::ProjectId,
        session: ochre_wire::acp_sessions::NativeSession,
    ) {
        if let Some(v) = self.acp_sessions.get_mut(id) {
            v.busy.insert(session.session_id.clone(), "Importing");
        }
        let (client, id) = (self.client.clone(), id.to_owned());
        self.spawn_message(async move {
            let imported = client
                .call::<ochre_wire::method::AcpSessionImport>(
                    ochre_wire::acp_sessions::ImportParams {
                        id: id.clone(),
                        project: project.clone(),
                        session,
                    },
                )
                .await;
            let toast = match imported {
                Ok(done) if done.imported => (t!("ACP session imported"), None),
                Ok(_) => (t!("ACP session already imported"), None),
                Err(e) => (
                    t!("Could not import ACP session"),
                    Some(crate::client_calls::engine_text(&e)),
                ),
            };
            let result = sessions_page(&client, &id, &project).await;
            crate::app::Incoming::AcpSessions {
                agent_id: id,
                result,
                toast: Some(toast),
            }
        });
    }

    pub(crate) fn delete_acp_session(
        &mut self,
        id: &str,
        project: ochre_core::ProjectId,
        session_id: &str,
    ) {
        if let Some(v) = self.acp_sessions.get_mut(id) {
            v.busy.insert(session_id.to_owned(), "Deleting");
        }
        let (client, id, session_id) = (self.client.clone(), id.to_owned(), session_id.to_owned());
        self.spawn_message(async move {
            let deleted = client
                .call::<ochre_wire::method::AcpSessionDelete>(
                    ochre_wire::acp_sessions::DeleteParams {
                        id: id.clone(),
                        project: project.clone(),
                        session_id,
                    },
                )
                .await;
            let toast = match deleted {
                Ok(_) => (t!("ACP session deleted"), None),
                Err(e) => (
                    t!("Could not delete ACP session"),
                    Some(crate::client_calls::engine_text(&e)),
                ),
            };
            let result = sessions_page(&client, &id, &project).await;
            crate::app::Incoming::AcpSessions {
                agent_id: id,
                result,
                toast: Some(toast),
            }
        });
    }

    pub(crate) fn add_custom_model(&mut self, id: &str) {
        let slug = self
            .acp_custom_model_edits
            .get(id)
            .map(|e| e.text.trim().to_owned())
            .unwrap_or_default();
        let problem = if slug.is_empty() {
            Some(t!("Enter a model slug."))
        } else if slug.len() > 256 {
            Some(t!(
                "Model slugs must be {max} characters or less.",
                max = 256
            ))
        } else if self
            .settings
            .acp_agents
            .iter()
            .any(|a| a.id == id && a.custom_models.contains(&slug))
        {
            Some(t!("That custom model is already saved."))
        } else if self
            .client
            .models_for(ochre_core::ProviderKind::Acp, Some(id))
            .iter()
            .any(|m| m.slug == slug)
        {
            Some(t!("That model is already built in."))
        } else {
            None
        };
        if let Some(p) = problem {
            self.toast(&p, None, true, ochre_wire::source_control::Cta::None);
            return;
        }
        if let Some(a) = self.settings.acp_agents.iter_mut().find(|a| a.id == id) {
            a.custom_models.push(slug);
        }
        if let Some(e) = self.acp_custom_model_edits.get_mut(id) {
            e.replace_text("");
        }
        self.save_settings();
    }

    pub(crate) fn remove_custom_model(&mut self, id: &str, slug: &str) {
        if let Some(a) = self.settings.acp_agents.iter_mut().find(|a| a.id == id) {
            a.custom_models.retain(|m| m != slug);
        }
        self.save_settings();
    }
}
