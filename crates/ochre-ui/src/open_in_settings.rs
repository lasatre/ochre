//! Settings > Appearance > "Open in": a button for each program or one with a menu, which programs
//! the lists show and in what order, and the programs added to them. The host runs these, so a
//! client that may not change the host's settings only reads them.

use ochre_i18n::{jsx, t};
use ochre_wire::editors::{EditorInfo, Program};
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, seeded_edit};
use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use crate::icons;
use crate::layout::tap;
use crate::open_in::item_icon;
use crate::settings_view::{denied_row, section_card, settings_row, switch_row};
use crate::view::glyph;

/// The dialog that adds a program or edits an added one.
pub(crate) struct Editor {
    /// The program being edited; `None` adds one.
    id: Option<String>,
    name: TextEdit,
    path: TextEdit,
    args: TextEdit,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Programs {
    editor: Option<Box<Editor>>,
    removing: Option<String>,
}

/// A path as people paste it: Windows' "Copy as path" puts it in quotes.
fn clean_path(typed: &str) -> &str {
    typed.trim().trim_matches('"').trim()
}

/// Why `path` cannot be a program, from its shape alone: only the host knows what is there.
fn path_problem(path: &str) -> Option<String> {
    if path.is_empty() {
        return Some(t!("Enter the path to a program."));
    }
    let drive = path.as_bytes().get(1..3).is_some_and(|b| b[0] == b':');
    if !path.starts_with(['/', '\\']) && !drive {
        return Some(t!("Enter the program's full path."));
    }
    let lower = path.to_ascii_lowercase();
    // These need a shell, or are not programs.
    [".cmd", ".bat", ".ps1", ".lnk"]
        .iter()
        .any(|end| lower.ends_with(end))
        .then(|| t!("Choose the program itself, not a script or shortcut."))
}

impl AppState {
    fn open_program_editor(&mut self, existing: Option<&Program>) {
        let field = |get: fn(&Program) -> &str| seeded_edit(existing.map(get));
        self.extra.programs.editor = Some(Box::new(Editor {
            id: existing.map(|p| p.id.clone()),
            name: field(|p| &p.name),
            path: field(|p| &p.path),
            args: field(|p| &p.args),
            error: None,
        }));
    }

    /// Writes the settings, then asks the host for its list again: it knows an added program's
    /// icon and whether it is there.
    fn save_open_in(&mut self) {
        self.write_settings(|state, saved| {
            state.settings_error = saved.err();
            state.refresh_editors();
        });
    }

    fn save_program(&mut self) {
        let Some(editor) = self.extra.programs.editor.as_mut() else {
            return;
        };
        let path = clean_path(&editor.path.text).to_owned();
        let name = editor.name.text.trim().to_owned();
        let problem = if name.is_empty() {
            Some(t!("Enter a name."))
        } else {
            path_problem(&path)
        };
        if problem.is_some() {
            editor.error = problem;
            return;
        }
        let program = Program {
            id: editor
                .id
                .clone()
                .unwrap_or_else(|| format!("custom-{}", uuid::Uuid::new_v4().simple())),
            name,
            path,
            args: editor.args.text.trim().to_owned(),
        };
        let programs = &mut self.settings.open_in.programs;
        match programs.iter_mut().find(|p| p.id == program.id) {
            Some(known) => *known = program,
            None => programs.push(program),
        }
        self.extra.programs.editor = None;
        self.save_open_in();
    }

    fn remove_program(&mut self, id: &str) {
        let open_in = &mut self.settings.open_in;
        open_in.programs.retain(|p| p.id != id);
        open_in.hidden.retain(|h| h != id);
        open_in.order.retain(|o| o != id);
        if self.settings.last_editor.as_deref() == Some(id) {
            self.settings.last_editor = None;
        }
        self.save_open_in();
    }

    fn switch_program(&mut self, id: &str) {
        let hidden = &mut self.settings.open_in.hidden;
        let before = hidden.len();
        hidden.retain(|h| h != id);
        if hidden.len() == before {
            hidden.push(id.to_owned());
        }
        self.save_open_in();
    }

    fn move_program(&mut self, id: &str, step: isize) {
        let all: Vec<String> = self
            .extra
            .editors
            .ordered(&self.settings.open_in)
            .into_iter()
            .map(|e| e.id.clone())
            .collect();
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        self.settings.open_in.move_by(&all, id, step);
        self.save_open_in();
    }
}

/// The group's rows in their card.
pub(crate) fn card(state: &AppState, kit: &Kit) -> El {
    let open_in = &state.settings.open_in;
    let title = t!("Show a button for each program");
    let mut rows = vec![settings_row(
        kit,
        &title,
        Some(&t!(
            "Open a folder or file in any program with one click. Where the buttons don't fit, one button with a menu shows instead."
        )),
        switch_row(&title, open_in.buttons, |state: &mut AppState| {
            state.settings.open_in.buttons = !state.settings.open_in.buttons;
            state.save_open_in();
        })
        .build(kit)
        .key("open-in-buttons"),
    )];
    let programs = state.extra.editors.ordered(open_in);
    let last = programs.len().saturating_sub(1);
    for (at, program) in programs.into_iter().enumerate() {
        rows.push(program_row(state, kit, program, at == 0, at == last));
    }
    rows.push(settings_row(
        kit,
        &t!("Add program"),
        Some(&t!(
            "Open folders and files in a program that isn't listed. It runs on the computer Ochre runs on."
        )),
        Button::new(t!("Add program"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press(|state: &mut AppState| state.open_program_editor(None))
            .build(kit)
            .key("open-in-add"),
    ));
    if !state.extra.editors.may_change {
        let reason =
            t!("This connection lacks permission to change settings on the selected environment.");
        rows = rows
            .into_iter()
            .map(|row| denied_row(&reason, row))
            .collect();
    }
    section_card(kit, rows)
}

fn program_row(state: &AppState, kit: &Kit, info: &EditorInfo, first: bool, last: bool) -> El {
    let (id, name) = (info.id.as_str(), info.label.as_str());
    let added = state.settings.open_in.programs.iter().find(|p| p.id == id);
    // The host's answer to an edit comes a moment after it.
    let name = added.map_or(name, |p| p.name.as_str());
    let action = |key: &str, label: String, icon: &'static rune::Icon, enabled: bool| {
        let button = el()
            .key(format!("open-in-{key}-{id}"))
            .role("button")
            .label(label.clone())
            .help(label)
            .size(tap(28.0), tap(28.0))
            .center()
            .radius(kit.radius.md)
            .child(glyph(icon, 14.0, kit.c.icon_muted));
        if enabled {
            button.focusable(true).hover(kit.c.hover)
        } else {
            button.inert().opacity(0.4)
        }
    };
    let on = |act: fn(&mut AppState, &str)| {
        let id = id.to_owned();
        move |state: &mut AppState| act(state, &id)
    };
    let mut controls = row().gap(4.0).center_y();
    if added.is_some() {
        controls = controls
            .child(
                action("edit", t!("Edit {name}", name = name), &icons::PENCIL, true).on_press(on(
                    |state, id| {
                        let programs = &state.settings.open_in.programs;
                        let found = programs.iter().find(|p| p.id == id).cloned();
                        state.open_program_editor(found.as_ref());
                    },
                )),
            )
            .child(
                action(
                    "remove",
                    t!("Remove {name}", name = name),
                    &icons::TRASH,
                    true,
                )
                .on_press(on(|state, id| {
                    state.extra.programs.removing = Some(id.to_owned());
                })),
            );
    }
    controls = controls
        .child(
            action(
                "up",
                t!("Move {name} up", name = name),
                &icons::CHEVRON_UP,
                !first,
            )
            .on_press(on(|state, id| state.move_program(id, -1))),
        )
        .child(
            action(
                "down",
                t!("Move {name} down", name = name),
                &icons::CHEVRON_DOWN,
                !last,
            )
            .on_press(on(|state, id| state.move_program(id, 1))),
        )
        .child(
            switch_row(
                &t!("Show {name}", name = name),
                state.settings.open_in.shows(id),
                on(|state, id| state.switch_program(id)),
            )
            .build(kit)
            .key(format!("open-in-show-{id}")),
        );
    let description = match added {
        Some(p) if info.missing => Some(t!("Not found: {path}", path = p.path.as_str())),
        Some(p) => Some(format!("{} {}", p.path, p.args).trim_end().to_owned()),
        None => None,
    };
    row()
        .w_full()
        .center_y()
        .child(
            el().pl(16.0)
                .child(item_icon(state, id, 20.0, kit).opacity(if info.missing {
                    0.4
                } else {
                    1.0
                })),
        )
        .child(
            settings_row(kit, name, description.as_deref(), controls)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    editor_dialog(state, kit, overlays);
    remove_dialog(state, kit, overlays);
}

/// The open dialog's fields.
fn editing(state: &mut AppState) -> &mut Editor {
    state.extra.programs.editor.as_mut().expect("editor open")
}

fn pick_file(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: t!("Choose a program"),
        ..Default::default()
    };
    tx.open_file(options, |state: &mut AppState, picked, _| {
        let Some(editor) = state.extra.programs.editor.as_mut() else {
            return;
        };
        match picked {
            Ok(Some(path)) => {
                if editor.name.text.trim().is_empty()
                    && let Some(stem) = path.file_stem()
                {
                    editor.name.replace_text(stem.to_string_lossy());
                }
                editor.path.replace_text(path.to_string_lossy());
                editor.error = None;
            }
            Ok(None) => {}
            Err(e) => editor.error = Some(e.to_string()),
        }
    });
}

fn editor_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(editor) = state.extra.programs.editor.as_deref() else {
        return;
    };
    let field = |label: String, control: El, hint: Option<String>| {
        col()
            .w_full()
            .gap(4.0)
            .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
            .child(control)
            .children(hint.map(|hint| text(hint).font(kit.ty.small).color(kit.c.text_muted).wrap()))
    };
    // The system's dialog shows this machine's files; a page is on another one.
    let browse = state.platform.capabilities().local_files.then(|| {
        Button::new(jsx!("Browse"))
            .variant(ButtonVariant::Outline)
            .on_press_tx(|_: &mut AppState, tx: &mut Tx| pick_file(tx))
            .build(kit)
            .key("open-in-program-browse")
    });
    let body = col()
        .w_full()
        .padding(16.0)
        .pt(0.0)
        .gap(12.0)
        .child(field(
            t!("Name"),
            TextInput::new(&editor.name)
                .label(t!("Name"))
                .width(None)
                .on_edit(|state: &mut AppState| &mut editing(state).name)
                .on_submit(|state: &mut AppState, _| state.save_program())
                .build(kit)
                .key("open-in-program-name"),
            None,
        ))
        .child(field(
            t!("Program"),
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    TextInput::new(&editor.path)
                        .label(t!("Program"))
                        .placeholder(r"C:\Tools\editor.exe")
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut editing(state).path)
                        .on_submit(|state: &mut AppState, _| state.save_program())
                        .build(kit)
                        .key("open-in-program-path")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children(browse),
            None,
        ))
        .child(field(
            t!("Arguments (optional)"),
            TextInput::new(&editor.args)
                .label(t!("Arguments (optional)"))
                .placeholder("--line {line} {path}")
                .width(None)
                .on_edit(|state: &mut AppState| &mut editing(state).args)
                .on_submit(|state: &mut AppState, _| state.save_program())
                .build(kit)
                .key("open-in-program-args"),
            Some(t!(
                "'{path}' is the folder or file, '{line}' the line in a file. Without '{path}', the path comes last."
            )),
        ))
        .children(editor.error.as_ref().map(|error| {
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }));
    let known = editor.id.as_deref().and_then(|id| {
        let programs = &state.settings.open_in.programs;
        programs.iter().find(|p| p.id == id)
    });
    let actions = buttons_row()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.programs.editor = None)
                .build(kit),
        )
        .child(
            Button::new(if editor.id.is_some() {
                t!("Save")
            } else {
                t!("Add")
            })
            .on_press(|state: &mut AppState| state.save_program())
            .build(kit)
            .key("open-in-program-save"),
        );
    Dialog::new(
        "open-in-program",
        match known {
            Some(program) => t!("Edit {name}", name = program.name.as_str()),
            None => t!("Add program"),
        },
    )
    .width(480.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.extra.programs.editor = None)
    .child(body)
    .child(actions)
    .build(kit, overlays);
}

fn buttons_row() -> El {
    row().w_full().padding(16.0).gap(8.0).justify_end()
}

fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(id) = state.extra.programs.removing.as_deref() else {
        return;
    };
    let programs = &state.settings.open_in.programs;
    let name = programs
        .iter()
        .find(|p| p.id == id)
        .map_or("", |p| p.name.as_str());
    let actions = buttons_row()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.programs.removing = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Remove"))
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| {
                    if let Some(id) = state.extra.programs.removing.take() {
                        state.remove_program(&id);
                    }
                })
                .build(kit)
                .key("open-in-program-remove-confirm"),
        );
    Dialog::new("open-in-program-remove", t!("Remove {name}?", name = name))
        .description(t!(
            "It leaves the Open in menu and buttons. The program itself stays on the computer."
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.extra.programs.removing = None)
        .child(actions)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::editors::{Available, FILE_MANAGER};

    fn state() -> AppState {
        let mut state = crate::browser_ui::tests::state();
        state.extra.editors = Available {
            editors: vec![
                EditorInfo::new("zed", "Zed"),
                EditorInfo::new(FILE_MANAGER, "Explorer"),
            ],
            may_change: true,
        };
        state
    }

    fn type_in(state: &mut AppState, name: &str, path: &str) {
        let editor = editing(state);
        editor.name.replace_text(name);
        editor.path.replace_text(path);
    }

    #[test]
    fn a_program_is_added_edited_and_removed_with_all_that_named_it() {
        let mut state = state();
        state.open_program_editor(None);
        state.save_program();
        assert!(editing(&mut state).error.is_some());
        type_in(&mut state, "Mine", "tool.exe");
        state.save_program();
        assert!(editing(&mut state).error.is_some());
        type_in(&mut state, "Mine", " \"C:\\My Tools\\tool.exe\" ");
        editing(&mut state).args.replace_text("-n {line}");
        state.save_program();
        assert!(state.extra.programs.editor.is_none());
        let added = state.settings.open_in.programs[0].clone();
        assert!(added.id.starts_with("custom-"));
        assert_eq!(
            (added.path.as_str(), added.args.as_str()),
            (r"C:\My Tools\tool.exe", "-n {line}")
        );

        state.open_program_editor(Some(&added));
        type_in(&mut state, "Mine 2", &added.path);
        state.save_program();
        assert_eq!(state.settings.open_in.programs.len(), 1);
        assert_eq!(state.settings.open_in.programs[0].name, "Mine 2");
        assert_eq!(state.settings.open_in.programs[0].args, "-n {line}");

        state.switch_program(&added.id);
        state.settings.last_editor = Some(added.id.clone());
        state.remove_program(&added.id);
        assert!(state.settings.open_in.is_default());
        assert_eq!(state.settings.last_editor, None);
    }

    #[test]
    fn switching_and_moving_change_what_the_lists_show() {
        let mut state = state();
        state.move_program(FILE_MANAGER, -1);
        let ids = |state: &AppState| -> Vec<String> {
            let (shown, _) = state.editor_choices();
            shown.into_iter().map(|e| e.id).collect()
        };
        assert_eq!(ids(&state), [FILE_MANAGER, "zed"]);
        assert_eq!(state.editor_choices().1.as_deref(), Some(FILE_MANAGER));
        state.switch_program(FILE_MANAGER);
        assert_eq!(ids(&state), ["zed"]);
        state.switch_program(FILE_MANAGER);
        assert_eq!(ids(&state), [FILE_MANAGER, "zed"]);
    }

    #[test]
    fn a_path_must_be_a_whole_one_to_a_program() {
        for good in [
            r"C:\a\b.exe",
            "C:/a/b.exe",
            "/usr/bin/kate",
            r"\\host\tools\a.exe",
        ] {
            assert_eq!(path_problem(good), None, "{good}");
        }
        for bad in ["", "tool.exe", "C:", r"C:\a\b.cmd", r"C:\a\b.LNK"] {
            assert!(path_problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn settings_search_finds_the_switch_each_program_and_the_add_button() {
        let state = state();
        let index = crate::settings_search::index(&state);
        for title in [
            "Show a button for each program",
            "Zed",
            "Explorer",
            "Add program",
        ] {
            assert!(index.iter().any(|e| e.title == title), "{title}");
        }
    }
}
