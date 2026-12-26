//! T3's Keybindings settings page (`KeybindingsSettings.tsx` and its `.logic.ts`): every binding
//! in force by group, a recorder for each shortcut, `when` clauses, conflicts, Reset, Unassign,
//! Remove, and new bindings. Edits go to `keybindings.json` through the engine.

use crate::broadcast::TextInput;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::keybindings::{self, Rule};
use ochre_wire::settings::SendShortcut;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};

use ochre_wire::source_control::Cta;

use crate::app::AppState;
use crate::app_menu::Look as _;
use crate::icons;
use crate::layout::tap;

/// The page's state: the search, a row being edited, and a new binding being added.
#[derive(Default)]
pub(crate) struct Page {
    search: TextEdit,
    pub(crate) edit: Option<Draft>,
    add: Option<Draft>,
}

/// A binding being edited or added.
pub(crate) struct Draft {
    /// The rule being replaced (`None` when adding).
    original: Option<Rule>,
    command: Option<String>,
    query: TextEdit,
    key: String,
    when: TextEdit,
    pub(crate) recording: bool,
    when_open: bool,
}

impl Draft {
    fn of(rule: Option<&Rule>) -> Self {
        Self {
            original: rule.cloned(),
            command: rule.map(|r| r.command.clone()),
            query: TextEdit::default(),
            key: rule.map(|r| r.key.clone()).unwrap_or_default(),
            when: TextEdit::new(rule.and_then(|r| r.when.clone()).unwrap_or_default()),
            recording: false,
            when_open: false,
        }
    }

    fn rule(&self) -> Option<Rule> {
        let when = self.when.text.trim();
        Some(Rule {
            key: self.key.trim().to_owned(),
            command: self.command.clone()?,
            when: (!when.is_empty()).then(|| when.to_owned()),
        })
    }

    fn when_valid(&self) -> bool {
        let w = self.when.text.trim();
        w.is_empty() || keybindings::parse_when(w).is_some()
    }

    fn changed(&self) -> bool {
        match (&self.original, self.rule()) {
            (Some(o), Some(r)) => !keybindings::same(o, &r) || o.key != r.key,
            _ => true,
        }
    }
}

/// T3's whole-label table: a command it knows is labelled by one translated message.
fn known_label(command: &str) -> Option<Msg> {
    Some(match command {
        "workspace.focusNext" => msg!("Focus Next Workspace Area"),
        "workspace.focusPrevious" => msg!("Focus Previous Workspace Area"),
        "composer.sendAlternate" => msg!("Composer: Opposite Queue or Steer Action"),
        "composer.sendBackground" => msg!("Composer: Start in Background"),
        "composer.sendAndNewThread" => msg!("Composer: Send and Start New Thread"),
        "composer.sendAndNextThread" => msg!("Composer: Send and Go to Next Thread"),
        "composer.dictation" => msg!("Composer: Start or Finish Dictation"),
        "thread.steerQueuedMessage" => msg!("Queue: Send First Queued Message"),
        "thread.editQueuedMessage" => msg!("Queue: Edit Last Queued Message"),
        "thread.copyReference" => msg!("Pull Request: Copy Link or Thread"),
        "sidebar.toggle" => msg!("Sidebar: Toggle"),
        "navigation.back" => msg!("Navigation: Back"),
        "navigation.forward" => msg!("Navigation: Forward"),
        "terminal.toggle" => msg!("Terminal: Toggle"),
        "terminal.split" => msg!("Terminal: Split"),
        "terminal.splitVertical" => msg!("Terminal: Split Vertical"),
        "terminal.new" => msg!("Terminal: New"),
        "terminal.close" => msg!("Terminal: Close"),
        "terminal.previous" => msg!("Terminal: Previous"),
        "terminal.next" => msg!("Terminal: Next"),
        "rightPanel.toggle" => msg!("Right Panel: Toggle"),
        "rightPanel.new" => msg!("Right Panel: New"),
        "threadPanel.toggle" => msg!("Thread Panel: Toggle"),
        "rightPanel.toggleMaximized" => msg!("Right Panel: Toggle Maximized"),
        "rightPanel.close" => msg!("Right Panel: Close"),
        "pullRequest.copyNumber" => msg!("Pull Request: Copy Number"),
        "diff.toggle" => msg!("Diff: Toggle"),
        "preview.toggle" => msg!("Preview: Toggle"),
        "preview.refresh" => msg!("Preview: Refresh"),
        "preview.zoomIn" => msg!("Preview: Zoom In"),
        "preview.zoomOut" => msg!("Preview: Zoom Out"),
        "preview.resetZoom" => msg!("Preview: Reset Zoom"),
        "commandPalette.toggle" => msg!("Command Palette: Toggle"),
        "filePicker.toggle" => msg!("File Picker: Toggle"),
        "projectSearch.toggle" => msg!("Project Search: Toggle"),
        "usage.open" => msg!("Usage: Toggle"),
        "theme.select" => msg!("Theme: Select"),
        "appearance.cycle" => msg!("Appearance: Cycle"),
        "themeEditor.toggle" => msg!("Theme Editor: Toggle"),
        "composer.stash" => msg!("Composer: Stash"),
        "composer.host" => msg!("Composer: Host"),
        "composer.cycleHost" => msg!("Composer: Cycle Host"),
        "composer.effort" => msg!("Composer: Effort"),
        "composer.increaseEffort" => msg!("Composer: Increase Effort"),
        "composer.decreaseEffort" => msg!("Composer: Decrease Effort"),
        "composer.mode" => msg!("Composer: Mode"),
        "composer.workspace" => msg!("Composer: Workspace"),
        "composer.previousWorktree" => msg!("Composer: Previous Worktree"),
        "composer.branch" => msg!("Composer: Branch"),
        "chat.new" => msg!("Chat: New"),
        "chat.newLocal" => msg!("Chat: New Local"),
        "chat.newWithoutProject" => msg!("Chat: New Without Project"),
        "chat.find" => msg!("Chat: Find"),
        "chat.citeSelection" => msg!("Chat: Cite Selection"),
        "editor.openFavorite" => msg!("Editor: Open Favorite"),
        "modelPicker.toggle" => msg!("Model Picker: Toggle"),
        "modelPicker.previousProvider" => msg!("Model Picker: Previous Provider"),
        "modelPicker.nextProvider" => msg!("Model Picker: Next Provider"),
        "thread.stop" => msg!("Thread: Stop"),
        "thread.previous" => msg!("Thread: Previous"),
        "thread.next" => msg!("Thread: Next"),
        "thread.previousTurn" => msg!("Thread: Previous Turn"),
        "thread.nextTurn" => msg!("Thread: Next Turn"),
        "thread.recent.next" => msg!("Recent Threads: Next"),
        "thread.recent.previous" => msg!("Recent Threads: Previous"),
        "thread.toggleRead" => msg!("Thread: Toggle Read/Unread"),
        "thread.settle" => msg!("Thread: Settle"),
        "thread.pin" => msg!("Thread: Pin"),
        "thread.regenerateTitle" => msg!("Thread: Regenerate Title"),
        "thread.undo" => msg!("Thread: Undo"),
        "usage.cost" => msg!("Usage: Cost"),
        "usage.tokens" => msg!("Usage: Tokens"),
        "usage.limits" => msg!("Usage: Limits"),
        "usage.period.day" => msg!("Usage: Period: Past 24h"),
        "usage.period.week" => msg!("Usage: Period: 7 days"),
        "usage.period.month" => msg!("Usage: Period: 30 days"),
        "usage.period.quarter" => msg!("Usage: Period: 90 days"),
        "view.reopenClosed" => msg!("Reopen Closed Tab"),
        "preview.focusUrl" => msg!("Preview: Focus URL"),
        "preview.find" => msg!("Preview: Find on Page"),
        _ => return None,
    })
}

/// T3's `commandLabel`.
pub(crate) fn command_label(command: &str) -> String {
    if let Some(label) = known_label(command) {
        return label.text();
    }
    if let Some(n) = command.strip_prefix("thread.jump.") {
        return t!("Thread: Jump: {n}", n = n);
    }
    if let Some(n) = command.strip_prefix("modelPicker.jump.") {
        return t!("Model Picker: Jump: {n}", n = n);
    }
    if let Some(id) = keybindings::script_of(command) {
        return t!("Run Script: {name}", name = title_case(id));
    }
    command
        .split('.')
        .map(title_case)
        .collect::<Vec<_>>()
        .join(": ")
}

fn title_case(segment: &str) -> String {
    let mut spaced = String::new();
    let mut prev: Option<char> = None;
    for c in segment.chars() {
        if c.is_ascii_uppercase()
            && prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            spaced.push(' ');
        }
        spaced.push(c);
        prev = Some(c);
    }
    spaced
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// T3's groups, by command prefix.
const GROUPS: [(Msg, &[&str]); 7] = [
    (
        msg!("Navigation"),
        &[
            "navigation",
            "sidebar",
            "rightPanel",
            "commandPalette",
            "filePicker",
            "projectSearch",
            "editor",
        ],
    ),
    (msg!("Threads"), &["thread", "chat", "pullRequest"]),
    (msg!("Composer"), &["composer", "modelPicker"]),
    (msg!("Terminal"), &["terminal"]),
    (msg!("Preview & diff"), &["preview", "diff"]),
    (msg!("Appearance"), &["theme", "appearance", "themeEditor"]),
    (msg!("Project scripts"), &["script"]),
];

fn group_of(command: &str) -> Msg {
    let prefix = command.split('.').next().unwrap_or_default();
    GROUPS
        .iter()
        .find(|g| g.1.contains(&prefix))
        .map_or(OTHER_GROUP, |g| g.0)
}

const OTHER_GROUP: Msg = msg!("Other");

const USAGE_ORDER: [&str; 8] = [
    "usage.open",
    "usage.cost",
    "usage.tokens",
    "usage.limits",
    "usage.period.day",
    "usage.period.week",
    "usage.period.month",
    "usage.period.quarter",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Default,
    Custom,
    Project,
}

struct RowData {
    rule: Rule,
    source: Source,
    unassigned: bool,
}

fn rows(state: &AppState) -> Vec<RowData> {
    let kb = state.client.keybindings();
    let defaults = keybindings::defaults();
    let mut out: Vec<RowData> = kb
        .rules
        .iter()
        .map(|r| RowData {
            rule: r.rule.clone(),
            source: if defaults.iter().any(|d| keybindings::same(d, &r.rule)) {
                Source::Default
            } else {
                Source::Custom
            },
            unassigned: r.rule.when.as_deref() == Some("false"),
        })
        .collect();
    // Ochre keeps a project action's shortcut with the action (T3 writes it to the file).
    for s in state.project_scripts() {
        if let Some(key) = s.keybinding.clone() {
            out.push(RowData {
                rule: Rule {
                    key,
                    command: format!("script.{}.run", s.id),
                    when: None,
                },
                source: Source::Project,
                unassigned: false,
            });
        }
    }
    out
}

fn conflict_key(rule: &Rule) -> Option<String> {
    let s = keybindings::parse_shortcut(&rule.key)?;
    Some(format!(
        "{}|{}|{}|{}|{}",
        s.key,
        s.meta,
        s.ctrl || s.r#mod,
        s.shift,
        s.alt
    ))
}

/// T3's conflict test: the same shortcut with `when`s that can both hold.
fn overlaps(a: &Rule, b: &Rule) -> bool {
    let norm = |r: &Rule| {
        r.when
            .as_deref()
            .and_then(keybindings::parse_when)
            .map(|w| w.print())
    };
    let (wa, wb) = (norm(a), norm(b));
    if wa.as_deref() == Some("false") || wb.as_deref() == Some("false") {
        return false;
    }
    let always = |w: &Option<String>| w.as_deref().is_none_or(|w| w == "true");
    always(&wa) || always(&wb) || wa == wb
}

fn conflicts(all: &[RowData], rule: &Rule) -> Vec<String> {
    let Some(k) = conflict_key(rule) else {
        return vec![];
    };
    let mut out: Vec<String> = Vec::new();
    for r in all {
        if r.rule.command == rule.command && keybindings::same(&r.rule, rule) {
            continue;
        }
        if conflict_key(&r.rule).as_deref() == Some(k.as_str()) && overlaps(&r.rule, rule) {
            let label = command_label(&r.rule.command);
            if r.rule.command != rule.command && !out.contains(&label) {
                out.push(label);
            }
        }
    }
    out
}

fn conflict_text(labels: &[String]) -> String {
    let head = match labels.len() {
        1 => t!("Conflicts with {command}.", command = labels[0]),
        2..=3 => t!("Conflicts with {command}.", command = labels.join(", ")),
        _ => t!(
            "Conflicts with {commands}, and more.",
            commands = labels[..3].join(", ")
        ),
    };
    t!(
        "{head} The most recent matching binding wins when both conditions can apply.",
        head = head
    )
}

/// The `when` variables T3's editor offers, then every other one a default rule uses.
fn known_names() -> Vec<String> {
    let mut out: Vec<String> = [
        "terminalFocus",
        "terminalOpen",
        "previewOpen",
        "composerEmpty",
        "isWeb",
        "isDesktop",
        "true",
        "false",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let mut more = Vec::new();
    for d in keybindings::defaults() {
        if let Some(w) = d.when.as_deref().and_then(keybindings::parse_when) {
            w.names(&mut more);
        }
    }
    more.sort();
    for m in more {
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// T3's recorder: the key string for a press, or `None` for a lone modifier or a key T3 does
/// not take.
pub(crate) fn recorded(event: &KeyEvent) -> Option<String> {
    let keys = crate::keys::event_keys(event);
    let key = if event.mods.shift {
        keys.last()
    } else {
        keys.first()
    }?
    .clone();
    let token = match key.as_str() {
        " " => "space".to_owned(),
        "escape" => "esc".to_owned(),
        k if k.chars().count() == 1 => k.to_owned(),
        k if k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=99).contains(&n)) => {
            k.to_owned()
        }
        k @ ("enter" | "tab" | "backspace" | "delete" | "home" | "end" | "pageup" | "pagedown"
        | "arrowup" | "arrowdown" | "arrowleft" | "arrowright") => k.to_owned(),
        _ => return None,
    };
    let m = event.mods;
    let mut parts: Vec<&str> = Vec::new();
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
    parts.push(&token);
    Some(parts.join("+"))
}

fn label_of(key: &str) -> String {
    keybindings::parse_shortcut(key).map_or_else(|| key.to_owned(), |s| s.label())
}

impl AppState {
    fn kb_save(&mut self, adding: bool) {
        let draft = if adding {
            self.keybindings_page.add.as_ref()
        } else {
            self.keybindings_page.edit.as_ref()
        };
        let Some(d) = draft else {
            return;
        };
        let Some(mut rule) = d.rule() else {
            return;
        };
        let original = d.original.clone();
        // A project action keeps its shortcut on the action.
        if let Some(id) = keybindings::script_of(&rule.command) {
            let id = id.to_owned();
            self.set_script_shortcut(&id, Some(rule.key));
            if adding {
                self.keybindings_page.add = None;
            } else {
                self.keybindings_page.edit = None;
            }
            return;
        }
        // T3: giving an unassigned binding a key brings back its default `when`.
        if rule.when.as_deref() == Some("false")
            && original.as_ref().is_some_and(|o| o.key != rule.key)
        {
            rule.when = keybindings::defaults()
                .into_iter()
                .find(|r| r.command == rule.command)
                .and_then(|r| r.when);
        }
        self.upsert_keybinding(&rule, original.as_ref(), move |state, saved| match saved {
            Ok(()) => {
                if adding {
                    state.keybindings_page.add = None;
                } else {
                    state.keybindings_page.edit = None;
                }
            }
            Err(e) => state.toast(t!("Unable to save keybinding"), Some(e), true, Cta::None),
        });
    }

    fn kb_menu(&mut self, rule: Rule, picked: Option<&str>) {
        if let Some(id) = keybindings::script_of(&rule.command) {
            if picked == Some("remove") {
                let id = id.to_owned();
                self.set_script_shortcut(&id, None);
            }
            return;
        }
        let failed = |state: &mut AppState, saved: Result<(), String>| {
            if let Err(e) = saved {
                state.toast(t!("Unable to save keybinding"), Some(e), true, Cta::None);
            }
        };
        match picked {
            Some("reset") => {
                if let Some(d) = keybindings::defaults()
                    .into_iter()
                    .find(|d| d.command == rule.command)
                {
                    self.upsert_keybinding(&d, Some(&rule), failed);
                }
            }
            Some("unassign") => {
                let off = Rule {
                    when: Some("false".into()),
                    ..rule.clone()
                };
                self.upsert_keybinding(&off, Some(&rule), failed);
            }
            Some("remove") => self.remove_keybinding(&rule, |state, removed| {
                if let Err(e) = removed {
                    state.toast(t!("Unable to remove keybinding"), Some(e), true, Cta::None);
                }
            }),
            _ => {}
        }
    }

    /// The recorder's keys: Escape alone cancels, a lone modifier waits, anything else is the
    /// shortcut.
    fn kb_record(&mut self, adding: bool, event: &KeyEvent) -> bool {
        let page = &mut self.keybindings_page;
        let Some(d) = (if adding {
            page.add.as_mut()
        } else {
            page.edit.as_mut()
        }) else {
            return false;
        };
        if !d.recording {
            return false;
        }
        let plain = !(event.mods.ctrl || event.mods.cmd || event.mods.alt || event.mods.shift);
        if matches!(event.key, Key::Escape) && plain {
            d.recording = false;
            if adding {
                d.key.clear();
            } else if let Some(o) = &d.original {
                d.key = o.key.clone();
            }
            return true;
        }
        if let Some(k) = recorded(event) {
            d.key = k;
            d.recording = false;
        }
        true
    }
}

fn badge(text_: &str, kit: &Kit) -> El {
    el().px(6.0)
        .py(1.0)
        .radius(kit.radius.sm)
        .fill(kit.c.layer_02)
        .child(text(text_).font(kit.ty.small).color(kit.c.text_muted))
}

/// The key pill, or the recorder while recording.
fn pill(
    d: Option<&Draft>,
    rule: Option<&Rule>,
    unassigned: bool,
    adding: bool,
    kit: &Kit,
    key: String,
) -> El {
    let recording = d.is_some_and(|d| d.recording);
    let shown = d
        .map(|d| d.key.clone())
        .or_else(|| rule.map(|r| r.key.clone()));
    let command = d
        .and_then(|d| d.command.clone())
        .or_else(|| rule.map(|r| r.command.clone()));
    let label = if recording {
        t!("Press shortcut")
    } else if unassigned && d.is_none_or(|d| d.original.as_ref().is_some_and(|o| o.key == d.key)) {
        t!("Unassigned")
    } else {
        shown
            .as_deref()
            .filter(|k| !k.is_empty())
            .map_or(t!("Unassigned"), label_of)
    };
    let name = command
        .as_deref()
        .map_or_else(|| t!("New keybinding"), command_label);
    let rule_c = rule.cloned();
    row()
        .key(key)
        .role("button")
        .label(if recording {
            t!("Keybinding for {command}", command = name)
        } else {
            t!(
                "Edit shortcut for {name}: {label}",
                name = name,
                label = label
            )
        })
        .focusable(true)
        .min_w(120.0)
        .h(tap(28.0))
        .px(10.0)
        .center()
        .radius(kit.radius.md)
        .fill(if recording {
            kit.c.layer_03
        } else {
            kit.c.layer_01
        })
        .border(
            1.0,
            if recording {
                kit.c.border_focus
            } else {
                kit.c.border_base
            },
        )
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| {
            let page = &mut state.keybindings_page;
            let slot = if adding {
                &mut page.add
            } else {
                &mut page.edit
            };
            if !adding && slot.as_ref().and_then(|d| d.original.as_ref()) != rule_c.as_ref() {
                *slot = Some(Draft::of(rule_c.as_ref()));
            }
            if let Some(d) = slot.as_mut() {
                d.recording = true;
            }
        })
        .on_key(move |state: &mut AppState, event, _| state.kb_record(adding, event))
        .child(text(label).font(kit.ty.mono).color(if recording {
            kit.c.text_muted
        } else {
            kit.c.text_base
        }))
}

fn when_field(d: &Draft, adding: bool, kit: &Kit) -> El {
    let input = TextInput::new(&d.when)
        .label(t!("When expression"))
        .placeholder(t!("Always"))
        .width(None);
    let input = if adding {
        input.on_edit(|state: &mut AppState| {
            &mut state
                .keybindings_page
                .add
                .as_mut()
                .expect("the draft shows while it is edited")
                .when
        })
    } else {
        input.on_edit(|state: &mut AppState| {
            &mut state
                .keybindings_page
                .edit
                .as_mut()
                .expect("the draft shows while it is edited")
                .when
        })
    };
    let mut out = col()
        .w_full()
        .gap(4.0)
        .child(input.build(kit).key(if adding {
            "kb-new-when"
        } else {
            "kb-edit-when"
        }));
    let w = d.when.text.trim();
    if !w.is_empty() {
        match keybindings::parse_when(w) {
            None => {
                out = out.child(
                    text(t!("Use variables with !, &&, ||, and parentheses."))
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg),
                )
            }
            Some(ast) => {
                let mut names = Vec::new();
                ast.names(&mut names);
                let known = known_names();
                let unknown: Vec<String> =
                    names.into_iter().filter(|n| !known.contains(n)).collect();
                if !unknown.is_empty() {
                    let said = if unknown.len() == 1 {
                        t!("Unknown condition: {condition}", condition = unknown[0])
                    } else {
                        t!(
                            "Unknown conditions: {conditions}",
                            conditions = unknown.join(", ")
                        )
                    };
                    out = out.child(
                        text(said)
                            .font(kit.ty.small)
                            .color(kit.c.warning.fg)
                            .help(t!("Ochre does not recognize this condition yet. It can still be saved, but it may not match unless the runtime provides it.")),
                    );
                }
            }
        }
    }
    out
}

fn save_button(d: &Draft, adding: bool, kit: &Kit) -> El {
    let ok = d.command.is_some() && !d.key.trim().is_empty() && d.when_valid();
    let mut b = Button::new(t!("Save"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Submit);
    if ok {
        b = b.on_press(move |state: &mut AppState| state.kb_save(adding));
    }
    b.disabled(!ok).build(kit).key(if adding {
        "kb-new-save"
    } else {
        "kb-edit-save"
    })
}

fn binding_row(state: &AppState, all: &[RowData], r: &RowData, index: usize, kit: &Kit) -> El {
    let page = &state.keybindings_page;
    let editing = page
        .edit
        .as_ref()
        .filter(|d| d.original.as_ref() == Some(&r.rule));
    let rule = &r.rule;
    let title = command_label(&rule.command);
    let effective = editing
        .and_then(Draft::rule)
        .unwrap_or_else(|| rule.clone());
    let clash = conflicts(all, &effective);
    let when_text = editing
        .map(|d| d.when.text.trim().to_owned())
        .or_else(|| rule.when.clone())
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| t!("Always"));
    let project = r.source == Source::Project;
    let rule_w = rule.clone();
    let when_button = row()
        .key(format!("kb-when-{index}"))
        .role("button")
        .label(t!("Edit when clause for {title}", title = title))
        .focusable(!project)
        .px(6.0)
        .h(tap(22.0))
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| {
            if project {
                return;
            }
            let page = &mut state.keybindings_page;
            if page.edit.as_ref().and_then(|d| d.original.as_ref()) != Some(&rule_w) {
                page.edit = Some(Draft::of(Some(&rule_w)));
            }
            if let Some(d) = page.edit.as_mut() {
                d.when_open = !d.when_open;
            }
        })
        .child(text(when_text).font(kit.ty.mono).color(kit.c.text_muted));
    let mut left = col().grow(1.0).min_w(0.0).gap(2.0).child(
        row()
            .gap(6.0)
            .center_y()
            .child(
                text(title.clone())
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .help(rule.command.clone())
                    .truncate(),
            )
            .children(match r.source {
                Source::Custom if !r.unassigned => Some(badge(&t!("Custom"), kit)),
                Source::Project => Some(badge(&t!("Project"), kit)),
                _ => None,
            }),
    );
    if r.unassigned && editing.is_none() {
        left = left.child(
            text(jsx!(
                "No keyboard shortcut assigned. Click Unassigned to set one."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        );
    } else {
        left = left.child(
            row()
                .gap(4.0)
                .center_y()
                .child(text(t!("When")).font(kit.ty.small).color(kit.c.text_faint))
                .child(when_button),
        );
    }
    let mut right = row().gap(6.0).center_y();
    if !clash.is_empty() {
        right = right.child(
            el().role("img")
                .label(conflict_text(&clash))
                .help(conflict_text(&clash))
                .child(rune::icon(&icons::ALERT, 14.0).color(kit.c.warning.fg)),
        );
    }
    {
        let default_exists = keybindings::defaults()
            .iter()
            .any(|d| d.command == rule.command);
        let mut menu = rune::PopupMenu::new();
        if r.source == Source::Custom && default_exists {
            menu = menu.item(rune::PopupItem::new("reset", t!("Reset to default")));
        }
        if r.source == Source::Default {
            menu = menu.item(rune::PopupItem::new(
                "unassign",
                t!(
                    "Unassign",
                    context = "verb, removes the key from a keyboard shortcut"
                ),
            ));
        }
        if (r.source == Source::Custom && !r.unassigned) || project {
            menu = menu.item(rune::PopupItem::new("remove", jsx!("Remove")).danger());
        }
        let anchor = format!("kb-menu-{index}");
        let anchor2 = anchor.clone();
        let rule_m = rule.clone();
        right = right.child(
            IconButton::new(&icons::ELLIPSIS)
                .label(t!("Actions for {title}", title = title))
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::Ghost)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    let rule = rule_m.clone();
                    state.show_menu(
                        tx,
                        menu.clone(),
                        anchor2.as_str(),
                        move |state: &mut AppState, picked, _| state.kb_menu(rule.clone(), picked),
                    );
                })
                .build(kit)
                .key(anchor)
                .group_opacity(crate::layout::at_rest(), 1.0),
        );
        right = right.child(pill(
            editing,
            Some(rule),
            r.unassigned,
            false,
            kit,
            format!("kb-pill-{index}"),
        ));
        if let Some(d) = editing.filter(|d| d.changed()) {
            right = right.child(save_button(d, false, kit));
        }
    }
    let mut out = col()
        .key(format!("keybinding-{}-{index}", rule.command))
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .child(row().w_full().gap(12.0).center_y().child(left).child(right));
    if let Some(d) = editing.filter(|d| d.when_open) {
        out = out.child(when_field(d, false, kit));
    }
    out
}

fn add_row(state: &AppState, all: &[RowData], d: &Draft, kit: &Kit) -> El {
    let title = d
        .command
        .as_deref()
        .map_or(t!("New keybinding"), command_label);
    let mut body = col().w_full().px(14.0).py(10.0).gap(8.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(title)
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .grow(1.0),
            )
            .child(
                IconButton::new(&icons::CLOSE)
                    .label(t!("Cancel new keybinding"))
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::Ghost)
                    .on_press(|state: &mut AppState| state.keybindings_page.add = None)
                    .build(kit)
                    .key("kb-new-cancel")
                    .help(t!("Cancel")),
            ),
    );
    if d.command.is_none() {
        let q = ochre_wire::search_fold::fold_search(d.query.text.trim());
        let kb = state.client.keybindings();
        let mut commands = keybindings::commands();
        for r in &kb.rules {
            if !commands.contains(&r.rule.command) {
                commands.push(r.rule.command.clone());
            }
        }
        let matches: Vec<String> = commands
            .into_iter()
            .filter(|c| {
                q.is_empty()
                    || ochre_wire::search_fold::fold_search(c).contains(&q)
                    || ochre_wire::search_fold::fold_search(&command_label(c)).contains(&q)
            })
            .take(8)
            .collect();
        let mut list = col().w_full().gap(2.0);
        if matches.is_empty() {
            list = list.child(
                text(t!("No results found."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        for (i, c) in matches.into_iter().enumerate() {
            // T3's preview labels: multiline sending can use either shortcut.
            let modes: &[bool] = match state.settings.send_shortcut {
                SendShortcut::Enter => &[false],
                SendShortcut::ModEnterMultiline => &[false, true],
                SendShortcut::ModEnter => &[true],
            };
            let mut shortcuts: Vec<String> = Vec::new();
            for r in kb
                .rules
                .iter()
                .filter(|r| r.rule.command == c && r.rule.when.as_deref() != Some("false"))
            {
                for &mode in modes {
                    let label = r.shortcut_in(mode).label();
                    if !shortcuts.contains(&label) {
                        shortcuts.push(label);
                    }
                }
            }
            let pick = c.clone();
            list = list.child(
                row()
                    .key(format!("kb-command-{i}"))
                    .role("option")
                    .label(command_label(&c))
                    .focusable(true)
                    .w_full()
                    .h(tap(28.0))
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .hover(kit.c.hover)
                    .on_press(move |state: &mut AppState| {
                        if let Some(d) = state.keybindings_page.add.as_mut() {
                            d.command = Some(pick.clone());
                        }
                    })
                    .child(
                        text(command_label(&c))
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .grow(1.0),
                    )
                    .child(
                        text(shortcuts.join("  "))
                            .font(kit.ty.mono)
                            .color(kit.c.text_muted),
                    ),
            );
        }
        body = body
            .child(
                TextInput::new(&d.query)
                    .label(t!("Command"))
                    .placeholder(t!("Search"))
                    .width(None)
                    .on_edit(|state: &mut AppState| {
                        &mut state
                            .keybindings_page
                            .add
                            .as_mut()
                            .expect("the new row shows while it is open")
                            .query
                    })
                    .build(kit)
                    .key("kb-new-command"),
            )
            .child(list);
    } else {
        let mut line = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(jsx!("Shortcut"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            )
            .child(pill(Some(d), None, false, true, kit, "kb-new-pill".into()))
            .child(el().grow(1.0));
        if let Some(r) = d.rule() {
            let clash = conflicts(all, &r);
            if !clash.is_empty() && !r.key.is_empty() {
                line = line.child(
                    el().role("img")
                        .label(conflict_text(&clash))
                        .help(conflict_text(&clash))
                        .child(rune::icon(&icons::ALERT, 14.0).color(kit.c.warning.fg)),
                );
            }
        }
        line = line.child(save_button(d, true, kit));
        body = body.child(line).child(
            row()
                .w_full()
                .gap(8.0)
                .child(text(t!("When")).font(kit.ty.small).color(kit.c.text_muted))
                .child(when_field(d, true, kit).grow(1.0)),
        );
    }
    body
}

impl AppState {
    pub(crate) fn open_keybindings_file(&mut self, path: &std::path::Path, tx: &mut Tx) {
        let url = crate::chat_links::file_url(path);
        if let Err(e) = self.try_host_url(&url, tx) {
            self.toast(
                t!("Unable to open keybindings file"),
                Some(if e.is_empty() {
                    t!("The keybindings file was not opened.")
                } else {
                    e
                }),
                true,
                Cta::None,
            );
        }
    }

    /// T3's `KeybindingsUpdateToast`: a warning when the file holds rules that cannot be used,
    /// once for each distinct problem.
    /// T3's "Could not read settings" gate, as a toast: Ochre starts on defaults and says
    /// where the unreadable file went.
    pub(crate) fn warn_settings_recovered(&mut self) {
        let Some(path) = self.client.host_info().settings_recovered else {
            return;
        };
        let moved = t!(
            "The file was moved to {path}; Ochre started with default settings.",
            path = path.as_str()
        );
        self.toast_with(
            t!("Could not read settings"),
            Some(format!(
                "{}\n{moved}",
                t!("Your saved settings could not be loaded.")
            )),
            true,
            // Another machine's file is not here to be shown.
            if self.platform.paired() {
                Vec::new()
            } else {
                let path = std::path::PathBuf::from(&path);
                vec![(
                    crate::browser_capture::reveal_label(),
                    crate::fanout::ToastAction::RevealSettings(path),
                )]
            },
        );
    }

    pub(crate) fn keybindings_warning_tick(&mut self) {
        // Another machine's file is not in force here ([`AppState::keys_in_force`]).
        if self.platform.paired() {
            return;
        }
        let kb = self.client.keybindings();
        let signature = kb
            .issues
            .iter()
            .map(|i| format!("{:?}:{}", i.index, i.message))
            .collect::<Vec<_>>()
            .join("\n");
        if signature == self.extra.keybindings_warned {
            return;
        }
        self.extra.keybindings_warned = signature;
        let Some(first) = kb.issues.first() else {
            return;
        };
        let message = match first.index {
            Some(n) => t!(
                "keybindings.json, rule {n}: {message}",
                n = n + 1,
                message = first.message
            ),
            None => t!("keybindings.json: {message}", message = first.message),
        };
        self.toast_with(
            t!("Invalid keybindings configuration"),
            Some(message),
            false,
            vec![(
                t!("Open keybindings.json"),
                crate::fanout::ToastAction::OpenKeybindingsFile,
            )],
        );
    }
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let page = &state.keybindings_page;
    let kb = state.client.keybindings();
    let path = kb.path.clone();
    let toolbar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&page.search)
                .label(t!("Search keybindings"))
                .placeholder(t!("Search keybindings"))
                .width(None)
                .small()
                .search(14.0)
                .on_edit(|state: &mut AppState| &mut state.keybindings_page.search)
                .build(kit)
                .key("kb-search")
                .grow(1.0),
        )
        .child({
            let mut b = Button::new(jsx!("Add keybinding"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .icon(&icons::PLUS);
            if page.add.is_none() {
                b = b.on_press(|state: &mut AppState| {
                    state.keybindings_page.add = Some(Draft::of(None));
                });
            }
            b.disabled(page.add.is_some()).build(kit).key("kb-add")
        })
        .child(
            IconButton::new(&icons::FILE)
                .label(t!("Open keybindings.json"))
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::Ghost)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_keybindings_file(&path, tx);
                })
                .build(kit)
                .key("kb-open-file")
                .help(t!("Open keybindings.json")),
        );
    let mut out = col().w_full().gap(16.0).child(toolbar);
    if !kb.issues.is_empty() {
        let mut issues = col()
            .w_full()
            .gap(4.0)
            .padding(10.0)
            .radius(kit.radius.lg)
            .fill(kit.c.warning.bg);
        for i in &kb.issues {
            let said = match i.index {
                Some(n) => t!(
                    "keybindings.json, rule {n}: {message}",
                    n = n + 1,
                    message = i.message
                ),
                None => t!("keybindings.json: {message}", message = i.message),
            };
            issues = issues.child(text(said).font(kit.ty.small).color(kit.c.warning.fg).wrap());
        }
        out = out.child(issues);
    }
    let all = rows(state);
    if let Some(d) = &page.add {
        out = out.child(
            col()
                .key("kb-new")
                .w_full()
                .radius(kit.radius.xl)
                .border(1.0, kit.c.border_focus)
                .fill(kit.c.layer_01)
                .child(add_row(state, &all, d, kit)),
        );
    }
    let q = ochre_wire::search_fold::fold_search(page.search.text.trim());
    let shown: Vec<(usize, &RowData)> = all
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            if q.is_empty() {
                return true;
            }
            let badge = match r.source {
                Source::Custom => "custom",
                Source::Project => "project",
                Source::Default => "",
            };
            [
                ochre_wire::search_fold::fold_search(&r.rule.command),
                ochre_wire::search_fold::fold_search(&command_label(&r.rule.command)),
                ochre_wire::search_fold::fold_search(&r.rule.key),
                ochre_wire::search_fold::fold_search(&label_of(&r.rule.key)),
                ochre_wire::search_fold::fold_search(r.rule.when.as_deref().unwrap_or_default()),
                badge.to_owned(),
            ]
            .iter()
            .any(|s| s.contains(&q))
        })
        .collect();
    if shown.is_empty() {
        return out.child(
            text(jsx!("No keybindings match your search."))
                .font(kit.ty.ui)
                .color(kit.c.text_muted),
        );
    }
    let order = |c: &str| {
        USAGE_ORDER
            .iter()
            .position(|u| *u == c)
            .unwrap_or(usize::MAX)
    };
    for g in GROUPS.iter().map(|g| g.0).chain([OTHER_GROUP]) {
        let mut items: Vec<&(usize, &RowData)> = shown
            .iter()
            .filter(|(_, r)| group_of(&r.rule.command) == g)
            .collect();
        if items.is_empty() {
            continue;
        }
        items.sort_by(|a, b| {
            (order(&a.1.rule.command), &a.1.rule.command, &a.1.rule.key).cmp(&(
                order(&b.1.rule.command),
                &b.1.rule.command,
                &b.1.rule.key,
            ))
        });
        let mut card = col()
            .w_full()
            .radius(kit.radius.xl)
            .border(1.0, kit.c.border_base)
            .fill(kit.c.layer_01.alpha(0.6));
        for (n, (i, r)) in items.iter().enumerate() {
            if n > 0 {
                card = card.child(el().w_full().h(1.0).fill(kit.c.border_muted));
            }
            card = card.child(binding_row(state, &all, r, *i, kit));
        }
        out = out.child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    text(g.text())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_muted)
                        .px(4.0),
                )
                .child(card),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_t3() {
        assert_eq!(
            command_label("rightPanel.toggleMaximized"),
            "Right Panel: Toggle Maximized"
        );
        assert_eq!(command_label("thread.jump.3"), "Thread: Jump: 3");
        assert_eq!(
            command_label("script.dev-server.run"),
            "Run Script: Dev Server"
        );
        assert_eq!(command_label("usage.period.week"), "Usage: Period: 7 days");
        assert_eq!(group_of("composer.stash").text(), "Composer");
        assert_eq!(group_of("usage.cost").text(), "Other");
        let a = Rule {
            key: "mod+k".into(),
            command: "a.b".into(),
            when: None,
        };
        let b = Rule {
            key: "ctrl+k".into(),
            command: "c.d".into(),
            when: Some("x".into()),
        };
        assert_eq!(conflict_key(&a), conflict_key(&b));
        assert!(overlaps(&a, &b));
        let off = Rule {
            when: Some("false".into()),
            ..b
        };
        assert!(!overlaps(&a, &off));
    }
}
