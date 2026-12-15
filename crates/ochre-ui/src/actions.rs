//! T3's project actions (`ProjectScriptsControl.tsx`, `projectScriptEditor.tsx`): the "Run
//! {name}" row in the thread details card with its menu of actions, the `t3.json` scripts to
//! import, and the Add / Edit Action dialog with its shortcut capture.

use ochre_i18n::{jsx, t};
use std::collections::HashMap;

use ochre_core::{ProjectId, ProjectScript, ScriptIcon};
use ochre_engine::Update;
use ochre_wire::project_file::{FileScript, ProjectFile};
use rune::{Color, El, Icon, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, Placement, Switch, TextInput, popover};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::view::glyph;

/// One of T3's switch rows in the action editor; dimmed and off while `enabled` is false.
fn option_row(
    kit: &Kit,
    label: &str,
    on: bool,
    enabled: bool,
    toggle: fn(&mut ActionEditor),
) -> El {
    let mut r = row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .child(text(label).font(kit.ty.ui).color(kit.c.text_base).grow(1.0))
        .child(
            Switch::new(on && enabled)
                .web()
                .label(label)
                .hide_label()
                .disabled(!enabled)
                .on_toggle(move |state: &mut AppState| {
                    if let Some(e) = &mut state.actions.editor {
                        toggle(e);
                    }
                })
                .build(kit),
        );
    if !enabled {
        r = r.opacity(0.6);
    }
    r
}

/// The Add / Edit Action dialog.
pub(crate) struct ActionEditor {
    /// The action being edited; `None` adds one.
    pub(crate) editing: Option<String>,
    pub(crate) name: TextEdit,
    pub(crate) command: TextEdit,
    pub(crate) icon: ScriptIcon,
    pub(crate) keybinding: Option<String>,
    pub(crate) run_on_worktree_create: bool,
    pub(crate) wait_for_setup: bool,
    pub(crate) run_on_settle: bool,
    pub(crate) stop_on_settle: bool,
    pub(crate) preview_url: TextEdit,
    pub(crate) auto_open_preview: bool,
    pub(crate) icon_picker: bool,
    pub(crate) confirm_delete: bool,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
}

impl ActionEditor {
    fn new(script: Option<&ProjectScript>) -> ActionEditor {
        let mut name = TextEdit::default();
        let mut command = TextEdit::default();
        let mut preview_url = TextEdit::default();
        if let Some(s) = script {
            name.replace_text(&s.name);
            command.replace_text(&s.command);
            preview_url.replace_text(s.preview_url.as_deref().unwrap_or(""));
        }
        ActionEditor {
            editing: script.map(|s| s.id.clone()),
            name,
            command,
            icon: script.map_or(ScriptIcon::Play, |s| s.icon),
            keybinding: script.and_then(|s| s.keybinding.clone()),
            run_on_worktree_create: script.is_some_and(|s| s.run_on_worktree_create),
            wait_for_setup: script.is_some_and(|s| s.wait_for_setup),
            run_on_settle: script.is_some_and(|s| s.run_on_settle),
            stop_on_settle: script.is_some_and(|s| s.stop_on_settle),
            preview_url,
            auto_open_preview: script.is_some_and(|s| s.auto_open_preview),
            icon_picker: false,
            confirm_delete: false,
            saving: false,
            error: None,
        }
    }
}

/// Session state of the actions control.
#[derive(Default)]
pub(crate) struct Actions {
    pub(crate) menu_open: bool,
    pub(crate) editor: Option<ActionEditor>,
    /// T3's "last invoked" action per project, which the row's Run button shows.
    pub(crate) last: HashMap<ProjectId, String>,
    /// Each project's `t3.json`, read when its thread opens and when the menu opens.
    pub(crate) files: HashMap<ProjectId, ProjectFile>,
}

pub(crate) fn icon(icon: ScriptIcon) -> &'static Icon {
    match icon {
        ScriptIcon::Play => &icons::PLAY_OUTLINE,
        ScriptIcon::Test => &icons::FLASK_CONICAL,
        ScriptIcon::Lint => &icons::LIST_CHECKS,
        ScriptIcon::Configure => &icons::WRENCH,
        ScriptIcon::Build => &icons::HAMMER,
        ScriptIcon::Debug => &icons::BUG,
    }
}

/// T3's `projectScriptMenuLabel`: the setup action says so.
fn menu_label(script: &ProjectScript) -> String {
    if script.run_on_worktree_create {
        t!("{name} (setup)", name = script.name)
    } else {
        script.name.clone()
    }
}

/// T3's `keybindingFromKeyboardEvent`: `mod`, `ctrl`, `meta`, `alt`, `shift`, then the key, with
/// `mod` for Ctrl off macOS. `None` for a bare modifier.
pub(crate) fn keybinding_of(event: &KeyEvent) -> Option<String> {
    let key = match &event.key {
        Key::Text(t) if t == " " => "space".to_owned(),
        Key::Text(t) => t.to_lowercase(),
        Key::Command(c) => c.to_lowercase().to_string(),
        Key::Enter => "enter".to_owned(),
        Key::Tab => "tab".to_owned(),
        Key::Escape => "esc".to_owned(),
        Key::Backspace => "backspace".to_owned(),
        Key::Delete => "delete".to_owned(),
        Key::Up => "arrowup".to_owned(),
        Key::Down => "arrowdown".to_owned(),
        Key::Left => "arrowleft".to_owned(),
        Key::Right => "arrowright".to_owned(),
        Key::Home => "home".to_owned(),
        Key::End => "end".to_owned(),
        Key::PageUp => "pageup".to_owned(),
        Key::PageDown => "pagedown".to_owned(),
        Key::Insert => "insert".to_owned(),
        Key::Function(n) => format!("f{n}"),
        _ => return None,
    };
    let m = event.mods;
    let mut parts = Vec::new();
    if m.ctrl || m.cmd {
        parts.push("mod");
    }
    if m.logo {
        parts.push("meta");
    }
    if m.alt {
        parts.push("alt");
    }
    if m.shift {
        parts.push("shift");
    }
    let mut out = parts.join("+");
    if !out.is_empty() {
        out.push('+');
    }
    out.push_str(&key);
    Some(out)
}

fn title(word: &str) -> String {
    let mut c = word.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// How T3 shows a key string on Windows: `mod+shift+t` as `Ctrl+Shift+T`.
pub(crate) fn shortcut_label(binding: &str) -> String {
    binding
        .split('+')
        .map(|part| match part {
            "mod" | "ctrl" => "Ctrl".to_owned(),
            "meta" => "Win".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" => "Shift".to_owned(),
            "space" => "Space".to_owned(),
            "esc" => "Esc".to_owned(),
            k if k.starts_with("arrow") => title(&k["arrow".len()..]),
            k => title(k),
        })
        .collect::<Vec<_>>()
        .join("+")
}

impl AppState {
    pub(crate) fn thread_project(&self) -> Option<&ochre_core::Project> {
        let thread = self.thread.as_ref()?;
        self.projects
            .iter()
            .find(|p| p.id == thread.summary.thread.project_id)
    }

    pub(crate) fn project_scripts(&self) -> Vec<ProjectScript> {
        self.thread_project()
            .map(|p| p.scripts.clone())
            .unwrap_or_default()
    }

    /// `t3.json` scripts not saved yet: T3 offers one unless an action has its command or its
    /// name.
    pub(crate) fn importable(&self) -> Vec<FileScript> {
        let Some(project) = self.thread_project() else {
            return Vec::new();
        };
        let Some(ProjectFile::Valid { scripts, .. }) = self.actions.files.get(&project.id) else {
            return Vec::new();
        };
        scripts
            .iter()
            .filter(|f| {
                !project.scripts.iter().any(|s| {
                    s.command == f.command || s.name.to_lowercase() == f.name.to_lowercase()
                })
            })
            .cloned()
            .collect()
    }

    /// Reads the thread's project `t3.json` again.
    pub(crate) fn refresh_project_file(&mut self) {
        let Some(project_id) = self.thread_project().map(|p| p.id.clone()) else {
            return;
        };
        if let Ok(file) = self.call_text::<ochre_wire::method::ProjectFileRead>(
            ochre_wire::projects::ProjectParams {
                project_id: project_id.clone(),
            },
        ) {
            self.actions.files.insert(project_id, file);
        }
    }

    /// The Run button's action: the last one run here, else the first that is not the setup
    /// action, else the first.
    pub(crate) fn primary_script(&self) -> Option<ProjectScript> {
        let project = self.thread_project()?;
        let scripts = &project.scripts;
        self.actions
            .last
            .get(&project.id)
            .and_then(|id| scripts.iter().find(|s| &s.id == id))
            .or_else(|| scripts.iter().find(|s| !s.run_on_worktree_create))
            .or_else(|| scripts.first())
            .cloned()
    }

    /// Runs an action in a new terminal of the thread and shows it.
    pub(crate) fn run_script(&mut self, script_id: &str, tx: &mut Tx) {
        let (Some(thread_id), Some(project_id)) = (
            self.selected.clone(),
            self.thread_project().map(|p| p.id.clone()),
        ) else {
            return;
        };
        self.actions.menu_open = false;
        self.actions.last.insert(project_id, script_id.to_owned());
        // Reattach the thread's other terminals first, so the new one opens with the action's
        // environment.
        if !self.terminal_open {
            self.open_thread_terminals();
        }
        let terminal_id = self.add_terminal_for_action();
        self.terminal_open = true;
        self.focus_active_terminal(tx);
        // T3's preview: the script's page opens in the Browser tab.
        if let Some(url) = self.thread_project().and_then(|p| {
            p.scripts
                .iter()
                .find(|s| s.id == script_id && s.auto_open_preview)
                .and_then(|s| s.preview_url.clone())
        }) {
            self.open_in_browser_tab(&url, tx);
        }
        let (client, script) = (self.client.clone(), script_id.to_owned());
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ProjectScriptRun>(ochre_wire::project_file::RunScript {
                    thread_id: thread_id.clone(),
                    script_id: script,
                    terminal_id: terminal_id.clone(),
                })
                .await;
            match result {
                Ok(_) => Incoming::Update(Update::Terminal {
                    thread_id,
                    terminal_id,
                }),
                Err(error) => Incoming::Failed(crate::client_calls::engine_text(&error)),
            }
        });
    }

    /// T3's `runShellCommand`, a chat code block's "Run in terminal": the command in a new
    /// terminal of the thread, which opens.
    pub(crate) fn run_shell_command(&mut self, command: String, tx: &mut Tx) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        if !self.terminal_open {
            self.open_thread_terminals();
        }
        let terminal_id = self.add_terminal_for_action();
        self.terminal_open = true;
        self.focus_active_terminal(tx);
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let result = tokio::task::spawn_blocking(move || {
                ochre
                    .run_chat_command(&thread_id, &terminal_id, &command)
                    .map(|()| (thread_id, terminal_id))
            })
            .await;
            match result {
                Ok(Ok((thread_id, terminal_id))) => Incoming::Update(Update::Terminal {
                    thread_id,
                    terminal_id,
                }),
                Ok(Err(error)) => Incoming::Failed(error.to_string()),
                Err(error) => Incoming::Failed(error.to_string()),
            }
        });
    }

    /// A shortcut bound to one of the thread's project actions runs it.
    pub(crate) fn action_shortcut(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.actions.editor.is_some() || self.selected.is_none() {
            return false;
        }
        let keys = crate::keys::event_keys(event);
        let m = event.mods;
        let Some(id) = self
            .project_scripts()
            .into_iter()
            .find(|s| {
                s.keybinding
                    .as_deref()
                    .and_then(ochre_wire::keybindings::parse_shortcut)
                    .is_some_and(|shortcut| {
                        keys.iter()
                            .any(|k| shortcut.matches(k, m.ctrl || m.cmd, m.logo, m.alt, m.shift))
                    })
            })
            .map(|s| s.id)
        else {
            return false;
        };
        self.run_script(&id, tx);
        true
    }

    /// Sets or clears a project action's shortcut (the Keybindings page edits it here).
    pub(crate) fn set_script_shortcut(&mut self, id: &str, key: Option<String>) {
        let mut scripts = self.project_scripts();
        let Some(script) = scripts.iter_mut().find(|s| s.id == id) else {
            return;
        };
        script.keybinding = key;
        self.save_scripts(scripts, false);
    }

    pub(crate) fn open_action_editor(&mut self, script_id: Option<&str>, tx: &mut Tx) {
        self.actions.menu_open = false;
        let scripts = self.project_scripts();
        let script = script_id.and_then(|id| scripts.iter().find(|s| s.id == id));
        self.actions.editor = Some(ActionEditor::new(script));
        tx.focus_when_shown("action-name", false);
    }

    pub(crate) fn save_scripts(&mut self, scripts: Vec<ProjectScript>, close: bool) {
        let Some(project_id) = self.thread_project().map(|p| p.id.clone()) else {
            return;
        };
        if let Some(editor) = &mut self.actions.editor {
            editor.saving = true;
            editor.error = None;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ProjectScriptsSet>(
                    ochre_wire::project_file::SetScripts {
                        project_id,
                        scripts,
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::ActionsSaved { result, close }
        });
    }

    pub(crate) fn actions_saved(&mut self, result: Result<(), String>, close: bool) {
        match result {
            Ok(()) if close => self.actions.editor = None,
            Ok(()) => {}
            Err(error) => match &mut self.actions.editor {
                Some(editor) => {
                    editor.saving = false;
                    editor.confirm_delete = false;
                    editor.error = Some(error);
                }
                None => self.error = Some(error),
            },
        }
    }

    /// "Save action" / "Save changes".
    pub(crate) fn save_action(&mut self) {
        let Some(editor) = &mut self.actions.editor else {
            return;
        };
        let name = editor.name.text.trim().to_owned();
        let command = editor.command.text.trim().to_owned();
        if name.is_empty() {
            editor.error = Some(t!("Name is required."));
            return;
        }
        if command.is_empty() {
            editor.error = Some(t!("Command is required."));
            return;
        }
        let setup = editor.run_on_worktree_create;
        let settle = editor.run_on_settle;
        let preview = editor.preview_url.text.trim().to_owned();
        let script = ProjectScript {
            id: editor.editing.clone().unwrap_or_default(),
            name,
            command,
            icon: editor.icon,
            run_on_worktree_create: setup,
            keybinding: editor.keybinding.clone(),
            wait_for_setup: setup && editor.wait_for_setup,
            run_on_settle: settle,
            stop_on_settle: editor.stop_on_settle,
            auto_open_preview: !preview.is_empty() && editor.auto_open_preview,
            preview_url: (!preview.is_empty()).then_some(preview),
        };
        let editing = editor.editing.clone();
        let mut scripts = self.project_scripts();
        // T3's `releaseClaimedRoles`: one setup action and one settle action.
        for s in &mut scripts {
            if setup {
                s.run_on_worktree_create = false;
                s.wait_for_setup = false;
            }
            if settle {
                s.run_on_settle = false;
            }
        }
        match editing.and_then(|id| scripts.iter().position(|s| s.id == id)) {
            Some(at) => scripts[at] = script,
            None => scripts.push(script),
        }
        self.save_scripts(scripts, true);
    }

    pub(crate) fn delete_action(&mut self) {
        let Some(id) = self.actions.editor.as_ref().and_then(|e| e.editing.clone()) else {
            return;
        };
        let scripts = self
            .project_scripts()
            .into_iter()
            .filter(|s| s.id != id)
            .collect();
        self.save_scripts(scripts, true);
    }

    /// "From t3.json": saves the script as an action as it is.
    pub(crate) fn import_action(&mut self, file: FileScript) {
        self.actions.menu_open = false;
        let mut scripts = self.project_scripts();
        for s in &mut scripts {
            if file.run_on_worktree_create {
                s.run_on_worktree_create = false;
                s.wait_for_setup = false;
            }
            if file.run_on_settle {
                s.run_on_settle = false;
            }
        }
        scripts.push(ProjectScript {
            id: String::new(),
            name: file.name,
            command: file.command,
            icon: file.icon.unwrap_or_default(),
            run_on_worktree_create: file.run_on_worktree_create,
            keybinding: None,
            wait_for_setup: file.run_on_worktree_create && file.run_async == Some(false),
            run_on_settle: file.run_on_settle,
            stop_on_settle: file.stop_on_settle,
            auto_open_preview: file.auto_open_preview && file.preview_url.is_some(),
            preview_url: file.preview_url,
        });
        self.save_scripts(scripts, false);
    }

    /// The keybinding field: Backspace or Delete clears; Tab and Escape alone are not taken.
    pub(crate) fn capture_keybinding(&mut self, event: &KeyEvent) -> bool {
        let Some(editor) = &mut self.actions.editor else {
            return false;
        };
        let bare = !(event.mods.ctrl || event.mods.cmd || event.mods.alt || event.mods.logo);
        match &event.key {
            Key::Tab | Key::Escape if bare && !event.mods.shift => false,
            Key::Backspace | Key::Delete if bare => {
                editor.keybinding = None;
                true
            }
            _ => match keybinding_of(event) {
                Some(binding) => {
                    editor.keybinding = Some(binding);
                    true
                }
                None => false,
            },
        }
    }
}

/// The details card's actions row (T3's panel `ProjectScriptsControl`).
pub(crate) fn details_row(state: &AppState, kit: &Kit) -> Option<El> {
    state.thread.as_ref()?;
    let primary = state.primary_script();
    let importable = !state.importable().is_empty();
    let open = state.actions.menu_open;
    let base = |key: &'static str| {
        row()
            .key(key)
            .h(32.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .hover(kit.c.text_base.alpha(0.08))
            .focusable(true)
            .role("button")
    };
    let chevron = |label: &str| {
        el().key("details-actions-menu")
            .role("button")
            .label(label)
            .help(label)
            .focusable(true)
            .size(32.0, 32.0)
            .center()
            .radius(8.0)
            .fill(if open {
                kit.c.text_base.alpha(0.08)
            } else {
                Color::TRANSPARENT
            })
            .hover(kit.c.text_base.alpha(0.08))
            .on_press(|state: &mut AppState| {
                let open = !state.actions.menu_open;
                if open {
                    state.refresh_project_file();
                }
                state.actions.menu_open = open;
            })
            .child(glyph(&icons::CHEVRON_DOWN, 16.0, kit.c.text_muted))
    };
    let label = |t: String| {
        text(t)
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base.alpha(0.8))
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
    };
    let body = match (primary, importable) {
        (Some(script), _) => {
            let id = script.id.clone();
            let run = t!("Run {name}", name = script.name);
            row()
                .w_full()
                .gap(2.0)
                .child(
                    base("details-actions-run")
                        .label(run.clone())
                        .help(match &script.keybinding {
                            Some(k) => format!("{run} ({})", shortcut_label(k)),
                            None => run,
                        })
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                            state.run_script(&id, tx)
                        })
                        .child(glyph(icon(script.icon), 16.0, kit.c.text_muted))
                        .child(label(script.name.clone())),
                )
                .child(chevron(&t!("Script actions")))
        }
        (None, true) => row()
            .w_full()
            .gap(2.0)
            .child(
                base("details-actions-run")
                    .label(t!("Actions"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .on_press(|state: &mut AppState| {
                        state.refresh_project_file();
                        state.actions.menu_open = true;
                    })
                    .child(glyph(&icons::WRENCH, 16.0, kit.c.text_muted))
                    .child(label(t!("Actions"))),
            )
            .child(chevron(&t!("Choose project action"))),
        (None, false) => base("details-actions-add")
            .w_full()
            .label(t!("Add project script"))
            .help(t!("Add project script"))
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.open_action_editor(None, tx))
            .child(glyph(&icons::PLUS, 14.0, kit.c.text_muted))
            .child(label(t!("Add project script"))),
    };
    Some(col().key("details-actions").w_full().child(body))
}

/// The actions menu, anchored under the row while open.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.actions.menu_open {
        overlays.push(
            el().key("actions-menu-dismiss")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|state: &mut AppState| state.actions.menu_open = false)
                .a11y_hidden(),
        );
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, menu(state, kit), kit.radius.lg),
            "details-actions",
            Placement::BottomStart,
            6.0,
        ));
    }
    editor_dialog(state, kit, overlays);
}

fn menu(state: &AppState, kit: &Kit) -> El {
    let item = |key: String| {
        row()
            .key(key)
            .w_full()
            .h(28.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.sm)
            .hover(kit.c.text_base.alpha(0.09))
            .focusable(true)
    };
    let mut list = col().w(268.0).padding(4.0).gap(1.0);
    for script in state.project_scripts() {
        let (run, edit) = (script.id.clone(), script.id.clone());
        list = list.child(
            item(format!("actions-run-{}", script.id))
                .role("menuitem")
                .label(menu_label(&script))
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.run_script(&run, tx))
                .child(glyph(icon(script.icon), 14.0, kit.c.text_muted))
                .child(
                    text(menu_label(&script))
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children(script.keybinding.as_deref().map(|k| {
                    text(shortcut_label(k))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                }))
                .child(
                    el().key(format!("actions-edit-{}", script.id))
                        .role("button")
                        .label(t!("Edit {name}", name = script.name))
                        .help(t!("Edit {name}", name = script.name))
                        .focusable(true)
                        .size(24.0, 24.0)
                        .center()
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                            state.open_action_editor(Some(&edit), tx)
                        })
                        .child(glyph(&icons::SETTINGS, 14.0, kit.c.text_muted)),
                ),
        );
    }
    let importable = state.importable();
    if !importable.is_empty() {
        list = list.child(
            text("From t3.json")
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .px(8.0)
                .pt(6.0)
                .pb(2.0),
        );
        for (index, file) in importable.into_iter().enumerate() {
            let name = file.name.clone();
            let icon_kind = file.icon.unwrap_or_default();
            list = list.child(
                item(format!("actions-import-{index}"))
                    .role("menuitem")
                    .label(t!("Import {name}", name = name))
                    .on_press(move |state: &mut AppState| state.import_action(file.clone()))
                    .child(glyph(icon(icon_kind), 14.0, kit.c.text_muted))
                    .child(
                        text(name)
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .truncate()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(glyph(&icons::DOWNLOAD, 14.0, kit.c.text_muted)),
            );
        }
    }
    list.child(
        item("actions-add".into())
            .role("menuitem")
            .label(t!("Add project script"))
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.open_action_editor(None, tx))
            .child(glyph(&icons::PLUS, 14.0, kit.c.text_muted))
            .child(
                text(t!("Add project script"))
                    .font(kit.ty.ui)
                    .color(kit.c.text_base),
            ),
    )
}

fn field_label(label: &str, kit: &Kit) -> El {
    text(label).font(kit.ty.small_medium).color(kit.c.text_base)
}

fn helper(t: &str, kit: &Kit) -> El {
    text(t).font(kit.ty.small).color(kit.c.text_muted).wrap()
}

/// T3's action editor (`projectScriptEditor.tsx`) and its delete confirmation.
fn editor_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(editor) = &state.actions.editor else {
        return;
    };
    let close = |state: &mut AppState| state.actions.editor = None;
    if editor.confirm_delete {
        let name = editor.name.text.trim().to_owned();
        Dialog::new(
            "delete-action",
            t!("Delete action \u{201c}{name}\u{201d}?", name = name),
        )
        .description(t!("This action cannot be undone."))
        .width(420.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(
            row()
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(t!("Cancel"))
                        .variant(ButtonVariant::Outline)
                        .on_press(|state: &mut AppState| {
                            if let Some(e) = &mut state.actions.editor {
                                e.confirm_delete = false;
                            }
                        })
                        .build(kit),
                )
                .child(
                    Button::new(jsx!("Delete action"))
                        .variant(ButtonVariant::Danger)
                        .on_press(|state: &mut AppState| state.delete_action())
                        .build(kit),
                ),
        )
        .build(kit, overlays);
        return;
    }
    let editing = editor.editing.is_some();
    let icon_button = el()
        .key("action-icon")
        .role("button")
        .label(t!("Choose icon"))
        .help(t!("Choose icon"))
        .focusable(true)
        .size(36.0, 36.0)
        .center()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .hover(kit.c.hover)
        .on_press(|state: &mut AppState| {
            if let Some(e) = &mut state.actions.editor {
                e.icon_picker = !e.icon_picker;
            }
        })
        .child(glyph(icon(editor.icon), 18.0, kit.c.text_base));
    let name_input = TextInput::new(&editor.name)
        .label(t!("Name"))
        .placeholder("Test")
        .width(None)
        .on_edit(|state: &mut AppState| {
            &mut state
                .actions
                .editor
                .get_or_insert_with(|| ActionEditor::new(None))
                .name
        })
        .build(kit)
        .key("action-name")
        .grow(1.0);
    let mut body = col()
        .w_full()
        .px(20.0)
        .pb(4.0)
        .gap(8.0)
        .child(field_label(&t!("Name"), kit))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon_button)
                .child(name_input),
        );
    if editor.icon_picker {
        let mut grid = col().w_full().gap(4.0);
        for chunk in ScriptIcon::ALL.chunks(3) {
            let mut line = row().w_full().gap(4.0);
            for &kind in chunk {
                let selected = kind == editor.icon;
                line = line.child(
                    row()
                        .key(format!("action-icon-{}", kind.label().to_lowercase()))
                        .role("option")
                        .label(kind.label())
                        .focusable(true)
                        .grow(1.0)
                        .h(32.0)
                        .px(8.0)
                        .gap(6.0)
                        .center_y()
                        .radius(kit.radius.md)
                        .border(
                            1.0,
                            if selected {
                                kit.c.border_focus
                            } else {
                                kit.c.border_muted
                            },
                        )
                        .hover(kit.c.hover)
                        .on_press(move |state: &mut AppState| {
                            if let Some(e) = &mut state.actions.editor {
                                e.icon = kind;
                                e.icon_picker = false;
                            }
                        })
                        .child(glyph(icon(kind), 16.0, kit.c.text_base))
                        .child(text(kind.label()).font(kit.ty.small).color(kit.c.text_base)),
                );
            }
            grid = grid.child(line);
        }
        body = body.child(grid);
    }
    let shortcut = editor.keybinding.as_deref().map(shortcut_label);
    body = body
        .child(field_label(&jsx!("Keybinding"), kit))
        .child(
            row()
                .key("action-keybinding")
                .role("textbox")
                .label(jsx!("Keybinding"))
                .focusable(true)
                .w_full()
                .h(32.0)
                .px(10.0)
                .center_y()
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_muted)
                .focus_ring(1.0, 0.0, kit.c.border_focus)
                .on_key(|state: &mut AppState, event, _tx| state.capture_keybinding(event))
                .child(match shortcut {
                    Some(label) => text(label).font(kit.ty.ui).color(kit.c.text_base),
                    None => text(t!("Press shortcut")).font(kit.ty.ui).color(kit.c.text_faint),
                }),
        )
        .child(helper(
            &t!("Press a shortcut. Use Backspace to clear. Shortcuts apply wherever this project's threads are open."),
            kit,
        ))
        .child(field_label(&t!("Command"), kit))
        .child(
            TextInput::new(&editor.command)
                .label(t!("Command"))
                .placeholder("bun test")
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .actions
                        .editor
                        .get_or_insert_with(|| ActionEditor::new(None))
                        .command
                })
                .build(kit)
                .key("action-command"),
        )
        .child(field_label(&jsx!("Preview URL (optional)"), kit))
        .child(
            TextInput::new(&editor.preview_url)
                .label(jsx!("Preview URL (optional)"))
                .placeholder("http://localhost:5173")
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .actions
                        .editor
                        .get_or_insert_with(|| ActionEditor::new(None))
                        .preview_url
                })
                .build(kit)
                .key("action-preview-url"),
        )
        .child(helper(
            &t!("Open this URL in your browser when this action runs."),
            kit,
        ))
        .child(
            row()
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(12.0)
                .center_y()
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_muted)
                .child(
                    text(jsx!("Run automatically on worktree creation"))
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .grow(1.0),
                )
                .child(
                    Switch::new(editor.run_on_worktree_create)
                        .web()
                        .label(jsx!("Run automatically on worktree creation"))
                        .hide_label()
                        .on_toggle(|state: &mut AppState| {
                            if let Some(e) = &mut state.actions.editor {
                                e.run_on_worktree_create = !e.run_on_worktree_create;
                            }
                        })
                        .build(kit),
                ),
        )
        .child(option_row(
            kit,
            &jsx!("Wait for it to finish before the agent starts"),
            editor.wait_for_setup,
            editor.run_on_worktree_create,
            |e| e.wait_for_setup = !e.wait_for_setup,
        ))
        .child(option_row(
            kit,
            &jsx!("Run in the thread's worktree when the thread settles"),
            editor.run_on_settle,
            true,
            |e| e.run_on_settle = !e.run_on_settle,
        ))
        .child(option_row(
            kit,
            &jsx!("Stop this action when the thread settles"),
            editor.stop_on_settle,
            true,
            |e| e.stop_on_settle = !e.stop_on_settle,
        ))
        .child(option_row(
            kit,
            &jsx!("Open preview automatically when this action runs"),
            editor.auto_open_preview,
            !editor.preview_url.text.trim().is_empty(),
            |e| e.auto_open_preview = !e.auto_open_preview,
        ))
        .children(editor.error.clone().map(|error| {
            text(error)
                .key("action-error")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }));
    let save = if editor.saving {
        t!("Saving…")
    } else if editing {
        t!("Save changes")
    } else {
        jsx!("Save action")
    };
    let mut footer = row().w_full().padding(16.0).gap(8.0).center_y();
    if editing {
        footer = footer.child(
            Button::new(jsx!("Delete", context = "verb, delete the action"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| {
                    if let Some(e) = &mut state.actions.editor {
                        e.confirm_delete = true;
                    }
                })
                .build(kit)
                .key("action-delete"),
        );
    }
    footer = footer
        .child(el().grow(1.0))
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(close)
                .build(kit),
        )
        .child(
            Button::new(save)
                .on_press(|state: &mut AppState| state.save_action())
                .build(kit)
                .key("action-save"),
        );
    Dialog::new(
        "action-editor",
        if editing { jsx!("Edit Action") } else { jsx!("Add Action") },
    )
    .description(t!("Actions are project-scoped commands you can run from the thread details panel or keybindings."))
    .width(480.0)
    .fit()
    .open(true)
    .on_close(close)
    .child(body)
    .child(footer)
    .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn key(text: &str, mods: Mods) -> KeyEvent {
        KeyEvent {
            key: Key::Text(text.into()),
            mods,
        }
    }

    #[test]
    fn keybindings_follow_t3() {
        let ctrl_shift = Mods {
            ctrl: true,
            shift: true,
            ..Mods::default()
        };
        assert_eq!(
            keybinding_of(&key("T", ctrl_shift)).as_deref(),
            Some("mod+shift+t")
        );
        assert_eq!(
            keybinding_of(&key(" ", Mods::default())).as_deref(),
            Some("space")
        );
        assert_eq!(shortcut_label("mod+shift+t"), "Ctrl+Shift+T");
        assert_eq!(shortcut_label("alt+arrowup"), "Alt+Up");
        assert_eq!(shortcut_label("mod+f5"), "Ctrl+F5");
    }

    #[test]
    fn the_setup_action_is_labelled() {
        let script = ProjectScript {
            id: "setup".into(),
            name: "Install".into(),
            command: "bun i".into(),
            icon: ScriptIcon::Configure,
            run_on_worktree_create: true,
            keybinding: None,
            ..Default::default()
        };
        assert_eq!(menu_label(&script), "Install (setup)");
    }
}
