//! Antigravity's setup in Settings → Providers (T3's `ProviderSetupSection` and the Antigravity
//! instance fields): the managed runtime (install, update, cancel, remove), the sign-in method
//! with its key or Google Cloud project, and the Account row.

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use ochre_wire::antigravity::{AUTH_METHODS, InstallPhase, InstallState};
use rune::{El, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::layout::tap;
use crate::settings_view::settings_row;

const KIND: ProviderKind = ProviderKind::Antigravity;

fn mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_000_000.0)
}

/// T3's runtime status line.
fn status_line(state: &AppState, s: &InstallState) -> String {
    let custom = state.settings.provider(KIND).binary.is_some();
    match s.phase {
        InstallPhase::Downloading => match s.total_bytes.filter(|t| *t > 0) {
            Some(total) => t!(
                "Downloading {downloaded} MB of {total} MB.",
                downloaded = mb(s.downloaded_bytes),
                total = mb(total)
            ),
            None => t!(
                "Downloading {downloaded} MB.",
                downloaded = mb(s.downloaded_bytes)
            ),
        },
        InstallPhase::Extracting => t!("Extracting Antigravity."),
        InstallPhase::Verifying => t!("Checking the downloaded runtime."),
        _ if s.installed_version.is_some() => t!("Installed."),
        _ if custom && state.settings.provider(KIND).enabled => {
            t!("The configured Antigravity runtime is unavailable.")
        }
        _ if custom => t!("The configured Antigravity runtime has not been checked."),
        _ => t!("Not installed."),
    }
}

/// The rows Antigravity's card adds: Runtime, Sign-in method, the method's fields, Account.
pub(crate) fn rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let s = &state.antigravity_install;
    let installing = s.installing();
    let auth_active = state
        .auth_states
        .get(&ochre_wire::auth::Target::Builtin(KIND).key())
        .is_some_and(ochre_wire::auth::AuthState::active);
    let mut controls = row().gap(8.0).center_y();
    if installing {
        controls = controls.child(
            Button::new(jsx!("Cancel installation"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.cancel_antigravity_install())
                .build(kit)
                .key("ag-install-cancel"),
        );
    } else if s.supported {
        let label = match (&s.installed_version, &s.version) {
            (Some(installed), Some(latest)) if installed != latest => t!("Update Antigravity"),
            (Some(_), _) => t!("Reinstall Antigravity"),
            _ if matches!(s.phase, InstallPhase::Failed | InstallPhase::Cancelled) => {
                t!("Retry installation")
            }
            _ if state
                .provider_status
                .get(&KIND)
                .is_some_and(|p| p.installed) =>
            {
                t!("Install managed runtime")
            }
            _ => t!("Install Antigravity"),
        };
        let mut b = Button::new(label)
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline);
        if !auth_active {
            b = b.on_press(|state: &mut AppState| state.install_antigravity());
        }
        let mut b = b.build(kit).key("ag-install");
        if auth_active {
            b = b.opacity(0.5);
        }
        controls = controls.child(b);
        if s.can_remove {
            controls = controls.child(
                row()
                    .key("ag-remove")
                    .role("button")
                    .label(t!("Remove downloaded runtime"))
                    .help(t!("Remove downloaded runtime"))
                    .focusable(true)
                    .size(tap(28.0), tap(28.0))
                    .center()
                    .radius(kit.radius.md)
                    .hover(kit.c.hover)
                    .on_press(|state: &mut AppState| state.antigravity_remove_confirm = true)
                    .child(rune::icon(&crate::icons::TRASH, 14.0).color(kit.c.icon_muted)),
            );
        }
    }
    let mut desc = col()
        .gap(2.0)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            text(t!("Runtime"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(t!("Install and manage Antigravity."))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(
            text(status_line(state, s))
                .font(kit.ty.small)
                .color(kit.c.text_base)
                .wrap(),
        );
    if let Some(m) = s.message.as_ref().filter(|_| !installing) {
        let color = if s.phase == InstallPhase::Failed {
            kit.c.danger.fg
        } else {
            kit.c.text_muted
        };
        desc = desc.child(text(m.clone()).font(kit.ty.small).color(color).wrap());
    }
    if state.settings.provider(KIND).binary.is_some() {
        desc = desc.child(
            text(jsx!(
                "Uses the custom binary path below. Installation keeps that path."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_faint)
            .wrap(),
        );
    } else if !s.supported {
        desc = desc.child(
            text(jsx!(
                "Automatic installation unavailable. Set a binary path or use another environment."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_faint)
            .wrap(),
        );
    }
    let mut rows = vec![
        row()
            .key("ag-runtime-row")
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(12.0)
            .center_y()
            .child(desc)
            .child(controls),
    ];

    // The sign-in method, and what it needs.
    let method = state.settings.antigravity.auth_method.clone();
    let items: Vec<(String, String)> = AUTH_METHODS
        .iter()
        .map(|(id, label)| ((*id).to_owned(), (*label).to_owned()))
        .collect();
    rows.push(settings_row(
        kit,
        &t!("Sign-in method"),
        Some(&t!("Google account and Gemini Enterprise use your existing plan. Gemini API key and Agent Platform charge per use to your key or Google Cloud project.")),
        crate::settings_view::owned_select(
            kit,
            "ag-auth-method",
            &t!("Sign-in method"),
            items,
            method.clone(),
            |state, id| {
                state.settings.antigravity.auth_method = id.to_owned();
                state.save_settings();
                state.check_providers(true);
                state.refresh_auth(&ochre_wire::auth::Target::Builtin(KIND).key());
            },
        ),
    ));
    let field = |slot: usize, label: String, hint: String, secure: bool| {
        let mut input = TextInput::new(&state.antigravity_edits[slot])
            .label(label)
            .placeholder(hint)
            .width(Some(280.0))
            .on_edit(move |state: &mut AppState| &mut state.antigravity_edits[slot])
            .on_change(move |state: &mut AppState, _| state.save_antigravity_field(slot));
        if secure {
            input = input.secure();
        }
        input.build(kit).key(format!("ag-field-{slot}"))
    };
    if matches!(method.as_str(), "gemini-api-key" | "agent-platform") {
        rows.push(settings_row(
            kit,
            &t!("API key"),
            Some(&t!(
                "Gemini or Vertex AI express key. Stored separately on this computer."
            )),
            field(0, t!("API key"), t!("Optional"), true),
        ));
    }
    if matches!(method.as_str(), "oauth-business" | "agent-platform") {
        rows.push(settings_row(
            kit,
            &t!("GCP project"),
            Some(&t!(
                "Required for Gemini Enterprise. Agent Platform uses it when no API key is set."
            )),
            field(1, t!("GCP project"), "my-project-id".to_owned(), false),
        ));
        rows.push(settings_row(
            kit,
            &t!("GCP location"),
            Some(&t!("Region for Gemini Enterprise or Agent Platform.")),
            field(2, t!("GCP location"), "us-central1".to_owned(), false),
        ));
    }
    rows.extend(crate::auth_ui::account_rows(
        state,
        kit,
        &ochre_wire::auth::Target::Builtin(KIND),
    ));
    rows
}

/// "Remove the downloaded Antigravity runtime?" (T3's confirmation).
pub(crate) fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if !state.antigravity_remove_confirm {
        return;
    }
    Dialog::new("ag-remove-runtime", t!("Remove downloaded runtime"))
        .description(t!("Remove the downloaded Antigravity runtime from this computer? Google sign-in and thread history are kept."))
        .width(420.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.antigravity_remove_confirm = false)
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
                        .on_press(|state: &mut AppState| state.antigravity_remove_confirm = false)
                        .build(kit),
                )
                .child(
                    Button::new(jsx!("Remove"))
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(|state: &mut AppState| state.remove_antigravity())
                        .build(kit)
                        .key("ag-remove-confirm"),
                ),
        )
        .build(kit, overlays);
}

impl AppState {
    /// The runtime's installation and the setting fields, read when Settings opens.
    pub(crate) fn refresh_antigravity(&mut self) {
        self.load_antigravity_state(|_| {});
        let s = &self.settings.antigravity;
        self.antigravity_edits = [
            crate::app::seeded_edit(None),
            crate::app::seeded_edit(s.gcp_project.as_deref()),
            crate::app::seeded_edit(s.gcp_location.as_deref()),
        ];
        // The key lives in the secret store: it fills in when the host answers.
        self.call_then::<ochre_wire::method::AntigravityApiKey>(
            Default::default(),
            |state, key| {
                if let Some(key) = key.ok().and_then(|k| k.key) {
                    state.antigravity_edits[0] = crate::app::seeded_edit(Some(&key));
                }
            },
        );
        // Google's current release, so setup can offer an update (at most hourly).
        let client = self.client.clone();
        self.spawn_message(async move {
            let _ = client
                .call::<ochre_wire::method::AntigravityReleaseCheck>(Default::default())
                .await;
            crate::app::Incoming::Done
        });
    }

    pub(crate) fn install_antigravity(&mut self) {
        self.engine_then::<ochre_wire::method::AntigravityInstallRun>(
            Default::default(),
            false,
            |state, installed| {
                if let Err(e) = installed {
                    state.toast(
                        t!("Provider setup failed. Try again."),
                        Some(e),
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
                state.load_antigravity_state(|_| {});
            },
        );
    }

    /// Reads the managed runtime's installation from the host, then runs `then` on it.
    pub(crate) fn load_antigravity_state(&self, then: impl FnOnce(&mut AppState) + Send + 'static) {
        self.call_then::<ochre_wire::method::AntigravityInstall>(
            Default::default(),
            |state, install| {
                state.antigravity_install = install.unwrap_or_default();
                then(state);
            },
        );
    }

    pub(crate) fn cancel_antigravity_install(&self) {
        self.call_then::<ochre_wire::method::AntigravityInstallCancel>(
            Default::default(),
            |_, _| {},
        );
    }

    pub(crate) fn remove_antigravity(&mut self) {
        self.antigravity_remove_confirm = false;
        let client = self.client.clone();
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::AntigravityRemove>(Default::default())
                .await
            {
                Ok(_) => crate::app::Incoming::Done,
                Err(e) => crate::app::Incoming::Toast {
                    title: t!("Provider setup failed."),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }

    /// A field changed: the key goes to the secret store, the project and location to settings.
    pub(crate) fn save_antigravity_field(&mut self, slot: usize) {
        let value = self.antigravity_edits[slot].text.trim().to_owned();
        match slot {
            0 => {
                let key = Some(value.clone()).filter(|v| !v.is_empty());
                self.engine_then::<ochre_wire::method::AntigravityApiKeySet>(
                    ochre_wire::antigravity::ApiKey { key },
                    false,
                    |state, saved| {
                        if let Err(e) = saved {
                            state.toast(
                                t!("Could not save the API key"),
                                Some(e),
                                true,
                                ochre_wire::source_control::Cta::None,
                            );
                        }
                    },
                );
            }
            1 => self.settings.antigravity.gcp_project = Some(value).filter(|v| !v.is_empty()),
            _ => self.settings.antigravity.gcp_location = Some(value).filter(|v| !v.is_empty()),
        }
        if slot != 0 {
            self.save_settings();
        }
        self.check_providers(true);
    }

    /// The code from the Antigravity page, for the running Google sign-in.
    pub(crate) fn submit_auth_code(&mut self, target: &ochre_wire::auth::Target) {
        let code = self.auth_code_edit.text.clone();
        self.engine_then::<ochre_wire::method::AuthSubmitCode>(
            ochre_wire::auth::SubmitCode {
                target: target.clone(),
                code,
            },
            false,
            |state, submitted| match submitted {
                Ok(_) => state.auth_code_edit = TextEdit::default(),
                Err(e) => state.toast(
                    t!("Provider sign-in failed. Try again."),
                    Some(e),
                    true,
                    ochre_wire::source_control::Cta::None,
                ),
            },
        );
    }
}
