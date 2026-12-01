//! The Account row of a provider's setup (T3's `ProviderAuthenticationSection`): which sign-in
//! method, Sign in / Change account / Retry sign-in / Cancel / Sign out, the login terminal, and
//! the browser link a sign-in hands over.

use ochre_core::ProviderKind;
use ochre_engine::acp_auth::{AuthKind, AuthState, Interaction, Phase, Target};
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit};

use crate::app::AppState;

/// The login terminal's pane id.
pub(crate) fn terminal_id(target: &Target) -> String {
    format!("auth:{}", target.key())
}

/// The target of a login terminal's pane id.
pub(crate) fn target_of_terminal(id: &str) -> Option<Target> {
    target_of_key(id.strip_prefix("auth:")?)
}

pub(crate) fn target_of_key(key: &str) -> Option<Target> {
    if let Some(id) = key.strip_prefix("acp:") {
        return Some(Target::Agent(id.to_owned()));
    }
    ProviderKind::SUPPORTED
        .into_iter()
        .find(|k| format!("{k:?}") == key)
        .map(Target::Builtin)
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

/// T3's description line for the Account row.
fn description(s: &AuthState) -> String {
    match s.phase {
        Phase::Starting => s
            .message
            .clone()
            .unwrap_or_else(|| "Starting sign-in…".into()),
        Phase::Verifying => "Checking your account…".into(),
        Phase::Waiting => match s.interaction {
            Interaction::Terminal => "Complete sign-in in the terminal below.".into(),
            _ => "Finish signing in in your browser.".into(),
        },
        _ if s.signed_in => "Signed in.".into(),
        _ if s.discovering || s.methods.is_none() => "Discovering sign-in methods…".into(),
        _ if s.methods.as_ref().is_some_and(Vec::is_empty) => {
            "No in-app sign-in advertised. Follow the provider's docs to finish setup.".into()
        }
        _ => "Sign in on this computer.".into(),
    }
}

/// The Account row and what the sign-in shows under it.
pub(crate) fn account_rows(state: &AppState, kit: &Kit, target: &Target) -> Vec<El> {
    let key = target.key();
    let s = state.auth_states.get(&key).cloned().unwrap_or_default();
    let methods = s.methods.clone().unwrap_or_default();
    let mut controls = row().gap(8.0).center_y();
    // The method choice, when there is more than one and nothing runs.
    if methods.len() > 1 && !s.active() {
        let picked = state.auth_method_picks.get(&key).cloned();
        let current = picked
            .as_ref()
            .and_then(|p| methods.iter().find(|m| &m.id == p))
            .map_or_else(|| "Provider default".to_owned(), |m| m.name.clone());
        let items: Vec<(String, String)> =
            std::iter::once(("default".to_owned(), "Provider default".to_owned()))
                .chain(methods.iter().map(|m| (m.id.clone(), m.name.clone())))
                .collect();
        let anchor = format!("auth-method-{key}");
        let pick_key = key.clone();
        let anchor_for_menu = anchor.clone();
        controls = controls.child(
            row()
                .key(anchor)
                .role("button")
                .label("Sign-in method")
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_muted)
                .hover(kit.c.hover)
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                    let key = pick_key.clone();
                    let current = "default".to_owned();
                    tx.popup_menu(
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
            Button::new("Cancel")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| state.ochre.cancel_sign_in(&t))
                .build(kit)
                .key(format!("auth-cancel-{key}")),
        );
    } else {
        let label = if s.signed_in {
            "Change account"
        } else if matches!(s.phase, Phase::Failed | Phase::Cancelled) {
            "Retry sign-in"
        } else {
            "Sign in"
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
        if s.signed_in && matches!(target, Target::Agent(_)) && s.can_logout {
            let k = key.clone();
            controls = controls.child(
                Button::new("Sign out")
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
            text("Account")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(description(&s))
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
    // How the chosen method signs in, in a line.
    if !s.active()
        && !s.signed_in
        && let Some(m) = state
            .auth_method_picks
            .get(&key)
            .and_then(|p| methods.iter().find(|m| &m.id == p))
            .or_else(|| methods.first())
    {
        let how = match &m.kind {
            AuthKind::Agent => m.description.clone().unwrap_or_else(|| m.name.clone()),
            AuthKind::Terminal { .. } => {
                format!("{}: runs the login command in a terminal here.", m.name)
            }
            AuthKind::Credentials { vars, .. } => format!(
                "Set {} under this provider's environment variables, then sign in.",
                vars.join(", ")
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
                            .label("Provider sign-in terminal")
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
                                Button::new("Open browser")
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                        if tx.open_url(&open_url).is_err() {
                                            state.toast(
                                                "Could not open the sign-in page. Copy the link and open it in your browser.",
                                                None,
                                                true,
                                                ochre_engine::source_control::Cta::None,
                                            );
                                        }
                                        state.ochre.answer_sign_in_link(&t1, true);
                                    })
                                    .build(kit)
                                    .key(format!("auth-open-{key}")),
                            )
                            .child(
                                Button::new("Copy sign-in link")
                                    .control_size(ControlSize::Small)
                                    .variant(ButtonVariant::Outline)
                                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                        tx.copy(copy_url.clone());
                                        state.ochre.answer_sign_in_link(&t2, true);
                                    })
                                    .build(kit)
                                    .key(format!("auth-copy-{key}")),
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
    Dialog::new("auth-sign-out", "Sign out")
        .description(format!(
            "Sign out of {name} on this computer? This stops running threads that share this sign-in. Thread history is kept."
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
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|state: &mut AppState| state.auth_sign_out_confirm = None)
                        .build(kit),
                )
                .child(
                    Button::new("Sign out")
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
        let s = self.ochre.auth_state(&target);
        let id = terminal_id(&target);
        if matches!(s.interaction, Interaction::Terminal) {
            if let Some(t) = self.ochre.auth_terminal(&target) {
                self.terminal_panes.screens.insert(id, t.snapshot());
            }
        } else {
            self.terminal_panes.screens.remove(&id);
        }
        self.auth_states.insert(key.to_owned(), s);
    }

    /// Every provider's sign-in, and the added agents' methods (asked once).
    pub(crate) fn refresh_all_auth(&mut self) {
        for kind in [
            ProviderKind::ClaudeCode,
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
            self.ochre.discover_auth(&id, false);
            self.refresh_auth(&Target::Agent(id).key());
        }
    }

    pub(crate) fn start_sign_in(&mut self, target: &Target) {
        let method = self.auth_method_picks.get(&target.key()).cloned();
        if let Err(e) = self.ochre.start_sign_in(target.clone(), method) {
            self.toast(
                "Provider sign-in failed. Try again.",
                Some(e.to_string()),
                true,
                ochre_engine::source_control::Cta::None,
            );
        }
    }

    pub(crate) fn sign_out(&mut self, target: &Target) {
        self.auth_sign_out_confirm = None;
        let (ochre, target) = (self.ochre.clone(), target.clone());
        self.spawn_message(async move {
            match ochre.sign_out(&target).await {
                Ok(()) => crate::app::Incoming::Done,
                Err(e) => crate::app::Incoming::Toast {
                    title: "Could not sign out".into(),
                    description: Some(e.to_string()),
                },
            }
        });
    }
}
