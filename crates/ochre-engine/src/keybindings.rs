//! The user's keybindings file: reading, validating and writing it. The rules, their parsing and
//! matching live in `ochre-wire` and are re-exported here.

pub use ochre_wire::keybindings::*;

// ---- the user's file ----------------------------------------------------------------------

pub fn path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("keybindings.json")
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

/// A rule's entry with T3's field order (key, command, when) and then any other field it has.
struct RuleFields<'a>(&'a serde_json::Map<String, serde_json::Value>);

impl serde::Serialize for RuleFields<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const FIRST: [&str; 3] = ["key", "command", "when"];
        let first = FIRST.iter().filter_map(|k| self.0.get_key_value(*k));
        let rest = self.0.iter().filter(|(k, _)| !FIRST.contains(&k.as_str()));
        serializer.collect_map(first.chain(rest))
    }
}

fn write_raw(home: &std::path::Path, items: &[serde_json::Value]) -> Result<(), String> {
    let at = path(home);
    let entries: Vec<String> = items
        .iter()
        .map(|v| match (as_rule(v), v.as_object()) {
            (Some(_), Some(fields)) => serde_json::to_string_pretty(&RuleFields(fields)),
            _ => serde_json::to_string_pretty(v),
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

/// A default added or changed after the first release: a file that still has the `alongside`
/// rule gets `rule` too, once (T3's `LATE_DEFAULT_KEYBINDINGS`).
struct Late {
    id: &'static str,
    alongside: Rule,
    rule: Rule,
    replace_alongside_with: Option<Rule>,
}

fn default_rule(command: &str, key: &str) -> Rule {
    defaults()
        .into_iter()
        .find(|r| r.command == command && r.key == key)
        .unwrap_or_else(|| panic!("missing default keybinding {command} ({key})"))
}

fn late_defaults() -> Vec<Late> {
    vec![
        Late {
            id: "composer.sendBackground:mod+enter",
            alongside: default_rule("composer.sendBackground", "mod+alt+enter"),
            rule: default_rule("composer.sendBackground", "mod+enter"),
            replace_alongside_with: None,
        },
        Late {
            id: "thread.steerQueuedMessage:ctrl+enter",
            alongside: default_rule("thread.steerQueuedMessage", "mod+shift+enter"),
            rule: default_rule("thread.steerQueuedMessage", "ctrl+enter"),
            replace_alongside_with: None,
        },
        // Saved files keep the old Cmd+Shift+3/4 defaults, which macOS takes for screenshots.
        Late {
            id: "usage.period.month:mod+alt+3",
            alongside: rule("mod+shift+3", "usage.period.month", Some("usagePageOpen")),
            rule: default_rule("usage.period.month", "mod+alt+3"),
            replace_alongside_with: Some(default_rule("usage.period.month", "mod+shift+3")),
        },
        Late {
            id: "usage.period.quarter:mod+alt+4",
            alongside: rule("mod+shift+4", "usage.period.quarter", Some("usagePageOpen")),
            rule: default_rule("usage.period.quarter", "mod+alt+4"),
            replace_alongside_with: Some(default_rule("usage.period.quarter", "mod+shift+4")),
        },
    ]
}

fn migrations_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("keybindings-migrations")
}

fn applied_migrations(home: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(migrations_path(home))
        .map(|text| {
            text.lines()
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn record_migrations(home: &std::path::Path, mut ids: Vec<String>) -> Result<(), String> {
    ids.dedup();
    let at = migrations_path(home);
    let tmp = at.with_extension("tmp");
    std::fs::write(&tmp, format!("{}\n", ids.join("\n")))
        .and_then(|()| std::fs::rename(&tmp, &at))
        .map_err(|_| "failed to record keybinding migrations".to_owned())
}

/// The same key in the same `when` (T3's `hasSameShortcutContext`).
fn same_context(a: &Rule, b: &Rule) -> bool {
    let key = |r: &Rule| parse_shortcut(&r.key).map(|s| s.encode());
    let when = |r: &Rule| r.when.as_deref().and_then(parse_when).map(|w| w.print());
    key(a).is_some() && key(a) == key(b) && when(a) == when(b)
}

/// T3's `syncDefaultKeybindingsOnStartup`: a missing file gets every default; a valid one gets
/// the defaults of commands it never names, ahead of its own rules, and the late defaults it
/// has not been offered yet.
pub fn sync_defaults(home: &std::path::Path) -> Result<(), String> {
    let late = late_defaults();
    let mut applied = applied_migrations(home);
    let pending: Vec<&Late> = late
        .iter()
        .filter(|l| !applied.iter().any(|id| id == l.id))
        .collect();
    let items = match raw(home)? {
        None => {
            write_raw(home, &defaults().iter().map(to_value).collect::<Vec<_>>())?;
            if !pending.is_empty() {
                applied.extend(late.iter().map(|l| l.id.to_owned()));
                record_migrations(home, applied)?;
            }
            return Ok(());
        }
        Some(items) => items,
    };
    let (_, issues) = load(home);
    if !issues.is_empty() {
        return Ok(());
    }
    let rules: Vec<Rule> = items.iter().filter_map(as_rule).collect();
    let named: Vec<&str> = rules.iter().map(|r| r.command.as_str()).collect();
    let mut missing: Vec<Rule> = defaults()
        .into_iter()
        .filter(|d| {
            !named.contains(&d.command.as_str()) && !rules.iter().any(|r| same_context(r, d))
        })
        .collect();
    for l in &pending {
        let disabled = Rule {
            when: Some("false".into()),
            ..l.rule.clone()
        };
        if rules.iter().any(|r| same(r, &l.alongside))
            && !rules
                .iter()
                .any(|r| same_context(r, &l.rule) || same(r, &disabled))
        {
            missing.push(l.rule.clone());
        }
    }
    let room = MAX_KEYBINDINGS.saturating_sub(rules.len());
    let skipped = missing.split_off(missing.len().min(room));
    if !missing.is_empty() {
        let replacement = |value: &serde_json::Value| {
            let rule = as_rule(value)?;
            pending
                .iter()
                .find(|l| {
                    l.replace_alongside_with.is_some()
                        && missing.contains(&l.rule)
                        && same(&rule, &l.alongside)
                })
                .and_then(|l| l.replace_alongside_with.as_ref().map(to_value))
        };
        let mut out: Vec<serde_json::Value> = missing.iter().map(to_value).collect();
        out.extend(
            items
                .iter()
                .map(|v| replacement(v).unwrap_or_else(|| v.clone())),
        );
        write_raw(home, &out)?;
    }
    let settled: Vec<String> = pending
        .iter()
        .filter(|l| !skipped.contains(&l.rule))
        .map(|l| l.id.to_owned())
        .collect();
    if !settled.is_empty() {
        applied.extend(settled);
        record_migrations(home, applied)?;
    }
    Ok(())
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
    fn late_defaults_reach_an_older_file_once() {
        let dir = std::env::temp_dir().join(format!("ochre-kb-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let old = [
            rule(
                "mod+shift+enter",
                "thread.steerQueuedMessage",
                Some("!terminalFocus"),
            ),
            rule("mod+shift+3", "usage.period.month", Some("usagePageOpen")),
        ];
        save(&dir, &old).expect("saves");
        sync_defaults(&dir).expect("syncs");
        let rules = load(&dir).0;
        let has =
            |key: &str, command: &str| rules.iter().any(|r| r.key == key && r.command == command);
        assert!(has("ctrl+enter", "thread.steerQueuedMessage"));
        assert!(has("mod+alt+3", "usage.period.month"));
        // The old Cmd+Shift+3 rule now stops at macOS.
        assert!(rules.iter().any(
            |r| r.key == "mod+shift+3" && r.when.as_deref() == Some("usagePageOpen && !isMac")
        ));
        assert!(has("escape", "thread.stop") && has("ctrl+tab", "thread.recent.next"));
        // A rule the user removes does not come back.
        let ctrl_enter = rules
            .iter()
            .find(|r| r.key == "ctrl+enter")
            .cloned()
            .expect("added");
        remove(&dir, &ctrl_enter).expect("removes");
        sync_defaults(&dir).expect("syncs again");
        assert!(!load(&dir).0.iter().any(|r| r.key == "ctrl+enter"));
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn saving_keeps_the_fields_other_entries_carry() {
        let dir = tempfile::tempdir().expect("dir");
        let home = dir.path();
        std::fs::write(
            path(home),
            r#"[{"note": "mine", "command": "chat.new", "key": "mod+9", "when": "!terminalFocus"}, {"odd": 1}]"#,
        )
        .expect("write");
        let rule = Rule {
            key: "mod+8".into(),
            command: "commandPalette.toggle".into(),
            when: None,
        };
        upsert(home, &rule, None).expect("saved");
        let text = std::fs::read_to_string(path(home)).expect("read");
        assert!(text.contains("\"note\": \"mine\""), "{text}");
        let at = |s: &str| text.find(s).expect("written");
        assert!(at("mod+9") < at("\"chat.new\"") && at("\"chat.new\"") < at("mine"));
        assert!(text.contains("\"odd\": 1"));
    }

    #[test]
    fn a_file_saved_with_a_byte_order_mark_is_read() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(
            path(dir.path()),
            "\u{feff}[{\"key\": \"mod+9\", \"command\": \"chat.new\"}]",
        )
        .expect("write");
        let (rules, issues) = load(dir.path());
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(rules.len(), 1);
    }
}
