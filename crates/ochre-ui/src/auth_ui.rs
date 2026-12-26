//! The Account row of a provider's setup (T3's `ProviderAuthenticationSection`): which sign-in
//! method, Sign in / Change account / Retry sign-in / Cancel / Sign out, the login terminal, and
//! the browser link a sign-in hands over.

use crate::dialog::Dialog;
use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use ochre_wire::auth::{AuthKind, AuthState, Interaction, Phase, Target};
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::layout::tap;

/// The login terminal's pane id.
pub(crate) fn terminal_id(target: &Target) -> String {
    format!("auth:{}", target.key())
}

/// The target of a login terminal's pane id.
pub(crate) fn target_of_terminal(id: &str) -> Option<Target> {
    target_of_key(id.strip_prefix("auth:")?)
}

pub(crate) fn target_of_key(key: &str) -> Option<Target> {
    Target::from_key(key)
}

fn provider_label(state: &AppState, target: &Target) -> String {
    match target {
        Target::Agent(id) => state
            .settings
            .acp_agents
            .iter()
            .find(|a| &a.id == id)
            .map_or_else(|| id.clone(), |a| a.label.clone()),
        Target::Builtin(kind) => kind.label().to_owned(),
    }
}

/// Antigravity's key methods connect rather than sign in (T3's credential wording).
fn key_method(state: &AppState, target: &Target) -> bool {
    *target == Target::Builtin(ProviderKind::Antigravity)
        && !ochre_wire::antigravity::browser_method(&state.settings.antigravity.auth_method)
}

/// T3's description line for the Account row.
fn description(s: &AuthState, key: bool) -> String {
    match s.phase {
        Phase::Starting => s.message.clone().unwrap_or_else(|| {
            if key {
                t!("Connecting…")
            } else {
                t!("Starting sign-in…")
            }
        }),
        Phase::Verifying if key => t!("Checking credentials and loading models…"),
        Phase::Verifying => t!("Checking your account…"),
        Phase::Waiting => match s.interaction {
            Interaction::Terminal => t!("Complete sign-in in the terminal below."),
            Interaction::Code { .. } => t!("Enter your credentials below."),
            _ => t!("Finish signing in in your browser."),
        },
        _ if s.signed_in => t!("Signed in."),
        _ if key => t!("Connect on this computer to load models."),
        _ if s.discovering || s.methods.is_none() => t!("Discovering sign-in methods…"),
        _ if s.methods.as_ref().is_some_and(Vec::is_empty) => {
            t!("No in-app sign-in advertised. Follow the provider's docs to finish setup.")
        }
        _ => t!("Sign in on this computer."),
    }
}

/// The Account row and what the sign-in shows under it.
pub(crate) fn account_rows(state: &AppState, kit: &Kit, target: &Target) -> Vec<El> {
    let key = target.key();
    let s = state.auth_states.get(&key).cloned().unwrap_or_default();
    let methods = s.methods.clone().unwrap_or_default();
    let connects = key_method(state, target);
    let mut controls = row().gap(8.0).center_y();
    // The method choice, when there is more than one and nothing runs.
    if methods.len() > 1 && !s.active() {
        let picked = state.auth_method_picks.get(&key).cloned();
        let current = picked
            .as_ref()
            .and_then(|p| methods.iter().find(|m| &m.id == p))
            .map_or_else(|| t!("Provider default"), |m| m.name.clone());
        let items: Vec<(String, String)> =
            std::iter::once(("default".to_owned(), t!("Provider default")))
                .chain(methods.iter().map(|m| (m.id.clone(), m.name.clone())))
                .collect();
        let anchor = format!("auth-method-{key}");
        let pick_key = key.clone();
        let anchor_for_menu = anchor.clone();
        controls = controls.child(
            row()
                .key(anchor)
                .role("button")
                .label(t!("Sign-in method"))
                .focusable(true)
                .h(tap(28.0))
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_muted)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    let key = pick_key.clone();
                    let current = "default".to_owned();
                    state.show_menu(
                        tx,
                        rune::PopupMenu::picker(items.clone(), &current),
                        anchor_for_menu.clone(),
                        move |state: &mut AppState, picked, _| match picked
                            .filter(|p| *p != "default")
                        {
                            Some(p) => {
                                state.auth_method_picks.insert(key.clone(), p.to_owned());
                            }
                            None => {
                                state.auth_method_picks.remove(&key);
                            }
                        },
                    );
                })
                .child(
                    text(current)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                )
                .child(rune::icon(&crate::icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint)),
        );
    }
    let enabled = match target {
        Target::Agent(id) => state
            .settings
            .acp_agents
            .iter()
            .any(|a| &a.id == id && a.enabled),
        Target::Builtin(kind) => state.settings.provider(*kind).enabled,
    };
    if s.active() {
        let t = target.clone();
        controls = controls.child(
            Button::new(jsx!("Cancel"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| state.cancel_sign_in(&t))
                .build(kit)
                .key(format!("auth-cancel-{key}")),
        );
    } else {
        let label = match (
            s.signed_in,
            matches!(s.phase, Phase::Failed | Phase::Cancelled),
            connects,
        ) {
            (true, _, _) => t!("Change account"),
            (_, true, true) => t!("Retry connection"),
            (_, true, false) => t!("Retry sign-in"),
            (_, _, true) => t!("Connect"),
            _ => t!("Sign in"),
        };
        let usable = enabled && !methods.is_empty() && !s.discovering;
        let t = target.clone();
        let mut b = Button::new(label)
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline);
        if usable {
            b = b.on_press(move |state: &mut AppState| state.start_sign_in(&t));
        }
        let mut b = b.build(kit).key(format!("auth-sign-in-{key}"));
        if !usable {
            b = b.opacity(0.5);
        }
        controls = controls.child(b);
        let signs_out = matches!(target, Target::Agent(_))
            || *target == Target::Builtin(ProviderKind::Antigravity);
        if s.signed_in && signs_out && s.can_logout {
            let k = key.clone();
            controls = controls.child(
                Button::new(jsx!("Sign out"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |state: &mut AppState| {
                        state.auth_sign_out_confirm = Some(k.clone())
                    })
                    .build(kit)
                    .key(format!("auth-sign-out-{key}")),
            );
        }
    }
    let mut desc = col()
        .gap(2.0)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            text(t!("Account"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(description(&s, connects))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    if matches!(s.phase, Phase::Failed)
        && let Some(m) = &s.message
    {
        desc = desc.child(
            text(m.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    // How the chosen method signs in, in a line (Antigravity's method is its own setting).
    if !s.active()
        && !s.signed_in
        && *target != Target::Builtin(ProviderKind::Antigravity)
        && let Some(m) = state
            .auth_method_picks
            .get(&key)
            .and_then(|p| methods.iter().find(|m| &m.id == p))
            .or_else(|| methods.first())
    {
        let how = match &m.kind {
            AuthKind::Agent => m.description.clone().unwrap_or_else(|| m.name.clone()),
            AuthKind::Terminal { .. } => {
                t!(
                    "{method}: runs the login command in a terminal here.",
                    method = m.name.clone()
                )
            }
            AuthKind::Credentials { vars, .. } => t!(
                "Set {variables} under this provider's environment variables, then sign in.",
                variables = vars.join(", ")
            ),
        };
        desc = desc.child(text(how).font(kit.ty.small).color(kit.c.text_faint).wrap());
    }
    let mut rows = vec![
        row()
            .key(format!("auth-row-{key}"))
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(12.0)
            .center_y()
            .child(desc)
            .child(controls),
    ];
    match &s.interaction {
        Interaction::Terminal => {
            let id = terminal_id(target);
            rows.push(
                col()
                    .key(format!("auth-terminal-{key}"))
                    .w_full()
                    .px(16.0)
                    .pb(12.0)
                    .child(
                        el().w_full()
                            .h(256.0)
                            .radius(kit.radius.md)
                            .border(1.0, kit.c.border_muted)
                            .fill(kit.c.layer_01)
                            .label(t!("Provider sign-in terminal"))
                            .child(crate::terminal_view::terminal_screen(state, &id, kit)),
                    ),
            );
        }
        Interaction::Browser { url, message } => {
            let (open_url, copy_url) = (url.clone(), url.clone());
            let (t1, t2) = (target.clone(), target.clone());
            rows.push(
                col()
                    .key(format!("auth-browser-{key}"))
                    .w_full()
                    .px(16.0)
                    .pb(12.0)
                    .gap(8.0)
                    .children((!message.is_empty()).then(|| {
                        text(message.clone()).font(kit.ty.small).color(kit.c.text_muted).wrap()
                    }))
                    .child(
                        text(url.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .wrap()
                            .padding(8.0)
                            .radius(kit.radius.md)
                            .fill(kit.c.layer_01),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .child(
                                Button::new(jsx!("Open browser"))
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                        if state.try_host_url(&open_url, tx).is_err() {
                                            state.toast(
                                                t!("Could not open the sign-in page. Copy the link and open it in your browser."),
                                                None,
                                                true,
                                                ochre_wire::source_control::Cta::None,
                                            );
                                        }
                                        state.answer_sign_in_link(&t1, true);
                                    })
                                    .build(kit)
                                    .key(format!("auth-open-{key}")),
                            )
                            .child(
                                Button::new(t!("Copy sign-in link"))
                                    .control_size(ControlSize::Small)
                                    .variant(ButtonVariant::Outline)
                                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                        tx.copy(copy_url.clone());
                                        state.answer_sign_in_link(&t2, true);
                                    })
                                    .build(kit)
                                    .key(format!("auth-copy-{key}")),
                            ),
                    ),
            );
        }
        Interaction::Code { url, message } => {
            let (open_url, copy_url) = (url.clone(), url.clone());
            let submit = target.clone();
            let submit2 = target.clone();
            rows.push(
                col()
                    .key(format!("auth-code-{key}"))
                    .w_full()
                    .px(16.0)
                    .pb(12.0)
                    .gap(8.0)
                    .child(
                        text(url.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .wrap()
                            .padding(8.0)
                            .radius(kit.radius.md)
                            .fill(kit.c.layer_01),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .child(
                                Button::new(jsx!("Open browser"))
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                        if state.try_host_url(&open_url, tx).is_err() {
                                            state.toast(
                                                t!("Could not open the sign-in page. Copy the link and open it in your browser."),
                                                None,
                                                true,
                                                ochre_wire::source_control::Cta::None,
                                            );
                                        }
                                    })
                                    .build(kit)
                                    .key(format!("auth-open-{key}")),
                            )
                            .child(
                                Button::new(t!("Copy sign-in link"))
                                    .control_size(ControlSize::Small)
                                    .variant(ButtonVariant::Outline)
                                    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                                        tx.copy(copy_url.clone());
                                    })
                                    .build(kit)
                                    .key(format!("auth-copy-{key}")),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                crate::broadcast::TextInput::new(&state.auth_code_edit)
                                    .label(message.clone())
                                    .placeholder(message.clone())
                                    .width(Some(280.0))
                                    .on_edit(|state: &mut AppState| &mut state.auth_code_edit)
                                    .on_submit(move |state: &mut AppState, _| {
                                        state.submit_auth_code(&submit)
                                    })
                                    .build(kit)
                                    .key(format!("auth-code-input-{key}")),
                            )
                            .child(
                                Button::new(t!("Connect"))
                                    .control_size(ControlSize::Small)
                                    .on_press(move |state: &mut AppState| {
                                        state.submit_auth_code(&submit2)
                                    })
                                    .build(kit)
                                    .key(format!("auth-code-connect-{key}")),
                            ),
                    ),
            );
        }
        Interaction::None => {}
    }
    rows
}

/// "Sign out of …?" (T3's confirmation).
pub(crate) fn sign_out_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(key) = &state.auth_sign_out_confirm else {
        return;
    };
    let Some(target) = target_of_key(key) else {
        return;
    };
    let name = provider_label(state, &target);
    let t = target.clone();
    Dialog::new("auth-sign-out", jsx!("Sign out"))
        .description(t!(
            "Sign out of {name} on this computer? This stops running threads that share this sign-in. Thread history is kept.",
            name = name
        ))
        .width(420.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.auth_sign_out_confirm = None)
        .child(
            row()
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|state: &mut AppState| state.auth_sign_out_confirm = None)
                        .build(kit),
                )
                .child(
                    Button::new(jsx!("Sign out"))
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| state.sign_out(&t))
                        .build(kit)
                        .key("auth-sign-out-confirm"),
                ),
        )
        .build(kit, overlays);
}

impl AppState {
    /// Reads one target's sign-in from the engine (on its update, never per frame).
    pub(crate) fn refresh_auth(&mut self, key: &str) {
        let Some(target) = target_of_key(key) else {
            return;
        };
        self.read_auth(key.to_owned(), target, None);
    }

    /// Reads one target's sign-in; an agent's methods are discovered first when asked.
    pub(crate) fn read_auth(&mut self, key: String, target: Target, discover: Option<bool>) {
        let client = self.client.clone();
        let asked = target.clone();
        self.ask_then(
            async move {
                if let (Some(refresh), Target::Agent(id)) = (discover, &asked) {
                    let _ = client
                        .call::<ochre_wire::method::AuthDiscover>(
                            ochre_wire::auth::DiscoverParams {
                                id: id.clone(),
                                refresh,
                            },
                        )
                        .await;
                }
                client
                    .call::<ochre_wire::method::AuthStateMethod>(ochre_wire::auth::TargetParams {
                        target: asked,
                    })
                    .await
                    .unwrap_or_default()
            },
            move |state, s| state.apply_auth(&key, &target, s),
        );
    }

    fn apply_auth(&mut self, key: &str, target: &Target, s: AuthState) {
        // A sign-in that ended changes the provider's status line too.
        if let Target::Builtin(kind) = target
            && !s.active()
            && self.auth_states.get(key).is_some_and(AuthState::active)
        {
            self.check_provider(*kind, false);
        }
        let id = terminal_id(target);
        if matches!(s.interaction, Interaction::Terminal) {
            // The host pushes the login terminal's screen once it is followed.
            if self.terminal_panes.screen(&id).is_none()
                && let Some((thread, pane)) = self.pane_address(&id)
            {
                self.client.terminal_attach(&thread, &pane);
            }
        } else {
            self.terminal_panes.drop_screen(&id);
        }
        self.auth_states.insert(key.to_owned(), s);
    }

    /// Every provider's sign-in, and the added agents' methods (asked once).
    pub(crate) fn refresh_all_auth(&mut self) {
        for kind in [
            ProviderKind::ClaudeCode,
            ProviderKind::Codex,
            ProviderKind::Pi,
            ProviderKind::Muse,
            ProviderKind::Antigravity,
            ProviderKind::Kiro,
            ProviderKind::Grok,
            ProviderKind::Fx,
        ] {
            self.refresh_auth(&Target::Builtin(kind).key());
        }
        let ids: Vec<String> = self
            .settings
            .acp_agents
            .iter()
            .map(|a| a.id.clone())
            .collect();
        for id in ids {
            let target = Target::Agent(id);
            self.read_auth(target.key(), target, Some(false));
        }
    }

    pub(crate) fn start_sign_in(&mut self, target: &Target) {
        let method = self.auth_method_picks.get(&target.key()).cloned();
        self.engine_then::<ochre_wire::method::AuthStart>(
            ochre_wire::auth::StartParams {
                target: target.clone(),
                method,
            },
            false,
            |state, started| {
                if let Err(e) = started {
                    state.toast(
                        t!("Provider sign-in failed. Try again."),
                        Some(e),
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
            },
        );
    }

    pub(crate) fn sign_out(&mut self, target: &Target) {
        self.auth_sign_out_confirm = None;
        let (client, target) = (self.client.clone(), target.clone());
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::AuthSignOut>(ochre_wire::auth::TargetParams { target })
                .await
            {
                Ok(_) => crate::app::Incoming::Done,
                Err(e) => crate::app::Incoming::Toast {
                    title: t!("Could not sign out"),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }
}
