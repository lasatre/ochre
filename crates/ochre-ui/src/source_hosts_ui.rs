//! Settings > Source control > the tokens of hosts Ochre reads over REST (T3's per-host
//! `settings` rows): Bitbucket's access token, Atlassian email and API token, GitCafe's token,
//! and TanStack Source's token while its feature flag is on. Tokens go to the secret store;
//! only the email is a plain setting. A saved token reads as dots and is never shown again.

use std::collections::BTreeSet;

use ochre_engine::forge_ops::SourceSecret;
use ochre_i18n::{jsx, t};
use rune::{El, TextEdit, row};
use rune_kit::{Button, ControlSize, Kit, TextInput};

use crate::app::AppState;
use crate::icons;
use crate::settings_view::{section, settings_row};

const FIELDS: [SourceSecret; 4] = [
    SourceSecret::BitbucketAccessToken,
    SourceSecret::BitbucketApiToken,
    SourceSecret::GitCafeToken,
    SourceSecret::TanStackToken,
];

/// What the rows hold.
pub(crate) struct SourceHostsUi {
    pub(crate) token: [TextEdit; 4],
    pub(crate) email: TextEdit,
    pub(crate) saved: [bool; 4],
    pub(crate) reveal: BTreeSet<usize>,
}

impl SourceHostsUi {
    pub(crate) fn new(ochre: &ochre_engine::Ochre) -> Self {
        let email = ochre
            .settings()
            .source_hosts
            .get("bitbucket")
            .map(|h| h.email.clone())
            .unwrap_or_default();
        Self {
            token: Default::default(),
            email: crate::app::seeded_edit(Some(&email)),
            saved: FIELDS.map(|f| ochre.source_secret_saved(f)),
            reveal: BTreeSet::new(),
        }
    }
}

impl AppState {
    fn save_source_secret(&mut self, i: usize) {
        let value = self.source_hosts.token[i].text.trim().to_owned();
        if value.is_empty() {
            return;
        }
        match self.ochre.set_source_secret(FIELDS[i], &value) {
            Ok(()) => {
                self.source_hosts.token[i] = TextEdit::default();
                self.source_hosts.saved[i] = true;
                self.settings_error = None;
            }
            Err(e) => self.settings_error = Some(e.to_string()),
        }
    }

    fn forget_source_secret(&mut self, i: usize) {
        if let Err(e) = self.ochre.set_source_secret(FIELDS[i], "") {
            self.settings_error = Some(e.to_string());
        } else {
            self.source_hosts.saved[i] = false;
        }
    }

    /// The Atlassian email is a setting of its own (T3's `email` of the Bitbucket host).
    pub(crate) fn save_bitbucket_email(&mut self) {
        let email = self.source_hosts.email.text.trim().to_owned();
        let entry = self
            .settings
            .source_hosts
            .entry("bitbucket".to_owned())
            .or_default();
        entry.email = email;
        if entry.email.is_empty() {
            self.settings.source_hosts.remove("bitbucket");
        }
        self.save_settings();
    }
}

fn token_row(state: &AppState, kit: &Kit, i: usize, title: &str, description: &str) -> El {
    let ui = &state.source_hosts;
    let revealed = ui.reveal.contains(&i);
    let saved = ui.saved[i];
    let control = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&ui.token[i])
                .label(title.to_owned())
                .placeholder(if saved {
                    "••••••••".to_owned()
                } else {
                    String::new()
                })
                .width(Some(input_width() - 56.0))
                .secure()
                .revealed(revealed)
                .on_edit(move |state: &mut AppState| &mut state.source_hosts.token[i])
                .on_submit(move |state: &mut AppState, _| state.save_source_secret(i))
                .build(kit)
                .key(format!("source-token-{i}")),
        )
        .child(crate::pr_page::icon_button(
            "source-token-reveal",
            if revealed {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            &t!("Reveal"),
            kit,
            move |state| {
                if !state.source_hosts.reveal.remove(&i) {
                    state.source_hosts.reveal.insert(i);
                }
            },
        ))
        .child(
            Button::new(jsx!("Save"))
                .control_size(ControlSize::Small)
                .disabled(ui.token[i].text.trim().is_empty())
                .on_press(move |state: &mut AppState| state.save_source_secret(i))
                .build(kit)
                .key(format!("source-token-save-{i}")),
        )
        .children(saved.then(|| {
            crate::pr_page::icon_button(
                "source-token-forget",
                &icons::CLOSE,
                &t!("Remove saved token"),
                kit,
                move |state| state.forget_source_secret(i),
            )
        }));
    settings_row(kit, title, Some(description), control)
}

/// The rows, or none when there is nothing to set.
pub(crate) fn source_hosts_section(state: &AppState, kit: &Kit) -> El {
    let mut rows = vec![
        token_row(
            state,
            kit,
            0,
            &t!("Bitbucket access token"),
            &t!(
                "Scoped to one repository, project, or workspace. Create it in that item's Bitbucket settings."
            ),
        ),
        settings_row(
            kit,
            &t!("Bitbucket account email"),
            Some(&t!("With an API token instead of an access token.")),
            TextInput::new(&state.source_hosts.email)
                .label(t!("Bitbucket account email"))
                .placeholder("you@example.com".to_owned())
                .width(Some(input_width()))
                .on_edit(|state: &mut AppState| &mut state.source_hosts.email)
                .on_submit(|state: &mut AppState, _| state.save_bitbucket_email())
                .on_blur(|state: &mut AppState, _| state.save_bitbucket_email())
                .build(kit)
                .key("source-bitbucket-email"),
        ),
        token_row(
            state,
            kit,
            1,
            &t!("Bitbucket API token"),
            &t!(
                "Reaches every repository your Atlassian account can. Give it read and write access to repositories and pull requests, plus read:user:bitbucket and read:workspace:bitbucket."
            ),
        ),
        token_row(
            state,
            kit,
            2,
            &t!("GitCafe token"),
            &t!(
                "A git.cafe token, used before CAFE_TOKEN and the cafe login, so GitCafe works without the CLI signed in."
            ),
        ),
    ];
    if ochre_engine::forge::creds::feature_flag("tanstack_source") {
        rows.push(token_row(
            state,
            kit,
            3,
            &t!("TanStack Source token"),
            &t!("Give it read and write access to repositories, issues and pull requests."),
        ));
    }
    section(
        kit,
        &t!("Source control hosts"),
        &t!(
            "Tokens for hosts Ochre reads without a command line tool. They are stored on this computer."
        ),
        rows,
    )
}

fn input_width() -> f32 {
    224.0
}
