//! T3's "Add to PATH" (`CliCommandSettingsRow`, Welcome's `CliPathSetup`): the installer puts
//! `ochre` on the user's PATH, so the row appears only when the app runs from a folder that is
//! not on it (a zip or a build), and one press adds that folder to the user's PATH.

use std::path::PathBuf;

use ochre_i18n::{jsx, t};
use rune::{col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use ochre_wire::source_control::Cta;

#[derive(Default)]
pub(crate) struct CliPath {
    /// The app's folder when it holds `ochre.exe` and is not on the PATH (the platform says).
    dir: Option<PathBuf>,
    added: bool,
}

impl CliPath {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self { dir, added: false }
    }

    pub(crate) fn offered(&self) -> bool {
        self.dir.is_some()
    }
}

impl AppState {
    /// "Add to PATH": appends the app's folder to the user's PATH.
    pub(crate) fn add_to_path(&mut self) {
        let Some(dir) = self.extra.cli_path.dir.clone() else {
            return;
        };
        match self.platform.add_to_path(&dir) {
            Ok(()) => self.extra.cli_path.added = true,
            Err(error) => self.toast(
                t!("Could not add ochre to PATH"),
                Some(error),
                true,
                Cta::None,
            ),
        }
    }
}

/// T3's Welcome row; `None` when there is nothing to offer.
pub(crate) fn welcome_row(state: &AppState, kit: &Kit) -> Option<rune::El> {
    let cli = &state.extra.cli_path;
    cli.offered().then(|| {
        let line = if cli.added {
            t!("Added to your user PATH. Open a new terminal to use ochre.")
        } else {
            t!("Use ochre from any terminal. Adds this app's folder to your user PATH.")
        };
        let mut r = row()
            .key("welcome-cli-path")
            .w_full()
            .min_h(40.0)
            .gap(12.0)
            .center_y()
            .child(crate::welcome::icon_slot(crate::view::glyph(
                &crate::icons::TERMINAL,
                16.0,
                kit.c.text_muted,
            )))
            .child(
                text(line)
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .wrap(),
            );
        if !cli.added {
            r = r.child(add_button(kit, "welcome-cli-path-add"));
        }
        r
    })
}

/// The Settings row (About), for the same condition.
pub(crate) fn settings_row(state: &AppState, kit: &Kit) -> Option<rune::El> {
    let cli = &state.extra.cli_path;
    cli.offered().then(|| {
        let description = if cli.added {
            t!("Added to your user PATH. Open a new terminal to use ochre.")
        } else {
            t!("Run Ochre's CLI as `ochre` from any terminal.")
        };
        crate::settings_view::settings_row(
            kit,
            &t!("Command line"),
            Some(&description),
            if cli.added {
                col()
            } else {
                col().child(add_button(kit, "settings-cli-path-add"))
            },
        )
    })
}

fn add_button(kit: &Kit, key: &'static str) -> rune::El {
    Button::new(jsx!("Add to PATH"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(|state: &mut AppState| state.add_to_path())
        .build(kit)
        .key(key)
}
