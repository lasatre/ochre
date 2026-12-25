//! The settings a browser keeps to itself (T3's client settings, whose defaults are the
//! desktop's here): its window sizes, and without the `admin` scope every change to how Ochre
//! looks and behaves. `ochre_wire::looks` says which those are.

use std::path::PathBuf;

use ochre_i18n::t;
use ochre_wire::looks::Looks;
use ochre_wire::source_control::Cta;
use rune::{El, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, SettingsEdits};
use crate::platform::Platform;

fn file(platform: &dyn Platform) -> PathBuf {
    platform.data_dir().join("own-settings.json")
}

pub(crate) fn read(platform: &dyn Platform) -> Looks {
    platform
        .read(&file(platform))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

impl AppState {
    /// Shows the settings as last read, with the text fields that hold them.
    pub(crate) fn adopt_settings(&mut self) {
        let before = SettingsEdits::of(&self.settings_shown, &self.scope_of(&self.settings_shown));
        let old = std::mem::replace(&mut self.settings, self.client.settings());
        self.settings_edits.follow(
            before,
            SettingsEdits::of(&self.settings, &self.scope_of(&self.settings)),
        );
        let shown = std::mem::replace(&mut *self.settings_shown, self.settings.clone());
        if shown.snooze_presets != self.settings.snooze_presets {
            self.sync_snooze_edits();
        }
        if shown.providers != self.settings.providers {
            self.sync_instances();
        }
        if shown.acp_agents != self.settings.acp_agents {
            self.acp_edits = crate::acp_ui::agent_edits(&self.settings.acp_agents);
        }
        if shown.browser.custom_search_url != self.settings.browser.custom_search_url {
            let url = self.settings.browser.custom_search_url.clone();
            self.browser.tools.custom_url.replace_text(&url);
        }
        let wrap = self.settings.appearance.typography.word_wrap;
        if old.appearance.typography.word_wrap != wrap {
            self.diff_wrap = wrap;
        }
        *self.defaults = self.client.default_settings();
        self.apply_settings();
    }

    /// Goes back to the settings that apply after a write was refused. What was typed stays,
    /// except where it can never be saved.
    pub(crate) fn restore_settings(&mut self) {
        if self.client.keeps_changes() {
            self.adopt_settings();
            return;
        }
        self.settings = self.client.settings();
        *self.settings_shown = self.settings.clone();
        self.apply_settings();
    }

    /// A write the policy or the host refused, or one that raced another, leaves the page showing
    /// what applies.
    pub(crate) fn settings_refused(&mut self, error: String) {
        self.restore_settings();
        let error = if self.client.keeps_changes() {
            t!(
                "This browser may not change that setting. Change it in Ochre on the computer it runs on."
            )
        } else {
            error
        };
        // The desktop shows it on the Settings page; a page has settings all over that a person
        // without the rights would see jump back for no reason.
        if self.client.keeps_changes() && !self.settings_open {
            self.toast(error, None, true, Cta::None);
        } else {
            self.settings_error = Some(error);
        }
    }

    /// What is drawn from a copy of its own instead of from `settings`.
    pub(crate) fn apply_settings(&mut self) {
        crate::theme::set_diff_scheme(self.settings.diffs.color_scheme);
        crate::diff_sources::set_files_collapsed(self.settings.diffs.files_collapsed);
        crate::shelf::set_working_shelf(self.settings.working_shelf);
        crate::shelf::set_snooze_presets(&self.settings.snooze_presets);
        self.sync_snap_shot_hook();
        self.notify_settings_changed();
    }

    /// A settings write is through: writes down what the browser kept of it.
    pub(crate) fn own_settings_written(&mut self, saved: bool) {
        let Some(own) = self.client.own_settings() else {
            return;
        };
        let file = file(&*self.platform);
        if own.is_empty() {
            let _ = self.platform.remove_file(&file);
        } else if let Ok(bytes) = serde_json::to_vec(&*own) {
            let _ = self.platform.write_atomic(&file, &bytes);
        }
        // What the desktop changed meanwhile was held back while the write was out.
        if saved && self.settings_writes == 0 {
            self.adopt_settings();
        }
    }

    pub(crate) fn follow_the_desktop(&mut self) {
        if let Some(own) = self.client.own_settings() {
            self.client.keep_own_settings(own.without_shared());
            self.own_settings_written(true);
        }
    }
}

/// The Settings pages' note in a browser that may not change the desktop's settings, with the way
/// back once it has some of its own.
pub(crate) fn notice(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.client.keeps_changes() {
        return None;
    }
    let own = state.client.own_settings()?;
    let changed = own.without_shared() != *own;
    Some(
        crate::layout::flow(row())
            .key("own-settings")
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .fill(kit.c.layer_01)
            .child(
                text(t!("What you change about how Ochre looks and works stays in this browser. Other settings can only be changed on the computer Ochre runs on."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink(),
            )
            .children(changed.then(|| {
                Button::new(t!("Use the computer's settings"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(AppState::follow_the_desktop)
                    .build(kit)
                    .key("own-settings-reset")
            })),
    )
}
