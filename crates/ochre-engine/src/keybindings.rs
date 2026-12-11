//! T3's keybindings (`packages/shared/src/keybindings.ts`, `packages/contracts/src/keybindings.ts`):
//! the default rules, key strings, `when` expressions, and the user's rules from
//! `<home>/keybindings.json`, which replace every default rule of the commands they name.

use serde::{Deserialize, Serialize};

pub const MAX_KEYBINDINGS: usize = 256;
const MAX_WHEN_DEPTH: usize = 64;
const MAX_KEY_LEN: usize = 64;
const MAX_WHEN_LEN: usize = 256;

/// One rule: a key string, the command it runs, and when it applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub key: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

fn rule(key: &str, command: &str, when: Option<&str>) -> Rule {
    Rule {
        key: key.into(),
        command: command.into(),
        when: when.map(Into::into),
    }
}

/// T3's `DEFAULT_KEYBINDINGS`, in order.
pub fn defaults() -> Vec<Rule> {
    let t = Some("!terminalFocus");
    let tf = Some("terminalFocus");
    let pf = Some("previewFocus");
    let cf = Some("composerFocus");
    let u = Some("usagePageOpen");
    let mut out = vec![
        rule("mod+b", "sidebar.toggle", None),
        rule("f6", "workspace.focusNext", None),
        rule("shift+f6", "workspace.focusPrevious", None),
        rule("mod+f6", "workspace.focusNext", None),
        rule("mod+shift+f6", "workspace.focusPrevious", None),
        rule("mod+[", "navigation.back", t),
        rule("mod+]", "navigation.forward", t),
        rule("mod+j", "terminal.toggle", None),
        rule("mod+alt+b", "rightPanel.toggle", None),
        rule("mod+alt+e", "rightPanel.toggleMaximized", None),
        rule("mod+shift+b", "threadPanel.toggle", t),
        rule(
            "mod+t",
            "rightPanel.new",
            Some("rightPanelOpen && !terminalFocus"),
        ),
        rule("mod+d", "terminal.split", tf),
        rule("mod+shift+d", "terminal.splitVertical", tf),
        rule("mod+shift+d", "composer.dictation", t),
        rule("mod+n", "terminal.new", tf),
        rule("mod+w", "terminal.close", tf),
        rule(
            "ctrl+alt+[",
            "terminal.previous",
            Some("terminalFocus && !isMac"),
        ),
        rule(
            "ctrl+alt+]",
            "terminal.next",
            Some("terminalFocus && !isMac"),
        ),
        rule("mod+w", "rightPanel.close", t),
        rule("mod+shift+t", "view.reopenClosed", None),
        rule("mod+d", "diff.toggle", t),
        rule("mod+shift+j", "preview.toggle", None),
        rule("mod+r", "preview.refresh", pf),
        rule("mod+l", "preview.focusUrl", pf),
        rule("mod+=", "preview.zoomIn", pf),
        rule("mod++", "preview.zoomIn", pf),
        rule("mod+-", "preview.zoomOut", pf),
        rule("mod+0", "preview.resetZoom", pf),
        rule("mod+f", "preview.find", pf),
        rule("mod+k", "commandPalette.toggle", t),
        rule("mod+p", "filePicker.toggle", t),
        rule("mod+shift+f", "projectSearch.toggle", t),
        rule("mod+u", "usage.open", t),
        rule("mod+alt+a", "theme.select", t),
        rule("mod+alt+shift+a", "appearance.cycle", t),
        rule("mod+alt+shift+t", "themeEditor.toggle", None),
        rule("mod+s", "composer.stash", t),
        rule("mod+shift+enter", "thread.steerQueuedMessage", t),
        rule("alt+arrowup", "thread.editQueuedMessage", cf),
        rule(
            "mod+enter",
            "composer.sendAlternate",
            Some("composerFocus && turnRunning"),
        ),
        rule(
            "mod+enter",
            "composer.sendBackground",
            Some("composerFocus && draftThreadRoute"),
        ),
        rule(
            "mod+alt+enter",
            "composer.sendBackground",
            Some("composerFocus && draftThreadRoute"),
        ),
        rule(
            "mod+alt+enter",
            "composer.sendAndNewThread",
            Some("composerFocus && !draftThreadRoute"),
        ),
        rule("mod+n", "chat.new", t),
        rule("mod+shift+o", "chat.new", t),
        rule("mod+shift+n", "chat.newLocal", t),
        rule("mod+alt+n", "chat.newWithoutProject", t),
        rule(
            "mod+f",
            "chat.find",
            Some("!terminalFocus && !previewFocus"),
        ),
        rule("mod+shift+m", "modelPicker.toggle", t),
        rule("mod+shift+h", "composer.host", t),
        rule("mod+shift+e", "composer.effort", t),
        rule("mod+shift+a", "composer.mode", t),
        rule("mod+shift+x", "composer.workspace", t),
        rule("mod+shift+g", "composer.branch", t),
        rule("mod+shift+l", "composer.previousWorktree", t),
        rule("mod+shift+k", "pullRequest.copyNumber", t),
        rule(
            "mod+shift+arrowup",
            "modelPicker.previousProvider",
            Some("modelPickerOpen"),
        ),
        rule(
            "mod+shift+arrowdown",
            "modelPicker.nextProvider",
            Some("modelPickerOpen"),
        ),
        rule("mod+o", "editor.openFavorite", None),
        rule("mod+shift+[", "thread.previous", None),
        rule("mod+shift+]", "thread.next", None),
        rule(
            "cmd+shift+[",
            "terminal.previous",
            Some("terminalFocus && isMac"),
        ),
        rule(
            "cmd+shift+]",
            "terminal.next",
            Some("terminalFocus && isMac"),
        ),
        rule("mod+shift+c", "thread.copyReference", t),
        rule("mod+shift+s", "thread.settle", t),
        rule("mod+shift+p", "thread.pin", t),
        rule(
            "mod+z",
            "thread.undo",
            Some("!terminalFocus && !editableFocus"),
        ),
    ];
    for n in 1..=9 {
        out.push(Rule {
            key: format!("mod+{n}"),
            command: format!("thread.jump.{n}"),
            when: Some("!modelPickerOpen && isDesktop".into()),
        });
    }
    for n in 1..=9 {
        out.push(Rule {
            key: format!("mod+{n}"),
            command: format!("modelPicker.jump.{n}"),
            when: Some("modelPickerOpen && isDesktop".into()),
        });
    }
    out.extend([
        rule("c", "usage.cost", u),
        rule("t", "usage.tokens", u),
        rule("l", "usage.limits", u),
        rule("mod+shift+1", "usage.period.day", u),
        rule("mod+shift+2", "usage.period.week", u),
        rule("mod+shift+3", "usage.period.month", u),
        rule("mod+shift+4", "usage.period.quarter", u),
    ]);
    out
}

/// Every command a rule may name (T3's `STATIC_KEYBINDING_COMMANDS`), besides `script.<id>.run`.
pub fn commands() -> Vec<String> {
    let mut out: Vec<String> = [
        "workspace.focusNext",
        "workspace.focusPrevious",
        "sidebar.toggle",
        "navigation.back",
        "navigation.forward",
        "terminal.toggle",
        "terminal.split",
        "terminal.splitVertical",
        "terminal.new",
        "terminal.close",
        "terminal.previous",
        "terminal.next",
        "rightPanel.toggle",
        "rightPanel.new",
        "threadPanel.toggle",
        "rightPanel.toggleMaximized",
        "rightPanel.close",
        "view.reopenClosed",
        "pullRequest.copyNumber",
        "diff.toggle",
        "preview.toggle",
        "preview.refresh",
        "preview.focusUrl",
        "preview.zoomIn",
        "preview.zoomOut",
        "preview.resetZoom",
        "preview.find",
        "commandPalette.toggle",
        "filePicker.toggle",
        "projectSearch.toggle",
        "usage.open",
        "theme.select",
        "appearance.cycle",
        "themeEditor.toggle",
        "composer.stash",
        "composer.sendAlternate",
        "composer.sendBackground",
        "composer.sendAndNewThread",
        "composer.dictation",
        "composer.host",
        "composer.cycleHost",
        "composer.effort",
        "composer.increaseEffort",
        "composer.decreaseEffort",
        "composer.mode",
        "composer.workspace",
        "composer.previousWorktree",
        "composer.branch",
        "chat.new",
        "chat.newLocal",
        "chat.newWithoutProject",
        "chat.find",
        "editor.openFavorite",
        "usage.cost",
        "usage.tokens",
        "usage.limits",
        "usage.period.day",
        "usage.period.week",
        "usage.period.month",
        "usage.period.quarter",
        "modelPicker.toggle",
        "modelPicker.previousProvider",
        "modelPicker.nextProvider",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    out.extend((1..=9).map(|n| format!("modelPicker.jump.{n}")));
    out.extend(
        [
            "thread.stop",
            "thread.steerQueuedMessage",
            "thread.editQueuedMessage",
            "thread.previous",
            "thread.next",
            "thread.copyReference",
            "thread.settle",
            "thread.pin",
            "thread.regenerateTitle",
            "thread.undo",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    out.extend((1..=9).map(|n| format!("thread.jump.{n}")));
    out
}

/// A `script.<id>.run` command's script id.
pub fn script_of(command: &str) -> Option<&str> {
    let id = command.strip_prefix("script.")?.strip_suffix(".run")?;
    let ok = !id.is_empty()
        && id.len() <= 24
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    ok.then_some(id)
}

pub fn is_command(command: &str) -> bool {
    script_of(command).is_some() || commands().iter().any(|c| c == command)
}

// ---- key strings --------------------------------------------------------------------------

/// T3's `KeybindingShortcut`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shortcut {
    /// The key, lowercased; `space` is " " and `esc` is "escape".
    pub key: String,
    pub meta: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Cmd on macOS, Ctrl elsewhere.
    pub r#mod: bool,
}

/// T3's `parseKeybindingShortcut`.
pub fn parse_shortcut(value: &str) -> Option<Shortcut> {
    let lower = value.to_lowercase();
    let mut tokens: Vec<&str> = lower.split('+').map(str::trim).collect();
    let mut trailing = 0;
    while tokens.last() == Some(&"") {
        trailing += 1;
        tokens.pop();
    }
    if trailing == 2 {
        tokens.push("+");
    } else if trailing != 0 {
        return None;
    }
    if tokens.is_empty() || tokens.iter().any(|t| t.is_empty()) {
        return None;
    }
    let mut s = Shortcut::default();
    let mut key = None;
    for t in tokens {
        match t {
            "cmd" | "meta" => s.meta = true,
            "ctrl" | "control" => s.ctrl = true,
            "shift" => s.shift = true,
            "alt" | "option" => s.alt = true,
            "mod" => s.r#mod = true,
            other => {
                if key.is_some() || other.contains(char::is_whitespace) {
                    return None;
                }
                key = Some(match other {
                    "space" => " ".to_owned(),
                    "esc" => "escape".to_owned(),
                    k => k.to_owned(),
                });
            }
        }
    }
    s.key = key?;
    Some(s)
}

impl Shortcut {
    /// Whether a key press matches, off macOS (`mod` is Ctrl; `cmd` is the Windows key).
    pub fn matches(&self, key: &str, ctrl: bool, meta: bool, alt: bool, shift: bool) -> bool {
        let want_ctrl = self.ctrl || self.r#mod;
        self.key == key
            && want_ctrl == ctrl
            && self.meta == meta
            && self.alt == alt
            && self.shift == shift
    }

    /// The key string, in T3's order (`mod`, `ctrl`, `meta`, `alt`, `shift`, key).
    pub fn encode(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.r#mod {
            parts.push("mod");
        }
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.meta {
            parts.push("meta");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        let key = match self.key.as_str() {
            " " => "space",
            "escape" => "esc",
            k => k,
        };
        let mut out = parts.join("+");
        if !out.is_empty() {
            out.push('+');
        }
        out.push_str(key);
        out
    }

    /// How T3 shows it on Windows and Linux: `Ctrl+Shift+T`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl || self.r#mod {
            parts.push("Ctrl".into());
        }
        if self.meta {
            parts.push("Win".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        parts.push(key_label(&self.key));
        parts.join("+")
    }
}

fn key_label(key: &str) -> String {
    match key {
        " " => "Space".into(),
        "escape" => "Esc".into(),
        "arrowup" => "Up".into(),
        "arrowdown" => "Down".into(),
        "arrowleft" => "Left".into(),
        "arrowright" => "Right".into(),
        "enter" => "Enter".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "tab" => "Tab".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

// ---- when expressions ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum When {
    Id(String),
    Not(Box<When>),
    And(Box<When>, Box<When>),
    Or(Box<When>, Box<When>),
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Id(String),
    Not,
    And,
    Or,
    Open,
    Close,
}

fn tokenize(s: &str) -> Option<Vec<Token>> {
    let b: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '&' && b.get(i + 1) == Some(&'&') {
            out.push(Token::And);
            i += 2;
        } else if c == '|' && b.get(i + 1) == Some(&'|') {
            out.push(Token::Or);
            i += 2;
        } else if c == '!' {
            out.push(Token::Not);
            i += 1;
        } else if c == '(' {
            out.push(Token::Open);
            i += 1;
        } else if c == ')' {
            out.push(Token::Close);
            i += 1;
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], '_' | '.' | '-')) {
                i += 1;
            }
            out.push(Token::Id(b[start..i].iter().collect()));
        } else {
            return None;
        }
    }
    Some(out)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn primary(&mut self, depth: usize) -> Option<When> {
        if depth > MAX_WHEN_DEPTH {
            return None;
        }
        match self.tokens.get(self.at)?.clone() {
            Token::Id(name) => {
                self.at += 1;
                Some(When::Id(name))
            }
            Token::Open => {
                self.at += 1;
                let e = self.or(depth + 1)?;
                if self.tokens.get(self.at) != Some(&Token::Close) {
                    return None;
                }
                self.at += 1;
                Some(e)
            }
            _ => None,
        }
    }

    fn unary(&mut self, depth: usize) -> Option<When> {
        let mut nots = 0;
        while self.tokens.get(self.at) == Some(&Token::Not) {
            self.at += 1;
            nots += 1;
            if nots > MAX_WHEN_DEPTH {
                return None;
            }
        }
        let mut node = self.primary(depth)?;
        for _ in 0..nots {
            node = When::Not(Box::new(node));
        }
        Some(node)
    }

    fn and(&mut self, depth: usize) -> Option<When> {
        let mut left = self.unary(depth)?;
        while self.tokens.get(self.at) == Some(&Token::And) {
            self.at += 1;
            left = When::And(Box::new(left), Box::new(self.unary(depth)?));
        }
        Some(left)
    }

    fn or(&mut self, depth: usize) -> Option<When> {
        let mut left = self.and(depth)?;
        while self.tokens.get(self.at) == Some(&Token::Or) {
            self.at += 1;
            left = When::Or(Box::new(left), Box::new(self.and(depth)?));
        }
        Some(left)
    }
}

/// T3's `parseKeybindingWhenExpression`.
pub fn parse_when(expression: &str) -> Option<When> {
    let tokens = tokenize(expression)?;
    if tokens.is_empty() {
        return None;
    }
    let mut p = Parser { tokens, at: 0 };
    let ast = p.or(0)?;
    (p.at == p.tokens.len()).then_some(ast)
}

impl When {
    /// Evaluates with `context` naming the keys that are true (unknown keys are false).
    pub fn eval(&self, context: &dyn Fn(&str) -> bool) -> bool {
        match self {
            When::Id(name) => match name.as_str() {
                "true" => true,
                "false" => false,
                n => context(n),
            },
            When::Not(n) => !n.eval(context),
            When::And(a, b) => a.eval(context) && b.eval(context),
            When::Or(a, b) => a.eval(context) || b.eval(context),
        }
    }
}

// ---- resolved rules -----------------------------------------------------------------------

/// A rule ready to match.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub rule: Rule,
    pub shortcut: Shortcut,
    pub when: Option<When>,
}

impl Resolved {
    /// T3's `shortcutForContext`: while Enter alone does not send (`composerRequiresModifier`),
    /// a plain Mod+Enter send rule needs Shift too, so Mod+Enter is the ordinary send.
    pub fn shortcut_in(&self, requires_modifier: bool) -> Shortcut {
        let s = &self.shortcut;
        let send = matches!(
            self.rule.command.as_str(),
            "composer.sendAlternate" | "composer.sendBackground"
        );
        if requires_modifier
            && send
            && s.key == "enter"
            && s.r#mod
            && !s.meta
            && !s.ctrl
            && !s.alt
            && !s.shift
        {
            return Shortcut {
                shift: true,
                ..s.clone()
            };
        }
        s.clone()
    }
}

pub fn compile(rule: &Rule) -> Option<Resolved> {
    let shortcut = parse_shortcut(&rule.key)?;
    let when = match &rule.when {
        Some(w) => Some(parse_when(w)?),
        None => None,
    };
    Some(Resolved {
        rule: rule.clone(),
        shortcut,
        when,
    })
}

/// T3's `mergeWithDefaultKeybindings`: the user's rules replace every default rule of their
/// commands; at most the last 256 rules are kept.
pub fn merge(custom: &[Rule]) -> Vec<Resolved> {
    let defaults: Vec<Resolved> = defaults().iter().filter_map(compile).collect();
    let custom: Vec<Resolved> = custom.iter().filter_map(compile).collect();
    let overridden: Vec<String> = custom.iter().map(|r| r.rule.command.clone()).collect();
    let mut merged: Vec<Resolved> = defaults
        .into_iter()
        .filter(|r| !overridden.contains(&r.rule.command))
        .chain(custom)
        .collect();
    if merged.len() > MAX_KEYBINDINGS {
        merged.drain(..merged.len() - MAX_KEYBINDINGS);
    }
    merged
}

/// The command a key press runs: the last matching rule whose `when` holds.
pub fn resolve<'a>(
    rules: &'a [Resolved],
    key: &str,
    mods: (bool, bool, bool, bool),
    context: &dyn Fn(&str) -> bool,
) -> Option<&'a Resolved> {
    let (ctrl, meta, alt, shift) = mods;
    let requires_modifier = context("composerRequiresModifier");
    rules.iter().rev().find(|r| {
        r.shortcut_in(requires_modifier)
            .matches(key, ctrl, meta, alt, shift)
            && r.when.as_ref().is_none_or(|w| w.eval(context))
    })
}

/// The first key string bound to `command` (for labels in menus and tooltips), as T3's
/// `shortcutLabelForCommand`: the last rule wins.
pub fn shortcut_for<'a>(rules: &'a [Resolved], command: &str) -> Option<&'a Resolved> {
    rules.iter().rev().find(|r| r.rule.command == command)
}

// ---- the user's file ----------------------------------------------------------------------

pub fn path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("keybindings.json")
}

/// One problem in the user's file, with the rule's index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Issue {
    pub index: Option<usize>,
    pub message: String,
}

/// Validates one rule (T3's contract checks), giving its problem.
pub fn check(rule: &Rule) -> Result<(), String> {
    let key = rule.key.trim();
    if key.is_empty() || key.len() > MAX_KEY_LEN {
        return Err(format!("The key must be 1 to {MAX_KEY_LEN} characters."));
    }
    if parse_shortcut(key).is_none() {
        return Err(format!("\"{key}\" is not a valid shortcut."));
    }
    if !is_command(&rule.command) {
        return Err(format!("\"{}\" is not a known command.", rule.command));
    }
    if let Some(w) = &rule.when {
        let w = w.trim();
        if w.is_empty() || w.len() > MAX_WHEN_LEN {
            return Err(format!(
                "The when clause must be 1 to {MAX_WHEN_LEN} characters."
            ));
        }
        if parse_when(w).is_none() {
            return Err(format!("\"{w}\" is not a valid when clause."));
        }
    }
    Ok(())
}

/// Reads the user's rules; invalid entries are skipped and reported.
pub fn load(home: &std::path::Path) -> (Vec<Rule>, Vec<Issue>) {
    let Ok(text) = std::fs::read_to_string(path(home)) else {
        return (vec![], vec![]);
    };
    if text.trim().is_empty() {
        return (vec![], vec![]);
    }
    let value: serde_json::Value = match crate::themes::vscode::parse_jsonc(&text) {
        Some(v) => v,
        None => {
            return (
                vec![],
                vec![Issue {
                    index: None,
                    message: "keybindings.json is not valid JSON.".into(),
                }],
            );
        }
    };
    let Some(items) = value.as_array() else {
        return (
            vec![],
            vec![Issue {
                index: None,
                message: "keybindings.json must contain an array of rules.".into(),
            }],
        );
    };
    let mut rules = Vec::new();
    let mut issues = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let rule = match serde_json::from_value::<Rule>(item.clone()) {
            Ok(r) => Rule {
                key: r.key.trim().to_owned(),
                command: r.command,
                when: r.when.map(|w| w.trim().to_owned()),
            },
            Err(_) => {
                issues.push(Issue {
                    index: Some(i),
                    message: "Each rule needs a \"key\" and a \"command\".".into(),
                });
                continue;
            }
        };
        match check(&rule) {
            Ok(()) => rules.push(rule),
            Err(message) => issues.push(Issue {
                index: Some(i),
                message,
            }),
        }
    }
    (rules, issues)
}

pub fn save(home: &std::path::Path, rules: &[Rule]) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(rules).map_err(std::io::Error::other)?;
    let target = path(home);
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, format!("{text}\n"))?;
    std::fs::rename(tmp, target)
}

impl When {
    /// The expression with only the parentheses it needs.
    pub fn print(&self) -> String {
        fn go(w: &When, parent: u8) -> String {
            match w {
                When::Id(n) => n.clone(),
                When::Not(n) => match **n {
                    When::Id(_) | When::Not(_) => format!("!{}", go(n, 3)),
                    _ => format!("!({})", go(n, 0)),
                },
                When::And(a, b) => {
                    let s = format!("{} && {}", go(a, 2), go(b, 2));
                    if parent > 2 { format!("({s})") } else { s }
                }
                When::Or(a, b) => {
                    let s = format!("{} || {}", go(a, 1), go(b, 1));
                    if parent > 1 { format!("({s})") } else { s }
                }
            }
        }
        go(self, 0)
    }

    /// Every identifier it names.
    pub fn names(&self, out: &mut Vec<String>) {
        match self {
            When::Id(n) => {
                if !out.contains(n) {
                    out.push(n.clone());
                }
            }
            When::Not(n) => n.names(out),
            When::And(a, b) | When::Or(a, b) => {
                a.names(out);
                b.names(out);
            }
        }
    }
}

/// Two rules are the same when their parsed keys, commands and `when`s are (T3 compares
/// `cmd+k` and `meta+k` as one).
pub fn same(a: &Rule, b: &Rule) -> bool {
    let key = |r: &Rule| parse_shortcut(&r.key).map(|s| s.encode());
    let when = |r: &Rule| r.when.as_deref().and_then(parse_when).map(|w| w.print());
    a.command == b.command && key(a) == key(b) && when(a) == when(b)
}

/// The file's entries as JSON values (undecodable ones kept as they are), or `None` when the
/// file is missing; an error when it is not an array.
fn raw(home: &std::path::Path) -> Result<Option<Vec<serde_json::Value>>, String> {
    let at = path(home);
    let Ok(text) = std::fs::read_to_string(&at) else {
        return Ok(None);
    };
    if text.trim().is_empty() {
        return Ok(Some(vec![]));
    }
    match crate::themes::vscode::parse_jsonc(&text) {
        Some(serde_json::Value::Array(items)) => Ok(Some(items)),
        _ => Err(format!(
            "Unable to parse keybindings config at {}: expected JSON array",
            at.display()
        )),
    }
}

fn write_raw(home: &std::path::Path, items: &[serde_json::Value]) -> Result<(), String> {
    let at = path(home);
    // Rules keep T3's field order (key, command, when); other entries are kept as they are.
    let entries: Vec<String> = items
        .iter()
        .map(|v| match as_rule(v) {
            Some(r) => serde_json::to_string_pretty(&r),
            None => serde_json::to_string_pretty(v),
        })
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let text = if entries.is_empty() {
        "[]".to_owned()
    } else {
        let body: Vec<String> = entries
            .iter()
            .map(|e| {
                e.lines()
                    .map(|l| format!("  {l}"))
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    )
            })
            .collect();
        format!(
            "[
{}
]",
            body.join(
                ",
"
            )
        )
    };
    let tmp = at.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        format!(
            "{text}
"
        ),
    )
    .and_then(|()| std::fs::rename(&tmp, &at))
    .map_err(|_| {
        format!(
            "Unable to parse keybindings config at {}: failed to write keybindings config",
            at.display()
        )
    })
}

fn as_rule(v: &serde_json::Value) -> Option<Rule> {
    serde_json::from_value(v.clone()).ok()
}

fn to_value(r: &Rule) -> serde_json::Value {
    serde_json::to_value(r).unwrap_or_default()
}

/// T3's `syncDefaultKeybindingsOnStartup`: a missing file gets every default; a valid one gets
/// the defaults of commands it never names, ahead of its own rules.
pub fn sync_defaults(home: &std::path::Path) -> Result<(), String> {
    let items = match raw(home)? {
        None => return write_raw(home, &defaults().iter().map(to_value).collect::<Vec<_>>()),
        Some(items) => items,
    };
    let (_, issues) = load(home);
    if !issues.is_empty() {
        return Ok(());
    }
    let rules: Vec<Rule> = items.iter().filter_map(as_rule).collect();
    let named: Vec<&str> = rules.iter().map(|r| r.command.as_str()).collect();
    let clash = |d: &Rule| {
        rules.iter().any(|r| {
            parse_shortcut(&r.key).map(|s| s.encode()) == parse_shortcut(&d.key).map(|s| s.encode())
                && r.when.as_deref().and_then(parse_when).map(|w| w.print())
                    == d.when.as_deref().and_then(parse_when).map(|w| w.print())
        })
    };
    let missing: Vec<serde_json::Value> = defaults()
        .iter()
        .filter(|d| !named.contains(&d.command.as_str()) && !clash(d))
        .map(to_value)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut out = missing;
    out.extend(items);
    write_raw(home, &out)
}

/// T3's `upsertKeybinding`: removes `replace` and any rule identical to `rule`, then appends
/// `rule`. A command with no rules in the file first gets its other default rules copied in,
/// so editing one shortcut keeps the rest.
pub fn upsert(home: &std::path::Path, rule: &Rule, replace: Option<&Rule>) -> Result<(), String> {
    check(rule)?;
    let mut items = raw(home)?.unwrap_or_default();
    let has_command = items
        .iter()
        .filter_map(as_rule)
        .any(|r| r.command == rule.command);
    if !has_command {
        for d in defaults().iter().filter(|d| d.command == rule.command) {
            if replace.is_some_and(|r| same(r, d)) || same(d, rule) {
                continue;
            }
            items.push(to_value(d));
        }
    }
    items.retain(|v| {
        as_rule(v).is_none_or(|r| !same(&r, rule) && replace.is_none_or(|x| !same(&r, x)))
    });
    items.push(to_value(rule));
    if items.len() > MAX_KEYBINDINGS {
        return Err("Not enough room to save this shortcut and its inherited shortcuts.".into());
    }
    write_raw(home, &items)
}

/// T3's `removeKeybinding`: deletes the rule from the file.
pub fn remove(home: &std::path::Path, rule: &Rule) -> Result<(), String> {
    let mut items = raw(home)?.unwrap_or_default();
    items.retain(|v| as_rule(v).is_none_or(|r| !same(&r, rule)));
    write_raw(home, &items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_rules_take_shift_while_enter_alone_does_not_send() {
        let rules = merge(&[]);
        let running = |name: &str| matches!(name, "composerFocus" | "turnRunning");
        let ctrl_enter = |c: &dyn Fn(&str) -> bool| {
            resolve(&rules, "enter", (true, false, false, false), c).map(|r| r.rule.command.clone())
        };
        let shift_enter = |c: &dyn Fn(&str) -> bool| {
            resolve(&rules, "enter", (true, false, false, true), c).map(|r| r.rule.command.clone())
        };
        assert_eq!(
            ctrl_enter(&running).as_deref(),
            Some("composer.sendAlternate")
        );
        let modal = |name: &str| running(name) || name == "composerRequiresModifier";
        assert_eq!(ctrl_enter(&modal), None);
        assert_eq!(
            shift_enter(&modal).as_deref(),
            Some("composer.sendAlternate")
        );
    }

    #[test]
    fn shortcuts_parse_like_t3() {
        let s = parse_shortcut("Mod+Shift+K").expect("parses");
        assert!(s.r#mod && s.shift && s.key == "k");
        assert_eq!(parse_shortcut("mod++").expect("parses").key, "+");
        assert_eq!(parse_shortcut("space").expect("parses").key, " ");
        assert!(parse_shortcut("mod+").is_none() && parse_shortcut("a+b").is_none());
        assert_eq!(s.encode(), "mod+shift+k");
        assert_eq!(s.label(), "Ctrl+Shift+K");
        assert!(s.matches("k", true, false, false, true));
    }

    #[test]
    fn when_clauses_parse_and_evaluate() {
        let w = parse_when("!terminalFocus && (a || b)").expect("parses");
        assert!(w.eval(&|n| n == "a"));
        assert!(!w.eval(&|n| n == "terminalFocus" || n == "a"));
        assert!(parse_when("a &&").is_none() && parse_when("(a").is_none());
        assert!(parse_when("a == b").is_none());
    }

    #[test]
    fn the_file_is_seeded_and_edited_like_t3() {
        let dir = std::env::temp_dir().join(format!("ochre-kb-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(path(&dir));
        sync_defaults(&dir).expect("seeds");
        assert_eq!(load(&dir).0.len(), defaults().len());
        // Unassigning a default: the same key with `when: false`.
        let old = rule("mod+k", "commandPalette.toggle", Some("!terminalFocus"));
        let new = rule("mod+k", "commandPalette.toggle", Some("false"));
        upsert(&dir, &new, Some(&old)).expect("saves");
        let rules = load(&dir).0;
        assert!(rules.contains(&new) && !rules.contains(&old));
        remove(&dir, &new).expect("removes");
        assert!(
            !load(&dir)
                .0
                .iter()
                .any(|r| r.command == "commandPalette.toggle")
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            parse_when("!(a && b) || c && !d").expect("parses").print(),
            "!(a && b) || c && !d"
        );
    }

    #[test]
    fn user_rules_replace_a_commands_defaults() {
        let custom = [rule("mod+shift+y", "chat.new", None)];
        let merged = merge(&custom);
        let chat: Vec<_> = merged
            .iter()
            .filter(|r| r.rule.command == "chat.new")
            .collect();
        assert_eq!(chat.len(), 1);
        let ctx = |n: &str| n == "isDesktop";
        let hit = resolve(&merged, "y", (true, false, false, true), &ctx).expect("bound");
        assert_eq!(hit.rule.command, "chat.new");
        // mod+n now only means terminal.new, in the terminal.
        assert!(resolve(&merged, "n", (true, false, false, false), &ctx).is_none());
        let term = |n: &str| n == "terminalFocus";
        assert_eq!(
            resolve(&merged, "n", (true, false, false, false), &term)
                .expect("bound")
                .rule
                .command,
            "terminal.new"
        );
        assert!(defaults().iter().all(|r| check(r).is_ok()));
    }
}
