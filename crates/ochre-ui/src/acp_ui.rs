//! Added ACP agents in Settings → Providers (T3's provider instance cards for `acpRegistry`) and
//! the Add provider dialog with the ACP Registry search and the local command form.

use std::collections::BTreeMap;

use ochre_engine::acp_registry::{DistKind, SearchResult};
use ochre_engine::settings::{AcpAgent, AcpSource};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, Switch, TextInput};

use crate::app::AppState;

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

fn source_line(a: &AcpAgent) -> String {
    match &a.source {
        AcpSource::Registry { agent_id, .. } => format!("ACP Registry · {agent_id}"),
        AcpSource::Local { command } => format!("Local ACP · {}", command.display()),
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
            Some("Checking provider status".into()),
        ));
        let (dot, line) = if !a.enabled {
            (kit.c.text_faint, "Turned off".to_owned())
        } else if ready {
            (
                kit.c.success.fg,
                match version {
                    Some(v) => format!("Available · {v}"),
                    None => "Available".into(),
                },
            )
        } else {
            (kit.c.danger.fg, error.unwrap_or_default())
        };
        let id = a.id.clone();
        let field = |edit: &TextEdit, label: &'static str, hint: &'static str, slot: usize| {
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
                    Button::new("Remove")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(move |state: &mut AppState| state.remove_acp_agent(&remove_id))
                        .build(kit)
                        .key(format!("acp-remove-{}", a.id)),
                ),
            crate::settings_view::settings_row(
                kit,
                "Enabled",
                Some("Turned-off providers cannot start threads."),
                Switch::new(a.enabled)
                    .web()
                    .label("Enabled")
                    .hide_label()
                    .on_toggle(move |state: &mut AppState| state.toggle_acp_agent(&toggle_id))
                    .build(kit),
            ),
            crate::settings_view::settings_row(
                kit,
                "Executable override",
                Some("Runs this instead, with the agent's own arguments."),
                field(binary, "Executable override", "Registry default", 0),
            ),
            crate::settings_view::settings_row(
                kit,
                "Extra arguments",
                Some("Added after the agent's own."),
                field(args, "Extra arguments", "--flag value", 1),
            ),
            crate::settings_view::settings_row(
                kit,
                "Authentication method",
                Some("The sign-in method to use at session start; empty lets the agent decide."),
                field(auth, "Authentication method", "auto", 3),
            ),
            crate::settings_view::settings_row(
                kit,
                "Environment",
                Some(
                    "API keys, base URLs, and other per-instance CLI settings. One KEY=VALUE per line.",
                ),
                rune_kit::TextArea::new(env)
                    .label("Environment")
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
            &ochre_engine::acp_auth::Target::Agent(a.id.clone()),
        );
        for (i, r) in account.into_iter().enumerate() {
            rows.insert(1 + i, r);
        }
        list = list.child(crate::settings_view::section(kit, &a.label, "", rows));
    }
    col().w_full().gap(16.0).child(list).child(
        row().w_full().child(
            Button::new("Add provider")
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
        ("Added", false)
    } else if let Some(busy) = add.busy.get(&id) {
        (*busy, false)
    } else {
        ("Add", add.busy.is_empty())
    };
    let integrity = if r.integrity == "sha256" {
        "SHA-256 verified"
    } else {
        "Registry"
    };
    let how = match r.distribution {
        DistKind::Binary => "Binary",
        DistKind::Npx => "npm",
        DistKind::Uvx => "uv",
        DistKind::Auto => "",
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
        let target = ochre_engine::acp_auth::Target::Agent(id.clone());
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
        let mut done = Button::new(if s.signed_in { "Done" } else { "Skip for now" })
            .control_size(ControlSize::Small)
            .variant(if s.signed_in {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Outline
            });
        if !s.active() {
            done = done.on_press(|state: &mut AppState| state.acp_add = None);
        }
        Dialog::new("acp-add", "Add provider")
            .description(format!("Sign in to {label}."))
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
        .label("Search ACP Registry")
        .placeholder("Search agents…")
        .width(None)
        .on_edit(|state: &mut AppState| {
            &mut state.acp_add.get_or_insert_with(Default::default).query
        })
        .on_submit(|state: &mut AppState, _| state.search_acp_registry())
        .build(kit)
        .key("acp-search");
    let mut results = col().w_full();
    if add.searching {
        results = results.child(
            text("Searching the registry...")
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
                        text("No compatible agents found")
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text("Try a broader search.")
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    ),
            );
        }
        for r in list {
            results = results.child(result_row(r, add, kit));
        }
    }
    let local_input = |edit: &TextEdit, label: &'static str, hint: &'static str, slot: usize| {
        col()
            .w_full()
            .gap(4.0)
            .child(
                text(label)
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
            text("Local ACP command")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text("Run an installed ACP executable on this machine.")
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(local_input(
            &add.local_label,
            "Label",
            "Shown in the provider list.",
            0,
        ))
        .child(local_input(
            &add.local_command,
            "Executable",
            "C:\\path\\to\\agent.exe",
            1,
        ))
        .child(local_input(&add.local_args, "Arguments", "acp", 2))
        .children(
            add.local_error
                .clone()
                .map(|e| text(e).font(kit.ty.small).color(kit.c.danger.fg).wrap()),
        )
        .child(
            row().w_full().justify_end().child(
                Button::new("Add instance")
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
                    text("Or choose from ACP Registry")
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
    Dialog::new("acp-add", "Add provider")
        .description("Select an ACP or configure one manually.")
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
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            crate::app::Incoming::AcpSearch(
                ochre
                    .acp_registry_search(&query)
                    .await
                    .map_err(|e| e.to_string()),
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
        let (ochre, id) = (self.ochre.clone(), agent_id.to_owned());
        self.spawn_message(async move {
            let result = ochre
                .add_acp_registry_agent(&id, None, DistKind::Auto)
                .await
                .map_err(|e| e.to_string());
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
                self.ochre.discover_auth(&agent.id, true);
                self.refresh_auth(&ochre_engine::acp_auth::Target::Agent(agent.id).key());
            }
            Err(e) => {
                if let Some(add) = self.acp_add.as_mut() {
                    add.busy.remove(&agent_id);
                }
                self.toast(
                    "Could not add the agent",
                    Some(e),
                    true,
                    ochre_engine::source_control::Cta::None,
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
        match self
            .ochre
            .add_local_acp_agent(&add.local_label.text, &add.local_command.text, args)
        {
            Ok(agent) => {
                self.acp_add = None;
                self.reload_acp_agents();
                self.toast(
                    "Provider instance added",
                    Some(format!("ACP agent '{}' was added.", agent.label)),
                    false,
                    ochre_engine::source_control::Cta::None,
                );
            }
            Err(e) => add.local_error = Some(e.to_string()),
        }
    }

    pub(crate) fn toggle_acp_agent(&mut self, id: &str) {
        if let Some(a) = self.settings.acp_agents.iter_mut().find(|a| a.id == id) {
            a.enabled = !a.enabled;
        }
        self.save_settings();
        self.check_acp_agents();
    }

    pub(crate) fn remove_acp_agent(&mut self, id: &str) {
        let (ochre, id) = (self.ochre.clone(), id.to_owned());
        self.spawn_message(async move {
            match ochre.remove_acp_agent(&id).await {
                Ok(()) => crate::app::Incoming::AcpRemoved,
                Err(e) => crate::app::Incoming::Toast {
                    title: "Could not remove the agent".into(),
                    description: Some(e.to_string()),
                },
            }
        });
    }

    /// Takes the engine's list of added agents (it changed outside the settings page).
    pub(crate) fn reload_acp_agents(&mut self) {
        self.settings.acp_agents = self.ochre.settings().acp_agents;
        self.acp_edits = agent_edits(&self.settings.acp_agents);
        self.check_acp_agents();
    }

    /// Whether each added agent can launch (its install or command on disk).
    pub(crate) fn check_acp_agents(&mut self) {
        self.acp_status = self
            .settings
            .acp_agents
            .iter()
            .map(|a| (a.id.clone(), self.ochre.acp_agent_status(&a.id)))
            .collect();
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
