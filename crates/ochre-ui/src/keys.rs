//! T3's shortcut dispatch (`apps/web/src/keybindings.ts`, `shortcuts/dispatcher.ts`): a key press
//! is matched against the bindings in force (the defaults merged with `keybindings.json`), the
//! last rule whose `when` holds wins, and its command runs here.

use ochre_wire::keybindings::Resolved;
use rune::PhysicalKeyCode;
use rune::{Key, KeyEvent, Tx};

use crate::app::AppState;

/// T3's `US_SHIFTED_TO_UNSHIFTED_KEYS`: with Shift held a key reports its shifted glyph.
fn unshifted(c: char) -> char {
    match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '~' => '`',
        '_' => '-',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        c => c,
    }
}

/// T3's `surfaceShortcutKey`, for the single letters a page or panel takes: what was typed, in
/// lower case, except that a letter of a layout without Latin ones (Cyrillic, Greek, Hebrew) is
/// read by where its key sits.
pub(crate) fn surface_letter(typed: &str, physical: Option<PhysicalKeyCode>) -> String {
    let latin = |c: char| {
        c.is_ascii()
            || matches!(c, '\u{aa}'..='\u{24f}' | '\u{1e00}'..='\u{1eff}' | '\u{ff00}'..='\u{ff5a}')
    };
    let foreign = !typed.is_empty() && typed.chars().all(|c| c.is_alphabetic() && !latin(c));
    physical
        .filter(|_| foreign)
        .and_then(letter_of)
        .map_or_else(|| typed.to_lowercase(), |c| c.to_string())
}

fn letter_of(key: PhysicalKeyCode) -> Option<char> {
    use PhysicalKeyCode as K;
    let letters = [
        K::KeyA,
        K::KeyB,
        K::KeyC,
        K::KeyD,
        K::KeyE,
        K::KeyF,
        K::KeyG,
        K::KeyH,
        K::KeyI,
        K::KeyJ,
        K::KeyK,
        K::KeyL,
        K::KeyM,
        K::KeyN,
        K::KeyO,
        K::KeyP,
        K::KeyQ,
        K::KeyR,
        K::KeyS,
        K::KeyT,
        K::KeyU,
        K::KeyV,
        K::KeyW,
        K::KeyX,
        K::KeyY,
        K::KeyZ,
    ];
    let at = letters.iter().position(|k| *k == key)?;
    Some(char::from(b'a' + at as u8))
}

/// The keys a press may stand for (T3's `resolveEventKeys`): the key itself, and with Shift its
/// unshifted glyph (`+` stays `+` so `mod++` matches).
pub(crate) fn event_keys(event: &KeyEvent) -> Vec<String> {
    let one = match &event.key {
        Key::Text(t) if t == " " => " ".to_owned(),
        Key::Text(t) => t.to_lowercase(),
        Key::Command(c) => c.to_lowercase().to_string(),
        Key::Enter => "enter".into(),
        Key::Tab => "tab".into(),
        Key::Escape => "escape".into(),
        Key::Backspace => "backspace".into(),
        Key::Delete => "delete".into(),
        Key::Up => "arrowup".into(),
        Key::Down => "arrowdown".into(),
        Key::Left => "arrowleft".into(),
        Key::Right => "arrowright".into(),
        Key::Home => "home".into(),
        Key::End => "end".into(),
        Key::PageUp => "pageup".into(),
        Key::PageDown => "pagedown".into(),
        Key::Insert => "insert".into(),
        Key::Function(n) => format!("f{n}"),
        _ => return vec![],
    };
    let mut out = vec![one.clone()];
    let mut chars = one.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let u = unshifted(c).to_string();
        if u != one {
            out.push(u);
        }
    }
    out
}

/// The command a press runs, under `context`.
pub(crate) fn command_for(
    rules: &[Resolved],
    event: &KeyEvent,
    context: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let m = event.mods;
    let mods = (m.ctrl || m.cmd, m.logo, m.alt, m.shift);
    event_keys(event).iter().find_map(|k| {
        ochre_wire::keybindings::resolve(rules, k, mods, context).map(|r| r.rule.command.clone())
    })
}

/// The commands the composer runs itself, with the composer's own keys.
pub(crate) const COMPOSER_COMMANDS: [&str; 6] = [
    "thread.editQueuedMessage",
    "thread.steerQueuedMessage",
    "composer.sendAlternate",
    "composer.sendBackground",
    "composer.sendAndNewThread",
    "composer.sendAndNextThread",
];

impl AppState {
    /// T3's shortcut context: the `when` keys true right now.
    pub(crate) fn key_context(&self, tx: &Tx) -> impl Fn(&str) -> bool + use<> {
        self.key_context_for(tx.focused().map(str::to_owned).unwrap_or_default())
    }

    /// The context with `focused` as the focused element's key.
    fn key_context_for(&self, focused: String) -> impl Fn(&str) -> bool + use<> {
        let terminal = focused.ends_with("terminal-input");
        let composer = focused.ends_with("composer");
        let editable =
            composer || focused.ends_with("input") || focused.ends_with("search") || terminal;
        let usage = self.usage_page.open
            && !editable
            && self.usage_page.model.is_none()
            && self.usage_page.prices.is_none();
        let set: Vec<&'static str> = [
            ("terminalFocus", terminal),
            ("terminalOpen", self.terminal_open),
            ("rightPanelOpen", self.right_panel_open()),
            ("editableFocus", editable),
            ("modelPickerOpen", self.cs().picker.open),
            ("composerFocus", composer),
            (
                "composerRequiresModifier",
                self.settings
                    .send_shortcut
                    .requires_modifier(&self.cs().edit.text),
            ),
            (
                "draftThreadRoute",
                self.thread.is_none() && self.draft_project.is_some(),
            ),
            ("turnRunning", self.is_running()),
            (
                "composerEmpty",
                self.cs().nothing_unsent() && !self.question_open() && !self.voice.active(),
            ),
            ("usagePageOpen", usage),
            ("previewOpen", self.preview_open_context()),
            ("previewFocus", self.preview_focus_context(&focused)),
            ("isDesktop", true),
        ]
        .into_iter()
        .filter_map(|(k, on)| on.then_some(k))
        .collect();
        move |name: &str| set.contains(&name)
    }

    /// The key rules of this window: this computer's, never a paired machine's, which could put
    /// what it likes on Enter.
    pub(crate) fn keys_in_force(&self) -> std::sync::Arc<ochre_wire::keybindings::Keybindings> {
        use std::sync::{Arc, OnceLock};
        static DEFAULTS: OnceLock<Arc<ochre_wire::keybindings::Keybindings>> = OnceLock::new();
        if !self.own_look() {
            let defaults =
                || Arc::new(ochre_wire::keybindings::Keybindings::default().with_rules());
            return DEFAULTS.get_or_init(defaults).clone();
        }
        self.client.keybindings()
    }

    /// The command bound to this press right now, if any.
    pub(crate) fn bound_command(&self, event: &KeyEvent, tx: &Tx) -> Option<String> {
        let kb = self.keys_in_force();
        let ctx = self.key_context(tx);
        let command = command_for(&kb.rules, event, &ctx);
        if command.as_deref() == Some("composer.dictation") {
            self.voice_note_key(event);
        }
        command
    }

    /// The command bound to this press from the composer's own key handler, where the composer
    /// has focus whatever key its field reports.
    pub(crate) fn bound_command_in_composer(&self, event: &KeyEvent, _tx: &Tx) -> Option<String> {
        let kb = self.keys_in_force();
        let ctx = self.key_context_for(self.ckey("composer"));
        command_for(&kb.rules, event, &ctx)
    }

    /// The label of a command's shortcut in force (T3's `shortcutLabelForCommand`): the last
    /// rule that applies outside the terminal, else any rule not turned off.
    pub(crate) fn shortcut_label(&self, command: &str) -> Option<String> {
        self.shortcut_of(command).map(|s| s.label())
    }

    /// The shortcut of a command as a menu item hint (T3's thread menu shows its keys for the
    /// open thread).
    pub(crate) fn shortcut_hint(&self, command: &str) -> Option<rune::Shortcut> {
        self.shortcut_of(command)?.encode().parse().ok()
    }

    pub(crate) fn shortcut_of(&self, command: &str) -> Option<ochre_wire::keybindings::Shortcut> {
        let kb = self.keys_in_force();
        let mine =
            |r: &&Resolved| r.rule.command == command && r.rule.when.as_deref() != Some("false");
        let plain = |n: &str| n == "isDesktop";
        kb.rules
            .iter()
            .rev()
            .filter(mine)
            .find(|r| r.when.as_ref().is_none_or(|w| w.eval(&plain)))
            .or_else(|| kb.rules.iter().rev().find(mine))
            .map(|r| {
                r.shortcut_in(
                    self.settings
                        .send_shortcut
                        .requires_modifier(&self.cs().edit.text),
                )
            })
    }

    /// Runs a command; `false` when Ochre has nothing for it here (the key then goes on).
    pub(crate) fn run_command(&mut self, command: &str, tx: &mut Tx) -> bool {
        use crate::terminals::Split;
        let in_thread = self.selected.is_some() || self.draft_project.is_some();
        if let Some(n) = command
            .strip_prefix("thread.jump.")
            .and_then(|n| n.parse::<usize>().ok())
        {
            if let Some((place, id)) = self.sidebar_thread_order().get(n - 1).cloned() {
                self.open_on(&place, id, tx);
            }
            return true;
        }
        if let Some(n) = command
            .strip_prefix("modelPicker.jump.")
            .and_then(|n| n.parse::<usize>().ok())
        {
            if let Some((kind, slug)) = crate::model_picker::numbered_model(self, n) {
                self.pick_catalog_model(kind, slug);
            }
            return true;
        }
        if let Some(id) = ochre_wire::keybindings::script_of(command) {
            if self.selected.is_none() {
                return false;
            }
            let id = id.to_owned();
            self.run_script(&id, tx);
            return true;
        }
        match command {
            // A compact window's sidebar is its home screen.
            "sidebar.toggle" if self.compact() => {
                self.open_page(None, tx);
                if self.chat_open() {
                    self.show_list(tx);
                }
            }
            "sidebar.toggle" => self.sidebar_hidden = !self.sidebar_hidden,
            "composer.dictation" => return self.voice_shortcut(tx),
            "workspace.focusNext" => self.cycle_focus(false, tx),
            "workspace.focusPrevious" => self.cycle_focus(true, tx),
            "navigation.back" => self.go_back(tx),
            "navigation.forward" => self.go_forward(tx),
            "terminal.toggle" => self.toggle_terminal(tx),
            "terminal.split" => self.split_terminal(Split::Horizontal, tx),
            "terminal.splitVertical" => self.split_terminal(Split::Vertical, tx),
            "terminal.new" => self.new_terminal(tx),
            "terminal.close" => {
                if let Some(active) = self.active_terminal_id() {
                    self.request_close_terminal(&active, tx);
                }
            }
            "terminal.previous" => self.cycle_terminal(false, tx),
            "terminal.next" => self.cycle_terminal(true, tx),
            "editor.openFavorite" => return self.open_favorite_editor(),
            "rightPanel.toggle" => self.toggle_right_panel(),
            "rightPanel.toggleMaximized" => self.toggle_right_panel_maximized(),
            "threadPanel.toggle" => self.toggle_thread_details(),
            "rightPanel.new" => {
                if !self.right_panel_open() {
                    return false;
                }
                self.surfaces_open = true;
            }
            "rightPanel.close" => {
                if !self.right_panel_open() {
                    return false;
                }
                let active = self.files.active;
                self.close_tab(active);
            }
            "view.reopenClosed" => self.reopen_closed_tab(tx),
            "diff.toggle" => self.toggle_diff_panel(tx),
            "preview.toggle" => return self.toggle_browser(tx),
            "preview.refresh" => return self.refresh_browser(),
            "preview.focusUrl" => return self.focus_browser_url(tx),
            "preview.zoomIn" => return self.zoom_browser(crate::browser_tools::ZoomChange::In),
            "preview.zoomOut" => return self.zoom_browser(crate::browser_tools::ZoomChange::Out),
            "preview.resetZoom" => {
                return self.zoom_browser(crate::browser_tools::ZoomChange::Reset);
            }
            "preview.find" => return self.find_in_browser(tx),
            "commandPalette.toggle" => self.toggle_palette(tx),
            "filePicker.toggle" => {
                if self.palette_open
                    && self.palette_view.last() == Some(&crate::palette::View::Files)
                {
                    self.palette_open = false;
                } else if self.workspace_root().is_some() {
                    self.open_palette_view(crate::palette::View::Files, tx);
                }
            }
            "projectSearch.toggle" => self.toggle_project_search(tx),
            "usage.open" => self.toggle_usage(),
            "theme.select" => self.open_palette_view(crate::palette::View::Themes, tx),
            "appearance.cycle" => self.cycle_appearance(),
            "themeEditor.toggle" => self.toggle_theme_editor(),
            "composer.stash" => self.stash_key(),
            "thread.steerQueuedMessage" => self.steer_next_queued(),
            "thread.editQueuedMessage" => {
                // T3: with the caret at the very start of the prompt.
                if self.cs().edit.anchor != 0 || self.cs().edit.focus != 0 {
                    return false;
                }
                let Some((turn_id, text, _)) = self.queued().last().cloned() else {
                    return false;
                };
                self.edit_queued(turn_id, text, tx);
            }
            "composer.sendAlternate" => self.send_composer_as(true),
            "composer.sendBackground" | "composer.sendAndNewThread" => self.send_and_new_thread(tx),
            "composer.sendAndNextThread" => self.send_and_next_thread(tx),
            "chat.new" => self.start_new_thread(tx),
            "chat.newWithoutProject" => {
                if !self.scratch.available {
                    return false;
                }
                self.close_palette(tx);
                self.start_scratch_thread();
            }
            "chat.newLocal" => {
                self.start_new_thread(tx);
                self.draft_worktree = false;
            }
            "chat.find" => {
                if self.thread.is_none() {
                    return false;
                }
                self.open_find(tx);
            }
            "modelPicker.toggle" | "composer.mode" | "composer.effort" => {
                if in_thread {
                    self.cs_mut().picker.open =
                        !self.cs().picker.open || command != "modelPicker.toggle";
                }
            }
            "composer.increaseEffort" => return self.step_reasoning(1),
            "composer.decreaseEffort" => return self.step_reasoning(-1),
            "modelPicker.previousProvider" | "modelPicker.nextProvider" => {
                let step = if command.ends_with("previousProvider") {
                    -1
                } else {
                    1
                };
                if let Some((kind, instance)) = crate::model_picker::adjacent_provider(self, step) {
                    self.show_picker_tab(kind, instance);
                    self.cs_mut().picker.query = Default::default();
                }
            }
            "composer.workspace" => {
                if self.draft_project.is_none()
                    || self.thread.is_some()
                    || self.multi_models().is_some()
                {
                    return false;
                }
                self.workspace_menu_open = !self.workspace_menu_open;
                self.branch_picker = None;
            }
            "composer.host" => return self.choose_machine(tx),
            "composer.branch" => {
                if !in_thread {
                    return false;
                }
                self.open_branch_picker_from_key(tx);
            }
            "composer.previousWorktree" => {
                if self.thread.is_some() {
                    return false;
                }
                self.use_previous_worktree();
            }
            "pullRequest.copyNumber" => return self.copy_pr_number(tx),
            "thread.previous" => self.step_thread(-1, tx),
            "thread.next" => self.step_thread(1, tx),
            "thread.copyReference" => self.copy_thread_reference(tx),
            "thread.settle" | "thread.pin" => {
                if let Some(summary) = self.thread.as_ref().map(|t| &t.summary) {
                    let shelf = &summary.thread.shelf;
                    let action = match command {
                        "thread.pin" if shelf.pin.is_some() => {
                            ochre_wire::threads::ShelfAction::Unpin
                        }
                        "thread.pin" => ochre_wire::threads::ShelfAction::Pin,
                        _ if shelf.settled_at.is_some() => {
                            ochre_wire::threads::ShelfAction::Unsettle
                        }
                        _ => ochre_wire::threads::ShelfAction::Settle,
                    };
                    self.shelve(summary.thread.id.clone(), action);
                }
            }
            "thread.stop" => {
                // Escape belongs to an open palette, picker, popover or find bar first.
                if !self.is_running()
                    || self.is_stopping()
                    || self.palette_open
                    || self.cs().picker.open
                    || self.details_popover
                    || self.find.is_some()
                {
                    return false;
                }
                self.stop_key(tx);
            }
            "thread.previousTurn" | "thread.nextTurn" => {
                return self.step_turn(command == "thread.nextTurn", tx);
            }
            "thread.toggleRead" => return self.toggle_selected_read(),
            "chat.citeSelection" => return self.cite_selection_key(tx),
            "thread.recent.next" | "thread.recent.previous" => {
                return self.recent_tab(command == "thread.recent.previous", tx);
            }
            "thread.regenerateTitle" => {
                let Some(id) = self.selected.clone() else {
                    return false;
                };
                self.regenerate_titles(vec![id]);
            }
            "thread.undo" => {
                if self.undo_shown().is_none() {
                    return false;
                }
                self.undo_last();
            }
            "usage.cost" => self.set_usage_metric(crate::usage_page::Metric::Cost),
            "usage.tokens" => self.set_usage_metric(crate::usage_page::Metric::Tokens),
            "usage.limits" => self.set_usage_metric(crate::usage_page::Metric::Limits),
            "usage.period.day"
            | "usage.period.week"
            | "usage.period.month"
            | "usage.period.quarter" => {
                if self.usage_metric() == crate::usage_page::Metric::Limits {
                    return false;
                }
                let n = ["day", "week", "month", "quarter"]
                    .iter()
                    .position(|p| command.ends_with(p))
                    .unwrap_or(0);
                self.set_usage_days(crate::usage_page::PERIODS[n].0);
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_letter_of_a_layout_without_latin_is_read_by_its_key() {
        use super::surface_letter;
        use rune::PhysicalKeyCode::{KeyC, KeyJ};
        assert_eq!(surface_letter("\u{43e}", Some(KeyJ)), "j");
        assert_eq!(surface_letter("\u{41e}", Some(KeyJ)), "j");
        // Latin layouts keep what they type, and so do digits and signs.
        assert_eq!(surface_letter("J", Some(KeyC)), "j");
        assert_eq!(surface_letter("\u{e9}", Some(KeyC)), "\u{e9}");
        assert_eq!(surface_letter("/", Some(KeyC)), "/");
        assert_eq!(surface_letter("\u{43e}", None), "\u{43e}");
    }
}
