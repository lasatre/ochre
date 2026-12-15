//! T3's "Add to PATH" (`CliCommandSettingsRow`, Welcome's `CliPathSetup`): the installer puts
//! `ochre` on the user's PATH, so the row appears only when the app runs from a folder that is
//! not on it (a zip or a build), and one press adds that folder to the user's PATH.

use std::path::{Path, PathBuf};

use ochre_i18n::{jsx, t};
use rune::{col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use ochre_engine::source_control::Cta;

pub(crate) struct CliPath {
    /// The app's folder when it holds `ochre.exe` and is not on the PATH.
    dir: Option<PathBuf>,
    added: bool,
}

impl Default for CliPath {
    fn default() -> Self {
        Self {
            dir: detect(),
            added: false,
        }
    }
}

fn same(a: &str, b: &Path) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    !a.trim().is_empty() && norm(a) == norm(&b.to_string_lossy())
}

/// Whether `dir` is one of the folders in a PATH value (`%VARIABLES%` expanded from the
/// environment).
fn listed(path: &str, dir: &Path) -> bool {
    path.split(';').any(|entry| {
        let expanded = expand(entry);
        same(&expanded, dir)
    })
}

fn expand(entry: &str) -> String {
    let mut out = String::new();
    let mut rest = entry;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn detect() -> Option<PathBuf> {
    if !cfg!(windows)
        || (cfg!(debug_assertions) && std::env::var_os("OCHRE_NO_CLI_PATH_ROW").is_some())
    {
        return None;
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    if !dir.join("ochre.exe").is_file() {
        return None;
    }
    let process = std::env::var("PATH").unwrap_or_default();
    if listed(&process, &dir) {
        return None;
    }
    if ochre_os::user_path().is_some_and(|user| listed(&user, &dir)) {
        return None;
    }
    Some(dir)
}

impl CliPath {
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
        let current = ochre_os::user_path().unwrap_or_default();
        let entry = dir.to_string_lossy().into_owned();
        let next = if current.trim().is_empty() {
            entry
        } else {
            format!("{};{entry}", current.trim_end_matches(';'))
        };
        match ochre_os::set_user_path(&next) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_entry_matches_ignoring_case_quotes_and_a_trailing_slash() {
        let dir = Path::new(r"C:\Apps\Ochre");
        assert!(listed(r"C:\Windows;c:\apps\ochre\;C:\x", dir));
        assert!(listed(r#""C:\Apps\Ochre""#, dir));
        assert!(!listed(r"C:\Windows;C:\Apps\Other", dir));
        assert!(!listed("", dir));
    }
}
