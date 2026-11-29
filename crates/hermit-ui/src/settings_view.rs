//! The settings route (T3's settings page): thread defaults, the notification webhook and the
//! read-only MCP connection info. Every change saves at once, with errors shown inline.

use std::time::Duration;

use hermit_core::ProviderKind;
use rune::{Color, El, Icon, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance, Switch, TextInput,
};

use crate::app::AppState;
use crate::icons;
use crate::labels::{permission_label, supported_modes};

const PAGE_WIDTH: f32 = 640.0;

pub(crate) fn settings_page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let header = row()
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .fill(kit.c.bg_base)
        .child(icon_action(
            &icons::ARROW_LEFT,
            "Back",
            kit,
            |state: &mut AppState| state.close_settings(),
        ))
        .child(
            text("Settings")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        );

    // T3 splits settings into sub-pages; a page taller than the window scrolls.
    let section = match PAGES.get(state.settings_page).copied().unwrap_or(PAGES[0]) {
        "General" => new_threads_section(state, kit, overlays),
        "Notifications" => webhook_section(state, kit),
        "Providers" => providers_section(state, kit),
        "Connections" => connect_section(state, kit),
        _ => import_section(state, kit),
    };
    let mut nav = col().w(180.0).gap(2.0).pt(20.0).px(10.0);
    for (index, name) in PAGES.iter().enumerate() {
        let selected = index == state.settings_page;
        nav = nav.child(
            row()
                .key(format!("settings-nav-{name}"))
                .role("tab")
                .label(*name)
                .focusable(true)
                .w_full()
                .h(30.0)
                .px(10.0)
                .center_y()
                .radius(kit.radius.md)
                .fill(if selected {
                    kit.c.layer_03
                } else {
                    Color::TRANSPARENT
                })
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.settings_page = index)
                .child(text(*name).font(kit.ty.ui).color(if selected {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })),
        );
    }
    let body = col()
        .key("settings-body")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(24.0)
        .pt(20.0)
        .pb(32.0)
        .gap(16.0)
        .children(
            state
                .settings_error
                .as_deref()
                .map(|error| error_banner(error, kit).max_w(PAGE_WIDTH)),
        )
        .child(section.w_full().max_w(PAGE_WIDTH).key("settings-page"));

    col()
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .child(header)
        .child(row().w_full().grow(1.0).min_h(0.0).child(nav).child(body))
}

/// Settings sub-pages, in T3's order where they overlap (General, Notifications, Connections).
pub(crate) const PAGES: [&str; 5] = [
    "General",
    "Providers",
    "Notifications",
    "Connections",
    "Import",
];

fn error_banner(error: &str, kit: &Kit) -> El {
    row()
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.lg)
        .fill(kit.c.danger.bg)
        .child(text(error).font(kit.ty.small).color(kit.c.danger.fg).wrap())
        .child(
            Button::new("Dismiss")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(|state: &mut AppState| state.settings_error = None)
                .build(kit),
        )
}

fn section(kit: &Kit, title: &str, description: &str, rows: Vec<El>) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(
            col()
                .w_full()
                .px(4.0)
                .gap(2.0)
                .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
                .child(
                    text(description)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        )
        .child(section_card(kit, rows))
}

/// T3's settings group: a rounded card whose rows divide.
fn section_card(kit: &Kit, rows: Vec<El>) -> El {
    let mut card = col()
        .w_full()
        .radius(kit.radius.xl)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01);
    for (index, row) in rows.into_iter().enumerate() {
        card = card.child(if index == 0 {
            row
        } else {
            row.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        });
    }
    card
}

fn settings_row(kit: &Kit, title: &str, description: Option<&str>, control: El) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(24.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .children(
                    description
                        .map(|line| text(line).font(kit.ty.small).color(kit.c.text_muted).wrap()),
                ),
        )
        .child(control)
}

fn icon_action(
    icon: &'static Icon,
    label: &'static str,
    kit: &Kit,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(label)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press(on_press)
        .child(rune::icon(icon, 15.0).color(kit.c.icon_muted))
}

fn icon_action_tx(
    icon: &'static Icon,
    label: &'static str,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(label)
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(rune::icon(icon, 13.0).color(kit.c.icon_muted))
}

// ---- New threads ----

fn new_threads_section(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let provider_labels: Vec<&str> = ProviderKind::SUPPORTED.iter().map(|k| k.label()).collect();
    let provider = Select::new("settings-provider", &provider_labels)
        .appearance(SelectAppearance::Field)
        .width(220.0)
        .label("Default provider")
        .current(Some(state.settings.default_provider.label()))
        .open(state.provider_select_open)
        .on_toggle(|state: &mut AppState| {
            state.provider_select_open = !state.provider_select_open;
        })
        .on_close(|state: &mut AppState| state.provider_select_open = false)
        .on_choose(|state: &mut AppState, option, _| {
            for kind in ProviderKind::SUPPORTED {
                if kind.label() == option {
                    state.set_default_provider(kind);
                    break;
                }
            }
        })
        .build(kit, overlays);

    let model = TextInput::new(&state.settings_edits.model)
        .label("Default model")
        .placeholder("Provider default")
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.model)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);

    let modes = supported_modes(state.settings.default_provider);
    let mode_labels: Vec<&str> = modes.iter().map(|mode| permission_label(*mode)).collect();
    let permission = Select::new("settings-permission", &mode_labels)
        .appearance(SelectAppearance::Field)
        .width(220.0)
        .label("Default permission mode")
        .current(Some(permission_label(
            state.settings.default_permission_mode,
        )))
        .open(state.permission_select_open)
        .on_toggle(|state: &mut AppState| {
            state.permission_select_open = !state.permission_select_open;
        })
        .on_close(|state: &mut AppState| state.permission_select_open = false)
        .on_choose(move |state: &mut AppState, option, _| {
            if let Some(mode) = modes.iter().find(|mode| permission_label(**mode) == option) {
                state.set_default_permission(*mode);
            }
        })
        .build(kit, overlays);

    let worktrees = TextInput::new(&state.settings_edits.worktrees)
        .label("Worktrees folder")
        .placeholder(r"C:\src\hermit-worktrees")
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.worktrees)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);

    section(
        kit,
        "New threads",
        "What every thread starts with unless you change it in the composer.",
        vec![
            settings_row(
                kit,
                "Default provider",
                Some("The agent new threads run."),
                provider,
            ),
            settings_row(
                kit,
                "Default model",
                Some("Empty uses the provider's own default model."),
                model,
            ),
            settings_row(
                kit,
                "Default permission mode",
                Some("Only modes the provider enforces natively are offered."),
                permission,
            ),
            settings_row(
                kit,
                "Worktrees folder",
                Some(
                    "Where thread worktrees are created. Empty uses the default inside Hermit's data folder.",
                ),
                worktrees,
            ),
            settings_row(
                kit,
                "Generate titles",
                Some("Name new threads from their first message with one small Claude call."),
                Switch::new(state.settings.auto_titles)
                    .web()
                    .label("Generate titles")
                    .hide_label()
                    .on_toggle(|state: &mut AppState| {
                        state.settings.auto_titles = !state.settings.auto_titles;
                        state.save_settings();
                    })
                    .build(kit),
            ),
        ],
    )
}

// ---- Webhook ----

fn webhook_section(state: &AppState, kit: &Kit) -> El {
    let url = TextInput::new(&state.settings_edits.webhook_url)
        .label("Webhook URL")
        .placeholder("http://127.0.0.1:18789/hooks/wake")
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.webhook_url)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);

    let token = TextInput::new(&state.settings_edits.webhook_token)
        .label("Webhook token")
        .placeholder("Optional")
        .width(Some(240.0))
        .secure()
        .revealed(state.reveal_webhook_token)
        .trailing(icon_action_tx(
            if state.reveal_webhook_token {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            "Reveal webhook token",
            kit,
            |state: &mut AppState, _| state.reveal_webhook_token = !state.reveal_webhook_token,
        ))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.webhook_token)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);

    let idle = switch_row(
        "Notify when a thread finishes",
        state
            .settings
            .webhook
            .as_ref()
            .is_some_and(|hook| hook.on_idle),
        |state: &mut AppState| state.toggle_webhook_idle(),
    )
    .build(kit);
    let waiting = switch_row(
        "Notify when a thread needs a response",
        state
            .settings
            .webhook
            .as_ref()
            .is_some_and(|hook| hook.on_waiting),
        |state: &mut AppState| state.toggle_webhook_waiting(),
    )
    .build(kit);

    section(
        kit,
        "Webhook",
        "POSTs a short notice when a thread finishes or needs a response. Only thread ids and statuses are sent, never thread content — for example to OpenClaw's /hooks/wake.",
        vec![
            settings_row(
                kit,
                "Webhook URL",
                Some("Empty turns notifications off."),
                url,
            ),
            settings_row(
                kit,
                "Bearer token",
                Some("Sent as Authorization: Bearer <token>."),
                token,
            ),
            settings_row(
                kit,
                "Thread finished",
                Some("Notify when a thread goes idle."),
                idle,
            ),
            settings_row(
                kit,
                "Needs a response",
                Some("Notify when a thread waits on an approval."),
                waiting,
            ),
        ],
    )
}

fn switch_row(
    label: &'static str,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> Switch {
    Switch::new(checked)
        .web()
        .label(label)
        .hide_label()
        .on_toggle(on_toggle)
}

// ---- Connect an agent ----

fn connect_section(state: &AppState, kit: &Kit) -> El {
    let Some(endpoint) = &state.endpoint else {
        return section(
            kit,
            "Connect an agent",
            "Point an MCP client at Hermit to let an agent drive threads.",
            vec![settings_row(
                kit,
                "Endpoint",
                Some("Not written yet; it appears once this Hermit owns its data folder."),
                text("").font(kit.ty.small).color(kit.c.text_muted),
            )],
        );
    };
    let command = value_chip(kit, "hermit mcp", None, |tx: &mut Tx| {
        tx.copy("hermit mcp");
    });
    let url_value = endpoint.url.clone();
    let url = value_chip(kit, &endpoint.url, None, move |tx: &mut Tx| {
        tx.copy(url_value.clone());
    });
    let shown = if state.reveal_endpoint_token {
        endpoint.token.clone()
    } else {
        "•".repeat(12)
    };
    let token = value_chip(
        kit,
        &shown,
        Some(icon_action_tx(
            if state.reveal_endpoint_token {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            "Reveal token",
            kit,
            |state: &mut AppState, _| state.reveal_endpoint_token = !state.reveal_endpoint_token,
        )),
        {
            let secret = endpoint.token.clone();
            move |tx: &mut Tx| {
                let _ = tx.copy_secret(secret.clone(), Duration::from_secs(30));
            }
        },
    );

    section(
        kit,
        "Connect an agent",
        "Point an MCP client at Hermit to let an agent drive threads. Agents that launch a command use `hermit mcp`; agents that dial a URL use the endpoint below with the token as its bearer.",
        vec![
            settings_row(
                kit,
                "Command",
                Some("Run in the agent's own shell."),
                command,
            ),
            settings_row(
                kit,
                "URL",
                Some("Hermit's MCP endpoint on this machine."),
                url,
            ),
            settings_row(kit, "Token", Some("Also in <home>/endpoint.json."), token),
        ],
    )
}

/// A read-only value in a chip, with optional leading control and a copy button.
fn value_chip(kit: &Kit, value: &str, leading: Option<El>, copy: impl Fn(&mut Tx) + 'static) -> El {
    row()
        .h(30.0)
        .w(280.0)
        .radius(kit.radius.md)
        .fill(kit.c.layer_02)
        .border(1.0, kit.c.border_muted)
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .children(leading)
        .child(
            text(value)
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(icon_action_tx(&icons::COPY, "Copy", kit, move |_, tx| {
            copy(tx)
        }))
}

/// Unused today but kept for the section titles' hover-free look.
#[allow(dead_code)]
fn faint_text(kit: &Kit, value: &str) -> El {
    text(value).font(kit.ty.small).color(Color::TRANSPARENT)
}

fn import_section(state: &AppState, kit: &Kit) -> El {
    let busy = state.import_status.as_deref() == Some("Importing…");
    let button = Button::new(if busy { "Importing…" } else { "Import" })
        .variant(if busy {
            ButtonVariant::Loading
        } else {
            ButtonVariant::Outline
        })
        .disabled(busy)
        .on_press(|state: &mut AppState| state.import_t3())
        .build(kit);
    let mut rows = vec![settings_row(
        kit,
        "Import from T3 Code",
        Some(
            "Copies projects and threads from T3 Code on this machine. Reads a copy of its database; importing again adds only what is new.",
        ),
        button,
    )];
    if let Some(line) = state.import_status.as_ref().filter(|_| !busy) {
        rows.push(
            row().w_full().px(16.0).py(10.0).child(
                text(line.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            ),
        );
    }
    section(kit, "Import", "Bring your existing history along.", rows)
}

// ---- Providers (T3's settings.providers) ----

fn providers_section(state: &AppState, kit: &Kit) -> El {
    let mut cards = col().w_full().gap(16.0);
    for kind in ProviderKind::SUPPORTED {
        let settings = state.settings.provider(kind);
        let status = state.provider_status.get(&kind);
        let (dot, line) = match status {
            None => (kit.c.text_faint, "Checking…".to_owned()),
            Some(s) if !s.enabled => (kit.c.text_faint, "Turned off".to_owned()),
            Some(s) => match (&s.version, &s.message) {
                (Some(v), None) => (kit.c.success.fg, format!("{v} · {}", s.binary)),
                (_, Some(m)) => (kit.c.danger.fg, m.clone()),
                (None, None) => (kit.c.warning.fg, "Installed; version unknown".to_owned()),
            },
        };
        let Some([binary, args, env]) = state.settings_edits.providers.get(&kind) else {
            continue;
        };
        let field =
            |edit: &rune::TextEdit, label: &'static str, hint: &'static str, slot: usize| {
                TextInput::new(edit)
                    .label(label)
                    .placeholder(hint)
                    .width(Some(280.0))
                    .on_edit(move |state: &mut AppState| {
                        &mut state.settings_edits.providers.entry(kind).or_default()[slot]
                    })
                    .on_change(|state: &mut AppState, _| state.save_settings())
                    .build(kit)
            };
        let (env_help, env_hint) = match kind {
            ProviderKind::ClaudeCode => (
                "One KEY=VALUE per line; CLAUDE_CONFIG_DIR picks another Claude account.",
                r"CLAUDE_CONFIG_DIR=C:\Users\me\.claude-work",
            ),
            _ => ("One KEY=VALUE per line, passed to the CLI.", "KEY=value"),
        };
        let enabled = Switch::new(settings.enabled)
            .web()
            .label("Enabled")
            .hide_label()
            .on_toggle(move |state: &mut AppState| state.toggle_provider_enabled(kind))
            .build(kit);
        let status_row = row()
            .gap(8.0)
            .center_y()
            .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
            .child(
                text(line)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                Button::new("Refresh")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| state.check_providers(true))
                    .build(kit),
            );
        cards = cards.child(section(
            kit,
            kind.label(),
            "",
            vec![
                row().w_full().px(16.0).py(10.0).child(status_row.w_full()),
                settings_row(
                    kit,
                    "Enabled",
                    Some("Turned-off providers cannot start threads."),
                    enabled,
                ),
                settings_row(
                    kit,
                    "Executable",
                    Some("Empty finds it on PATH."),
                    field(binary, "Executable", "On PATH", 0),
                ),
                settings_row(
                    kit,
                    "Extra arguments",
                    Some("Added to every launch."),
                    field(args, "Extra arguments", "--flag value", 1),
                ),
                settings_row(
                    kit,
                    "Environment",
                    Some(env_help),
                    rune_kit::TextArea::new(env)
                        .label("Environment")
                        .placeholder(env_hint)
                        .width(Some(280.0))
                        .auto_grow(1, 4)
                        .on_edit(move |state: &mut AppState| {
                            &mut state.settings_edits.providers.entry(kind).or_default()[2]
                        })
                        .on_change(|state: &mut AppState, _| state.save_settings())
                        .build(kit),
                ),
            ],
        ));
    }
    cards
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use hermit_engine::{Config, Hermit};

    /// The settings body scrolls with the wheel when its page is taller than the window.
    #[test]
    fn settings_body_scrolls_with_the_wheel() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let home = tempfile::tempdir().expect("tempdir");
        let hermit = rt
            .block_on(Hermit::open(Config {
                home: home.path().to_path_buf(),
                claude_binary: None,
                opencode_binary: None,
            }))
            .expect("hermit");
        let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(rt));
        let mut state = AppState::new(hermit, rt.handle().clone());
        state.settings_open = true;
        state.settings_page = super::PAGES
            .iter()
            .position(|p| *p == "Providers")
            .expect("page");
        let mut ui = rune::Runtime::new(
            state,
            crate::view::view,
            (1280.0, 500.0),
            rune::Env::new(true, 1.0),
        );
        ui.frame(0.0);
        let top = |ui: &rune::Runtime<AppState>| ui.presented("settings-page").expect("page").0[1];
        let before = top(&ui);
        let (body, _) = ui.presented("settings-body").expect("body");
        let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
        ui.pointer_move(x, y);
        ui.wheel(x, y, -400.0);
        for i in 1..=60 {
            ui.frame(f64::from(i) / 60.0);
        }
        assert!(
            top(&ui) < before - 100.0,
            "page moved from {before} to {}",
            top(&ui)
        );
    }
}
