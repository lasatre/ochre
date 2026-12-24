//! T3's Source control providers (`SourceControlSettings.tsx`, `SourceControlAccountSettings.tsx`,
//! `SourceControlTokenSettings.tsx`): the hosts `gh` is signed in to, the account in use, a token
//! to use instead, whether the host is offered when adding or publishing a project, and a rescan.
//! One section lists every host: `gh`, `glab` and `az` logins, then the tokens of the hosts Ochre
//! reads over REST (`source_hosts_ui`).

use crate::broadcast::TextInput;
use crate::motion::Switch;
use ochre_i18n::{jsx, t};
use ochre_wire::scm_hosts::{HostStatus, Provider};
use rune::{El, TextEdit, col, el, row};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::settings_view::{owned_select, plain_row, section};

#[derive(Default)]
pub(crate) struct Hosts {
    pub(crate) list: Option<Vec<HostStatus>>,
    scanning: bool,
    token: TextEdit,
    token_host: String,
    reveal: bool,
    message: Option<String>,
}

impl AppState {
    /// Reads `gh` for its hosts and accounts, off the UI thread.
    pub(crate) fn scan_scm_hosts(&mut self) {
        if self.extra.scm.scanning {
            return;
        }
        self.extra.scm.scanning = true;
        let client = self.client.clone();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let hosts = client
                .call::<ochre_wire::method::ScmHostsRead>(ochre_wire::Empty {})
                .await
                .map(|answer| answer.hosts)
                .unwrap_or_default();
            let apply: Box<dyn FnOnce(&mut AppState) + Send> = Box::new(move |state| {
                state.extra.scm.scanning = false;
                state.extra.scm.list = Some(hosts);
                state.publish_hosts_loaded();
            });
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    fn use_scm_account(&mut self, host: String, login: String) {
        let client = self.client.clone();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let switched = client
                .call::<ochre_wire::method::ScmUseAccount>(ochre_wire::scm_hosts::UseAccount {
                    host,
                    login,
                })
                .await
                .map(|_| ())
                .map_err(|e| e.message());
            let apply: Box<dyn FnOnce(&mut AppState) + Send> = Box::new(move |state| {
                state.extra.scm.message = switched.err();
                state.extra.scm.scanning = false;
                state.scan_scm_hosts();
            });
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    fn save_scm_token(&mut self, host: &str, remove: bool) {
        let token = if remove {
            String::new()
        } else {
            self.extra.scm.token.text.trim().to_owned()
        };
        self.extra.scm.token.replace_text("");
        self.call_then::<ochre_wire::method::ScmSaveToken>(
            ochre_wire::scm_hosts::SaveToken {
                host: host.to_owned(),
                token,
            },
            |state, saved| {
                state.extra.scm.message = saved.err();
                state.extra.scm.scanning = false;
                state.scan_scm_hosts();
            },
        );
    }
}

fn label(host: &str) -> String {
    if host == "github.com" {
        "GitHub".to_owned()
    } else {
        format!("GitHub ({host})")
    }
}

fn host_label(host: &HostStatus) -> String {
    match host.provider {
        Provider::GitHub => label(&host.host),
        Provider::GitLab if host.host == "gitlab.com" => "GitLab".to_owned(),
        Provider::GitLab => format!("GitLab ({})", host.host),
        Provider::Azure => "Azure DevOps".to_owned(),
    }
}

/// The section for the Source control page.
pub(crate) fn section_of(state: &AppState, kit: &Kit) -> El {
    let ui = &state.extra.scm;
    let mut rows: Vec<El> = Vec::new();
    match &ui.list {
        None => rows.push(plain_row(
            kit,
            &t!("Nothing detected yet"),
            Some(&if ui.scanning {
                t!("Checking…")
            } else {
                String::new()
            }),
            el(),
        )),
        Some(hosts) => {
            for host in hosts {
                rows.push(match host.provider {
                    Provider::GitHub => host_row(state, kit, host),
                    _ => cli_row(state, kit, host),
                });
            }
        }
    }
    rows.extend(crate::source_hosts_ui::rows(state, kit));
    rows.push(plain_row(
        kit,
        &jsx!("Rescan Git and hosting integrations"),
        ui.message.as_deref(),
        Button::new(jsx!("Scan"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .disabled(ui.scanning)
            .on_press(|state: &mut AppState| state.scan_scm_hosts())
            .build(kit)
            .key("scm-rescan"),
    ));
    section(
        kit,
        &t!("Source control hosts"),
        &t!(
            "Tokens for hosts Ochre reads without a command line tool. They are stored on this computer."
        ),
        rows,
    )
}

/// A host whose login belongs to `glab` or `az`: its state, and for GitLab whether it is offered.
fn cli_row(state: &AppState, kit: &Kit, host: &HostStatus) -> El {
    let name = host_label(host);
    let summary = match host.active() {
        Some(account) if host.authenticated() && !account.login.is_empty() => {
            t!(
                "Authenticated as {account}",
                account = account.login.as_str()
            )
        }
        _ if host.authenticated() => t!("Authenticated"),
        _ if host.accounts.iter().any(|a| a.failed) => t!(
            "Could not verify {label}. {detail}",
            label = name.as_str(),
            detail = ""
        ),
        _ if host.provider == Provider::Azure => {
            t!("Azure DevOps is not signed in. Run az login to enable pull request features.")
        }
        _ => t!("GitLab is not signed in. Run glab auth login to enable merge request features."),
    };
    let mut controls = row().gap(8.0).center_y().wrap().justify_end();
    if host.provider == Provider::GitLab {
        let key = host.host.clone();
        let offered = state
            .settings
            .offered_scm
            .get(&key)
            .copied()
            .unwrap_or(true);
        controls = controls.child(
            Switch::new(offered)
                .web()
                .label(t!(
                    "Offer {label} when adding or publishing a project",
                    label = name.as_str()
                ))
                .hide_label()
                .on_toggle(move |state: &mut AppState| {
                    let on = state
                        .settings
                        .offered_scm
                        .get(&key)
                        .copied()
                        .unwrap_or(true);
                    state.settings.offered_scm.insert(key.clone(), !on);
                    state.save_settings();
                })
                .build(kit),
        );
    }
    plain_row(kit, &name, Some(&summary), controls)
}

fn host_row(state: &AppState, kit: &Kit, host: &HostStatus) -> El {
    let offered = state
        .settings
        .offered_scm
        .get(&host.host)
        .copied()
        .unwrap_or(true);
    let summary = match host.active() {
        Some(account) if host.authenticated() => {
            t!(
                "Authenticated as {account}",
                account = account.login.as_str()
            )
        }
        _ if host.token_saved => t!("Authenticated"),
        _ if host.accounts.iter().any(|a| a.failed) => t!(
            "Could not verify {label}. {detail}",
            label = label(&host.host),
            detail = ochre_wire::github::NOT_AUTHENTICATED
        ),
        _ => t!(
            "{label} is not authenticated on this computer. Sign in with the gh tool, or save a token, to enable pull request features.",
            label = label(&host.host)
        ),
    };
    let name = host.host.clone();
    let mut controls = row().gap(8.0).center_y().wrap().justify_end();
    if host.accounts.len() > 1 {
        let items: Vec<(String, String)> = host
            .accounts
            .iter()
            .map(|a| (a.login.clone(), a.login.clone()))
            .collect();
        let active = host.active().map(|a| a.login.clone()).unwrap_or_default();
        let who = host.host.clone();
        controls = controls.child(owned_select(
            kit,
            "scm-account",
            &t!(
                "{label} account for {host}",
                label = label(&who),
                host = who.as_str()
            ),
            items,
            active,
            move |state, login| state.use_scm_account(who.clone(), login.to_owned()),
        ));
    }
    controls = controls.child(
        Switch::new(offered)
            .web()
            .label(t!(
                "Offer {label} when adding or publishing a project",
                label = label(&name)
            ))
            .hide_label()
            .on_toggle(move |state: &mut AppState| {
                let on = state
                    .settings
                    .offered_scm
                    .get(&name)
                    .copied()
                    .unwrap_or(true);
                state.settings.offered_scm.insert(name.clone(), !on);
                state.save_settings();
            })
            .build(kit),
    );
    let token = token_block(state, kit, host);
    col()
        .w_full()
        .child(plain_row(kit, &label(&host.host), Some(&summary), controls))
        .child(token)
}

fn token_block(state: &AppState, kit: &Kit, host: &HostStatus) -> El {
    let ui = &state.extra.scm;
    let name = host.host.clone();
    let fallback = TextEdit::default();
    let shown = if ui.token_host == host.host {
        &ui.token
    } else {
        &fallback
    };
    let host_for_edit = host.host.clone();
    let input = TextInput::new(shown)
        .label(t!("{host} token", host = label(&host.host)))
        .placeholder(t!("Token"))
        .width(Some(260.0))
        .secure()
        .revealed(ui.reveal && ui.token_host == host.host)
        .on_edit(move |state: &mut AppState| {
            if state.extra.scm.token_host != host_for_edit {
                state.extra.scm.token_host = host_for_edit.clone();
                state.extra.scm.token.replace_text("");
            }
            &mut state.extra.scm.token
        })
        .on_submit({
            let host = name.clone();
            move |state: &mut AppState, _| state.save_scm_token(&host, false)
        })
        .build(kit)
        .key(format!("scm-token-{}", host.host));
    let mut controls = row().gap(8.0).center_y().child(input).child(
        Button::new(jsx!("Save"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press({
                let host = name.clone();
                move |state: &mut AppState| {
                    if state.extra.scm.token_host != host {
                        return;
                    }
                    state.save_scm_token(&host, false)
                }
            })
            .build(kit),
    );
    if host.token_saved {
        controls = controls.child(
            Button::new(jsx!("Remove"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press({
                    let host = name.clone();
                    move |state: &mut AppState| state.save_scm_token(&host, true)
                })
                .build(kit),
        );
    }
    plain_row(
        kit,
        &jsx!("Or use your own credentials"),
        Some(&if host.token_saved {
            t!("Saved for {hosts}.", hosts = host.host.as_str())
        } else {
            t!(
                "No token saved; the server uses {envVar} or the {cliName} login.",
                envVar = if host.host == "github.com" {
                    "GH_TOKEN"
                } else {
                    "GH_ENTERPRISE_TOKEN"
                },
                cliName = "gh"
            )
        }),
        controls,
    )
}
